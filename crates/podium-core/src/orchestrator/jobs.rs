//! Jobs on the [`Orchestrator`]: the store ([`crate::jobs`]) plus the seams
//! that start, reach and resume the agent on a job.

use std::path::{Path, PathBuf};

use super::{Orchestrator, LOCK_POISONED};
use crate::assistant::{Attachment, AttachmentInfo};
use crate::error::{CoreError, CoreResult};
use crate::ids::{JobId, ProcessId, ProjectId};
use crate::jobs::{Job, JobAgent, JobOrigin, JobQuestion, JobSummary, ThreadFrom};

impl Orchestrator {
    /// Point the job store at its backing file (app data dir) and load it.
    /// Until this is called, jobs are held in memory only.
    pub fn set_jobs_path(&self, path: PathBuf) {
        self.jobs.set_path(path);
    }

    /// Every job, newest update first.
    pub fn jobs_list(&self) -> Vec<JobSummary> {
        self.jobs.list()
    }

    /// One job with its thread.
    pub fn job_get(&self, id: JobId) -> CoreResult<Job> {
        self.jobs.get(id)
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
        if let Some(id) = project_id {
            let inner = self.inner.lock().expect(LOCK_POISONED);
            if !inner.projects.contains_key(&id) {
                return Err(CoreError::ProjectNotFound);
            }
        }
        if attachments
            .iter()
            .any(|a| matches!(a, Attachment::Path { path } if !Path::new(path).is_absolute()))
        {
            return Err(CoreError::InvalidInput(
                "an attachment's file path must be absolute".to_string(),
            ));
        }
        let names = attachments
            .iter()
            .map(|a| AttachmentInfo::from(a).name)
            .collect();
        let id = self.jobs.create(text, project_id, origin, names)?;
        self.dispatch_job(id, attachments).await?;
        Ok(self.jobs.get(id)?.summary)
    }

    /// A message from the user; reopens a finished job.
    pub async fn job_send(&self, id: JobId, text: &str) -> CoreResult<()> {
        self.jobs.send(id, text)?;
        self.tell_job_agent(id, text).await
    }

    /// The user's answer to the job's open question.
    pub async fn job_answer(&self, id: JobId, answer: &str) -> CoreResult<()> {
        self.jobs.answer(id, answer)?;
        self.tell_job_agent(id, answer).await
    }

    /// The user looked at the job: a `ready` one is `done`.
    pub fn job_seen(&self, id: JobId) -> CoreResult<()> {
        self.jobs.seen(id)
    }

    /// Put a `ready` or `done` job back to work.
    pub async fn job_reopen(&self, id: JobId) -> CoreResult<()> {
        self.jobs.reopen(id)?;
        self.resume_job_agent(id).await
    }

    /// Pass on what the user wrote: to the running agent, else by resuming
    /// it. A job without an agent is still being dispatched, and its agent
    /// will start from the thread.
    async fn tell_job_agent(&self, id: JobId, text: &str) -> CoreResult<()> {
        match self.jobs.get(id)?.summary.agent {
            Some(JobAgent {
                process_id: Some(process),
                ..
            }) => self.deliver(process, text).await.map(|_| ()),
            Some(_) => self.resume_job_agent(id).await,
            None => Ok(()),
        }
    }
}

// Called by the dispatcher, the job MCP tools and the lifecycle task.
#[allow(dead_code)]
impl Orchestrator {
    /// Put an agent on the job; a `starting` job is `working` from then on.
    pub(crate) fn job_set_agent(&self, id: JobId, agent: JobAgent) -> CoreResult<()> {
        self.jobs.set_agent(id, agent)
    }

    pub(crate) fn job_add_entry(&self, id: JobId, from: ThreadFrom, text: &str) -> CoreResult<()> {
        self.jobs.add_entry(id, from, text)
    }

    pub(crate) fn job_set_status_line(&self, id: JobId, line: &str) -> CoreResult<()> {
        self.jobs.set_status_line(id, line)
    }

    /// Open a question, replacing the one that was open. Adds no thread
    /// entry.
    pub(crate) fn job_ask(&self, id: JobId, question: JobQuestion) -> CoreResult<()> {
        self.jobs.ask(id, question)
    }

    /// The agent's result: the job is `ready`.
    pub(crate) fn job_finish(&self, id: JobId, result: &str) -> CoreResult<()> {
        self.jobs.finish(id, result)
    }

    /// The job the agent in this process works on.
    pub(crate) fn job_by_process(&self, process: ProcessId) -> Option<JobId> {
        self.jobs.by_process(process)
    }
}
