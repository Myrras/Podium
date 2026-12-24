# Jobs

A **job** is one request with its own thread, shared by the user, the agent
working on it and whoever asked (the user or a colleague). It lives in
`crates/podium-core/src/jobs.rs` (types + `JobStore`) and
`orchestrator/jobs.rs` (the `Orchestrator` methods). There is no UI yet, and
the seams below still do nothing.

## Shape

`Job` = `JobSummary` + `thread`. The list and the `jobs:changed` event carry
summaries only; a thread is read with `job_get` and followed with `jobs:entry`.
Optional fields are left out of the JSON when not set. The frontend types are
in `src/ipc/jobs.ts`.

- `origin`: `you`, or `colleague` with the address to reply to and whether they
  are trusted. `job_create` over IPC is always `you`: the webview cannot claim
  to be a colleague.
- `project`: `root` is the canonical root the to-dos are keyed by, `name` a
  snapshot, so the card still reads right once the project is closed. `id` is
  set only while the project is open: ids are new each time it opens.
  `sync_job_projects` matches jobs to the open projects by `root` on every
  open, close and `set_jobs_path`; this does not touch `updatedAt` or the order.
- `agent`: no `processId` = not running; `sessionId` is what resumes it.
- `question`: at most one is open; a new one replaces it. Asking also adds its
  text to the thread as an `agent` entry. Its `id` is minted by the store, and an
  answer names it, so a late click cannot answer a newer question.
- `seen`: whether the user has seen the latest question or result.
- `attachments`: file names. The files themselves go to the dispatcher once.
- `linked`: nothing fills it yet.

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
example when the user types in its terminal. It keeps two rules:

- a question for the user is open only in `needsYou`. Any other state drops it,
  so a message (`job_send`) also takes the place of an answer. A question for a
  colleague leaves the job `working` and stays open.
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

"Passes on" above is this rule. "Tells the agent" is `deliver` when the agent has a `processId`, else
`resume_job_agent`; without an agent nothing, since the dispatcher starts one
from the thread.

## Agent tools

`mcp/job_tools.rs`, on the agents' route only (not the assistant's, lookup or
external one). Podium's allow rules for a spawned Claude Code agent include all
three, so none asks for permission; with the user's own `--settings`, or on
Auggie, the CLI's own rules decide.

| Tool | Effect |
| ---- | ------ |
| `job_update { status }` | `job_set_status_line` |
| `job_ask { question, options?, recommended?, to? }` | `job_ask`, then `job_wait_answer` for 90 s. `to` is `user` (default) or `colleague`, the latter only on a colleague's job. More than 6 options is refused |
| `job_done { result }` | `job_finish`; again after a follow-up is fine |

