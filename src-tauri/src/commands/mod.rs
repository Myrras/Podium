//! IPC command modules. Each command is a thin (de)serialization shim over
//! [`podium_core::Orchestrator`]; no orchestration logic lives here.

pub mod agent;
pub mod assistant;
pub mod backend;
pub mod issues;
pub mod jobs;
pub mod mcp;
pub mod process;
pub mod project;
pub mod recents;
pub mod routines;
pub mod scratchpad;
pub mod todo;
pub mod window;
pub mod workspace;
pub mod worktree;
