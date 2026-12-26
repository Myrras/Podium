//! The external sweep's clock: every `poll_interval_minutes` (default and at
//! least 5, 0 = off) the user's listed sources — Slack, Microsoft Teams — are
//! checked for messages still waiting for the user.
//!
//! The check runs on Haiku in a session of its own ([`crate::sweep`]): it
//! reaches those sources through the user's *own* MCP servers. It is stateless:
//! every sweep returns the full set, and `orchestrator/intake.rs` puts what is
//! new on jobs. A sweep that failed changes nothing; the user hears once when
//! the check keeps failing. One sweep runs at a time: a tick while one still
//! runs is skipped.
//!
//! It runs whenever the assistant is on; the `desktop_notifications` setting only gates
//! desktop notifications (the frontend's call). The poll settings are read on
//! every tick, so a changed interval or source applies without a restart.
//!
//! What an agent that waits for the user looks like ([`waiting_agents`],
//! [`Asking`]) is here too; the jobs use it (`orchestrator/lifecycle.rs`).

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use chrono::Utc;

use crate::activity::ReportedState;
use crate::assistant::{poll_prompt, AssistantPolling};
use crate::ids::ProcessId;
use crate::orchestrator::Orchestrator;
use crate::process::scrollback::OutputActivity;
use crate::sweep::SweepOutcome;

/// Timings of the watcher. Injectable so tests run in milliseconds instead of
/// minutes (same spirit as [`crate::process::supervisor::SupervisorConfig`]).
#[derive(Debug, Clone)]
pub struct ProactivityConfig {
    /// How often the poll clock runs.
    pub tick: Duration,
    /// What one "minute" of `poll_interval_minutes` is worth. Real time in
    /// the app; milliseconds in tests, so the slow lane can be exercised
    /// without waiting for it.
    pub poll_unit: Duration,
}

impl Default for ProactivityConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(30),
            poll_unit: Duration::from_secs(60),
        }
    }
}

/// Start watching. The task holds only a weak reference, so it ends by
/// itself when the app drops the orchestrator.
pub fn spawn(orchestrator: &Arc<Orchestrator>, config: ProactivityConfig) {
    let weak = Arc::downgrade(orchestrator);
    let mut watcher = Watcher {
        weak: weak.clone(),
        config,
        // The first poll comes a whole interval after startup, not the
        // moment the app opens.
        last_poll: Instant::now(),
    };
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(watcher.config.tick);
        loop {
            ticker.tick().await;
            let Some(orchestrator) = weak.upgrade() else {
                return;
            };
            watcher.on_tick(&orchestrator).await;
        }
    });
}

struct Watcher {
    /// For the external sweep's own task, which outlives a tick.
    weak: Weak<Orchestrator>,
    config: ProactivityConfig,
    last_poll: Instant,
}

/// One waiting episode of an agent.
pub(crate) struct Asking {
    at: Instant,
    /// The user had it on screen: they know, so nothing is said about this
    /// episode, not even after they leave it.
    pub seen: bool,
}

impl Asking {
    pub fn new() -> Self {
        Self {
            at: Instant::now(),
            seen: false,
        }
    }

    /// Typing into the agent answers it. A wait that began after the typing
    /// is a new question (a second prompt between two ticks); one from before
    /// is the answered prompt still on screen.
    pub fn follow(&mut self, typed: Option<Instant>, began: Instant) {
        if typed.is_some_and(|typed| typed > self.at && began > typed) {
            *self = Self::new();
        }
    }
}

/// The agents that wait for the user, each with what for, when its provider
/// says, and when that wait began (the later of the two sources).
pub(crate) fn waiting_agents(
    orchestrator: &Orchestrator,
    activity: &HashMap<ProcessId, OutputActivity>,
) -> HashMap<ProcessId, (Option<String>, Instant)> {
    let now = Instant::now();
    let mut waiting: HashMap<ProcessId, (Option<String>, Instant)> = orchestrator
        .agents_awaiting_input()
        .into_iter()
        .map(|(id, since)| (id, (None, since)))
        .collect();
    for (id, activity) in activity {
        if activity.state == Some(ReportedState::Waiting) {
            let began = now
                .checked_sub(Duration::from_millis(activity.state_ms.unwrap_or(0)))
                .unwrap_or(now);
            let began = waiting.get(id).map_or(began, |(_, ui)| began.max(*ui));
            waiting.insert(*id, (activity.waiting_for.clone(), began));
        }
    }
    waiting
}

