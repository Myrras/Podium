//! Jobs on the [`Orchestrator`]: the store ([`crate::jobs`]), the calls that
//! wait for an answer, and the seams that start, reach and resume the agent
//! on a job.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::oneshot;

use super::delivery::worded;
use super::{Orchestrator, LOCK_POISONED};
use crate::assistant::Attachment;
use crate::error::{CoreError, CoreResult};
use crate::ids::{JobId, ProcessId, ProjectId, QuestionId};
use crate::jobs::{
    About, Decision, Heard, Job, JobAgent, JobOrigin, JobProject, JobSummary, QuestionTo,
    ThreadFrom, Updated,
};
use crate::process::ProcessStatus;

/// An answer on its way to a waiting call, which confirms that it has it. An
/// answer sent to a call that ends before reading it goes unconfirmed, so it
/// is not lost.
type Answer = (String, oneshot::Sender<()>);

/// The calls in [`Orchestrator::job_wait_answer`], by question.
pub(super) type AnswerWaiters = Mutex<HashMap<QuestionId, oneshot::Sender<Answer>>>;

/// One waiting call; takes itself off the map however it ends, also when its
/// future is dropped.
struct Waiter<'a> {
    waiters: &'a AnswerWaiters,
    question: QuestionId,
    answer: oneshot::Receiver<Answer>,
}

impl<'a> Waiter<'a> {
    /// Wait for `question`, ending an earlier call that did.
    fn register(waiters: &'a AnswerWaiters, question: QuestionId) -> Self {
        let (sender, answer) = oneshot::channel();
        waiters
            .lock()
            .expect(LOCK_POISONED)
            .insert(question, sender);
        Self {
            waiters,
            question,
            answer,
        }
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        // Closed first, to tell its own sender from that of a later call.
        self.answer.close();
        let mut waiters = self.waiters.lock().expect(LOCK_POISONED);
        if waiters.get(&self.question).is_some_and(|s| s.is_closed()) {
            waiters.remove(&self.question);
        }
    }
}

impl Orchestrator {
    /// Point the job store at its backing file (app data dir) and load it.
    /// Until this is called, jobs are held in memory only.
    pub fn set_jobs_path(&self, path: PathBuf) {
        if !self.jobs.set_path(path) {
            self.agent_settings.lost();
            self.tell_lost(
                "Podium could not read its jobs. The file is kept as jobs.json.bad. What \
                 colleagues wrote until now waits for you, also from who you trust.",
            );
        }
        self.sync_job_projects();
    }

    /// That a file was unreadable, for the UI once it is there.
    pub(super) fn tell_lost(&self, what: &str) {
        let mut notices = self.notices.lock().expect(LOCK_POISONED);
        notices.push(what.to_string());
    }