None takes a process or job id: the job is `job_by_process` of the caller, known
by the key in its MCP config (see
[Caller identity](mcp-server.md#caller-identity)). Without a key or a job the
call fails and points at `report_to_assistant`.

- `job_ask` returns the answer, or says to stop waiting: the answer then
  arrives as a message. 90 s stays under the 2 minutes after which Claude Code
  moves a call to the background. A call the client cancels stops waiting, so
  the answer is not lost on it. Tests shorten the wait with
  `mcp::start_with_answer_wait`.
- `report_to_assistant` from an agent on a job, about itself, is also that
  job's result, whether or not the assistant is on. Sub-agents are on no job.
- The launch prompt (`JOBS_NOTE` in `agent/mod.rs`) tells a project agent about
  the tools.

## Store

`jobs.json` in the app data dir, newest update first, written atomically on
every change. A failed write changes nothing. A missing file is an empty list.
Any other file that cannot be read (corrupt, or from a newer version) is moved to
`jobs.json.bad`, replacing an older one, and the list starts empty; if the move
fails, jobs stay in memory for that run so the file survives. This deliberately
differs from Responses, which start over in the same file: a job is the user's own
request.

- On load every `agent.processId` and `project.id` is cleared, because both are
  new each run.
- Caps: 200 jobs (the oldest `done` goes first; a job that is not done is never
  dropped, so the list can grow past it), 200 entries per thread (the first,
  the request, always stays), 16 KiB per entry, 6 options of 80 characters,
  2000 characters per question, 200 for a status line or name.
- Text from anyone but the user is untrusted: control characters except newline
  and tab are stripped on the way in. What the user typed is kept as is.
- Job text is never logged.

## Events

`JobsChanged` (`jobs:changed`) and then, if the change added an entry,
`JobEntryAdded` (`jobs:entry`). Both are published under the store's lock, so
they arrive in the order the changes happened.

In the frontend `src/state/jobStore.ts` follows them (subscribed in `App.tsx`).
A snapshot or entry that lands while a load is in flight wins over that load.

## Dispatch

`orchestrator/dispatch.rs` gives a job its agent; `router.rs` is the one model
call it may make. The app calls `start_dispatcher` once at startup. Every job is
dispatched in a task of its own, so jobs never wait for each other, and only one
task runs per job. A message that arrives meanwhile is picked up when that task
is done: it routes again, or passes the message on to the agent.

In this order, each step from the job as stored:

1. **Untrusted colleague**: no model and no agent until the user clicks `Start`
   on a question that quotes the request. Only the user's own entries count as
   an answer, and here only that exact text.
2. **Place**: the job's own project, without a model call. Otherwise the router
   picks a project, `office` (no project) or `unsure`, which asks the user.
3. **Autonomy**: where `spawn_agent` / `spawn_subagent` needs a proposal, ask
   `Start` or `Cancel`. Picking a project in a question is a yes in itself.
4. **Start**: `spawn_agent` with the project's own settings, or `spawn_subagent`
   for `office`. Then `job_set_agent`.

An answer is a button's text or the name of an open project. Anything else is
more context: route again with the whole thread. `Cancel` makes the job `done`.

Any failure is a `podium` entry in plain words plus a question with `Try again`
and the open projects. A job that a previous run left without an agent gets the
same question at startup; nothing starts unasked.

`Job.dispatch` (`DispatchNotes`) holds what must survive a restart: the paths of
the attachments, the memory lines the router picked, whether the user let an
untrusted colleague in, and what the last question was about. Not for the UI.

**The router** is `claude -p` on Haiku with no tools, MCP servers, hooks or
`CLAUDE.md`, in an empty folder (`router-workspace`): 25 seconds a try, two
tries, killed at shutdown. It gets the thread, the open projects and the
assistant's memory as numbered lines, all as JSON data. `parse` takes only
projects and line numbers that were offered; an answer that makes no sense is
`unsure`. `live_routing` tries the prompt on the real model (ignored by default).

**The agent's prompt** starts with the user's exact words. Podium's part follows
under a label: later messages, attachment paths, memory lines copied from the
file, and how to report back. Without a router (project known) all memory lines go
along, up to 8 KiB. Two exceptions put the label or a heading first: a
colleague's request, which stands between lines with the job's id so it cannot
pass for the user's, and a request starting with `-`, which the CLI would read as
an option.

Inline images and texts are saved as `job-files/<job id>/<n>.<ext>` beside
`jobs.json`, 0600, and removed when the job drops off the list.

## Seams

Each is a file of its own, so the task that fills it in owns the whole file:

| Seam | Owner | Now |
| ---- | ----- | --- |
| `orchestrator/dispatch.rs`: `dispatch_job` | dispatcher | does nothing |
| `orchestrator/delivery.rs`: `deliver` → `Delivery` | message delivery | `Held` |
| `orchestrator/lifecycle.rs`: `resume_job_agent` | agent lifecycle | does nothing |
| `mcp/job_tools.rs`: second tool router on `PodiumTools` | job MCP tools | no tools |

`deliver` runs after the message is stored and an answered question is closed,
so the user cannot retry: it answers `Held` for what can still be delivered
later and an error only for what never will.

Which helpers each task uses, all `pub(crate)` in `orchestrator/jobs.rs`:

| Task | Uses |
| ---- | ---- |
| dispatcher | `job_get`, `job_set_agent`, `job_add_entry` (`dispatcher`), `job_ask`, `job_set_status_line` |
| message delivery | only fills in `deliver`; `job_by_process` for the job behind a process |
| job MCP tools | `job_by_process`, `job_ask` + `job_wait_answer`, `job_finish`, `job_set_status_line`, `job_add_entry` |
| agent lifecycle | fills in `resume_job_agent`; `job_by_process`, `job_set_agent` with or without a `processId` |
| Slack/Teams intake | `job_create` with a `colleague` origin, `job_colleague_reply` for what they write after |

A tool added to `mcp/job_tools.rs` is on every route except the lookup one
(allow-list); hide it elsewhere with `with_disabled` in the constructors.