impl Watcher {
    /// Run the external sweep in its own session and put what it found on
    /// jobs. It runs on its own task (a sweep may take minutes), one at a time: a
    /// tick while one still runs is skipped.
    fn poll(&self, orchestrator: &Orchestrator, polling: AssistantPolling) {
        if !orchestrator.assistant_enabled() {
            return;
        }
        let Some(sweep) = orchestrator.begin_external_sweep() else {
            return;
        };
        let weak = self.weak.clone();
        tokio::spawn(async move {
            let outcome = sweep.run(&poll_prompt(&polling, Utc::now())).await;
            let not_working = match &outcome {
                SweepOutcome::NotWorking(_) => true,
                SweepOutcome::Messages(found) => found.not_checked.is_some(),
                SweepOutcome::Quiet => false,
            };
            let mut delivered = false;
            if let Some(orchestrator) = weak.upgrade() {
                // The settings may have changed while the sweep ran: what is
                // filed, and the notice's wording, follow what is on *now*.
                let polling_now = orchestrator.assistant_polling();
                if orchestrator.assistant_enabled() && polling_now.is_active() {
                    match outcome {
                        SweepOutcome::Quiet => {}
                        SweepOutcome::Messages(mut found) => {
                            // A source switched off since: none of its messages.
                            found
                                .threads
                                .retain(|t| !polling_now.listed_in(t.source).is_empty());
                            // It looked at something else than what is listed
                            // now, so what is missing says nothing.
                            found.complete &= polling.scope == polling_now.scope;
                            orchestrator.take_in_messages(&found, &polling_now).await;
                            let listed = |s: &&str| !polling_now.listed_in(s).is_empty();
                            if let Some(source) = found.not_checked.filter(listed) {
                                orchestrator.sweep_failed(crate::sweep::unread_text(source));
                                delivered = true;
                            }
                        }
                        // A check that keeps failing looks exactly like a
                        // quiet one, so it is raised once.
                        SweepOutcome::NotWorking(reason) => {
                            let text = crate::sweep::not_working_text(&polling_now, reason);
                            orchestrator.sweep_failed(text);
                            delivered = true;
                        }
                    }
                }
            }
            // The streak counts its notice as told when it is returned: a
            // dropped one must be raised again, or a check that stays broken
            // would never be mentioned.
            if not_working && !delivered {
                sweep.notice_discarded();
            }
            // Freed only now, so the next sweep never overlaps this one's
            // hand-off.
            drop(sweep);
        });
    }

    async fn on_tick(&mut self, orchestrator: &Orchestrator) {
        if !orchestrator.assistant_enabled() {
            // Keep the clock rolling so the poll does not fire the moment
            // the assistant comes back on.
            self.last_poll = Instant::now();
            return;
        }
        self.poll_external(orchestrator).await;
    }

    /// The slow lane: every `poll_interval_minutes`, check the enabled
    /// external sources in the sweep's own session. Settings are read here
    /// rather than captured at startup, so turning the poll off (or changing
    /// its interval) takes effect on the next tick.
    async fn poll_external(&mut self, orchestrator: &Orchestrator) {
        let polling = orchestrator.assistant_polling();
        if !polling.is_active() {
            // Keep the clock rolling forward while it is off, so switching it
            // back on waits a full interval instead of firing at once.
            self.last_poll = Instant::now();
            return;
        }
        let every = u32::try_from(polling.interval_minutes)
            .ok()
            .and_then(|minutes| self.config.poll_unit.checked_mul(minutes))
            // An absurd interval is "practically never", not an overflow panic.
            .unwrap_or(Duration::MAX);
        if self.last_poll.elapsed() < every {
            return;
        }
        self.last_poll = Instant::now();
        self.poll(orchestrator, polling);
    }
}
