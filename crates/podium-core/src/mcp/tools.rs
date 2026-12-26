//! The 37 MCP tools Podium exposes — all thin calls into [`Orchestrator`],
//! returning JSON (or plain text for output tails). The job tools are in
//! [`super::job_tools`], those for routines in [`super::routine_tools`]. An
//! agent on the user's own job in a project gets all of them, one without a
//! project 35. On a colleague's it has only the three job tools, and once the
//! user allowed changes all but the ones for other jobs and for routines (33).
//! A caller without an agent's key, such as an app outside Podium, has neither
//! job nor routine tools. A lookup's route ([`crate::mcp::LOOKUP_PATH`]) gives
//! it the 8 read-only ones, the three job tools and the two for routines (13).

use std::str::FromStr;
use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, Content, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerInfo,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, RoleServer, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;

use super::job_tools::{ANSWER_WAIT, JOB_TOOLS, PROJECT_JOB_TOOLS};
use super::routine_tools::ROUTINE_TOOLS;
use crate::error::CoreError;
use crate::ids::{ProcessId, ProjectId, ScratchpadId, TodoId};
use crate::jobs::defuse;
use crate::orchestrator::{Orchestrator, COLLEAGUES_JOB};

/// Default number of trailing lines returned by `get_process_output`.
const DEFAULT_OUTPUT_LINES: usize = 100;
/// Hard cap on requested lines, to bound tool-result size.
const MAX_OUTPUT_LINES: usize = 2000;
/// Raw bytes fetched per requested line (before ANSI stripping).
const BYTES_PER_LINE: usize = 512;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListProcessesParams {
    /// Project UUID to filter by; omit to list processes of all projects.
    pub project_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProcessParams {
    /// Process UUID (from `list_processes`).
    pub process_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RespawnAgentParams {
    /// UUID of the stuck agent process (from `list_processes`).
    pub process_id: String,
    /// The answer to the question the agent is stuck on, in full — the fresh
    /// session gets it in its prompt and must not have to ask again.
    pub answer: String,
    /// What the fresh agent should do. Only needed when the stuck agent is on
    /// no job and owns no to-do: the replacement inherits the to-dos, and those carry the
    /// task. With neither, the call is refused.
    pub task: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetProcessOutputParams {
    /// Process UUID (from `list_processes`).
    pub process_id: String,
    /// Trailing lines to return (default 100, max 2000).
    pub lines: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListTodosParams {
    /// Project UUID whose to-dos to list.
    pub project_id: String,
    /// One to-do's UUID to read in full, comment history included. Omit to
    /// list the project's to-dos, where comments are reported as a count.
    pub todo_id: Option<String>,
    /// `true` to also include archived to-dos (after the active ones, most
    /// recently archived first; each carries `archived: true`). Default
    /// `false`: only the active list.
    pub include_archived: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddTodoParams {
    /// Project UUID the to-do belongs to.
    pub project_id: String,
    /// The to-do text (must not be blank).
    pub text: String,
    /// Longer detail for the to-do (optional; blank leaves it unset).
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CompleteTodoParams {
    /// Project UUID the to-do belongs to.
    pub project_id: String,
    /// To-do UUID (from `list_todos`).
    pub todo_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateTodoParams {
    /// Project UUID the to-do belongs to.
    pub project_id: String,
    /// To-do UUID (from `list_todos`).
    pub todo_id: String,
    /// New task text (omit to leave unchanged; must not be blank).
    pub text: Option<String>,
    /// New description (omit to leave unchanged; blank clears it).
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetTodoArchivedParams {
    /// Project UUID the to-do belongs to.
    pub project_id: String,
    /// To-do UUID (from `list_todos`).
    pub todo_id: String,
    /// `true` to archive, `false` to restore it to the active list.
    pub archived: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssignTodoParams {
    /// Project UUID the to-do belongs to.
    pub project_id: String,
    /// To-do UUID (from `list_todos`) to take ownership of.
    pub todo_id: String,
    /// Your own agent process UUID — the value of the `PODIUM_PROCESS_ID`
    /// environment variable set for you at launch.
    pub process_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenameSessionParams {
    /// Your own agent process UUID — the value of the `PODIUM_PROCESS_ID`
    /// environment variable set for you at launch.
    pub process_id: String,
    /// The new session name (must not be blank). Keep it short and
    /// descriptive of what the session is about.
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CommentTodoParams {
    /// Project UUID the to-do belongs to.
    pub project_id: String,
    /// To-do UUID (from `list_todos`).
    pub todo_id: String,
    /// The progress note to append (must not be blank). Keep it a short
    /// overview of what was done — no code or diffs.
    pub text: String,
    /// Who is leaving the note (defaults to `agent`).
    pub author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddTodoLinkParams {
    /// Project UUID the to-do belongs to.
    pub project_id: String,
    /// To-do UUID (from `list_todos`).
    pub todo_id: String,
    /// The http(s) URL of the issue or MR/PR.
    pub url: String,
    /// Human-readable label (e.g. `"#42 Fix login"`); defaults to the url.
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SpawnAgentParams {
    /// Project UUID the agent should run in.
    pub project_id: String,
    /// Initial prompt for the agent (optional).
    pub prompt: Option<String>,
    /// Display name; defaults to a free `<binary>`, `<binary>-2`, … name.
    pub name: Option<String>,
    /// Adapter id (e.g. `claude-code`); defaults to the project's config.
    pub adapter_id: Option<String>,
    /// To-do UUID to work on; seeds the agent's prompt with the to-do and
    /// instructions to keep it current over MCP. Prefer `todo_ids` for one or
    /// more to-dos; this single-id field is kept for compatibility and is
    /// merged with `todo_ids` (deduplicated).
    pub todo_id: Option<String>,
    /// To-do UUIDs to work on; several are handed to the one agent as a single
    /// combined task. Seeds the prompt with each to-do plus the standing
    /// instructions to keep them current over MCP.
    pub todo_ids: Option<Vec<String>>,
    /// Scratchpad UUID to work on; seeds the agent's prompt with the
    /// scratchpad and instructions to keep it current over MCP. Only used
    /// when no to-do is given. Prefer `scratchpad_ids` for one or more
    /// scratchpads; this single-id field is kept for compatibility and is
    /// merged with `scratchpad_ids` (deduplicated).
    pub scratchpad_id: Option<String>,
    /// Scratchpad UUIDs to work on; several are handed to the one agent as a
    /// single combined task. Only used when no to-do is given.
    pub scratchpad_ids: Option<Vec<String>>,
    /// Tell the agent to move its work into a git worktree it creates itself
    /// (`create_worktree`) before its first code change. Podium does not
    /// create one — the agent still starts in the project root.
    pub worktree: Option<bool>,
    /// Name to hand the agent for that worktree; omit to let it pick one.
    /// Ignored unless `worktree` is true.
    pub worktree_name: Option<String>,
    /// Extra CLI args for this spawn, replacing the global default args for
    /// just this agent (e.g. `["--model", "opus"]` or
    /// `["--permission-mode", "plan"]`). This is how to pick the model or
    /// reasoning effort a spawned agent runs with.
    pub args: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetBoardParams {
    /// Project UUID whose Git board to read.
    pub project_id: String,
    /// Only the user's own issues/PRs (default false: the whole repo).
    pub mine: Option<bool>,
    /// Fetch from GitHub/GitLab even if the cached board is under 5 minutes old.
    pub refresh: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveBoardItemParams {
    /// Project UUID whose Git board the card is on.
    pub project_id: String,
    /// "issue" or "pr" (a GitHub PR or GitLab MR).
    pub kind: String,
    /// The issue/PR number (GitLab: the iid).
    pub number: u64,
    /// Target column id, from `get_board`.
    pub column: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateWorktreeParams {
    /// Project UUID to create the worktree in.
    pub project_id: String,
    /// Short name for the work (slugified and de-duplicated automatically).
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListWorktreesParams {
    /// Project UUID whose worktrees to list.
    pub project_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RemoveWorktreeParams {
    /// Project UUID the worktree belongs to.
    pub project_id: String,
    /// Worktree name (from `list_worktrees`).
    pub name: String,
    /// Discard uncommitted changes in the worktree (default false).
    pub force: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListScratchpadsParams {
    /// Project UUID whose scratchpads to list.
    pub project_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateScratchpadParams {
    /// Project UUID the scratchpad belongs to.
    pub project_id: String,
    /// Who is creating the scratchpad (defaults to `agent`).
    pub author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateScratchpadParams {
    /// Project UUID the scratchpad belongs to.
    pub project_id: String,
    /// Scratchpad UUID (from `list_scratchpads`).
    pub id: String,
    /// The new full content of the scratchpad.
    pub content: String,
    /// The scratchpad's `updatedAt` from your last `list_scratchpads` /
    /// `create_scratchpad` / `update_scratchpad` call (RFC 3339). Must match
    /// the current value or the update is rejected as a conflict — someone
    /// else (the user or another agent) edited it first. On conflict,
    /// re-fetch with `list_scratchpads` and retry with the fresh timestamp.
    pub expected_updated_at: String,
    /// Who is making the edit (defaults to `agent`).
    pub author: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScratchpadTagParams {
    /// Project UUID the scratchpad belongs to.
    pub project_id: String,
    /// Scratchpad UUID (from `list_scratchpads`).
    pub id: String,
    /// The tag text (must not be blank).
    pub tag: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetScratchpadArchivedParams {
    /// Project UUID the scratchpad belongs to.
    pub project_id: String,
    /// Scratchpad UUID (from `list_scratchpads`).
    pub id: String,
    /// `true` to archive, `false` to restore to the active list.
    pub archived: bool,
}

/// Which endpoint a [`PodiumTools`] instance serves — the route is the
/// caller's role on this server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// [`crate::mcp::AGENT_PATH`]: project agents, full sub-agents and
    /// external apps through the stdio bridge.
    Agent,
    /// [`crate::mcp::LOOKUP_PATH`]: lookups and agents that may only read —
    /// the read-only tools and their own job's, nothing else.
    Lookup,
}

/// The secret a call names its session by ([`crate::mcp::CALLER_HEADER`]).
/// Never logged or echoed.
fn caller_key(context: &RequestContext<RoleServer>) -> Option<&str> {
    let parts = context.extensions.get::<axum::http::request::Parts>()?;
    parts.headers.get(crate::mcp::CALLER_HEADER)?.to_str().ok()
}

/// The MCP tool surface. One instance is created per HTTP session; all state
/// lives in the shared [`Orchestrator`].
#[derive(Clone)]
pub struct PodiumTools {
    pub(super) orchestrator: Arc<Orchestrator>,
    tool_router: ToolRouter<Self>,
    route: Route,
    /// How long `job_ask` waits; shortened by tests.
    pub(super) answer_wait: std::time::Duration,
}

#[tool_router]
impl PodiumTools {
    pub fn new(orchestrator: Arc<Orchestrator>) -> Self {
        Self {
            orchestrator,
            tool_router: Self::router(),
            route: Route::Agent,
            answer_wait: ANSWER_WAIT,
        }
    }

    /// The lookups' tools: only the read-only ones and the job tools
    /// ([`crate::subagent::unprompted_podium_tools`]). Everything else is
    /// neither listed nor run — and [`Self::call_tool`] refuses it before
    /// dispatch as well, so a lookup's "no writes" holds here on the server
    /// whatever the CLI lets through.
    pub fn new_lookup(orchestrator: Arc<Orchestrator>) -> Self {
        let mut tool_router = Self::router();
        let own = crate::subagent::unprompted_podium_tools();
        for tool in Self::all_tool_names() {
            if !own.contains(&tool.as_str()) {
                tool_router.disable_route(tool);
            }
        }
        Self {
            orchestrator,
            tool_router,
            route: Route::Lookup,
            answer_wait: ANSWER_WAIT,
        }
    }

    /// The sub-agent a call comes from, by the caller key its MCP config
    /// sends ([`crate::mcp::CALLER_HEADER`]); `None` for anyone else.
    pub(super) fn caller(&self, context: &RequestContext<RoleServer>) -> Option<ProcessId> {
        self.orchestrator.subagent_for_caller(caller_key(context)?)
    }

    /// The agent a call comes from, sub-agent or not.
    pub(super) fn calling_process(
        &self,
        context: &RequestContext<RoleServer>,
    ) -> Option<ProcessId> {
        self.orchestrator.process_for_caller(caller_key(context)?)
    }

    /// Whether `agent` is on a colleague's job, and has the job tools alone.
    fn only_reads(&self, agent: Option<ProcessId>) -> bool {
        agent.is_some_and(|id| self.orchestrator.only_reads(id))
    }

    /// Whether `agent` may propose a routine.
    fn may_draft(&self, agent: Option<ProcessId>) -> bool {
        agent.is_some_and(|id| self.orchestrator.may_draft(id))
    }

    /// The tools on this server of an agent with chosen ones.
    fn chosen(&self, agent: Option<ProcessId>) -> Option<&'static [&'static str]> {
        Some(self.orchestrator.grant(agent?)?.podium_tools())
    }

    /// What this route refuses before anything runs:
    ///
    /// - everything from an agent that Podium no longer has: what it may do went
    ///   with it;
    /// - from an agent with chosen tools, on any route, everything but the job
    ///   tools and, when it edits files, a worktree in its own project;
    /// - from an agent on a colleague's job, on any route, everything but the
    ///   job tools: what it reads can end up with the colleague, and only the
    ///   user widens what it may do;
    /// - the tools for routines from whoever is not an ordinary agent on one of
    ///   the user's own jobs: a proposal of a colleague's or a stranger's could
    ///   pass for one the user asked for;
    /// - on the lookup route, every tool but its own read-only set;
    /// - a stop of a helper by anyone but itself: those are Podium's and the
    ///   user's to stop.
    fn refuse(
        &self,
        request: &CallToolRequestParams,
        caller: Option<ProcessId>,
        agent: Option<ProcessId>,
        names_itself: bool,
    ) -> Option<String> {
        let tool = request.name.as_ref();
        if names_itself && agent.is_none() {
            return Some("this agent is not on a job: Podium no longer has it".to_string());
        }
        if let Some(own) = self.chosen(agent) {
            let elsewhere = || {
                let args = request.arguments.as_ref();
                let asked = args.and_then(|args| args.get("project_id")?.as_str());
                let project = agent.and_then(|id| self.orchestrator.process_info(id));
                asked != project.map(|p| p.project_id.to_string()).as_deref()
            };
            if !own.contains(&tool) || (tool == "create_worktree" && elsewhere()) {
                return Some(format!(
                    "{tool} is not available: the user chose the tools of this agent, and here \
                     those are {} in its own project",
                    own.join(", ")
                ));
            }
        }
        if self.only_reads(agent) && !JOB_TOOLS.contains(&tool) {
            return Some(format!(
                "{tool} is not available: on a colleague's job you only have job_update, job_ask \
                 and job_done. When the work needs more, ask the user with job_ask to allow changes"
            ));
        }
        if ROUTINE_TOOLS.contains(&tool) && !self.may_draft(agent) {
            return Some(format!(
                "{tool} is not available: only an agent on one of the user's own jobs can propose \
                 a routine"
            ));
        }
        if self.route == Route::Lookup
            && !crate::subagent::unprompted_podium_tools().contains(&tool)
        {
            return Some(format!(
                "{tool} is not available to a lookup: it only reads, and hands in its own result"
            ));
        }
        if tool != "stop_process" && tool != "get_process_output" {
            return None;
        }
        let args = request.arguments.as_ref()?;
        let target = ProcessId::from_str(args.get("process_id")?.as_str()?).ok()?;
        if tool == "get_process_output" {
            return (agent != Some(target) && self.orchestrator.for_colleague(target)).then(|| {
                "the output of an agent on a colleague's job is not shown to others".to_string()
            });
        }
        (caller != Some(target) && self.orchestrator.is_subagent(target))
            .then(|| "a helper is stopped by Podium or the user, not by another agent".to_string())
    }

    #[tool(description = "List all projects currently open in Podium.")]
    pub async fn list_projects(&self) -> Result<CallToolResult, McpError> {
        json_result(&self.orchestrator.list_projects())
    }

    #[tool(
        description = "List managed processes (dev servers, terminals, agents), optionally filtered to one project. An agent comes without its `command`, which holds its prompt. `viewing: true` marks the agent the user has open on screen right now. Agents on a job without a project are not listed here."
    )]
    pub async fn list_processes(
        &self,
        Parameters(p): Parameters<ListProcessesParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = p.project_id.as_deref().map(parse_project_id).transpose()?;
        let processes = self.orchestrator.list_processes(project_id);
        json_result(&processes.iter().map(|p| self.shown(p)).collect::<Vec<_>>())
    }

    #[tool(description = "Get the current status snapshot of one process.")]
    pub async fn get_process_status(
        &self,
        Parameters(p): Parameters<ProcessParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = parse_process_id(&p.process_id)?;
        json_result(&self.shown(&self.find_process(id)?))
    }

    #[tool(
        description = "Read the last N lines of a process's terminal output, with ANSI escape sequences stripped (default 100 lines)."
    )]
    pub async fn get_process_output(
        &self,
        Parameters(p): Parameters<GetProcessOutputParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = parse_process_id(&p.process_id)?;
        let lines =
            (p.lines.unwrap_or(DEFAULT_OUTPUT_LINES as u32) as usize).clamp(1, MAX_OUTPUT_LINES);
        let raw = self
            .orchestrator
            .tail_text(id, lines * BYTES_PER_LINE)
            .await
            .map_err(core_error)?;
        Ok(text_result(tail_lines(&strip_ansi(&raw), lines)))
    }

    #[tool(
        description = "Spawn a new AI coding agent in a project (max 8 running agents per project). Pass todo_ids (or the single todo_id) to have it work on one or more to-dos and keep them updated; several to-dos are handed over as one combined task. Pass scratchpad_ids (or the single scratchpad_id) to have it work on one or more scratchpads instead (ignored if a to-do is also given). Pass worktree=true to tell it to create a git worktree (via create_worktree) and work inside it, optionally with worktree_name to name it — omit the name and the agent picks one. Pass args to set the model or reasoning effort for this agent, e.g. [\"--model\", \"opus\"]. Returns the new process snapshot."
    )]
    pub async fn spawn_agent(
        &self,
        Parameters(p): Parameters<SpawnAgentParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        // Merge each single-id compatibility field with its plural, preserving
        // order and dropping duplicates.
        let mut todo_ids = Vec::new();
        for raw in p.todo_id.iter().chain(p.todo_ids.iter().flatten()) {
            let id = parse_todo_id(raw)?;
            if !todo_ids.contains(&id) {
                todo_ids.push(id);
            }
        }
        let mut scratchpad_ids = Vec::new();
        for raw in p
            .scratchpad_id
            .iter()
            .chain(p.scratchpad_ids.iter().flatten())
        {
            let id = parse_scratchpad_id(raw)?;
            if !scratchpad_ids.contains(&id) {
                scratchpad_ids.push(id);
            }
        }
        let id = self
            .orchestrator
            .spawn_agent(
                project_id,
                p.adapter_id,
                p.name,
                // Written by an agent, and nobody else reads it first.
                p.prompt.as_deref().map(defuse),
                todo_ids,
                scratchpad_ids,
                p.worktree.unwrap_or(false),
                p.worktree_name,
                p.args,
            )
            .await
            .map_err(core_error)?;
        json_result(&self.shown(&self.find_process(id)?))
    }

    #[tool(
        description = "Read the project's Git board (issues and PRs/MRs in Kanban columns, GitHub or GitLab): provider, columns (id, title, accepts = the card kinds a column takes) and items (kind, number, title, url, labels, column, movable, draft, author, linked PRs; no descriptions). Served from the cache when under 5 minutes old, else fetched (`refresh` forces it). Call this before `move_board_item` to get the column ids."
    )]
    pub async fn get_board(
        &self,
        Parameters(p): Parameters<GetBoardParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let mine = p.mine.unwrap_or(false);
        let refresh = p.refresh.unwrap_or(false);
        let orch = Arc::clone(&self.orchestrator);
        // One blocking task for the cache read and the fetch, like the IPC command.
        let (board, fetched_at) = tokio::task::spawn_blocking(move || {
            if !refresh {
                if let Some(c) = orch.cached_issue_board(project_id, mine)? {
                    if chrono::Utc::now() - c.fetched_at < chrono::Duration::minutes(5) {
                        return Ok((c.board, c.fetched_at));
                    }
                }
            }
            orch.issue_board(project_id, mine)
                .map(|c| (c.board, c.fetched_at))
        })
        .await
        .map_err(|e| McpError::internal_error(format!("board task failed: {e}"), None))?
        .map_err(core_error)?;
        let items: Vec<_> = board
            .items
            .iter()
            .map(|i| {
                serde_json::json!({
                    "kind": i.kind, "number": i.number, "title": i.title, "url": i.url,
                    "labels": i.labels, "column": i.column, "movable": i.movable,
                    "draft": i.draft, "author": i.author, "linked": i.linked,
                })
            })
            .collect();
        let columns: Vec<_> = board
            .columns
            .iter()
            .map(|c| serde_json::json!({ "id": c.id, "title": c.title, "accepts": c.accepts }))
            .collect();
        json_result(&serde_json::json!({
            "provider": board.provider, "source": board.source, "hint": board.hint,
            "fetchedAt": fetched_at, "columns": columns, "items": items,
        }))
    }

    #[tool(
        description = "Move a card on the project's Git board to another column, on GitHub/GitLab itself (GitLab labels or close/reopen, GitHub close/reopen or Project Status). Call `get_board` first for the column ids and each column's `accepts`; merged PRs/MRs are not movable. The user's board updates live."
    )]
    pub async fn move_board_item(
        &self,
        Parameters(p): Parameters<MoveBoardItemParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let kind = match p.kind.as_str() {
            "issue" => crate::ItemKind::Issue,
            "pr" => crate::ItemKind::Pr,
            other => {
                return Err(McpError::invalid_params(
                    format!("invalid kind: {other} (use \"issue\" or \"pr\")"),
                    None,
                ))
            }
        };
        let orch = Arc::clone(&self.orchestrator);
        tokio::task::spawn_blocking(move || {
            orch.move_board_item(project_id, kind, p.number, &p.column)
        })
        .await
        .map_err(|e| McpError::internal_error(format!("board task failed: {e}"), None))?
        .map_err(core_error)?;
        Ok(text_result("moved".to_string()))
    }

    #[tool(
        description = "Create a git worktree for isolated code changes, at `<project_root>/.podium/worktrees/<name>` on a new `podium/<name>` branch. The name is slugified and de-duplicated automatically. Call this when the user has agreed to do the work in a worktree, then make all file changes under the returned path."
    )]
    pub async fn create_worktree(
        &self,
        Parameters(p): Parameters<CreateWorktreeParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let by = self.calling_process(&context);
        let orch = Arc::clone(&self.orchestrator);
        let info =
            tokio::task::spawn_blocking(move || orch.create_worktree(project_id, &p.name, by))
                .await
                .map_err(|e| McpError::internal_error(format!("worktree task failed: {e}"), None))?
                .map_err(core_error)?;
        json_result(&info)
    }

    #[tool(
        description = "List the project's Podium-managed git worktrees (name, path, branch, inUse)."
    )]
    pub async fn list_worktrees(
        &self,
        Parameters(p): Parameters<ListWorktreesParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let orch = Arc::clone(&self.orchestrator);
        let infos = tokio::task::spawn_blocking(move || orch.list_worktrees(project_id))
            .await
            .map_err(|e| McpError::internal_error(format!("worktree task failed: {e}"), None))?
            .map_err(core_error)?;
        json_result(&infos)
    }

    #[tool(
        description = "Remove a Podium-managed git worktree. Refused while it has uncommitted changes (pass force=true to discard them) or while a Podium-managed process is still running in it. Its `podium/<name>` branch is kept."
    )]
    pub async fn remove_worktree(
        &self,
        Parameters(p): Parameters<RemoveWorktreeParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let force = p.force.unwrap_or(false);
        let orch = Arc::clone(&self.orchestrator);
        tokio::task::spawn_blocking(move || orch.remove_worktree(project_id, &p.name, force))
            .await
            .map_err(|e| McpError::internal_error(format!("worktree task failed: {e}"), None))?
            .map_err(core_error)?;
        Ok(text_result("removed".to_string()))
    }

    #[tool(description = "Start a stopped or not-yet-started process.")]
    pub async fn start_process(
        &self,
        Parameters(p): Parameters<ProcessParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = parse_process_id(&p.process_id)?;
        self.orchestrator
            .start_process(id)
            .await
            .map_err(core_error)?;
        json_result(&self.shown(&self.find_process(id)?))
    }

    #[tool(
        description = "Gracefully stop a running process (SIGTERM, then SIGKILL after a grace period)."
    )]
    pub async fn stop_process(
        &self,
        Parameters(p): Parameters<ProcessParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = parse_process_id(&p.process_id)?;
        self.orchestrator
            .stop_process(id)
            .await
            .map_err(core_error)?;
        json_result(&self.shown(&self.find_process(id)?))
    }

    #[tool(
        description = "Stop an agent that is stuck waiting on a question and put a fresh one on the same work, with the answer already in its prompt. Nothing can type into a running agent's terminal, so this is the only way to unblock one. The replacement inherits the stuck agent's to-dos and adapter, and gets a new name so the two are told apart; pass `task` as well when the agent owns no to-do. On a job it takes the stuck one's place, with its name and the job's whole thread; an agent on a colleague's job is refused. Returns the new agent's process snapshot."
    )]
    pub async fn respawn_agent(
        &self,
        Parameters(p): Parameters<RespawnAgentParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = parse_process_id(&p.process_id)?;
        let spawned = self
            .orchestrator
            .respawn_agent(
                id,
                &defuse(&p.answer),
                p.task.as_deref().map(defuse).as_deref(),
            )
            .await
            .map_err(core_error)?;
        json_result(&self.shown(&self.find_process(spawned)?))
    }

    #[tool(description = "Restart a process: stop it if running, wait for exit, start again.")]
    pub async fn restart_process(
        &self,
        Parameters(p): Parameters<ProcessParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = parse_process_id(&p.process_id)?;
        self.orchestrator
            .restart_process(id)
            .await
            .map_err(core_error)?;
        json_result(&self.shown(&self.find_process(id)?))
    }

    #[tool(
        description = "Remove a process from Podium's list (stopping it first if it is still running). Unlike stop_process, it disappears from the sidebar entirely."
    )]
    pub async fn remove_process(
        &self,
        Parameters(p): Parameters<ProcessParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = parse_process_id(&p.process_id)?;
        self.orchestrator
            .remove_process(id)
            .await
            .map_err(core_error)?;
        Ok(text_result("removed".to_string()))
    }

    #[tool(
        description = "List a project's to-do items (id, text, description, done, \
                       links, commentCount, assignedAgent, …). Comment bodies are left \
                       out — pass todo_id to read one to-do in full, comments included. \
                       assignedAgent.active is false when the agent it is linked to has \
                       stopped: it no longer owns the to-do, so another agent may be \
                       put on it. Archived to-dos are left out unless include_archived \
                       is true."
    )]
    pub async fn list_todos(
        &self,
        Parameters(p): Parameters<ListTodosParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let mut todos = self
            .orchestrator
            .list_todos(project_id)
            .map_err(core_error)?;
        // Read the archive only after list_todos: listing auto-archives done
        // to-dos from an earlier day, and those must show up here, not vanish
        // from both lists.
        if p.include_archived.unwrap_or(false) {
            todos.extend(
                self.orchestrator
                    .list_archived_todos(project_id)
                    .map_err(core_error)?,
            );
        }
        match p.todo_id {
            Some(id) => {
                let id = parse_todo_id(&id)?;
                let todo = todos
                    .iter()
                    .find(|t| t.id == id)
                    .ok_or_else(|| core_error(CoreError::TodoNotFound))?;
                json_result(&self.unnamed(todo))
            }
            None => {
                json_result(&self.unnamed(&todos.iter().map(without_comments).collect::<Vec<_>>()))
            }
        }
    }

    #[tool(
        description = "Add a to-do item to a project's shared to-do list, optionally with a longer description."
    )]
    pub async fn add_todo(
        &self,
        Parameters(p): Parameters<AddTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        json_result(
            &self.unnamed(&without_comments(
                &self
                    .orchestrator
                    .add_todo(project_id, &p.text, p.description.as_deref())
                    .map_err(core_error)?,
            )),
        )
    }

    #[tool(description = "Mark a to-do item as done. Returns the updated to-do.")]
    pub async fn complete_todo(
        &self,
        Parameters(p): Parameters<CompleteTodoParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let todo_id = parse_todo_id(&p.todo_id)?;
        let info = self
            .orchestrator
            .set_todo_done(project_id, todo_id, true)
            .map_err(core_error)?;
        // Another agent, or a CLI outside Podium, can tick it off just as well.
        let caller = self.calling_process(&context);
        let agent = self.orchestrator.agent_for_todo(todo_id);
        if let Some(agent) = agent.filter(|agent| caller == Some(*agent)) {
            self.orchestrator
                .agent_finished(agent, &format!("Completed to-do: {}", info.text));
        }
        json_result(&self.unnamed(&without_comments(&info)))
    }

    #[tool(
        description = "Archive a to-do (it drops out of the active list into the Archive) or restore it with archived=false. Returns the updated to-do."
    )]
    pub async fn set_todo_archived(
        &self,
        Parameters(p): Parameters<SetTodoArchivedParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let todo_id = parse_todo_id(&p.todo_id)?;
        json_result(
            &self.unnamed(&without_comments(
                &self
                    .orchestrator
                    .set_todo_archived(project_id, todo_id, p.archived)
                    .map_err(core_error)?,
            )),
        )
    }

    #[tool(
        description = "Claim a to-do as the one you (a running agent) are working on, so the user sees it under your agent in Podium. Pass your own process_id from the PODIUM_PROCESS_ID environment variable. Returns the updated to-do."
    )]
    pub async fn assign_todo(
        &self,
        Parameters(p): Parameters<AssignTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let todo_id = parse_todo_id(&p.todo_id)?;
        let process_id = parse_process_id(&p.process_id)?;
        json_result(
            &self.unnamed(&without_comments(
                &self
                    .orchestrator
                    .assign_todo(project_id, todo_id, process_id)
                    .map_err(core_error)?,
            )),
        )
    }

    /// Renames the agent in Podium and, for a Claude Code agent with Podium's
    /// hooks, sets its Claude session title (`/resume`, prompt box) to
    /// `podium-<tag> <name>` at its next prompt or launch (see
    /// [`crate::Orchestrator::rename_process`]).
    #[tool(
        description = "Rename your own session (agent process) to reflect what it is about, so the user can tell your sessions apart in Podium and in Claude Code's /resume list. Pick a short, descriptive name yourself. If you were started standalone (not handed a to-do at launch), do this right after the user's first prompt. Pass your own process_id from the PODIUM_PROCESS_ID environment variable. Returns the updated process snapshot."
    )]
    pub async fn rename_session(
        &self,
        Parameters(p): Parameters<RenameSessionParams>,
    ) -> Result<CallToolResult, McpError> {
        let process_id = parse_process_id(&p.process_id)?;
        let renamed = self.orchestrator.rename_process(process_id, &p.name);
        json_result(&self.shown(&renamed.map_err(core_error)?))
    }

    #[tool(
        description = "Revise a to-do's text and/or description (e.g. as scope changes). Returns the updated to-do."
    )]
    pub async fn update_todo(
        &self,
        Parameters(p): Parameters<UpdateTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let todo_id = parse_todo_id(&p.todo_id)?;
        json_result(
            &self.unnamed(&without_comments(
                &self
                    .orchestrator
                    .update_todo(
                        project_id,
                        todo_id,
                        p.text.as_deref(),
                        p.description.as_deref(),
                    )
                    .map_err(core_error)?,
            )),
        )
    }

    #[tool(
        description = "Append a short progress note to a to-do so the user and other agents can track what was done. Keep it small: a brief overview of what you did (a sentence or two), not a full write-up — no code or diffs. Returns the updated to-do."
    )]
    pub async fn comment_todo(
        &self,
        Parameters(p): Parameters<CommentTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let todo_id = parse_todo_id(&p.todo_id)?;
        let author = comment_author(p.author.as_deref());
        json_result(
            &self.unnamed(&without_comments(
                &self
                    .orchestrator
                    .comment_todo(project_id, todo_id, author, &p.text)
                    .map_err(core_error)?,
            )),
        )
    }

    #[tool(
        description = "Pin an issue/PR link to the top of a to-do. Call this when you open a GitLab issue or MR/PR while working on the to-do, so the user can jump straight to it. The url must be http(s). Returns the updated to-do."
    )]
    pub async fn add_todo_link(
        &self,
        Parameters(p): Parameters<AddTodoLinkParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let todo_id = parse_todo_id(&p.todo_id)?;
        let label = p.label.as_deref().unwrap_or("");
        json_result(
            &self.unnamed(&without_comments(
                &self
                    .orchestrator
                    .add_todo_link(project_id, todo_id, label, &p.url)
                    .map_err(core_error)?,
            )),
        )
    }

    #[tool(description = "List a project's active (non-archived) scratchpads.")]
    pub async fn list_scratchpads(
        &self,
        Parameters(p): Parameters<ListScratchpadsParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        json_result(
            &self.unnamed(
                &self
                    .orchestrator
                    .list_scratchpads(project_id)
                    .map_err(core_error)?,
            ),
        )
    }

    #[tool(
        description = "Create a new scratchpad in a project (empty content; its title is taken from the first line of its content, so start the content with a short heading). Returns the created scratchpad."
    )]
    pub async fn create_scratchpad(
        &self,
        Parameters(p): Parameters<CreateScratchpadParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let author = p.author.as_deref().unwrap_or("agent");
        json_result(
            &self.unnamed(
                &self
                    .orchestrator
                    .add_scratchpad(project_id, author)
                    .map_err(core_error)?,
            ),
        )
    }

    #[tool(
        description = "Replace a scratchpad's content (bumps its version; a scratchpad nobody has named itself is renamed after the new content's first line). Requires expected_updated_at (from your last read of the scratchpad) — if someone else edited it since, this fails as a conflict; re-fetch with list_scratchpads and retry. Returns the updated scratchpad."
    )]
    pub async fn update_scratchpad(
        &self,
        Parameters(p): Parameters<UpdateScratchpadParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let id = parse_scratchpad_id(&p.id)?;
        let expected_updated_at = parse_timestamp(&p.expected_updated_at)?;
        let author = p.author.as_deref().unwrap_or("agent");
        json_result(
            &self.unnamed(
                &self
                    .orchestrator
                    .update_scratchpad_content(
                        project_id,
                        id,
                        &p.content,
                        expected_updated_at,
                        author,
                    )
                    .map_err(core_error)?,
            ),
        )
    }

    #[tool(description = "Add a free-text tag to a scratchpad. Returns the updated scratchpad.")]
    pub async fn add_scratchpad_tag(
        &self,
        Parameters(p): Parameters<ScratchpadTagParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let id = parse_scratchpad_id(&p.id)?;
        json_result(
            &self.unnamed(
                &self
                    .orchestrator
                    .add_scratchpad_tag(project_id, id, &p.tag)
                    .map_err(core_error)?,
            ),
        )
    }

    #[tool(
        description = "Remove a tag from a scratchpad (by exact value). Returns the updated scratchpad."
    )]
    pub async fn remove_scratchpad_tag(
        &self,
        Parameters(p): Parameters<ScratchpadTagParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let id = parse_scratchpad_id(&p.id)?;
        json_result(
            &self.unnamed(
                &self
                    .orchestrator
                    .remove_scratchpad_tag(project_id, id, &p.tag)
                    .map_err(core_error)?,
            ),
        )
    }

    #[tool(description = "Archive or restore a scratchpad. Returns the updated scratchpad.")]
    pub async fn set_scratchpad_archived(
        &self,
        Parameters(p): Parameters<SetScratchpadArchivedParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_id = parse_project_id(&p.project_id)?;
        let id = parse_scratchpad_id(&p.id)?;
        json_result(
            &self.unnamed(
                &self
                    .orchestrator
                    .set_scratchpad_archived(project_id, id, p.archived)
                    .map_err(core_error)?,
            ),
        )
    }

    /// One process by id, helpers included.
    fn find_process(&self, id: ProcessId) -> Result<crate::process::ProcessInfo, McpError> {
        self.orchestrator
            .process_info(id)
            .ok_or_else(|| core_error(CoreError::ProcessNotFound))
    }
}

