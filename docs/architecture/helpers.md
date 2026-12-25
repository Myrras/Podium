# Helpers

A helper is the agent of a [job](jobs.md) without a project, in the
[Office](jobs.md#office) (the Front office on the Floor). The code calls it a
sub-agent (`subagent.rs`, `Orchestrator::start_subagent`). It is an ordinary
interactive PTY Claude Code process in a scope of Podium's own, and it reports and
asks with the [job tools](jobs.md#agent-tools) like any agent on a job.

## Scope

The scope (`AssistantScope`, `Orchestrator::set_assistant_workspace`, called
from `setup`) is a Podium-internal project rooted at
`{app_data_dir}/assistant-workspace`. It is deliberately kept **out of
`Inner.projects`**, so every project call (close, rename, sections, to-dos,
scratchpads, worktrees, Git board, `spawn_agent`, `add_process`, session
memory) answers `ProjectNotFound` for it, and `open_project` refuses that
folder (root compared canonical). It runs on the assistant's backend
(`platform::wsl()`). A helper cannot start until the scope is set and
while there is no MCP server (the result only comes back over MCP).

## Kinds and launch

`subagent::launch_args` runs after the user's default args so the restrictions
win. The flags and the CLI's `Task`→`Agent` alias were checked against Claude Code
2.1.301.

On a colleague's job a helper only reads, with stricter args and settings than
a lookup's and a folder of its own: see [Who asks](jobs.md#who-asks). On any
other job a `full` one also gets the rules on pushes, merges and tags.

All kinds load **only the user's own settings** (`--setting-sources user`):
no project or local settings files (hooks, permissions), no project/local
`CLAUDE.md` or `.claude/rules` (the CLI's walk up the parent dirs included) and
no settings-based approval of a project `.mcp.json`.

| Kind | Permissions | Podium tools | Disallowed |
| ---- | ----------- | ------------ | ---------- |
| `lookup` | `--permission-mode bypassPermissions` (it runs in the background, a prompt for a read would only block it) | The **lookup route** (see [Built-in MCP server](mcp-server.md#routes)) | `--disallowedTools` Bash, Edit, MultiEdit, Write, NotebookEdit, SendMessage, Agent, Task, AskUserQuestion, plus `mcp__podium__<tool>` for every tool not on the lookup route |
| `routine` | As `lookup` | As `lookup` | As `lookup` |
| `full` | The normal permission prompts | The agents' route | `--disallowedTools SendMessage,Agent,Task,AskUserQuestion` |

A `routine` helper [proposes a routine](routines.md#asking-for-one): a lookup on a
better model, with an identity prompt of its own.

For `lookup`, the `mcp__podium__<tool>` list is generated from the router
(`PodiumTools::all_tool_names` minus `unprompted_podium_tools()`). It is a second
layer under the route, so a tool added later is refused until classified
read-only. Its `--settings` also deny `Read(//{app_data_dir}/mcp/**)` (the
CLI's absolute-path rule spelling, `agent::absolute_path_rule`; Read rules
cover Grep/Glob, and the shell is denied): the token files and every caller
key.

For `full`, the CLI's own question dialog would sit in a terminal nobody
watches, so questions go on the job with `job_ask`. A permission prompt shows on
the job too ([Lifecycle](jobs.md#lifecycle)).

All kinds' `--settings` allow the read-only Podium tools, the job tools and the
routine tools unprompted. The identity prompt says that there is no project, to hand in the
result with `job_done`, and to ask with `job_ask` only for a decision that changes
the outcome.

> **A `--settings` in the user's own default args** (Settings → Agents)
> replaces Podium's for helpers too (`has_flag`, as for agents). Then a
> lookup shows Claude Code's one-time bypass-mode warning in its terminal (no
> `skipDangerousModePermissionPrompt`) and has no deny rule on the MCP dir, and
> a full one asks before it uses a job tool (no allow rules). The flags in
> `launch_args` still apply.

## Model and lean start

`launch_args(kind, args, user_default_args)`. Without a `--model` in the
line so far the user's default-args `--model` is carried over, else the kind's
`SubagentKind::default_model`: `haiku` for a lookup, `sonnet` for the others —
never the user's settings-file model.

It starts with as little as the CLI allows: `--strict-mcp-config` (only Podium's
server: none of the user's own MCP servers or their tool names),
`--disable-slash-commands` (no skill/command listing) and `--tools`
`SubagentKind::cli_tools` (lookup Read, Grep, Glob, WebFetch, WebSearch; full also
Bash, Edit, Write; both keep `ToolSearch`, without which the CLI sends every
Podium tool schema up front). `subagent_session_settings` adds
`disableAllHooks` (plugin `SessionStart` injections, the user's `PreToolUse`
hooks), `autoMemoryEnabled: false` and `claudeMdExcludes` (`**/CLAUDE.md`,
`**/CLAUDE.local.md`, `**/.claude/rules/**`; imports go with an excluded file).
The user's settings still load (`--setting-sources user`), so their permission
rules apply. Not used: `--bare`
(no OAuth/keychain: API-key auth only), `--safe-mode` (also drops the
`--mcp-config` server) and `--setting-sources ""` (same size, but loses the
user's permission rules). A user `--settings` in the default args drops these
three settings with Podium's. Measured on Claude Code 2.1.311, Haiku,
headless, first request of a trivial task: lookup 28.5k → 7.5k tokens, full
29.4k → 10.0k.

## Shared workspace

All helpers run in the one `{app_data_dir}/assistant-workspace`. Before
every start (`Hub::scrub_workspace` → `subagent::scrub_workspace`) Podium
removes what an earlier helper may have left at its root that would shape
the next session: `.claude/`, `.mcp.json`, `CLAUDE.md`, `CLAUDE.local.md` (a
symlink is removed, never followed).

Only a helper can have put them there. `--setting-sources user` already
ignores all but `.mcp.json` (approved anyway when the user's settings carry
`enableAllProjectMcpServers`), so the scrub is the second layer. One folder for
all of them keeps the folder trust (see [Folder trust](#folder-trust)) to one
entry.

## Cap and phases

`SubagentBook` is pure bookkeeping. At most `MAX_RUNNING_SUBAGENTS` = 4 run.
Further ones are `queued` (a `notStarted` row, never refused) and start
oldest-first as slots free. A newcomer never jumps the queue. Admission
happens under the same lock as the row insert.

| Phase | Meaning |
| ----- | ------- |
| `queued` | Waiting for a slot |
| `running` | Holds a slot |
| `done` | Ended: handed in its result |
| `failed` | Ended: exit without one |
| `stopped` | Ended: exit Podium caused |

An ended phase frees the slot and sticks (a stop after a result stays `done`).

Ended rows linger 5 min (`SubagentConfig::linger`, held by the book) and are
then removed with their process. A driver task (`run_subagent_driver`, started
lazily on the first spawn, weak reference) acts on exits handed over by the
exit handler and sweeps on a 10 s tick (also reconciles a missed exit),
publishing the snapshot without them by itself.

The linger counts on **either clock** (`SubagentBook::expired`): `Instant`
stops during a macOS sleep, so a row ended before the lid closed would
otherwise stay up to five awake minutes after the wake. The wall clock alone
could be set back. Each `SubagentInfo` carries `expiresAt` (`endedAt` +
linger), and the frontend lets a row go at that moment on its own (see
[Terminal and activity](terminal-and-activity.md#helpers)), since a snapshot can reach
a webview late. Timings and the adapter are injectable (`SubagentConfig`).

## Ending

`job_done` moves it to `done`:

- The result goes to the job; the row keeps up to 16 KiB of it, a memory cap only.
- The session is stopped after a 5 s grace so the tool call can finish.
- A second one changes nothing here.

An exit without a result is `failed`, and an exit Podium caused is `stopped`; what
the job makes of either is in [Office](jobs.md#office). A queued one handed a slot
by `fill_slots` is started outside the lock. A stop landing in between ends it
(`subagent_unstarted`), and `do_start` re-checks the phase under the lock and
refuses an ended one, so no untracked process is left. One that cannot start is
`failed` with the error. In both cases the watch has the job
[say so](jobs.md#lifecycle).

The user stops one like any other agent, with IPC `process_stop`
([who stopped it](jobs.md#who-stops-and-starts-an-agent)). A queued one stopped is
cancelled and never runs. Turning the assistant off stops none.

## Folder trust

Podium pre-accepts Claude Code's folder-trust dialog for the workspace
(`agent::folder_trust`), so no helper sits on it.

### What Claude Code records

Claude Code records an accepted dialog in its global config file,
`$CLAUDE_CONFIG_DIR/.claude.json`, else `~/.claude.json`
(`.claude-custom-oauth.json` with `CLAUDE_CODE_CUSTOM_OAUTH_URL`; read from
Podium's own environment, like `claude_config_dir`), as
`projects["<abs path>"].hasTrustDialogAccepted = true`. It is keyed on the
session's physical cwd (`/` separators on Windows) and checked up the parent
dirs to a git root (Claude Code 2.1.301; verified by starting the CLI on a PTY
with a temp `CLAUDE_CONFIG_DIR`).

### When Podium writes it

`src-tauri` hands the path in (`Orchestrator::set_claude_config`, before
`set_assistant_workspace`; unset, as in every test, nothing is touched).
`set_assistant_workspace` writes it once and `Hub::scrub_workspace` checks
again before every start, for a key that went missing.

### How it writes

`ensure_trusted` is a read-modify-write of that one key for the canonical
workspace path:

1. A lock-free read first (key already true → nothing written).
2. Under the CLI's own lock (the `<file>.lock` directory proper-lockfile makes;
   tried 5 × 40 ms, never taken over), a re-read.
3. The key set (`projects` and the entry created when missing).
4. An atomic replace (temp file beside the real one, a symlinked config keeps
   its link, with its permissions, then a rename).

serde_json's `preserve_order` + `float_roundtrip` and the CLI's own layout
(two-space indent, the original's trailing newline or none) write every other
key back byte for byte.

### When it does nothing

The file is never created: a missing file means the CLI never ran with that
config (or Podium resolved another one), and the CLI restores a missing config
from its backups, which a file holding only Podium's key would pre-empt. A
missing file, malformed JSON, an unexpected shape, a held lock or a failed
write leaves the file alone and logs a warn without content. A start never
fails on it. **WSL-backend mode** skips it (the CLI's config is inside the
distro). There, and whenever the write did not happen, the fallback detection
below still applies.

### Fallback detection

For `trust_window` (30 s) after a start Podium watches its output
(`shows_trust_prompt`: header, "Yes, I trust this folder" and "No, exit", no
permission prompt, session not yet started) and reports it like a prompt seen
on screen (`report_agent_waiting`), so it shows on its job. Podium
never answers it: the dialog focuses "No, exit" and ignores an early keypress,
an Enter would end the session. The user answers it once, in the terminal.

## Visibility

`ProcessInfo.subagent` (`SubagentMeta { kind, task, phase, endedAt? }`) is set
by `process_info_in`/`process_info`.

- `process_list` / `list_processes` never return them (`assistant_subagents_list`
  does, oldest first, as `SubagentInfo`).
- `process:added/updated/status/removed` events still fire for them with the
  internal project id.
- `process_attach`/`process_write`/`get_process_*` work on their ids.
- `start_process`/`restart_process`/`remove_process`/`respawn_agent` are
  refused (Podium starts a queued one and removes ended ones itself).
- Every change publishes a full `subagentsChanged` snapshot (never recorded).
- The quit guard (`has_active_agents_or_terminals`) counts queued and running
  ones, and `shutdown()` stops them.
