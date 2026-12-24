/**
 * Wire types for the Tauri IPC bridge.
 *
 * These mirror the serde shapes in `src-tauri` / `podium-core` exactly —
 * change them only in lockstep with the Rust side:
 * - Ids are plain UUID strings (`#[serde(transparent)]`).
 * - Structs are camelCase (`rename_all = "camelCase"`).
 * - `ProcessKind` is tagged by `kind`, `ProcessStatus` by `state`,
 *   `TermEvent` by `type`; `RestartPolicy` values are kebab-case.
 * - Timestamps are RFC 3339 strings (`chrono::DateTime<Utc>`).
 */

export type ProjectId = string;
export type ProcessId = string;
export type TodoId = string;
export type CommentId = string;
export type LinkId = string;
export type ScratchpadId = string;

/** Which optional sidebar sections a project shows (`podium_core::ProjectSections`). */
export interface ProjectSections {
  todos: boolean;
  terminals: boolean;
  worktrees: boolean;
  scratchpads: boolean;
  issues: boolean;
}

/**
 * A Git board column (`podium_core::issues::Column`). `color` is a hex string
 * (GitLab) or a lowercase GitHub option colour name ("gray", "blue", …).
 */
export interface BoardColumn {
  id: string;
  title: string;
  color: string | null;
  /** Item kinds that may be dropped here (`issues_board_move`). */
  accepts: ("issue" | "pr")[];
}

/** One card on the Git board: an issue or a PR/MR (`podium_core::issues::BoardItem`). */
export interface BoardItem {
  kind: "issue" | "pr";
  number: number;
  title: string;
  url: string;
  body: string;
  labels: string[];
  updatedAt: string;
  /** A `BoardColumn.id` of the board. */
  column: string;
  draft: boolean;
  author: string;
  /** Whether it can be moved to another column. */
  movable: boolean;
  /** PRs/MRs folded into this issue (empty for PRs and unlinked issues). */
  linked: LinkedPr[];
  /** Logins/usernames it is assigned to. */
  assignees: string[];
  /** Open PRs/MRs only; null when unknown. */
  approvals: Approvals | null;
}

/** Who approved an open PR/MR (`podium_core::issues::Approvals`). */
export interface Approvals {
  by: string[];
  /** Approvals the platform requires (GitLab); null when it does not say. */
  required: number | null;
}

/** A PR/MR linked to an issue, shown inside its card instead of as its own. */
export interface LinkedPr {
  number: number;
  title: string;
  url: string;
  draft: boolean;
  merged: boolean;
  approvals: Approvals | null;
}

/** A project's Git board (`podium_core::Board`); counts are all-time, `null` = unknown. */
export interface Board {
  provider: IssueProvider;
  items: BoardItem[];
  /** Display order. */
  columns: BoardColumn[];
  /** Name of the project board the columns come from; null = Podium's defaults. */
  source: string | null;
  /** Podium-owned text: how to unlock the project's columns. */
  hint: string | null;
  prCounts: { open: number | null; merged: number | null };
  /** The signed-in user's login/username; null when the platform would not say. */
  me: string | null;
}

/** The last fetched board of a scope, from the backend cache. */
export interface CachedBoard {
  board: Board;
  /** RFC3339 time of the fetch. */
  fetchedAt: string;
}

/** Platform an issue setup talks to (`podium_core::IssueProvider`). */
export type IssueProvider = "github" | "gitlab";

/** One Settings → Issues setup (`IssueSetupInfo`); a token never crosses IPC. */
export interface IssueSetup {
  id: string;
  name: string;
  provider: IssueProvider;
  /** Base URL, scheme kept (`http://` for an instance without TLS). */
  url: string;
  /** GitHub: the `gh` account to use; absent = gh's active account. */
  account?: string;
  /** GitLab: whether a token is stored in the keychain. */
  tokenSet: boolean;
}

/** Every setup plus each project's pick, keyed by project root (`IssuesOverview`). */
export interface IssuesOverview {
  setups: IssueSetup[];
  projects: Record<string, string>;
}

