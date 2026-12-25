//! Keeping an agent on its job, whatever happens to the terminal behind it:
//! bringing it back when it is gone, and a watch that has the job say what is
//! going on. See "Lifecycle" in `docs/architecture/jobs.md`.
//!
//! What has to survive a restart of Podium is with the job
//! ([`DispatchNotes`]); the watch remembers only what belongs to this run.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::OwnedMutexGuard;
use tokio::time::MissedTickBehavior;

use super::dispatch::{job_spawn, TRY_AGAIN};
use super::office::WAITING_IN_LINE;
use super::{request_stop, session_memory, AgentSpawn, Orchestrator, LOCK_POISONED};
use crate::activity::ReportedState;
use crate::error::{CoreError, CoreResult};
use crate::events::PodiumEvent;
use crate::ids::{JobId, ProcessId, ProjectId};
use crate::jobs::{
    at_work, one_line, Asked, DispatchNotes, Job, JobAgent, JobProject, JobState, JobSummary, Owes,
    OwnWorktree, Place, QuestionTo, ThreadEntry, ThreadFrom, GO_ON, STOPPED,
};
use crate::proactivity::{waiting_agents, Asking};
use crate::process::scrollback::OutputActivity;
use crate::process::{ProcessInfo, ProcessStatus};
use crate::subagent::{SubagentKind, SubagentPhase};

/// Which jobs are getting their agent back: one lock per job, so two messages
/// cannot start two agents.
pub(super) type Reviving = Mutex<HashMap<JobId, Arc<tokio::sync::Mutex<()>>>>;

/// The jobs that are getting their agent back, from before their lock is taken
/// until the end. One can be in it twice.
#[derive(Default)]
pub(super) struct Waking(Mutex<Vec<JobId>>);

impl Waking {
    fn start(&self, id: JobId) -> impl Drop + '_ {
        struct Until<'a>(&'a Waking, JobId);
        impl Drop for Until<'_> {
            fn drop(&mut self) {
                let mut jobs = self.0 .0.lock().expect(LOCK_POISONED);
                if let Some(at) = jobs.iter().position(|id| *id == self.1) {
                    jobs.remove(at);
                }
            }
        }
        self.0.lock().expect(LOCK_POISONED).push(id);
        Until(self, id)
    }

    fn contains(&self, id: JobId) -> bool {
        self.0.lock().expect(LOCK_POISONED).contains(&id)
    }
}

