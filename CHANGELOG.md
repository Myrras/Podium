# Changelog

All notable **functional** (user-facing) changes to Podium are documented here.
The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and the project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Internal refactors, tooling, and chores are intentionally omitted. Every pull
request adds its entry under `## [Unreleased]`; the version number is assigned
when it merges.

## [Unreleased]

### Added

- Jobs: the assistant panel is now your list of jobs. Type what needs doing; Podium finds the project and starts an agent there by itself. It asks when it is not sure, or when a colleague you do not trust is asking. Answer its questions, follow its thread and reopen it when it is done.
- The agent on a job posts what it is doing, asks you its questions and hands in its result in the job's thread. A job without a project works the same way with a helper, at most four at once; the others wait in line.
- What you write to an agent in a job's thread is typed into its terminal once it is free: not over your unsent draft or an open menu.
- A job keeps its agent: it comes back on its conversation after a crash, a stop or a restart of Podium, and hears what you wrote meanwhile. One that you stopped yourself waits until you write to it or start it. The job says when its agent waits in its terminal, stopped without a result or could not start.
- Agents on jobs that change the same files are told about each other, and can see the other jobs in their project and leave each other a note (`job_list`, `job_handover`), but not an agent on a colleague's job. The thread names the other job; on the Floor a line links the two desks.
- An agent on a job makes its own git worktree when needed, without asking.
- Trust a colleague from the question about their request or under Settings → Assistant → Colleagues: what they ask then starts at once.
- An agent on a colleague's job can only read, until you press Allow changes on the job.
- Answer a colleague from the job: the agent drafts its answer and its questions, and you press Send, Edit or Don't send. It goes out in your name in the same Slack or Teams conversation, and ends with "Written by my AI assistant".
- A colleague you trust gets "On it" when an agent starts, short questions of the agent and, with a switch per person, its answers without you. What an agent writes only goes out by itself in a direct message, never in a channel or a group.
- A question about a colleague's request shows where they write and their id, and warns when another account has the same name. What they wrote shows as plain text, without hidden characters.
- Rules in Settings → Assistant: what the assistant remembered is now a list with a switch per rule, for everywhere or for one project. Your memory file is converted once and stays where it is. A message in a thread that starts with "always", "never" or "from now on" offers to save it as a rule.
- Floor mode: a map with a room per project and a desk per agent, with to-dos, scratchpads, commands and services as fixtures on each room's wall, right-click menus, the agent's terminal in a modal with a single header bar (stop icon at the left; stop asks first; × closes the agent or terminal and asks first, Shift skips that; a click beside it hides the modal), and markers at the edge for rooms that need you. The Git board opens in a modal over the floor, also from a Git board button on each room's nameplate. An open to-do or scratchpad, the terminal modal and the Git board modal resize from their corner and remember their size. Choose it on first start or in Settings > General > View; Project mode stays as it was. Desks run oldest to newest; drag one onto another to reorder a room.
- Floor mode: a front desk in the corner with the assistant's bot. Give it a job, answer the jobs that need you there, and find the finished ones in its tray. The assistant's power button sits on it. The bot reads through letters while it checks Slack and Teams.
- Floor mode: a paper flies to the room when a new job gets its project. A desk shows the job its agent works on and the colleague it is for; click it for the thread, with the terminal one tab away. An agent's question hangs above its desk with answer buttons, the recommended one first.
- Floor mode: finished jobs clear their desk once you have closed the thread, and jobs without a project get their own room, the Front office.
- Floor mode: worktrees have their own nameplate button, with terminal, command and remove icons on each worktree.
- Floor mode: keep agents in view; edge beacons show focused agents that are off screen.
- Settings > Assistant > Desktop notifications, on by default: notify when a job needs you, asks something new or has its result (with Podium in front only a message in the window, not for the job on screen), and when an agent without a job asks a question, crashed or finished. Switched off, a terminal or agent that waits for input still shows a message in Podium.
- Settings > MCP adds Podium to the Claude desktop app with one click.
- Routines: a task that runs on a schedule or with Run now, in a project or the Front office, on the model and with only the tools you choose. Each run is a job; one that finds nothing leaves the list and stays in the routine's history. With a shell there is no real limit, and it changes and sends without asking. It needs Claude Code 2.1.358 or later and does not run on Windows or WSL yet.
- Ask for a routine on the job line, or to change, pause or remove one. An agent proposes it on a card that lists every tool; nothing happens until you press its button.

### Changed

- You no longer chat with the assistant: every request is a job with its own thread. The chat, the Responses list and the list of helpers are gone, and jobs take their place (see Removed). Your other settings are kept, and the old conversation and Responses stay on disk.
- The autonomy setting is now "New jobs": Start at once or Ask me first.
- Slack and Teams messages that wait for you become jobs, one per thread, in the colleague's own words. No agent starts on one until you say so, unless you trust the colleague.
- The Slack and Teams check reads only the channels, direct messages and Teams chats you list (Settings → Assistant → Slack and Teams), by name or id, each with its own switch. Nothing is listed at first, so nothing is checked until you add to the lists. It runs every 5 minutes by default, and never more often.
- Agents on jobs always leave merges, tags and releases to you.
- An agent asks before it pushes or opens a PR/MR, unless your own Claude Code rules allow it.
- Turning the assistant off no longer stops agents that are at work.
- When Podium cannot read its settings file, it keeps it as `agents.json.bad`, tells you, and leaves the assistant off unless it can still see that it was on. Your settings, rules and jobs are saved for you only.