/** Open project snapshot (`podium_core::ProjectInfo`). */
export interface ProjectInfo {
  id: ProjectId;
  name: string;
  /** Absolute path of the project root. */
  root: string;
  /** Sidebar badge initials (from `podium.yml` or derived from the name). */
  iconInitials: string;
  /** Readable `podium.yml` error, if the last (re)load failed. */
  configError: string | null;
  /** True when a user-set display-name override is in effect. */
  renamed: boolean;
  /** Which optional sidebar sections are shown. */
  sections: ProjectSections;
  /** User-picked badge colour (`#rrggbb`); null keeps the theme accent. */
  color: string | null;
  /**
   * WSL-backend mode only: this Windows-drive project runs natively (the
   * `nativeDriveProjects` opt-in), so the terminal-shell setting — meant for
   * the distro's shell — is not applied to its terminals.
   */
  nativeInWslMode: boolean;
}

/** One remembered project (`RecentProject` in `commands/recents.rs`). */
export interface RecentProject {
  /** Absolute path of the project root. */
  path: string;
  name: string;
  /** Unix time in milliseconds of the last successful open. */
  lastOpenedAt: number;
}

/** What kind of process this is (`podium_core::ProcessKind`). */
export type ProcessKind =
  | { kind: "service" }
  | { kind: "terminal" }
  | { kind: "agent"; adapter: string };

/** Lifecycle state (`podium_core::ProcessStatus`). */
export type ProcessStatus =
  | { state: "notStarted" }
  | { state: "running"; pid: number; since: string }
  | { state: "stopping" }
  | {
      state: "exited";
      code: number | null;
      crashed: boolean;
      stopped: boolean;
      at: string;
    };

/** Restart behaviour (`podium_core::RestartPolicy`, kebab-case values). */
export type RestartPolicy = "never" | "on-crash" | "always";

/** Managed process snapshot (`podium_core::ProcessInfo`). */
/** What a process reports it is doing (`podium_core::ReportedState`). */
export type ReportedState = "working" | "waiting" | "idle";

/**
 * How recently and how steadily a running process has been printing (see
 * `processActivity`), plus what the process itself reported. Ages in
 * milliseconds, so there is no clock to align.
 */
export interface OutputActivity {
  /** Ms since the last chunk of output that was not an echo of the user's input or a resize. */
  quietMs: number;
  /** Ms the latest burst of output lasted, first chunk to last. */
  burstMs: number;
  /** What the process reports it is doing; `null` when it reports nothing. */
  state: ReportedState | null;
  /** What a waiting process is waiting for, when it says. */
  waitingFor: string | null;
  /** Ms spent in `state`; `null` exactly when `state` is. */
  stateMs: number | null;
  /** Sub-agents and background shells an agent has running. */
  subagents: number;
  shells: number;
}

export interface ProcessInfo {
  id: ProcessId;
  projectId: ProjectId;
  name: string;
  kind: ProcessKind;
  status: ProcessStatus;
  restartPolicy: RestartPolicy;
  command: string;
  /**
   * Name of the Podium-managed git worktree the process runs in (derived
   * from its cwd); `null` when it runs in the project root.
   */
  worktree: string | null;
  /**
   * Subtle UI colour of an agent session, so its sidebar row can be tinted to
   * match the to-dos it owns; `null` for services/terminals.
   */
  color: string | null;
  /**
   * The user has this agent open on screen right now (reported by the
   * frontend, held in memory by the backend); true for at most one agent.
   */
  viewing: boolean;
  /** Creation order across the run (a restart keeps it): higher is newer. */
  seq: number;
  /**
   * Set only on one of the personal assistant's sub-agents (which never show
   * in `process_list`); absent on every other process.
   */
  subagent?: SubagentMeta;
}

/** What a sub-agent may do (`podium_core::SubagentKind`). */
export type SubagentKind = "lookup" | "full";

/** Where a sub-agent is in its life (`podium_core::SubagentPhase`). */
export type SubagentPhase =
  | "queued"
  | "running"
  /** Asked the assistant a question (`ask_assistant`); still holds its slot. */
  | "waiting"
  | "done"
  | "failed"
  | "stopped";

/** A sub-agent's extra on its `ProcessInfo` (`podium_core::SubagentMeta`). */
export interface SubagentMeta {
  kind: SubagentKind;
  task: string;
  phase: SubagentPhase;
  endedAt: string | null;
}