const RESTARTED: &str = "Restarted after a crash";
pub(super) const NEW_AGENT: &str =
    "The agent's session could not be picked up again, so a new agent took \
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
        let Job {
            summary: job,
            dispatch,
            ..
        } = self.jobs.get(id)?;
        if job.agent.is_none() {
            return self.dispatch_reply(id).await;
        }
        // What is stored waits until the user has it go on.
        if dispatch.stopped {
            return Ok(());
        }
        let _waking = self.waking.start(id);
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
    /// that are open. Not an agent that the user stopped.
    async fn revive(&self, id: JobId) -> CoreResult<()> {
        let _reviving = self.reviving(id).await;
        if self.jobs.get(id)?.dispatch.stopped {
            return Ok(());
        }
        match self.bring_back(id).await {
            Ok(process) => {
                self.jobs.goes_on(process);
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

    /// Whether an agent may be starting on the job right now.
    fn on_its_way(&self, id: JobId) -> bool {
        self.waking.contains(id)
            || self.dispatcher.is_busy(id)
            || self.reviving_lock(id).try_lock_owned().is_err()
    }

    /// The running agent of the job. Call it with the job locked.
    async fn bring_back(&self, id: JobId) -> CoreResult<ProcessId> {
        let gone = || CoreError::InvalidInput("the job has no agent".to_string());
        let job = self.jobs.get(id)?.summary;
        let only_reads = job.only_reads();
        let mut agent = job.agent.ok_or_else(gone)?;
        let mut row = agent.process_id.and_then(|p| self.process_info(p));
        // The user allowed changes since: running or not, that one never gets
        // more than it was started with.
        let limited = row.as_ref().map(|p| p.id);
        let limited = limited.filter(|p| !only_reads && self.only_reads(*p));
        if let Some(process) = limited {
            self.retire(process).await?;
            row = None;
            // With the session it was on last.
            agent = self.jobs.get(id)?.summary.agent.ok_or_else(gone)?;
        }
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
        let phase = row.as_ref().and_then(|p| Some(p.subagent.as_ref()?.phase));
        match row.as_ref().map(|p| &p.status) {
            _ if limited.is_some() => {}
            // It got a slot and could not start.
            Some(ProcessStatus::NotStarted) if phase == Some(SubagentPhase::Failed) => {
                self.jobs.cut_off(id)
            }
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
            return self.replace_agent(&job, &Place::Office(kind), row).await;
        };
        // The PTY would quietly start in the home folder instead.
        if !Path::new(&project.root).is_dir() {
            return Err(CoreError::InvalidInput(
                "the project's folder is gone".to_string(),
            ));
        }
        if let Some(process) = row.as_ref().map(|p| p.id) {
            if self.can_resume(process).await.unwrap_or(false) {
                match self.start_unless_stopped(process, Some(id)).await {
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
        // One that is still listed was tried above.
        let session = agent.session_id.filter(|_| row.is_none());
        if let Some(session) = session.filter(|s| session_memory::is_valid_session_id(s)) {
            if let Some(adapter) = self.adapter_with(&session, wsl).await {
                let process = self
                    .spawn_agent_inner(AgentSpawn {
                        adapter_id: Some(adapter),
                        resume_session_id: Some(session),
                        ..job_spawn(&job, project_id)
                    })
                    .await?;
                self.link_agent(id, process, &[]);
                return Ok(process);
            }
        }
        self.replace_agent(&job, &Place::Project(project.clone()), row)
            .await
    }

    /// Stop the agent in `process` and take its row away. Its job keeps the
    /// session to go on with.
    pub(super) async fn retire(&self, process: ProcessId) -> CoreResult<()> {
        match self.stop_process(process).await {
            Ok(()) | Err(CoreError::ProcessNotRunning) => {}
            Err(e) => return Err(e),
        }
        self.wait_until_stopped(process).await?;
        if self.is_subagent(process) {
            // Before the driver gets to it, its slot would still count as taken.
            self.hub().on_exit(process).await;
        }
        self.remove_process_row(process)
    }

    /// A new agent takes over from the one in `old`, started as any other on a
    /// job.
    async fn replace_agent(
        &self,
        job: &Job,
        place: &Place,
        old: Option<ProcessInfo>,
    ) -> CoreResult<ProcessId> {
        let id = job.summary.id;
        let root = job.summary.project.as_ref().map(|p| p.root.as_str());
        if !self.pick_rules(id, root, &self.open_projects()).await? {
            return Err(CoreError::ShuttingDown);
        }
        // The router may have taken a while: the user can have started the old
        // one by hand, or written more.
        let back = old.as_ref().and_then(|old| self.process_info(old.id));
        if let Some(back) = back.filter(|p| matches!(p.status, ProcessStatus::Running { .. })) {
            return Ok(back.id);
        }
        self.spawn_job_agent(&self.jobs.get(id)?, place, &self.open_projects(), None)
            .await?;
        if let Some(old) = old {
            let _ = self.remove_process_row(old.id);
        }
        self.job_add_entry(id, ThreadFrom::Podium, NEW_AGENT)?;
        let agent = self.jobs.get(id)?.summary.agent;
        agent
            .and_then(|a| a.process_id)
            .ok_or(CoreError::ProcessNotFound)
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

    /// Ask how to go on with a job whose agent could not start. Not when the
    /// user stopped it while it was on its way: that is their answer.
    fn resume_failed(&self, id: JobId, e: CoreError) -> CoreResult<()> {
        if self.jobs.is_stopped(id) {
            self.jobs.agent_stopped(id);
            return Ok(());
        }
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
        if let Some(open) = self.jobs.get(id)?.summary.question {
            self.job_add_entry(id, ThreadFrom::Podium, text)?;
            // The user is asked nothing then, so the job has to say it.
            if open.to == QuestionTo::Colleague {
                self.jobs.agent_stopped(id);
            }
            return Ok(());
        }
        let (options, to) = ([button.to_string()], QuestionTo::You);
        self.jobs
            .ask_about(id, text, &options, Some(0), to, Some(Asked::Resume))
            .map(|_| ())
    }

    /// The user kept a colleague's text from the agent: that goes on with what
    /// it was at, if it was cut off meanwhile.
    pub(super) async fn back_to_work(&self, id: JobId) -> CoreResult<()> {
        let job = self.jobs.get(id)?;
        if job.summary.agent.is_none() {
            return self.dispatch_reply(id).await;
        }
        // Locked: on its way back.
        let Ok(_reviving) = self.reviving_lock(id).try_lock_owned() else {
            return Ok(());
        };
        let process = job.summary.agent.as_ref().and_then(|a| a.process_id);
        // Without one it was Podium that closed: see `Watch::on_absent`.
        let Some(process) = process.and_then(|p| self.process_info(p)) else {
            return Ok(());
        };
        if !is_cut_off(&job.summary, &job.dispatch) {
            return Ok(());
        }
        match process.status {
            ProcessStatus::Exited { .. } => {
                self.ask_to_resume(id, "The agent stopped while it was working.", GO_ON)
            }
            _ => {
                self.post_to_agent(id, process.id);
                Ok(())
            }
        }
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
        // Its worktree is known by process, and this may be a new one.
        if let Ok(OwnWorktree::Made(path)) = self.jobs.get(id).map(|job| job.dispatch.worktree) {
            self.note_worktree(process, path);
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
            // With a question open, what follows the answer decides.
            let asks = job.question.is_some();
            if is_cut_off(&job, &notes) && !asks && !(recent && remembers) {
                self.ask_to_go_on(job.id);
            }
        }
        let weak = Arc::downgrade(self);
        let mut events = self.subscribe_events();
        let mut ticker = tokio::time::interval(config.tick);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let absent = |job: &JobSummary| job.agent.as_ref().is_some_and(|a| a.process_id.is_none());
        let jobs = self.jobs.with_agent().into_iter().map(|(job, _)| job);
        let before = jobs.filter(absent).map(|job| job.id).collect();
        let mut watch = Watch::new(config, before);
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
        let menu = p.scrollback.lock().expect(LOCK_POISONED).menu_since();
        let moments = [p.started_at, p.mail.last_sent, p.last_input];
        let record = inner.subagents.get(&process);
        Some(Look {
            error: record.and_then(|r| r.error.clone()),
            info: super::process_info_in(&inner, process)?,
            quiet: p.mail.is_quiet(),
            typed: p.last_input,
            menu,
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
            let agent = job.summary.agent.as_ref().and_then(|a| a.process_id);
            is_over(&job.summary) && agent == Some(process)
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
    /// Why a helper failed.
    error: Option<String>,
    /// Nothing waits to be sent to it, by Podium or by the user.
    quiet: bool,
    /// When the user last typed into it.
    typed: Option<Instant>,
    /// Since when its output shows an open menu.
    menu: Option<Instant>,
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
    /// The jobs of an earlier run of which the agent was not seen yet.
    before: HashSet<JobId>,
    /// Since when a job says that it is at work without an agent for it.
    adrift: HashMap<JobId, Instant>,
}

impl Watch {
    fn new(config: JobWatchConfig, before: HashSet<JobId>) -> Self {
        Self {
            config,
            started: Instant::now(),
            asking: HashMap::new(),
            exits: HashMap::new(),
            crashes: HashMap::new(),
            done: HashMap::new(),
            before,
            adrift: HashMap::new(),
        }
    }

    fn check(&mut self, orch: &Arc<Orchestrator>) {
        orch.follow_job_agents();
        orch.say_it_waits();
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
            self.before.remove(&job.id);
            let phase = look.info.subagent.as_ref().map(|s| s.phase);
            let alone = match look.info.status {
                ProcessStatus::Exited {
                    code, stopped, at, ..
                } => {
                    let seen = self.exits.insert(job.id, at) == Some(at);
                    if !seen {
                        let left = look.typed.is_some_and(|t| t.elapsed() < LEFT_BY_USER);
                        let left = !stopped && code == Some(0) && left;
                        if left {
                            orch.jobs.user_stopped(process, None);
                        }
                        // Nor does Podium pick up one that the user had stopped.
                        let on_request = stopped || left || notes.stopped;
                        self.on_exit(orch, &job, &notes, on_request);
                        // An office agent goes after its result, also when a
                        // message for it was still waiting. After a crash
                        // `on_exit` decides.
                        let done = on_request && phase == Some(SubagentPhase::Done);
                        if done && !notes.unheard.is_empty() {
                            let (orch, id) = (Arc::clone(orch), job.id);
                            tokio::spawn(async move { warn(orch.revive(id).await) });
                        }
                    }
                    seen
                }
                ProcessStatus::Running { .. } => {
                    // Here, since anyone can start it: the user, an agent, a
                    // message to its terminal.
                    if job.status_line == STOPPED {
                        orch.jobs.runs_again(job.id);
                    }
                    let activity = activity.get(&process);
                    // For one that does not say itself what it is doing.
                    let silent = activity.is_none_or(|a| a.state.is_none());
                    let menu = look.menu.filter(|_| silent).map(|since| (None, since));
                    let prompt = waiting.get(&process).or(menu.as_ref());
                    self.on_running(orch, &job, &notes, &look, activity, prompt);
                    false
                }
                // Not one that waits in line or gets its slot right now.
                ProcessStatus::NotStarted => phase.is_none_or(SubagentPhase::is_ended),
                ProcessStatus::Stopping => false,
            };
            match alone {
                true => self.on_alone(orch, &job, look.error.as_deref()),
                false => drop(self.adrift.remove(&job.id)),
            }
        }
    }

    /// No job says that it is at work without an agent that runs, waits in line
    /// or is on its way. This one has none of those, whatever happened to it:
    /// it says what is wrong instead. `error`: why its agent could not start.
    fn on_alone(&mut self, orch: &Arc<Orchestrator>, job: &JobSummary, error: Option<&str>) {
        let id = job.id;
        let says_so =
            |job: &JobSummary| job.state != JobState::Working || job.status_line == STOPPED;
        if says_so(job) || orch.on_its_way(id) {
            self.adrift.remove(&id);
            return;
        }
        // What the last look started may only be on its way now.
        let since = self.adrift.entry(id).or_insert_with(Instant::now);
        if since.elapsed() < self.config.tick {
            return;
        }
        self.adrift.remove(&id);
        // Held: nobody brings it back between this look at the job and the end.
        let Ok(_reviving) = orch.reviving_lock(id).try_lock_owned() else {
            return;
        };
        let Ok(now) = orch.jobs.get(id) else { return };
        if says_so(&now.summary) || now.summary.agent != job.agent {
            return;
        }
        match error {
            _ if now.dispatch.stopped => orch.jobs.agent_stopped(id),
            Some(error) => {
                let text = format!("The agent {}.", error.trim_start_matches("it "));
                warn(orch.ask_to_resume(id, &text, TRY_AGAIN));
            }
            None if now.dispatch.go_on => {
                warn(orch.ask_to_resume(id, "The agent stopped while it was working.", GO_ON));
            }
            None => orch.jobs.agent_stopped(id),
        }
    }

    /// The job's agent is not in the list.
    fn on_absent(&mut self, orch: &Arc<Orchestrator>, job: &JobSummary, notes: &DispatchNotes) {
        // One from before Podium closed comes back with its project.
        let waited = self.started.elapsed() >= self.config.project_wait;
        if self.before.contains(&job.id) && job.project.is_some() && !waited {
            return;
        }
        if !self.before.contains(&job.id) || !is_cut_off(job, notes) {
            return self.on_alone(orch, job, None);
        }
        if orch.waking.contains(job.id) {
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
        // Waiting for an answer, or finished with everything it was told: what
        // the user writes brings it back.
        let goes_on = |job: Job| {
            let finished = matches!(job.summary.state, JobState::Ready | JobState::Done);
            at_work(&job.summary, &job.dispatch) || (finished && !job.dispatch.unheard.is_empty())
        };
        if !orch.jobs.get(id).is_ok_and(goes_on) {
            return;
        }
        let window = self.config.crash_window;
        let before = self.crashes.insert(id, Instant::now());
        if before.is_some_and(|at| at.elapsed() < window) {
            return warn(orch.ask_to_resume(id, "The agent crashed again.", TRY_AGAIN));
        }
        let orch = Arc::clone(orch);
        tokio::spawn(async move {
            warn(orch.revive(id).await);
            let Ok(job) = orch.jobs.get(id).map(|job| job.summary) else {
                return;
            };
            // Not when it waits in line, or did not come back.
            let process = job.agent.as_ref().and_then(|a| a.process_id);
            let status = process.and_then(|p| orch.process_info(p)).map(|p| p.status);
            let runs = matches!(status, Some(ProcessStatus::Running { .. }));
            if runs && job.state == JobState::Working && job.status_line != WAITING_IN_LINE {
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
        if !is_over(job) {
            self.done.remove(&id);
        }
        let in_terminal = job.question.as_ref().is_some_and(|q| q.terminal);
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
        if is_over(job) {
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

/// Whether nobody is waited for any more. For a run of a routine that is its
/// result, looked at or not: with the next ones the agents would pile up.
fn is_over(job: &JobSummary) -> bool {
    job.state == JobState::Done || (job.routine.is_some() && job.state == JobState::Ready)
}

/// Whether the job's agent was at work when it was cut off.
fn is_cut_off(job: &JobSummary, notes: &DispatchNotes) -> bool {
    at_work(job, notes) && notes.go_on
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

/// What a colleague wrote and the user did not let through, on every way an
/// agent comes back. The rest is in `tests/lifecycle.rs`: from there nobody
/// can write as a colleague.
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;
    use crate::agent::{
        AdapterRegistry, AgentAdapter, AgentLaunchCtx, LaunchPlan, LiveProcess, RestartCommands,
    };
    use crate::assistant::AutonomyMode;
    use crate::jobs::JobOrigin;
    use crate::platform::WslBackend;
    use crate::process::supervisor::SupervisorConfig;
    use crate::process::ProcessKind;

    /// Shows what it is typed, and keeps what it was started with.
    #[derive(Clone)]
    struct FakeCli {
        id: &'static str,
        prompts: Arc<Mutex<Vec<String>>>,
        /// The rest of what each was started with, and whether it is told to
        /// make a worktree.
        launches: Arc<Mutex<Vec<(String, bool)>>>,
        stored: Arc<AtomicBool>,
        /// The session a `/clear` moved it to.
        cleared: Arc<Mutex<Option<String>>>,
        /// Whoever asks for a session waits; and how many did.
        slow: Arc<AtomicBool>,
        asked: Arc<AtomicUsize>,
        /// No start works.
        broken: Arc<AtomicBool>,
    }

    impl AgentAdapter for FakeCli {
        fn id(&self) -> &'static str {
            self.id
        }

        fn display_name(&self) -> &'static str {
            "Fake"
        }

        fn binary(&self) -> &'static str {
            "fake-agent"
        }

        fn build_launch(&self, ctx: &AgentLaunchCtx) -> CoreResult<LaunchPlan> {
            let mut prompts = self.prompts.lock().unwrap();
            prompts.push(ctx.prompt.unwrap_or_default().to_string());
            let rest = format!(
                "named {} on job {} only reads {} may offer a worktree {} {:?} {:?} {:?}",
                ctx.named,
                ctx.on_job,
                ctx.only_reads,
                ctx.suggest_worktree,
                ctx.subagent,
                ctx.job_files,
                ctx.extra_args,
            );
            self.launches.lock().unwrap().push((rest, ctx.worktree));
            let restart = RestartCommands {
                bin: "f() { stty raw -echo; printf '\\033[?2004h<%s>' \"$*\"; exec cat -v; }; f"
                    .to_string(),
                prompt: None,
                tail: match ctx.worktree || ctx.suggest_worktree {
                    true => "worktree".to_string(),
                    false => String::new(),
                },
                tail_on_job: Some(String::new()),
                new_flag: "--session-id",
                resume_flag: "--resume",
            };
            let mut command = restart.fresh(&ctx.process_id.to_string());
            if self.broken.load(Ordering::SeqCst) {
                command.push('\0');
            }
            Ok(LaunchPlan {
                command,
                env: Vec::new(),
                restart: Some(restart),
            })
        }

        fn session_exists(&self, _: &str, _: Option<&WslBackend>) -> bool {
            self.asked.fetch_add(1, Ordering::SeqCst);
            while self.slow.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.stored.load(Ordering::SeqCst)
        }

        fn live_session(&self, _: &LiveProcess, _: Option<&WslBackend>) -> Option<String> {
            self.cleared.lock().unwrap().clone()
        }

        fn is_available(&self, _: Option<&WslBackend>) -> bool {
            true
        }
    }

    struct Rig {
        dir: tempfile::TempDir,
        cli: Arc<FakeCli>,
        orch: Arc<Orchestrator>,
        project: ProjectId,
    }

    async fn start(dir: &Path, cli: &Arc<FakeCli>) -> (Arc<Orchestrator>, ProjectId) {
        let other = Arc::new(FakeCli {
            id: "fake",
            ..(**cli).clone()
        });
        let supervisor = SupervisorConfig {
            resume_failure_window: Duration::ZERO,
            ..SupervisorConfig::default()
        };
        let orch = Orchestrator::with_supervisor_config(supervisor)
            .with_adapters(AdapterRegistry::new(vec![cli.clone(), other]));
        orch.set_agent_settings_path(dir.join("agents.json"));
        orch.set_session_memory_path(dir.join("sessions.json"));
        orch.set_mcp_connect_info(crate::agent::McpConnectInfo {
            url: "http://127.0.0.1:1".to_string(),
            token: "t".to_string(),
            config_dir: dir.join("mcp"),
        });
        orch.set_agent_remember_sessions(true).unwrap();
        orch.set_assistant_autonomy(AutonomyMode::Full).unwrap();
        orch.set_jobs_path(dir.join("jobs.json"));
        orch.set_assistant_workspace(dir.join("assistant-workspace"))
            .unwrap();
        let orch = Arc::new(orch);
        orch.start_dispatcher();
        orch.watch_jobs(JobWatchConfig {
            tick: Duration::from_millis(10),
            ..JobWatchConfig::default()
        });
        let project = orch.open_project(dir.join("webshop")).await.unwrap();
        (orch, project)
    }

    impl Rig {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join("webshop")).unwrap();
            let cli = Arc::new(FakeCli {
                id: crate::agent::CLAUDE_CODE.id,
                prompts: Arc::default(),
                launches: Arc::default(),
                stored: Arc::new(AtomicBool::new(true)),
                cleared: Arc::default(),
                slow: Arc::default(),
                asked: Arc::default(),
                broken: Arc::default(),
            });
            let (orch, project) = start(dir.path(), &cli).await;
            Self {
                dir,
                cli,
                orch,
                project,
            }
        }

        async fn restart(&mut self) {
            self.orch.shutdown().await;
            (self.orch, self.project) = start(self.dir.path(), &self.cli).await;
        }

        /// [`Self::restart`], with Podium closed for this long.
        async fn restart_after(&mut self, closed: TimeDelta) {
            self.orch.shutdown().await;
            let file = self.dir.path().join("jobs.json");
            let jobs = std::fs::read_to_string(&file).unwrap();
            let mut jobs: serde_json::Value = serde_json::from_str(&jobs).unwrap();
            jobs[0]["updatedAt"] = serde_json::json!(Utc::now() - closed);
            std::fs::write(&file, jobs.to_string()).unwrap();
            (self.orch, self.project) = start(self.dir.path(), &self.cli).await;
        }

        /// A request from a colleague that waits for the user.
        async fn asked(&self) -> JobId {
            let origin = JobOrigin::Colleague {
                name: "Ada".to_string(),
                source: "Slack".to_string(),
                conversation: "C1".to_string(),
                thread: "1.1".to_string(),
                trusted: false,
            };
            let job = self
                .orch
                .job_create("Fix the footer", Some(self.project), origin, vec![])
                .await
                .unwrap();
            self.until(job.id, |job| job.summary.question.is_some())
                .await;
            job.id
        }

        /// The same, with its agent at work.
        async fn working(&self) -> (JobId, ProcessId) {
            let id = self.asked().await;
            self.press(id, "Start").await;
            (id, self.running(id).await.0)
        }

        fn job(&self, id: JobId) -> Job {
            self.orch.jobs.get(id).unwrap()
        }

        async fn until(&self, id: JobId, done: impl Fn(&Job) -> bool) -> Job {
            for _ in 0..3000 {
                let job = self.job(id);
                if done(&job) {
                    return job;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("never got there: {:?}", self.job(id));
        }

        fn pid(&self, id: JobId) -> Option<(ProcessId, u32)> {
            let process = self.job(id).summary.agent?.process_id?;
            // Only Claude Code gets a colleague's job, and that reports when
            // it can take a message. This fake shows it like any other CLI.
            if let Some(p) = self.orch.inner.lock().unwrap().processes.get_mut(&process) {
                p.spec.kind = ProcessKind::Agent {
                    adapter: "fake".to_string(),
                };
            }
            match self.orch.process_info(process)?.status {
                ProcessStatus::Running { pid, .. } => Some((process, pid)),
                _ => None,
            }
        }

        async fn running(&self, id: JobId) -> (ProcessId, u32) {
            self.until(id, |_| self.pid(id).is_some()).await;
            self.pid(id).unwrap()
        }

        async fn stop(&self, id: JobId, process: ProcessId) {
            self.orch.stop_process(process).await.unwrap();
            self.until(id, |job| job.summary.status_line == crate::jobs::STOPPED)
                .await;
        }

        async fn theirs(&self, id: JobId, text: &str) {
            self.orch
                .job_colleague_reply(id, text, vec![], false)
                .await
                .unwrap();
        }

        async fn press(&self, id: JobId, button: &str) {
            let question = self.job(id).summary.question.unwrap();
            let there = question.options.iter().any(|o| o == button);
            assert!(there, "{question:?}");
            self.orch.job_answer(id, question.id, button).await.unwrap();
        }

        async fn told(&self, process: ProcessId, needle: &str) -> String {
            for _ in 0..3000 {
                let screen = self.orch.tail_text(process, usize::MAX).await;
                let screen = screen.unwrap_or_default();
                if screen.contains(needle) {
                    return screen;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("the agent never got {needle:?}");
        }
    }

    const CUT_OFF: &str = "You were cut off";

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_yes_gets_a_stopped_agent_the_colleague_s_text_once() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        rig.stop(id, process).await;
        rig.theirs(id, "And APPLES").await;
        rig.press(id, "Ignore").await;
        rig.theirs(id, "And PEARS").await;
        assert_eq!(rig.pid(id), None);
        rig.press(id, "Go on").await;
        let screen = rig.told(process, "Go on^M").await;
        let label = "[Podium] A message from the colleague";
        assert_eq!(screen.matches(label).count(), 1, "{screen}");
        assert_eq!(screen.matches("> And PEARS").count(), 1, "{screen}");
        assert!(screen.find("PEARS") < screen.find("Go on"), "{screen}");
        assert!(!screen.contains("APPLES"), "{screen}");
        assert_eq!(rig.cli.prompts.lock().unwrap().len(), 1);
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn only_a_stop_of_the_user_s_own_keeps_a_colleague_away() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        let trusted = async |text: &str| {
            let said = rig.orch.job_colleague_reply(id, text, vec![], true);
            said.await.unwrap();
            rig.job(id).summary.question
        };
        // Podium's own, with the watch looking on.
        rig.orch.restart_process(process).await.unwrap();
        rig.running(id).await;
        assert!(!rig.job(id).dispatch.stopped, "restarted");
        rig.stop(id, process).await;
        assert!(!rig.job(id).dispatch.stopped, "stopped by an agent");
        assert_eq!(trusted("And APPLES").await, None);
        rig.running(id).await;
        rig.orch.user_stop_process(process).await.unwrap();
        assert!(rig.job(id).dispatch.stopped);
        rig.orch.wait_until_stopped(process).await.unwrap();
        let question = trusted("And PLUMS").await.unwrap();
        assert!(question.text.starts_with("You stopped the agent"));

        // Until they want it to go on: not when they say no, nor when
        // something else starts it.
        rig.press(id, "Ignore").await;
        assert!(rig.job(id).dispatch.stopped, "ignored");
        rig.orch.start_process(process).await.unwrap();
        rig.until(id, |job| job.summary.status_line.is_empty())
            .await;
        assert!(rig.job(id).dispatch.stopped, "started by an agent");
        assert!(trusted("And GRAPES").await.is_some());
        rig.press(id, "Ignore").await;
        for again in ["Restart", "Resume", "a message"] {
            rig.orch.user_stop_process(process).await.unwrap();
            rig.orch.wait_until_stopped(process).await.unwrap();
            assert!(rig.job(id).dispatch.stopped);
            match again {
                "Restart" => rig.orch.user_restart_process(process).await.unwrap(),
                "Resume" => rig.orch.user_start_process(process).await.unwrap(),
                _ => rig.orch.job_send(id, "Go on").await.unwrap(),
            }
            assert!(!rig.job(id).dispatch.stopped, "{again}");
        }
        rig.orch.shutdown().await;

        // Taking it off the list is a stop as well, and so is closing its
        // project: no message opens that again.
        for closes in [false, true] {
            let rig = Rig::new().await;
            let (id, process) = rig.working().await;
            match closes {
                true => rig.orch.close_project(rig.project).await.unwrap(),
                false => rig.orch.user_remove_process(process).await.unwrap(),
            }
            assert!(rig.job(id).dispatch.stopped);
            let said = rig.orch.job_colleague_reply(id, "And PEARS", vec![], true);
            said.await.unwrap();
            assert!(rig.job(id).summary.question.is_some());
            assert_eq!(rig.orch.list_projects().len(), usize::from(!closes));
            rig.orch.shutdown().await;
        }
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_agent_taken_away_comes_back_on_the_session_a_clear_moved_it_to() {
        for closes in [false, true] {
            let rig = Rig::new().await;
            let (id, process) = rig.working().await;
            let session = uuid::Uuid::new_v4().to_string();
            *rig.cli.cleared.lock().unwrap() = Some(session.clone());
            match closes {
                true => rig.orch.close_project(rig.project).await.unwrap(),
                false => rig.orch.user_remove_process(process).await.unwrap(),
            }
            let agent = rig.job(id).summary.agent.unwrap();
            assert_eq!(agent.session_id, Some(session.clone()), "{closes}");
            rig.orch.job_send(id, "Go on").await.unwrap();
            let (process, _) = rig.running(id).await;
            rig.told(process, &format!("<--resume {session}>")).await;
            rig.orch.shutdown().await;
        }
    }

    /// Whoever has it run again, the user or a message, was the answer.
    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_question_to_go_on_closes_when_the_agent_does() {
        for (again, held) in [
            ("Restart", false),
            ("Restart", true),
            ("Resume", false),
            ("a colleague", false),
        ] {
            let rig = Rig::new().await;
            let (id, process) = rig.working().await;
            rig.stop(id, process).await;
            let cut_off = |job: &mut Job| job.dispatch.go_on = true;
            rig.orch.jobs.edit(id, cut_off).unwrap();
            rig.orch
                .ask_to_resume(id, "The agent crashed again.", TRY_AGAIN)
                .unwrap();
            if held {
                rig.theirs(id, "And APPLES").await;
            }
            // One that only stands there leaves the question to the user.
            rig.orch.link_agent(id, process, &[]);
            assert_eq!(rig.job(id).summary.state, JobState::NeedsYou);
            match again {
                "Restart" => rig.orch.user_restart_process(process).await.unwrap(),
                "Resume" => rig.orch.user_start_process(process).await.unwrap(),
                _ => {
                    let said = rig.orch.job_colleague_reply(id, "And PEARS", vec![], true);
                    said.await.unwrap();
                }
            }
            rig.running(id).await;
            let job = rig.job(id);
            if held {
                let question = job.summary.question.expect("about their text");
                assert!(question.text.contains("APPLES"), "{again}");
                rig.press(id, "Ignore").await;
            }
            let job = rig.job(id);
            assert_eq!(job.summary.question, None, "{again} {held}");
            assert_eq!(job.summary.state, JobState::Working);
            let screen = rig.told(process, CUT_OFF).await;
            assert!(!screen.contains("APPLES"), "{screen}");
            rig.orch.shutdown().await;
        }

        // The agent's own question is not Podium's to close.
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        let asked = rig.orch.job_ask(id, "Which?", &[], None, QuestionTo::You);
        asked.unwrap();
        rig.orch.user_restart_process(process).await.unwrap();
        assert_eq!(rig.job(id).summary.question.unwrap().text, "Which?");
        rig.orch.shutdown().await;
    }

    /// What the user wrote before Podium closed does not have the agent go on:
    /// they do, with the button or by writing again.
    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_agent_hears_nothing_while_the_user_is_asked_whether_it_goes_on() {
        for (held, writes) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut rig = Rig::new().await;
            let (id, process) = rig.working().await;
            // A draft of the user's is in the way.
            rig.orch.write_stdin(process, b"wip").await.unwrap();
            rig.orch.job_send(id, "And PEARS").await.unwrap();
            assert_eq!(rig.job(id).dispatch.unheard.len(), 1);
            rig.restart_after(TimeDelta::hours(13)).await;
            let (process, _) = rig.running(id).await;
            let quiet = || {
                let inner = rig.orch.inner.lock().unwrap();
                inner.processes[&process].mail.is_quiet()
            };
            assert_eq!(rig.job(id).summary.question.unwrap().options, [GO_ON]);
            assert!(quiet());
            if held {
                // An agent that only stands there is not at work.
                rig.theirs(id, "And APPLES").await;
                let question = rig.job(id).summary.question.unwrap();
                assert!(question.text.contains("APPLES"), "{}", question.text);
                assert!(quiet());
                if !writes {
                    rig.press(id, "Ignore").await;
                    assert_eq!(rig.job(id).summary.question.unwrap().options, [GO_ON]);
                }
            }
            match writes {
                true => rig.orch.job_send(id, "And FIGS").await.unwrap(),
                false => rig.press(id, GO_ON).await,
            }
            assert_eq!(rig.job(id).summary.question, None);
            rig.until(id, |job| job.dispatch.unheard.is_empty()).await;
            let last = if writes { "And FIGS^M" } else { "And PEARS^M" };
            let screen = rig.told(process, last).await;
            assert_eq!(screen.matches(CUT_OFF).count(), 1, "{screen}");
            assert_eq!(screen.matches("And PEARS").count(), 1, "{screen}");
            assert!(screen.find(CUT_OFF) < screen.find("PEARS"), "{screen}");
            assert!(!writes || screen.find("PEARS") < screen.find("FIGS"));
            assert!(!screen.contains("APPLES"), "{screen}");
            rig.orch.shutdown().await;
        }
    }

    /// An agent can go on without Podium knowing: one that reports nothing and
    /// that the user told so in its terminal, or a new one in its place.
    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_agent_that_went_on_by_itself_gets_what_waited() {
        for how in ["asks", "finishes", "respawn"] {
            let mut rig = Rig::new().await;
            let origin = JobOrigin::You;
            let job = rig
                .orch
                .job_create("Fix the footer", Some(rig.project), origin, vec![]);
            let id = job.await.unwrap().id;
            let (process, _) = rig.running(id).await;
            rig.orch.write_stdin(process, b"wip").await.unwrap();
            rig.orch.job_send(id, "And PEARS").await.unwrap();
            rig.restart_after(TimeDelta::hours(13)).await;
            let (process, _) = rig.running(id).await;
            assert_eq!(rig.job(id).summary.question.unwrap().options, [GO_ON]);
            match how {
                "asks" => {
                    let asked = rig.orch.job_ask(id, "Which?", &[], None, QuestionTo::You);
                    asked.unwrap();
                    assert_eq!(rig.job(id).summary.question.unwrap().text, "Which?");
                }
                "finishes" => rig.orch.job_finish(id, "It works").unwrap(),
                _ => {
                    let next = rig.orch.respawn_agent(process, "Use GREEN", None).await;
                    assert_ne!(next.unwrap(), process);
                    let job = rig.job(id);
                    assert_eq!(job.summary.question, None);
                    assert_eq!(job.summary.state, JobState::Working);
                }
            }
            rig.until(id, |job| job.dispatch.unheard.is_empty()).await;
            if how != "respawn" {
                let screen = rig.told(process, "And PEARS^M").await;
                assert!(!screen.contains(CUT_OFF), "{how}: {screen}");
            }
            rig.orch.shutdown().await;
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Stop {
        Process,
        Remove,
        CloseProject,
    }

    /// The user stops the agent just when Podium brings it back after a crash,
    /// on its session or as a new one.
    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn no_agent_starts_after_a_stop_while_it_was_coming_back() {
        for (how, stored) in [
            (Stop::Process, true),
            (Stop::Process, false),
            (Stop::Remove, true),
            (Stop::Remove, false),
            (Stop::CloseProject, true),
        ] {
            let rig = Rig::new().await;
            let (id, process) = rig.working().await;
            let pid = rig.pid(id).unwrap().1.to_string();
            rig.cli.slow.store(true, Ordering::SeqCst);
            rig.cli.stored.store(stored, Ordering::SeqCst);
            let asked = rig.cli.asked.load(Ordering::SeqCst);
            let kill = std::process::Command::new("kill")
                .args(["-9", &pid])
                .status();
            assert!(kill.unwrap().success());
            rig.until(id, |_| rig.cli.asked.load(Ordering::SeqCst) > asked)
                .await;
            match how {
                Stop::Process => {
                    // It crashed, so there is nothing to stop but its return.
                    let stopped = rig.orch.user_stop_process(process).await;
                    assert!(matches!(stopped, Err(CoreError::ProcessNotRunning)));
                }
                Stop::Remove => rig.orch.user_remove_process(process).await.unwrap(),
                Stop::CloseProject => rig.orch.close_project(rig.project).await.unwrap(),
            }
            rig.cli.slow.store(false, Ordering::SeqCst);
            let job = rig
                .until(id, |job| {
                    job.summary.status_line == crate::jobs::STOPPED && !rig.orch.on_its_way(id)
                })
                .await;
            assert_eq!(job.summary.question, None, "{how:?} {stored}");
            assert!(job.dispatch.stopped);
            let rows = rig.orch.list_processes(None);
            assert_eq!(rows.len(), usize::from(matches!(how, Stop::Process)));
            assert!(
                rows.iter()
                    .all(|p| matches!(p.status, ProcessStatus::Exited { .. })),
                "{how:?} {stored}: {rows:?}"
            );
            // The user is the one who can.
            if !matches!(how, Stop::CloseProject) {
                rig.orch.job_send(id, "Go on").await.unwrap();
                rig.running(id).await;
            }
            rig.orch.shutdown().await;
        }
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_stop_during_a_restart_is_the_last_word() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        rig.cli.slow.store(true, Ordering::SeqCst);
        let asked = rig.cli.asked.load(Ordering::SeqCst);
        let restart = {
            let orch = Arc::clone(&rig.orch);
            tokio::spawn(async move { orch.restart_process(process).await })
        };
        rig.until(id, |_| rig.cli.asked.load(Ordering::SeqCst) > asked)
            .await;
        let _ = rig.orch.user_stop_process(process).await;
        rig.cli.slow.store(false, Ordering::SeqCst);
        let refused = restart.await.unwrap().unwrap_err().to_string();
        assert!(refused.contains("the user stopped"), "{refused}");
        assert_eq!(rig.pid(id), None);
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_agent_the_user_stopped_gets_no_work_from_a_new_run() {
        for asks in [false, true] {
            let mut rig = Rig::new().await;
            let (id, process) = rig.working().await;
            // One text the agent did not get yet, and maybe one that waits.
            let trusted = async |text: &str| {
                let said = rig.orch.job_colleague_reply(id, text, vec![], true);
                said.await.unwrap();
            };
            if asks {
                rig.theirs(id, "And APPLES").await;
                let someone = crate::jobs::Heard {
                    id: "2".to_string(),
                    at: Utc::now(),
                    sender: "U-Eve".to_string(),
                };
                let said = rig
                    .orch
                    .job_colleague_reply(id, "And FIGS", vec![someone], false);
                said.await.unwrap();
                assert!(rig.job(id).summary.question.is_some());
            } else {
                trusted("And APPLES").await;
            }
            assert_eq!(rig.job(id).dispatch.unheard.len(), 1);
            rig.orch.user_stop_process(process).await.unwrap();
            rig.orch.wait_until_stopped(process).await.unwrap();
            rig.restart().await;

            // It stands there again, and is told nothing.
            let (process, _) = rig.running(id).await;
            let job = rig.job(id);
            assert!(!job.dispatch.go_on && job.dispatch.stopped, "{job:?}");
            assert_eq!(job.dispatch.unheard.len(), 1);
            {
                let inner = rig.orch.inner.lock().unwrap();
                assert!(inner.processes[&process].mail.is_quiet());
            }
            rig.orch.job_send(id, "Go on").await.unwrap();
            let screen = rig.told(process, "Go on^M").await;
            assert!(screen.contains("> And APPLES"), "{screen}");
            assert!(!screen.contains(CUT_OFF) && !screen.contains("FIGS"));
            rig.orch.shutdown().await;
        }
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_note_starts_no_agent() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        let tell = |text| {
            rig.orch
                .deliver_if_running(process, ThreadFrom::Podium, text)
        };
        assert!(tell("APPLES"));
        rig.told(process, "[Podium] APPLES^M").await;
        let quiet = || {
            let inner = rig.orch.inner.lock().unwrap();
            inner.processes[&process].mail.is_quiet()
        };
        rig.until(id, |_| quiet()).await;
        // As when it stops after the check for overlaps saw it running.
        rig.orch.stop_process(process).await.unwrap();
        assert!(!tell("PEARS"));
        rig.orch.wait_until_stopped(process).await.unwrap();
        assert!(!tell("PLUMS"));
        assert!(rig.orch.can_resume(process).await.unwrap());
        assert_eq!(rig.pid(id), None);
        assert!(quiet());
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn what_the_user_kept_back_reaches_no_new_agent() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        rig.stop(id, process).await;
        rig.cli.stored.store(false, Ordering::SeqCst);
        // Refused, and one that still waits. The questions quote them.
        rig.theirs(id, "And APPLES").await;
        rig.press(id, "Ignore").await;
        rig.theirs(id, "And PEARS").await;
        rig.orch.revive(id).await.unwrap();

        let (next, _) = rig.running(id).await;
        assert_ne!(next, process);
        let prompt = rig.cli.prompts.lock().unwrap()[1].clone();
        assert!(prompt.contains("Fix the footer"), "{prompt}");
        assert!(!prompt.contains("APPLES") && !prompt.contains("PEARS"));
        // It is still asked about, and may go on now.
        rig.press(id, "Go on").await;
        let screen = rig.told(next, "Go on^M").await;
        assert!(screen.contains("> And PEARS") && !screen.contains("APPLES"));
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn what_is_not_in_the_prompt_of_a_new_agent_is_still_to_come() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        rig.stop(id, process).await;
        for n in 0..6 {
            rig.theirs(id, &format!("{n}: {}", "x".repeat(5000))).await;
        }
        let before = rig.job(id);
        let held = before.dispatch.held.clone();
        let question = before.summary.question.clone().unwrap().id;
        let place = Place::Project(before.summary.project.clone().unwrap());
        let start = async |job: &Job| {
            let open = rig.orch.open_projects();
            let started = rig.orch.spawn_job_agent(job, &place, &open, None).await;
            started.unwrap();
            rig.job(id).dispatch.unheard
        };
        // The user lets them through while a new agent starts without them.
        let answered = rig.orch.jobs.answer(id, question, GO_ON, false);
        answered.unwrap();
        assert_eq!(start(&before).await[..6], held);
        // The next one gets them, as far as they fit.
        assert_eq!(start(&rig.job(id)).await, held[..2]);
        let prompt = rig.cli.prompts.lock().unwrap().last().unwrap().clone();
        assert!(!prompt.contains("1: xx") && prompt.contains("2: xx"));
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_new_run_starts_nothing_the_user_did_not_say_yes_to() {
        let mut rig = Rig::new().await;
        let waits = rig.asked().await;
        let (id, first) = rig.working().await;
        rig.orch.job_finish(id, "Done.").unwrap();
        rig.theirs(id, "And APPLES").await;
        let asked = rig.job(id).summary.question;
        rig.restart().await;

        // The agent is back, with the question still there and nothing said.
        let (second, _) = rig.running(id).await;
        assert_ne!(second, first);
        assert_eq!(rig.job(id).summary.question, asked);
        rig.press(id, "Ignore").await;
        rig.orch.job_send(id, "Thanks").await.unwrap();
        let screen = rig.told(second, "Thanks^M").await;
        assert!(!screen.contains("APPLES"), "{screen}");
        assert!(!screen.contains(CUT_OFF), "{screen}");

        // The one without an agent has none now either.
        let job = rig.job(waits).summary;
        assert_eq!(job.question.unwrap().options[..2], ["Start", "Cancel"]);
        assert_eq!(job.agent, None);
        assert_eq!(rig.orch.list_processes(None).len(), 1);
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_agent_goes_on_while_a_colleague_s_text_waits() {
        let mut rig = Rig::new().await;
        let (id, process) = rig.working().await;
        // At work while the text waits.
        rig.stop(id, process).await;
        rig.theirs(id, "And APPLES").await;
        let owes = |job: &mut Job| job.dispatch.owes = Owes::Result;
        rig.orch.jobs.edit(id, owes).unwrap();
        rig.restart().await;
        let (process, mut pid) = rig.running(id).await;
        let screen = rig.told(process, CUT_OFF).await;
        assert!(!screen.contains("APPLES"), "{screen}");
        let asked = rig.job(id).summary.question.unwrap();
        assert_eq!(asked.options, ["Go on", "Ignore"]);

        // It crashes, and crashes again.
        for again in [false, true] {
            rig.until(id, |job| !job.dispatch.go_on).await;
            let killed = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
            assert!(killed.unwrap().success());
            if again {
                break;
            }
            let before = pid;
            rig.until(id, |_| rig.pid(id).is_some_and(|(_, pid)| pid != before))
                .await;
            pid = rig.running(id).await.1;
            let screen = rig.told(process, CUT_OFF).await;
            assert!(!screen.contains("APPLES"), "{screen}");
        }
        rig.until(id, |job| {
            job.thread.last().unwrap().text == "The agent crashed again."
        })
        .await;
        // First things first: then there is still an agent to bring back.
        assert_eq!(rig.job(id).summary.question, Some(asked));
        rig.press(id, "Ignore").await;
        assert_eq!(rig.job(id).summary.question.unwrap().options, ["Go on"]);
        rig.press(id, "Go on").await;
        let screen = rig.told(process, CUT_OFF).await;
        assert!(!screen.contains("APPLES"), "{screen}");
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_answer_to_an_agent_that_is_gone_names_its_question() {
        let mut rig = Rig::new().await;
        let (id, process) = rig.working().await;
        let options = ["/clear".to_string()];
        let question = rig
            .orch
            .job_ask(id, "Which command?", &options, None, QuestionTo::You);
        rig.orch.stop_process(process).await.unwrap();
        rig.orch.wait_until_stopped(process).await.unwrap();
        // It cannot start now, and does in the next run.
        let (root, moved) = (rig.dir.path().join("webshop"), rig.dir.path().join("moved"));
        std::fs::rename(&root, &moved).unwrap();
        let answered = rig.orch.job_answer(id, question.unwrap(), "/clear").await;
        answered.unwrap();
        std::fs::rename(&moved, &root).unwrap();
        rig.restart().await;
        rig.press(id, "Try again").await;
        let (process, _) = rig.running(id).await;
        rig.orch.job_send(id, "Thanks").await.unwrap();
        let screen = rig.told(process, "Thanks^M").await;
        let answer = "[Podium] The user's answer to your question \"Which command?\": /clear^M";
        assert_eq!(screen.matches(answer).count(), 1, "{screen}");
        assert_eq!(screen.matches("/clear").count(), 1, "{screen}");
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_menu_of_an_agent_that_reports_nothing_is_a_question() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        // The fake shows what it gets.
        let menu = b"Do you want to proceed? > 1. Yes  2. No";
        rig.orch.write_stdin(process, menu).await.unwrap();
        let job = rig.until(id, |job| job.summary.question.is_some()).await;
        let question = job.summary.question.unwrap();
        assert!(question.terminal, "{question:?}");
        assert_eq!(question.text, "Waits for your answer in its terminal");
        rig.orch.write_stdin(process, b"1").await.unwrap();
        rig.until(id, |job| job.summary.question.is_none()).await;
        rig.orch.shutdown().await;
    }

    /// Whoever they are to the user: that trust was for an agent that reads.
    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn after_allowing_changes_every_word_of_a_colleague_waits() {
        for stopped in [false, true] {
            let rig = Rig::new().await;
            let (id, process) = rig.working().await;
            let trusted = async |text: &str| {
                let said = rig.orch.job_colleague_reply(id, text, vec![], true);
                said.await.unwrap();
            };
            trusted("And CHERRIES").await;
            assert_eq!(rig.job(id).summary.question, None, "it only reads");
            rig.told(process, "And CHERRIES").await;
            rig.until(id, |job| job.dispatch.unheard.is_empty()).await;
            rig.orch.job_allow_changes(id).await.unwrap();
            let (process, _) = rig.running(id).await;
            rig.told(process, "The user allows changes").await;
            if stopped {
                rig.stop(id, process).await;
            }

            trusted("And APPLES").await;
            let question = rig.job(id).summary.question.unwrap();
            assert_eq!(question.options, ["Go on", "Ignore"]);
            assert!(question.text.contains("And APPLES"), "{}", question.text);
            assert!(!question.text.contains("not on your trusted list"));
            assert_eq!(rig.pid(id).is_none(), stopped);
            rig.press(id, "Ignore").await;
            // The user's own go through as always.
            rig.orch.job_send(id, "Thanks").await.unwrap();
            let (process, _) = rig.running(id).await;
            rig.told(process, "Thanks^M").await;

            // The answer to a question of the agent's is no exception.
            if stopped {
                rig.stop(id, process).await;
            }
            let to = QuestionTo::Colleague;
            rig.orch.job_ask(id, "Which page?", &[], None, to).unwrap();
            trusted("And PEARS").await;
            assert_eq!(rig.job(id).summary.question.unwrap().to, QuestionTo::You);
            rig.press(id, "Go on").await;
            let (process, _) = rig.running(id).await;
            let screen = rig.told(process, "And PEARS").await;
            assert!(!screen.contains("APPLES"), "{screen}");

            // Nor does the next one read in the thread what was kept back.
            rig.stop(id, process).await;
            rig.cli.stored.store(false, Ordering::SeqCst);
            trusted("And PLUMS").await;
            rig.orch.revive(id).await.unwrap();
            rig.running(id).await;
            let prompt = rig.cli.prompts.lock().unwrap().last().unwrap().clone();
            assert!(prompt.contains("And PEARS"), "{prompt}");
            assert!(!prompt.contains("APPLES") && !prompt.contains("PLUMS"));
            rig.orch.shutdown().await;
        }
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_agent_is_told_about_a_worktree_until_it_made_one() {
        let mut rig = Rig::new().await;
        let root = rig.dir.path().join("webshop");
        let git = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(&root)
            .status();
        assert!(git.unwrap().success());
        assert!(rig.orch.agent_settings().suggest_worktree);
        let id = rig
            .orch
            .job_create("Fix the footer", Some(rig.project), JobOrigin::You, vec![])
            .await
            .unwrap()
            .id;
        let (process, _) = rig.running(id).await;
        let session = process.to_string();
        rig.told(process, &format!("<--session-id {session} worktree>"))
            .await;

        // Stopped before it made one: told again, from its own row, without
        // it, and in the next run.
        let due = format!("<--resume {session} worktree>");
        rig.stop(id, process).await;
        rig.orch.job_send(id, "alpha").await.unwrap();
        rig.told(process, &due).await;
        rig.running(id).await;
        rig.orch.remove_process(process).await.unwrap();
        rig.orch.job_send(id, "beta").await.unwrap();
        let (process, _) = rig.running(id).await;
        rig.told(process, &due).await;
        rig.told(process, "beta^M").await;
        rig.restart().await;
        let (process, _) = rig.running(id).await;
        rig.told(process, &due).await;

        // It made one: never again, and where it works stays known.
        let made = root.join(".podium/worktrees/footer");
        rig.orch.note_worktree(process, made.clone());
        let resumed = format!("<--resume {session}>");
        rig.stop(id, process).await;
        rig.orch.job_send(id, "gamma").await.unwrap();
        rig.told(process, &resumed).await;
        rig.running(id).await;
        rig.restart().await;
        let (process, _) = rig.running(id).await;
        rig.told(process, &resumed).await;
        assert_eq!(
            rig.job(id).dispatch.worktree,
            OwnWorktree::Made(made.clone())
        );

        // Its session is gone: the next one goes on in that worktree.
        std::fs::create_dir_all(&made).unwrap();
        rig.stop(id, process).await;
        rig.cli.stored.store(false, Ordering::SeqCst);
        rig.orch.job_send(id, "delta").await.unwrap();
        let (process, _) = rig.running(id).await;
        rig.told(process, &format!("<--session-id {process}>"))
            .await;
        let note = format!("worked in the git worktree at {}. ", made.display());
        let prompt = rig.cli.prompts.lock().unwrap().last().unwrap().clone();
        assert!(prompt.contains(&note), "{prompt}");
        let kept = OwnWorktree::Made(made.clone());
        assert_eq!(rig.job(id).dispatch.worktree, kept);
        assert_eq!(rig.orch.worktree_of(process), Some(made.clone()));

        // That is gone too: the rule for any new agent.
        std::fs::remove_dir_all(&made).unwrap();
        rig.stop(id, process).await;
        rig.orch.job_send(id, "epsilon").await.unwrap();
        let (process, _) = rig.running(id).await;
        rig.told(process, &format!("<--session-id {process} worktree>"))
            .await;
        let prompt = rig.cli.prompts.lock().unwrap().last().unwrap().clone();
        assert!(!prompt.contains("the git worktree at"), "{prompt}");
        assert_eq!(rig.job(id).dispatch.worktree, OwnWorktree::Due);
        rig.orch.shutdown().await;
    }

    /// Started again by hand without a session to go on with, on its own row.
    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_restart_by_hand_without_a_session_starts_with_the_thread() {
        for restarts in [true, false] {
            let rig = Rig::new().await;
            let root = rig.dir.path().join("webshop");
            let git = std::process::Command::new("git")
                .args(["init", "--quiet"])
                .arg(&root)
                .status();
            assert!(git.unwrap().success());
            let origin = JobOrigin::You;
            let job = rig
                .orch
                .job_create("Fix the footer", Some(rig.project), origin, vec![]);
            let id = job.await.unwrap().id;
            let (process, _) = rig.running(id).await;
            rig.told(process, "worktree>").await;
            rig.orch.job_send(id, "And PEARS").await.unwrap();
            rig.told(process, "And PEARS^M").await;
            rig.cli.stored.store(false, Ordering::SeqCst);
            let again = async || match restarts {
                true => rig.orch.user_restart_process(process).await.unwrap(),
                false => {
                    rig.orch.stop_process(process).await.unwrap();
                    rig.orch.wait_until_stopped(process).await.unwrap();
                    rig.orch.user_start_process(process).await.unwrap();
                }
            };

            // It made no worktree yet, so it is still told to.
            again().await;
            let session = || rig.job(id).summary.agent.unwrap().session_id.unwrap();
            let line = format!("--session-id {} worktree>", session());
            let screen = rig.told(process, &line).await;
            let (_, second) = screen.rsplit_once("<Fix the footer").unwrap();
            assert!(second.contains("And PEARS"), "{second}");
            assert!(!second.contains("nothing to do now"), "{second}");
            assert!(!second.contains("the git worktree at"), "{second}");

            let made = root.join(".podium/worktrees/footer");
            std::fs::create_dir_all(&made).unwrap();
            rig.orch.note_worktree(process, made.clone());
            again().await;
            let screen = rig
                .told(process, &format!("--session-id {}>", session()))
                .await;
            let (_, third) = screen.rsplit_once("<Fix the footer").unwrap();
            assert!(third.contains("the git worktree at"), "{third}");
            let job = rig.job(id);
            assert_eq!(job.summary.state, JobState::Working);
            assert_eq!(job.dispatch.owes, Owes::Result);
            assert_eq!(rig.orch.worktree_of(process), Some(made));
            let news = job.thread.iter().filter(|e| e.text == NEW_AGENT);
            assert_eq!(news.count(), 2);

            // Handed in: there is nothing to do over again.
            rig.orch.jobs.finish(id, "It works", None).unwrap();
            again().await;
            let screen = rig
                .told(process, &format!("--session-id {}>", session()))
                .await;
            let (_, fourth) = screen.rsplit_once("<Fix the footer").unwrap();
            assert!(fourth.contains("nothing to do now"), "{fourth}");
            assert_eq!(rig.job(id).summary.state, JobState::Ready);
            assert_eq!(rig.orch.list_processes(None).len(), 1);
            rig.orch.shutdown().await;
        }
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn every_way_to_start_the_agent_of_a_job_gives_it_the_same() {
        let mut rig = Rig::new().await;
        let root = rig.dir.path().join("webshop");
        let git = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(&root)
            .status();
        assert!(git.unwrap().success());
        let args = vec!["--model".to_string(), "opus".to_string()];
        // `Rig::pid` has them pass for the other one.
        for adapter in [crate::agent::CLAUDE_CODE.id, "fake"] {
            let args = args.clone();
            rig.orch.set_agent_override(adapter, None, args).unwrap();
        }
        let sketch = rig.dir.path().join("sketch.txt");
        std::fs::write(&sketch, "sample").unwrap();
        let path = sketch.to_string_lossy().into_owned();
        let file = crate::assistant::Attachment::Path { path };
        let here = Some(rig.project);
        let id = rig
            .orch
            .job_create("Fix the footer", here, JobOrigin::You, vec![file])
            .await
            .unwrap()
            .id;
        let (process, _) = rig.running(id).await;
        rig.orch.rename_process(process, "Footer").unwrap();
        let color = rig.orch.process_info(process).unwrap().color;
        let first = rig.cli.launches.lock().unwrap()[0].clone();
        assert!(first.0.contains("sketch.txt") && first.0.contains("opus"));
        assert!(first.0.contains("may offer a worktree false"), "{first:?}");
        assert!(first.1);
        // One launch more, the same but for the worktree once that is there.
        let same = async |rig: &Rig, count: usize, worktree: bool| {
            let (process, _) = rig.running(id).await;
            let launches = rig.cli.launches.lock().unwrap().clone();
            assert_eq!(launches.len(), count);
            assert_eq!(launches[count - 1], (first.0.clone(), worktree), "{count}");
            let info = rig.orch.process_info(process).unwrap();
            assert_eq!((info.name.as_str(), &info.color), ("Footer", &color));
            assert_eq!(rig.orch.list_processes(None).len(), 1);
            process
        };

        // In the place of a stuck one, before and after it made its worktree.
        let todo = rig.orch.add_todo(rig.project, "Move the links", None);
        let todo = todo.unwrap().id;
        rig.orch.assign_todo(rig.project, todo, process).unwrap();
        rig.orch.job_send(id, "And PEARS").await.unwrap();
        let next = rig.orch.respawn_agent(process, "Use GREEN", None).await;
        assert_eq!(same(&rig, 2, true).await, next.unwrap());
        let made = root.join(".podium/worktrees/footer");
        std::fs::create_dir_all(&made).unwrap();
        let (process, _) = rig.running(id).await;
        rig.orch.note_worktree(process, made.clone());
        assert_eq!(rig.orch.agent_for_todo(todo), Some(process));
        let next = rig.orch.respawn_agent(process, "Use BLUE", None).await;
        assert_eq!(same(&rig, 3, false).await, next.unwrap());
        let prompts = rig.cli.prompts.lock().unwrap().clone();
        for prompt in &prompts[1..] {
            for part in [
                "Fix the footer",
                "And PEARS",
                "sketch.txt",
                "Move the links",
            ] {
                assert!(prompt.contains(part), "{part}: {prompt}");
            }
            assert!(!prompt.contains("There is nothing to do now"), "{prompt}");
        }
        assert!(prompts[1].ends_with("Use GREEN\n"), "{}", prompts[1]);
        assert!(!prompts[1].contains("the git worktree at"));
        assert!(prompts[2].contains("the git worktree at"));

        // On its session, in the place of one without, and in a new run.
        let (process, _) = rig.running(id).await;
        rig.orch.remove_process(process).await.unwrap();
        rig.orch.job_send(id, "alpha").await.unwrap();
        let process = same(&rig, 4, false).await;
        rig.stop(id, process).await;
        rig.cli.stored.store(false, Ordering::SeqCst);
        rig.orch.job_send(id, "beta").await.unwrap();
        same(&rig, 5, false).await;
        rig.cli.stored.store(true, Ordering::SeqCst);
        rig.restart().await;
        let process = same(&rig, 6, false).await;

        // The user stopped it: no other agent has the job go on.
        rig.orch.user_stop_process(process).await.unwrap();
        let refused = rig
            .orch
            .respawn_agent(process, "Go on", Some("Sample"))
            .await;
        assert!(refused
            .unwrap_err()
            .to_string()
            .contains("the user stopped"));
        assert_eq!(rig.cli.launches.lock().unwrap().len(), 6);
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_colleague_s_job_says_nothing_about_a_worktree() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        let made = rig.dir.path().join("webshop/.podium/worktrees/footer");
        std::fs::create_dir_all(&made).unwrap();
        rig.orch.note_worktree(process, made);
        rig.stop(id, process).await;
        rig.cli.stored.store(false, Ordering::SeqCst);
        rig.orch.job_send(id, "alpha").await.unwrap();
        let (process, _) = rig.running(id).await;
        rig.told(process, &format!("<--session-id {process}>"))
            .await;
        let prompts = rig.cli.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        assert!(
            !prompts[1].contains("the git worktree at"),
            "{}",
            prompts[1]
        );
        rig.orch.shutdown().await;
    }

    #[tokio::test]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn an_agent_of_an_earlier_run_that_stays_away_is_not_at_work() {
        let rig = Rig::new().await;
        let (id, process) = rig.working().await;
        // The user went on in its terminal, so it owes the job nothing.
        rig.orch.jobs.user_took_over(process);
        rig.orch.shutdown().await;
        let orch = Arc::new(Orchestrator::new());
        orch.set_jobs_path(rig.dir.path().join("jobs.json"));
        let line = || orch.jobs.get(id).unwrap().summary.status_line;
        assert_eq!(line(), "");
        orch.watch_jobs(JobWatchConfig {
            tick: Duration::from_millis(10),
            project_wait: Duration::from_millis(50),
            ..JobWatchConfig::default()
        });
        for _ in 0..3000 {
            if line() == crate::jobs::STOPPED {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it still says that it is at work");
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum At {
        NotStarted,
        InLine,
        Running,
        ExitedWell,
        ExitedBadly,
        FailedToStart,
        Stopped,
        StoppedByTheUser,
        Removed,
        /// Before its job knew it.
        RemovedAtOnce,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Owing {
        Nothing,
        Result,
        /// It was cut off before.
        GoOn,
        /// It asked the colleague something.
        Answer,
    }

    #[derive(Debug, Clone, Copy)]
    struct Case {
        at: At,
        helper: bool,
        owing: Owing,
        /// No agent starts any more.
        broken: bool,
    }

    impl Case {
        /// A job that says "Working" with its agent in this state.
        fn job(&self, rig: &Rig) -> (JobId, ProcessId) {
            let project = rig.orch.open_projects().remove(0).project;
            let origin = match self.owing {
                Owing::Answer => JobOrigin::Colleague {
                    name: "Ada".to_string(),
                    source: "Slack".to_string(),
                    conversation: "C1".to_string(),
                    thread: "1.1".to_string(),
                    trusted: true,
                },
                _ => JobOrigin::You,
            };
            let project = (!self.helper).then_some(project);
            let id = rig.orch.jobs.create("Sample", project, origin, vec![]);
            let id = id.unwrap();
            let process = ProcessId::new();
            {
                let mut inner = rig.orch.inner.lock().unwrap();
                let scope = inner.assistant_scope.as_ref().unwrap().id;
                let spec = crate::process::ProcessSpec {
                    name: "Sample".to_string(),
                    command: String::new(),
                    cwd: rig.dir.path().to_path_buf(),
                    env: Vec::new(),
                    kind: ProcessKind::Agent {
                        adapter: crate::agent::CLAUDE_CODE.id.to_string(),
                    },
                    restart_policy: crate::process::RestartPolicy::Never,
                    color: None,
                };
                let on = if self.helper { scope } else { rig.project };
                super::super::insert_process(&mut inner, process, on, spec, false);
                let exited = |code, stopped: bool| ProcessStatus::Exited {
                    code: Some(code),
                    crashed: code != 0 && !stopped,
                    stopped,
                    at: Utc::now(),
                };
                let (status, phase) = match self.at {
                    At::NotStarted => (ProcessStatus::NotStarted, SubagentPhase::Stopped),
                    At::InLine => (ProcessStatus::NotStarted, SubagentPhase::Queued),
                    At::ExitedWell => (exited(0, false), SubagentPhase::Failed),
                    At::ExitedBadly => (exited(3, false), SubagentPhase::Failed),
                    At::FailedToStart => (ProcessStatus::NotStarted, SubagentPhase::Failed),
                    At::Stopped | At::StoppedByTheUser => {
                        (exited(143, true), SubagentPhase::Stopped)
                    }
                    At::Running | At::Removed | At::RemovedAtOnce => {
                        let (pid, since) = (0, Utc::now());
                        (
                            ProcessStatus::Running { pid, since },
                            SubagentPhase::Running,
                        )
                    }
                };
                let p = inner.processes.get_mut(&process).unwrap();
                p.status = status;
                p.job = Some(id);
                if self.helper {
                    let (kind, now) = (SubagentKind::Lookup, Utc::now());
                    let room = usize::from(phase != SubagentPhase::Queued);
                    let book = &mut inner.subagents;
                    book.admit(process, kind, "Sample", id, room, now);
                    if phase.is_ended() {
                        let why = match self.at {
                            At::FailedToStart => "it could not start: no terminal",
                            _ => "it crashed (exit code 3)",
                        };
                        let why = (phase == SubagentPhase::Failed).then(|| why.to_string());
                        book.finish(&process, phase, why, now, Instant::now());
                    }
                }
            }
            let agent = rig.orch.job_agent(process).unwrap();
            // Under the lock of the list: the watch looks on.
            let inner = rig.orch.inner.lock().unwrap();
            rig.orch.jobs.set_agent(id, agent).unwrap();
            let edited = rig.orch.jobs.edit(id, |job| {
                job.summary.status_line = "Reading".to_string();
                job.dispatch.office = self.helper.then_some(SubagentKind::Lookup);
                job.dispatch.go_on = self.owing == Owing::GoOn;
                job.dispatch.owes = match self.owing {
                    Owing::Nothing => Owes::Nothing,
                    _ => Owes::Result,
                };
                job.dispatch.stopped = self.at == At::StoppedByTheUser;
            });
            edited.unwrap();
            if self.owing == Owing::Answer {
                let to = QuestionTo::Colleague;
                rig.orch.jobs.ask(id, "Which one?", &[], None, to).unwrap();
            }
            drop(inner);
            match self.at {
                At::Removed => rig.orch.remove_process_row(process).unwrap(),
                At::RemovedAtOnce => {
                    rig.orch.remove_process_row(process).unwrap();
                    rig.orch
                        .jobs
                        .edit(id, |job| job.summary.status_line.clear())
                        .unwrap();
                }
                _ => {}
            }
            (id, process)
        }

        async fn run(self) {
            let rig = Rig::new().await;
            rig.cli.broken.store(self.broken, Ordering::SeqCst);
            let (id, process) = self.job(&rig);
            let job = self.settled(&rig, id).await;
            let summary = &job.summary;
            let now = summary.agent.as_ref().unwrap().process_id;
            let said = |text: &str| job.thread.iter().any(|entry| entry.text.contains(text));
            let failed = self.helper && self.at == At::FailedToStart;
            match self.at {
                At::InLine | At::Running => {
                    assert_eq!(now, Some(process), "{self:?}");
                    assert_eq!(summary.status_line, "Reading", "{self:?}");
                }
                At::ExitedWell | At::ExitedBadly if !self.broken => {
                    assert_ne!(now, Some(process), "{self:?}");
                    let status = rig.orch.process_info(now.unwrap()).unwrap().status;
                    assert!(matches!(status, ProcessStatus::Running { .. }), "{self:?}");
                }
                At::ExitedWell | At::ExitedBadly => {
                    assert!(said("The agent could not start again: "), "{job:?}");
                }
                _ if failed => assert!(
                    said("The agent could not start: no terminal."),
                    "{self:?} {job:?}"
                ),
                At::NotStarted | At::FailedToStart if self.owing == Owing::GoOn => {
                    assert!(said("The agent stopped while it was working."), "{job:?}");
                }
                _ => assert_eq!(summary.status_line, crate::jobs::STOPPED, "{self:?}"),
            }
            // Asked, unless the colleague is.
            if said("could not start") {
                let options = &summary.question.as_ref().unwrap().options;
                assert_eq!(options.is_empty(), self.owing == Owing::Answer, "{job:?}");
            }

            // Whatever it was, the user can have it go on.
            rig.cli.broken.store(false, Ordering::SeqCst);
            match &summary.question {
                Some(q) if !q.options.is_empty() => {
                    let button = &q.options[0];
                    rig.orch.job_answer(id, q.id, button).await.unwrap();
                }
                _ => rig.orch.job_send(id, "Go on").await.unwrap(),
            }
            let job = self.settled(&rig, id).await;
            assert_eq!(job.summary.state, JobState::Working, "{self:?} {job:?}");
            assert_ne!(job.summary.status_line, crate::jobs::STOPPED, "{self:?}");
            rig.orch.shutdown().await;
        }

        /// The job once the watch has nothing more to say about it. It says
        /// "Working" only with an agent that runs, waits in line or is on its
        /// way.
        async fn settled(&self, rig: &Rig, id: JobId) -> Job {
            let mut quiet = 0;
            for _ in 0..3000 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let job = rig.job(id);
                let process = job.summary.agent.as_ref().unwrap().process_id;
                let info = process.and_then(|p| rig.orch.process_info(p));
                let there = info.is_some_and(|info| match info.status {
                    ProcessStatus::Running { .. } | ProcessStatus::Stopping => true,
                    ProcessStatus::NotStarted => info.subagent.is_some_and(|s| !s.phase.is_ended()),
                    ProcessStatus::Exited { .. } => false,
                });
                let true_to_it = job.summary.state != JobState::Working
                    || (job.summary.status_line == crate::jobs::STOPPED) != there;
                match true_to_it && !rig.orch.on_its_way(id) {
                    true => quiet += 1,
                    false => quiet = 0,
                }
                if quiet == 8 {
                    return job;
                }
            }
            panic!("{self:?} still says {:?}", rig.job(id));
        }
    }

    /// Also a helper that had handed in its result, with a message waiting.
    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_second_crash_is_left_to_the_user() {
        let rig = Rig::new().await;
        let case = Case {
            at: At::ExitedBadly,
            helper: true,
            owing: Owing::Result,
            broken: false,
        };
        let (id, _) = case.job(&rig);
        let job = case.settled(&rig, id).await;
        let process = job.summary.agent.unwrap().process_id.unwrap();
        {
            let mut inner = rig.orch.inner.lock().unwrap();
            let waits = |job: &mut Job| job.dispatch.unheard.push(job.thread[0].id);
            rig.orch.jobs.edit(id, waits).unwrap();
            let (now, phase) = (Utc::now(), SubagentPhase::Done);
            let book = &mut inner.subagents;
            book.finish(&process, phase, None, now, Instant::now());
            inner.processes.get_mut(&process).unwrap().status = ProcessStatus::Exited {
                code: Some(3),
                crashed: true,
                stopped: false,
                at: now,
            };
        }
        rig.until(id, |job| {
            job.thread.last().unwrap().text == "The agent crashed again."
        })
        .await;
        let job = case.settled(&rig, id).await;
        assert_eq!(job.summary.question.unwrap().options, [TRY_AGAIN]);
        rig.orch.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[cfg_attr(windows, ignore = "the fake CLI is POSIX shell")]
    async fn a_job_says_working_only_with_an_agent_that_is_there_or_on_its_way() {
        let mut cases = Vec::new();
        for at in [
            At::NotStarted,
            At::InLine,
            At::Running,
            At::ExitedWell,
            At::ExitedBadly,
            At::FailedToStart,
            At::Stopped,
            At::StoppedByTheUser,
            At::Removed,
            At::RemovedAtOnce,
        ] {
            for owing in [Owing::Nothing, Owing::Result, Owing::GoOn, Owing::Answer] {
                for (helper, broken) in [(false, false), (false, true), (true, false), (true, true)]
                {
                    // Only a helper waits in line, and only one that ended by
                    // itself is started again before the user said so.
                    let ended = matches!(at, At::ExitedWell | At::ExitedBadly);
                    if (helper || at != At::InLine) && (ended || !broken) {
                        cases.push(Case {
                            at,
                            helper,
                            owing,
                            broken,
                        });
                    }
                }
            }
        }
        for some in cases.chunks(16) {
            let mut running = tokio::task::JoinSet::new();
            for case in some.iter().copied() {
                running.spawn(case.run());
            }
            while let Some(done) = running.join_next().await {
                done.unwrap();
            }
        }
    }
}
