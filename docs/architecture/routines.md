# Routines

A routine gives an agent the tools the user chose for it and no others. So far
there is only the lock: a job with a `ToolGrant` (`tool_grant.rs`).
`Orchestrator::job_create_with_tools` makes one.

## The grant

It is part of the job's [dispatch notes](jobs.md#shape), so it is in
`jobs.json` and not in what the UI gets.

| Field | What the agent has |
| ----- | ------------------ |
| `mcp` | These MCP tools, by exact name (`mcp__notes__look`) |
| `files` | `none`; `read`: the project folder and the user's skills; `edit`: also changes in the project folder |
| `shell` | `Bash`. **With it there is no real limit**: it does what the user can do, in any folder |
| `subagents` | Sub-agents of the CLI's own, held to the same tools |
| `deniedTools`, `deniedServers` | What was known at the start and not chosen. These servers do not start |

It always has `ToolSearch` and Podium's `job_update`, `job_ask` and `job_done`,
and with `edit` also `create_worktree`, in its own project only. Without `edit`
it is not told to work in a worktree.

`ToolGrant::check` takes only letters, digits, `_` and `-` in a tool's name: it
ends up in a regular expression, in permission rules and on a shell line.
A server's name can be any text and only goes in the settings.

## Every way to start

`spawn_agent_core` reads the grant from the job (`Job::grant`), as it does for
[who asks](jobs.md#who-asks). So a start, a resume, a respawn and a restore in
another run all make the lock again, and a restart on the same row runs the
line it was first started with. When the lock cannot be made the agent does not
start, and the job says why. There is no way back to an ordinary start:

- It runs on Claude Code, whatever the default agent is.
- `claude --version`, asked in the same shell, has to say 2.1.358 or later
  (`TESTED_VERSION`). A restart on the same row does not ask again.
- Not on Windows or in WSL: the hook runs `/bin/sh`, and nobody saw it hold there.
- Not without Podium's MCP server.
- An agent whose job is gone is not restored or respawned.
- A colleague's job that only reads keeps [its own lock](jobs.md#who-asks),
  whatever its grant says.

## The lock

The user's settings, hooks and skills stay loaded. Of the default args, the
user's and the project's, only `--model` and `--effort` stay. Without a project
it loads only the user's own settings, like any [helper](helpers.md).

What holds is **one `PreToolUse` hook that refuses every tool but the chosen
ones**: its matcher matches all other names, and it only does an `echo` and
`exit 2`. Everything else gives way to it: an allow rule, a permission mode, a
hook that answers "allow", a skill's `allowed-tools`. It also sees a tool that a
server adds later, and every call inside a sub-agent. Three details matter:

- `disableAllHooks: false` in `--settings` wins from a `true` in the user's own
  and the project's settings.
- `command` with `args`, not a shell line. The user's
  `CLAUDE_CODE_SHELL_PREFIX` goes around a shell line, and one that dropped the
  exit code let every tool through.
- `onFailure: "block"`: when it cannot run, the call is refused.

The rest stands behind it or covers what is not a tool call:

| Part | For |
| ---- | --- |
| `--tools`, and a deny rule for each built-in tool that was not chosen | They are not there at all |
| `--permission-mode dontAsk` with allow rules for what was chosen | Nobody sits at the terminal to answer |
| `disableSkillShellExecution` and a `PreSkillShellCommand` hook, without `shell` | A shell line in a skill is no tool call, so `PreToolUse` does not see it |
| `blockReadsOutsideWorkingDirectories`, `blockWritesOutsideWorkingDirectories` | A bare `Read` or `Write` rule of the user's would open every folder. With `shell` only the writes: the other also refuses ordinary commands |
| `additionalDirectories` with the skills folders | Else those are outside too. By their real paths as well, for a symlink. `--add-dir` asks a question first |
| `SECRETS` and Podium's own data | As on a colleague's job |
| With `edit` no changes in `.claude`, `.git`, `.mcp.json` and `podium.yml` | They would give it, or a next session, a shell |
| With `shell` deny rules for merges, tags, releases and force pushes | An ordinary job asks; here nobody answers |
| `autoMemoryEnabled: false` | The CLI writes there without asking, and every later session reads it |
| `teammateMode: "in-process"` | In a pane of its own a teammate is another session |
| The [MCP server](mcp-server.md#routes) | Refuses all but the tools above, on every route. A caller key it no longer knows is refused as well |

## What it does not stop

- Settings that an administrator manages (`disableAllHooks`,
  `allowManagedHooksOnly`) can switch the hook off. Then the rest holds what was
  known at the start, and a tool that a server adds later runs when the user has
  an allow rule for that server.
- The user's own `additionalDirectories` count as the project's folder.
- With `edit` it can change what others run: a script in `package.json`, a test.
- With `shell`: anything. Its deny rules stop the plain forms of a command.
- What the user does in its terminal, or writes on the job with a `!` in front:
  the CLI runs that as a command of theirs.

Files that came with the job do not reach it.

## Proof

`live_chosen_tools_are_all_an_agent_gets` (`orchestrator/chosen_tools/live.rs`,
by hand) runs the real CLI in Podium's PTY with a config folder of its own. A
script takes the model's place and makes every call; the MCP servers are fakes.
Each case has allow rules of the user's for everything, and the ones without a
lock show that the same calls do run. **Run it when `TESTED_VERSION` changes, and
now and then on a new Claude Code.** `live_haiku_is_held_to_the_chosen_tools` does one round
with a real model and the user's own login and settings.
