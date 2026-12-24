//! Seam: bringing back the agent of a job without a project. Filled in by the
//! office task.

use super::Orchestrator;
use crate::error::{CoreError, CoreResult};
use crate::ids::ProcessId;
use crate::jobs::Job;

impl Orchestrator {
    pub(crate) async fn resume_office_agent(&self, _job: &Job) -> CoreResult<ProcessId> {
        Err(CoreError::InvalidInput(
            "an agent without a project cannot be resumed yet".to_string(),
        ))
    }
}