impl PodiumTools {
    /// A process as other sessions may see it: [`without_prompt`], and an agent
    /// on a colleague's job under a name that says nothing about it.
    fn shown(&self, info: &crate::process::ProcessInfo) -> serde_json::Value {
        let mut shown = without_prompt(info);
        if self.orchestrator.for_colleague(info.id) {
            shown["name"] = COLLEAGUES_JOB.into();
        }
        shown
    }

    /// A to-do or scratchpad, or a list of them: the agent it is assigned to is
    /// named as in [`Self::shown`].
    fn unnamed(&self, value: &impl serde::Serialize) -> serde_json::Value {
        let mut value = serde_json::to_value(value).unwrap_or_default();
        let items = match &mut value {
            serde_json::Value::Array(items) => items.iter_mut().collect(),
            item => vec![item],
        };
        for item in items {
            let Some(agent) = item.get_mut("assignedAgent") else {
                continue;
            };
            let id = agent["processId"].as_str();
            let id = id.and_then(|id| ProcessId::from_str(id).ok());
            if id.is_some_and(|id| self.orchestrator.for_colleague(id)) {
                agent["name"] = COLLEAGUES_JOB.into();
            }
        }
        value
    }

    /// Every tool the server has: the ones here plus [`super::job_tools`] and
    /// [`super::routine_tools`].
    fn router() -> ToolRouter<Self> {
        Self::tool_router() + Self::job_tool_router() + Self::routine_tool_router()
    }