### Fixed

- Agents whose Claude Code uses another config folder (`CLAUDE_CONFIG_DIR`, e.g. `~/.claude-personal`) are resumed after a restart again.
- A dialog takes the keyboard focus when it opens, and closing it gives the focus back to where it was.
- A comment being typed or edited on a to-do is kept when you close the to-do or switch to another.
- Esc in Settings saves the field you are in, as a click beside the window did.
- Agents no longer see each other's prompts over MCP.
- Stopping a process right after it crashed no longer says that it is not running.
- Windows: agents start with a Claude Code that was installed with npm.
- Settings: a change to the Slack and Teams check can no longer overwrite the stored settings with defaults when those could not be read.
- The sidebar and the desks no longer stay behind, such as a stopped agent shown as running, when Podium fell behind on its own updates.

### Removed

- The assistant's chat, with its queue, confirmation cards, Reset conversation and the Start my day button. Start a job instead; a question or a permission prompt shows on the job.
- The Responses list and the assistant's nudges about silent agents and lingering to-dos. A job shows what it needs, and an agent without a job sends a desktop notification.
- The list of helpers above the chat. A helper now has a job: open it for its thread and its terminal.
- Telling the assistant that an agent may push. Say it in the job's thread, or answer the agent's question.
- The MCP tools `spawn_subagent`, `list_subagents`, `answer_subagent`, `ask_assistant`, `report_to_assistant`, `add_response`, `update_assistant_memory` and `verify_sender`. Agents on a job use `job_update`, `job_ask` and `job_done`.

### Security

- The routine check of Slack and Teams can now only read them. It reads messages of others and ran with all your MCP tools allowed, so a message could talk it into sending, deleting or using your other servers. Podium now decides about every tool it uses.
- An `@path` only puts a file into an agent's prompt when you typed it yourself: no longer from another agent's words, a rule, a to-do or a scratchpad title. The agent can still open the file with its own rights.

## [3.6.1] - 2026-12-23

### Fixed

- macOS no longer reports the downloaded app as "damaged". The app is still not
  notarized: allow it once via System Settings → Privacy & Security → Open Anyway.

## [3.6.0] - 2026-12-22

### Changed

- Claude Code agents now carry their Podium name in their Claude session title (`podium-<tag> <name>`), so `/resume` lists them by name instead of only `podium-<tag>`. Renaming an agent updates it at the agent's next prompt.

## [3.5.0] - 2026-12-21

### Added

- `podium todo-title` prints the to-do assigned to the current agent session,
  for a Claude Code statusline; `podium scratchpad-create --title <t>` saves
  stdin as a new scratchpad, for hooks.

## [3.4.1] - 2026-11-26

### Fixed

- Remember agent sessions now also restores agents that were stopped or idle when you quit, not only running ones.

## [3.4.0] - 2026-11-13

### Added

- Glass dark and Glass light themes: translucent, blurred panels over a gradient backdrop. Pick them in Settings > General.

## [3.3.1] - 2026-11-13

### Added

- Cmd/Ctrl+Enter starts the agent from the New agent and scratchpad agent dialogs, also from the prompt field.

## [3.3.0] - 2026-11-13

### Added

- One status pill per sidebar row and in the terminal header: Working (Running for terminals), Needs you, Idle, Up, Stopping, Crashed, Exited or Not started. The time in that state shows only when Podium knows it (states the process reports itself).
- Claude Code agents now report their real state (working, needs you and why, idle) instead of Podium guessing from output. Windows, WSL and Auggie agents keep the old guess from output and show no time.
- Counters for running sub-agents and background shells on agent rows (macOS and Linux).
- Terminals on macOS and Linux read Running while a command runs in the foreground, and still read Needs you on a prompt such as `sudo` or `[y/N]`.
- Collapsed projects and sections show how many rows are working and need you.

### Changed

- Selecting a row raises it without a colour. Agent rows show an identity square instead of a tinted row, and a to-do shows its owner's square, hollow when that agent has stopped.
- An agent keeps its colour after it stops and across restarts.

### Fixed

- An agent no longer reads Working because you type in it or resize its terminal.
- Claude Code agents whose shell profile points them at another Claude config dir now report their real state too.

## [3.2.6] - 2026-10-29

### Added

- A refresh button in the sidebar's Worktrees header re-reads the worktree list, for worktrees created or removed outside Podium.

## [3.2.5] - 2026-10-29

### Fixed

- Agents started without a to-do now rename their session, also when launched with a prompt.

## [3.2.4] - 2026-10-29

### Security

- **Dependency security updates.** Updated vite to 7.3.7 and dependencies to
  their latest minor and patch versions, fixing known vulnerabilities.

## [3.2.3] - 2026-10-28

### Changed

- **CI now uses the shared workflows from ci-workflows.** Checks, release and
  installer builds are unchanged for contributors; Rust checks run on Linux,
  Windows runs on `main` and on PRs labelled `windows`, and a nightly WSL
  integration run is added.

## [3.2.2] - 2026-10-28

### Changed

- **Sub-agents start cheap.** Without a model picked by the assistant or in
  your default Claude Code args, a lookup sub-agent runs on Haiku and a full
  one on Sonnet. They also start lean by default: only Podium's MCP tools, no
  skills, `CLAUDE.md`, hooks or auto-memory, and only the built-in tools they
  need, which cuts the first request from about 29k to 7.5k tokens (lookup)
  and 10k (full). The assistant starts one with `lean: false` when it needs
  your own MCP servers (Slack, Teams, a ticket system), a skill or a plugin.

