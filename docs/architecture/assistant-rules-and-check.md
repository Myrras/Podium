# The assistant: settings, rules and the routine check

The assistant is not a conversation: what the user asks is a
[job](jobs.md), and an agent does the work. This file covers what is around the
jobs: the on/off switch, autonomy, the user's rules, desktop notifications and
the routine check of Slack and Teams. The settings sit in the `assistant` block
of `agents.json` (`AssistantSettings`, `assistant.rs`).

| Setting | Meaning |
| ------- | ------- |
| `enabled` | default on. Off: the routine check does not run, no [routine](routines.md#when) runs by its schedule and no message goes to a job's agent by itself. A job the user types still runs, and agents at work go on |
| `autonomy` | whether an agent starts on a job at once (`full`) or the job asks first (`propose-all`); one that only looks something up always starts. `confirm-destructive`, the default, does the same as `full`: an older Podium asked before the assistant stopped or removed something, and its files still say it. The UI shows the two choices |
| `desktopNotifications` | default on: "Desktop notifications" ([Notifications](#notifications)). 3.6's `proactive` was another switch ("Let the assistant speak first") and is not read |
| `pollIntervalMinutes`, `sweepScope` | the [External sweep](#external-sweep) |
| `colleagues` | whose requests start without asking ([Who asks](jobs.md#who-asks)) |
| `onItText` | what a trusted colleague reads when an agent starts ([Outbox](jobs.md#outbox)) |
| `lostAt` | when `jobs.json` or `agents.json` was unreadable ([Intake](jobs.md#intake)) |

What the UI hears comes as `assistant:event`, a `type`-tagged `AssistantEvent`:

| Event | Meaning |
| ----- | ------- |
| `subagentsChanged` | the [helpers](helpers.md), as a whole list |
| `sweeping` | the routine check started or finished; drives the bot only |
| `sweepFailed` | the check keeps failing, told once |
| `agentFinished` | an agent on no job ticked its own to-do off (by its caller key; another agent or CLI doing that says nothing) or called `job_done` |

**Older files.** Podium up to 3.6 had a chat and a Responses list. Their files
(`assistant.json`, `assistant-responses.json`) are left on disk, not read and not
written. `tests/upgrade.rs` opens a data folder of 3.6.

## Rules

The user's **rules** are the memory (`rules.rs`, `rules.json` in the same
dir, written atomically): each has a text of one line, `on`, `project`
(`{root, name}`; absent = everywhere) and `createdAt`. **Settings → Assistant →
Rules** edits them, and a message in a
job's thread that starts with "always", "never", "from now on", "altijd",
"nooit" or "voortaan" offers to add one (decided in the frontend, only for the
user's own typed text). No agent can change them.

**Who reads which.** Only rules that are on. The dispatcher's router picks
from the ones that count everywhere; a job's agent gets the rules of its project
first, then the others, looked up when it starts, at most 8 KiB of text. Of those
others only what the router saw, with this very text, and did not pick is left
out: one added or changed since goes along, as do all before the router ran. A
job of a known project passes the router only when its rules do not fit: then
only the router's `rules` count, never its project, kind or title, and a failed
call starts the agent with what fits. Rules still left out are noted once in the
job's thread.

**The old memory file.** `assistant-memory.md` is turned into rules once
(`converted` in `rules.json`), and never written again. One rule per non-blank
line: a list marker is left off, everything else is literal, and the headings
and less indented lines above it go in front ("Work › Deploys: …"). A heading
with nothing under it is a rule itself. If the file cannot be read it is tried
again at the next start, and Settings says so. A `rules.json` that cannot be
read is moved to `rules.json.bad` and nothing is converted again. All three
files are for the user only (0600), like `jobs.json`.

## Notifications

Desktop notifications (toast, system notification and sound; `lib/notify.ts`) are
the frontend's, all behind the "Desktop notifications" setting. With it off, the
toast for a process that waits at a prompt stays, also on a job; its sound and
system notification do not:

| What | From | Not when |
| ---- | ---- | -------- |
| a job needs the user, asks something new, has its result or has a message to send | `jobStore.ts`, once; also for a job it first hears of after missed events | it is the first list after the window loads, that new job is `seen`, or the user looks at it |
| a process waits at a prompt | `agentActivityStore.ts`, once per episode | the user views it, or notifications are on and it is on a job (that says so itself), unless the job waits for a colleague |
| an agent crashed | `noteCrash` in `agentActivityStore.ts`, on `process:status` | the same |
| an agent without a job finished | `agentFinished` | the user views it; a second one within a minute (its to-do and its result) |
| the check keeps failing | `sweepFailed` | never: with notifications off it is a toast in the window |

With the window in front the news of a job is a toast in the window only, and
nothing for the job the user looks at: its thread is open (`watchJob`) or its
agent is viewed. A job that waits already is told again for a question or
proposal it did not have before (`asksYou`), not for one that changes or comes
back.

**Viewing** is what keeps Podium quiet about the agent the user is looking at, in
the work area or in the thread of a job. The frontend's activity monitor reports
it (`process_report_viewing` → `Orchestrator::set_viewing`, in memory only, at
most one process, never a non-agent). The flag lives on `ManagedProcess.viewing`,
so a removed process drops it by itself, and `ProcessInfo.viewing` carries it to
`list_processes`/`get_process_status`.

## External sweep

The watcher in `proactivity.rs` holds only a weak reference, so it ends with the
orchestrator. It runs the **external sweep**, every
`poll_interval_minutes` (default 5; `0` is off, and `AssistantPolling` never
says less than `MIN_POLL_INTERVAL_MINUTES`, 5, whatever the file holds), checking the enabled
sources for anything needing the user. It runs **on Haiku in a session of
its own** (`sweep.rs`, `SweepManager`), one
headless child per check, `claude -p --input-format stream-json
--output-format stream-json --verbose --model haiku` (`SWEEP_MODEL`)
`--setting-sources user --settings … --mcp-config … --permission-prompt-tool
mcp__podium_gate__may_call --permission-mode default --tools ToolSearch
--disable-slash-commands --disallowedTools Edit,…,LS,mcp__podium,
mcp__podium__<tool>…`
plus its own short read-only identity (`--append-system-prompt`; the whole
answer goes in the final message, since only the turn's closing `result` text is
read), started like the router and the outbox by `router::spawn`
(`platform::cli_command`: the login shell with `exec`, `--cd` in WSL mode; on
native Windows the CLI itself, without `cmd.exe`). It runs in an empty directory of its own,
`{app_data_dir}/sweep-workspace` (created when missing; `set_launch` derives
it from the assistant's cwd, the app data dir).
The sweep runs in its own cwd (`sweep-workspace` under the app data dir), so
Slack/Teams MCP servers must be user-scope; a local-scope server added from the
app-data dir is invisible to it. Such a sweep has no Slack/Teams tools. The
prompt asks for the JSON of whatever could be read, and for one plain line
instead only when no source could be, which is an unreadable answer and so a
failed sweep (see below). Slack and Teams need no integration: the session inherits the user's own
user-scope MCP servers (`--strict-mcp-config` deliberately not passed, or
they would be hidden), so this is `poll_prompt` wording plus a timer.
`assistant.sweepScope` (`SweepScope`) is the only thing the sweep reads; there
is no global switch. Three lists, `slackChannels`, `slackPeople` (direct
messages) and `teams`, of `{ id, label?, enabled? }` (`enabled` default on).
`id` is a name or an id as typed; the model looks it up. An empty list, or one
with every entry off or blank, means that kind is not swept. `poll_prompt`
names exactly what is listed. A source with nothing listed is off: it is not
named and its parsed messages are dropped; with neither source left no sweep
runs. A job of a conversation that is no longer listed stays as it is.
Settings written with the old global and type switches load; those fields are
ignored. The scope is a wording limit,
not an access control: the session can read all of the user's Slack and Teams.

**It can only read.** Its input is untrusted chat text and nobody watches it, so
every call of an MCP tool comes to Podium (`gate.rs`, shared with the
[outbox](jobs.md#outbox)), whatever the user's own settings or modes allow:
`permissions.ask: ["mcp__*"]` goes before every `allow`, and
`--permission-prompt-tool` sends the question to `/mcp-gate`, with a key per run
in a 0600 file. The user's hooks are off. `gate::reads` lets a call through when
the server's name says Slack, Teams or 365, a source of this check, and the
tool's name has a word that reads (`search`, `read`, `list`, `get`, …) and none
that acts (`send`, `post`, `mark`, …) or that means Outlook, a calendar or
SharePoint, which the server of Teams has too. A `uri` in its input must start
with `teams:` (`read_resource` opens mail and files as well). A tool that does not say it only reads is
refused. A refused call does not end the check.
Its only built-in tool is `ToolSearch`. The `podium` server and the built-in
tools are denied as well, as a second layer.
`live_the_routine_check_only_reads` proves it on the real CLI with a fake Slack.
Binary and cwd follow `configure_assistant`;
`configure_sweep` (`SweepConfig`) also sets the turn timeout. **Every sweep
spawns a fresh session** (no `--resume`, no state between sweeps) and ends it
afterwards: stdin is closed so the CLI can stop its MCP servers, then it is
killed after `SESSION_EXIT_GRACE` (5 s); a failed or cut-short turn is killed
at once. Each sweep is one turn read straight off its stdout: the `result` event's text is the answer (a
turn cut off at the turn limit has none; the last prose block is only the
fallback for a normal end without `result` text). The hand-off follows the
settings *then*, and `shutdown()` stops the sweep.
**One sweep at a time** (`SweepManager::begin`, a busy flag held by
`SweepRun` until the hand-off is done): the watcher runs it on its own task
(weak orchestrator ref) and a tick that finds one still running is skipped.
`Orchestrator::begin_external_sweep` announces the run
(`SweepRun::announce`): it publishes `AssistantEvent::Sweeping { active:
true }` at once and `{ active: false }` when the `SweepRun` drops, so the
end is announced on every path (answer, failure, timeout, shutdown, a
panicking task). Runtime-only, never recorded; the frontend mirrors it as
`assistantStore.sweeping`, and the bot (`useAssistantDesk`, state `reading`)
holds letters while it is set. There is
no getter: a webview that loads mid-sweep shows it only from the next sweep.
A turn over `SWEEP_TURN_TIMEOUT` (5 min, injectable) kills the child.
Shutdown wakes a running turn at once (`Notify`),
kills the child and counts as neither a finding nor a failure. Failures are
logged at debug/warn without content.

**A broken check must not look like a quiet one.** A spawn failure, a
session that ends under the turn, a timeout, a turn the CLI ended with an
error or an answer that cannot be read counts as a failed sweep
(`FailureStreak`). So does an answer of a session that read nothing: with its
server down a model simply says that nothing waits. A source is checked when the
gate let a call to it through and that call succeeded (`gate::answered`, by the
`tool_result` in the stream), any tool that reads it. With only one of the two
read, what was found there is used, what the answer says about the other is
dropped, and the check still counts as failed, for that source. After
`FAILURES_BEFORE_NOTICE` (3) in a row the sweep returns
`SweepOutcome::NotWorking(reason)` once, and the watcher tells the user
`sweep::not_working_text` with a `sweepFailed` event (a Podium-owned reason
string, never CLI output; `Waiting.not_checked` and `unread_text` for one source
of the two); further failures are quiet until a sweep works again
and fails three more times.

**The sweep is stateless.** Every sweep asks (`assistant::poll_prompt`, which
carries the current time) for the *full* set of messages from the last
`MESSAGE_WINDOW_DAYS` (2) days still waiting for the user — a message that asks
the user something with no reply from them; their own emoji reaction (not anyone
else's) counts as a reply, where the tools show reactions — word for word, as one
strict JSON object:

```json
{"messages":[{"source":"slack","conversation":"<id>","thread":"<id>","text":"<short gist>",
  "waiting":[{"id":"<message id>","at":"<RFC 3339>","sender_id":"<id>","sender":"<name>",
    "text":"<word for word>"}]}]}
```

`thread` is the id of the thread's first message in a channel, and the
conversation id in a direct or group chat. `sweep::parse_waiting` reads the answer
(from the first `{` to the last `}`, so a code fence or a line of prose around it
is tolerated). A malformed entry or message (unknown source, missing field, bad
time, an id over 200 chars or with control characters) is dropped on its own,
logged at debug without content, and makes the check *partial*, as does an answer
with 30 messages, the most the prompt asks for. Messages older than the window are
dropped in code too, and a time in the future counts as now. An answer with no
readable `messages` array is a failed sweep and changes **nothing**. Names are
clipped to 40 chars, a message to 4000, both without control characters.

On hand-off (re-checking enabled and the poll settings, and dropping entries of a
source switched off since) `Orchestrator::take_in_messages` puts them on jobs: see
[Intake](jobs.md#intake). Lists that changed while the sweep ran make it partial.
With nothing
to read or a zero interval no sweep runs at all; the `desktopNotifications` setting does not
affect it.
