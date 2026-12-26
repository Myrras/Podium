//! The runs of routines ([`crate::routines`]): when one starts, what it starts
//! with, and what becomes of it.
//!
//! A run is a job of the user's own, held to the tools of its routine. Whether
//! a routine is busy follows from its jobs as they are stored, never from what
//! is remembered here, so neither a restart nor a lost event starts a second
//! one. See `docs/architecture/routines.md`.
//!
//! Lock order: the routines, then `inner`, then the jobs.

mod drafts;

pub(crate) use drafts::Proposal;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta, Utc};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;

use super::{Orchestrator, LOCK_POISONED};
use crate::agent::CLAUDE_CODE;
use crate::error::{CoreError, CoreResult};
use crate::events::PodiumEvent;
use crate::ids::{JobId, ProcessId, RoutineId};
use crate::inventory::{server_part, Inventories, Inventory, InventoryServer, ServerStatus};
use crate::jobs::{
    one_line, visible, Asked, DispatchNotes, JobProject, JobState, JobSummary, ThreadFrom, STOPPED,
};
use crate::platform::WslBackend;
use crate::routines::{
    self, JobRoutine, Kept, LastRun, Routine, RoutineFields, RoutineOutcome, RoutinePlace,
    RoutineRun, Run, MAX_ROUTINES,
};
use crate::tool_grant::{check_version, ToolGrant};

/// Most of a result the next run is told.
const MAX_FOUND_CHARS: usize = 1000;
const MAX_WHY_CHARS: usize = 300;

/// What a run of which the job is gone says.
const JOB_GONE: &str = "Its job is gone.";

type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Timings of the runs. Injectable so tests run in milliseconds.
#[derive(Clone)]
pub struct RoutineConfig {
    /// How often is looked whether one is due.
    pub tick: Duration,
    /// Between two that start by themselves: each starts a CLI and all its
    /// servers.
    pub gap: Duration,
    /// After Podium opened or the machine woke up, until the first one: the
    /// projects and the network have to be there.
    pub settle: Duration,
    /// The time.
    pub now: Clock,
}

impl Default for RoutineConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(5),
            gap: Duration::from_secs(15),
            settle: Duration::from_secs(60),
            now: Arc::new(Utc::now),
        }
    }
}

#[derive(Default)]
struct Store {
    /// `None` keeps them in memory.
    path: Option<PathBuf>,
    kept: Vec<Kept>,
}

/// The routines, and what the runs need to know of this run of Podium.
#[derive(Default)]
pub(super) struct Routines {
    store: Mutex<Store>,
    /// Those of which a run is being prepared, so it has no job yet.
    starting: Mutex<HashSet<RoutineId>>,
    clock: OnceLock<Clock>,
    /// With the command they were asked with.
    inventories: Mutex<Option<(String, Arc<Inventories>)>>,
}

impl Routines {
    fn now(&self) -> DateTime<Utc> {
        self.clock.get().map_or_else(Utc::now, |now| now())
    }

    /// Nobody else prepares a run of this one until this goes; `None` when
    /// somebody does.
    fn start(&self, id: RoutineId) -> Option<impl Drop + '_> {
        struct Until<'a>(&'a Routines, RoutineId);
        impl Drop for Until<'_> {
            fn drop(&mut self) {
                let mut starting = self.0.starting.lock().expect(LOCK_POISONED);
                starting.remove(&self.1);
            }
        }
        let first = self.starting.lock().expect(LOCK_POISONED).insert(id);
        first.then(|| Until(self, id))
    }
}

fn refused(why: impl Into<String>) -> CoreError {
    CoreError::InvalidInput(why.into())
}

fn find(kept: &mut [Kept], id: RoutineId) -> CoreResult<&mut Kept> {
    let found = kept.iter_mut().find(|routine| routine.id == id);
    found.ok_or_else(gone)
}

fn gone() -> CoreError {
    refused("this routine is gone")
}

/// What the routine says about the run that this job is, and why.
fn outcome(job: &JobSummary, notes: &DispatchNotes) -> (RoutineOutcome, Option<String>) {
    let failed = |why: &str| (RoutineOutcome::Failed, Some(one_line(why, MAX_WHY_CHARS)));
    match (job.state, &notes.asked) {
        (JobState::Ready | JobState::Done, _) => (RoutineOutcome::Done, None),
        _ if notes.stopped || job.status_line == STOPPED => failed("Its agent was stopped."),
        // Podium's own questions are about an agent that ended without a result.
        (
            JobState::NeedsYou,
            Some(
                Asked::Resume
                | Asked::Silent
                | Asked::Failed(_)
                | Asked::Start(_)
                | Asked::Project(_),
            ),
        ) => failed(job.question.as_ref().map_or("", |q| &q.text)),
        (JobState::NeedsYou, _) => (RoutineOutcome::NeedsYou, None),
        (JobState::Starting | JobState::Working, _) => (RoutineOutcome::Running, None),
    }
}

impl Orchestrator {
    /// Point the routines at their file (app data dir) and load them. Until
    /// this is called they are held in memory only. After the jobs, before
    /// [`Self::start_dispatcher`].
    pub fn set_routines_path(&self, path: PathBuf) {
        crate::agent::make_private(&path);
        let bad = path.with_extension("json.bad");
        crate::agent::make_private(&bad);
        let store = match routines::load(&path) {
            Ok(kept) => Store {
                path: Some(path),
                kept,
            },
            Err(why) => {
                let aside = std::fs::rename(&path, bad);
                tracing::warn!(
                    "routines file is unreadable ({why}), moved: {}",
                    aside.is_ok()
                );
                self.tell_lost(
                    "Podium could not read its routines, so none of them runs. The file is kept \
                     as routines.json.bad.",
                );
                Store {
                    // Else the next change would write over it.
                    path: aside.is_ok().then_some(path),
                    kept: Vec::new(),
                }
            }
        };
        *self.routines.store.lock().expect(LOCK_POISONED) = store;
        self.follow_runs();
    }

