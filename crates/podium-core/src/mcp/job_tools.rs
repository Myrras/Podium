//! The MCP tools an agent works on its job with: a second tool router on
//! [`PodiumTools`], next to the one in [`super::tools`]. Filled in by the job
//! MCP tools task.
//!
//! A `#[tool]` added to the impl below is on every route but the lookup one,
//! which only serves its own allow-list. Hide it elsewhere with
//! `with_disabled` in the constructors.

use rmcp::tool_router;

use super::tools::PodiumTools;

#[tool_router(router = job_tool_router, vis = "pub(super)")]
impl PodiumTools {}
