# Processes and agents

How Podium runs, supervises and restores processes and agent CLIs. The code
lives in `podium-core`: `process/` (PTY engine, supervisor), `agent/` (adapters,
session memory) and `orchestrator.rs`.

## Processes

Processes are shell command lines run via `$SHELL -lic` (login + interactive,
so both `.zprofile`/`.bash_profile` and `.zshrc`/`.bashrc` PATH/env edits are
honoured) in their own PTY + process group. Stop = SIGTERM to the group,
SIGKILL after a grace period. A user stop is never counted as a crash.

## Supervision

Supervision lives in `process/supervisor.rs`. `RestartPolicy` is `never` /
`on-crash` / `always`.

| Rule            | Value                                                  |
| --------------- | ------------------------------------------------------ |
| Backoff         | exponential, 500ms → 30s (doubling)                    |
| Circuit breaker | 5 restarts per rolling 60s                             |
| Backoff reset   | after 60s of stable running                            |
| Manual start    | fully resets both                                      |

Timings are injectable (`SupervisorConfig`) so tests run in milliseconds.

## Agent adapters

The `AgentAdapter` trait (`agent/mod.rs`) turns an `AgentLaunchCtx` (project
root and its backend, prompt, MCP connect info, config `extra_args`) into a
`LaunchPlan { command, env }`. Availability is probed via the login shell
(`command -v`) of the backend the agent would run on. The probe is cached once
per backend per run, and `adapters_list` takes the project, so nvm/homebrew
PATH edits are honoured.

Adding an agent CLI = new module + registry entry; no IPC or frontend change.
Max **8 active agents per project** (recursion guard — agents can spawn agents
over MCP).

### Agent hooks

`activity/hooks.rs` adds six Claude Code command hooks (`SessionStart`,
`SubagentStart`, `SubagentStop`, `Stop`, `PostToolUse` on `Bash`,
`UserPromptSubmit`) to the
`--settings` Podium already passes, to count running sub-agents of the CLI and background
shells. Every payload's `transcript_path` also names the Claude config dir the
agent really uses (`Store::config_dir`). Each hook
writes one event file (`<secs>-<pid>.json`, temp name then rename) into
`<mcp config dir>/hooks/<process id>/` (dir 0700, files 0600). `Store::counts`
drains and deletes them on every activity poll. `PostToolUse` saves only a
payload that starts a background shell (`"backgroundTaskId"`).

`SessionStart` and `UserPromptSubmit` also answer with
`hookSpecificOutput.sessionTitle` read from `title` in that dir (a JSON
string, `hooks::set_title`): the Claude session title. Podium writes it on every start and on `rename_process`, as
`podium-<tag> <name>`, so `/resume` shows Podium's name. Claude Code applies
`sessionTitle` only from those two events (not `PostToolUse` or `Stop`), so a
rename lands at the agent's next prompt; at launch `SessionStart` overrides
the bare `-n podium-<tag>`. `UserPromptSubmit` saves no event: its payload is
the prompt.

An agent whose turn ended while a background shell still runs reads Working,
not Idle.

Injected only on native Unix. Off when the user passes their own `--settings`,
for a [helper](helpers.md), on Windows and for the WSL backend; those agents have no
counts.

Cleanup: an agent missing from 60 poll rounds in a row (stopped or removed)
loses its state and directory. Rounds, not time, so a paused UI sweeps
nothing. Counts are reset when an agent starts, so a restart starts from zero
and its hook recreates the directory. The
per-start wipe of the mcp config dir clears the rest.

### Pushes

