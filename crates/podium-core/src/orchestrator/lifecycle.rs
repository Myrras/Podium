//! Seam: bringing a job's agent back. Filled in by the lifecycle task.

use super::Orchestrator;
use crate::error::CoreResult;
use crate::ids::JobId;

impl Orchestrator {
    /// Resume the agent of a job that is `working` again but has no running
    /// process, from its `session_id`. What the user wrote is already in the
    /// job's thread.
    pub(crate) async fn resume_job_agent(&self, _id: JobId) -> CoreResult<()> {
        Ok(())
    }
}