/**
 * One of the assistant's sub-agents (`podium_core::SubagentInfo`): the
 * panel's row, from `assistant_subagents_list` and the `subagentsChanged`
 * snapshot. `id` is its process id — what attach and stop take.
 */
export interface SubagentInfo {
  id: ProcessId;
  name: string;
  kind: SubagentKind;
  /** The task it was given, as the assistant wrote it. */
  task: string;
  phase: SubagentPhase;
  /** Its process's own status (a queued one has not started). */
  status: ProcessStatus;
  createdAt: string;
  /** When it got a slot; `null` while queued. */
  startedAt: string | null;
  /** When it ended (reported, exited or was stopped). */
  endedAt: string | null;
  /**
   * When its ended row drops off (`endedAt` plus the backend's linger); the
   * store lets it go then on its own, even if the snapshot is late.
   */
  expiresAt: string | null;
  /** What it reported, once `done`. */
  result: string | null;
  /** Why it failed, once `failed`. */
  error: string | null;
  /** What it asked the assistant, while `waiting`. */
  question: string | null;
  /** The job it works on; `null` for one of the chat's own. */
  job: string | null;
}

/**
 * Payload for `process_add` (`NewProcess` in `commands/process.rs`).
 * `kind` is flattened on the Rust side, so `kind`/`adapter` sit at the top
 * level next to `name`. `command` may be omitted for terminals (the backend
 * defaults to an interactive shell); `cwd` is relative to the project root.
 */
export type NewProcess = {
  name: string;
  command?: string;
  cwd?: string;
  restartPolicy?: RestartPolicy;
} & ProcessKind;

/** One supported agent adapter (`podium_core::AdapterInfo`). */
export interface AdapterInfo {
  /** Stable id used in config and IPC, e.g. `"claude-code"`. */
  id: string;
  displayName: string;
  /** The adapter's built-in CLI binary (default command). */
  binary: string;
  /** Whether the adapter's CLI binary resolves on the login-shell PATH. */
  available: boolean;
}

/**
 * How global default args combine with a project's `agents.extra_args`
 * (`podium_core::MergeMode`, kebab-case values).
 */
export type MergeMode = "merge" | "project-overrides" | "global-overrides";

/**
 * One adapter row for the Settings → Agents tab: the adapter catalog entry
 * merged with its stored global override (`AgentAdapterConfig` in
 * `commands/agent.rs`).
 */
export interface AgentAdapterConfig {
  id: string;
  displayName: string;
  available: boolean;
  /** The adapter's built-in binary (placeholder / default command). */
  binary: string;
  /** Global command override, or `""` when unset. */
  command: string;
  /** Global default CLI arguments applied whenever this agent starts. */
  defaultArgs: string[];
}

/**
 * Backend settings (`BackendSettingsDto`, `commands/backend.rs`): the saved
 * choices and the ones this run uses. They differ until the app restarts.
 */
export interface BackendSettingsDto {
  /** Saved WSL distro; empty = run natively. */
  wslDistro: string;
  /** WSL distro active in this run; empty = native. */
  activeWslDistro: string;
  /** Saved opt-in: in WSL mode, run Windows-drive projects natively. */
  nativeDriveProjects: boolean;
  /** Whether this run does (false outside WSL mode). */
  activeNativeDriveProjects: boolean;
}

/** Global agent settings + adapter catalog (`AgentSettingsDto`). */
export interface AgentSettingsDto {
  mergeMode: MergeMode;
  /** Global default adapter for bare spawns; empty = built-in default. */
  defaultAdapter: string;
  /** Whether agents are asked to offer a git worktree before editing code. */
  suggestWorktree: boolean;
  /** Whether a running agent's session is remembered and resumed across app restarts. */
  rememberSessions: boolean;
  /** Minutes after which an exited agent is removed from the list; 0 = never. */
  removeExitedAfterMinutes: number;
  adapters: AgentAdapterConfig[];
}

/**
 * Options for `agent_spawn` (`commands/agent.rs`). Omitted fields fall back
 * to the project's `agents.default_adapter` / an auto-generated free name /
 * no initial prompt.
 */