    /// The name of every tool the server has, on either route. What the
    /// lookups' deny list is generated from
    /// ([`crate::subagent::lookup_disallowed_tools`]), so a tool added later
    /// is refused to them by default.
    pub fn all_tool_names() -> Vec<String> {
        Self::router()
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect()
    }
}

// rmcp 1.8's default router expression is `Self::tool_router()` (rebuilt per
// call); point it at the field so the router is built once per instance. The
// macro leaves our own `call_tool` and `list_tools` alone.
#[tool_handler(router = self.tool_router)]
impl ServerHandler for PodiumTools {
    /// Dispatch one tool call, unless the caller may not make it
    /// ([`Self::refuse`]).
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let caller = self.caller(&context);
        let agent = self.calling_process(&context);
        let names_itself = caller_key(&context).is_some();
        if let Some(reason) = self.refuse(&request, caller, agent, names_itself) {
            return Err(McpError::invalid_params(reason, None));
        }
        // An agent makes a worktree to work in it.
        let maker = (request.name == "create_worktree")
            .then(|| self.calling_process(&context))
            .flatten();
        let tcc = ToolCallContext::new(self, request, context);
        let result = self.tool_router.call(tcc).await?;
        if let Some(process) = maker {
            let made: serde_json::Value =
                serde_json::from_str(&result_text(&result)).unwrap_or_default();
            if let Some(path) = made["path"].as_str() {
                self.orchestrator.note_worktree(process, path.into());
            }
        }
        Ok(result)
    }

    /// The route's tools; for one that only reads, or with chosen tools, just
    /// those it has.
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let mut tools = self.tool_router.list_all();
        let agent = self.calling_process(&context);
        if self.only_reads(agent) {
            tools.retain(|tool| JOB_TOOLS.contains(&tool.name.as_ref()));
        } else if let Some(own) = self.chosen(agent) {
            tools.retain(|tool| own.contains(&tool.name.as_ref()));
        } else if caller_key(&context).is_none() {
            // An external app, or the user's own `podium` command: on no job.
            tools.retain(|tool| {
                let name = tool.name.as_ref();
                !JOB_TOOLS.contains(&name) && !PROJECT_JOB_TOOLS.contains(&name)
            });
        } else if self.hides_project_jobs(&context) {
            tools.retain(|tool| !PROJECT_JOB_TOOLS.contains(&tool.name.as_ref()));
        }
        if !self.may_draft(agent) {
            tools.retain(|tool| !ROUTINE_TOOLS.contains(&tool.name.as_ref()));
        }
        Ok(ListToolsResult::with_all_items(tools))
    }

    fn get_info(&self) -> ServerInfo {
        // `ServerInfo` is `#[non_exhaustive]`, so it cannot be built with a
        // struct expression — mutate a default instance instead.
        let mut info = ServerInfo::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        if self.route == Route::Lookup {
            info.instructions = Some(
                "Podium's tools for an agent on a job that only looks things up. \
                 job_update says what you are doing now, job_ask asks the user, \
                 job_done hands in your result. The others, if you have them, \
                 only read: projects, processes and their terminal output, \
                 to-dos, scratchpads, worktrees and the Git board. \
                 routine_options shows the routines (loops, standing agents) \
                 there are, and with routine_draft you propose one to the user."
                    .to_string(),
            );
            return info;
        }
        info.instructions = Some(
            "Podium's control surface. Podium is an agent-orchestration \
             workspace: projects contain managed processes (dev servers, \
             terminals, AI agents). Use list_projects/list_processes to \
             discover ids, get_process_output to read terminal output, \
             and spawn_agent to launch sibling agents (pass todo_id to put \
             an agent on a specific to-do). Each project has a shared to-do \
             list (list_todos/add_todo/complete_todo/set_todo_archived) \
             visible to the user and every agent. When you are working on a to-do, keep it \
             current: comment_todo with a short overview of what you did as \
             you progress (small notes, not full write-ups, no code), \
             update_todo if the text/description needs revising, and \
             complete_todo when it is finished. When you open a GitLab issue \
             or MR/PR while working on a to-do, call add_todo_link so its URL \
             is pinned to the top of the to-do for the user. If you pick up a \
             to-do that was not handed to you at launch, call assign_todo with \
             your own PODIUM_PROCESS_ID so the user can see you own it. Keep your \
             session recognisable: call rename_session (with your own \
             PODIUM_PROCESS_ID) to give yourself a short name describing what the \
             session is about — if you were started standalone rather than on a \
             to-do, do this right after the user's first prompt. Each project \
             also has shared scratchpads for freeform notes \
             (list_scratchpads/create_scratchpad/update_scratchpad), visible \
             to the user and every agent. For isolated code changes, \
             create_worktree/list_worktrees/remove_worktree manage git \
             worktrees under .podium/worktrees/ so an agent's edits don't \
             touch the user's working tree. The project's Git board (issues and \
             PRs/MRs in columns) is readable with get_board and cards move with \
             move_board_item; call get_board first for the column ids."
                .to_string(),
        );
        info
    }
}

