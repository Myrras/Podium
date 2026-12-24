//! Keeping an agent on its job, whatever happens to the terminal behind it:
//! bringing it back when it is gone, and a watch that has the job say what is
//! going on. See "Lifecycle" in `docs/architecture/jobs.md`.
//!
//! What has to survive a restart of Podium is with the job
//! ([`DispatchNotes`]); the watch remembers only what belongs to this run.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::OwnedMutexGuard;
use tokio::time::MissedTickBehavior;

use super::dispatch::TRY_AGAIN;
use super::office::{OnJob, WAITING_IN_LINE};
use super::{request_stop, session_memory, AgentSpawn, Orchestrator, LOCK_POISONED};
use crate::activity::ReportedState;
use crate::error::{CoreError, CoreResult};
use crate::events::PodiumEvent;
use crate::ids::{JobId, ProcessId, ProjectId};
use crate::jobs::{
    one_line, Asked, DispatchNotes, Job, JobAgent, JobProject, JobState, JobSummary, Owes,
    QuestionTo, ThreadEntry, ThreadFrom,
};
use crate::proactivity::{waiting_agents, Asking};
use crate::process::scrollback::OutputActivity;
use crate::process::{ProcessInfo, ProcessStatus};
use crate::subagent::{SubagentKind, SubagentPhase};

/// Which jobs are getting their agent back: one lock per job, so two messages
/// cannot start two agents.
pub(super) type Reviving = Mutex<HashMap<JobId, Arc<tokio::sync::Mutex<()>>>>;

const GO_ON: &str = "Go on";
const RESTARTED: &str = "Restarted after a crash";
const NEW_AGENT: &str = "The agent's session could not be picked up again, so a new agent took \
     over with this whole thread.";

/// A job left at work for longer than this is not picked up unasked.
const GO_ON_WITHIN: TimeDelta = TimeDelta::hours(12);

/// An agent that ends normally this soon after a key was closed by the user
/// (`/exit`, Ctrl+D).
const LEFT_BY_USER: Duration = Duration::from_secs(10);

/// Timings of the watch. Injectable so tests run in milliseconds.
#[derive(Debug, Clone)]
pub struct JobWatchConfig {
    pub tick: Duration,
    /// How long an agent stands still without a result before it is told,
    /// and after that before the user is.
    pub nudge_after: Duration,
    /// A second crash within this is left to the user.
    pub crash_window: Duration,
    /// How long the agent of a finished job stays.
    pub keep_done: Duration,
    /// How long a job that was at work when Podium closed waits for its
    /// project to open.
    pub project_wait: Duration,
}

impl Default for JobWatchConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(1),
            nudge_after: Duration::from_secs(20),
            crash_window: Duration::from_secs(10 * 60),
            keep_done: Duration::from_secs(10 * 60),
            project_wait: Duration::from_secs(60),
        }
    }
}

impl Orchestrator {
    /// Get the agent of a job running, on the session it had, and tell it
    /// what it did not hear yet. Nothing when it runs and has heard it all.
    /// A job without an agent is the dispatcher's.
    ///
    /// What goes wrong becomes a question on the job: the message this may be
    /// called for is stored, and goes out once the agent is back.
    pub(crate) async fn resume_job_agent(&self, id: JobId) -> CoreResult<()> {
        let job = self.jobs.get(id)?.summary;
        if job.agent.is_none() {
            return self.dispatch_reply(id).await;
        }
        // Before the job is locked: opening a project brings agents back too.
        let closed = |p: &JobProject| p.id.is_none() && Path::new(&p.root).is_dir();
        if let Some(closed) = job.project.filter(closed) {
            if let Err(e) = self.open_project(PathBuf::from(closed.root)).await {
                return self.resume_failed(id, e);
            }
        }
        self.revive(id).await
    }

    /// [`Self::resume_job_agent`] for a job with an agent, in the projects
    /// that are open.
    async fn revive(&self, id: JobId) -> CoreResult<()> {
        let _reviving = self.reviving(id).await;
        match self.bring_back(id).await {
            Ok(process) => {
                self.post_to_agent(id, process);
                Ok(())
            }
            // The next run goes on with it.
            Err(CoreError::ShuttingDown) => Ok(()),
            Err(e) => self.resume_failed(id, e),
        }
    }