## [3.2.1] - 2026-10-28

### Changed

- Podium's own notes about agents and old to-dos are gathered for a minute
  and checked on Haiku first; a routine finish or a repeat no longer costs
  an assistant turn, and the rest arrive together as one turn.

## [3.2.0] - 2026-10-28

### Added

- **Assistant on/off.** The assistant can be turned off and on from the window.

## [3.1.3] - 2026-10-28

### Changed

- The CI workflow is now named "Test, Lint & Release".

## [3.1.2] - 2026-10-28

### Added

- **Archived to-dos over MCP.** `list_todos` takes `include_archived: true`
  to return the archive after the active list (each marked `archived`), and
  to read an archived to-do in full by its id. Without it nothing changes. A
  script that syncs to-dos from an issue tracker can now see a to-do that was
  archived, by hand or automatically the day after it was done, instead of
  creating it again.
- **Exited agents clean themselves up.** An agent that finished, crashed or
  was stopped is now removed from the list 5 minutes after it exited, in
  every project, together with its terminal and its to-do links. Restarting
  it before then keeps it, and the time counts again from its next exit.
  Terminals and services are not touched. Set the delay, or `0` for never,
  in Settings → Agents → Exited agents.
- **The assistant hands work to its own sub-agents.** Lookups, checks and
  one-off scripts now go to a sub-agent instead of the assistant's own turn,
  so it answers right away and reports the result in a couple of lines (with a
  to-do in the relevant project when follow-up is needed). A *lookup*
  sub-agent only reads; a *full* one also has shell, files and git. They are
  listed above the chat log with task, kind, running time and status (the result shows when you hover the
  status, and the assistant gets it whole), with
  a stop button, and clicking a row opens its terminal; at most 4 run at once
  and the rest queue.
  They never appear in a project's sidebar or count towards its agent cap.
  Resetting the conversation asks whether to keep or stop running sub-agents,
  quitting Podium stops them, and the quit warning counts them. Podium marks
  its own assistant folder as trusted in your Claude Code config, so
  sub-agents do not stop on Claude Code's folder-trust question (on a WSL
  backend the first one still asks once: open it from the list and answer
  it).
- **Sub-agents' questions go through the assistant.** A sub-agent that is
  truly blocked on a decision asks the assistant instead of waiting in a
  terminal nobody watches; its row shows *Needs input*. The assistant answers
  it itself whenever it can tell, and only relays a decision that is really
  yours as a *Needs you* item with its recommended answer (with a desktop
  notification). Answering in the sub-agent's terminal works too.
- New MCP tools: `spawn_subagent`, `list_subagents` and `answer_subagent` for
  the assistant, and `ask_assistant` for its sub-agents.

### Changed

- The Slack/Teams routine check runs on Haiku in its own session; the
  assistant only speaks up when it found something.
- **Only Responses items reach your desktop.** The assistant no longer
  notifies you for a chat reply, a confirmation card or an unprompted
  `[Podium]` turn; a new item on the Responses list does, once per batch and
  never while you are looking at the assistant panel. Every action the
  assistant proposes now files a "Confirm or reject" item, which is what
  notifies you for it. The assistant files items only for what you need — a
  question only you can answer, a message that asks you something, finished
  work you asked for, a crashed agent — and no longer for "no change"
  reminders or agents that finished with nothing left for you.
- **A stuck agent is raised twice at most.** An agent blocked on the same
  question is nudged once and escalated once, then left alone, instead of
  every ten minutes for as long as it stays blocked. Typing into the agent's
  terminal starts a new question cycle.
- **The assistant stays quiet about the agent you are looking at.** Podium
  tells it which agent you have open (window in front, terminal showing); it
  skips nudges and Responses items about that agent, and leaving the agent
  does not trigger an immediate nudge.
- **Contributor docs are easier to navigate.** The architecture notes moved out
  of `CLAUDE.md` into `docs/architecture/`, split into headed sections, tables
  and links instead of long paragraphs; `CLAUDE.md` keeps a one-line index per
  file.
- **Every pull request needs a release label.** A PR must carry exactly one of
  `patch`, `minor` or `major`, or the `Release label` check fails; the label
  sets the version bump when the PR merges.

### Fixed

- Fixed tests that failed on Windows (no change to the app).

## [3.1.1] - 2026-10-09

### Changed

- **The assistant panel is quieter.** A run of actions shows as one collapsed
  line (open it for the details), failed actions as a ⚠ count with the error
  inside (full text on hover), and Podium's own nudges and the Slack/Teams
  sweep fainter, as one "Podium check" line. Slack and Microsoft 365 actions
  read as `Slack · slack read channel`. The panel no longer jumps to the
  bottom while you read back; a "New activity ↓" button appears instead.

### Fixed

