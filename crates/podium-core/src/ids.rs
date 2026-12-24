//! Strongly-typed UUID newtypes for projects, processes, and to-dos.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! uuid_newtype {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Generate a fresh random (v4) id.
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self(Uuid::from_str(s)?))
            }
        }
    };
}

uuid_newtype!(
    /// Identifies an open project.
    ProjectId
);
uuid_newtype!(
    /// Identifies a managed process within a project.
    ProcessId
);
uuid_newtype!(
    /// Identifies a to-do item within a project.
    TodoId
);
uuid_newtype!(
    /// Identifies a single comment on a to-do (for editing / removing it).
    CommentId
);
uuid_newtype!(
    /// Identifies a single issue/PR link on a to-do (for removing it).
    LinkId
);
uuid_newtype!(
    /// Identifies a scratchpad within a project.
    ScratchpadId
);
uuid_newtype!(
    /// Identifies one pending assistant proposal (a gated tool call awaiting
    /// the user's confirmation).
    ProposalId
);
uuid_newtype!(
    /// Identifies one message waiting in the assistant's send queue (a user
    /// turn, a proactivity nudge, or a proposal-outcome notice) so it can be
    /// edited or withdrawn before it is delivered.
    PendingId
);
uuid_newtype!(
    /// Identifies one item on the assistant's Responses list.
    ResponseId
);
uuid_newtype!(
    /// Identifies a job.
    JobId
);
uuid_newtype!(
    /// Identifies one question on a job, so an answer cannot land on a later one.
    QuestionId
);
uuid_newtype!(
    /// Identifies one message to a colleague, so a click cannot send a later one.
    OutgoingId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_as_plain_uuid_string() {
        let id = ProcessId::new();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
    }

    #[test]
    fn round_trips_through_from_str() {
        let id = ProjectId::new();
        let parsed: ProjectId = id.to_string().parse().unwrap();
        assert_eq!(parsed, id);
    }

    #[test]
    fn scratchpad_id_serializes_as_plain_uuid_string() {
        let id = ScratchpadId::new();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
    }

    #[test]
    fn scratchpad_id_round_trips_through_from_str() {
        let id = ScratchpadId::new();
        let parsed: ScratchpadId = id.to_string().parse().unwrap();
        assert_eq!(parsed, id);
    }
}
