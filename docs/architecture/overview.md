# Overview

A Cargo **workspace**. `podium-core` holds all orchestration/PTY/MCP logic and
has **zero Tauri dependency** (plain-`cargo test`-able). `src-tauri` is a thin
IPC adapter. `src/` is the React app (presentation only).

## Layout

```
podium/
├─ Cargo.toml                  # [workspace]; [workspace.package] version is the source of truth
├─ justfile                    # dev/build/check/test-core/test-integration/format/version recipes; imports shared common.just
├─ .github/workflows/          # thin callers of Myrras/rust-base@v2 (ci, pr-checks, build, integration)
├─ crates/podium-core/src/
│  ├─ orchestrator.rs          # Orchestrator — THE public entry point (all mutation goes through it)
│  ├─ orchestrator/            # its job methods: jobs.rs, dispatch.rs (gives a job its agent), office.rs (agents of jobs without a project), delivery.rs (types messages), lifecycle.rs (keeps the agent on its job), overlap.rs (agents in the same files, job_list / job_handover), intake.rs (Slack/Teams messages become jobs), trust.rs (whose requests start by themselves), outbox.rs (writes back to a colleague), routines.rs (runs of routines), chosen_tools.rs (jobs with chosen tools)
│  ├─ project.rs               # project open/reload, cwd resolution (traversal-guarded)
│  ├─ config.rs                # podium.yml serde types (deny_unknown_fields)
│  ├─ process/                 # ProcessKind/Status/Spec, pty.rs (engine), scrollback.rs, supervisor.rs
│  ├─ agent/                   # AgentAdapter trait + claude.rs (ClaudeCodeAdapter) + auggie.rs (AuggieAdapter), McpConnectInfo, settings.rs (agents.json), session_memory.rs, cleanup.rs (exited-agent sweep), folder_trust.rs (pre-accepted trust for the assistant workspace)
│  ├─ mcp/                     # built-in MCP server (mod.rs) + the 37 tools (tools.rs, job_tools.rs for the job ones, routine_tools.rs for the routine ones) + stdio bridge (bridge.rs) + CLI subcommands (cli.rs)
│  ├─ assistant.rs             # the assistant's settings (AssistantSettings), its events and the prompt of the routine check
│  ├─ subagent.rs              # helpers, the agents of jobs without a project: kinds, phases, cap + queue (SubagentBook), launch restrictions
│  ├─ jobs.rs                  # jobs: every request with its thread (Job + persistent JobStore)
│  ├─ routines.rs              # routines: fields, when the next run is due, routines.json
│  ├─ router.rs                # the dispatcher's one model call: which project a new job belongs to, and which rules apply
│  ├─ rules.rs                 # the user's rules (RuleStore → rules.json), converted once from assistant-memory.md
│  ├─ proactivity.rs           # the timer of the routine check, and which agents wait for the user
│  ├─ sweep.rs                 # the external sweep's own headless Haiku session (Slack/Teams routine check); what it finds goes to orchestrator/intake.rs
│  ├─ gate.rs                  # what the CLI sessions of sweep.rs and orchestrator/outbox.rs may do with the user's MCP servers
│  ├─ trust.rs                 # trusted colleagues, and what goes out to them by itself
│  ├─ issues.rs                # the Git board: issues + PRs/MRs of a project's origin repo in Kanban columns (GitHub via `gh`, temporarily self-hosted GitLab)
│  ├─ boards.rs                # persistent Git-board cache (BoardStore → boards.json, CachedBoard)
│  ├─ worktree.rs              # Podium-managed git worktrees (create/list/remove under .podium/worktrees/)
│  ├─ platform.rs              # the OS gap: login shell, quoting, probe, git command, WSL-backend switch
│  ├─ platform/wsl_path.rs     # pure Windows <-> WSL path translation
│  ├─ backend_settings.rs      # backend.json (WSL distro + native-drive opt-in), read once at startup
│  ├─ todo.rs                  # per-project to-dos (TodoInfo + persistent TodoStore)
│  ├─ events.rs                # PodiumEvent + broadcast EventBus
│  ├─ ids.rs                   # ProjectId / ProcessId / TodoId / JobId / … (UUID newtypes)
│  └─ error.rs                 # CoreError (messages are Podium-owned text, never output/secrets)
├─ src-tauri/src/
│  ├─ lib.rs                   # Tauri builder, plugins, MCP startup, command registration, shutdown
│  ├─ state.rs                 # AppState: Arc<Orchestrator> + McpServer handle
│  ├─ events.rs                # PodiumEvent → global Tauri events ("process:status", …)
│  ├─ error.rs                 # IpcError { kind, message } ← CoreError
│  └─ commands/{project,recents,workspace,process,agent,assistant,backend,jobs,mcp,routines,todo}.rs
└─ src/                        # React + Vite frontend
   ├─ components/              # Sidebar, ProcessRow, TodoSubsection, TerminalPane/View, StatusDot, modals, …
   │  ├─ jobs/                 # job list, card, thread, composer and question (assistant panel)
   │  ├─ routines/             # the routines screen: list, form, tool picker, summary
   │  └─ floor/                # Floor mode: map, rooms, desks with their jobs and the lines between them, front desk with its tray and paper flight
   ├─ state/                   # Zustand stores (project, process, todo, job, routine, layout, settings, theme, toast)
   ├─ lib/                     # terminalRegistry, termProtocol, useAgentActivity, jobs (grouping, who asked), motion, …
   └─ ipc/                     # typed command wrappers + event listeners + hand-written types
```

## Lineage

Podium is architecturally patterned after an earlier desktop app by the same
author: the same Cargo workspace shape (a `*-core` crate with zero Tauri
dependency, a thin `src-tauri` IPC layer, a presentation-only React frontend),
the same `justfile`/version-sync conventions and a mirrored `CLAUDE.md`
structure. That sibling app is a private repo; this is background only, nothing
depends on access to it.
