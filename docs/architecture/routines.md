# Routines

A routine is a prompt of the user's that becomes a [job](jobs.md) at set times or
with Run now, in a fixed place, on a fixed model and with the tools they chose and
no others.

| Where | What |
| ----- | ---- |
| `routines.rs` | the types, the checks on every field, when the next run is due, `routines.json` |
| `orchestrator/routines.rs` | the clock, the runs and what becomes of them |
| `orchestrator/routines/drafts.rs`, `mcp/routine_tools.rs` | [what an agent proposes](#asking-for-one) |
| `orchestrator/chosen_tools.rs`, `tool_grant.rs` | a job with chosen tools, and [the lock](#the-lock) |
| `inventory.rs` | [what a place has](routines-inventory.md) |

**Only the user changes a routine**: the [commands](tauri-ipc-contract.md) are the
only way in. No MCP tool changes one, an agent can only
[propose](#asking-for-one), and there is nothing in `podium.yml`.

## Asking for one

"Make a loop for shop-questions that only reads in Selene" is an ordinary job.

1. **Router.** `kind: "routine"` for a request to make, change, stop, pause or
   remove one. Work on a cron job in a project's code stays `full`; "which loops
   are running?" is a `lookup`. `dispatch.rs` gives it to a
   [`routine` helper](helpers.md#kinds-and-launch) whatever project the router
   named, without a question. When the router fails nothing changes: the job gets
   the usual question. A colleague's request is never of this kind.
2. **`routine_options`** reads. Without arguments: how to propose a good one
   (`ABOUT`, the only place where that stands), the places, the routines there
   are. With `place`: its skills, with the path of `SKILL.md` when Podium finds
   it, and per server its status and how many tools only read. With `server` or
   `search`: the exact names, at most 150. What comes from a server or skill is
   on one line, without what nobody sees, and the answer says it is information.
3. **`routine_draft`** puts a `RoutineDraft` on the job (`JobStore::propose`),
   which then needs the user. Every field goes through the check of
   `routine_put`, every tool through a fresh inventory. `read_only_servers`
   becomes the exact names of the tools that only read; the answer names the
   others. A tool that runs queries is never among them. When the skill or the
   task needs it the agent adds it by name: then `why` says that it can change
   data, and the prompt that it is only for reading. The lock cannot hold it to that. A tool the routine already has, whose server is only away, may stay.
   A prompt written by an agent is cleaned and defused like other text of theirs:
   an `@` in it brings no file along.
4. **The card** (`RoutineDraftCard`) shows all of it, with what changes. A
   repository chooses its own name, so what moves is told by the folder, and a
   project shows it when an open project, the other side of the change or the
   Front office has the same name (`placeName`; also in the form and the list).
   `place: "Front office"` is always the office. The buttons of a card that comes
   up in an open thread are off for a second. Only its
   button calls `routine_draft_accept { jobId, draftId, fields? }`; `fields` when
   the user changed it in the form first.

**Who may call the two**: `may_draft`, looked at on every call and every list, on
both routes. The agent has to be on a job of the user's own, without
[chosen tools](#the-lock) and not on a run. So not on a colleague's job, also
once changes are allowed, not without a job, and no external app. Other agents
on the user's own jobs may, so "make this a loop" works in any thread
(`ROUTINES_NOTE` in the identity prompt).

**Only the button makes it.**

- The draft's id is new each time and goes with any other change of the job's
  state: a message ("yes" too), a new draft, a question. An older card is refused.
- What is stored is what is made. The id of the draft becomes that of the new
  routine, and the store is held until the job is closed, so a second click, or a
  crash between the two files, makes no second one.
- When the job cannot be saved, `routines.json` goes back to how it was
  (`keep_with`); when that fails too, the list shows what is on disk. A no also
  takes away what a yes that was cut short had made.
- `before` is how the routine was. Is it different now, or gone, then accepting
  is refused.
- A result the agent hands in after its draft leaves the draft open.

The helper's session ends after a draft, so it holds no slot; when the user
writes, it comes back like any [office agent](jobs.md#office).

`live_routines_routed` (router) and `live_asked` (from the sentence to the draft,
with fake servers) try this on the real models. Ignored by default.

## What is kept

`routines.json` is private and written like `jobs.json`. One that cannot be read
is kept as `routines.json.bad`, the user is told and nothing runs. At most 50
routines, 20 runs each. A project is stored by its folder; its `id` is filled in
while it is open.

`RoutineFields::checked` looks at every field. A prompt may start with a skill,
not with `!`: typed in Claude Code that is a shell command of the user's. As a
launch argument 2.1.358 gives neither `!` nor `#`, `&`, `@`, `?`, `-` or `--model=x`
at the start a meaning (`live_routine`, below, tries most). On Windows and in WSL
saving is refused, as the lock does not hold there.

A form that is not saved yet (`RoutineForm`, in `draftStore`) is kept with the
routine it was made on. A field the user did not touch follows the routine; one
that both changed keeps the user's, and a notice says what it is now. The tools
count as one field, and so does the schedule. A proposal is checked by the
backend instead.

## When

`RoutineSchedule::next` works in local wall time, from `since`: when the schedule
last had its turn, or when it was set or switched on.

- What was missed while the laptop slept or Podium was closed is one run, and
  only on a day and in the hours of the schedule. A set time counts as on time
  until 10 minutes later, and is caught up until a day later: Friday's does not
  come on Monday.
- With hours past midnight the day is the one they begin on.
- A set time that summer time skips is right after the gap; one that comes twice
  runs once.
- A clock set back does not hold a routine up: a `since` in the future becomes now.
  With set times only when it is over a day ahead, or one would come by twice.

The clock looks every 5 s and starts at most one routine per 15 s: each starts a
CLI with all its servers, twice. For a minute after Podium opened or the machine
woke up nothing starts, as projects and the network have to come back first.

**With the assistant off** no run starts by its schedule, also not one that was
getting ready. Run now works, a run that goes on finishes, and each routine keeps
its own `on`; the UI gets `paused` in the place of `nextRun`. Switching the
assistant on again sets every `since` to now, before the setting is stored: what
was missed is not caught up, also when Podium was restarted meanwhile.

`since` is saved before anything starts, and nothing starts when that fails. So a
turn is never taken twice, also when Podium stops halfway.

## A run

1. **Not next to another one.** `busy` looks at the stored jobs of the routine,
   not at something remembered, so a restart does not change the answer. One that
   goes on or waits for the user holds up the next, also with Run now. `starting`
   covers the time in which there is no job yet.
2. **What is there now.** The folder is an open project or the office folder,
   scrubbed first. A fresh [inventory](routines-inventory.md) gives `deniedTools`,
   `deniedServers` and `deniedProjectServers`. A chosen tool or its server that is
   not there, a CLI that is too old, a closed project or one that Claude Code does
   [not trust](routines-inventory.md#what-the-user-agreed-to) skips the run, before any model is asked.
3. **The last one out of the way** (`clear_old_runs`). The agent of a run that is
   over is stopped: with a result it can still be at work on the same things. Its
   job and session stay, so writing there brings it back with the same tools. When
   the user wrote there, or typed in its terminal after the result, it is theirs
   and the turn is skipped. One that failed is closed as well, else its `Try
   again` would start it beside the new one.
4. **The job.** `make_run` looks at the routine once more: changed since, it starts
   over; switched off or removed, there is no run. `job_create_with_tools` is the
   only way to start.

A turn that ends without a job is written down as `skipped`, with why, also when
the project was closed or the job could not be saved at the last moment
(`skip_run`). Not when the user is why (they switched the routine or the
assistant off meanwhile, or removed it) or Podium is stopping.

The job has origin `you`, `routine: { id, name }`, and in its notes the grant and
`run` (model, last run). It skips the router and the question of "propose all":
the user agreed when they saved it. An office one shares the cap on
[helpers](helpers.md) and waits in line. `--model` of the routine goes after the
user's own arguments on every start of its agent.

After the prompt Podium adds when the last run started and the start of what it
found, fenced and defused, and without what the thread does not show the user
(`without_markup`: comments, where links go, definitions), and that `job_done` takes `nothing_found`.

A change counts for the next run. Switching off or removing stops nothing that
runs.

## What becomes of it

`outcome` reads it from the job, on every `jobs:changed` and at the start.

| The job | The run |
| ------- | ------- |
| has a result | `done` |
| asks the user something | `needsYou` |
| crashed twice, was stopped, ended without a result, or did not come back after a restart | `failed`, with why. It holds up nothing |
| is gone while it went on | `failed` |
| could not get an agent | `failed`; the job is taken away |
| `job_done` with `nothing_found` | `quiet`; the job and its agent go, nobody is told |
| was never made | `skipped`, with why |

- `nothing_found` is refused on any other job. With a message of the user's, or a
  question the agent asked, in the thread the job stays as an ordinary finished
  one (`JobStore::take_run`).
- The same trouble in a row is one entry, with the time of the first. A run that
  goes on never falls off the 20.
- After a restart of Podium a run is taken up like any [job](jobs.md#lifecycle),
  with the same lock and model.
- Runs have a cap of their own of 100 jobs. Seen ones go first, then results nobody
  looked at. The agent of a finished run goes after 10 minutes idle, looked at or not.
- The routines are locked while a job is made or taken away, so `jobs:changed`
  comes before `routines:changed`. Lock order: the routines, `inner`, the jobs.

Known limits:

- A set time at which a server or the project was away is skipped, not tried again.
- The user can write on an old finished run while a new one goes on: then the two
  work beside each other.
- With `shell` a run can leave a process that detached itself, which nothing
  stops.
- An agent with `shell` can change `routines.json` on disk, as it can anything.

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
| `deniedProjectServers` | Servers in the project's `.mcp.json` that the user did not approve in Claude Code (`disabledMcpjsonServers`). They do not start and the CLI does not ask about them |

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
| Nor in `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.augment` and `.augment-guidelines`, in any folder | The next run and every ordinary agent there read them as instructions. The CLI's rules see through capitals, look-alikes such as `ſ` and symlinks |
| Without `shell` git runs no program of the repository's for its `create_worktree`: no hook, `core.fsmonitor` or filter (`worktree::create`, `quiet`) | Those can be files in the project, which it just wrote. So files of Git LFS stay pointers in such a worktree. The [overlap check](jobs.md#overlap) runs none for any job. The CLI's own worktrees and its look at git run none either |
| `Agent(isolation:remote)` denied, with `subagents` | That one is a session on another machine, without this lock |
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
- With `edit` it can change what others run or read: a script in `package.json`, a
  test, a git hook that is a file in the project, a file that a `CLAUDE.md`
  imports or links to, and files in the worktrees of other agents.
- A filter in the git config of a submodule still runs in the overlap check.
- With `shell`: anything. Its deny rules stop the plain forms of a command.
- What the user does in its terminal, or writes on the job with a `!` in front:
  the CLI runs that as a command of theirs.

Files that came with the job do not reach it.

## Proof

`live_routine_has_its_tools_and_ends_quietly` (same file) saves a routine, presses
Run now and follows it to its quiet end, in a project and in the office. The rest
of the runs is in `tests/routines.rs`, with a script for a CLI and the time in the
test's hands.

`live_chosen_tools_are_all_an_agent_gets` (`orchestrator/chosen_tools/live.rs`,
by hand) runs the real CLI in Podium's PTY with a config folder of its own. A
script takes the model's place and makes every call; the MCP servers are fakes.
Each case has allow rules of the user's for everything, and the ones without a
lock show that the same calls do run. **Run it when `TESTED_VERSION` changes, and
now and then on a new Claude Code.** `live_haiku_is_held_to_the_chosen_tools` does one round
with a real model and the user's own login and settings.
