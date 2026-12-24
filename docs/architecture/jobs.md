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
- `agent`: no `processId` = not running; `sessionId` is what resumes it.
- `question`: at most one is open; a new one replaces it. Asking adds no thread
  entry, so without one the question's text is gone once it is answered.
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
| `job_answer` | only with a question for the user: `you` entry, `working`, then tells the agent |
| `job_seen` | `ready` → `done`; otherwise only sets `seen`. Keeps the job's place in the list |
| `job_reopen` | `ready` / `done` → `working`, then `resume_job_agent` |
| `job_set_agent` | sets the agent; `starting` → `working` |
| `job_ask` | opens a question: `needsYou` for the user, `working` for a colleague |
| `job_finish` | `agent` entry with the result, `ready`, clears the question |
| `job_add_entry`, `job_set_status_line`, `job_by_process` | no state change |

"Tells the agent" is `deliver` when the agent has a `processId`, else
`resume_job_agent`; without an agent nothing, since the dispatcher starts one
from the thread.

## Store

`jobs.json` in the app data dir, newest update first, written atomically on
every change. A failed write changes nothing. A missing or corrupt file is an
empty list.

- On load every `agent.processId` is cleared, because process ids are new each
  run. **Known gap:** project ids are new each run too, so a stored `projectId`
  matches no open project after a restart. To-dos solve this by storing the
  project root.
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

A tool added to `mcp/job_tools.rs` is on every route except the lookup one
(allow-list); hide it elsewhere with `with_disabled` in the constructors.