- A usage limit now says so ("The turn failed: Claude AI usage limit reached:
  resumes at 15:00") instead of "The turn failed: success".
- A subagent's own tool calls no longer show up in the assistant's chat.

## [3.1.0] - 2026-10-08

### Added

- **Agents can pick up where they left off after you quit Podium.** A new
  setting, Settings → Agents → Remember agent sessions (off by default),
  remembers each running Claude Code agent's conversation when you quit and
  resumes it the next time that project opens — the same way restarting a
  stopped agent resumes it — still owning its to-dos and scratchpads, and on
  the model it was started with. A conversation Claude Code no longer has is
  skipped, a remembered session is dropped after 14 days, and turning the
  setting off forgets them all. Auggie agents, and agents whose own args pick
  the session, are not resumed. Both this and restarting a stopped agent now
  follow a `/clear` to the conversation after it, instead of going back to
  the one before — on macOS and Linux when Podium starts `claude` itself (not
  through a wrapper command, a shell function or fish), and not for an agent
  that ended itself with `/exit`; not on Windows or WSL.

## [3.0.0] - 2026-10-08

### Added

- **A Git board per project.** A Kanban board of the repo's GitHub or GitLab
  issues and PRs/MRs, opened from the Git button in the project header. It
  uses the repo's own board columns when there are any. Drag a card to another
  column to move, close or reopen it on GitHub/GitLab itself, and switch
  between your own items (Mine) and the whole repo (All). Set it up once in
  Settings → Issues.
- **Choose which sections a project shows.** The Sections button in the
  project header turns the sidebar's To-do's, Terminals, Worktrees,
  Scratchpads and Git board on or off per project; hiding one deletes nothing.

## [2.6.0] - 2026-10-08

### Added

- **The agent that did the work pushes it.** Tell the assistant an agent may
  push, and it passes that go-ahead on to the agent itself instead of starting
  a fresh one: the agent pushes its own branch, opens the PR/MR in the same
  repository and reports back with the link. An agent on main or master does
  not push. Force, delete, tag and explicit main/master pushes, pushes
  elsewhere, PRs/MRs against another repository and reading a local file into
  a PR/MR body (`--body-file`, `-F`, `--description-file`, `--attach`) or
  choosing glab's source branch (`-s`, `--source-branch`) are blocked in
  their plain spellings. Under the `propose-all` autonomy mode the
  assistant can no longer message an agent directly (it would skip the
  confirmation card), so switching into or out of that mode restarts its
  session between turns, keeping the conversation.

## [2.5.0] - 2026-10-08

### Added

- **A Responses list in the assistant panel.** When an agent reports back, the
  assistant pins its essential point above the chat — *Needs you* when you have
  to decide or act, *FYI* when it is only news — with the agent, project, to-do
  and how long ago. Tick an item off, or reply right there: your answer goes to
  the assistant as your message. A newer update about the same agent or to-do
  replaces the old one, and open items survive restarts.

## [2.4.0] - 2026-10-08

### Changed

- **Restarting a stopped agent picks up its own conversation.** A Claude Code
  agent you stop and start again resumes the session it was in, instead of
  starting over with its original prompt. If Claude Code no longer has that
  conversation, or resuming it fails straight away, the agent starts a fresh
  one rather than failing to start.
- **A stopped agent gives up its session colour.** Its row and its to-dos turn
  neutral grey while it is stopped. Restarting it gives its colour back, or a
  new one if another agent took it in the meantime.
- **A stopped agent's to-dos can be picked up again.** They stay linked to it,
  so a restart carries on where it left off, but they get their "start an
  agent" button back and can be multi-selected again — starting a new agent
  on one hands it to that agent. Restarting the stopped agent afterwards
  resumes its own conversation, so it may still think it is on that to-do.

## [2.3.0] - 2026-10-08

### Added

- **Give each project its own badge colour.** Click a project's initials
  badge in the sidebar to pick a colour, so projects are easy to tell apart;
  the initials switch to black or white, whichever reads better. Right-click
  the badge (or press Delete while it has focus) to go back to the theme
  accent. The colour is remembered across restarts.

## [2.2.0] - 2026-10-08

### Added

- **Fold a project's sidebar sections away.** Click a subsection title
  (To-dos, Agents, Processes, Terminals, Worktrees, Scratchpads) to collapse
  it to one line with a count; a collapsed section still flags a row that
  needs your input. A new button on the project header collapses or expands
  every section of that project at once. What you folded is remembered per
  project across restarts, and adding something to a collapsed section opens
  it again.

## [2.1.4] - 2026-10-08

### Fixed

- **Messages waiting to be sent stay visible.** A long conversation with the
  assistant could squeeze the "thinking" indicator and the queued messages at
  the bottom of the panel down to nothing, hiding what was about to be sent.
  They now keep their space however long the transcript gets.

## [2.1.3] - 2026-10-08

### Changed

- **Every merge ships a release.** Each change that lands on `main` now becomes
  a numbered version right away, with downloadable macOS and Windows installers
  attached to its GitHub Release — no more waiting for a release to be cut by
  hand.

## [2.1.2] - 2026-09-30

### Changed

- **The assistant only orchestrates, and keeps it short.** Shell and file work
  and the lookups you ask for now go to a spawned agent instead of the
  assistant's own tool calls; the one thing it still does itself is send a
  message you ask it to send. Agent updates are limited to real warnings and
  whether agents are done. Before stopping a finished agent it checks for
  follow-up work you typed and completes its to-do, and "stop the agents" only
  stops the project you are talking about. These used to depend on the
  assistant's memory file; they are now built in.

## [2.1.1] - 2026-09-30

### Added

- **What you have selected is handed to the assistant.** ⌘/Ctrl+click any
  number of to-dos, scratchpads or agents — or select text anywhere, including
  in a terminal — and each appears as a chip above the assistant's composer.
  Your next message carries them along, so you can ask "what's left on these?"
  instead of pasting ids or re-explaining which items you mean. Merely opening
  an item does not send it: reading a to-do should not put it in your next
  message. Each chip has an × if you'd rather not send it, and a selection you
  make inside the chat panel itself is left alone.

## [2.1.0] - 2026-09-30

### Added

- **Run everything inside WSL on Windows.** Settings → General → Backend takes
  a WSL distro name; after a restart, services, terminals, agents, the
  personal assistant, git worktrees and the MCP install all run inside that
  distro, with projects opened from `\\wsl.localhost\<distro>\…`. Podium
  itself stays a native Windows app. It needs WSL's mirrored networking, and
  warns at startup when that is off.

### Changed

- **One title bar on macOS.** The window's native title bar is gone: the
  traffic lights now sit in Podium's own header strip, with the logo centered
  and the header still draggable. Native fullscreen and the menu bar are
  unchanged.

### Fixed

- **Background processes on Windows no longer wait for their terminal to be
  opened.** An `auto_start` service, an agent started from a to-do, or a
  supervised restart used to sit blocked until someone opened its terminal,
  because Windows' console layer waits for a reply that only the terminal view
  gave. Podium now answers it itself.
- **No more console windows flashing up on Windows.** Starting an agent or
  focusing a terminal briefly popped up an empty console window, because the
  git and shell calls Podium makes in the background each got a visible
  window of their own. They now run hidden.
- **No more double title bar on Windows.** The native Windows title bar sat
  on top of Podium's own, each with its own minimize/maximize/close buttons.
  Only Podium's remains, and it keeps working with Aero Snap.

## [2.0.4] - 2026-09-30

### Fixed

- **The "working…" indicator tells the truth.** Opening a terminal made its
  agent read "working…" for a few seconds, just from the terminal redrawing
  itself, and an agent whose terminal you never opened always read "idle". The
  state now comes from the agent's actual output, whether or not its terminal is
  open, and a single repaint no longer counts as work.

## [2.0.3] - 2026-09-29

### Fixed

- **No "check what it did" nudge for an agent you stopped.** Stopping an agent
  (the stop button, or the assistant stopping or respawning it) still made the
  assistant report it as finished. That report is now kept for agents that exit
  on their own or crash.

## [2.0.2] - 2026-09-29

### Fixed

- **A long assistant queue no longer hides the chat.** Messages waiting for the
  current turn grew the pinned list at the bottom of the panel until it covered
  the whole transcript. The list now tops out at 40% of the window height and
  scrolls within itself.
- **Waiting messages are cut off cleanly.** A queued message's preview broke
  mid-word after a few characters. It now wraps at word boundaries and shows at
  most three lines, ending in an ellipsis; the edit action still shows the full
  text.

## [2.0.1] - 2026-09-22

### Added

- **Scratchpads are named after what is in them.** A new scratchpad used to be
  called after the minute it was created (`07-14-09-30 Scratchpad`), so the
  sidebar read as a list of timestamps rather than a list of notes. The name is
  now the first usable line of the content, refreshed as you write, and
  `Untitled scratchpad` until there is something to name it after. Typing a
  title of your own pins it — later content edits leave it alone — and clearing
  it hands the name back to the content. Existing timestamp-named scratchpads
  adopt their content's name the next time they load; a name you chose yourself
  is never touched.
- **Agents can set a to-do's description when they create it.** The `add_todo`
  MCP tool now takes an optional `description` alongside the text, so a to-do
  handed over by an agent arrives complete instead of with an empty description
  nobody noticed until they opened it.

### Fixed

- **Tooltips no longer dump whole paragraphs next to the cursor.** To-do,
  scratchpad and Podium-nudge tooltips showed their free-form text verbatim,
  newlines and all, which the OS painted as an unreadable wall. They now show a
  single-line preview, cut at a word boundary and ellipsized.

## [2.0.0] - 2026-09-09

### Added

- **Podium has a personal assistant.** A collapsible, resizable chat panel on
  the right side of the window, backed by a long-lived headless Claude Code
  session that sees your whole workspace — every project, its processes,
  agents, to-dos and scratchpads. Ask it what is going on, hand it work, or
  press **Start my day** in the empty state for a prioritised rundown of open
  work across all projects. It never edits code itself; implementation work
  goes out to a spawned agent. The transcript is replayed when you reopen the
  panel, each launch starts a fresh conversation, and **Settings → Assistant**
  holds the autonomy mode and the proactivity toggle (the chat header keeps
  its own autonomy picker; conversation reset moved there too).
- **The assistant acts in Podium, gated by an autonomy mode.** It spawns
  agents, starts and stops processes, and manages to-dos and scratchpads
  through Podium itself. `confirm-destructive` (the default) parks stopping,
  archiving and removing actions as a proposal card you Confirm or Reject
  before anything runs; `propose-all` asks for everything that changes state,
  `full` asks for nothing. The gate is enforced by Podium, not by prompt
  wording, and a tool it does not recognise counts as state-changing.
- **The assistant keeps a memory you can read and edit.** Free-form markdown
  that survives new conversations and app restarts — it maintains the file
  itself, and the panel's memory view lets you read, edit or clear it.
- **Podium speaks first when something needs you.** With proactivity on
  (default), Podium raises an agent that finished or crashed, an agent stuck
  on a prompt or silent for five minutes, and — every six hours — to-dos left
  open longer than a week. A stuck agent that is still blocked ten minutes
  later is escalated: the assistant proposes the answer it would give, and
  once you agree it respawns the agent with it, since nothing can type into a
  running agent's terminal. Each notice says why the assistant is speaking.
  Desktop notifications stay quiet for these unless the assistant marks the
  turn as needing you now, so a steady trickle of "agent finished" does not
  reach your desktop.
- **The assistant can check your external sources.** Every ten minutes by
  default it looks over the enabled sources (Slack, Teams) for anything
  needing you, using your own MCP servers — no separate integration. A sweep
  that finds nothing says nothing: no chat row, no notification.
- **Send images and files to the assistant.** Drop them on the panel, paste
  into the composer, or use the paperclip picker; each attachment shows as a
  removable chip. Images travel inline and are shrunk to what the vision
  pipeline uses anyway; other files are handed over by path for the assistant
  to read. Oversized or unreadable attachments are refused by name — the rest
  of the message still goes.
- **Messages you send mid-turn wait their turn instead of landing
  mid-answer.** Waiting messages sit in a sticky block at the bottom of the
  transcript, below the thinking indicator, where each can be sent into the
  running turn right away, edited, or removed. An interrupt control stops the
  turn in flight and picks the conversation back up. Podium's own notices are
  delivered verbatim and consecutive ones arrive as a single turn, so a quiet
  day no longer stacks up a backlog.
- **The composer recalls what you sent before** with the arrow keys.
- **Podium's own sessions can message each other.** The assistant and every
  spawned agent can reach each other directly, and a session can ask Podium
  to verify who a message really came from — answered from Podium's own
  process registry, not from anything the message claims about itself.
- **New MCP tools for agents.** `report_to_assistant` (a finished or blocked
  agent hands the assistant a short summary), `respawn_agent` (replace a
  stuck agent, inheriting the to-dos it owned), `remove_process`,
  `verify_sender`, and `update_assistant_memory`. `spawn_agent` also takes
  extra CLI args now, so a caller can pick the model or reasoning effort for
  the agent it spawns.

### Changed

- **Breaking: the MCP `list_todos` tool no longer returns comment bodies.**
  Every to-do now carries a `commentCount` instead of its `comments` array —
  the full history used to fill an agent's context with discussion it never
  asked for. Pass the new `todo_id` argument to read one to-do in full,
  comments included. An external MCP client reading `comments` off the list
  response has to switch to that.

### Fixed

- **Agents and worktrees launch on Windows again.** Every agent spawn failed
  with `os error 5`, for two separate reasons: the project root was handed to
  Windows as a `\\?\`-prefixed verbatim path, which it refuses as a working
  directory, and the agent's own binary was resolved by a PATH search that
  accepted the first matching *directory* — Claude Code's data folder — as
  the executable. Both are fixed, and a Windows project's existing to-dos,
  scratchpads and sidebar entries are migrated onto the corrected path so its
  history does not fork in two.

### Security

- **An agent can no longer make a to-do comment look like you wrote it.**
  Author values that impersonate the user fall back to "agent", enforced by
  Podium rather than by asking politely.

## [1.6.0] - 2026-08-20

### Added

- **Worktrees have their own sidebar list, with terminals and quick commands
  that run inside them.** A new Worktrees section under Terminals lists every
  Podium-managed worktree; each row can open a terminal rooted in that
  checkout, open it in Warp, launch a quick command there (the Commands list,
  now targeted at the worktree), or remove it — the same dirty-changes
  confirmation as before, and removal stays blocked while a process runs in
  it. Terminals running in a worktree nest under their worktree's row instead
  of the plain Terminals list. The list stays live: a worktree created or
  removed by an agent over MCP shows up immediately.

### Changed

- **Worktree actions are much faster.** Listing, creating and removing
  worktrees spawned a fresh login shell for every git call, which took
  seconds per action on heavy shell profiles. The git binary is now resolved
  once and invoked directly, and the sidebar list renders instantly from a
  cache that is refreshed in the background.

### Removed

- **The Worktrees modal.** Its button on the Agents header is gone; the
  sidebar list replaces it.

## [1.5.0] - 2026-08-20

### Added

- **A terminal waiting on input now says so, just like an agent does.** A shell
  stalled on a `sudo` password, an `ssh` login, a key passphrase, a git
  credential request or a plain `[y/N]` confirmation looked exactly like an idle
  one, so you only found out by opening it. Every running process is now checked
  for a prompt on a quiet screen — its sidebar row and pane header show
  `needs input` with the blue dot, and you get a "Terminal needs your input"
  notification. Non-agents show only that state: `working…`/`idle` says nothing
  useful about a plain shell.

## [1.4.4] - 2026-08-20

### Changed

- **Terminal commands can be renamed and edited.** Your own quick commands in
  the Terminals "Commands" list were add-or-delete only, and a terminal started
  from one was named after the raw command line. Each command now takes an
  optional name — shown above the command line in the list — and an edit button
  loads it back into the form to change either. A terminal launched from a
  command inherits its name, and a justfile recipe now opens a terminal called
  `build` rather than `just build`. Existing commands keep working and simply
  start out unnamed.

## [1.4.3] - 2026-08-20

### Added

- **An idle agent now shows the shells still running behind it.** A session can
  be done talking to you while a build or test run continues in the background,
  which looked no different from a finished agent. Its status now carries the
  count — `idle · 1 shell`, `working… · 2 shells` — on both the sidebar row and
  the terminal-pane header, so you can tell a session that is waiting on you
  from one that is waiting on a build.

## [1.4.2] - 2026-08-20

### Changed

- **A quieter sidebar: secondary icons appear on hover.** Section headers now
  show only their "+" at rest — archive, worktrees, Open in Warp and Commands
  fade in when you hover the header. A project's rename, reload and remove
  buttons stay hidden until you hover that project's row, the way its drag
  handle already did. Nothing moves as the icons appear, and every button is
  still reachable by keyboard.

## [1.4.1] - 2026-08-20

### Changed

- **The agent makes its own worktree now.** Ticking "Work in a git worktree"
  when spawning an agent no longer creates the checkout up front: the agent
  starts in the project root — with the tooling and caches you set up there —
  and is told to create the worktree itself before its first code change. The
  worktree name is optional; leave it blank and the agent names it (and its
  `podium/<name>` branch) after the work, including when it is spawned across
  several to-dos.

### Removed

- **The per-worktree branch choice.** With the agent creating the worktree,
  "let the agent name the branch" is simply leaving the worktree name blank, so
  the detached-HEAD option is gone.

## [1.4.0] - 2026-08-20

### Added

- **Terminal quick commands.** The Terminals section header has a Commands
  button opening a per-project Commands modal. It lists the public recipes found
  in the project root's `justfile` (re-scanned every time you open it, no `just`
  binary needed) plus any commands you add yourself, and clicking one launches a
  new terminal running it. Your own commands are saved per project and can be
  removed on hover.
- **Open in Warp.** The Terminals section header can open the project root in a
  new Warp tab. If Warp isn't installed you get a toast instead.

## [1.3.0] - 2026-07-23

### Added

- **Git worktree management for agent isolation.** Agents can run in a
  Podium-managed git worktree under `.podium/worktrees/`, so their edits don't
  touch your working tree. Tick "Run in a git worktree" when spawning an agent,
  or have an agent create one mid-session over MCP (`create_worktree`,
  `list_worktrees`, `remove_worktree`). Worktrees list in a new Worktrees modal
  and show as a badge on the agent's sidebar row; removal is refused while an
  agent still runs in one or it has uncommitted changes (unless forced), and the
  branch is always kept.
- **Branch choice per worktree.** A worktree checks out a fresh `podium/<name>`
  branch by default, or you can let the agent name its own branch (it starts on
  a detached HEAD). Spawning one agent across several to-dos now forces you to
  name the worktree explicitly, rather than borrowing one arbitrary to-do's text.
- **Worktree prompting.** With the (default-on) "suggest worktree" setting,
  agents are asked to offer an isolated worktree before their first code change;
  an agent already running in a worktree is told so and won't offer another.
- **Git branch in the agent window header.** The focused agent window shows the
  git branch (and worktree) of its working directory.
- **Per-session CLI args.** The New agent dialog has an Arguments field, seeded
  from the adapter's default args, that overrides them for that spawn only.

### Fixed

- **Worktree deletion feedback.** Deleting a worktree now disables the delete
  buttons and marks the row "Removing…" while it is in flight, so it can't be
  triggered repeatedly.
- **Window-switch lag.** The git-branch lookup for a focused window now runs off
  the main thread (with a cache), so switching between agent windows no longer
  briefly freezes the UI.

## [1.2.2] - 2026-07-23

### Added

- **Assigned to-dos are colour-coded by session.** Each agent session gets a
  subtle colour when it starts, and every to-do it owns is tinted to match — so
  you can see at a glance which session is on what. An assigned to-do also hides
  its "start agent" button and drops out of multi-select (one session owns it),
  and an agent trying to claim a to-do already owned by another live session is
  now refused over MCP.
- **Copy-id button on to-dos and scratchpads.** The to-do and scratchpad detail
  panes now have a button that copies the item's id to the clipboard — handy for
  referencing it in a prompt or an MCP call.
- **Delete archived scratchpads.** Archived scratchpads can now be permanently
  deleted from the Archive view, the same way archived to-dos already could.

### Fixed

- **Grouped to-dos no longer borrow a random to-do's name for the session.**
  Starting one agent on several selected to-dos left the session unnamed so the
  agent names itself after reading them all, instead of taking whichever to-do
  happened to be first.
- **Selecting a to-do or scratchpad now highlights it.** Opening a to-do or
  scratchpad in the work area highlights its sidebar row, matching how a focused
  agent or terminal is shown.

## [1.2.1] - 2026-07-23

### Changed

- **Agents no longer show start/stop/restart controls** — in the sidebar row
  and the terminal pane header. An agent session is a one-shot conversation, not
  a restartable service; services and terminals keep their controls.
- **To-do titles are editable** in the detail pane header — via the edit button
  or a double-click (Enter commits, Escape cancels).
- **To-do descriptions autosave.** The Save button is gone; edits save after a
  typing pause and flush on blur. External (agent) edits still sync in and no
  longer clobber what you're typing.

### Fixed

- **The "needs input" notification no longer fires repeatedly.** Switching away
  from an agent whose prompt you'd already seen used to ping every time; it now
  fires once per prompt — viewing the agent acknowledges it, and only a new
  prompt pings again.
- **Adapter availability is probed once per app start** instead of every 60s, so
  the slow per-adapter login-shell check no longer recurs during a session. A
  newly installed CLI is picked up on the next launch.

## [1.2.0] - 2026-07-15

### Added

- **Scratchpads: shared, freeform notes per project.** Each project now has a
  Scratchpads section (below Terminals) with a WYSIWYG markdown editor
  (headings, lists, checklists, tables, code blocks, links), a live "On this
  page" table of contents, free-text tags, and archive/restore. Scratchpads are
  shared with agents over MCP — an agent can read and write them just like you
  can — and you can spawn an agent directly on one.
- **Windows support.** Podium now builds and runs on Windows: the PTY layer
  runs on ConPTY, terminals default to PowerShell, and the build workflow ships
  an NSIS installer alongside the macOS `.dmg`.
- **Agents name their own sessions.** A new `rename_session` MCP tool lets a
  running agent rename its session to reflect what it's working on, and a
  generically named agent is now told (in-context) to do so right after your
  first message — so sessions in the sidebar become recognisable on their own.

### Fixed

- **Spawned processes now see PATH edits from `.zshrc`/`.bashrc`.** Services,
  terminals, and agents run via a login *and* interactive shell (`$SHELL
  -lic`), so tools set up in interactive-only rc files (nvm, Homebrew shellenv,
  Docker/Colima/OrbStack) resolve — an agent no longer fails to find `docker`
  when a normal terminal tab finds it fine.
- **Agent prompts with apostrophes are no longer truncated on Windows.**
  Spawning an agent from a prompt containing a `'` (e.g. a to-do starting
  "You're…") used to cut the prompt off at the quote; agent command lines now
  use OS-correct argument quoting.
