//! podium-core — the UI-agnostic heart of Podium.
//!
//! Owns projects, processes (PTYs), agent adapters, and the built-in MCP
//! server. Has **zero** Tauri dependency: the Tauri shell (`src-tauri`) and
//! the MCP tools are both thin adapters over [`Orchestrator`]'s public API.

#![forbid(unsafe_code)]

pub mod activity;
pub mod agent;
pub mod assignment;
pub mod assistant;
pub mod backend_settings;
pub mod boards;
pub mod config;
pub mod error;
pub mod events;
mod gate;
pub mod ids;
pub mod inventory;
pub mod issues;
pub mod jobs;
pub mod justfile;
pub mod mcp;
pub mod orchestrator;
pub mod platform;
pub mod proactivity;
pub mod process;
pub mod project;
mod router;
pub mod routines;
pub mod rules;
pub mod scratchpad;
pub mod subagent;
pub mod sweep;
#[cfg(test)]
#[path = "../tests/common/exe.rs"]
mod test_exe;
pub mod todo;
pub mod tool_grant;
pub mod trust;
pub mod worktree;

pub use activity::ReportedState;
pub use agent::cleanup::AgentCleanupConfig;
pub use agent::settings::{AdapterOverride, AgentSettings, MergeMode};
pub use agent::{
    AdapterInfo, AdapterRegistry, AgentAdapter, AgentLaunchCtx, LaunchPlan, LiveProcess,
    McpConnectInfo, RestartCommands,
};
pub use assignment::AssignedAgent;
pub use assistant::{AssistantConfig, AssistantEvent, AssistantSettings, Attachment, AutonomyMode};
pub use boards::CachedBoard;
pub use error::{CoreError, CoreResult};
pub use events::{EventBus, PodiumEvent};
pub use ids::{
    CommentId, JobId, LinkId, OutgoingId, ProcessId, ProjectId, QuestionId, RoutineId,
    ScratchpadId, TodoId,
};
pub use issues::{Board, IssueProvider, IssuesOverview, ItemKind};
pub use jobs::{
    Job, JobAgent, JobOrigin, JobProject, JobQuestion, JobState, JobSummary, Outgoing,
    OutgoingKind, OutgoingState, QuestionTo, ThreadEntry, ThreadFrom,
};
pub use mcp::McpServer;
pub use orchestrator::{
    normalize_project_name, Delivery, JobWatchConfig, OnJob, Orchestrator, ProjectInfo,
    RoutineConfig,
};
pub use proactivity::ProactivityConfig;
pub use process::pty::TermChunk;
pub use process::scrollback::OutputActivity;
pub use process::supervisor::SupervisorConfig;
pub use process::{ProcessInfo, ProcessKind, ProcessSpec, ProcessStatus, RestartPolicy};
pub use project::ProjectSections;
pub use routines::{
    DraftAction, JobRoutine, Routine, RoutineDraft, RoutineFields, RoutineModel, RoutineOutcome,
    RoutinePlace, RoutineRun, RoutineSchedule, RoutineTools, Weekday,
};
pub use rules::{Rule, RuleStore, Rules};
pub use scratchpad::ScratchpadInfo;
pub use subagent::{
    SubagentConfig, SubagentInfo, SubagentKind, SubagentMeta, SubagentPhase, SubagentSpawned,
};
pub use sweep::SweepConfig;
pub use todo::{TodoComment, TodoInfo, TodoLink};
pub use tool_grant::{FileAccess, ToolGrant};
pub use trust::{Colleague, Colleagues, KnownColleague};
pub use worktree::WorktreeInfo;
