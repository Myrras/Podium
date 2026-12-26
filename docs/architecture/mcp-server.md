# Built-in MCP server

The built-in MCP server (`mcp/`) is how agents inspect and orchestrate what
Podium manages. It is rmcp streamable-HTTP nested in axum on `127.0.0.1:0`
(ephemeral port) behind a **per-run bearer token**.

## Tools

37 tools on the agents' route, 13 on the lookup route (see [Routes](#routes)).

### Projects and processes

| Tool | Meaning |
| ---- | ------- |
| `list_projects` | List projects. |
| `list_processes` | List processes. An agent comes without its `command`, which holds its whole prompt; so it does from every tool that returns a process. |
| `get_process_status` | Status of one process, a helper's without its task. |
| `get_process_output` | Tail, ANSI-stripped, default 100 / max 2000 lines. The agent of a [colleague's job](jobs.md#who-asks) shows its own to nobody else, and every tool names it "A colleague's request". |
| `spawn_agent` | Its `args` param sets the model/reasoning effort for that agent, e.g. `["--model", "opus"]`. |
| `start_process` | Start a process. |
| `stop_process` | Stop a process. |
| `restart_process` | Restart a process. |
| `remove_process` | Remove a process. |

### To-dos and session identity

| Tool | Meaning |
| ---- | ------- |
| `list_todos` | Active only. `include_archived: true` appends the archive, read after the listing's auto-archive so nothing drops out of both. |
| `add_todo` | Add a to-do. |
| `complete_todo` | Complete a to-do. |
| `update_todo` | Update a to-do. |
| `comment_todo` | Its `author` is rejected server-side if it impersonates the user (`"you"`/`"user"`/`"gebruiker"`, case/whitespace-insensitive), falling back to `agent`, so no MCP caller can make a comment read as if the user wrote it. |
| `add_todo_link` | Pin an issue/PR URL to the top of a to-do. |
| `set_todo_archived` | Archive or unarchive a to-do. |
| `assign_todo` | A running agent self-assigns a to-do via its `PODIUM_PROCESS_ID`, so the user sees who owns it. Blocked if the to-do is already owned by another live session. |
| `rename_session` | A running agent renames itself via its `PODIUM_PROCESS_ID` to reflect what the session is about. A Claude Code agent's session title follows at its next prompt (`podium-<tag> <name>`). |

### Scratchpads and worktrees

| Tool | Meaning |
| ---- | ------- |
| `list_scratchpads` | List scratchpads. |
| `create_scratchpad` | Create a scratchpad. |
| `update_scratchpad` | Update a scratchpad. |
| `add_scratchpad_tag` | Add a tag. |
| `remove_scratchpad_tag` | Remove a tag. |
| `set_scratchpad_archived` | Archive or unarchive a scratchpad. |
| `create_worktree` | Create a worktree. |
| `list_worktrees` | List worktrees. |
| `remove_worktree` | Remove a worktree. |

### Git board

| Tool | Meaning |
| ---- | ------- |
| `get_board` | Read the Git board. See [Git board](git-board.md). |
| `move_board_item` | Move a card. See [Git board](git-board.md). |

### Jobs

| Tool | Meaning |
| ---- | ------- |
| `job_update` | The caller's job: one line on what it is doing now. |
| `job_ask` | A question in that job's thread; waits 90 s for the answer. |
| `job_done` | That job's result. |
| `job_list` | The other unfinished jobs in the caller's project, with the files each changed. |
| `job_handover` | A note to the agent on one of those, not on a colleague's. |

On the agents' route, the first three also on the lookup route; see
[Jobs](jobs.md#agent-tools). `job_done` also works for an agent without a job: the
user gets a desktop notification that it finished, as when an agent completes its
to-do ([Notifications](assistant-rules-and-check.md#notifications)).

### Routines

| Tool | Meaning |
| ---- | ------- |
| `routine_options` | What a routine is, the places and the routines there are; with `place` its skills and servers, with `server` or `search` the names of tools. |
| `routine_draft` | Proposes to make, change, remove or switch one. The user gets a card; the tool changes nothing. |

Only for an agent on one of the user's own jobs, on either route
(`Orchestrator::may_draft`): hidden from and refused to any other caller. See
[Asking for one](routines.md#asking-for-one).

An agent of an older Podium that calls a tool that is gone gets the ordinary
"tool not found" error.

## Routes

The same surface is served on two routes, with one bearer token.

| Route | For | Behaviour |
| ----- | --- | --------- |
| `/mcp` | spawned agents and, through the stdio bridge, external apps | 37 tools. The job tools are left out for a caller without a key of its own, and `job_list` and `job_handover` for an agent on a job without a project, or on a colleague's once the user allowed changes. Until then an agent on a [colleague's job](jobs.md#who-asks) has only the three job tools, on whatever route. The two routine tools are only for an agent on one of the user's own jobs. |
| `/mcp-lookup` (`mcp::LOOKUP_PATH`) | a *lookup* or *routine* [helper](helpers.md) | 13 tools. It lists and runs only `subagent::unprompted_podium_tools()`: the 8 read-only tools, the three job tools and the two routine tools (`PodiumTools::list_tools`, `refuse`). |

Beside them is `/mcp-gate` (`gate.rs`), which has no tools of Podium's and does
not take the bearer token: only the sessions that write to a colleague and check
Slack and Teams are asked about there, each with a key of its own run
([Outbox](jobs.md#outbox)).

On the lookup route `call_tool` refuses anything else before dispatch, so a
lookup's "no writes" holds on the server, not only through the tool names the
CLI hides.

An agent with [chosen tools](routines.md) has only the job tools on either route,
and `create_worktree` for its own project when it edits files.

## Caller identity

Podium's sessions share one bearer token, so the MCP config of every agent
Podium spawns, helpers included, also carries a secret of its own as
`X-Podium-Caller` (`mcp::CALLER_HEADER`, generated at spawn). The server
compares it in constant time:

- `Orchestrator::process_for_caller`: which agent is calling
  (`ManagedProcess.caller_key`). The job tools use it to reach the caller's own job. A restart keeps the config, so the key.
- `Orchestrator::subagent_for_caller`: whether the caller is a helper
  (`SubagentRecord.caller_key`, the same key). The rules below go by this one.

`call_tool` (`refuse`) refuses, besides what the caller's route and job leave
out, `stop_process` of a helper by anyone but itself: the user's stop is the way.

The key lives in the session's 0600 config file under `{app_data_dir}/mcp`,
which a lookup is denied reading. An agent with a shell could read another
session's file, like the bearer token, and speak as that session. The key keeps
agents from mistaking each other's jobs for their own; the OS user stays the
trust boundary.

## Config files and the stdio bridge

Spawned agents get the URL + token via 0600 per-agent config files under
`{app_data_dir}/mcp` (wiped on every start). The same dir holds `server.json`
(current URL + token, 0600) for the **stdio bridge**.

External MCP clients configure `Podium mcp-bridge` (a subcommand of the app
binary, `mcp/bridge.rs`) once. The bridge proxies stdio ↔ HTTP, re-reads
`server.json`, and transparently replays the `initialize` handshake with
backoff when the app restarts, so client config never goes stale even though
port and token rotate every launch. `PODIUM_APP_DATA_DIR` overrides the app
data dir.

## CLI subcommands for statuslines and hooks

Two more subcommands of the app binary make one-shot MCP calls over the same
`server.json` discovery (`mcp/cli.rs`, client `OneShotClient` in
`mcp/bridge.rs`). Unlike the bridge they never retry: no Podium means an
immediate answer. Each run does the `initialize` handshake, its tool calls,
then `DELETE`s the session so a polling statusline doesn't pile up idle
sessions until rmcp's keep-alive times them out.

- `podium todo-title [--process-id <id>]` (default `$PODIUM_PROCESS_ID`):
  prints the title of the first open to-do assigned to that process
  (`get_process_status` → `list_todos`). Built for a statusline: always exits
  0, prints nothing and writes no stderr when Podium is not running, the
  process or to-do is unknown, or the call takes over 2 s.
- `podium scratchpad-create --title <t> [--project <id>]` (default
  `$PODIUM_PROJECT_ID`): reads the body from stdin, creates a scratchpad
  (`create_scratchpad` + `update_scratchpad`) whose content is `# <t>`, a blank
  line, then the body, and prints the new scratchpad's id. Exits non-zero with
  a `podium scratchpad-create: …` message on stderr on failure.

Agents Podium spawns carry both env vars, so inside a Podium agent session
neither flag is needed. On macOS the binary is
`/Applications/Podium.app/Contents/MacOS/podium` (not on `PATH`).

A [ccstatusline](https://github.com/sirmalloc/ccstatusline) Custom Command
widget (in `~/.config/ccstatusline/settings.json`) showing the session's to-do:

```json
{
  "id": "podium-todo",
  "type": "custom-command",
  "commandPath": "/Applications/Podium.app/Contents/MacOS/podium todo-title",
  "timeout": 3000
}
```

A Claude Code `SessionEnd` hook (in `~/.claude/settings.json`) that leaves a
3-line note in the project's scratchpads:

```json
{
  "hooks": {
    "SessionEnd": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "[ -z \"$PODIUM_PROJECT_ID\" ] || printf 'Session ended: %s\\nBranch: %s\\nDir: %s\\n' \"$(date '+%F %R')\" \"$(git branch --show-current 2>/dev/null)\" \"$PWD\" | /Applications/Podium.app/Contents/MacOS/podium scratchpad-create --title 'Session notes'"
          }
        ]
      }
    ]
  }
}
```

## Client install

`mcp/install.rs` registers the bridge with external clients. The CLIs go via
the login shell:

- Claude Code: `claude mcp add --scope user --transport stdio podium -- <exe>
  mcp-bridge`.
- Auggie: `auggie mcp add podium --command <exe> --args mcp-bridge
  --replace`, its installed-check reading `auggie mcp list --json`.

The **Claude desktop app** has no CLI, so Podium edits its
`claude_desktop_config.json` (macOS `~/Library/Application Support/Claude/`,
Windows `%APPDATA%\Claude\`): `mcpServers.podium` gets `command` (the Podium
binary, a native path in WSL-backend mode too) and `args: ["mcp-bridge"]`. The
file is the user's and may hold secrets, so every other key stays, the write is
a temp file plus rename with the original permissions, a symlink is followed,
a file that is not a JSON object is refused and left alone, and no error or log
carries its contents. The app reads it at start only.

Each is surfaced in the Settings → MCP tab as a one-click Run (Add)/Copy card
with an installed indicator.