    /// What the user has to be told about this start, once.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.lock().expect(LOCK_POISONED))
    }

    /// Every job, newest update first.
    pub fn jobs_list(&self) -> Vec<JobSummary> {
        self.jobs.list()
    }

    /// One job with its thread. Without the dispatcher's notes (paths, memory
    /// lines): what this returns goes to the webview.
    pub fn job_get(&self, id: JobId) -> CoreResult<Job> {
        let mut job = self.jobs.get(id)?;
        job.dispatch = Default::default();
        Ok(job)
    }

    /// Create a job and have it dispatched. It is stored and published
    /// before the dispatcher starts: the UI shows the card at once.
    pub async fn job_create(
        &self,
        text: &str,
        project_id: Option<ProjectId>,
        origin: JobOrigin,
        attachments: Vec<Attachment>,
    ) -> CoreResult<JobSummary> {
        let project = self.job_project(project_id)?;
        // Control characters too: the path goes into the agent's prompt, on a
        // line of its own.
        if attachments.iter().any(|a| {
            matches!(a, Attachment::Path { path }
                if !Path::new(path).is_absolute() || path.contains(char::is_control))
        }) {
            return Err(CoreError::InvalidInput(
                "an attachment's file path must be absolute and without control characters"
                    .to_string(),
            ));
        }
        let names = attachments.iter().map(Attachment::name).collect();
        let id = self.jobs.create(text, project, origin, names)?;
        // The project may have closed since it was looked up.
        self.sync_job_projects();
        self.dispatch_job(id, attachments).await?;
        Ok(self.jobs.get(id)?.summary)
    }

    pub(super) fn job_project(&self, id: Option<ProjectId>) -> CoreResult<Option<JobProject>> {
        let Some(id) = id else {
            return Ok(None);
        };
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let project = inner.projects.get(&id).ok_or(CoreError::ProjectNotFound)?;
        let info = project.info(id);
        Ok(Some(JobProject {
            id: Some(id),
            root: info.root.to_string_lossy().into_owned(),
            name: info.name,
        }))
    }

    /// A message from the user; reopens a finished job. Not an answer: a call
    /// waiting for one ends without.
    pub async fn job_send(&self, id: JobId, text: &str) -> CoreResult<()> {
        let updated = self.jobs.send(id, text)?;
        self.end_wait(updated.closed);
        self.resume_job_agent(id).await
    }

    /// The user's answer to `question`, refused unless that is the job's open
    /// one.
    pub async fn job_answer(
        &self,
        id: JobId,
        question: QuestionId,
        answer: &str,
    ) -> CoreResult<()> {
        let waiting = self.is_waited_for(question);
        let updated = self.jobs.answer(id, question, answer, waiting)?;
        match updated.decided {
            None => {
                self.pass_answer_on(id, ThreadFrom::You, updated, waiting)
                    .await
            }
            Some(Decision::Ignore) => self.back_to_work(id).await,
            Some(Decision::GoOn) => self.resume_job_agent(id).await,
            Some(Decision::Always) => {
                let trusted = self.trust_colleague(id);
                self.resume_job_agent(id).await?;
                trusted.map(|_| ())
            }
        }
    }

    /// Let the agent on a colleague's job do what one on the user's own jobs
    /// may do: it goes on, on the same session, with those rights. Only for
    /// the user: nothing an agent can call leads here.
    pub async fn job_allow_changes(&self, id: JobId) -> CoreResult<()> {
        let updated = self.jobs.allow_changes(id)?;
        self.end_wait(updated.closed);
        self.resume_job_agent(id).await
    }

    /// The user looked at the job: a `ready` one is `done`.
    pub fn job_seen(&self, id: JobId) -> CoreResult<()> {
        self.jobs.seen(id)
    }

    /// Put a `ready` or `done` job back to work. Its agent comes back and
    /// waits for what the user writes.
    pub async fn job_reopen(&self, id: JobId) -> CoreResult<()> {
        self.jobs.reopen(id)?;
        self.resume_job_agent(id).await
    }

    /// Match every job to the projects open right now. The orchestrator lock
    /// is held throughout, so an open and a close cannot apply out of order.
    pub(super) fn sync_job_projects(&self) {
        let inner = self.inner.lock().expect(LOCK_POISONED);
        let open = inner
            .projects
            .iter()
            .map(|(id, p)| (p.root.to_string_lossy().into_owned(), *id))
            .collect();
        self.jobs.sync_projects(&open);
    }

    /// Hand an answer to the call waiting for it, else to the agent as a
    /// message: exactly one of the two. `waiting`: a call was there when it was
    /// stored, so the agent does not have to get it as a message yet.
    async fn pass_answer_on(
        &self,
        id: JobId,
        from: ThreadFrom,
        updated: Updated,
        waiting: bool,
    ) -> CoreResult<()> {
        let entry = updated.entry.map(|entry| About::Entry(id, entry));
        let sender = updated.closed.and_then(|question| {
            self.answer_waiters
                .lock()
                .expect(LOCK_POISONED)
                .remove(&question)
        });
        if let Some(sender) = sender {
            let (confirm, confirmed) = oneshot::channel();
            // This call is the agent reading it, so it needs the same label.
            let text = worded(from, &updated.text);
            if sender.send((text, confirm)).is_ok() && confirmed.await.is_ok() {
                if let Some(entry) = &entry {
                    self.jobs.heard(entry);
                }
                return Ok(());
            }
        }
        if let (true, Some(About::Entry(id, entry))) = (waiting, entry) {
            self.jobs.unheard(id, entry);
        }
        self.resume_job_agent(id).await
    }

    /// Whether a call of the agent waits for the answer to this question; if
    /// not, that reaches it as a message. Public for the MCP tests in
    /// `tests/`: a question can be seen just before its call waits.
    pub fn is_waited_for(&self, question: QuestionId) -> bool {
        let waiters = self.answer_waiters.lock().expect(LOCK_POISONED);
        waiters.contains_key(&question)
    }

    /// End the call waiting for a question that closed without an answer.
    pub(super) fn end_wait(&self, closed: Option<QuestionId>) {
        if let Some(question) = closed {
            self.answer_waiters
                .lock()
                .expect(LOCK_POISONED)
                .remove(&question);
        }
    }
}