    /// Start the clock of the routines. Call it once, on the async runtime,
    /// after everything else is set up.
    pub fn start_routines(self: &Arc<Self>, config: RoutineConfig) {
        let _ = self.routines.clock.set(Arc::clone(&config.now));
        let mut events = self.subscribe_events();
        self.follow_runs();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let event = events.recv().await;
                let Some(orchestrator) = weak.upgrade() else {
                    return;
                };
                match event {
                    Ok(PodiumEvent::JobsChanged { .. }) => orchestrator.follow_runs(),
                    // The ids and names of the places.
                    Ok(
                        PodiumEvent::ProjectOpened { .. }
                        | PodiumEvent::ProjectUpdated { .. }
                        | PodiumEvent::ProjectClosed { .. },
                    ) => orchestrator.publish_routines(),
                    Err(RecvError::Lagged(_)) => {
                        orchestrator.follow_runs();
                        orchestrator.publish_routines();
                    }
                    Err(RecvError::Closed) => return,
                    Ok(_) => {}
                }
            }
        });

        let weak = Arc::downgrade(self);
        let settle = TimeDelta::from_std(config.settle).unwrap_or(TimeDelta::MAX);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(config.tick);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut last: Option<DateTime<Utc>> = None;
            let (mut not_before, mut next) = (Instant::now(), Instant::now());
            loop {
                ticker.tick().await;
                let Some(orchestrator) = weak.upgrade() else {
                    return;
                };
                let now = orchestrator.routines.now();
                // The machine slept, or Podium just opened.
                if last.is_none_or(|last| now - last > settle) {
                    not_before = Instant::now() + config.settle;
                }
                last = Some(now);
                let ready = Instant::now();
                if ready >= not_before && orchestrator.start_due_routine(now, ready >= next) {
                    next = Instant::now() + config.gap;
                }
            }
        });
    }

    /// Every routine, by name.
    pub fn routines_list(&self) -> Vec<Routine> {
        let store = self.routines.store.lock().expect(LOCK_POISONED);
        self.listed(&store.kept)
    }

    /// Store the user's routine, a new one without an `id`. It counts for the
    /// next run, not for one that goes on.
    pub fn routine_put(
        &self,
        id: Option<RoutineId>,
        fields: RoutineFields,
        on: bool,
    ) -> CoreResult<Routine> {
        let fields = self.check_fields(fields)?;
        let id = self.change_routines(|kept| match id {
            Some(id) => self.change_in(kept, id, fields, on),
            None => self.add_to(kept, RoutineId::new(), fields, on),
        })?;
        self.routine(id)
    }

    fn routine(&self, id: RoutineId) -> CoreResult<Routine> {
        let mut listed = self.routines_list().into_iter();
        listed.find(|routine| routine.id == id).ok_or_else(gone)
    }

    /// The fields as they are stored, whoever filled them in; the place is
    /// looked up when that happens.
    fn check_fields(&self, fields: RoutineFields) -> CoreResult<RoutineFields> {
        let fields = fields.checked()?;
        let wsl = self.routine_backend(&fields.place);
        fields.tools.grant().check_place(CLAUDE_CODE.id, wsl)?;
        Ok(fields)
    }

    fn change_in(
        &self,
        kept: &mut [Kept],
        id: RoutineId,
        mut fields: RoutineFields,
        on: bool,
    ) -> CoreResult<RoutineId> {
        let routine = find(kept, id)?;
        fields.place = self.place_to_keep(&fields.place, Some(&routine.fields.place))?;
        routine.change(fields, on, self.routines.now());
        Ok(id)
    }

    fn add_to(
        &self,
        kept: &mut Vec<Kept>,
        id: RoutineId,
        mut fields: RoutineFields,
        on: bool,
    ) -> CoreResult<RoutineId> {
        fields.place = self.place_to_keep(&fields.place, None)?;
        if kept.len() >= MAX_ROUTINES {
            return Err(refused(format!(
                "there are already {MAX_ROUTINES} routines"
            )));
        }
        kept.push(Kept::new(id, fields, on, self.routines.now()));
        Ok(id)
    }

    /// Have every schedule count from now, as if it was just switched on.
    pub(super) fn restart_schedules(&self) -> CoreResult<()> {
        let now = self.routines.now();
        self.change_routines(|kept| {
            for routine in kept {
                routine.since = now;
            }
            Ok(())
        })
    }

    /// Take a routine away. A run that goes on finishes.
    pub fn routine_remove(&self, id: RoutineId) -> CoreResult<()> {
        self.change_routines(|kept| {
            find(kept, id)?;
            kept.retain(|routine| routine.id != id);
            Ok(())
        })
    }

    /// Start a run now, also of one that is off. Refused while one goes on or
    /// waits for the user, and when a tool it needs is not there.
    pub async fn routine_run(&self, id: RoutineId) -> CoreResult<JobId> {
        self.start_run(id, true).await
    }

    /// The servers, tools and skills an agent has in `place`, which has to be
    /// open. `fresh` skips an answer from a moment ago.
    pub async fn routine_inventory(
        &self,
        place: &RoutinePlace,
        fresh: bool,
    ) -> CoreResult<Inventory> {
        let (folder, _) = self.routine_folder(place).map_err(refused)?;
        let found = self.inventories().of(&folder, ours(place), fresh).await;
        found.map_err(refused)
    }

    /// The caller, an agent on a run of a routine, says that it found nothing:
    /// its job is gone and nobody is told. `false` when there is something in
    /// the thread for the user after all, so it is a finished job like any
    /// other.
    pub(crate) fn job_found_nothing(&self, id: JobId) -> CoreResult<bool> {
        // Held until both are written: a look in between would find a run
        // without its job.
        let mut store = self.routines.store.lock().expect(LOCK_POISONED);
        if !self.jobs.take_run(id)? {
            return Ok(false);
        }
        self.end_run(&mut store, id, RoutineOutcome::Quiet, None);
        Ok(true)
    }

    /// The job of a run could not get an agent: the routine says why, and the
    /// job goes, or one that fails every few minutes would leave a pile of
    /// them. `false` for any other job, and for one the user wrote on. An
    /// error: the job could not be taken away, and nothing changed.
    pub(super) fn run_did_not_start(&self, id: JobId, why: &str) -> CoreResult<bool> {
        let mut store = self.routines.store.lock().expect(LOCK_POISONED);
        let run = self
            .jobs
            .get(id)
            .is_ok_and(|job| job.summary.routine.is_some() && job.summary.agent.is_none());
        let gone = run && self.jobs.take_run(id)?;
        if gone {
            self.end_run(&mut store, id, RoutineOutcome::Failed, Some(why));
        }
        Ok(gone)
    }

    /// Take the agent of a run that found nothing away as well, once the call
    /// it said so in can have finished.
    pub(crate) fn clear_quiet_agent(self: &Arc<Self>, process: ProcessId) {
        let orchestrator = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(orchestrator.subagent_config.report_grace).await;
            if let Err(e) = orchestrator.retire(process).await {
                tracing::warn!("the agent of a run that is over could not be removed: {e}");
            }
        });
    }

    /// Write down how the run with job `id`, which is gone, ended.
    fn end_run(&self, store: &mut Store, id: JobId, ended: RoutineOutcome, why: Option<&str>) {
        let mut kept = store.kept.clone();
        for routine in &mut kept {
            let its = |run: &&mut RoutineRun| run.job == Some(id);
            let Some(run) = routine.runs.iter_mut().find(its) else {
                continue;
            };
            run.outcome = ended;
            run.job = None;
            run.why = why.map(|why| one_line(why, MAX_WHY_CHARS));
            if ended == RoutineOutcome::Quiet {
                routine.last = Some(LastRun {
                    at: run.at,
                    found: None,
                });
            }
            routine.settle();
        }
        self.keep(store, kept);
    }

    /// Have the routines say what their runs are at, by the jobs of those.
    fn follow_runs(&self) {
        let mut store = self.routines.store.lock().expect(LOCK_POISONED);
        let jobs = self.jobs.runs();
        let mut kept = store.kept.clone();
        for routine in &mut kept {
            for run in &mut routine.runs {
                let Some(id) = run.job else { continue };
                let job = jobs.iter().find(|(job, _)| job.id == id);
                let Some((job, notes)) = job else {
                    run.job = None;
                    if run.outcome.goes_on() {
                        (run.outcome, run.why) = (RoutineOutcome::Failed, Some(JOB_GONE.into()));
                    }
                    continue;
                };
                let (now, why) = outcome(job, notes);
                // Closed since, without a result: see `clear_old_runs`.
                let closed = job.state == JobState::Done;
                if (now, &why) == (run.outcome, &run.why)
                    || (run.outcome == RoutineOutcome::Failed && closed)
                {
                    continue;
                }
                (run.outcome, run.why) = (now, why);
                if now == RoutineOutcome::Done
                    && routine.last.as_ref().is_none_or(|last| last.at <= run.at)
                {
                    routine.last = Some(LastRun {
                        at: run.at,
                        found: self.result_of(id),
                    });
                }
            }
            // Podium closed between storing the job and this.
            for (job, notes) in &jobs {
                let its = job.routine.as_ref().is_some_and(|r| r.id == routine.id);
                let known = routine.runs.iter().any(|run| run.job == Some(job.id));
                let (outcome, why) = outcome(job, notes);
                if its && !known && outcome.goes_on() {
                    routine.add(RoutineRun {
                        at: job.created_at,
                        outcome,
                        job: Some(job.id),
                        why,
                    });
                }
            }
        }
        self.keep(&mut store, kept);
    }

    /// The start of the last thing the agent on this job handed in, as far as
    /// the user can see it: the next run reads it, and what one was talked into
    /// must not go from run to run without them.
    fn result_of(&self, id: JobId) -> Option<String> {
        let thread = self.jobs.get(id).ok()?.thread;
        let result = thread.iter().rfind(|e| e.from == ThreadFrom::Agent)?;
        let shown = without_markup(&visible(&result.text));
        Some(shown.chars().take(MAX_FOUND_CHARS).collect())
    }

    /// Start the routine that is due the longest, if there is one, and have the
    /// ones that cannot start now say so. At most one at a time: each starts a
    /// CLI with all its servers, twice. None yet when `may_start` is not set: it
    /// stays due.
    fn start_due_routine(self: &Arc<Self>, now: DateTime<Utc>, may_start: bool) -> bool {
        if self.inner.lock().expect(LOCK_POISONED).shutting_down || !self.assistant_enabled() {
            return false;
        }
        let mut due: Vec<(DateTime<Utc>, RoutineId)> = Vec::new();
        let looked = self.change_routines(|kept| {
            for routine in kept {
                routine.heed_clock(now);
                let at = routine.next_run(now, &Local).filter(|at| *at <= now);
                due.extend(at.map(|at| (at, routine.id)));
            }
            Ok(())
        });
        if looked.is_err() {
            return false;
        }
        due.sort_by_key(|(at, _)| *at);
        for (_, id) in due {
            let busy = self.busy(id);
            if busy.is_none() && !may_start {
                continue;
            }
            // Before anything starts, and nothing starts when it cannot be
            // written: what was due once must never be so again.
            let turn = self.change_routines(|kept| {
                let routine = find(kept, id)?;
                routine.since = now;
                if let Some(why) = busy {
                    routine.add(skipped(now, why));
                }
                Ok(())
            });
            if turn.is_err() || busy.is_some() {
                continue;
            }
            let orchestrator = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(e) = orchestrator.start_run(id, false).await {
                    tracing::debug!("a routine did not run: {e}");
                }
            });
            return true;
        }
        false
    }

    /// Why no run of this routine can start next to what it is at.
    fn busy(&self, id: RoutineId) -> Option<&'static str> {
        let jobs = self.jobs.runs();
        let its = jobs
            .iter()
            .filter(|(job, _)| job.routine.as_ref().is_some_and(|r| r.id == id));
        let mut outcomes = its.map(|(job, notes)| outcome(job, notes).0);
        outcomes.find_map(|outcome| match outcome {
            RoutineOutcome::Running => Some("The last run is still going."),
            RoutineOutcome::NeedsYou => Some("The last run waits for you."),
            _ => None,
        })
    }

    /// Get everything ready for a run and start it. What stands in the way is
    /// written down as a skipped one, except for the user, who is told, that
    /// one goes on already.
    async fn start_run(&self, id: RoutineId, by_hand: bool) -> CoreResult<JobId> {
        let Some(_starting) = self.routines.start(id) else {
            return Err(refused("a run of this routine is starting"));
        };
        loop {
            let fields = {
                let mut store = self.routines.store.lock().expect(LOCK_POISONED);
                find(&mut store.kept, id)?.fields.clone()
            };
            if let Some(why) = self.busy(id) {
                // By hand the user is told; by the clock only the history can.
                if !by_hand {
                    self.skip_run(id, why, by_hand);
                }
                return Err(refused(why));
            }
            let ready = match self.prepare_run(&fields).await {
                Ok(grant) => self.clear_old_runs(id).await.map(|()| grant),
                Err(why) => Err(why),
            };
            let made = match ready {
                Ok(grant) => self.make_run(id, &fields, grant, by_hand),
                Err(why) => Err(refused(why)),
            };
            match made {
                Ok(Some(job)) => return Ok(job),
                Ok(None) => {}
                Err(e) => {
                    let why = match &e {
                        CoreError::InvalidInput(why) => why.clone(),
                        e => format!("{}.", sentence(&e.to_string())),
                    };
                    self.skip_run(id, &why, by_hand);
                    return Err(e);
                }
            }
        }
    }

    /// Write down that no run came of this turn, unless Podium is stopping or
    /// the user is why: they removed or switched off the routine, or the
    /// assistant, meanwhile.
    fn skip_run(&self, id: RoutineId, why: &str, by_hand: bool) {
        if self.inner.lock().expect(LOCK_POISONED).shutting_down {
            return;
        }
        let mut store = self.routines.store.lock().expect(LOCK_POISONED);
        let mut kept = store.kept.clone();
        let its = kept.iter_mut().find(|routine| routine.id == id);
        if let Some(routine) = its.filter(|r| by_hand || (r.on && self.assistant_enabled())) {
            routine.add(skipped(self.routines.now(), why));
        }
        // Also when it cannot be saved: a full disk is one of the reasons.
        self.keep(&mut store, kept);
    }

    /// Start a run of the routine as a job. `None` when the user changed the
    /// routine since `fields`: what they took away must not run any more.
    fn make_run(
        &self,
        id: RoutineId,
        fields: &RoutineFields,
        grant: ToolGrant,
        by_hand: bool,
    ) -> CoreResult<Option<JobId>> {
        if self.inner.lock().expect(LOCK_POISONED).shutting_down {
            return Err(CoreError::ShuttingDown);
        }
        let project = match &fields.place {
            RoutinePlace::Office => None,
            RoutinePlace::Project { root, name, .. } => {
                let open = self.open_job_project(root).and_then(|project| project.id);
                Some(open.ok_or_else(|| refused(format!("{name} is not open in Podium.")))?)
            }
        };
        // Held from the last look at the routine until its run is written down.
        let mut store = self.routines.store.lock().expect(LOCK_POISONED);
        let mut kept = store.kept.clone();
        let routine = find(&mut kept, id)?;
        if !by_hand && !routine.on {
            return Err(refused("this routine was switched off"));
        }
        // Since its turn came: getting ready takes seconds.
        if !by_hand && !self.assistant_enabled() {
            return Err(refused("the assistant was switched off"));
        }
        if routine.fields != *fields {
            return Ok(None);
        }
        let run = Run {
            routine: JobRoutine {
                id,
                name: fields.name.clone(),
            },
            model: fields.model,
            last: routine.last.clone(),
        };
        let job = self.job_create_with_tools(&fields.prompt, project, grant, Some(run))?;
        routine.add(RoutineRun {
            at: self.routines.now(),
            outcome: RoutineOutcome::Running,
            job: Some(job.id),
            why: None,
        });
        self.keep(&mut store, kept);
        Ok(Some(job.id))
    }

    /// Stop the agents of the runs that are over: one can still be at work, on
    /// the same things as the new one. A run with a result keeps its job, and
    /// what the user writes there brings its agent back. One without is closed,
    /// or its button would do that beside the new one.
    async fn clear_old_runs(&self, id: RoutineId) -> Result<(), String> {
        const STAYS: &str = "The last run could not be stopped.";
        const TYPED: &str = "You are at work in the terminal of the last run.";
        // Its outcome when it is over, and its agent when that is there.
        let over = |job: &JobSummary, notes: &DispatchNotes| {
            let its = job.routine.as_ref().is_some_and(|r| r.id == id);
            let outcome = outcome(job, notes).0;
            let agent = job.agent.as_ref().and_then(|agent| agent.process_id);
            let agent = agent.filter(|p| self.process_info(*p).is_some());
            (its && !outcome.goes_on()).then_some((outcome, agent))
        };
        for (summary, notes) in self.jobs.runs() {
            if matches!(
                over(&summary, &notes),
                None | Some((RoutineOutcome::Done, None))
            ) {
                continue;
            }
            let job = summary.id;
            // Held to the end: nothing brings its agent back from here on. Asked
            // again before the end: the user may have had it go on just now.
            let _reviving = self.reviving(job).await;
            let still = || {
                let job = self.jobs.get(job).ok()?;
                over(&job.summary, &job.dispatch)
            };
            if let Some((outcome, Some(process))) = still() {
                if outcome == RoutineOutcome::Done && self.typed_since_result(job, process) {
                    return Err(TYPED.to_string());
                }
                self.follow_session(process).await;
                let stopped = self.retire(process).await;
                stopped.map_err(|_| STAYS.to_string())?;
            }
            if matches!(still(), Some((RoutineOutcome::Failed, _))) {
                let why = "The next run of this routine took over.";
                let closed = self.jobs.close(job, why, |_| {});
                closed.map_err(|_| STAYS.to_string())?;
            }
        }
        match self.busy(id) {
            Some(why) => Err(why.to_string()),
            None => Ok(()),
        }
    }

    /// Whether the user went on in the terminal of a finished run: its job does
    /// not show that.
    fn typed_since_result(&self, id: JobId, process: ProcessId) -> bool {
        let thread = self.jobs.get(id).map(|job| job.thread).unwrap_or_default();
        let result = thread.iter().rfind(|entry| entry.from == ThreadFrom::Agent);
        let since = result.and_then(|result| (Utc::now() - result.at).to_std().ok());
        let typed = self.last_user_input(process).map(|at| at.elapsed());
        typed.is_some_and(|typed| since.is_some_and(|since| typed < since))
    }

    /// The tools for a run of a routine with these `fields`, held against what
    /// is there at this moment; or why it cannot run. Nothing here costs
    /// anything: no model is asked.
    async fn prepare_run(&self, fields: &RoutineFields) -> Result<ToolGrant, String> {
        let (folder, wsl) = self.routine_folder(&fields.place)?;
        let said = |e: CoreError| match e {
            CoreError::InvalidInput(why) => format!("{}.", sentence(&why)),
            e => format!("{}.", sentence(&e.to_string())),
        };
        let grant = fields.tools.grant();
        grant.check_place(CLAUDE_CODE.id, wsl).map_err(said)?;
        let there = self
            .inventories()
            .of(&folder, ours(&fields.place), true)
            .await;
        let there = there.map_err(|why| format!("{}.", sentence(why)))?;
        let version = format!("{} (Claude Code)", there.cli_version);
        check_version(Some(&version)).map_err(said)?;
        with_denied(grant, &there)
    }

    /// Where a routine in `place` runs, ready for the CLI, which runs the hooks
    /// and servers of a folder without asking: only an open project, and the
    /// office without what an agent may have left there.
    fn routine_folder(
        &self,
        place: &RoutinePlace,
    ) -> Result<(PathBuf, Option<&'static WslBackend>), String> {
        match place {
            RoutinePlace::Office => {
                self.hub().scrub_workspace();
                let inner = self.inner.lock().expect(LOCK_POISONED);
                let scope = inner.assistant_scope.as_ref();
                let scope = scope.ok_or("The Front office is not set up.")?;
                Ok((scope.root.clone(), scope.wsl))
            }
            RoutinePlace::Project { root, name, .. } => {
                let closed = || format!("{name} is not open in Podium.");
                let project = self.open_job_project(root).ok_or_else(closed)?;
                let id = project.id.ok_or_else(closed)?;
                let (root, wsl) = self.project_root_and_backend(id).map_err(|_| closed())?;
                match root.is_dir() {
                    true => Ok((root, wsl)),
                    false => Err(format!("The folder of {name} is gone.")),
                }
            }
        }
    }

    /// The WSL backend that an agent in `place` runs on, as far as is known now.
    fn routine_backend(&self, place: &RoutinePlace) -> Option<&'static WslBackend> {
        let project = place.root().and_then(|root| self.open_job_project(root));
        match project.and_then(|project| project.id) {
            Some(id) => self.project_root_and_backend(id).ok()?.1,
            None => crate::platform::wsl(),
        }
    }

    fn open_job_project(&self, root: &str) -> Option<JobProject> {
        let mut open = self.open_projects().into_iter();
        open.find(|open| open.project.root == root)
            .map(|open| open.project)
    }

    /// Where the user has a routine run, as it is stored: a project that is
    /// open, or the one that was there already.
    fn place_to_keep(
        &self,
        place: &RoutinePlace,
        before: Option<&RoutinePlace>,
    ) -> CoreResult<RoutinePlace> {
        let RoutinePlace::Project { root, .. } = place else {
            return Ok(RoutinePlace::Office);
        };
        if let Some(open) = self.open_job_project(root) {
            return Ok(RoutinePlace::Project {
                id: None,
                root: open.root,
                name: open.name,
            });
        }
        let before = before.filter(|before| before.root() == Some(root));
        before
            .cloned()
            .ok_or_else(|| refused("the project of a routine has to be open in Podium"))
    }

    /// What asks the CLI that agents are started with.
    fn inventories(&self) -> Arc<Inventories> {
        let settings = self.agent_settings.get();
        let command = settings.override_for(CLAUDE_CODE.id);
        let command = command.and_then(|o| o.command.clone());
        let command = command.unwrap_or_else(|| "claude".to_string());
        let mut known = self.routines.inventories.lock().expect(LOCK_POISONED);
        match &*known {
            Some((with, inventories)) if *with == command => Arc::clone(inventories),
            _ => {
                let inventories = Arc::new(Inventories::new(command.clone()));
                *known = Some((command, Arc::clone(&inventories)));
                inventories
            }
        }
    }

    /// Change the routines. Saved before it counts: a failed write changes
    /// nothing.
    fn change_routines<T>(
        &self,
        change: impl FnOnce(&mut Vec<Kept>) -> CoreResult<T>,
    ) -> CoreResult<T> {
        let mut store = self.routines.store.lock().expect(LOCK_POISONED);
        let mut kept = store.kept.clone();
        let result = change(&mut kept)?;
        if kept != store.kept {
            routines::save(store.path.as_ref(), &kept)?;
            store.kept = kept;
            self.publish_kept(&store);
        }
        Ok(result)
    }

    /// [`Self::change_routines`] for what happened to a run: that stays true
    /// when it cannot be saved.
    fn keep(&self, store: &mut Store, kept: Vec<Kept>) {
        if kept == store.kept {
            return;
        }
        if let Err(e) = routines::save(store.path.as_ref(), &kept) {
            tracing::warn!("saving the routines failed: {e}");
        }
        store.kept = kept;
        self.publish_kept(store);
    }

    /// [`Self::change_routines`] together with something else: `change` gets what
    /// saves `kept`, and can still fail after that. Then the old list goes back
    /// on disk, or the next start of Podium would run what the user was told did
    /// not work. When that fails too, the user sees what is on disk.
    fn keep_with(
        &self,
        store: &mut Store,
        kept: Vec<Kept>,
        change: impl FnOnce(&mut dyn FnMut() -> CoreResult<()>) -> CoreResult<()>,
    ) -> CoreResult<()> {
        let path = store.path.as_ref();
        let mut saved = false;
        let done = change(&mut || {
            if kept != store.kept {
                routines::save(path, &kept)?;
                saved = true;
            }
            Ok(())
        });
        if saved && (done.is_ok() || routines::save(path, &store.kept).is_err()) {
            store.kept = kept;
            self.publish_kept(store);
        }
        done
    }

    pub(super) fn publish_routines(&self) {
        self.publish_kept(&self.routines.store.lock().expect(LOCK_POISONED));
    }

    /// While the routines are held, so they arrive in the order they changed.
    fn publish_kept(&self, store: &Store) {
        let routines = self.listed(&store.kept);
        self.events
            .publish(PodiumEvent::RoutinesChanged { routines });
    }

    fn listed(&self, kept: &[Kept]) -> Vec<Routine> {
        let open: HashMap<String, JobProject> = self
            .open_projects()
            .into_iter()
            .map(|open| (open.project.root.clone(), open.project))
            .collect();
        let now = self.routines.now();
        let paused = !self.assistant_enabled();
        let mut listed: Vec<Routine> = kept
            .iter()
            .map(|routine| {
                let mut fields = routine.fields.clone();
                if let RoutinePlace::Project { id, root, name } = &mut fields.place {
                    if let Some(project) = open.get(root) {
                        (*id, *name) = (project.id, project.name.clone());
                    }
                }
                Routine {
                    id: routine.id,
                    fields,
                    on: routine.on,
                    paused: routine.on && paused,
                    next_run: routine.next_run(now, &Local).filter(|_| !paused),
                    runs: routine.runs.clone(),
                }
            })
            .collect();
        listed.sort_by_key(|routine| (routine.fields.name.to_lowercase(), routine.id.to_string()));
        listed
    }
}