    /// Wait for our turn to bring the agent of this job back.
    pub(super) async fn reviving(&self, id: JobId) -> OwnedMutexGuard<()> {
        self.reviving_lock(id).lock_owned().await
    }

    // shortcut: a job's lock stays for the rest of the run, drop it with the
    // job when a run sees very many of them.
    fn reviving_lock(&self, id: JobId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.reviving.lock().expect(LOCK_POISONED);
        Arc::clone(locks.entry(id).or_default())
    }

    /// The running agent of the job. Call it with the job locked.
    async fn bring_back(&self, id: JobId) -> CoreResult<ProcessId> {
        let gone = || CoreError::InvalidInput("the job has no agent".to_string());
        let job = self.jobs.get(id)?.summary;
        let agent = job.agent.ok_or_else(gone)?;
        let mut row = agent.process_id.and_then(|p| self.process_info(p));
        if let Some(process) = &row {
            let office = process.subagent.is_some();
            match process.status {
                // An office agent that handed in its result is on its way out.
                _ if office && self.office_agent_ended(process.id) => {}
                ProcessStatus::Running { .. } => return Ok(process.id),
                // Waiting in line.
                ProcessStatus::NotStarted if office => return Ok(process.id),
                ProcessStatus::Stopping => {
                    self.wait_until_stopped(process.id).await?;
                    row = self.process_info(process.id);
                }
                _ => {}
            }
        }
        // The watch may not have seen this exit yet.
        match row.as_ref().map(|p| &p.status) {
            None | Some(ProcessStatus::Exited { stopped: false, .. }) => self.jobs.cut_off(id),
            _ => self.jobs.agent_stopped(id),
        }
        // With what was written meanwhile.
        let job = self.jobs.get(id)?;
        let Some(project) = &job.summary.project else {
            match self.resume_office_agent(&job).await {
                Err(CoreError::SessionNotFound) => {}
                resumed => {
                    let process = resumed?;
                    self.link_agent(id, process, &[]);
                    return Ok(process);
                }
            }
            // The least it may do when nobody wrote down what it was.
            let kind = job.dispatch.office.unwrap_or(SubagentKind::Lookup);
            let prompt = self.job_prompt(&job, &self.open_projects(), crate::platform::wsl());
            let on = OnJob {
                job: id,
                session: None,
                color: agent.color,
            };
            let spawned = self
                .start_subagent(kind, &prompt, Some(agent.name), None, true, Some(on))
                .await?;
            let process = spawned.process_id;
            self.link_agent(id, process, &job.thread);
            if spawned.state == SubagentPhase::Queued {
                self.job_set_status_line(id, WAITING_IN_LINE)?;
                // It may have started before its job said that it waits.
                self.hub().left_line(process);
            }
            self.replaced(id, row)?;
            return Ok(process);
        };
        // The PTY would quietly start in the home folder instead.
        if !Path::new(&project.root).is_dir() {
            return Err(CoreError::InvalidInput(
                "the project's folder is gone".to_string(),
            ));
        }
        if let Some(process) = row.as_ref().map(|p| p.id) {
            if self.can_resume(process).await.unwrap_or(false) {
                match self.start_process(process).await {
                    Ok(()) | Err(CoreError::ProcessAlreadyRunning) => {
                        self.link_agent(id, process, &[]);
                        return Ok(process);
                    }
                    // Cleaned up just now.
                    Err(CoreError::ProcessNotFound) => row = None,
                    Err(e) => return Err(e),
                }
            }
        }
        let open = self.open_projects();
        let project_id = open
            .iter()
            .map(|open| &open.project)
            .find(|open| open.root == project.root)
            .and_then(|open| open.id)
            .ok_or(CoreError::ProjectNotFound)?;
        let (_, wsl) = self.project_root_and_backend(project_id)?;
        let spawn = |prompt, resume: Option<(String, String)>| {
            let (adapter_id, resume_session_id) = resume.unzip();
            AgentSpawn {
                project_id,
                adapter_id,
                name: Some(agent.name.clone()),
                prompt,
                todo_ids: Vec::new(),
                scratchpad_ids: Vec::new(),
                worktree: false,
                worktree_name: None,
                args_override: None,
                resume_session_id,
                suggest_worktree: false,
                subagent: None,
                subagent_lean: false,
                job: None,
                color: agent.color.clone(),
            }
        };
        // One that is still listed was tried above.
        let session = agent.session_id.filter(|_| row.is_none());
        if let Some(session) = session.filter(|s| session_memory::is_valid_session_id(s)) {
            if let Some(adapter) = self.adapter_with(&session, wsl).await {
                let spawn = spawn(None, Some((adapter, session)));
                let process = self.spawn_agent_inner(spawn).await?;
                self.link_agent(id, process, &[]);
                return Ok(process);
            }
        }
        let prompt = self.job_prompt(&job, &open, wsl);
        let process = self.spawn_agent_inner(spawn(Some(prompt), None)).await?;
        self.link_agent(id, process, &job.thread);
        self.replaced(id, row)?;
        Ok(process)
    }

