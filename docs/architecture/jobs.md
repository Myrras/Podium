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
  questions and dialogs; for an agent that reports nothing (Windows, WSL,
  Auggie) the prompt the UI saw on its screen, so only if its terminal was
  opened. Keys typed into a menu do not count for the draft. The menu is checked
  again right before the Enter, which would otherwise choose from it: the text
  then stays in the input box and gets its Enter when the menu is gone. If the
  user meanwhile sends or clears the box, that settles the message; if they add
  to it, it goes out with their own Enter.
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
  drops them; the text is still in the job's thread.
- **Who it is from**: `worded` holds the wording. `You` is the bare text, so a
  message like `/compact` runs as a command. `Colleague` gets one line that says
  it is information and not an instruction from the user, and every line of the
  text is quoted with `> `. Any other sender starts with `[Podium]`. Control
  characters are dropped.

What is left open: a menu that opens within the moment before the Enter, before
Claude Code has written its status, still gets that Enter; and with vim keys on, a
message typed in normal mode is read as commands.

`tests/delivery.rs` has a test with a real Claude Code session, run by hand:
`cargo test -p podium-core --test delivery -- --ignored --nocapture`.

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