- **Restoring a project no longer duplicates it.** A race at startup (two
  concurrent restores of the same folder) could mint two entries for one
  project; opening a folder is now atomic. A workspace entry whose folder is
  permanently gone can be cleared via a "Remove from workspace" action on its
  error toast.
- **Restoring a done to-do from the archive keeps it active** instead of being
  swept straight back into the archive.
- **Agent terminal height no longer drifts** after tab switches or resizes —
  full-screen TUIs like Claude Code stay stable, with no flicker on an
  unchanged panel.

## [1.1.4] - 2026-07-15

### Changed

- **To-dos an agent is working on are now clickable in the sidebar.** Clicking a
  to-do listed under an agent's row opens it in the work area (matching the
  already-clickable scratchpad titles), so you can jump straight to a to-do an
  agent has self-assigned.

## [1.1.3] - 2026-07-14

### Added

- **Standalone agents are now named after their prompt.** An agent spawned
  without an explicit name (and not tied to a to-do) takes a short label from
  the first line of its launch prompt instead of the generic adapter name, so
  sessions are recognisable in the sidebar right away. The agent can still
  rename itself later.

### Fixed

- **Agent terminals no longer clip their bottom line.** The grid now sheds any
  rows that don't actually fit the panel (a fractional cell height made the
  fit over-count and push the last line under the edge), and the terminal keeps
  a deeper bottom gutter — so Claude Code's status line stays fully visible.