    /// A new agent took over from the one in `old`.
    fn replaced(&self, id: JobId, old: Option<ProcessInfo>) -> CoreResult<()> {
        if let Some(old) = old {
            let _ = self.remove_process_row(old.id);
        }
        self.job_add_entry(id, ThreadFrom::Podium, NEW_AGENT)
    }

    /// Which adapter has this session stored.
    async fn adapter_with(
        &self,
        session: &str,
        wsl: Option<&'static crate::platform::WslBackend>,
    ) -> Option<String> {
        let (adapters, session) = (self.adapters.clone(), session.to_string());
        tokio::task::spawn_blocking(move || adapters.with_session(&session, wsl))
            .await
            .ok()?
            .map(|adapter| adapter.id().to_string())
    }

    /// Ask how to go on with a job whose agent could not start.
    fn resume_failed(&self, id: JobId, e: CoreError) -> CoreResult<()> {
        let why = match e {
            CoreError::InvalidInput(why) => why,
            e => e.to_string(),
        };
        let text = format!("The agent could not start again: {why}.");
        self.ask_to_resume(id, &text, TRY_AGAIN)
    }

    /// Ask to bring the agent back, with one button. The agent's own question
    /// stays: the answer to that brings it back as well.
    fn ask_to_resume(&self, id: JobId, text: &str, button: &str) -> CoreResult<()> {
        if self.jobs.get(id)?.summary.question.is_some() {
            return self.job_add_entry(id, ThreadFrom::Podium, text);
        }
        let (options, to) = ([button.to_string()], QuestionTo::You);
        self.jobs
            .ask_about(id, text, &options, Some(0), to, Some(Asked::Resume))
            .map(|_| ())
    }

    fn ask_to_go_on(&self, id: JobId) {
        let text = "Podium was closed while this agent was working.";
        warn(self.ask_to_resume(id, text, GO_ON));
    }

    /// Whether the agent of the job is in the list, running or not.
    pub(super) fn has_agent(&self, job: &JobSummary) -> bool {
        let process = job.agent.as_ref().and_then(|a| a.process_id);
        process.is_some_and(|p| self.process_info(p).is_some())
    }