export interface AgentSpawnOptions {
  adapterId?: string;
  name?: string;
  prompt?: string;
  /**
   * To-dos to work on; seeds the agent's prompt with their context. Several
   * to-dos are handed to the one agent as a single combined task.
   */
  todoIds?: TodoId[];
  /**
   * Scratchpads to work on; only used when `todoIds` is empty. Several
   * scratchpads are handed to the one agent as a single combined task.
   */
  scratchpadIds?: ScratchpadId[];
  /**
   * Tell the agent to move its work into a git worktree it creates itself
   * (`create_worktree` over MCP) before its first code change. Podium does
   * not create one, so the agent still starts in the project root.
   */
  worktree?: boolean;
  /**
   * Name to hand the agent for that worktree; blank/absent lets the agent
   * pick one. Ignored unless `worktree` is set.
   */
  worktreeName?: string;
  /**
   * CLI args for this spawn only; replaces the global Settings → Agents
   * default args (still merged with the project's `agents.extra_args`).
   */
  args?: string[];
}

/** One Podium-managed git worktree (`podium_core::WorktreeInfo`). */
export interface WorktreeInfo {
  /** The slugified directory/branch name (unique within the project). */
  name: string;
  /** Absolute path of the checkout, under `.podium/worktrees/`. */
  path: string;
  /** The branch checked out in it (normally `podium/<name>`). */
  branch: string;
  /** Whether a Podium-managed process is currently running in it. */
  inUse: boolean;
}

/**
 * Status of the built-in MCP server (`McpStatus` in `commands/mcp.rs`).
 * Deliberately token-free: the bearer token never crosses the IPC bridge.
 */
export interface McpStatus {
  running: boolean;
  /** Full endpoint URL (e.g. `http://127.0.0.1:49152/mcp`) when running. */
  url: string | null;
}

/**
 * One external MCP client Podium can register its stdio bridge with
 * (`McpClientInfo` in `commands/mcp.rs`).
 */
export interface McpClientInfo {
  /** Stable identifier (e.g. `"claude-code"`). */
  id: string;
  displayName: string;
  /**
   * Whether the client's CLI resolves on the login-shell PATH (the Claude
   * desktop app: whether the app is there).
   */
  cliAvailable: boolean;
  /** Whether the `podium` server entry is currently registered. */
  installed: boolean;
  /**
   * The registration command line (or config, for a client without a CLI),
   * for display / manual copy-paste.
   */
  installCommand: string;
  /**
   * The CLI command that lists registered servers, shown in the card hint
   * (e.g. `claude mcp list` / `auggie mcp list`); `null` for a client without
   * a CLI, which Podium registers in its config file.
   */
  checkCommand: string | null;
}

/**
 * One message on a `process_attach` channel (`TermEvent` in
 * `commands/process.rs`). `dataB64` is base64 of raw PTY bytes; `seq` is the
 * core scrollback sequence used to guard against snapshot/stream overlap.
 */
export type TermEvent =
  | { type: "snapshot"; seq: number; dataB64: string }
  | { type: "data"; seq: number; dataB64: string }
  | { type: "lagged" };

/**
 * The agent currently working on a to-do or scratchpad
 * (`podium_core::AssignedAgent`). Runtime-only on the Rust side (a process id
 * is per-run), so it is `null` after a restart until an agent is
 * (re)assigned. Shared by `TodoInfo` and `ScratchpadInfo`.
 */
export interface AssignedAgent {
  /** The agent process working on the item. */
  processId: ProcessId;
  /** The agent's display name, for showing without a process lookup. */
  name: string;
  /** The session's subtle UI colour (hex), so the item can be tinted to match
   * the agent that owns it; `null` once the agent exited. */
  color: string | null;
  /** Whether the agent is running. An exited agent keeps the link (a restart
   * picks the work back up) but no longer owns the item: another agent may
   * be put on it, which takes it over. */
  active: boolean;
}

/**
 * One issue/PR link pinned to the top of a to-do (`podium_core::TodoLink`).
 * Agents add these over MCP when they open a GitLab issue or MR/PR.
 */
export interface TodoLink {
  /** Stable id, so a link can be removed. */
  id: LinkId;
  /** Human-readable label (e.g. `"#42 Fix login"`). */
  label: string;
  /** The http(s) URL to open. */
  url: string;
  /** RFC 3339 timestamp. */
  createdAt: string;
}