/// Whether the folder of `place` is Podium's own.
fn ours(place: &RoutinePlace) -> bool {
    *place == RoutinePlace::Office
}

fn skipped(at: DateTime<Utc>, why: &str) -> RoutineRun {
    RoutineRun {
        at,
        outcome: RoutineOutcome::Skipped,
        job: None,
        why: Some(one_line(why, MAX_WHY_CHARS)),
    }
}

/// `text` without what the thread, which shows it as Markdown, leaves out: where
/// a link goes and its title, what a link refers to, a footnote nobody points at,
/// the words behind a code fence. HTML comments go too. In doubt it takes away.
fn without_markup(text: &str) -> String {
    let mut left = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, comment)) = rest.split_once("<!--") {
        left.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    left.push_str(rest);

    let blank = |line: &str| line.trim().is_empty();
    // In a list or a quote.
    let bare = |line: &str| {
        let mark = |c: char| c.is_whitespace() || ">-*+.)0123456789".contains(c);
        line.trim_start_matches(mark).to_string()
    };
    let lines: Vec<&str> = left.lines().collect();
    let mut shown = String::with_capacity(left.len());
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        let paragraph = lines[at..].iter().take_while(|line| !blank(line));
        let paragraph: Vec<String> = paragraph.map(|line| bare(line)).collect();
        if is_definition(&paragraph.join("\n")) {
            at += paragraph.len();
            // What is indented can still be a part of it.
            while at < lines.len() && (blank(lines[at]) || lines[at].starts_with([' ', '\t'])) {
                at += 1;
            }
            shown.push('\n');
            continue;
        }
        let words = bare(line);
        let words = words.trim_start_matches(['`', '~']);
        let fence = line.len() - words.len();
        let whole = match &line[..fence] {
            // Not a fence but code in a line, with this in it.
            marks if marks.ends_with("```") => words.contains('`'),
            marks => !marks.ends_with("~~~"),
        };
        shown.push_str(if whole { line } else { &line[..fence] });
        shown.push('\n');
        at += 1;
    }
    without_targets(shown.trim())
}

