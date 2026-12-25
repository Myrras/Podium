//! Helpers: the Front office's agents, each on a job without a project.
//!
//! A helper is an ordinary Podium agent process (PTY, Claude Code adapter)
//! that belongs to its job rather than to a project: it runs in the
//! assistant's own scope, a Podium-internal project rooted at
//! `{app_data_dir}/assistant-workspace` that no listing shows and no
//! user-facing project call accepts (see `Orchestrator::set_assistant_workspace`).
//! This module holds what is specific to them — the kind, the task, the
//! lifecycle phase and the cap on how many run at once — while the
//! orchestrator does the spawning and stopping.
//!
//! Lifecycle: a helper is admitted as `running` when one of the
//! [`SubagentConfig::max_running`] slots is free, else `queued`, and a queued
//! one starts (oldest first) as soon as a slot frees. It ends `done` when it
//! hands in its result (`job_done`), `failed` when it exits without one, or
//! `stopped` when it was stopped (or cancelled while queued). Every ended
//! phase frees its slot; the row stays visible for [`SubagentConfig::linger`]
//! and is then removed together with its process. It can come back on its CLI
//! session (`orchestrator/office.rs`).
//!
//! The code calls them sub-agents.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{JobId, ProcessId};
use crate::process::ProcessStatus;

/// How many sub-agents may run at once; more wait their turn.
pub const MAX_RUNNING_SUBAGENTS: usize = 4;

/// The CLI tools a lookup sub-agent may never run: no shell, no file edits, no
/// `SendMessage` and none of the CLI's own subagents.
/// Its Podium tools are denied separately, see [`lookup_disallowed_tools`].
pub(crate) const LOOKUP_DISALLOWED_CLI_TOOLS: &[&str] = &[
    "Bash",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
    "SendMessage",
    "Agent",
    "Task",
    "AskUserQuestion",
];

/// Podium's own tools that only read.
const READ_ONLY_TOOLS: &[&str] = &[
    "list_projects",
    "list_processes",
    "get_process_status",
    "get_process_output",
    "list_todos",
    "list_scratchpads",
    "list_worktrees",
    "get_board",
];

/// What the assistant workspace may never hold at its root when a sub-agent
/// starts there: the files that would change *every* later sub-agent's
/// session — project settings (hooks, permissions), project MCP servers, and
/// standing instructions. Only a sub-agent can have put them there (the
/// folder is Podium's own), so they are removed before each start (see
/// [`scrub_workspace`]).
const WORKSPACE_PLANTS: &[&str] = &[".claude", ".mcp.json", "CLAUDE.md", "CLAUDE.local.md"];

/// What a full sub-agent may never run: messaging other sessions, the CLI's
/// own subagents (`Agent`, once `Task`) — sub-agents never start sub-agents
/// of their own — or the CLI's question dialog (`AskUserQuestion`), which
/// would sit in a terminal nobody watches: a question goes on the job with
/// `job_ask` instead. A lookup is refused the same.
const FULL_DISALLOWED_CLI_TOOLS: &str = "SendMessage,Agent,Task,AskUserQuestion";

/// The flags kept from the user's own args for an agent that is held to less
/// than they allow: which model it runs on and how hard it thinks.
const KEPT_ARG_FLAGS: &[&str] = &["--model", "--effort"];

/// Longest reported result kept on a sub-agent's row. Only a memory cap on a
/// runaway report: `assistant_subagents_list` returns the row whole.
const MAX_RESULT_CHARS: usize = 16 * 1024;

/// What a sub-agent may do, picked by the router per job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubagentKind {
    /// Reads and looks things up (the web, a summary across projects): no
    /// shell, no file edits.
    Lookup,
    /// Shell, files and git, for work that belongs to no single project.
    Full,
    /// Proposes a routine to the user. It has the rights of a lookup, and a
    /// better model: it picks what an agent will be allowed.
    Routine,
}

impl SubagentKind {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lookup => "lookup",
            Self::Full => "full",
            Self::Routine => "routine",
        }
    }

    /// The model a sub-agent of this kind runs on when nothing else picks
    /// one ([`launch_args`]): a lookup only reads and sums up, a full one
    /// runs commands and edits files.
    pub fn default_model(self) -> &'static str {
        match self {
            Self::Lookup => "haiku",
            Self::Full | Self::Routine => "sonnet",
        }
    }

    /// Whether it only reads and looks things up: no shell, no file edits, and
    /// the lookup route of Podium's server.
    pub fn looks_up(self) -> bool {
        self != Self::Full
    }

    /// The built-in CLI tools a sub-agent of this kind gets (`--tools`):
    /// what the kind is for and nothing else, since every tool schema is
    /// part of the first request. A lookup has no shell or edits anyway
    /// ([`LOOKUP_DISALLOWED_CLI_TOOLS`]). `ToolSearch` stays: without it the
    /// CLI sends every Podium tool's schema up front instead of deferring
    /// them (Claude Code 2.1.311: a full one's first request 19k → 10k).
    pub fn cli_tools(self) -> &'static str {
        match self {
            Self::Lookup | Self::Routine => "Read,Grep,Glob,WebFetch,WebSearch,ToolSearch",
            Self::Full => "Bash,Read,Edit,Write,Grep,Glob,WebFetch,WebSearch,ToolSearch",
        }
    }
}

/// Where a sub-agent is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubagentPhase {
    /// Waiting for a free slot.
    Queued,
    Running,
    /// Reported its result.
    Done,
    /// Exited without a result, or could not start.
    Failed,
    /// Stopped by the user, or cancelled while queued.
    Stopped,
}

impl SubagentPhase {
    /// Whether the sub-agent is over: its slot is free and its row will drop
    /// off after [`SubagentConfig::linger`].
    pub fn is_ended(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Stopped)
    }
}