/** One progress note on a to-do (`podium_core::TodoComment`). */
export interface TodoComment {
  /** Stable id, so a comment can be edited or removed. */
  id: CommentId;
  /** Who left the note (e.g. an agent's name). */
  author: string;
  /** Raw markdown source, rendered on display. */
  text: string;
  /** RFC 3339 timestamp. */
  createdAt: string;
  /** RFC 3339 timestamp of the last edit; `null` if never edited. */
  editedAt: string | null;
}

/**
 * One to-do item (`podium_core::TodoInfo`). To-dos are keyed by project
 * root on the Rust side, so they survive app restarts. Agents keep the
 * description current and append comments over MCP as they work.
 */
export interface TodoInfo {
  id: TodoId;
  projectId: ProjectId;
  text: string;
  /** Longer detail, kept current by agents; `null` when unset. */
  description: string | null;
  done: boolean;
  /** RFC 3339 creation timestamp. */
  createdAt: string;
  /** RFC 3339 completion timestamp; `null` while open. */
  doneAt: string | null;
  /** Whether the to-do is archived (hidden from the main list). */
  archived: boolean;
  /** RFC 3339 timestamp of when it was archived; `null` while active. */
  archivedAt: string | null;
  /** Issue/PR links pinned to the top of the to-do, oldest first. */
  links: TodoLink[];
  /** Progress notes, oldest first. */
  comments: TodoComment[];
  /** The agent currently working on this to-do, or `null` if unassigned. */
  assignedAgent: AssignedAgent | null;
}

/**
 * One scratchpad (`podium_core::ScratchpadInfo`). Scratchpads are keyed by
 * project root on the Rust side, so they survive app restarts.
 */
export interface ScratchpadInfo {
  id: ScratchpadId;
  projectId: ProjectId;
  title: string;
  content: string;
  /** Whether the scratchpad is archived (hidden from the main list). */
  archived: boolean;
  /** RFC 3339 timestamp of when it was archived; `null` while active. */
  archivedAt: string | null;
  /** RFC 3339 creation timestamp. */
  createdAt: string;
  /** RFC 3339 timestamp of the last edit. */
  updatedAt: string;
  /** Who last touched the content: `"User"` or an agent name. */
  updatedBy: string;
  /** Increments on every content update, starting at 1. */
  version: number;
  /** Free-text tags, addable by the user and by agents over MCP. */
  tags: string[];
  /** The agent currently working on this scratchpad, or `null` if unassigned. */
  assignedAgent: AssignedAgent | null;
}

/**
 * One item from the personal assistant's output stream
 * (`podium_core::AssistantEvent`), delivered as the `assistant:event`
 * payload. Tagged by `type`, camelCase like every other wire shape.
 */
export type AssistantEvent =
  /** The session is up; `sessionId` is Claude's own id for it. */
  | { type: "started"; sessionId: string }
  /** A chunk of assistant prose (markdown). */
  | { type: "message"; text: string }
  /** The assistant invoked a tool — name only, never its arguments. */
  | { type: "tool"; name: string }
  /** A tool call came back as an error, so no action fails silently. */
  | { type: "toolFailed"; message: string }
  /** Podium nudged the assistant itself (an agent finished, to-dos linger, …). */
  | { type: "notice"; text: string }
  /** A message from an external app (over MCP) just became the running turn. */
  | { type: "externalMessage"; text: string }
  /** A tool call the autonomy gate held back: it needs the user's decision. */
  | { type: "proposal"; id: string; tool: string; summary: string }
  /** That decision landed; `error` is set when the confirmed action failed. */
  | {
      type: "proposalResolved";
      id: string;
      approved: boolean;
      error: string | null;
    }
  /** The turn finished; `error` is set when it ended badly. */
  | { type: "turnEnd"; error: string | null }
  /** The session ended; the next message starts a fresh one. */
  | { type: "exited" }
  /**
   * The pending-input queue changed (queued, delivered, edited, removed,
   * dropped by the cap, or emptied when the session ended). Carries the
   * whole queue, oldest first — a snapshot, not a delta.
   */
  | { type: "queueChanged"; items: QueuedMessage[] }
  /**
   * A plain notice for the *user* — not routed to the assistant, unlike
   * `"notice"` above — e.g. a queued message was dropped by the cap, a turn
   * was interrupted, or messages were left undelivered when the session
   * ended.
   */
  | { type: "queueNotice"; text: string }
  /**
   * A user message that was waiting in the queue was just delivered as its
   * own turn. Unlike the very first, immediately-delivered message (shown by
   * the sender itself), nothing else announces this one starting, so the UI
   * promotes its waiting row into the ordinary log.
   */
  | { type: "queueItemDelivered"; text: string; replyTo: string | null }
  /**
   * The Responses list changed (an item added, superseded, ticked or
   * replied to). Carries the whole list, newest first — a snapshot.
   */
  | { type: "responsesChanged"; items: ResponseItem[] }
  /**
   * The assistant's sub-agents changed (spawned, started, ended, dropped
   * off). Carries the whole list, oldest first — a snapshot.
   */
  | { type: "subagentsChanged"; subagents: SubagentInfo[] }
  /** The Slack/Teams sweep started or finished; drives the bot, not the chat. */
  | { type: "sweeping"; active: boolean };

