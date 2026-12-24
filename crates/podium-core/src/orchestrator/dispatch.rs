//! Seam: who picks a new job up. Filled in by the dispatcher task.

use super::Orchestrator;
use crate::assistant::Attachment;
use crate::error::CoreResult;
use crate::ids::JobId;

impl Orchestrator {
    /// Find or start the agent for a `starting` job and hand it the request
    /// (the job's first thread entry) with its attachments.
    ///
    /// The job is already stored and on screen, so an error here does not
    /// undo it: the user sees the error while the job stays `starting`.
    pub(crate) async fn dispatch_job(
        &self,
        _id: JobId,
        _attachments: Vec<Attachment>,
    ) -> CoreResult<()> {
        Ok(())
    }
}
