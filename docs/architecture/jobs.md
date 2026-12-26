# Jobs

A **job** is one request with its own thread, shared by the user, the agent
working on it and whoever asked (the user or a colleague). It lives in
`crates/podium-core/src/jobs.rs` (types + `JobStore`) and
`orchestrator/jobs.rs` (the `Orchestrator` methods). The user types one, or it
comes from [Slack or Teams](#intake). It is [dispatched](#dispatch) to an agent in
a project or, without one, in the [Office](#office). That reports back with its
[tools](#agent-tools), and messages reach it by [delivery](#delivery). An agent
that is gone is brought [back](#lifecycle), and agents in the same files are
[told](#overlap). The UI is the job list in the assistant panel
(`src/components/jobs/`) and, in Floor mode, the
[front desk](floor-mode.md#front-desk) and the
[desks](floor-mode.md#jobs-on-the-floor).

## Shape

`Job` = `JobSummary` + `thread`. The list and the `jobs:changed` event carry
summaries only; a thread is read with `job_get` and followed with `jobs:entry`.
Optional fields are left out of the JSON when not set. The frontend types are
in `src/ipc/jobs.ts`.

- `origin`: `you`, or `colleague` with the address to reply to and whether they
  were trusted when it was made. In the UI `askerOf` (`src/lib/jobs.ts`) gives
  their name, with "(colleague)" behind one that reads as "You", "Podium" or
  another name in the thread. `job_create` over IPC is always `you`: the webview cannot claim
  to be a colleague.
- `project`: `root` is the canonical root the to-dos are keyed by, `name` a
  snapshot, so the card still reads right once the project is closed. `id` is
  set only while the project is open: ids are new each time it opens.
  `sync_job_projects` matches jobs to the open projects by `root` on every
  open, close and `set_jobs_path`; this does not touch `updatedAt` or the order.
- `agent`: no `processId` = not running; `sessionId` is what resumes it.
- `question`: at most one is open; a new one replaces it, except the one about a
  colleague's [held text](#intake). Asking also adds its
  text to the thread as an `agent` entry. Its `id` is minted by the store, and an
  answer names it, so a late click cannot answer a newer question. `to` is `you`
  or `colleague`; `options` with the index `recommended`; `terminal` means that
  it stands in the agent's terminal and is answered there; `quotes` that a
  colleague's words are in it.
- `statusLine`: one line on what happens now, from the agent or Podium.
- `seen`: whether the user has seen the latest question or result.
- `attachments`: file names. The files themselves go to the dispatcher once.
- `linked`: the jobs whose agents work in the same files ([Overlap](#overlap)).
- `askerId`: the colleague's id where they asked.
- `routineDraft`: what its agent [proposes](routines.md#asking-for-one).
- `thread`: entries `{ id, at, from, text, picked?, quotes?, routine? }`, `from` one of `you`,
  `agent`, `dispatcher`, `colleague`, `podium`. `picked`: the user clicked this
  answer, so the words are not their own and offer no
  [rule](assistant-rules-and-check.md#rules).

What Podium itself has to know again after a restart is in `Job.dispatch`
(`DispatchNotes`), in the file but not for the UI (`job_get` leaves it out):

| Field | Meaning | See |
| ----- | ------- | --- |
| `files` | paths of the attachments | [Dispatch](#dispatch) |
| `passedOver` | a hash of each rule the router saw and did not pick; none = it did not run | [Dispatch](#dispatch) |
| `asked` | what Podium's own last question was about | [Dispatch](#dispatch), [Lifecycle](#lifecycle) |
| `worktree` | whether the agent still has to make its worktree (`Due`), or its path (`Made`) | [Lifecycle](#lifecycle) |
| `unheard`, `answers`, `owes`, `goOn` | what the agent still has to get and to give | [Lifecycle](#lifecycle) |
| `office` | the kind of agent a job without a project got | [Office](#office) |
| `held`, `refused`, `quotes`, `intake` | a colleague's entries and their conversation | [Intake](#intake) |
| `grant` | the tools the user chose for the agent; it has no others | [Routines](routines.md) |
| `run` | the routine this is a run of, its model and what the last run found | [Routines](routines.md#a-run) |

## States

| From | To |
| ---- | -- |
| `starting` (no agent yet) | `working`, `needsYou`, `ready` |
| `working` | `needsYou`, `ready` |
| `needsYou` (question for the user) | `working`, `ready` |
| `ready` (a result waits for the user) | `working`, `needsYou`, `done` |
| `done` (finished and seen) | `working`, `needsYou`, `ready` |

`transition` in `jobs.rs` is the only place a job changes state; it also allows
staying in the same state, except `starting`. `ready` and `done` can go to
`needsYou` and `ready` because an agent may carry on after its result, for
example when the user types in its terminal. It keeps three rules:

- a question for the user, or a proposed routine, is open only in `needsYou`. Any other state drops it,
  so a message (`job_send`) also takes the place of an answer. A question for a
  colleague leaves the job `working` and stays open.
- what a question of Podium's own was about (`asked`) goes with that question, so
  it never counts for what comes after. Only without an agent it stays: the
  dispatcher reads the [answer](#dispatch) by it.
- entering `needsYou` or `ready` resets `seen`; `done` sets it.

| Method | Effect |
| ------ | ------ |
| `job_create` | stores a `starting` job and publishes it, then calls `dispatch_job` |
| `job_send` | `you` entry, `working` (a `starting` job stays `starting`), then tells the agent |
| `job_answer` | only for the open question to the user: `you` entry, `working`, then passes the answer on |
| `job_colleague_reply` | `colleague` entry, closes an open question to a colleague (one to the user stays open), then passes it on. No state change |
| `job_seen` | `ready` → `done`; otherwise only sets `seen`. Keeps the job's place in the list |
| `job_reopen` | `ready` / `done` → `working`, then `resume_job_agent` |
| `job_set_agent` | sets the agent; `starting` → `working` |
| `job_ask` | opens a question and returns its id: `needsYou` for the user, `working` for a colleague |
| `job_finish` | `agent` entry with the result, `ready`, clears the question |
| `job_add_entry`, `job_set_status_line`, `job_by_process` | no state change |

### An answer reaches the agent exactly once

The `job_ask` MCP tool holds its call for a while with `job_wait_answer`. An
answer then comes back as the tool result **or** reaches the agent as a message,
never both and never neither:

- An answer closes its question first and then looks for a waiting call. That
  call has to confirm that it read the answer. No call, or no confirmation (it
  timed out or its client left): the answer goes to the agent as a message.
- `job_wait_answer` registers first and then checks that the question is still
  open. Nothing is reserved in `job_ask`, because a slot nobody comes to wait on
  would swallow the answer. An answer that lands before the wait starts is
  therefore delivered as a message, and the wait returns `None` at once.
- `None` always means the same: stop waiting, whatever comes next arrives as a
  message. That is a timeout, an earlier answer, a replaced question, a finished
  job, or an ordinary message (`job_send`) instead of an answer.

As a message, the user's answer names its question: `[Podium] The user's answer
to your question "<question, on one line, at most 200 characters>": <answer>`.
The agent may have asked something else since, and an option such as `/clear` must
not run as a command. A message that is no answer stays the user's own words.

"Passes on" above is this rule. "Tells the agent" is [`deliver`](#delivery) when
the agent has a `processId`, else `resume_job_agent`; without an agent it is the
dispatcher's ([Dispatch](#dispatch)).

## Agent tools

`mcp/job_tools.rs`, on the agents' route, and the first three on the lookup one. Podium's allow rules for a spawned
Claude Code agent include all five, so none asks for permission; with the user's
own `--settings`, or on Auggie, the CLI's own rules decide.

| Tool | Effect |
| ---- | ------ |
| `job_update { status }` | `job_set_status_line` |
| `job_ask { question, options?, recommended?, to? }` | `job_ask`, then `job_wait_answer` for 90 s. `to` is `user` (default) or `colleague`, the latter only on a colleague's job. More than 6 options is refused |
| `job_done { result, nothing_found? }` | `job_finish`; again after a follow-up is fine. `nothing_found` only on [a run of a routine](routines.md#what-becomes-of-it): the job goes away |
| `job_list` | the unfinished jobs in the same project ([Overlap](#overlap)) |
| `job_handover { to, note }` | a note to the agent on one of those, not on a colleague's |

The last two (`PROJECT_JOB_TOOLS`) are only on the agents' route, and only for an
agent on the user's own job in a project. The server checks the job's origin on
every call, and leaves them out of the list of an agent on any other job.

None of the first three takes a process or job id: the job is `job_by_process` of
the caller, known by the key in its MCP config (see
[Caller identity](mcp-server.md#caller-identity)). Without a job `job_done` tells
the user that the agent finished; the others fail and say so.

- `job_ask` returns the answer, or says to stop waiting: the answer then
  arrives as a message. 90 s stays under the 2 minutes after which Claude Code
  moves a call to the background. A call the client cancels stops waiting, so
  the answer is not lost on it. Tests shorten the wait with
  `mcp::start_with_answer_wait`.
- The launch prompt (`JOBS_NOTE` in `agent/mod.rs`) tells a project agent about
  the tools.

## Delivery

`Orchestrator::deliver(process, from, text)` types the message into the agent's
terminal and gives the Enter. Claude Code reads what is typed during a turn
between two tool calls, and starts a turn on what is typed while it is idle, so
one mechanism covers both. Every message goes out once and in order, by one task
per process (`drain`), which looks again every 250 ms while something waits.

| Agent | Answer | What happens |
| ----- | ------ | ------------ |
| running, input free | `Typed` | typed, 150 ms, Enter |
| the user has an unsent draft, or a menu is open | `Held` | typed once that is over |
| running, not ready for input or its status just changed | `Queued` | typed once it is ready |
| exited or stopping | `Resumed` | its session is resumed, then as `Queued` |
| exited without a session to resume, or the start fails | error | nothing |

- **Draft**: counted from the keys that go through `write_stdin`. Enter and
  Ctrl+C end it, and so do as many backspaces as there were characters. Focus
  and mouse reports, replies to queries and arrow keys do not start one. In
  doubt (Esc Esc, Ctrl+U, a backspace after the cursor moved) it stays a draft,
  so the message waits for the next Enter or Ctrl+C. Text brought back with the
  up arrow is not seen as a draft.
- **Menu**: Claude Code's own `waiting` status, which covers permission prompts,
  questions and dialogs. An agent that reports nothing (Windows, WSL, Auggie) has
  one when the UI saw it, or when its output does (`menu_open_after` in
  `subagent.rs`), so also in a terminal nobody opened. The sign is the line of
  keys under a menu, or the question with its options; the question alone also
  stands in ordinary answers. For Claude Code the menu is gone once its footer is
  back. Auggie prints nothing that says so: there Enter, Esc, Ctrl+C, 1 or 2 from
  the user ends it. In doubt it stays open and the message waits. Keys typed into
  a menu do not count for the draft. The menu is checked again right before the Enter, which would otherwise choose from it: the text
  then stays in the input box and gets its Enter when the menu is gone. If the
  user meanwhile sends or clears the box, that settles the message; if they add
  to it, it goes out with their own Enter.
- **A write that fails**: the Enter only follows text that was written whole. With
  nothing written the message is typed again at the next look. A part stays in the
  box like a draft of the user's: the message is `Held`, without an Enter, and is
  typed whole once the box is empty.
- **Ready**: Claude Code has reported a status in this run. Without one a hook
  that fired is enough after 10 s; without both, messages stay queued, since an
  Enter could accept a startup dialog. For an agent that reports nothing:
  bracketed paste is switched on, or it has run for 10 s. In every case not while
  the folder-trust dialog is on screen.
- **Just started or ended a turn**: a message that lands while Claude Code sets up
  a turn may not be read during that turn, and holds up those after it until the
  turn ends (seen once on 2.1.358; the cause is inferred from its transcript). So its status must be at least 2 s old; until then
  `Queued`.
- **Typing at the same moment**: `write_stdin` waits while a message is being
  typed (300 ms), so the user's keys land after it.
- **Exit**: messages that still wait stay queued and go out on the next start,
  whoever starts it. Removing the agent, closing the project or quitting Podium
  drops the queue; what a job's agent did not hear is queued again once it is
  [back](#lifecycle).
- **Who it is from**: `worded` holds the wording. `You` is the bare text, so a
  message like `/compact` runs as a command. `Colleague` gets one line that says
  it is information and not an instruction from the user, and every line of the
  text is quoted with `> `. Any other sender starts with `[Podium]`. Control
  characters are dropped, and a message that ends in a backslash gets a space
  after it: right after one, Enter is a line break.

What is left open: a menu that opens within the moment before the Enter, before
Claude Code has written its status, still gets that Enter; and with vim keys on, a
message typed in normal mode is read as commands.

`tests/delivery.rs` has a test with a real Claude Code session, run by hand:
`cargo test -p podium-core --test delivery -- --ignored --nocapture`.

## Overlap

`orchestrator/overlap.rs`: agents on jobs that changed the same file of one
repository are told so once, and their jobs are linked. `watch_overlaps` looks
every 2 s whether an agent's turn ended and then checks that repository, at most
once per 30 s; an end in between is checked when the time is up. A repository with
two or more jobs to compare, one of them at work, is checked every 60 s anyway:
a job is often one long turn. Git runs on a blocking thread, only reads and runs no
hook, `core.fsmonitor` or filter: an agent may have written what those start.

- **Which jobs**: `working` or `needsYou` with a running agent, and `ready`. A
  `ready` one still counts after its agent ended when it worked in a linked
  worktree that is still there (its place is in memory only). Worktrees of one
  repository count as one (`--git-common-dir`), and a file is its path in there.
- **Which folder**: the worktree the agent made with `create_worktree` (kept with
  the job, so also after a restart), else the
  folder its last `Stop` hook named, else where it started. One told to make a
  worktree that has none yet counts nowhere, and so does an agent that can only
  read: what changed in its folder is the user's.
- **Which files** (`worktree::changed_files`): what is not committed, untracked
  files and both names of a rename included, unless it was last touched before
  the job was made. In a linked worktree also the commits since then that no
  other branch has.
- **Same folder**: git cannot tell two agents in one checkout apart, on a job or
  not, and the hooks do not report edited files. So nothing is said about either.
- **Told**: one message to each agent at work through `deliver_if_running`, which
  never starts one, again only when a file is added. One whose job is `ready` gets none: it would start working
  again. Nor does one that waits for the user's `Go on`; it is told at a check after
  that. What was told is kept in memory, so once more after a restart. An agent
  on a colleague's job reads "another job", without the title or the tools; the
  title of a colleague's job is "A colleague's request", as in `job_list`, which
  shows no status line and no files for it either: its agent wrote those after
  reading what they asked. A message names only files that both agents changed.
- **Gone**: the links are set anew on every check and drop at once when a
  job is `done` or the agent of one at work stops. They keep a job's place in the
  list (`JobStore::set_links`) and are cleared on load.

`job_list` runs the same git commands when it is called. `job_handover` adds the
note to the other job's thread as Podium's and delivers it quoted, under a label
that says it is not an instruction of the user. At most 5 an hour per job, 2000
characters, and only to a job at work with a running agent: a note starts none.
Never to a job of a colleague: what its agent answers can go out without the
user, so the note belongs in the result of the one that has it. `respawn_agent`
refuses that agent for the same reason. No tool lets one agent type to another.

What git cannot show is wrong here too: the user's own edits in a folder while an
agent works there count as that agent's.

## Store

`jobs.json` in the app data dir, newest update first, written atomically and
for the user only (0600) on every change. A failed write changes nothing. A
missing file is an empty list. Any other file that cannot be read (corrupt, or from a newer version) is moved to
`jobs.json.bad`, replacing an older one, and the list starts empty; if the move
fails, jobs stay in memory for that run so the file survives. This deliberately
differs from other lists, which start over in the same file: a job is the user's own
request.

- On load every `agent.processId` and `project.id` is cleared, because both are
  new each run.
- Caps: 200 jobs, beside 100 [runs of routines](routines.md#what-becomes-of-it) (the oldest `done` goes first; a job that is not done, or whose agent
  is still there, is never dropped, so the list can grow past it), 200 entries per thread, 16 KiB per entry, 6 options of 80 characters,
  2000 characters per question, 200 for a status line or name. Too long, what
  the user types or an agent hands in (result, question, option, note, reply) is
  refused before anything changes, and the error says what to do instead. A
  colleague's message cannot be refused: past 4000 characters the message check
  cuts it and says so at its end. Status lines, titles and Podium's own lines
  are cut.
- A thread at its cap (`trim`) never loses the request, what is `held` or
  `unheard`, or the entry of an open question or a draft. With more of those than
  fit it goes over the cap. While 200 entries wait, no more of a colleague's come
  in (they stay unread in Slack or Teams, and a next check brings them), so a
  thread stays under about twice the cap.
- Text from anyone but the user is untrusted: control characters except newline
  and tab are stripped on the way in. What the user typed is kept as is.
- Job text is never logged.

## Events

`JobsChanged` (`jobs:changed`) and then, if the change added an entry,
`JobEntryAdded` (`jobs:entry`). Both are published under the store's lock, so
they arrive in the order the changes happened.

In the frontend `src/state/jobStore.ts` follows them (subscribed in `App.tsx`).
A snapshot or entry that lands while a load is in flight wins over that load.

**Typed and not sent** is in `src/state/draftStore.ts`, never in a component: Esc,
Back or a click beside the window unmounts the field. It is dropped once it was
sent, answered or dismissed. An own answer belongs to the id of its question. A
changed message to the colleague (`Edit`) also has the text it was made from, and
says that it is not sent yet. When the agent replaces its draft, which gives that
a new id, `carryEdits` takes the user's text along and the newer one stands below
it. Esc in one of these fields ends the edit and calls `preventDefault`, so the
thread stays open.

## Dispatch

`orchestrator/dispatch.rs` gives a job its agent; `router.rs` is the one model
call it may make. The app calls `start_dispatcher` once at startup. Every job is
dispatched in a task of its own, so jobs never wait for each other, and only one
task runs per job. A message that arrives meanwhile is picked up when that task
is done: it routes again, or passes the message on to the agent.

In this order, each step from the job as stored:

1. **Untrusted colleague**: no model and no agent until the user clicks `Start`
   on a question that quotes the request. So it is for a job that started on
   trust when that is gone; looked at again right before the agent starts. Only the user's own entries count as
   an answer, and here only that exact text.
2. **Place**: the job's own project, without a model call. Otherwise the router
   picks a project, `office` (no project) or `unsure`, which asks the user.
3. **Autonomy**: under `propose-all`, or for a colleague's job, ask
   `Start` or `Cancel`, unless it only looks something up for the user. Picking a project in a question is a yes in itself.
4. **Start**: `spawn_agent` with the project's own settings, or `start_subagent`
   for `office`. Then `job_set_agent`. One that takes over from another keeps its
   name and colour. In a git repository the agent is told to
   make its own worktree before its first code change when the setting *suggest
   worktree* is on or another agent runs in that project; otherwise it works in
   place. It never asks the user about one, unlike an agent they start. An agent
   on a colleague's job gets no worktree instruction.

An answer is a button's text or the name of an open project. That name comes from
the repository's own `podium.yml`, so one like a button or like the router's own
words (`RESERVED`) is offered with its path behind it, as double names are.
Anything else is more context: route again with the whole thread. `Cancel` makes
the job `done`.

Any failure is a `podium` entry in plain words plus a question with `Try again`
and the open projects. A job that a previous run left without an agent gets the
same question at startup; nothing starts unasked.

A save of `jobs.json` that fails does not leave a job `starting`. A status line
that cannot be saved, and the note about rules left out, are only logged. Any
other error gives the same question, or ends a run of a routine as failed
(`say_not_started`). While that cannot be saved either, it is tried again every
few seconds, until it is, the job has an agent or a question or is gone, or
Podium quits. The job counts as being dispatched all that time, so what is
written meanwhile goes into the thread and starts no second agent.

**The router** is `claude -p` on Haiku with no tools, MCP servers, hooks or
`CLAUDE.md`, in an empty folder (`router-workspace`): 25 seconds a try, two
tries, killed at shutdown, at most 3 at a time. It gets the thread without what is
[withheld](#intake), the open projects and the
[rules](assistant-rules-and-check.md#rules) that count everywhere as
numbered lines, all as JSON data. `parse` takes only projects and line numbers
that were offered; an answer that makes no sense is `unsure`. `live_routing` tries
the prompt on the real model (ignored by default). `kind` `routine` goes to
[a helper of its own](routines.md#asking-for-one).

**Rules.** The router picks the rules that apply to the job. An agent gets those
of its project first, then the others, as they are when it starts, without those
the router saw and did not pick (`passedOver`): one switched off since no longer
counts, one added or changed since goes along. At most 8 KiB goes along. A job of a known
project never saw the router, so it gets all of them; only when they do not fit is
the router asked, and then only its pick of the rules counts (`pick_rules`). If that
call fails the agent starts with what fits. The thread says once how many were left
out.

**The agent's prompt** starts with the user's exact words. Podium's part follows
under a label: later messages (24 KiB, the newest first; what did not fit and the
agent still has to get is typed once it runs), attachment paths, the
rules, and how to report back. An agent that takes over from another also gets what
that one wrote. Two exceptions put the label or a heading first: a
colleague's request, which stands between lines with the job's id so it cannot
pass for the user's, and a request starting with `-`, which the CLI would read as
an option.

At most 5 files go with a job, a text up to 100 kB and an image up to 5 MB. One past that stays behind and the thread says so. A path with control
characters is refused. Inline images and texts are saved as
`job-files/<job id>/<n>.<ext>` beside `jobs.json`, 0600, and removed when the job
drops off the list.

The agent reads that folder and the paths the user attached without asking
(`readable_files`, allow rules in its `--settings`). The rules are part of the
launch and never change while it runs, so the folder is in them from the start,
also when it is empty. With the user's own `--settings`, or on Auggie, it asks.
`live_job_files` tries it on the real CLI (ignored by default).

The prompt travels on the command line. On Windows that has 32,767 characters,
so a longer one goes to `<process id>.md` in that folder and the agent starts
with one line that says to read it (`prompt_by_file`, on every start that has a
prompt on the line, a restart by hand included). The same for a `claude.cmd`
of the user's own, whatever the length: `cmd.exe` stops at 8,191 characters or a
newline and acts on `&`. An npm shim is seen through to its program
(`npm_shim_target`), and `check_batch_args` refuses what is left. macOS and Linux
have room, so there the agent always gets its prompt itself.

## Lifecycle

`orchestrator/lifecycle.rs` keeps an agent on its job, whatever happens to the
terminal behind it. `watch_jobs` starts the watch, once, after the settings and
jobs are loaded and before a project opens. It looks every second and at every
exit, so a prompt or a crash is on the job within a few seconds. The timings are
in `JobWatchConfig`.

**What has to survive a restart is in `DispatchNotes`** ([Shape](#shape)):

| Field | Meaning |
| ----- | ------- |
| `unheard` | entries the agent still has to get. Set in the same write as the entry, cleared when it is typed. So a message reaches the agent exactly once, also when Podium closes in between |
| `answers` | which question a late answer belongs to, for the wording |
| `owes` | whether the agent still has to finish with a result or a question, and whether it was told so |
| `go_on` | it was cut off in its work |
| `stopped` | the user stopped it, at work or with a question open, and did not have it go on since: see [Who stops and starts an agent](#who-stops-and-starts-an-agent) |
| `asked` | what a question of Podium's own was about. `Resume`, `Prompt` and `Silent` are the ones here; the button of a `Resume` is for Podium and never reaches the agent |

### Who stops and starts an agent

While `stopped` is set Podium does not bring the agent back (`resume_job_agent`,
`revive`) or give it anything from the thread (`JobStore::wants`), a colleague's
message waits for the user, whoever wrote it, and nothing goes out to them by
itself. Every way of the user's own goes through a `user_*` function or a method of
the job, so a new button only has to call one of those. With a result there it
does not count: that is tidying up, unless a message still has to get to the agent.

A stop is the last word, also while the agent is coming back or restarting: every
start for a job looks at `stopped` in `do_start` (`unless_stopped`), under the lock
the stop is noted under. A refused start asks the user nothing (`resume_failed`).
Not refused: a start the user or an agent asks for after the stop, and an agent
that only stands there again with its project (`stands_there_again`).

A stop is noted while the agent is still in
the list and under its lock (`user_stops`): the watch takes an agent that is gone
off its job, which nobody finds by that process any more. An agent whose job does
not name it yet (it was started a moment ago) counts as well.

| Action | Who | Counts as the user's |
| ------ | --- | -------------------- |
| Stop in a helper's terminal or a desk's menu (`process_stop`) | user | stop (`user_stop_process`) |
| `/exit`, or Ctrl+C or Ctrl+D until it ends, in the terminal | user | stop (the watch) |
| Remove from the sidebar, Close on a desk (`process_remove`) | user | stop (`user_remove_process`) |
| Remove a project from Podium (`project_close`) | user | stop, of every agent in it (`close_project`) |
| Resume, Restart (`process_start`, `process_restart`) | user | start |
| A turn typed in the terminal | user | start (`user_took_over`) |
| Write or answer in the thread, `Go on`, reopen, allow changes | user | start |
| `Ignore`, `Cancel`, *Don't send* on a draft, looking at a result | user | neither: the agent stays as it is |
| Esc or one Ctrl+C in the terminal | user | neither: only the turn ends |
| `stop_process`, `restart_process`, `respawn_agent`, `remove_process`, `start_process` | an agent, over MCP | neither |
| A crash and the restart after it; ending after a result, or 10 minutes after `done`; the new process after allowing changes; tidying up exited agents | Podium | neither |
| Quitting, and the agents that come back with the project | the user quits, but not this agent | neither: one they had stopped stands there again and is told nothing |

A job cannot be archived or removed, and nothing stops all agents at once but
closing the project and quitting.

**Bringing it back** (`resume_job_agent`, also behind `job_send` and
`job_answer`). One lock per job, so two messages cannot start two agents. The
first that works:

1. It runs, or waits in line for a slot.
2. Its process is in the list: start that, on its session.
3. The process is gone: a new one on the job's `sessionId`, same name and colour.
   A closed project is opened first.
4. No session any more: a new agent with the whole thread, and an entry that says
   so. An office agent goes through `resume_office_agent` ([Office](#office)).
5. It cannot start: a question with `Try again`. The message stays stored and
   goes out later.

Its session is the one a `/clear` moved it to: stopping, removing, closing the
project and quitting all ask the CLI for it first (`follow_sessions`).

One that comes back on its session is told about a worktree again only when it was
told to make one and did not yet (`worktree` is `Due`); else its launch line leaves
that out (`RestartCommands::resume_on_job`, also for a restart by hand).
`create_worktree` makes it `Made`. Every start in a project is built by `job_spawn`:
the name, colour and worktree of the job, and never an offer of a worktree in the
terminal. Its rights, files, model and effort follow in `spawn_agent_core`. The one
exception is a restart on the same row, which runs the line it had. By hand and
without a session to go on with, that line starts with the whole thread instead of
the first prompt (`tell_thread`), and leaves the worktree to make out when the one
that was made is still there; the thread says that a new agent took over.
A new agent goes through `spawn_job_agent`, so by
the rules for any new one, with one exception: while the worktree of the one before
it is still there, it is not told to make one but to look at what is in that folder
and go on there (not on a colleague's job). When the rules never were picked and do
not all fit, the router picks them first (`pick_rules`). The job stays locked during
that call, so a message sent meanwhile, or opening its project, waits for it.

`respawn_agent` on the agent of a job does the same (`respawn_on_job`): the new one
gets the whole thread with the answer after it, the to-dos of the old one, and its
row. It is refused while the user has the agent stopped.

Then it gets what is `unheard`, in order. Entries that are `withheld`
([Intake](#intake)) are skipped on every one of these ways. A job without an agent
goes to the dispatcher, so one that waits for `Start` starts nothing. A reopened
job has nothing unheard: its agent comes back and waits.

While a `Try again` or `Go on` of Podium's own (`Asked::Resume`) is open, or waits
behind a colleague's held text, the agent is told nothing (`JobStore::wants`), also
not what the user wrote before that: any message would have it go on. The button, or
anything new the user writes, gets it all of that, in order.

That question closes as soon as the agent goes on without it (`JobStore::goes_on`):
after a start or restart by hand, a respawn, a trusted colleague's message, a turn
typed in its terminal, or a question or result of its own (`went_on`). It then gets
what the button would have got it; after a typed turn, a question or a result not
that it was cut off. The question stays when the agent only stands there again with
its project. A question of the agent itself, or about a colleague's held text, is never closed this way.

**What the watch does** for a job with an agent:

| Seen | Then |
| ---- | ---- |
| it waits in its terminal | a question with `terminal: true` and no options. It goes by itself with the prompt, leaves nothing in the thread, never replaces an open question, and is not asked about the agent the user looks at |
| idle for 20 s, still owing a result | one message to finish with `job_done` or `job_ask`; after another 20 s the terminal question "The agent stopped without a result." Once per message. Not after the user started a turn in the terminal, and not while a helper or shell of it runs |
| exit nobody asked for, at work or with a message it did not get | resumed once ("Restarted after a crash") and told to go on; a second one within 10 minutes asks `Try again` |
| stopped on request, or `/exit` | the status line "The agent is stopped. Write something to go on.", and nothing is owed any more |
| it runs while the job says that | whoever started it: that line goes and it owes a result again (`runs_again`). Not on a `ready` or `done` job, which never says so |
| at work without an agent (below) | what is wrong |
| `done` for 10 minutes and idle that long, or `ready` for a run of a routine | its process goes, the session stays with the job. Not with a draft or message waiting, or on screen. An office agent already ends with its result |

**A job that says "Working" has an agent** that runs, waits in line, or is being
started right now (`on_its_way`). `Watch::on_alone` keeps that rule for every way
to lose one: a job that breaks it for a whole tick gets a question with the error
and `Try again` when its agent could not start, one with `Go on` when it was cut
off, and else the line "The agent is stopped…". With a question open to a
colleague the error goes in the thread, with that same line. An agent of an
earlier run gets `project_wait` (a minute) to come back with its project. The test
`a_job_says_working_only_with_an_agent_that_is_there_or_on_its_way` goes through
every state of a process and a helper: add a new one there.

A prompt is read as in [Delivery](#delivery): what Claude Code reports, else what
the UI or the output shows.

**After a restart of Podium** a remembered agent is linked to its job by
`sessionId`. One that was stopped only stands there again: the line goes, but it
owes nothing, since nobody asked it to go on. At work less than 12 hours ago: told to go on. Longer ago, or with
"remember sessions" off: a question with `Go on`, and until its answer the agent is
told nothing. A question that was open stays, and the agent of a `done` job stays away.

What is left open:

- An agent without sessions (Auggie, or one whose own arguments pick the session)
  does run its first line again when it is restarted by hand. A message on the job
  gives it the whole thread.
- An agent that reports no state (Windows, WSL, Auggie) is not told that it
  stopped without a result: it may sit at a prompt nobody saw, and the Enter would
  answer that.
- While a question to a colleague is open, a prompt in the terminal is not shown
  on the job. The desktop notification for a waiting agent still comes.
- "Within 10 minutes" is counted per run of Podium.

A run with the real CLI, by hand:
`cargo test -p podium-core --test lifecycle -- --ignored --nocapture`.

## Office

A job without a project gets a [helper](helpers.md): a Claude Code agent in a
folder of Podium's own, at most 4 at a time. `orchestrator/office.rs` keeps it on
its job.

A `lookup` only reads: apart from the job tools its route has only read-only
tools. The server decides by the caller's key on every call.

- **Ending**: `job_done` stores the result and then ends the helper: the slot is free at once, the next in line starts, the
  session stops after the 5 s grace. A follow-up in that grace brings the agent
  back instead of being typed into a session that is about to go.
- **Waiting in line**: `WAITING_IN_LINE` as the job's status line, until the
  agent starts or is cancelled (`Hub::left_line`). It only clears that text,
  never what the agent wrote.
- **Coming back**: `resume_office_agent(&job)` starts the agent on its session
  again with the same rights, name and colour, in line for a slot like any
  other, and returns its process, a new one, which the job then names. It
  tells the agent nothing. An agent that is still there is returned as it is;
  one that is stopping is waited for, so two never run on one session. Its old
  row goes, so the job has one. Only the kind is stored for this
  (`DispatchNotes.office`); the rights follow from it.
- `CoreError::SessionNotFound` when there is nothing to come back to: no
  session, no transcript of it, or its last resume crashed. `jobs.json` can be
  edited and the id lands on a shell line, so it must also look like one.

`live_office` tries it on a real Claude Code session, run by hand:
`cargo test -p podium-core --lib live_office -- --ignored --nocapture`.

## Intake

`orchestrator/intake.rs` puts what the
[routine check](assistant-rules-and-check.md#external-sweep) found in
Slack and Teams on jobs. The words come from strangers, by way of a model that
read them, so everything here is decided in code from the ids it copied.

**Which job.** One thread is one job. The key is source + conversation + thread,
compared exactly; without threads (direct and group chats) the thread is the
conversation. There a message joins the job up to 24 hours after its last
update, a later one starts a new job. The short line the check gives is the
title, and the router does not replace it. Messages of one person in a row
become one entry.

**Who said it.** The first sender is the asker (`Intake.asker`, their id). Text
of anyone else in the thread starts with "From <name> (<id>), someone else in
this conversation:", also when they use the asker's name. `Orchestrator::is_trusted`
(source, sender id) says who is trusted: see [Who asks](#who-asks).

**Once.** `Intake.heard` keeps the id, time and sender of each message, written
in the same change as its text. A message is known by its id, or by its sender
and the second it was sent, in any job of that conversation: a time in another
format or another thread id from the model does not bring it back.

**A colleague's text waits for the user** (`DispatchNotes.held`) unless they are
trusted or it is a follow-up of the asker, whom the user let in, for an agent
that is running on an unfinished job and does not wait for the user's `Go on`.
From anyone it waits once the user [allowed changes](#who-asks), and while the
user has the agent [stopped](#who-stops-and-starts-an-agent):

| Job | Question | Yes | No |
| --- | -------- | --- | -- |
| no agent, not finished | `Start` / `Cancel` / `Start, and always for <name>` | to the dispatcher | `done` |
| no agent, only someone else's text is held | `Go on` / `Ignore` | to the dispatcher | to the dispatcher without it |
| finished | `Go on` / `Ignore` | the same agent, else the dispatcher | `done` |
| agent not running or waiting for `Go on`, or changes allowed | `Go on` / `Ignore` | the agent gets it, and comes back for it | as it was |

- **The rule**: what a colleague wrote is always in exactly one place: `held` with
  the question about it open, `unheard`, with the agent, or refused by the user
  (also by cancelling or answering it there). `jobs/colleague_messages.rs` checks
  that after every step of random walks over what can happen to a job, and that
  `asked` always goes with the question that is open or put aside, and that nothing
  reaches an agent while `Asked::Resume` is one of those. Add a new way to change a
  job there too.
- The question quotes everything that is held, and says "… (more in the thread)"
  where it was cut. The thread leaves the quote out when the entry right above
  the question is exactly that text (`withoutQuote`). New text means a new question, so a click on the old one is
  refused. The answer is settled in `JobStore::answer`, in one write.
- Only the text of a button, as the answer to that question, lets it through.
  Anything else the user writes goes to the agent without it, and the thread
  says so; without an agent the question comes again.
- What the user refused moves to `DispatchNotes.refused`. **Anything that builds
  a prompt from a thread must skip entries for which `DispatchNotes::withheld`
  is true.**
- A question of the agent's own that was open, or that it asks meanwhile, comes
  after it (`Asked::Colleague.before`). One of the dispatcher's own does not open
  while a text is held: it asks that again.
- An agent that finishes meanwhile leaves the question open.

**After a broken `jobs.json` or `agents.json`** the check finds the messages of
the last two days again, or the wrong people are trusted. `assistant.lostAt` is
that moment: a message from before it waits for the user whoever wrote it, and
nothing goes out by itself on a job that has one. The user is told once
(`notices_take`, a toast that stays). The assistant stays on only when what is left of `agents.json` says that
it was.

**Answered by the user.** A message that no longer waits closes its job as
`done` with "You answered this yourself.", if no agent is on it. That takes
proof: what a tool answered in this check has the id of the job's last message,
and that answer or its call names the conversation (`Waiting::saw`). So the model
had it in front of it and still did not list it. Not when the
check failed or was partial (an entry was malformed, or it held 30 messages),
when what was listed then is not listed now, or when the message is near the end
of the 2 day window. If a later check does find it again, the job reopens; if the
user reopened it, it is not closed a second time.

**Defences at the boundary** (`jobs.rs`), for every text, name and title of a
colleague:

- `visible` takes out the characters nobody can see (also from what an agent
  writes for a colleague): the user must see all of what they approve. The UI
  shows a colleague's text, and Podium's question that quotes it (`quotes`), as
  plain text: Markdown hides link targets and comments. The bubble above a desk
  has no answer buttons for such a question.
- Another account with the same name, trusted or known, is named in the question
  and in Settings (`trust::name_key`). Not a look-alike in another alphabet.
- Claude Code puts the file of an `@path` in the prompt by itself, without a
  tool or a permission. `defuse` puts U+200B after every `@` that does not follow
  a letter, digit or `_`. **In a prompt only what the user typed goes without it**,
  on their own jobs too: `worded` does it for every message that is not theirs,
  `ThreadEntry::in_prompt` for a thread (also for the words of a button), and the
  rules, a to-do's or scratchpad's text and what an agent gives `spawn_agent` or
  `respawn_agent` get it as well. The paths of attached files stay exact. The router's message has `\u0040` for every `@`, also in
  the user's own text.
- A colleague's answer to `job_ask` is worded like a delivered message, so it
  does not read as the user's.
- 4000 characters per message, 30 new messages per check (the rest comes with the
  next), 200 unfinished jobs from colleagues (above that a message makes no job;
  one warning per check), 200 messages that wait on one job (the same), 3 router
  calls at a time. A full [thread](#store) loses the colleague's oldest entries
  first that nobody has to see any more, and they never push out the user's.
- `askerOf` marks a name that passes for someone else's ([Shape](#shape)).

What code cannot see: a message can talk the checking model into another
conversation id, sender id or text. Then it lands in the wrong thread, but still
waits for the user's yes, with its text in the question. The exception is text
under the id of someone trusted, or of the asker while the agent is at work: that
reaches the agent, but only while that just reads.

## Who asks

Whoever asks decides what the agent may do. Podium enforces that in how it starts
the agent and on its MCP server; the prompt only explains it.

| Who asks | Work starts | The agent may |
| -------- | ----------- | ------------- |
| the user | at once | what the user's settings allow |
| a trusted colleague | at once | only read and look things up |
| anyone else | when the user says so | the same: only read |

**Trust** (`trust.rs`, `orchestrator/trust.rs`) is a list in the assistant
settings: source, id, name, the conversation it was given in and `autoAnswer`.
A colleague is matched on source and id, never on the name. It is looked up on
every message, so a change counts at once, also for jobs that are there;
`origin.trusted` only says that the job started without the user.

- The writer decides, not the job: text of an untrusted person is held on
  anybody's job, also with an agent at work. Once the trust is gone, a job that
  started on trust alone holds what its asker writes as well.
- `Start, and always for <name>` and Settings → Assistant → Colleagues both trust
  by job (`trust_colleague`), so an id is never typed. Nothing over MCP leads there.
- The id was copied by a small model from what strangers wrote, so it can be
  wrong on purpose. Good enough to start an agent that only reads. Before
  anything goes out by itself, ask `may_answer(source, sender_id, conversation)`:
  trusted, switched on, and the same conversation.
- A colleague's job without a project is confirmed like a `full` one, whatever
  `kind` the router says. None of the user's rules go into its prompt,
  picked or not, nor those of the project.

**Only reading.** `spawn_agent_core` reads the rights from the stored job
(`JobSummary::only_reads`), so a start, resume, respawn and restore all get the
same; a crash restart runs the same command. A remembered session whose job is
gone is not restored.

- *Launch* (`subagent::only_read_args`): `--restricted`, `--strict-mcp-config`,
  `--disable-slash-commands`, `--tools Read,Grep,Glob,ToolSearch`,
  `--permission-mode dontAsk` (refuses what no rule allows) and a deny list. Of
  the user's and project's own args only `--model` and `--effort` stay: some of
  the others would add up with Podium's instead of losing to them.
- *Files*: `--restricted` keeps the file tools in the project folder, or in
  `<assistant workspace>/colleagues/<job>` without one, symlinks included. The
  job's own `job-files` folder comes with it (`--add-dir`) when it exists, unless
  the project folder holds Podium's data; never a path from the thread.
  `agent::only_read_settings` denies the usual places of secrets inside it
  (`SECRETS`: data by name and extension, not code such as `credentials.rs`) and
  Podium's data, both as written and by its real path: a rule only knows how a
  path is spelled. Only an agent that works in a folder below that data, as in the
  office, goes without the rule on it, which would cover its own folder too. No
  `CLAUDE.md`, auto-memory or hooks of the user.
- *MCP*: only `job_update`, `job_ask` and `job_done`, on every route
  (`PodiumTools::refuse`, `list_tools`) and in the allow and deny rules. What the
  agent reads can end up with the colleague, so no terminals, to-dos or notes.
- *CLI*: always Claude Code, 2.1.248 or later (an older one refuses to start),
  whatever adapter is the default; it cannot be enforced on Auggie. When it is
  missing the job asks the user.

Known limits: a shell alias or function called `claude` that adds flags is outside
Podium's control; the user's own deny rules do not load.

A choice of the user's (December 2026): it reads in the project folder itself, not
in a clean copy, so uncommitted work and files git ignores are there as well, and
can end up in what goes to a trusted colleague by itself.

**Seen by others.** Its agent is named after the title of their request, and its
terminal is about it. So over MCP it is "A colleague's request" to everyone, in
a process and in the agent a to-do or scratchpad is assigned to
(`PodiumTools::shown`, `unnamed`), and `get_process_output` of it is refused to
all but itself, external apps included, also once changes are allowed
(`ManagedProcess::for_colleague`). A worktree it makes then has the name it
chose, as in git.

**Allow changes** (`job_allow_changes`, only from the UI) sets
`changesAllowed` for the job. The agent is stopped and comes back on the same
session with the rights of the user's own jobs, and reads so in a message from
Podium, since a resumed session keeps its first system prompt. Nothing a
colleague writes changes it. From then on every message of a colleague waits for
the user, also from the asker and from someone trusted: that trust was for an
agent that only reads. So does what they wrote before that the agent did not get
yet.

**Merges, tags and force pushes** come back to the user on every job, their own
included. Force pushes and pushing a tag are denied (`PUSH_DENY_RULES`, for every agent: see [Pushes](processes-and-agents.md#pushes));
merging, `git tag` and making a release are `ask` rules (`JOB_ASK_RULES`), which
also hold in `bypassPermissions` and show on the job as a question. With the
user's own `--settings`, all of them go along as `--disallowedTools`. The rules
match the command's text, so another spelling gets past them. Not on Auggie.
Over `gh api` and `glab api` only what merges (a path ending in `/merge` or
`/merges`, the GraphQL mutations) and what writes a tag or release is asked, so
reading them is not. A write is told by its field (`tag_name`, `ref=refs/tags/…`,
`object`, `draft=false`), the mutation (`createRef`, `releaseCreate`,
`tagCreate`, …), or `-X`/`--method`/`--input` next to a tag or release path.
Still past it: a body or `ref` read from a file with an unrelated name, flags
glued together (`-iXPOST`), a change to an existing release through `-f` alone,
and anything that is not `gh`/`glab` (`curl`).
`git tag` is asked as a whole, since a tag can have any name; the agent is told
to read tags with `git for-each-ref` or `git describe`.

`live_colleague` tries it on a real Claude Code session, run by hand:
`cargo test -p podium-core --lib live_colleague -- --ignored --nocapture`
(`PODIUM_LIVE_PLACE=office` for one without a project).

## Outbox

`orchestrator/outbox.rs` writes back to the colleague who asked, in the thread
they asked in. `JobSummary.outgoing` holds what goes out or went:
`{ id, kind, text, state, why?, auto?, at, question?, entry? }`. The UI shows
source, kind of conversation and both ids below a draft and a request.

| `kind` | When | By itself | Otherwise |
| ------ | ---- | --------- | --------- |
| `onIt` | an agent started; once per thread in 24 hours | trusted, here | nothing |
| `question` | `job_ask` to `colleague` | trusted, here, one-to-one, at most 500 characters | a draft |
| `answer` | `reply` of `job_done` | `may_answer`, one-to-one | a draft |
| `waits` | a question has waited 15 minutes for the user; once per job (`said_it_waits`) | trusted, here | nothing |

"Here" is the conversation the trust was given in. One-to-one (`trust::Room`) is
`D…` in Slack and `…@unq.gbl.spaces` in Teams: an agent wrote the text after
reading a stranger's, and in a channel others read it and can write in the
colleague's name. Neither a question nor an answer goes by itself once the user
allowed changes on the job, or stopped its agent and did not have it go on
since. `trust::way` decides, when it
is made and again when the post is let through. Nothing goes by itself while the
assistant is off, or after 10 in the last hour over all jobs. A draft waits for
the user, also when it could go by itself later.

**No news that is old.** The 15 minutes of `waits` count while the trust is there
and the assistant is on, without a break and in this run of Podium
(`Outbox.waiting`). So trusting someone, switching the assistant on or a restart
sends nothing about what was open already, only about what still is 15 minutes on.
An hour after the question it is not said at all. `way` looks at that once more
right before the post, and that the question is still open: a laptop can sleep in
between. An "On it" that is an hour late is dropped too; it is only made at the
moment an agent starts, and a draft is only looked at when it is handed in, so
neither catches up.

**Settings.** `assistant.onItText` in `agents.json` (0600; Settings → Assistant →
Colleagues; empty = no "On it") and each colleague's `autoAnswer`.

**One post, enforced outside the model.** Slack and Teams are only reachable
through the MCP servers of the user's own CLI, so each message is one
`claude -p`. It has no built-in tools; its input is JSON with `\u0040` for `@`,
so no `@path` is read. `permissions.ask: ["mcp__*"]` goes before every `allow` and
holds in every permission mode, and `--permission-prompt-tool` sends the question
to Podium (`gate.rs`, `/mcp-gate`, with a key per attempt in a 0600 file). `may_post`
lets one call through: a tool in `SENDERS` in which every value is the
conversation, the thread or the text, byte for byte. The user's hooks are off
(`disableAllHooks`): one could change a call or answer in Podium's place. When
Podium cannot be reached, the CLI refuses the call.

- The place comes from the job's `origin` and must look exactly like an id of
  that source (`Address::of`). A message in a Teams *channel* needs a team id,
  which a job does not have: only chats. In a Slack channel only in a thread,
  or it would be a new message to everybody. Without a place the UI only offers
  a copy (`canReach`).
- *States*: `draft` → `sending` (stored before the CLI starts) → `posting`
  (stored before the call is let through) → `sent`. `sent` needs that call's own
  success (`judge`: an error of the call or at the top of its answer, never a
  text further down); `failed` means certainly not posted. Anything else is `unknown`, and only
  the user sends that again. After a restart `sending` is `failed` and `posting`
  is `unknown`.
- *Text*: `harmless` takes the mentions out of an agent's text, and for Teams the
  tags, when it is handed in, so the user sees what goes out. What the user types
  is left as it is. `SIGNATURE` is the last line of every message.
- *Questions*: one that is over is dropped when it did not go out. When the
  user does not send it, the agent reads so in a message.
- *Loops*: the routine check is told that messages with that last line are the
  user's own and count as a reply, if the user's own account sent them: anyone
  can type that line. `JobSummary::sent` skips one that it lists
  anyway, and a job on which Podium wrote is never closed as "answered".

Known limits: a tool that a connector marks as "always ask" cannot run without a
person, so it ends as `failed`. A server with other tool names is not known: add
it to `SENDERS`.

`live_every_call_comes_to_podium` proves the gate on the real CLI with a fake
Slack server. `one_real_message` sends one to the conversation in
`PODIUM_OUTBOX_CONVERSATION`. Both are run by hand, with `-- --ignored`.

## Seams

`deliver` runs after the message is stored and an answered question is closed,
so the user cannot retry: it answers `Ok` for what can still be delivered later
and an error only for what never will.

A tool added to `mcp/job_tools.rs` belongs in `JOB_TOOLS` or
`PROJECT_JOB_TOOLS`. The lookup route has only those in `JOB_TOOLS`.

## Routines screen

A routine makes jobs by itself or with Run now; `JobSummary.routine` says which
one a job is a run of. The screen is one `Modal` (`RoutinesModal`, mounted in
`App.tsx`, so both modes have the same one). `RoutinesButton` opens it, in the
assistant panel's header and on the front desk beside the tray; `RoutineLink` on
a job's card and thread opens one routine. The panel itself is too narrow for
servers with 85 tools.

- **State.** `src/state/routineStore.ts` follows `routines:changed`, like the
  jobs, and holds what is open (`at`). Its commands reject; the screen shows the
  refusal beside the button. `showJob` (`src/lib/showJob.ts`) opens a job in
  either mode; the panel takes it from `jobStore.wanted`.
- **How it went** (`lastRun`): a run that waits, still goes or failed stays in
  view when later ones were skipped.
- **Form.** The draft (`routine:<id|new>`) holds the fields of every kind of
  schedule. Saving one with a new schedule switches it on; one that was off stays
  off. Esc goes back to the list, there it closes the dialog.
- **Tools.** `useInventory` asks the chosen place and drops an answer for a place
  that is no longer chosen. A chosen tool the inventory does not have stays
  chosen, is named with the reason, and only goes when the user takes it away,
  also after a change of place. A stored routine has names only: which tools read
  is known from the inventory, and without it nothing is said to only read.
- `RoutineSummary` shows a whole routine as plain text, to read before saying yes
  to it.
- **A proposal** is decided in the thread only (`RoutineDraftCard`). A job card, a
  bubble and the front desk say what it is about and lead there. `asksYou`
  (`src/lib/jobs.ts`) counts it as a question. "Change first" opens the form on
  it (`at: { job }`); its button accepts the draft with those fields.