// Called by the dispatcher, the job MCP tools, the lifecycle task and the
// Slack/Teams intake.
impl Orchestrator {
    /// Put an agent on the job; a `starting` job is `working` from then on.
    /// Public for the MCP tests in `tests/job_tools.rs`.
    pub fn job_set_agent(&self, id: JobId, agent: JobAgent) -> CoreResult<()> {
        self.jobs.set_agent(id, agent).map(|_| ())
    }

    pub(crate) fn job_add_entry(&self, id: JobId, from: ThreadFrom, text: &str) -> CoreResult<()> {
        self.jobs.add_entry(id, from, text).map(|_| ())
    }

    pub(crate) fn job_set_status_line(&self, id: JobId, line: &str) -> CoreResult<()> {
        self.jobs.set_status_line(id, line).map(|_| ())
    }

    /// `change` comes from the agent itself, so it is at work. Podium may not
    /// have seen that the user told it to go on in its terminal: it gets what
    /// waited for that now.
    pub(super) fn went_on<T>(
        &self,
        id: JobId,
        change: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<T> {
        let agent = self.jobs.get(id)?.summary.agent;
        let process = agent.and_then(|agent| agent.process_id);
        let process = process.filter(|process| self.jobs.goes_on(*process).is_some());
        let changed = change();
        if let Some(process) = process {
            self.post_to_agent(id, process);
        }
        changed
    }

    /// Ask a question, which also adds it to the thread and replaces the one
    /// that was open. `recommended` is an index into `options`.
    pub(crate) fn job_ask(
        &self,
        id: JobId,
        text: &str,
        options: &[String],
        recommended: Option<usize>,
        to: QuestionTo,
    ) -> CoreResult<QuestionId> {
        let (question, updated) =
            self.went_on(id, || self.jobs.ask(id, text, options, recommended, to))?;
        self.end_wait(updated.closed);
        if to == QuestionTo::Colleague {
            self.send_draft(id);
        }
        Ok(question)
    }

    /// Wait up to `timeout` for the answer to `question`, asked with
    /// [`Self::job_ask`]. An answer comes back from here or reaches the agent
    /// as a message, never both and never neither.
    ///
    /// `None` means there is nothing to wait for any more: the time is up, or
    /// the question closed or was already answered. Whatever the user or the
    /// colleague writes then arrives as a message.
    pub(crate) async fn job_wait_answer(
        &self,
        id: JobId,
        question: QuestionId,
        timeout: Duration,
    ) -> Option<String> {
        let mut waiter = Waiter::register(&self.answer_waiters, question);
        // Checked only once registered. An answer closes the question first
        // and looks for a waiter next, so one that came before this call
        // either finds the waiter gone unread or never saw it: both deliver.
        if !self.jobs.has_question(id, question) {
            return None;
        }
        let (text, confirm) = tokio::time::timeout(timeout, &mut waiter.answer)
            .await
            .ok()?
            .ok()?;
        let _ = confirm.send(());
        Some(text)
    }

    /// A colleague wrote back on the job, in the messages `heard`: closes a
    /// question that was theirs and passes the text on. A question for the
    /// user stays open. On a finished job, or one whose agent is not running,
    /// only someone `trusted` gets that far, and nobody once the user allowed
    /// changes; for others the user is asked.
    pub(crate) async fn job_colleague_reply(
        &self,
        id: JobId,
        text: &str,
        heard: Vec<Heard>,
        trusted: bool,
    ) -> CoreResult<()> {
        let job = self.jobs.get(id)?.summary;
        let theirs = job.question.filter(|q| q.to == QuestionTo::Colleague);
        let waiting = theirs.is_some_and(|q| self.is_waited_for(q.id));
        let agent_runs = job
            .agent
            .and_then(|agent| self.process_info(agent.process_id?))
            .is_some_and(|process| matches!(process.status, ProcessStatus::Running { .. }));
        let updated = self
            .jobs
            .colleague_reply(id, text, heard, trusted, agent_runs, waiting)?;
        match updated {
            Some(updated) => {
                self.pass_answer_on(id, ThreadFrom::Colleague, updated, waiting)
                    .await
            }
            None => Ok(()),
        }
    }

    /// The agent's result: the job is `ready`.
    pub(crate) fn job_finish(&self, id: JobId, result: &str) -> CoreResult<()> {
        self.job_finish_with(id, result, None)
    }

    /// [`Self::job_finish`], with what the agent wrote for the colleague who
    /// asked.
    pub(crate) fn job_finish_with(
        &self,
        id: JobId,
        result: &str,
        reply: Option<&str>,
    ) -> CoreResult<()> {
        let updated = self.went_on(id, || self.jobs.finish(id, result, reply))?;
        self.end_wait(updated.closed);
        if reply.is_some() {
            self.send_draft(id);
        }
        Ok(())
    }

    /// The job the agent in this process works on.
    pub(crate) fn job_by_process(&self, process: ProcessId) -> Option<JobId> {
        self.jobs.by_process(process)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::RefCell;
    use std::future::{poll_fn, Future};
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::Poll;

    use super::super::insert_process;
    use super::*;
    use crate::jobs::JobState;
    use crate::process::{ProcessKind, ProcessSpec, ProcessStatus, RestartPolicy};

    thread_local! {
        /// What was queued for an agent. Per thread, and `tokio::test`
        /// keeps a test and its tasks on one.
        pub(in crate::orchestrator) static TOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    /// Longer than any test may take: a wait that hangs fails on it.
    const LONG: Duration = Duration::from_secs(60);

    fn told() -> Vec<String> {
        TOLD.take()
    }

    /// How a late "Yes" to [`ask`] reads.
    const LATE_YES: &str = "[Podium] The user's answer to your question \"Merge now?\": Yes";

    fn waiting(orch: &Orchestrator) -> usize {
        orch.answer_waiters.lock().unwrap().len()
    }

    /// An agent that runs but never gets ready: it has no terminal, so what
    /// it is told stays in its queue.
    pub(in crate::orchestrator) fn agent(orch: &Orchestrator) -> ProcessId {
        let id = ProcessId::new();
        let spec = ProcessSpec {
            name: "checkout-fix".to_string(),
            command: String::new(),
            cwd: PathBuf::new(),
            env: Vec::new(),
            kind: ProcessKind::Agent {
                adapter: "fake".to_string(),
            },
            restart_policy: RestartPolicy::Never,
            color: None,
        };
        let mut inner = orch.inner.lock().unwrap();
        insert_process(&mut inner, id, ProjectId::new(), spec, false);
        inner.processes.get_mut(&id).unwrap().status = ProcessStatus::Running {
            pid: 0,
            since: chrono::Utc::now(),
        };
        id
    }

    async fn job(orch: &Orchestrator) -> JobId {
        told();
        let id = orch
            .job_create("Fix the login redirect", None, JobOrigin::You, vec![])
            .await
            .unwrap()
            .id;
        orch.job_set_agent(
            id,
            JobAgent {
                process_id: Some(agent(orch)),
                session_id: None,
                name: "checkout-fix".to_string(),
                color: None,
            },
        )
        .unwrap();
        id
    }

    /// The watch takes an agent that is not in the list off its job, which is
    /// then no longer found by it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_never_leaves_the_list_before_its_job_knows_that_the_user_stopped_it() {
        let dir = tempfile::tempdir().unwrap();
        let orch = Arc::new(Orchestrator::new());
        for closes in [true, false] {
            let project = orch.open_project(dir.path().to_path_buf()).await.unwrap();
            let id = job(&orch).await;
            let agent = orch.job_get(id).unwrap().summary.agent.unwrap();
            let process = agent.process_id.unwrap();
            {
                let mut inner = orch.inner.lock().unwrap();
                let p = inner.processes.get_mut(&process).unwrap();
                p.project_id = project;
                p.spec.name = "renamed just now".to_string();
            }
            let mut taking = None;
            let change = |job: &mut Job| {
                // From here on nobody else can look at or change a job.
                assert!(!job.dispatch.stopped);
                let orch = Arc::clone(&orch);
                let taken = Arc::clone(&orch);
                taking = Some(tokio::spawn(async move {
                    match closes {
                        true => taken.close_project(project).await,
                        false => taken.user_remove_process(process).await,
                    }
                }));
                for _ in 0..50 {
                    std::thread::sleep(Duration::from_millis(1));
                    if let Ok(inner) = orch.inner.try_lock() {
                        assert!(inner.processes.contains_key(&process), "{closes}");
                    }
                }
            };
            orch.jobs.edit(id, change).unwrap();
            taking.unwrap().await.unwrap().unwrap();
            let job = orch.jobs.get(id).unwrap();
            assert!(job.dispatch.stopped, "{closes}");
            let agent = job.summary.agent.unwrap();
            assert_eq!(agent.process_id, None);
            assert_eq!(agent.name, "renamed just now");
        }
    }

    #[tokio::test]
    async fn a_stop_counts_while_the_job_does_not_know_its_new_agent_yet() {
        let orch = Orchestrator::new();
        for first in [true, false] {
            let id = match first {
                true => orch.jobs.create("Sample", None, JobOrigin::You, vec![]),
                false => Ok(job(&orch).await),
            }
            .unwrap();
            let new = agent(&orch);
            let on_job = |process: &ProcessId| {
                let mut inner = orch.inner.lock().unwrap();
                inner.processes.get_mut(process).unwrap().job = Some(id);
            };
            on_job(&new);
            orch.user_stops(&orch.inner.lock().unwrap(), new);
            assert!(orch.jobs.get(id).unwrap().dispatch.stopped, "{first}");

            // One that another took over from says nothing about the job.
            orch.link_agent(id, new, &[]);
            orch.jobs.user_started(new);
            let next = agent(&orch);
            on_job(&next);
            orch.link_agent(id, next, &[]);
            orch.user_stops(&orch.inner.lock().unwrap(), new);
            assert!(!orch.jobs.get(id).unwrap().dispatch.stopped);
        }
    }

    fn ask(orch: &Orchestrator, id: JobId, to: QuestionTo) -> QuestionId {
        let options = ["Yes".to_string(), "No".to_string()];
        orch.job_ask(id, "Merge now?", &options, Some(0), to)
            .unwrap()
    }

    /// A job with an open question and a call waiting for its answer.
    async fn job_waiting(
        to: QuestionTo,
        timeout: Duration,
    ) -> (
        Arc<Orchestrator>,
        JobId,
        QuestionId,
        tokio::task::JoinHandle<Option<String>>,
    ) {
        let orch = Arc::new(Orchestrator::new());
        let id = job(&orch).await;
        let question = ask(&orch, id, to);
        let wait = tokio::spawn({
            let orch = Arc::clone(&orch);
            async move { orch.job_wait_answer(id, question, timeout).await }
        });
        while waiting(&orch) == 0 {
            tokio::task::yield_now().await;
        }
        (orch, id, question, wait)
    }

    /// Poll once, which must not finish it.
    async fn poll_once<F: Future>(future: &mut Pin<Box<F>>) {
        let pending = poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx).is_pending())).await;
        assert!(pending);
    }

    #[tokio::test]
    async fn an_answer_goes_to_the_waiting_call_only() {
        let (orch, id, question, wait) = job_waiting(QuestionTo::You, LONG).await;
        orch.job_answer(id, question, "Yes").await.unwrap();
        assert_eq!(wait.await.unwrap().as_deref(), Some("Yes"));
        assert!(told().is_empty());
        assert_eq!(waiting(&orch), 0);
        // The next message has nobody waiting.
        orch.job_send(id, "Thanks").await.unwrap();
        assert_eq!(told(), vec!["Thanks"]);
    }

    #[tokio::test]
    async fn an_answer_before_the_wait_starts_is_delivered_and_not_waited_for() {
        let orch = Orchestrator::new();
        let id = job(&orch).await;
        let question = ask(&orch, id, QuestionTo::You);
        orch.job_answer(id, question, "Yes").await.unwrap();
        assert_eq!(told(), vec![LATE_YES]);
        assert_eq!(orch.job_wait_answer(id, question, LONG).await, None);
        assert!(told().is_empty());
        assert_eq!(waiting(&orch), 0);
    }

    #[tokio::test]
    async fn an_answer_after_the_timeout_is_delivered() {
        let (orch, id, question, wait) =
            job_waiting(QuestionTo::You, Duration::from_millis(10)).await;
        assert_eq!(wait.await.unwrap(), None);
        assert_eq!(waiting(&orch), 0);
        orch.job_answer(id, question, "Yes").await.unwrap();
        assert_eq!(told(), vec![LATE_YES]);
    }

    #[tokio::test]
    async fn a_late_answer_names_its_question_on_one_line_and_is_no_command() {
        let orch = Orchestrator::new();
        let id = job(&orch).await;
        let text = format!("Which one?\n\n1. {}", "x".repeat(300));
        let question = orch.job_ask(id, &text, &[], None, QuestionTo::You).unwrap();
        orch.job_answer(id, question, "/clear").await.unwrap();
        let told = told().remove(0);
        let question = told
            .strip_prefix("[Podium] The user's answer to your question \"Which one? 1. x")
            .and_then(|rest| rest.strip_suffix("\": /clear"))
            .unwrap_or_else(|| panic!("{told}"));
        assert_eq!(question.chars().count(), 200 - "Which one? 1. x".len());
    }

    #[tokio::test]
    async fn a_late_answer_brings_in_only_the_files_the_user_named() {
        let orch = Orchestrator::new();
        let id = job(&orch).await;
        let options = ["Read @/option".to_string()];
        for (answer, told_as) in [
            (options[0].as_str(), "Read @\u{200b}/option"),
            ("Read @/typed", "Read @/typed"),
        ] {
            let text = "Look at @/asked?";
            let to = QuestionTo::You;
            let question = orch.job_ask(id, text, &options, None, to).unwrap();
            orch.job_answer(id, question, answer).await.unwrap();
            assert_eq!(
                told().pop().unwrap(),
                format!(
                    "[Podium] The user's answer to your question \"Look at \
                     @\u{200b}/asked?\": {told_as}"
                )
            );
        }
    }

    #[tokio::test]
    async fn an_answer_after_the_caller_left_is_delivered() {
        let (orch, id, question, wait) = job_waiting(QuestionTo::You, LONG).await;
        wait.abort();
        assert!(wait.await.unwrap_err().is_cancelled());
        assert_eq!(waiting(&orch), 0);
        orch.job_answer(id, question, "Yes").await.unwrap();
        assert_eq!(told(), vec![LATE_YES]);
    }

    #[tokio::test]
    async fn an_answer_the_leaving_caller_never_read_is_delivered() {
        let orch = Orchestrator::new();
        let id = job(&orch).await;
        let question = ask(&orch, id, QuestionTo::You);
        let mut wait = Box::pin(orch.job_wait_answer(id, question, LONG));
        poll_once(&mut wait).await;
        // Sent to the waiter, which is dropped before it looks.
        let mut answer = Box::pin(orch.job_answer(id, question, "Yes"));
        poll_once(&mut answer).await;
        assert!(told().is_empty());
        drop(wait);
        answer.await.unwrap();
        assert_eq!(told(), vec![LATE_YES]);
        assert_eq!(waiting(&orch), 0);
    }

    #[tokio::test]
    async fn a_question_that_closes_unanswered_ends_the_wait() {
        let (orch, id, question, wait) = job_waiting(QuestionTo::You, LONG).await;
        let newer = ask(&orch, id, QuestionTo::You);
        assert_eq!(wait.await.unwrap(), None, "replaced");
        // A late click on the old one does not answer the new one.
        assert!(orch.job_answer(id, question, "Yes").await.is_err());
        assert!(orch.jobs.has_question(id, newer));
        assert!(told().is_empty());

        let (orch, id, _, wait) = job_waiting(QuestionTo::You, LONG).await;
        orch.job_finish(id, "Merged").unwrap();
        assert_eq!(wait.await.unwrap(), None, "finished");
        assert!(told().is_empty());

        let (orch, id, _, wait) = job_waiting(QuestionTo::You, LONG).await;
        orch.job_send(id, "Wait for the tests").await.unwrap();
        assert_eq!(wait.await.unwrap(), None, "a message instead");
        assert_eq!(told(), vec!["Wait for the tests"]);
        assert_eq!(waiting(&orch), 0);
    }

    #[tokio::test]
    async fn a_second_wait_takes_over_from_the_first() {
        let (orch, id, question, first) = job_waiting(QuestionTo::You, LONG).await;
        let mut second = Box::pin(orch.job_wait_answer(id, question, LONG));
        poll_once(&mut second).await;
        assert_eq!(first.await.unwrap(), None);
        assert_eq!(waiting(&orch), 1, "the first took only itself off");
        let (answered, text) = tokio::join!(orch.job_answer(id, question, "No"), second);
        answered.unwrap();
        assert_eq!(text.as_deref(), Some("No"));
        assert!(told().is_empty());
    }

    #[tokio::test]
    async fn a_colleague_s_reply_answers_their_question_and_not_the_user_s() {
        let (orch, id, question, wait) = job_waiting(QuestionTo::Colleague, LONG).await;
        orch.job_colleague_reply(id, "\u{1b}[2JStaging, please", vec![], false)
            .await
            .unwrap();
        // Cleaned, since it may end up in a terminal, and labelled like a
        // message, so it does not read as the user's word.
        let answer = wait.await.unwrap().unwrap();
        assert!(answer.starts_with("[Podium] A message from the colleague"));
        assert!(answer.ends_with("\n> [2JStaging, please"), "{answer}");
        assert!(!orch.jobs.has_question(id, question));
        assert!(told().is_empty());
        let job = orch.job_get(id).unwrap();
        assert_eq!(job.thread.last().unwrap().from, ThreadFrom::Colleague);
        assert_eq!(job.summary.state, JobState::Working);

        let (orch, id, question, wait) = job_waiting(QuestionTo::You, LONG).await;
        orch.job_colleague_reply(id, "Any news?", vec![], false)
            .await
            .unwrap();
        assert_eq!(told(), vec!["Any news?"]);
        assert!(orch.jobs.has_question(id, question));
        assert_eq!(orch.job_get(id).unwrap().summary.state, JobState::NeedsYou);
        orch.job_answer(id, question, "Yes").await.unwrap();
        assert_eq!(wait.await.unwrap().as_deref(), Some("Yes"));
    }

    #[tokio::test]
    async fn job_get_leaves_the_dispatcher_s_notes_out() {
        let orch = Orchestrator::new();
        let id = job(&orch).await;
        orch.jobs
            .edit(id, |job| {
                job.dispatch.files = vec!["/tmp/job-files/1.png".to_string()];
                job.dispatch.rules = Some(vec!["Ask before a deploy".to_string()]);
            })
            .unwrap();
        let sent = serde_json::to_value(orch.job_get(id).unwrap()).unwrap();
        assert!(sent.get("dispatch").is_none(), "{sent}");
        // Still there for the dispatcher.
        assert!(orch.jobs.get(id).unwrap().dispatch.rules.is_some());
    }
}