/// A to-do without its comment *bodies* — the one part that grows without
/// bound. On a long-lived to-do they dwarf everything else (43 comments,
/// 39 KB, on one real to-do here), enough to push a listing past a client's
/// result-size cap and make it unreadable. Callers that need the history ask
/// for the one to-do by id.
fn without_comments(todo: &crate::todo::TodoInfo) -> serde_json::Value {
    let mut value = serde_json::to_value(todo).unwrap_or_default();
    if let Some(obj) = value.as_object_mut() {
        let count = obj
            .remove("comments")
            .and_then(|c| c.as_array().map(Vec::len))
            .unwrap_or(0);
        obj.insert("commentCount".to_string(), count.into());
    }
    value
}

/// A process as other sessions may see it. An agent's launch command, and a
/// sub-agent's task, hold everything it was told: requests, what colleagues
/// wrote, paths and the user's notes.
fn without_prompt(info: &crate::process::ProcessInfo) -> serde_json::Value {
    let mut shown = serde_json::to_value(info).unwrap_or_default();
    if matches!(info.kind, crate::process::ProcessKind::Agent { .. }) {
        if let Some(fields) = shown.as_object_mut() {
            fields.remove("command");
            if let Some(subagent) = fields.get_mut("subagent").and_then(|s| s.as_object_mut()) {
                subagent.remove("task");
            }
        }
    }
    shown
}