An agent's push or PR/MR asks for permission like any command, unless the user's
own Claude Code rules allow it. `PUSH_DENY_RULES` (`agent/mod.rs`, in every Claude
Code agent's `--settings`; deny beats allow) block what must never go out that way:

- force, `+refspec`, delete, mirror/prune/all, `--receive-pack`/`--exec`,
  submodules, push options, `--no-verify`, tag pushes
- URL/`@` destinations, main/master as the destination
- any quoting, `$`/backtick/brace expansion or a literal `*` (glob refspec) in
  a push
- a push or a PR/MR fed through `xargs`, another repository for a PR/MR, and
  every way to read a local file into one (`--body-file`, `--attach`, …)

They match the command's text only, so these slip past (see the code comment):
`git -C … push`, aliases, some flag clusters, an scp-style `host:path` without a
user, an explicit push to another branch, an implicit push of a checked-out main.
The CLI's own prompt is the backstop. The test's matcher mirrors CLI 2.1.292:
re-check it on a CLI upgrade. With the user's own `--settings` none of this
applies, except on a [job](jobs.md#who-asks).

### Session colour

An agent keeps its session colour for its whole life: after exit and across
restarts. An exited agent reserves nothing: a new agent picks among colours
held by live agents only, so it may share one with a stopped agent.

## Agent session memory

Session memory (`agent/session_memory.rs`, setting `remember_sessions` in
`agents.json`, default off) builds on _Restart resumes the session_ (see
[To-dos](todos.md#restart-resumes-the-session)). It persists in
`session_memory.json` in the app data dir, keyed by project root.

The restore's transcript check searches every Claude config dir (`claude_config_dirs`): `$CLAUDE_CONFIG_DIR`, `~/.claude`, and each `~/.claude-*` with a `projects/` dir and a `.claude.json` file (a plain copy of `~/.claude` has none), since the GUI process lacks a shell-only `CLAUDE_CONFIG_DIR`. A missing transcript is logged (`warn`) and the entry skipped.

### Capture at shutdown

`Orchestrator::shutdown()` is the only place a session is captured. Each
agent in the list with an `AgentSession` is remembered, whatever its status
(running, stopped, exited or crashed), under that session's
**current id** — the Podium-assigned `--session-id`, or the one its last
restart moved it to. An entry holds:

- its name,
- the to-dos/scratchpads it owns,
- its per-spawn `args_override`,
- its `worktree`/`worktree_name` request (`ManagedProcess.spawn_*`, so the
  restored identity prompt matches).

Entries are in spawn order (`ManagedProcess.seq`, a per-run insertion counter a
restart keeps) so a restore keeps the sidebar order, all in one write. Before
that, each id follows a `/clear` (see
[Restart resumes the session](todos.md#restart-resumes-the-session)). That
read happens outside the lock and within 200 ms, and no process starts on that
exit path.

An agent without an `AgentSession` is **not** remembered: Auggie (no session
flags), and an agent whose own `extra_args` pick the session (`--resume`,
`--continue`, …) — a restore would put Podium's `--resume` next to the user's
flag.

### Restore on open

The next `open_project` on that root, with the setting on, restores the
entries one at a time, oldest first. `front` peeks at the oldest, and only once
its outcome is known — restored, or skipped — does `remove` drop exactly that
entry (matched on the whole entry, so a fresh capture of the same session
survives) in one write. A failed save is logged and never cancels the restore.
An app that exits part-way (a quit, a crash) therefore still has the entry in
flight and the rest next time, and `remember_all` dedupes on the session id, so
a leftover cannot turn into a duplicate.

Each entry is respawned through the restart path. `spawn_agent_inner` with
`AgentSpawn.resume_session_id` sets the new process's `AgentSession.id` to the
remembered id and hands `restart_launch(…, stored = true)` — the `--resume`
line, no prompt — to `do_start`. A resume that crashes within
`RESUME_FAILURE_WINDOW` (5 s; `SupervisorConfig::resume_failure_window`)
gets `resume_failed` and its next start is fresh, exactly as for a restart.

An entry is skipped before that when:

- it is older than 14 days (`session_memory::MAX_AGE`, for a project that kept
  failing to open),
- it is not a hyphenated UUID (the file is user-writable and the id lands
  unquoted on the shell line), or
- `AgentAdapter::session_exists` (disk, or the WSL distro's login shell —
  `Orchestrator::session_stored`, shared with `start_process`) no longer finds
  it.

The last case matters because a pruned session would only come back as a fresh
agent without context or prompt.

### Worktrees and to-dos on restore

A `worktree` request whose named worktree already exists under
`.podium/worktrees/` (`worktree::exists`) is dropped, and so is the "suggest
worktree" offer (`AgentSpawn.suggest_worktree = false`), so the agent neither
makes a `-2` copy nor asks about one. `exists` matches the slug only: a
worktree `create` de-duplicated to `<slug>-2`, or another agent's under the
same slug, is taken as is. An unnamed request cannot be matched and is passed
on.

After the spawn the agent is re-assigned the to-dos/scratchpads that still
exist, are not done/archived and no live agent claimed. They are re-assigned,
not handed over: a composed prompt would land in the resumed conversation as a
new message.

### Shutdown flag

`shutdown()` sets `Inner.shutting_down` first, under the lock. From then on
`spawn_agent_inner` (before it inserts a row) and `do_start` refuse with
`CoreError::ShuttingDown` under that same lock, so nothing — a restore in
flight, a supervised restart — launches after the stop sweep. A start refused
after the insert removes its row again, so no never-started row is left.

The restore loop stops at the flag. A spawn refused with `ShuttingDown`,
`ProjectNotFound` or `AgentLimitReached` stops it too, leaving that entry and
the rest on the list for the next open. With the setting off, opening a project
drops its list (`clear`), and turning the setting off clears every root. The
MCP server is started synchronously in `setup` so a restored agent never spawns
before the MCP connect info (its `--mcp-config`, `-n` and identity) is set.

## Windows ConPTY

Process-group stop is Unix-only; Windows terminates the ConPTY child directly.
The PTY reader answers ConPTY's startup `ESC[6n` cursor query itself and strips
it from the output, since ConPTY holds the child until it is answered and
xterm.js only exists once a terminal is opened — see `CursorHandshake` in
`process/pty.rs`.