/// Whether this paragraph begins with `[name]: where "title"` or `[^note]: …`.
fn is_definition(paragraph: &str) -> bool {
    let Some(label) = paragraph.strip_prefix('[') else {
        return false;
    };
    let Some(end) = end_of(label, ']') else {
        return false;
    };
    let Some(about) = label[end..].strip_prefix(':') else {
        return false;
    };
    let about = about.trim_start();
    let about = match about.strip_prefix('<') {
        Some(place) => end_of(place, '>').map_or("", |end| &place[end..]),
        None => about.trim_start_matches(|c: char| !c.is_whitespace()),
    };
    let title = about.trim_start_matches([' ', '\t']);
    label.starts_with('^') || title.is_empty() || title.starts_with(['\n', '"', '\'', '('])
}

/// `[text](where "title")` and `[text][name]` as `[text]`.
fn without_targets(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("](").into_iter().chain(rest.find("][")).min() {
        shown.push_str(&rest[..=at]);
        let target = &rest[at + 2..];
        let end = match rest[at + 1..].starts_with('(') {
            true => end_of(target, ')'),
            false => end_of(target, ']'),
        };
        // Not closed: no link, or one that is read here in another way.
        let end = end.or_else(|| target.find("\n\n"));
        rest = end.map_or("", |end| &target[end..]);
    }
    shown.push_str(rest);
    shown
}

