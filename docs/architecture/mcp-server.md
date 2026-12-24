# Built-in MCP server

The built-in MCP server (`mcp/`) is how agents inspect and orchestrate what
Podium manages. It is rmcp streamable-HTTP nested in axum on `127.0.0.1:0`
(ephemeral port) behind **per-run bearer tokens**.

## Tools

45 tools: 37 on the assistant route, 38 on the agents' route, 35 on the
external route, 11 on the lookup route, or 12 for a lookup on a job (see
[Routes](#routes)).

### Projects and processes

| Tool | Meaning |
| ---- | ------- |
| `list_projects` | List projects. |
| `list_processes` | List processes. An agent comes without its `command`, which holds its whole prompt; so it does from every tool that returns a process. |
| `get_process_status` | Status of one process, a sub-agent's without its task. |
| `get_process_output` | Tail, ANSI-stripped, default 100 / max 2000 lines. |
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

### Assistant and sub-agents

| Tool | Meaning |
| ---- | ------- |
| `update_assistant_memory` | The assistant replacing the rules that count everywhere, its memory; the user's own stay ([Memory](assistant-memory-and-proactivity.md#memory)). They also go into the prompts of agents on a job. Assistant route only. |
| `report_to_assistant` | A finished or blocked agent handing the assistant a short summary of its own work, routed to `Orchestrator::assistant_nudge` so it gets the same live-or-queued delivery, cap and proactivity switch as any other nudge. |
| `verify_sender` | See [Cross-session messaging](cross-session-messaging.md). |
| `add_response` | The assistant filing a Responses item (see [Personal assistant](assistant.md)). Only the assistant route lists or runs it. |
| `spawn_subagent` | The assistant's sub-agents (see [Assistant sub-agents](assistant-subagents.md)). Assistant route only, like `add_response`. |
| `list_subagents` | Same. Read-only. |
| `answer_subagent` | Same. |
| `ask_assistant` | A sub-agent's question to the assistant. Every route but the assistant's, run only for a valid sub-agent caller key. |

### Jobs

| Tool | Meaning |
| ---- | ------- |
| `job_update` | The caller's job: one line on what it is doing now. |
| `job_ask` | A question in that job's thread; waits 90 s for the answer. |
| `job_done` | That job's result. |
| `job_list` | The other unfinished jobs in the caller's project, with the files each changed. |
| `job_handover` | A note to the agent on one of those. |

On the agents' route, the first three also on the lookup route for a lookup on a job; see
[Jobs](jobs.md#agent-tools).

### Talking to the assistant from outside

| Tool | Meaning |
| ---- | ------- |
| `message_assistant` | An external app sends the assistant a message and waits up to 45 s for the reply. External route only. |
| `read_assistant` | The last 20 prose rows, whether a turn still runs, and why the last one failed. External route only. |

`message_assistant { text }` goes through the ordinary session and queue
(`AssistantManager::send_external`, see
[Personal assistant](assistant.md#external-messages)). The answer has a
`status`: `answered` with the `reply`, `failed` with an `error`, or
`stillWorking` when the wait ran out: MCP clients time a call out themselves,
often after 60 s. The turn goes on and `read_assistant` returns the reply.
Both list `pendingProposals`; no tool on any route resolves one. With the
assistant off, both say so in plain text. The bridge relays one message at a
time, so other calls from the same app wait along.

### Sub-agent tool details

`spawn_subagent { kind, task, name?, args?, lean? }` is gated by its `kind`
(`assistant::requires_proposal_for`): `lookup` never, `full` like
`spawn_agent` (a missing/unknown kind too). `args` may only be
`--model`/`--effort` with a plain value (`subagent::validate_args`).

`list_subagents` is read-only. `answer_subagent { process_id, answer }` is an
ordinary state-changing tool (gated only under `propose-all`).

`ask_assistant { question }` takes no process id: the caller is resolved from
its key (an `RequestContext` argument, `PodiumTools::caller`), and a call
without one is refused.

## Routes

The same surface is served on four routes. Podium's own sessions share one
bearer token; the bridge has another (`server.json`).

| Route | For | Behaviour |
| ----- | --- | --------- |
| agents' route | spawned agents | 38 tools; `job_list` and `job_handover` are left out for an agent on a job without a project, or on a colleague's once the user allowed changes. Until then an agent on a [colleague's job](jobs.md#who-asks) has only the three job tools, on whatever route. |
| `/mcp-assistant` (`mcp::ASSISTANT_PATH`) | the personal assistant | 37 tools. That route is its identity, and `PodiumTools::call_tool` puts calls arriving there through the autonomy gate (see [Personal assistant](assistant.md)). |
| `/mcp-lookup` (`mcp::LOOKUP_PATH`) | a *lookup* sub-agent | 11 or 12 tools. It lists and runs only `subagent::unprompted_podium_tools(on_job)`: the 9 read-only tools (without `add_response`/`list_subagents`), plus `report_to_assistant` and `ask_assistant`, or for a lookup [on a job](jobs.md#office) the three job tools instead. Which, goes by the caller's key on every request (`PodiumTools::list_tools`, `refuse`); without one it is 11. |
| `/mcp-external` (`mcp::EXTERNAL_PATH`) | external apps, through the stdio bridge | 35 tools: the agents' ones without the job tools, plus `message_assistant` and `read_assistant`. Takes only the bridge's token. |

### Who may speak to the assistant as the user

`message_assistant` speaks for the user, so nothing Podium launched may call
it:

- It is disabled on the agents', assistant and lookup routes, and the token in
  every config Podium writes for its sessions gets a 401 on `/mcp-external`.
- The bridge's token opens `/mcp-external` and `/mcp` only.
- A Claude Code session Podium launched may also load the user's own `podium`
  registration, so start a bridge. That bridge sees `PODIUM_PROCESS_ID`
  (agents, sub-agents) or `PODIUM_OWN_SESSION` (the assistant, the sweep) in
  its environment and serves `/mcp` instead.

The first two hold on the server. The third is the bridge's own check: it
relies on the CLI passing its environment on, and does not work in WSL-backend
mode, where the variables do not travel back to the Windows binary. A session
with a shell can also read `server.json`, or clear the variable. As
everywhere here, the OS user is the trust boundary.

On the lookup route `call_tool` refuses anything else before dispatch, so a
lookup's "no writes" holds on the server, not only through the tool names the
CLI hides.

## Caller identity

Podium's sessions share one bearer token, so the MCP config of every agent
Podium spawns, sub-agents included, also carries a secret of its own as
`X-Podium-Caller` (`mcp::CALLER_HEADER`, generated at spawn). The server
compares it in constant time:

- `Orchestrator::process_for_caller`: which agent is calling
  (`ManagedProcess.caller_key`). The job tools and `report_to_assistant` use it
  to reach the caller's own job. A restart keeps the config, so the key.
- `Orchestrator::subagent_for_caller`: whether the caller is a sub-agent
  (`SubagentRecord.caller_key`, the same key). The rules below go by this one.

`call_tool` (`refuse`, before the gate, so a refusal is never a proposal)
refuses:

- `report_to_assistant` and `ask_assistant` from a sub-agent on a job, on
  either route: that has `job_done` and `job_ask`.
- `report_to_assistant` for a sub-agent id unless the call carries that
  sub-agent's own key. On the lookup route any report but the caller's own.
- On the agents' and lookup routes, `stop_process` of a sub-agent by anyone
  but itself (the assistant's gated stop and the user's are the ways).

Any other call carrying a sub-agent's key (bar `ask_assistant`) also counts as
that sub-agent going on: a `waiting` one is `running` again
(`Orchestrator::subagent_resumed`).

The key lives in the session's 0600 config file under `{app_data_dir}/mcp`,
which a lookup is denied reading. An agent with a shell could read another
session's file, like the bearer token, and speak as that session. The key keeps
agents from mistaking each other's jobs for their own; the OS user stays the
trust boundary.

## Config files and the stdio bridge

Spawned agents get the URL + token via 0600 per-agent config files under
`{app_data_dir}/mcp` (wiped on every start). The same dir holds `server.json`
(current URL + the bridge's own token, 0600) for the **stdio bridge**.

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