- **The "agent needs input" notification pings once, not repeatedly.** A
  waiting agent alerts a single time while you're not looking at it, and only
  re-arms once you view that agent again — a live prompt's redraw no longer
  fires a fresh ping every couple of seconds, and the window you're already
  watching never pings.

## [1.1.2] - 2026-07-14

### Fixed

- **Agent terminals no longer clip the last column on the right.** Text now
  keeps a right-hand gutter matching the left, so the final characters of each
  line stay fully visible instead of running under the panel edge (or behind a
  macOS overlay scrollbar).

## [1.1.1] - 2026-07-14

### Added

- **Auggie can now be registered as an MCP client in one click.** Settings →
  MCP shows an Auggie card alongside Claude Code, so agents running in Auggie
  can use Podium's MCP tools (list processes, read output, spawn sibling
  agents). Press Run — or copy the shown `auggie mcp add …` command — to
  register Podium; the card reflects whether Auggie's CLI is installed and
  whether Podium is already registered.

## [1.1.0] - 2026-07-13

### Added

- **Notifications now play a sound.** When an agent needs your input, Podium
  plays a sound alongside the OS notification and toast — a built-in beep by
  default, or a custom audio file you pick. A new Settings → General →
  Notifications section adds a Play sound toggle, a Choose…/Reset custom-sound
  picker, and a Test button.