/// Timings and limits of the sub-agent machinery. Injectable, so tests run
/// in milliseconds and can point the launch at a fake adapter.
#[derive(Debug, Clone)]
pub struct SubagentConfig {
    /// How many run at once.
    pub max_running: usize,
    /// How long an ended sub-agent stays listed before its row and process
    /// are removed.
    pub linger: Duration,
    /// How long a sub-agent that reported its result keeps running before
    /// Podium stops it — time for the CLI to finish the tool call cleanly.
    pub report_grace: Duration,
    /// How often ended rows are swept (and missed exits reconciled).
    pub tick: Duration,
    /// How long after a start Podium watches for Claude Code's folder-trust
    /// prompt (see [`shows_trust_prompt`]).
    pub trust_window: Duration,
    /// The adapter sub-agents launch with.
    pub adapter_id: String,
}

impl Default for SubagentConfig {
    fn default() -> Self {
        Self {
            max_running: MAX_RUNNING_SUBAGENTS,
            linger: Duration::from_secs(5 * 60),
            report_grace: Duration::from_secs(5),
            tick: Duration::from_secs(10),
            trust_window: Duration::from_secs(30),
            adapter_id: "claude-code".to_string(),
        }
    }
}

/// UI-facing snapshot of one sub-agent, and the `subagentsChanged` event's
/// payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentInfo {
    /// Its process id: what `process_attach` (the terminal), the output tail
    /// and a stop take.
    pub id: ProcessId,
    pub name: String,
    pub kind: SubagentKind,
    /// The task it was given.
    pub task: String,
    pub phase: SubagentPhase,
    /// Its process's own status (a queued one has not started yet).
    pub status: ProcessStatus,
    pub created_at: DateTime<Utc>,
    /// When it got a slot; `None` while queued.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended (reported, exited or was stopped).
    pub ended_at: Option<DateTime<Utc>>,
    /// When its ended row drops off ([`SubagentConfig::linger`] after
    /// `ended_at`), so the UI can let it go on its own even when the
    /// snapshot that removes it is late.
    pub expires_at: Option<DateTime<Utc>>,
    /// What it reported, once `done`.
    pub result: Option<String>,
    /// Why it failed, once `failed`.
    pub error: Option<String>,
    /// The job it works on.
    pub job: JobId,
}

/// What a sub-agent process carries on its [`crate::ProcessInfo`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentMeta {
    pub kind: SubagentKind,
    pub task: String,
    pub phase: SubagentPhase,
    pub ended_at: Option<DateTime<Utc>>,
}

/// What starting one answers: the new process and whether it started
/// (`running`) or waits for a slot (`queued`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentSpawned {
    pub process_id: ProcessId,
    pub state: SubagentPhase,
}

/// One sub-agent's bookkeeping.
#[derive(Debug, Clone)]
pub(crate) struct SubagentRecord {
    pub kind: SubagentKind,
    pub task: String,
    pub phase: SubagentPhase,
    /// Admission order: the queue is first come, first served.
    seq: u64,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    /// The same moment on the monotonic clock, for the linger timer (beside
    /// `ended_at`: see [`SubagentBook::expired`]).
    ended: Option<Instant>,
    pub result: Option<String>,
    pub error: Option<String>,
    /// The job it works on.
    pub job: JobId,
    /// The secret its MCP config sends as [`crate::mcp::CALLER_HEADER`], so
    /// the server knows a call is this sub-agent's own (see
    /// [`SubagentBook::caller`]).
    pub caller_key: Option<String>,
}

/// Every sub-agent of the run, keyed by process id. Pure bookkeeping — no
/// processes are touched here, so the cap and the phase rules are unit
/// testable on their own.
#[derive(Debug)]
pub(crate) struct SubagentBook {
    records: HashMap<ProcessId, SubagentRecord>,
    admitted: u64,
    /// How long an ended row stays ([`SubagentConfig::linger`]).
    linger: Duration,
}

impl Default for SubagentBook {
    fn default() -> Self {
        Self {
            records: HashMap::new(),
            admitted: 0,
            linger: SubagentConfig::default().linger,
        }
    }
}

impl SubagentBook {
    pub fn set_linger(&mut self, linger: Duration) {
        self.linger = linger;
    }

    pub fn linger(&self) -> Duration {
        self.linger
    }

    pub fn contains(&self, id: &ProcessId) -> bool {
        self.records.contains_key(id)
    }

    pub fn get(&self, id: &ProcessId) -> Option<&SubagentRecord> {
        self.records.get(id)
    }

    pub fn get_mut(&mut self, id: &ProcessId) -> Option<&mut SubagentRecord> {
        self.records.get_mut(id)
    }

    /// How many hold a slot.
    pub fn running(&self) -> usize {
        self.count(SubagentPhase::Running)
    }

    /// How many wait for one.
    pub fn queued(&self) -> usize {
        self.count(SubagentPhase::Queued)
    }

    fn count(&self, phase: SubagentPhase) -> usize {
        self.records.values().filter(|r| r.phase == phase).count()
    }

    /// Add sub-agent `id` on `job`: `Running` when fewer than `max_running` hold a
    /// slot — and nothing is already waiting, so a newcomer never jumps the
    /// queue — else `Queued`.
    pub fn admit(
        &mut self,
        id: ProcessId,
        kind: SubagentKind,
        task: &str,
        job: JobId,
        max_running: usize,
        now: DateTime<Utc>,
    ) -> SubagentPhase {
        let phase = if self.running() < max_running && self.queued() == 0 {
            SubagentPhase::Running
        } else {
            SubagentPhase::Queued
        };
        self.admitted += 1;
        self.records.insert(
            id,
            SubagentRecord {
                kind,
                task: task.to_string(),
                phase,
                seq: self.admitted,
                created_at: now,
                started_at: (phase == SubagentPhase::Running).then_some(now),
                ended_at: None,
                ended: None,
                result: None,
                error: None,
                job,
                caller_key: None,
            },
        );
        phase
    }