/// Right after the `close` that ends what `text` is in the middle of, past
/// escapes, pairs of `(` and `)`, and a title or place between its own marks.
fn end_of(text: &str, close: char) -> Option<usize> {
    let (mut depth, mut mark, mut before) = (0, None, ' ');
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match (c, mark) {
            ('\\', _) => {
                chars.next();
            }
            (_, Some(end)) => mark = mark.filter(|_| c != end),
            (_, None) if c == close && depth == 0 => return Some(at + c.len_utf8()),
            ('"' | '\'', None) if close == ')' && before.is_whitespace() => mark = Some(c),
            ('<', None) if close == ')' && at == 0 => mark = Some('>'),
            ('(', None) if close == ')' => depth += 1,
            (')', None) if close == ')' => depth -= 1,
            _ => {}
        }
        before = c;
    }
    None
}

/// `why` as the start of a sentence, without the end.
fn sentence(why: &str) -> String {
    let mut chars = why.trim_end_matches('.').chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

/// How the names of the tools of this server begin.
fn prefix(server: &str) -> String {
    format!("mcp__{}__", server_part(server))
}

/// Why this server has no tools now; `None` when it is connected.
fn not_there(server: &InventoryServer) -> Option<String> {
    let name = &server.name;
    match server.status {
        ServerStatus::Connected => None,
        ServerStatus::Pending => Some(format!("{name} did not connect in time.")),
        ServerStatus::Failed => Some(format!("{name} could not be reached.")),
        ServerStatus::NeedsAuth => Some(format!("{name} wants you to sign in again.")),
        ServerStatus::Disabled => Some(format!("{name} is switched off in Claude Code.")),
        ServerStatus::NotApproved => Some(format!(
            "{name} is not approved in Claude Code yet: start an agent in the project and say yes \
             when Claude Code asks about it."
        )),
    }
}

/// `grant` with everything in `there` that was not chosen denied by name, or
/// what is missing of what was.
fn with_denied(mut grant: ToolGrant, there: &Inventory) -> Result<ToolGrant, String> {
    for tool in &grant.mcp {
        if there
            .servers
            .iter()
            .any(|server| server.tools.iter().any(|t| t.name == *tool))
        {
            continue;
        }
        let its = there
            .servers
            .iter()
            .filter(|server| tool.starts_with(&prefix(&server.name)));
        // Of `a` and `a__b` it is the longest.
        let Some(server) = its.max_by_key(|server| server.name.len()) else {
            return Err(format!("The MCP server of {tool} is not there."));
        };
        let name = &server.name;
        let label = tool.strip_prefix(&prefix(name)).unwrap_or(tool);
        let gone = || format!("{name} has no tool {label} any more.");
        return Err(not_there(server).unwrap_or_else(gone));
    }
    // What cannot be the name of one is left to the rest of the lock.
    let fits = |denied: ToolGrant| denied.check().is_ok();
    for server in &there.servers {
        let (chosen, others): (Vec<_>, Vec<_>) = server
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .partition(|tool| grant.mcp.contains(tool));
        if chosen.is_empty() {
            grant.denied_servers.push(server.name.clone());
        }
        grant.denied_tools.extend(others);
    }
    grant.denied_project_servers = there.unapproved.clone();
    grant.denied_servers.retain(|name| {
        fits(ToolGrant {
            denied_servers: vec![name.clone()],
            ..ToolGrant::default()
        })
    });
    grant.denied_tools.retain(|name| {
        fits(ToolGrant {
            denied_tools: vec![name.clone()],
            ..ToolGrant::default()
        })
    });
    Ok(grant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::{InventoryServer, InventoryTool};
    use crate::routines::{RoutineModel, RoutineSchedule, RoutineTools};

    fn server(name: &str, status: ServerStatus, tools: &[&str]) -> InventoryServer {
        let tool = |tool: &&str| InventoryTool {
            name: format!("mcp__{}__{tool}", server_part(name)),
            label: tool.to_string(),
            reads: false,
        };
        InventoryServer {
            name: name.to_string(),
            status,
            tools: tools.iter().map(tool).collect(),
        }
    }

    #[test]
    fn what_was_not_chosen_is_denied_by_name() {
        use ServerStatus::*;
        let there = Inventory {
            cli_version: "2.1.358".to_string(),
            servers: vec![
                server("claude.ai Slack", Connected, &["read", "send"]),
                server("notes", Connected, &["look"]),
                server("notes__old", NeedsAuth, &[]),
                server("shared", NotApproved, &[]),
            ],
            skills: vec![],
            // The user has one of their own with that name too.
            unapproved: vec!["notes".to_string(), "shared".to_string()],
        };
        let chosen = |tools: &[&str]| {
            let grant = ToolGrant {
                mcp: tools.iter().map(|tool| tool.to_string()).collect(),
                ..ToolGrant::default()
            };
            with_denied(grant, &there)
        };
        let grant = chosen(&["mcp__claude_ai_Slack__read"]).unwrap();
        assert_eq!(grant.mcp, ["mcp__claude_ai_Slack__read"]);
        let denied = ["mcp__claude_ai_Slack__send", "mcp__notes__look"];
        assert_eq!(grant.denied_tools, denied);
        assert_eq!(grant.denied_servers, ["notes", "notes__old", "shared"]);
        let own = chosen(&["mcp__notes__look"]).unwrap();
        assert_eq!(own.denied_project_servers, ["notes", "shared"]);
        assert!(!own.denied_servers.contains(&"notes".to_string()));

        for (tool, why) in [
            ("mcp__notes__gone", "notes has no tool gone any more."),
            (
                "mcp__notes__old__look",
                "notes__old wants you to sign in again.",
            ),
            (
                "mcp__shared__look",
                "shared is not approved in Claude Code yet: start an agent in the project and say \
                 yes when Claude Code asks about it.",
            ),
            (
                "mcp__mail__send",
                "The MCP server of mcp__mail__send is not there.",
            ),
        ] {
            assert_eq!(chosen(&[tool]).unwrap_err(), why);
        }
    }

    #[test]
    fn the_next_run_reads_only_what_the_user_can_see() {
        for (text, seen) in [
            (
                "Two orders wait.\n\n- [ ] one\n- [x] two",
                "Two orders wait.\n\n- [ ] one\n- [x] two",
            ),
            ("[Order 12]: waits since May", "[Order 12]: waits since May"),
            ("a <!-- SECRET --> b <!-- SECRET", "a  b"),
            ("a [b](https://shop.example \"SECRET\") c", "a [b] c"),
            ("a [b](<x y> 'SECRET)') c (d)", "a [b] c (d)"),
            ("a [b](x (SECRET \\) SECRET)) c", "a [b] c"),
            (
                "a [b][SECRET] c\n\n[SECRET]: https://shop.example",
                "a [b] c",
            ),
            ("a [b](x \"SECRET\n\nc", "a [b]\n\nc"),
            (
                "a\n\n[x]: https://shop.example \"SECRET\nSECRET\"\n\nb",
                "a\n\n\nb",
            ),
            (
                "a\n\n[x\ny]:\n<https://shop.example>\n'SECRET'\n\nb",
                "a\n\n\nb",
            ),
            ("- a\n\n> 1. [x]: SECRET\n\nb", "- a\n\n\nb"),
            ("a\n\n[^1]: SECRET\n\n    SECRET\n\nb", "a\n\n\nb"),
            (
                "```sh SECRET\nls\n```\n~~~~ `SECRET\nx\n~~~~",
                "```\nls\n```\n~~~~\nx\n~~~~",
            ),
            ("```one line``` é", "```one line``` é"),
        ] {
            assert_eq!(without_markup(text), seen, "{text}");
        }
    }

    fn office_fields() -> RoutineFields {
        RoutineFields {
            name: "Questions".to_string(),
            prompt: "Look for questions".to_string(),
            place: RoutinePlace::Office,
            schedule: RoutineSchedule::Hand,
            tools: RoutineTools::default(),
            model: RoutineModel::Haiku,
        }
    }

    fn orchestrator_on(dir: &std::path::Path) -> Orchestrator {
        let orchestrator = Orchestrator::new();
        orchestrator.set_jobs_path(dir.join("jobs.json"));
        orchestrator.set_routines_path(dir.join("routines.json"));
        orchestrator
    }

    #[test]
    #[cfg_attr(windows, ignore = "no routine is saved on Windows")]
    fn a_yes_that_failed_half_way_does_nothing_and_a_no_stays_no() {
        use crate::jobs::JobOrigin;
        use crate::routines::{DraftAction, RoutineDraft};

        let dir = tempfile::tempdir().unwrap();
        let orch = orchestrator_on(dir.path());
        let timed = |minutes| RoutineFields {
            schedule: RoutineSchedule::Every {
                minutes,
                days: vec![],
                from: None,
                to: None,
            },
            ..office_fields()
        };
        let there = orch.routine_put(None, timed(5), true).unwrap();
        let about = Some(JobRoutine {
            id: there.id,
            name: there.fields.name.clone(),
        });
        // The jobs cannot be saved while this is in the way.
        let in_the_way = dir.path().join("jobs.json.tmp");
        for (action, fields) in [
            (DraftAction::Create, Some(timed(1))),
            (DraftAction::Create, Some(timed(3))),
            (DraftAction::Change, Some(timed(2))),
            (DraftAction::Remove, None),
            (DraftAction::Off, None),
        ] {
            let new = action == DraftAction::Create;
            let draft = RoutineDraft {
                id: RoutineId::new(),
                action,
                routine: about.clone().filter(|_| !new),
                before: (!new).then(|| there.fields.clone()),
                fields: fields.clone(),
                tools: None,
                why: None,
            };
            let made = orch.jobs.create("A loop", None, JobOrigin::You, vec![]);
            let (id, proposed) = (made.unwrap(), draft.id);
            orch.jobs.propose(id, draft).unwrap();
            if new && fields == Some(timed(3)) {
                // As when Podium stopped between the two files.
                let half = |kept: &mut Vec<Kept>| orch.add_to(kept, proposed, timed(1), true);
                orch.change_routines(half).unwrap();
            }
            std::fs::create_dir(&in_the_way).unwrap();
            assert!(orch.routine_draft_accept(id, proposed, None).is_err());
            assert!(orch.routine_draft_dismiss(id, proposed).is_err());
            std::fs::remove_dir(&in_the_way).unwrap();
            orch.routine_draft_dismiss(id, proposed).unwrap();
            for orch in [&orch, &orchestrator_on(dir.path())] {
                assert_eq!(
                    orch.routines_list(),
                    std::slice::from_ref(&there),
                    "{action:?}"
                );
            }
        }
    }

    #[test]
    #[cfg_attr(windows, ignore = "no routine is saved on Windows")]
    fn what_cannot_be_put_back_is_on_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let orch = orchestrator_on(dir.path());
        let mut events = orch.subscribe_events();
        let mut store = orch.routines.store.lock().unwrap();
        let mut kept = Vec::new();
        orch.add_to(&mut kept, RoutineId::new(), office_fields(), true)
            .unwrap();
        // Its folder is gone right after the first save.
        let failed = orch.keep_with(&mut store, kept, |save| {
            save()?;
            std::fs::rename(dir.path(), dir.path().with_extension("gone")).unwrap();
            std::fs::write(dir.path(), "").unwrap();
            Err(refused("the job could not be saved"))
        });
        assert!(failed.is_err());
        assert_eq!(store.kept.len(), 1);
        assert!(matches!(
            events.try_recv(),
            Ok(PodiumEvent::RoutinesChanged { routines }) if routines.len() == 1
        ));
        std::fs::remove_file(dir.path()).unwrap();
        std::fs::remove_dir_all(dir.path().with_extension("gone")).unwrap();
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "no routine is saved on Windows")]
    async fn a_run_that_could_not_be_saved_fails_and_the_next_one_starts() {
        let dir = tempfile::tempdir().unwrap();
        let mut orch = orchestrator_on(dir.path());
        orch.dispatcher.retry = Duration::from_millis(10);
        let orch = Arc::new(orch);
        orch.start_dispatcher();
        let fields = office_fields();
        let id = orch.routine_put(None, fields.clone(), true).unwrap().id;
        let run = || {
            let made = orch.make_run(id, &fields, ToolGrant::default(), true);
            made.unwrap().unwrap()
        };
        let over = |job| {
            let orch = &orch;
            async move {
                while orch.dispatcher.is_busy(job) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        };

        // Dispatched at the next await: without a workspace no agent starts,
        // and that cannot be written down.
        let first = run();
        let in_the_way = dir.path().join("jobs.json.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(orch.dispatcher.is_busy(first));
        assert!(orch.busy(id).is_some());
        std::fs::remove_dir(&in_the_way).unwrap();
        over(first).await;
        assert!(orch.job_get(first).is_err(), "the run takes its job along");
        let outcomes = || {
            let runs = orch.routines_list().remove(0).runs;
            runs.into_iter().map(|run| run.outcome).collect::<Vec<_>>()
        };
        assert_eq!(outcomes(), [RoutineOutcome::Failed]);

        assert_eq!(orch.busy(id), None);
        over(run()).await;
        assert_eq!(outcomes(), [RoutineOutcome::Failed; 2]);
    }

    #[test]
    fn where_the_lock_does_not_hold_no_routine_is_saved() {
        let orchestrator = Orchestrator::new();
        let saved = orchestrator.routine_put(None, office_fields(), false);
        assert_eq!(saved.is_err(), cfg!(windows), "{saved:?}");
    }
}