## [1.0.0] - 2026-07-07

### Added

- **Open a project and run its dev servers, terminals, and AI agents in one
  cockpit.** Point Podium at a project folder and it reads `podium.yml`,
  starting each configured service, ad-hoc terminal, and coding agent in its
  own PTY with a real terminal view, lifecycle supervision, and a sidebar to
  switch between them. Opened projects persist as a reorderable, renamable
  workspace and reopen on the next launch.
- **Real terminals that survive tab switches.** Each process gets an xterm.js
  view with full scrollback that is retained when you move between tabs, plus
  input, resize, and a live "working…"/idle activity indicator for agents.
- **Supervised processes.** Services can auto-start and auto-restart
  (`never` / `on-crash` / `always`) with exponential backoff and a circuit
  breaker; a manual stop is never treated as a crash and kills the whole
  process group so children can't outlive it.
- **AI coding agents, including agents that spawn agents.** Launch Claude Code
  or Auggie from the new-agent modal (up to 8 per project). A built-in MCP
  server lets agents inspect and orchestrate the processes Podium manages —
  listing/starting/stopping them, reading output, and spawning more agents.
- **Shared per-project to-dos.** Each project has a to-do list visible in the
  sidebar and to every agent over MCP, with a detail view for descriptions and
  a comment thread. To-dos can carry pinned issue/PR links, be assigned to a
  running agent, and be archived (done items auto-archive from earlier days).
- **Connect external MCP clients once.** A stdio bridge lets tools like Claude
  Code talk to Podium's MCP server through a stable config even though the
  port and token rotate every launch; the Settings → MCP tab offers one-click
  install and status.
- **Dark/light themes, settings, and toasts**, with a motion system that
  respects reduced-motion preferences.