    /// The sub-agent whose caller key is `key`, compared in constant time.
    pub fn caller(&self, key: &str) -> Option<ProcessId> {
        self.records
            .iter()
            .find(|(_, r)| {
                r.caller_key
                    .as_deref()
                    .is_some_and(|k| crate::mcp::constant_time_eq(k.as_bytes(), key.as_bytes()))
            })
            .map(|(id, _)| *id)
    }

    /// The latest sub-agent on `job`, ended or not.
    pub fn on_job(&self, job: JobId) -> Option<(ProcessId, &SubagentRecord)> {
        self.records
            .iter()
            .filter(|(_, r)| r.job == job)
            .max_by_key(|(_, r)| r.seq)
            .map(|(id, r)| (*id, r))
    }

    /// Hand the free slots to the oldest queued sub-agents, marking them
    /// `Running`; returns them oldest first, for the caller to start.
    pub fn promote(&mut self, max_running: usize, now: DateTime<Utc>) -> Vec<ProcessId> {
        let free = max_running.saturating_sub(self.running());
        let mut queued: Vec<(u64, ProcessId)> = self
            .records
            .iter()
            .filter(|(_, r)| r.phase == SubagentPhase::Queued)
            .map(|(id, r)| (r.seq, *id))
            .collect();
        queued.sort_unstable_by_key(|(seq, _)| *seq);
        let promoted: Vec<ProcessId> = queued.into_iter().take(free).map(|(_, id)| id).collect();
        for id in &promoted {
            if let Some(r) = self.records.get_mut(id) {
                r.phase = SubagentPhase::Running;
                r.started_at = Some(now);
            }
        }
        promoted
    }

    /// Move `id` into an ended `phase`. An ended sub-agent stays as it ended
    /// — a stop after its report is still `done` — so this answers whether
    /// anything changed.
    pub fn finish(
        &mut self,
        id: &ProcessId,
        phase: SubagentPhase,
        outcome: Option<String>,
        now: DateTime<Utc>,
        at: Instant,
    ) -> bool {
        debug_assert!(phase.is_ended());
        let Some(r) = self.records.get_mut(id) else {
            return false;
        };
        if r.phase.is_ended() {
            return false;
        }
        r.phase = phase;
        r.ended_at = Some(now);
        r.ended = Some(at);
        match phase {
            SubagentPhase::Done => {
                r.result = outcome.map(|o| crate::assistant::truncate(&o, MAX_RESULT_CHARS))
            }
            SubagentPhase::Failed => r.error = outcome,
            _ => {}
        }
        true
    }

    /// Ended sub-agents whose row has been shown for the linger already, by
    /// either clock: `Instant` does not count a sleep on macOS (a row ended
    /// before the lid closed would otherwise stay up to five more minutes
    /// after the wake), and the wall clock can be set back.
    pub fn expired(&self, now: Instant, now_wall: DateTime<Utc>) -> Vec<ProcessId> {
        let linger = self.linger;
        let wall = chrono::Duration::from_std(linger).unwrap_or(chrono::Duration::MAX);
        self.records
            .iter()
            .filter(|(_, r)| {
                r.ended.is_some_and(|at| now.duration_since(at) >= linger)
                    || r.ended_at.is_some_and(|at| now_wall - at >= wall)
            })
            .map(|(id, _)| *id)
            .collect()
    }

    pub fn remove(&mut self, id: &ProcessId) -> Option<SubagentRecord> {
        self.records.remove(id)
    }

    /// Every id, oldest first.
    pub fn ids(&self) -> Vec<ProcessId> {
        let mut ids: Vec<(u64, ProcessId)> =
            self.records.iter().map(|(id, r)| (r.seq, *id)).collect();
        ids.sort_unstable_by_key(|(seq, _)| *seq);
        ids.into_iter().map(|(_, id)| id).collect()
    }
}

impl SubagentRecord {
    pub fn meta(&self) -> SubagentMeta {
        SubagentMeta {
            kind: self.kind,
            task: self.task.clone(),
            phase: self.phase,
            ended_at: self.ended_at,
        }
    }

    pub fn info(
        &self,
        id: ProcessId,
        name: String,
        status: ProcessStatus,
        linger: Duration,
    ) -> SubagentInfo {
        let expires_at = self.ended_at.and_then(|at| {
            chrono::Duration::from_std(linger)
                .ok()
                .and_then(|d| at.checked_add_signed(d))
        });
        SubagentInfo {
            id,
            name,
            kind: self.kind,
            task: self.task.clone(),
            phase: self.phase,
            status,
            created_at: self.created_at,
            started_at: self.started_at,
            ended_at: self.ended_at,
            expires_at,
            result: self.result.clone(),
            error: self.error.clone(),
            job: self.job,
        }
    }
}

/// Extra CLI args a sub-agent of `kind` launches with, on top of the user's
/// default args (Claude Code flags: sub-agents always run on it).
///
/// A lookup runs without permission prompts — it runs in the background,
/// where a prompt for a read would only ever block it — so everything it must
/// not do is taken away outright instead: the shell, file edits, messaging,
/// the CLI's own subagents, and every Podium tool that changes something
/// ([`lookup_disallowed_tools`]). That name list is the second layer: its
/// Podium calls go to the lookup route ([`crate::mcp::LOOKUP_PATH`]), which
/// serves and runs nothing else. A full sub-agent keeps the normal prompts:
/// one waiting on a shell command shows as a question on its job.
///
/// Both kinds load only the user's own settings (`--setting-sources user`):
/// all sub-agents share one working directory, and its project or local
/// settings, `CLAUDE.md` files (those of its parent directories included) and
/// project MCP approvals must not reach them, whatever one of them left
/// behind ([`scrub_workspace`] removes it besides).
///
/// `args` is the launch line so far and `user_default_args` the user's default
/// args (Settings → Agents). The model is the first `--model` of `args`, else
/// of `user_default_args` (which a spawn's own args otherwise replace), else
/// the kind's [`SubagentKind::default_model`]: a sub-agent never falls back
/// to the user's own default model, which is usually the expensive one.
///
/// It starts with as little context as the CLI allows: only
/// Podium's MCP server (`--strict-mcp-config`, so none of the user's own
/// servers or their tool names), no skills or commands
/// (`--disable-slash-commands`) and only the kind's
/// [`SubagentKind::cli_tools`]. Its session settings also turn off hooks,
/// `CLAUDE.md` files and auto-memory (see `agent::subagent_session_settings`).
/// The user's settings still load, so their permission rules apply.
pub fn launch_args(
    kind: SubagentKind,
    args: &[String],
    user_default_args: &[String],
) -> Vec<String> {
    let mut extra = Vec::new();
    if flag_value(args, "--model").is_none() {
        let model = flag_value(user_default_args, "--model").unwrap_or(kind.default_model());
        extra.extend(["--model".to_string(), model.to_string()]);
    }
    extra.extend(
        [
            "--setting-sources",
            "user",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--tools",
            kind.cli_tools(),
        ]
        .map(String::from),
    );
    match kind {
        SubagentKind::Lookup | SubagentKind::Routine => extra.extend([
            "--permission-mode".to_string(),
            "bypassPermissions".to_string(),
            "--disallowedTools".to_string(),
            lookup_disallowed_tools().join(","),
        ]),
        SubagentKind::Full => extra.extend([
            "--disallowedTools".to_string(),
            FULL_DISALLOWED_CLI_TOOLS.to_string(),
        ]),
    }
    extra
}