    /// The agent in `process` as a job knows it.
    pub(super) fn job_agent(&self, process: ProcessId) -> Option<JobAgent> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let p = inner.processes.get(&process)?;
        Some(p.job_agent(Some(process)))
    }

    /// The job's agent is in `process` now. `knows`: the thread a new session
    /// was started with.
    pub(super) fn link_agent(&self, id: JobId, process: ProcessId, knows: &[ThreadEntry]) {
        if let Some(agent) = self.job_agent(process) {
            self.jobs.link(id, &agent, knows);
        }
    }

    /// Keep what the jobs know of their agents as it is: name, colour,
    /// session, and whether they are there at all.
    pub(super) fn follow_job_agents(&self) {
        // Held until the jobs are done: one that is linked meanwhile would
        // look removed.
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let agents = inner.processes.iter();
        let agents = agents.map(|(id, p)| (*id, p.job_agent(Some(*id))));
        self.jobs.follow_agents(&agents.collect());
    }

    /// `project` opened: bring back the agents that were at work when Podium
    /// closed and were not remembered (it crashed, say).
    pub(super) async fn pick_up_jobs(&self, project: ProjectId) {
        if !self.agent_settings.get().remember_sessions {
            return;
        }
        for (job, notes) in self.jobs.with_agent() {
            let here = job.project.as_ref().and_then(|p| p.id) == Some(project);
            if here && is_cut_off(&job, &notes) && !self.has_agent(&job) {
                warn(self.revive(job.id).await);
            }
        }
    }

    /// Watch over the agents on a job from now on. Call it once, on the async
    /// runtime, after the jobs and the settings are loaded and before a
    /// project opens: that brings agents back.
    pub fn watch_jobs(self: &Arc<Self>, config: JobWatchConfig) {
        // Agents only start by themselves when the user has them remembered.
        let remembers = self.agent_settings.get().remember_sessions;
        for (job, notes) in self.jobs.with_agent() {
            let recent = Utc::now() - job.updated_at < GO_ON_WITHIN;
            if is_cut_off(&job, &notes) && !(recent && remembers) {
                self.ask_to_go_on(job.id);
            }
        }
        let weak = Arc::downgrade(self);
        let mut events = self.subscribe_events();
        let mut ticker = tokio::time::interval(config.tick);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut watch = Watch::new(config);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    event = events.recv() => match event {
                        Ok(PodiumEvent::ProcessStatusChanged {
                            status: ProcessStatus::Exited { .. },
                            ..
                        }) => {}
                        Err(RecvError::Closed) => return,
                        // One that was missed is seen at the next tick.
                        _ => continue,
                    },
                    _ = ticker.tick() => {}
                }
                let Some(orchestrator) = weak.upgrade() else {
                    return;
                };
                watch.check(&orchestrator);
            }
        });
    }

    /// What the watch has to know about a process. `None` once Podium quits:
    /// what ends then was not stopped by anyone.
    fn look_at(&self, process: ProcessId) -> Option<Look> {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        if inner.shutting_down {
            return None;
        }
        let p = inner.processes.get(&process)?;
        let moments = [p.started_at, p.mail.last_sent, p.last_input];
        Some(Look {
            info: super::process_info_in(&inner, process)?,
            quiet: p.mail.is_quiet(),
            typed: p.last_input,
            untouched: moments.iter().flatten().map(Instant::elapsed).min(),
        })
    }

    /// The agent of a finished job goes. Its session stays with the job, so a
    /// message brings it back.
    async fn remove_done_agent(&self, id: JobId, process: ProcessId, idle: Duration) {
        // Held to the end: a message that comes in now waits, and starts it
        // again after that.
        let Ok(_reviving) = self.reviving_lock(id).try_lock_owned() else {
            return;
        };
        self.follow_session(process).await;
        let done = self.jobs.get(id).is_ok_and(|job| {
            let agent = job.summary.agent.and_then(|a| a.process_id);
            job.summary.state == JobState::Done && agent == Some(process)
        });
        // Looked at again right before the stop: the user may be back.
        let left = self.look_at(process).is_some_and(|look| look.left(idle));
        if !done || !left || request_stop(&self.inner, &self.events, process).is_err() {
            return;
        }
        if self.wait_until_stopped(process).await.is_ok() {
            let _ = self.remove_process(process).await;
        }
    }
}

struct Look {
    info: ProcessInfo,
    /// Nothing waits to be sent to it, by Podium or by the user.
    quiet: bool,
    /// When the user last typed into it.
    typed: Option<Instant>,
    /// How long since it started or last got anything.
    untouched: Option<Duration>,
}

impl Look {
    /// Whether neither the user nor Podium did anything with it for `idle`.
    fn left(&self, idle: Duration) -> bool {
        self.quiet && !self.info.viewing && self.untouched.is_none_or(|t| t >= idle)
    }
}

/// What the watch remembers between two looks.
struct Watch {
    config: JobWatchConfig,
    started: Instant,
    /// Agents that wait in their terminal.
    asking: HashMap<JobId, Asking>,
    /// The last exit that was dealt with.
    exits: HashMap<JobId, DateTime<Utc>>,
    crashes: HashMap<JobId, Instant>,
    /// Since when a job was seen `done`.
    done: HashMap<JobId, Instant>,
}

impl Watch {
    fn new(config: JobWatchConfig) -> Self {
        Self {
            config,
            started: Instant::now(),
            asking: HashMap::new(),
            exits: HashMap::new(),
            crashes: HashMap::new(),
            done: HashMap::new(),
        }
    }