/**
 * Whether a queued item can be edited or withdrawn before delivery. Only a
 * user message or one from an external app can; a nudge, a poll or a proposal-outcome notice is Podium's
 * own text, delivered verbatim once its turn comes
 * (`podium_core::assistant::PendingKind`).
 */
export type PendingKind = "user" | "external" | "nudge" | "poll" | "notice";

/**
 * One attachment riding along with a chat turn
 * (`podium_core::assistant::Attachment`). An image always travels inline as
 * base64 (a path is read from disk on the backend first when there is one,
 * e.g. a drop or a picker selection); anything else is an absolute path for
 * the assistant's own Read tool, or — with no file on disk, e.g. a clipboard
 * paste — inline text.
 */
export type Attachment =
  | { kind: "image"; name: string; mediaType: string; data: string }
  | { kind: "path"; path: string }
  | { kind: "text"; name: string; text: string };

/**
 * Lightweight summary of one attachment on a queued message — never the
 * image bytes themselves, since the frontend already holds those
 * (`podium_core::assistant::AttachmentInfo`).
 */
export interface AttachmentInfo {
  kind: "image" | "path" | "text";
  name: string;
}

/**
 * One turn waiting for the assistant's session to become free
 * (`podium_core::assistant::QueuedMessage`).
 */
export interface QueuedMessage {
  id: string;
  kind: PendingKind;
  text: string;
  attachments: AttachmentInfo[];
  /** The Responses item label this message answers, if it is a reply. */
  replyTo: string | null;
}

/** Who spoke in one stored chat row (`podium_core::TranscriptRole`). */
export type TranscriptRole =
  | "user"
  | "assistant"
  | "tool"
  | "notice"
  /** An action that came back as an error; `text` is the error. */
  | "toolFailed"
  | "nudge"
  /** A reply to a Responses item; `text` is `"<label>\n<reply text>"`. */
  | "reply"
  /** A message sent through an external app connected over MCP. */
  | "external";

/** Whether a Responses item wants the user (`podium_core::ResponseKind`). */
export type ResponseKind = "needsYou" | "fyi";

/** Where a Responses item stands (`podium_core::ResponseState`). */
export type ResponseState = "open" | "parked" | "dismissed";

/** Why a Responses item is listed (`podium_core::ResponseReason`). */
export type ResponseReason =
  "question" | "crashed" | "review" | "message" | "other";

/**
 * One item in the assistant's Responses list (`podium_core::ResponseItem`):
 * the essential point of an agent update, filed by the assistant itself.
 * Names are resolved when the item is added, so they outlive the agent.
 */