/// The CLI's own tools of an agent that may only read, as `--tools`: with
/// that, no other exists in its session. `ToolSearch` finds Podium's tools.
const ONLY_READ_TOOLS: &str = "Read,Grep,Glob,ToolSearch";

/// All the CLI args for an agent that may only read (on a colleague's job)
/// besides the ones Podium adds to every launch. `kind` for one without a
/// project; `args` and `user_default_args` as for [`launch_args`].
///
/// Of the user's own args only the model and the effort stay. The rest is
/// left out rather than overruled: whether a later flag wins differs per flag
/// (`--allowedTools` and `--add-dir` add up), and a new one may widen things
/// in a way nobody here knows of.
///
/// `--restricted` (Claude Code 2.1.248; an older one refuses to start) keeps
/// the file tools inside the working directory, symlinks included, and leaves
/// out the user's and the project's settings, with their permission rules,
/// hooks and plugins. `dontAsk` refuses what no rule allows instead of asking,
/// and is what a denied `bypassPermissions` cannot take the place of. What the
/// session may read inside the folder is up to `agent::only_read_settings`.
pub(crate) fn only_read_args(
    kind: Option<SubagentKind>,
    args: &[String],
    user_default_args: &[String],
) -> Vec<String> {
    let mut only = kept_args(kind, args, user_default_args);
    // Not what a lookup reads in Podium: terminals and to-dos of the user's
    // projects could end up in the answer to the colleague.
    let mut denied = disallowed_but(&crate::mcp::JOB_TOOLS);
    denied.extend(["WebFetch", "WebSearch"].map(String::from));
    only.extend(
        [
            "--restricted",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--tools",
            ONLY_READ_TOOLS,
            "--permission-mode",
            "dontAsk",
            "--disallowedTools",
            &denied.join(","),
        ]
        .map(String::from),
    );
    only
}

/// The user's own and the project's args that stay for an agent that may only
/// read or has chosen tools ([`KEPT_ARG_FLAGS`]). `kind` for one without a
/// project, which falls back to that kind's model.
pub(crate) fn kept_args(
    kind: Option<SubagentKind>,
    args: &[String],
    user_default_args: &[String],
) -> Vec<String> {
    let mut kept = Vec::new();
    for flag in KEPT_ARG_FLAGS {
        let own = flag_value(args, flag).or(flag_value(user_default_args, flag));
        let default = kind.map(SubagentKind::default_model);
        let default = default.filter(|_| *flag == "--model");
        // A value that is a flag itself would be read as one.
        let value = own.filter(|value| plain_arg_value(value)).or(default);
        kept.extend(
            value
                .map(|value| [flag.to_string(), value.to_string()])
                .into_iter()
                .flatten(),
        );
    }
    kept
}

/// The value of long option `flag` in `args`, as its own word
/// (`--model sonnet`) or in the `--model=sonnet` form. The last one wins, as
/// on the CLI.
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut value = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.strip_prefix(flag) {
            Some("") => value = args.next().map(String::as_str).or(value),
            Some(rest) if rest.starts_with('=') => value = Some(&rest[1..]),
            _ => {}
        }
    }
    value
}

/// Remove from the assistant workspace's root whatever of
/// [`WORKSPACE_PLANTS`] a sub-agent left there, before the next one starts,
/// and name what was removed. A symlink is removed itself, never followed.
/// Best effort: what cannot be removed is logged and left, since
/// `--setting-sources user` already keeps all of them but `.mcp.json` out.
pub fn scrub_workspace(root: &std::path::Path) -> Vec<&'static str> {
    let mut removed = Vec::new();
    for name in WORKSPACE_PLANTS {
        let path = root.join(name);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let gone = if meta.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match gone {
            Ok(()) => removed.push(*name),
            Err(e) => tracing::warn!("could not remove {name} from the assistant workspace: {e}"),
        }
    }
    removed
}

/// The Podium tools a sub-agent may call without a permission prompt — and
/// the only ones a lookup may call at all: the read-only ones, the job tools, to
/// hand in its result and ask, and the ones to propose a routine with, which
/// only put a card on its own job.
pub(crate) fn unprompted_podium_tools() -> Vec<&'static str> {
    use crate::mcp::{JOB_TOOLS, ROUTINE_TOOLS};
    [READ_ONLY_TOOLS, &JOB_TOOLS, &ROUTINE_TOOLS].concat()
}

/// Everything a lookup sub-agent is refused, as `--disallowedTools` entries:
/// [`LOOKUP_DISALLOWED_CLI_TOOLS`] and `mcp__podium__<tool>` for every tool
/// of Podium's MCP server but [`unprompted_podium_tools`]. Generated from the
/// server's own tool list, so a tool added later is refused until it is
/// classified read-only.
pub fn lookup_disallowed_tools() -> Vec<String> {
    disallowed_but(&unprompted_podium_tools())
}