    fn check(&mut self, orch: &Arc<Orchestrator>) {
        orch.follow_job_agents();
        let jobs = orch.jobs.with_agent();
        let runs = |job: &JobSummary| job.agent.as_ref().is_some_and(|a| a.process_id.is_some());
        let activity = match jobs.iter().any(|(job, _)| runs(job)) {
            true => orch.output_activity(),
            false => HashMap::new(),
        };
        let waiting = waiting_agents(orch, &activity);
        for (job, notes) in jobs {
            let Some(process) = job.agent.as_ref().and_then(|a| a.process_id) else {
                self.on_absent(orch, &job, &notes);
                continue;
            };
            let Some(look) = orch.look_at(process) else {
                continue;
            };
            match look.info.status {
                ProcessStatus::Exited {
                    code, stopped, at, ..
                } => {
                    if self.exits.insert(job.id, at) != Some(at) {
                        let left = look.typed.is_some_and(|t| t.elapsed() < LEFT_BY_USER);
                        let on_request = stopped || (code == Some(0) && left);
                        self.on_exit(orch, &job, &notes, on_request);
                        // An office agent goes after its result, also when a
                        // message for it was still waiting.
                        let phase = look.info.subagent.as_ref().map(|s| s.phase);
                        if phase == Some(SubagentPhase::Done) && !notes.unheard.is_empty() {
                            let (orch, id) = (Arc::clone(orch), job.id);
                            tokio::spawn(async move { warn(orch.revive(id).await) });
                        }
                    }
                }
                ProcessStatus::Running { .. } => {
                    let prompt = waiting.get(&process);
                    self.on_running(orch, &job, &notes, &look, activity.get(&process), prompt);
                }
                _ => {}
            }
        }
    }

    /// Its agent was at work when Podium closed, and is not back.
    fn on_absent(&self, orch: &Arc<Orchestrator>, job: &JobSummary, notes: &DispatchNotes) {
        let waited = self.started.elapsed() >= self.config.project_wait;
        if !is_cut_off(job, notes) || (job.project.is_some() && !waited) {
            return;
        }
        // Locked: on its way back.
        let Ok(_reviving) = orch.reviving_lock(job.id).try_lock_owned() else {
            return;
        };
        let back = |job: Job| orch.has_agent(&job.summary) || job.summary.question.is_some();
        if orch.jobs.get(job.id).map_or(true, back) {
            return;
        }
        if job.project.is_some() {
            orch.ask_to_go_on(job.id);
        } else {
            let (orch, id) = (Arc::clone(orch), job.id);
            tokio::spawn(async move { warn(orch.revive(id).await) });
        }
    }

    fn on_exit(
        &mut self,
        orch: &Arc<Orchestrator>,
        job: &JobSummary,
        notes: &DispatchNotes,
        on_request: bool,
    ) {
        let id = job.id;
        // One that already stood still has nothing to pick up.
        let silent =
            job.question.as_ref().is_some_and(|q| q.terminal) && notes.asked == Some(Asked::Silent);
        if on_request || silent {
            return orch.jobs.agent_stopped(id);
        }
        orch.jobs.cut_off(id);
        // Waiting for an answer, or finished: what the user writes brings it
        // back.
        if !at_work(orch, id) {
            return;
        }
        let window = self.config.crash_window;
        let before = self.crashes.insert(id, Instant::now());
        if before.is_some_and(|at| at.elapsed() < window) {
            return warn(orch.ask_to_resume(id, "The agent crashed again. Try again?", TRY_AGAIN));
        }
        let orch = Arc::clone(orch);
        tokio::spawn(async move {
            warn(orch.revive(id).await);
            // Unless it says that it waits in line.
            let job = orch.jobs.get(id).map(|job| job.summary);
            if job.is_ok_and(|j| j.state == JobState::Working && j.status_line != WAITING_IN_LINE) {
                warn(orch.job_set_status_line(id, RESTARTED));
            }
        });
    }

