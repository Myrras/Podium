//! Seam: how a message reaches a running agent. Filled in by the delivery
//! task.

use super::Orchestrator;
use crate::error::CoreResult;
use crate::ids::ProcessId;
use crate::jobs::ThreadFrom;

/// What happened to a message.
// Nothing builds the other three until the delivery task does.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Typed into the agent's terminal.
    Typed,
    /// Waiting for the agent to be free.
    Queued,
    /// The agent was not running; it was resumed with the message.
    Resumed,
    /// Not delivered.
    Held,
}

impl Orchestrator {
    /// Get `text` to the agent in `process`.
    /// `from` decides how it reads: the user's own words, or labelled as a colleague's.
    ///
    /// The message is already in the job's thread and an answered question
    /// is closed by the time this runs, so the user cannot simply retry:
    /// answer [`Delivery::Held`] for a message that can still be delivered
    /// later, and an error only for one that never will.
    pub(crate) async fn deliver(
        &self,
        _process: ProcessId,
        _from: ThreadFrom,
        _text: &str,
    ) -> CoreResult<Delivery> {
        Ok(Delivery::Held)
    }
}