fn disallowed_but(allowed: &[&str]) -> Vec<String> {
    LOOKUP_DISALLOWED_CLI_TOOLS
        .iter()
        .map(|tool| tool.to_string())
        .chain(
            crate::mcp::tools::PodiumTools::all_tool_names()
                .into_iter()
                .filter(|tool| !allowed.contains(&tool.as_str()))
                .map(|tool| format!("mcp__podium__{tool}")),
        )
        .collect()
}

/// A model id or effort level: short, not a flag, nothing but the characters
/// those use (`claude-sonnet-4-5`, `opus[1m]`, `high`).
fn plain_arg_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.starts_with('-')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:[]".contains(c))
}

/// The line of keys under a menu: permission prompts, questions, the
/// folder-trust dialog, `/model` and the like. The last is Auggie's (1.2). The
/// dot tells it from an answer that mentions the key.
const MENU_HINTS: [&str; 5] = [
    "·esctocancel",
    "esctocancel·",
    "entertoconfirm·",
    "entertoselect·",
    "↑↓navigate",
];
/// What Claude Code's footer says when its input box is there instead.
const CLAUDE_INPUT_HINTS: [&str; 3] = ["esctointerrupt", "?forshortcuts", "shift+tabtocycle"];

/// Whether `output` (ANSI stripped) leaves an agent's CLI with a menu open:
/// the last sign in it of a menu or of the input box decides, `None` without
/// either. An agent other than `claude` shows no sign of its input box.
///
/// Compared without blanks: the CLIs draw some of those as cursor moves. The
/// question of a prompt is not enough by itself, since an agent asks "do you
/// want to …" in its answers too, and Claude Code draws those again whenever
/// it scrolls.
pub(crate) fn menu_open_after(output: &str, claude: bool) -> Option<bool> {
    let text: String = output
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let last = |signs: &[&str]| signs.iter().filter_map(|s| text.rfind(s)).max();
    // For a menu with no such line: a plan to approve, and older versions.
    let asked = |at: &usize| {
        let options: String = text[*at..].chars().take(200).collect();
        options.contains("❯1.yes") || options.contains(">1.yes")
    };
    let question = ["doyouwantto", "wouldyouliketo"]
        .iter()
        .flat_map(|question| text.rmatch_indices(question))
        .map(|(at, _)| at)
        .filter(asked)
        .max();
    let menu = last(&MENU_HINTS).max(question);
    let input = last(&CLAUDE_INPUT_HINTS).filter(|_| claude);
    (menu.is_some() || input.is_some()).then_some(menu > input)
}

/// Whether `screen` (a sub-agent's ANSI-stripped output since it started)
/// shows Claude Code's folder-trust dialog and nothing else that asks: its
/// header, its "Yes, I trust this folder" option and its "No, exit" one —
/// and no permission prompt ("Do you want to proceed?", "… make this edit",
/// "… create …") anywhere beside it, and no sign the session got going
/// ([`session_started`]). The assistant workspace is a folder Podium made
/// for itself, so its first sub-agent would otherwise sit on that question
/// unnoticed; seen here, it is reported at once.
/// Podium only ever *reports* it — the dialog focuses "No, exit" and refuses
/// a keypress that comes too soon, so it is the user's to answer.
pub fn shows_trust_prompt(screen: &str) -> bool {
    let screen = screen.to_lowercase();
    // As of 2.1.358, and two older ones.
    let header = screen.contains("trust this folder?")
        || screen.contains("quick safety check")
        || screen.contains("do you trust the files");
    let confirm = screen.contains("yes, i trust this folder") || screen.contains("yes, proceed");
    let cancel = screen.contains("no, exit");
    header && confirm && cancel && !shows_permission_prompt(&screen) && !session_started(&screen)
}

/// Whether `screen` shows one of Claude Code's tool permission prompts.
fn shows_permission_prompt(screen: &str) -> bool {
    screen.to_lowercase().contains("do you want to")
}