pub(super) fn json_result<T: serde::Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| McpError::internal_error(format!("serialize result: {e}"), None))?;
    Ok(text_result(json))
}

pub(super) fn text_result(text: String) -> CallToolResult {
    CallToolResult::success(vec![Content::text(text)])
}

/// The text of a tool result.
fn result_text(result: &CallToolResult) -> String {
    serde_json::to_value(result)
        .ok()
        .and_then(|v| v["content"][0]["text"].as_str().map(str::to_string))
        .unwrap_or_else(|| "done".to_string())
}

fn parse_project_id(s: &str) -> Result<ProjectId, McpError> {
    ProjectId::from_str(s)
        .map_err(|_| McpError::invalid_params(format!("invalid project_id: {s}"), None))
}

pub(super) fn parse_process_id(s: &str) -> Result<ProcessId, McpError> {
    ProcessId::from_str(s)
        .map_err(|_| McpError::invalid_params(format!("invalid process_id: {s}"), None))
}

fn parse_todo_id(s: &str) -> Result<TodoId, McpError> {
    TodoId::from_str(s).map_err(|_| McpError::invalid_params(format!("invalid todo_id: {s}"), None))
}

fn parse_scratchpad_id(s: &str) -> Result<ScratchpadId, McpError> {
    ScratchpadId::from_str(s)
        .map_err(|_| McpError::invalid_params(format!("invalid scratchpad id: {s}"), None))
}