    fn on_running(
        &mut self,
        orch: &Arc<Orchestrator>,
        job: &JobSummary,
        notes: &DispatchNotes,
        look: &Look,
        activity: Option<&OutputActivity>,
        prompt: Option<&(Option<String>, Instant)>,
    ) {
        let id = job.id;
        if job.state != JobState::Done {
            self.done.remove(&id);
        }
        let in_terminal = job.question.as_ref().is_some_and(|q| q.terminal);
        // It asked the assistant, which has the question.
        if look.info.subagent.as_ref().map(|s| s.phase) == Some(SubagentPhase::Waiting) {
            return;
        }
        if let Some((asks, began)) = prompt {
            let asking = self.asking.entry(id).or_insert_with(Asking::new);
            asking.follow(look.typed, *began);
            asking.seen |= look.info.viewing;
            return warn(match asking.seen {
                true => orch.jobs.close_terminal(id),
                false => orch
                    .jobs
                    .ask_in_terminal(id, &prompt_text(asks.as_deref()), false),
            });
        }
        self.asking.remove(&id);
        let state = activity.and_then(|a| a.state);
        if in_terminal
            && (notes.asked != Some(Asked::Silent) || state == Some(ReportedState::Working))
        {
            return warn(orch.jobs.close_terminal(id));
        }

        let Some(idle) = idle_for(activity, look) else {
            return;
        };
        if job.state == JobState::Done {
            // Not while the user has only just read the result.
            let done = self.done.entry(id).or_insert_with(Instant::now).elapsed();
            let keep = self.config.keep_done;
            if look.left(keep) && idle.min(done) >= keep && look.info.subagent.is_none() {
                let (orch, process) = (Arc::clone(orch), look.info.id);
                tokio::spawn(async move { orch.remove_done_agent(id, process, keep).await });
            }
            return;
        }
        // Only one that says itself that it is idle: another may sit at a
        // prompt nobody saw, which would take the message for its answer.
        let stands_still = state == Some(ReportedState::Idle) && look.quiet;
        if !stands_still || idle < self.config.nudge_after {
            return;
        }
        match notes.owes {
            Owes::Result if orch.jobs.nudge(id) => orch.nudge_agent(id, look.info.id),
            Owes::Nudged if !look.info.viewing => {
                let text = "The agent stopped without a result.";
                warn(orch.jobs.ask_in_terminal(id, text, true));
            }
            _ => {}
        }
    }
}

/// How long the agent has had nothing to do; `None` while it works, also in
/// the background. One that reports nothing is idle while it prints nothing.
fn idle_for(activity: Option<&OutputActivity>, look: &Look) -> Option<Duration> {
    let activity = activity?;
    if activity.subagents > 0 || activity.shells > 0 {
        return None;
    }
    let ms = match activity.state {
        Some(ReportedState::Idle) => activity.state_ms.unwrap_or(0),
        None => activity.quiet_ms,
        Some(_) => return None,
    };
    let idle = Duration::from_millis(ms);
    Some(look.untouched.map_or(idle, |t| t.min(idle)))
}

/// Whether the job's agent was at work when it was cut off.
fn is_cut_off(job: &JobSummary, notes: &DispatchNotes) -> bool {
    job.state == JobState::Working && notes.go_on
}

fn at_work(orch: &Orchestrator, id: JobId) -> bool {
    orch.jobs
        .get(id)
        .is_ok_and(|job| job.summary.state == JobState::Working)
}

/// What Claude Code says it waits for, in plain words.
fn prompt_text(waiting_for: Option<&str>) -> String {
    let what = one_line(waiting_for.unwrap_or_default(), 100);
    let lower = what.to_lowercase();
    // "approve Bash", "permission: Bash", "permission to use Bash".
    let tool = ["approve ", "permission to use ", "permission: "]
        .iter()
        .find_map(|start| lower.starts_with(start).then(|| &what[start.len()..]));
    match (tool, lower.as_str()) {
        (Some(tool), _) => format!("Wants permission to use {tool}"),
        (_, "sandbox request") => "Wants permission to leave its sandbox".to_string(),
        (_, text) if text.contains("permission") => "Wants your permission to go on".to_string(),
        (_, "" | "input needed") => "Waits for your answer in its terminal".to_string(),
        (_, "dialog open") => "Has a dialog open in its terminal".to_string(),
        _ => format!("Waits in its terminal: {what}"),
    }
}

fn warn(result: CoreResult<()>) {
    if let Err(e) = result {
        tracing::warn!("could not update a job about its agent: {e}");
    }
}