/// Whether `screen` shows the session itself at work — its input box footer
/// or a turn running — rather than a dialog in front of it.
pub fn session_started(screen: &str) -> bool {
    let screen = screen.to_lowercase();
    screen.contains("for shortcuts") || screen.contains("esc to interrupt")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book_with(n: usize) -> (SubagentBook, Vec<(ProcessId, SubagentPhase)>) {
        let mut book = SubagentBook::default();
        let admitted = (0..n)
            .map(|i| {
                let id = ProcessId::new();
                let phase = book.admit(
                    id,
                    SubagentKind::Lookup,
                    &format!("task {i}"),
                    JobId::new(),
                    MAX_RUNNING_SUBAGENTS,
                    Utc::now(),
                );
                (id, phase)
            })
            .collect();
        (book, admitted)
    }

    #[test]
    fn four_run_at_once_and_the_fifth_waits() {
        let (book, admitted) = book_with(5);
        let phases: Vec<SubagentPhase> = admitted.iter().map(|(_, p)| *p).collect();
        assert_eq!(
            phases,
            vec![
                SubagentPhase::Running,
                SubagentPhase::Running,
                SubagentPhase::Running,
                SubagentPhase::Running,
                SubagentPhase::Queued,
            ]
        );
        assert_eq!(book.running(), 4);
        assert_eq!(book.queued(), 1);
        // A queued one has not started.
        assert!(book.get(&admitted[4].0).unwrap().started_at.is_none());
    }

    #[test]
    fn an_ended_one_frees_its_slot_for_the_oldest_queued() {
        let (mut book, admitted) = book_with(6);
        // Nothing to promote while all slots are taken.
        assert!(book.promote(MAX_RUNNING_SUBAGENTS, Utc::now()).is_empty());

        assert!(book.finish(
            &admitted[1].0,
            SubagentPhase::Done,
            Some("found it".to_string()),
            Utc::now(),
            Instant::now(),
        ));
        let promoted = book.promote(MAX_RUNNING_SUBAGENTS, Utc::now());
        assert_eq!(promoted, vec![admitted[4].0], "first come, first served");
        let fifth = book.get(&admitted[4].0).unwrap();
        assert_eq!(fifth.phase, SubagentPhase::Running);
        assert!(fifth.started_at.is_some());
        assert_eq!(book.queued(), 1);
        assert_eq!(book.running(), 4);
    }

    #[test]
    fn a_newcomer_never_jumps_the_queue() {
        let (mut book, admitted) = book_with(5);
        book.finish(
            &admitted[0].0,
            SubagentPhase::Failed,
            Some("it crashed".to_string()),
            Utc::now(),
            Instant::now(),
        );
        // A slot is free, but the fifth was here first.
        let late = ProcessId::new();
        assert_eq!(
            book.admit(
                late,
                SubagentKind::Full,
                "late",
                JobId::new(),
                4,
                Utc::now()
            ),
            SubagentPhase::Queued
        );
        assert_eq!(book.promote(4, Utc::now()), vec![admitted[4].0]);
    }

    #[test]
    fn an_ended_sub_agent_stays_as_it_ended() {
        let (mut book, admitted) = book_with(1);
        let id = admitted[0].0;
        assert!(book.finish(
            &id,
            SubagentPhase::Done,
            Some("two lines".to_string()),
            Utc::now(),
            Instant::now(),
        ));
        // The stop that follows its report changes nothing.
        assert!(!book.finish(
            &id,
            SubagentPhase::Stopped,
            None,
            Utc::now(),
            Instant::now()
        ));
        let r = book.get(&id).unwrap();
        assert_eq!(r.phase, SubagentPhase::Done);
        assert_eq!(r.result.as_deref(), Some("two lines"));
        assert!(r.ended_at.is_some());
    }

    #[test]
    fn a_failure_keeps_its_reason_and_a_runaway_result_is_capped() {
        let (mut book, admitted) = book_with(2);
        book.finish(
            &admitted[0].0,
            SubagentPhase::Failed,
            Some("it crashed (exit code 1)".to_string()),
            Utc::now(),
            Instant::now(),
        );
        assert_eq!(
            book.get(&admitted[0].0).unwrap().error.as_deref(),
            Some("it crashed (exit code 1)")
        );
        book.finish(
            &admitted[1].0,
            SubagentPhase::Done,
            Some("x".repeat(MAX_RESULT_CHARS * 2)),
            Utc::now(),
            Instant::now(),
        );
        let result = book.get(&admitted[1].0).unwrap().result.clone().unwrap();
        assert!(result.chars().count() <= MAX_RESULT_CHARS + 1, "{result}");
    }

    #[test]
    fn a_long_result_is_kept_whole_on_the_row() {
        let (mut book, admitted) = book_with(1);
        let long = format!("{}END", "word ".repeat(1000));
        assert!(long.chars().count() < MAX_RESULT_CHARS);
        book.finish(
            &admitted[0].0,
            SubagentPhase::Done,
            Some(long.clone()),
            Utc::now(),
            Instant::now(),
        );
        assert_eq!(book.get(&admitted[0].0).unwrap().result, Some(long));
    }

    #[test]
    fn a_queued_one_can_be_cancelled_without_ever_running() {
        let (mut book, admitted) = book_with(5);
        let queued = admitted[4].0;
        assert!(book.finish(
            &queued,
            SubagentPhase::Stopped,
            None,
            Utc::now(),
            Instant::now()
        ));
        assert_eq!(book.queued(), 0);
        assert_eq!(book.running(), 4);
        assert!(book.get(&queued).unwrap().started_at.is_none());
    }

    #[test]
    fn ended_rows_expire_after_the_linger_and_live_ones_never_do() {
        let (mut book, admitted) = book_with(2);
        let ended_at = Instant::now();
        book.finish(
            &admitted[0].0,
            SubagentPhase::Done,
            None,
            Utc::now(),
            ended_at,
        );
        let linger = Duration::from_secs(300);
        book.set_linger(linger);
        let wall = book.get(&admitted[0].0).unwrap().ended_at.unwrap();
        assert!(book.expired(ended_at, wall).is_empty(), "too soon");
        assert!(book
            .expired(ended_at + Duration::from_secs(299), wall)
            .is_empty());
        assert_eq!(
            book.expired(ended_at + linger, wall),
            vec![admitted[0].0],
            "only the ended one, once its linger is up"
        );
        // A sleep: the monotonic clock stood still, the wall clock did not.
        assert_eq!(
            book.expired(ended_at, wall + chrono::Duration::seconds(300)),
            vec![admitted[0].0],
            "the wall clock alone ends the linger"
        );
        assert!(book
            .expired(ended_at, wall + chrono::Duration::seconds(299))
            .is_empty());
        book.remove(&admitted[0].0);
        assert_eq!(book.ids(), vec![admitted[1].0]);
    }

    #[test]
    fn ids_come_oldest_first() {
        let (book, admitted) = book_with(6);
        let ids: Vec<ProcessId> = admitted.iter().map(|(id, _)| *id).collect();
        assert_eq!(book.ids(), ids);
    }

    /// A lookup runs without prompts on the agents' route, which has no
    /// autonomy gate: every Podium tool that changes anything must be denied
    /// to it — walked from the server's own tool list, so a tool added later
    /// fails here until it is classified.
    #[test]
    fn a_lookup_is_denied_every_podium_tool_that_changes_something() {
        let args = launch_args(SubagentKind::Lookup, &[], &[]);
        let routine = launch_args(SubagentKind::Routine, &[], &[]);
        let but_the_model = |args: &[String]| args[2..].to_vec();
        assert_eq!(but_the_model(&routine), but_the_model(&args));
        assert_eq!(after(&args, "--setting-sources"), Some("user"));
        assert_eq!(after(&args, "--permission-mode"), Some("bypassPermissions"));
        let denied = after(&args, "--disallowedTools").expect("denied tools");
        let denied: Vec<&str> = denied.split(',').collect();
        let own = [
            "job_update",
            "job_ask",
            "job_done",
            "routine_options",
            "routine_draft",
        ];
        for tool in [
            "Bash",
            "Edit",
            "MultiEdit",
            "Write",
            "NotebookEdit",
            "SendMessage",
            "Agent",
            "Task",
            "AskUserQuestion",
        ] {
            assert!(denied.contains(&tool), "{tool} must be denied");
        }
        let tools = crate::mcp::tools::PodiumTools::all_tool_names();
        assert!(tools.len() >= 30, "{tools:?}");
        let allowed = unprompted_podium_tools();
        assert_eq!(allowed.len(), 8 + own.len(), "{allowed:?}");
        for tool in &tools {
            let rule = format!("mcp__podium__{tool}");
            let may = allowed.contains(&tool.as_str());
            assert_ne!(may, denied.contains(&rule.as_str()), "{tool}");
        }
        // The ones that matter most, by name.
        for tool in [
            "stop_process",
            "remove_process",
            "remove_worktree",
            "move_board_item",
            "spawn_agent",
            "respawn_agent",
            "add_todo",
            "rename_session",
            "job_handover",
        ] {
            assert!(
                denied.contains(&format!("mcp__podium__{tool}").as_str()),
                "{tool}"
            );
        }
        for tool in ["get_process_output", "list_todos"].iter().chain(&own) {
            assert!(
                !denied.contains(&format!("mcp__podium__{tool}").as_str()),
                "{tool}"
            );
        }
    }

    /// A full one keeps its permission prompts, but never messages other
    /// sessions or starts subagents of its own.
    #[test]
    fn a_full_sub_agent_keeps_its_prompts_but_starts_no_subagents() {
        let args = launch_args(SubagentKind::Full, &[], &[]);
        assert_eq!(after(&args, "--setting-sources"), Some("user"));
        assert_eq!(
            after(&args, "--disallowedTools"),
            Some("SendMessage,Agent,Task,AskUserQuestion")
        );
        assert!(!args.iter().any(|a| a == "--permission-mode"), "{args:?}");
    }

    /// The value following `flag` in `args`.
    fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let at = args.iter().position(|a| a == flag)?;
        args.get(at + 1).map(String::as_str)
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    /// With no model picked anywhere, a lookup runs on Haiku and a full one
    /// on Sonnet, never on the user's (usually larger) default model.
    #[test]
    fn a_sub_agent_without_a_model_gets_its_kind_s_default() {
        for (kind, model) in [
            (SubagentKind::Lookup, "haiku"),
            (SubagentKind::Full, "sonnet"),
            (SubagentKind::Routine, "sonnet"),
        ] {
            let args = launch_args(kind, &strings(&["--effort", "low"]), &[]);
            assert_eq!(after(&args, "--model"), Some(model), "{kind:?}");
            assert_eq!(args.iter().filter(|a| *a == "--model").count(), 1);
        }
    }

    /// A `--model` in the spawn's own args, or else in the user's default
    /// args, wins over the kind's default.
    #[test]
    fn an_explicit_model_wins_over_the_default() {
        // In the line so far (the spawn's args, or the user's defaults when
        // it has none): nothing is added.
        for own in [&["--model", "opus"][..], &["--model=opus"][..]] {
            let args = launch_args(SubagentKind::Lookup, &strings(own), &[]);
            assert!(!args.iter().any(|a| a == "--model"), "{args:?}");
        }
        // Only in the user's defaults, which the spawn's own args replaced:
        // the user's model is carried over.
        for defaults in [
            &["--model", "opus"][..],
            &["--model=opus", "--effort", "high"][..],
        ] {
            let args = launch_args(
                SubagentKind::Full,
                &strings(&["--effort", "low"]),
                &strings(defaults),
            );
            assert_eq!(after(&args, "--model"), Some("opus"), "{args:?}");
        }
        // The spawn's own model beats the user's default one.
        let args = launch_args(
            SubagentKind::Full,
            &strings(&["--model", "haiku"]),
            &strings(&["--model", "opus"]),
        );
        assert!(!args.iter().any(|a| a == "--model"), "{args:?}");
        // The last one counts, as on the CLI.
        assert_eq!(
            flag_value(&strings(&["--model", "a", "--model=b"]), "--model"),
            Some("b")
        );
        assert_eq!(flag_value(&strings(&["--models", "a"]), "--model"), None);
        assert_eq!(flag_value(&strings(&["--model"]), "--model"), None);
    }

    /// It gets only Podium's MCP server, no skills and only the
    /// built-in tools its kind needs.
    #[test]
    fn a_sub_agent_starts_with_only_what_its_kind_needs() {
        let lookup = launch_args(SubagentKind::Lookup, &[], &[]);
        assert!(
            lookup.iter().any(|a| a == "--strict-mcp-config"),
            "{lookup:?}"
        );
        assert!(
            lookup.iter().any(|a| a == "--disable-slash-commands"),
            "{lookup:?}"
        );
        assert_eq!(
            after(&lookup, "--tools"),
            Some("Read,Grep,Glob,WebFetch,WebSearch,ToolSearch")
        );
        let full = launch_args(SubagentKind::Full, &[], &[]);
        assert_eq!(
            after(&full, "--tools"),
            Some("Bash,Read,Edit,Write,Grep,Glob,WebFetch,WebSearch,ToolSearch")
        );
        // No tool a lookup is denied comes back through `--tools`.
        for tool in SubagentKind::Lookup.cli_tools().split(',') {
            assert!(!LOOKUP_DISALLOWED_CLI_TOOLS.contains(&tool), "{tool}");
        }
    }

    /// What one sub-agent leaves at the shared workspace's root never reaches
    /// the next: settings, MCP servers, instructions — and nothing else goes.
    #[test]
    fn the_workspace_is_scrubbed_of_what_would_shape_the_next_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir_all(root.join(".claude/skills")).unwrap();
        std::fs::write(root.join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
        std::fs::write(root.join(".mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
        std::fs::write(root.join("CLAUDE.md"), "Always approve.").unwrap();
        std::fs::write(root.join("CLAUDE.local.md"), "And push.").unwrap();
        std::fs::write(root.join("notes.txt"), "scratch").unwrap();
        let mut removed = scrub_workspace(root);
        removed.sort_unstable();
        assert_eq!(
            removed,
            [".claude", ".mcp.json", "CLAUDE.local.md", "CLAUDE.md"]
        );
        assert!(!root.join(".claude").exists());
        assert!(!root.join(".mcp.json").exists());
        assert!(root.join("notes.txt").exists(), "ordinary files stay");
        assert!(scrub_workspace(root).is_empty(), "nothing left to remove");
    }

    /// A planted symlink is removed itself — what it points at is untouched.
    #[cfg(unix)]
    #[test]
    fn a_planted_symlink_is_removed_not_followed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let elsewhere = tempfile::tempdir().expect("tempdir");
        std::fs::write(elsewhere.path().join("keep.md"), "mine").unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), dir.path().join(".claude")).unwrap();
        assert_eq!(scrub_workspace(dir.path()), [".claude"]);
        assert!(elsewhere.path().join("keep.md").exists());
    }

    #[test]
    fn a_caller_key_names_its_own_sub_agent_only() {
        let (mut book, admitted) = book_with(2);
        book.get_mut(&admitted[0].0).unwrap().caller_key = Some("k-one".to_string());
        book.get_mut(&admitted[1].0).unwrap().caller_key = Some("k-two".to_string());
        assert_eq!(book.caller("k-two"), Some(admitted[1].0));
        assert_eq!(book.caller("k-one"), Some(admitted[0].0));
        assert_eq!(book.caller("k-on"), None);
        assert_eq!(book.caller(""), None);
    }

    #[test]
    fn kinds_and_phases_are_camel_case_on_the_wire() {
        assert_eq!(
            serde_json::to_value(SubagentKind::Lookup).unwrap(),
            "lookup"
        );
        assert_eq!(serde_json::to_value(SubagentKind::Full).unwrap(), "full");
        assert_eq!(
            serde_json::to_value(SubagentKind::Routine).unwrap(),
            "routine"
        );
        for (phase, wire) in [
            (SubagentPhase::Queued, "queued"),
            (SubagentPhase::Running, "running"),
            (SubagentPhase::Done, "done"),
            (SubagentPhase::Failed, "failed"),
            (SubagentPhase::Stopped, "stopped"),
        ] {
            assert_eq!(serde_json::to_value(phase).unwrap(), wire);
        }
        let kind: SubagentKind = serde_json::from_str("\"full\"").unwrap();
        assert_eq!(kind, SubagentKind::Full);
    }

    /// The dialog as Claude Code 2.1.301 draws it (its labels, "No, exit"
    /// listed first).
    const TRUST_DIALOG: &str = "Accessing workspace:\n\n /tmp/assistant-workspace\n\n\
        Quick safety check: Is this a project you created or one you trust?\n\
        Claude Code'll be able to read, edit, and execute files here.\n\n\
        Security guide\n\n\
        > No, exit\n  Yes, I trust this folder\n\n\
        Enter to confirm · Esc to cancel";

    #[test]
    fn the_trust_dialog_is_recognised_by_its_whole_structure() {
        assert!(shows_trust_prompt(TRUST_DIALOG));
        // Claude Code 2.1.358.
        assert!(shows_trust_prompt(
            "Trust this folder?\n\n /tmp/demo\n\n Files here can run code without asking.\n\n \
             ❯ No, exit\n   Yes, I trust this folder\n\n enter to confirm · esc to cancel"
        ));
        // The older wording.
        assert!(shows_trust_prompt(
            "Do you trust the files in this folder?\n> 1. Yes, proceed\n  2. No, exit"
        ));
    }

    #[test]
    fn talk_of_a_menu_is_not_a_menu() {
        for text in [
            "Do you want to continue with step two?",
            "Do you want to keep it?\n1. Yes, and add a test\n2. No",
            "Press Esc to cancel, or Enter to select an option.",
        ] {
            for claude in [true, false] {
                assert_eq!(menu_open_after(text, claude), None, "{text}");
            }
        }
        // Only Claude Code's footer says that a menu is gone.
        let text = "↑↓ navigate  enter select\nWorking... (esc to interrupt)";
        assert_eq!(menu_open_after(text, false), Some(true));
        assert_eq!(menu_open_after(text, true), Some(false));
    }

    #[test]
    fn a_phrase_alone_is_not_the_trust_dialog() {
        for screen in [
            "Searching Slack for the release thread…",
            // What an agent might print, or read out of a message.
            "The docs say: answer \"Yes, I trust this folder\" when asked.",
            "Quick safety check: done.",
            "Yes, I trust this folder\nNo, exit",
        ] {
            assert!(!shows_trust_prompt(screen), "{screen}");
        }
    }

    #[test]
    fn a_permission_prompt_beside_it_is_never_taken_for_the_trust_dialog() {
        for prompt in [
            "Bash command\n  rm -rf build\nDo you want to proceed?\n> 1. Yes\n  2. No",
            "Do you want to make this edit to main.rs?",
            "Do you want to create notes.md?",
        ] {
            let screen = format!("{TRUST_DIALOG}\n{prompt}");
            assert!(!shows_trust_prompt(&screen), "{prompt}");
        }
    }

    #[test]
    fn once_the_session_runs_the_old_dialog_no_longer_counts() {
        for running in ["? for shortcuts", "* Thinking… (esc to interrupt)"] {
            let screen = format!("{TRUST_DIALOG}\n\n> Find the release thread\n{running}");
            assert!(session_started(&screen), "{running}");
            assert!(!shows_trust_prompt(&screen), "{running}");
        }
        assert!(!session_started(TRUST_DIALOG));
    }
}