/// Parse an RFC 3339 timestamp (e.g. a scratchpad's `updatedAt`) from a tool
/// parameter. `schemars`/`JsonSchema` doesn't cover `DateTime<Utc>` for the
/// generated tool schemas, so callers pass it as a plain string and this
/// parses it, mirroring the id-parsing helpers above.
fn parse_timestamp(s: &str) -> Result<chrono::DateTime<chrono::Utc>, McpError> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .map_err(|_| McpError::invalid_params(format!("invalid RFC 3339 timestamp: {s}"), None))
}

/// Map a [`CoreError`] onto MCP error codes. Every message is Podium-owned
/// text (never terminal output or secrets), so forwarding is safe.
pub(super) fn core_error(e: CoreError) -> McpError {
    match e {
        CoreError::Io(_) | CoreError::Pty(_) | CoreError::Config(_) | CoreError::Git(_) => {
            McpError::internal_error(e.to_string(), None)
        }
        _ => McpError::invalid_params(e.to_string(), None),
    }
}

/// Author values an MCP caller could pass to make a to-do comment look as if
/// the user wrote it, case/whitespace-insensitive.
const IMPERSONATION_AUTHORS: &[&str] = &["you", "user", "gebruiker"];

/// The author to record for a `comment_todo` call: `author` as given, unless
/// it impersonates the user, in which case it falls back to `agent` just like
/// an absent author does. Server-side, so no MCP caller — assistant or
/// spawned agent — can ever make a comment read as if the user wrote it.
fn comment_author(author: Option<&str>) -> &str {
    match author {
        Some(a) if IMPERSONATION_AUTHORS.contains(&a.trim().to_lowercase().as_str()) => "agent",
        Some(a) => a,
        None => "agent",
    }
}

fn strip_ansi(raw: &str) -> String {
    String::from_utf8_lossy(&strip_ansi_escapes::strip(raw.as_bytes())).into_owned()
}

/// Last `n` lines of `text` (like `tail -n`).
fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_color_codes() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m plain"), "red plain");
    }

    #[test]
    fn tail_lines_returns_last_n() {
        assert_eq!(tail_lines("a\nb\nc\nd", 2), "c\nd");
        assert_eq!(tail_lines("a\nb", 10), "a\nb");
        assert_eq!(tail_lines("", 3), "");
    }

    #[test]
    fn comment_author_blocks_impersonation_of_the_user() {
        assert_eq!(comment_author(Some("You")), "agent");
        assert_eq!(comment_author(Some("  you  ")), "agent");
        assert_eq!(comment_author(Some("USER")), "agent");
        assert_eq!(comment_author(Some("Gebruiker")), "agent");
        assert_eq!(comment_author(Some("claude")), "claude");
        assert_eq!(comment_author(None), "agent");
    }

    #[test]
    fn result_text_reads_the_first_content_block() {
        assert_eq!(
            result_text(&text_result("archived".to_string())),
            "archived"
        );
        assert_eq!(result_text(&CallToolResult::success(vec![])), "done");
    }
}