export interface ResponseItem {
  id: string;
  kind: ResponseKind;
  text: string;
  /** Project display name. */
  project: string | null;
  /** Agent session name. */
  agent: string | null;
  /** The agent's session colour. */
  agentColor: string | null;
  /** To-do text, truncated. */
  todo: string | null;
  /** Free label when there is no agent/project, e.g. "Slack". */
  source: string | null;
  processId: ProcessId | null;
  todoId: TodoId | null;
  /** RFC 3339 timestamp. */
  createdAt: string;
  /**
   * Identity: `agent:<processId>`, `msg:<slack|teams>:<conversation>:<thread>`,
   * or for assistant-filed items `process:<id>`, `todo:<id>`, `item:<id>`.
   */
  key: string;
  /** What "it changed" means for this key; may be empty. */
  fingerprint: string;
  /** Never `dismissed` on the list the UI gets. */
  state: ResponseState;
  reason: ResponseReason;
  /** Slack/Teams author; `source` is the place. */
  sender: string | null;
  /**
   * The non-empty parts of agent, project, to-do and source joined with
   * " · " (`ResponseItem::label`) — the name a reply carries to the session.
   */
  label: string;
}

/**
 * One persisted chat row (`podium_core::TranscriptEntry`), replayed into the
 * assistant panel on startup. Proposals are runtime-only, so they never
 * appear here.
 */
export interface TranscriptEntry {
  role: TranscriptRole;
  text: string;
  /** RFC 3339 timestamp. */
  at: string;
}

/**
 * How much the assistant may do without asking (`podium_core::AutonomyMode`).
 * Kebab-case on the wire, like `RestartPolicy` / `MergeMode`.
 */
export type AutonomyMode = "full" | "confirm-destructive" | "propose-all";

/** One rule of the user's (`podium_core::rules`). */
export interface Rule {
  id: string;
  /** One line. */
  text: string;
  on: boolean;
  /** Where it counts; absent = everywhere. */
  project?: { root: string; name: string };
  /** Added or changed by the user. */
  own: boolean;
  createdAt: string;
}

export interface Rules {
  rules: Rule[];
  /** A file that could not be read. */
  problem?: string;
}

/** One channel, chat or person the sweep is limited to. */
export interface SweepScopeEntry {
  /** A name or a source-side id, as typed. */
  id: string;
  /** Optional human-readable name next to the id. */
  label?: string;
  /** `false` keeps the entry listed but not looked at; absent = on. */
  enabled?: boolean;
}

/**
 * The only things the polling sweep reads
 * (`podium_core::assistant::SweepScope`). An empty list, or one with every
 * entry off, means that kind is not swept.
 */
export interface SweepScope {
  slackChannels: SweepScopeEntry[];
  /** Direct messages with these people. */
  slackPeople: SweepScopeEntry[];
  /** Teams chats or people. */
  teams: SweepScopeEntry[];
}

/**
 * Settings for the assistant's proactive external-source polling sweep
 * (`podium_core::assistant::AssistantPolling`). `intervalMinutes` is how often
 * the sweep runs; `0` turns it off. Nothing listed in `scope`: no sweep.
 */
export interface PollingSettings {
  intervalMinutes: number;
  scope: SweepScope;
}

/** A colleague whose requests start without the user. */
export interface Colleague {
  source: string;
  id: string;
  /** What they called themselves; anyone can call themselves anything. */
  name: string;
  /** Where they wrote when the user trusted them. */
  conversation: string;
  /** Whether answers go to them by themselves. */
  autoAnswer: boolean;
}

/** Someone who wrote before and is not trusted, by the job they asked for. */
export interface KnownColleague {
  job: string;
  source: string;
  /** Their id there, and where they wrote: only for showing. */
  id: string;
  conversation: string;
  name: string;
  title: string;
}

/** The Colleagues list in Settings (`podium_core::Colleagues`). */
export interface Colleagues {
  trusted: Colleague[];
  known: KnownColleague[];
  /** What they read when an agent starts; empty for nothing. */
  onItText: string;
}

/** Structured error every IPC command can reject with (`IpcError`). */
export interface IpcError {
  /** Human-readable, sanitized description. */
  message: string;
  /** Stable machine-readable category, e.g. `"processNotFound"`. */
  kind: string;
}

/** Payload of the `process:added` / `process:removed` events. */
export interface ProcessRefEvent {
  projectId: ProjectId;
  processId: ProcessId;
}

/** Payload of the `process:status` event. */
export interface ProcessStatusEvent extends ProcessRefEvent {
  status: ProcessStatus;
}

/** Payload of the `project:opened` / `project:updated` / `project:closed` events. */
export interface ProjectRefEvent {
  projectId: ProjectId;
}
