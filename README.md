# Podium

A cross-platform **desktop cockpit for AI coding agents**, built in Rust +
Tauri. Open a project folder and Podium runs its dev servers, ad-hoc
terminals, and AI coding agents (Claude Code, Auggie) — each in its own PTY with
a real terminal view and lifecycle supervision. A built-in MCP server lets the
agents inside Podium inspect and orchestrate the very processes Podium manages,
including spawning more agents.

![Podium — the sidebar, a running agent's terminal and the assistant panel](docs/media/overview.gif)

## Install on macOS

The released app is not notarized. On first launch macOS blocks it: allow it once via System Settings → Privacy & Security → Open Anyway.

Copies of v3.6.0 and older are reported as "damaged"; run `xattr -cr /Applications/Podium.app` on those.

## The shape of it

One window, three columns:

- **Left — the sidebar.** Your projects, each with its own To-dos, Agents,
  Processes, Terminals, Worktrees and Scratchpads.
- **Middle — the work area.** A real terminal for whatever you have focused,
  or the detail pane of a to-do or scratchpad.
- **Right — the assistant.** Your list of jobs, across all open projects: ask
  for something, and an agent picks it up.

## Feature tour

### Projects

Open a folder and it stays. The sidebar is a **persistent workspace**: every
open project is remembered and re-opened at launch. Projects can be **renamed**
(double-click the name), **recoloured** (click the initials badge to pick a
colour; right-click it to go back to the theme's accent) and **reordered** (drag
the grip in the project header) — all survive a restart. A project whose folder
has moved is never silently dropped; its error toast offers "Remove from
workspace" instead.

Each project also gets an **Open in Warp** action and a **Commands** modal
that lists the `just` recipes it finds in the project's `justfile` alongside
your own saved per-project commands — one click runs any of them in a fresh
terminal.

The **Sections** button in a project header hides or shows its To-do's,
Terminals, Worktrees, Scratchpads and Git board, per project. Hiding is
presentation only: terminals keep running and agents still see everything
over MCP.
Both actions above live on the Terminals header, so they go away with that
section. With Worktrees off, a worktree's terminals are listed under Terminals.

### Floor mode

Podium has two views. **Project mode** is the sidebar and work area above.
**Floor mode** replaces them with a map: a **room per project**, a **desk per
job or agent**. Podium asks which you want on first start (and once after updating
from a version without it). Closing the question without choosing gives you
Project mode for that run and asks again next start. Switch any time in
Settings > General > Appearance > View.

- **Map.** Drag the floor to pan; Ctrl/Cmd + scroll, or Zoom in / Zoom out in the
  header (icon buttons), to zoom (plain scroll does nothing). Drag a room by its
  nameplate (or focus it and use the arrow keys): rooms snap to a grid and never
  touch. Rooms are sized to their desks; a room that grows pushes overlapping
  neighbours right or down, and they stay there when it shrinks. Positions are
  saved; **Reset layout** puts every room back. The header's chips,
  a click on a nameplate and **Fit all** move the camera to one project or to all
  of them; Esc shows everything.
- **Desks.** Every desk is a job: answer a question above the desk, or click the
  desk for the thread. The desk shows the job and the colleague it is for; a
  click on the **?** of an open question puts it away. A finished job clears its
  desk once you have closed the thread, and jobs without a project get their own
  room, the **Front office**. A line between two desks means their jobs change
  the same files. An agent without a job has a desk under its own
  name. A working agent types in a lit room; an idle one is a grey bot with
  a floating Zzz in a quiet room (flat background), one that waits on you has an
  amber **?**, ended and crashed ones are grey without Zzz (crashed with a red
  **!**). Each agent in a room has its own bot design (8 in all). Helpers
  stand in front of the desk as mini bots, grey unless the agent is working;
  background shells are monitors behind it (three each, then +N). Terminals are
  desks with a monitor and no bot, grey and labelled "stopped" once they end.
  Desks run oldest to newest; drag an agent's desk onto another in the same
  room to reorder them (saved until Podium restarts).
  The pinned desk has no lasting outline. Zoomed far out, labels hide. Right-click
  a desk for Open, Stop, Resume and the like; items that stop or remove
  something (Stop, Close terminal, Close agent) ask for confirmation inside the menu.
- **Fixtures.** The back wall of a room holds what the sidebar held: a
  **pinboard** (to-dos, notes in the owning agent's colour), a **shelf**
  (scratchpads), **Commands** (a toolbox) and a **rack** (`podium.yml` services,
  one light each; a crash adds a red **!**). A click opens a popover right there
  with the list, the item with its editor, and the usual actions (start an
  agent, archive, reload `podium.yml`). The popovers have one header bar,
  compact rows with the owning agent's colour edge, and details in a footer.
  **Commands** runs a justfile recipe or saved command in a new terminal (search
  field, arrow keys and Enter); **Edit
  commands** changes the saved ones. Right-click a pinboard note, a notebook, a
  rack light or a popover row for its menu. A section hidden for the project
  hides its fixture. Drag the corner of an open to-do or scratchpad, or of
  the terminal or Git board modal, to resize it; the size is kept for next time.
- **Terminal.** A click on a service, a terminal or an agent without a job opens
  its terminal in a modal over the floor (a job's terminal is a tab of its
  thread). Esc goes to the terminal, so it does not close the modal: click
  beside it to hide it. The modal has one header bar (the terminal's own) with the
  terminal's state. Stop is an icon at the far left and asks first; **×** closes
  the agent or terminal (stops and removes it) and asks first; Shift + click skips the
  question. Click beside the modal to hide it and keep the process running (services
  only hide). Click an agent's or terminal's name to rename it (a service's name comes from `podium.yml`); **Resume** is in the header, and
  **Next: _name_** steps through waiting agents and terminals. There are no answer buttons: type the answer.
- **Nameplate.** **+** starts an agent: with the assistant on it adds the project
  to the front desk's job line (one project at a time), otherwise (or with Cmd/Ctrl held) it opens the New
  agent screen. The board icon opens the Git board and the terminal icon a new terminal, opened in the modal. With
  worktrees, a **Worktrees** button lists them (with a reload icon); each row has icons to open a
  terminal and run a command in the worktree (both only with Terminals on), and to remove it (not while a process runs there). **⋯** is the project menu:
  rename, colour, Git board (a modal over the floor; Esc or a click beside it closes it), Reload podium.yml, Remove project. A `podium.yml` error shows as an icon on the nameplate and as text in **⋯**. **Add project...** is
  the last chip in the header.
- **Front desk.** The assistant sits in the bottom-right corner of the map, and
  it is where [jobs](#the-personal-assistant) start and come back: type one and
  press Enter. The figures are the jobs that need you (**?** a question, **✓** a
  result, **✉** a message for a colleague that you still have to send; a
  colleague's job carries their name); hover one to answer it, or
  click it to open the job. When a new job gets its project, a paper flies to
  that room. The tray holds the finished jobs, with **Reopen**. Past six,
  **+N** opens the full list. The desk's power button turns the assistant on or
  off. **Routines** opens your [routines](#routines). Esc inside a popover
  closes it.
  A desk shows a tick when its agent is ready to review (opening the agent
  clears it). While the assistant checks
  Slack and Teams, its bot reads through letters.
- **Waypoints.** A room that needs you while out of view gets a marker on the edge
  of the map with an amber **?** (waiting agents and terminals) or red **!** (crashed) count;
  click it to fly there. Counts also show in the header, the chips and nameplates.
- **Focus.** Keep agents in view with the target button on a desk (shows on
  hover) or F. A focused agent whose desk is off screen gets a beacon on the
  edge of the map: hover it for its project, to-do, worktree and last output
  lines, click it to fly to the desk, Shift + click to open its terminal.
- **Status bar.** A hint, the room's counts while one room is in view, or the
  details of the hovered or selected agent.

### Processes, terminals and supervision

Three kinds of process, all in their own PTY with a real terminal view:

| Kind         | Comes from                        |
| ------------ | --------------------------------- |
| **Service**  | `podium.yml` (dev servers, …)     |
| **Terminal** | you, ad hoc                       |
| **Agent**    | an agent adapter (Claude Code, …) |

Commands run through your login shell (`$SHELL -lic`), so nvm/homebrew PATH
edits in `.zprofile` *and* `.zshrc` are honoured. Stopping kills the whole
**process group**, so children can't outlive their parent, and a stop you
asked for is never counted as a crash.

Services can be supervised: `auto_restart: on-crash | always` restarts with
exponential backoff (500 ms doubling up to 30 s), a circuit breaker at 5
restarts in a rolling 60 s window, and a backoff reset after 60 s of stable
running. Starting a process by hand clears both.

### Agents

Spawn a coding agent into any project. Adapters today: **Claude Code**
(`claude-code`) and **Auggie** (`auggie`); availability is probed through the
login shell, so version-manager installs are found. Up to **8 agents per
project** — agents can spawn agents over MCP, so there's a recursion guard.

A spawn can carry a prompt, one or more **to-dos** or **scratchpads** to work
on, a request to work inside a **git worktree**, and per-spawn CLI args
(`["--model", "opus"]` picks the model for that agent alone).

Every agent gets a **session colour** from an 8-hue palette, avoiding colours
live agents already hold. Its sidebar row shows it as an identity square, and a
to-do it owns shows the same square, so you can see at a glance who is on what.
The agent keeps its colour after it stops and across restarts (a stopped agent
holds none back, so a new one may share it). A stopped agent's to-dos stay
linked with a hollow square, and you can start another agent on them, which
takes them over; restarting it, for Claude Code, **resumes its conversation** instead of starting an empty one
(if Claude Code no longer has that conversation, or resuming it fails
straight away, the agent starts a fresh one from its original prompt). After
a `/clear` it resumes the conversation from after the clear, once Claude
Code has stored it — on macOS and Linux, when Podium starts `claude` itself
(no wrapper command, shell function or fish shell), and unless the agent
ended itself with `/exit`; otherwise, on Windows or WSL, or when reading
which session the agent is on takes over 200 ms, it is the one from before.
If you put another agent on a stopped agent's to-dos and then restart the
stopped one too, it resumes its own conversation and may still think it is
working on them.

Every row, and the terminal's header, shows one **status pill**: **Working**, **Needs you**, **Idle**, **Up**, **Stopping**,
**Crashed**, **Exited** or **Not started**. It is never hidden; on hover the
row's buttons replace the time. The time in the state shows only when Podium
knows it, which is for states the process reports itself. Counters show
running **helpers** and **background shells** on any pill while above zero.
An agent whose turn ended while a background shell still runs reads Working. Where it can, Podium reads the state from the agent
itself rather than guessing from output:

- **Claude Code agents** (macOS and Linux, native) report through Claude Code's
  own session file, so Working, Needs you (with what it waits for) and Idle are
  exact. Helper and shell counts come from hooks Podium adds to the agent's
  settings; they are off if you pass your own `--settings`, for lean
  helpers, and on Windows and WSL.
- **Terminals** (macOS and Linux, your default shell) read **Running** while a
  command runs in the foreground and Idle at the prompt. A terminal still
  reads **Needs you** (and notifies) when stalled on a prompt such as `sudo` or
  `[y/N]`. Other terminals and services just read **Up**, or **Needs you** on
  such a prompt.
- **Windows, WSL and Auggie agents** keep the old guess: sustained output in the
  last 2.5 s is working, a prompt on screen is needs input.

Selecting a row raises it without a colour. A collapsed project or section
shows how many of its rows are working and need you.

An agent that finished, crashed or was stopped **leaves the list by itself**
5 minutes after it exited — its row, its terminal (an open one closes) and
its to-do links go, the same as removing it by hand. Restarting it before
then keeps it, and the 5 minutes count again from its next exit. Terminals,
services and the assistant's helpers (which tidy themselves up) are never
removed this way. Change the delay, or turn it off
with `0`, in Settings → Agents.

![Spawning an agent from a to-do — both rows pick up the same session colour](docs/media/agent.gif)

### To-dos

A shared to-do list per project, visible to you in the sidebar and to every
agent over MCP. A to-do carries a description, a **comment thread** agents
append progress notes to, and pinned **issue/PR links**. Done to-dos left
over from an earlier day are archived automatically; anything can be archived
by hand and found again in the Archive modal. Over MCP, `list_todos` leaves
the archive out unless it's called with `include_archived: true` — handy for a
script that syncs to-dos from an issue tracker and must not recreate one you
archived.

An agent **claims** a to-do when it starts working on it, so the list doubles
as a who-is-doing-what board.

### Scratchpads

Shared freeform markdown notes per project, again visible to you and to
agents. Rich editor with a table of contents, free-text tags, and archiving.
Concurrent edits are handled honestly: an update carries the timestamp it was
based on, and a stale one is rejected as a conflict with a reload/force-save
choice rather than silently overwriting what someone else wrote.

### Git worktrees

Podium manages worktrees at `<project_root>/.podium/worktrees/<name>`, each on
a fresh `podium/<name>` branch (`.podium/` is excluded via
`.git/info/exclude`, never your `.gitignore`). Agents create them themselves
when asked to, and on a job when another agent works in the same project — they always *start* in the project root, where your tooling
and caches live.

Each worktree row in the sidebar can open a terminal rooted in it, open it in
Warp, run the Commands modal against it, or be removed. The section header's
refresh button re-reads the list after changes made outside Podium. Removal is refused
while a process is running in it or while it has uncommitted changes (unless
forced); the branch is always kept.

### Git board

The **Git** pill at the right end of a project's header (it shows how many
cards are open) opens a Kanban board of the repo
behind its `origin` remote. If the repo has its own board (a GitLab issue
board with label lists, or a GitHub Project with a Status field), its columns
are used; otherwise there are four:

- **Open** — open issues nobody is visibly on yet.
- **In progress** — open issues with a linked PR/MR or an in-progress label
  (`In progress`, `workflow::In Progress`, `doing`, `wip`), and draft PRs/MRs.
- **In review** — open, non-draft PRs/MRs.
- **Done (14d)** — issues closed and PRs/MRs merged in the last 14 days.

GitHub Project columns need the `read:project` scope; if it is missing the
board says so and shows the default columns until you run
`gh auth refresh -s read:project`.

**Mine** (the default) shows issues assigned to you and PRs/MRs you opened;
**All** shows the whole repo. The header counts all-time open and merged
PRs (GitHub) or MRs (GitLab) in the same scope. Clicking a card opens its
description beside the board; each card can open in the browser, start an
agent on it, or become a to-do with the link pinned.

Drag a card to another column to move it on GitHub/GitLab itself: GitLab
labels (or close/reopen), GitHub close/reopen or your Project's Status (which
needs the `project` scope: `gh auth refresh -s project`). Columns only take
what makes sense — merged PRs/MRs stay put. A PR/MR that closes an issue on
the board is shown on that issue's card instead of as a card of its own; on
GitLab, an MR whose closed issue is not on the board lands on an issue it
mentions (`Onderdeel van #N`), so sub-issue MRs show on the parent. The
last board is kept on disk, so it appears at once, and agents can read and
move cards through the MCP tools.

The board stays off until you add a setup in Settings → Issues: before
that Podium fetches nothing (no `git`/`gh` calls in the background) and the
board just points you to Settings. GitHub works through your own `gh` login
(a setup can pick which `gh` account), github.com included; self-hosted
GitLab needs a personal access token with the `api` scope (moving cards and
unassigning write to GitLab), which lives only in the OS keychain (editing the
setup offers **Clear token**). A GitLab served under a path
(`https://host/gitlab`) keeps that path in the setup URL; the setup URL is
the GitLab itself, not a project page. In WSL-backend mode the distro's `gh`
and its login are used. The board refreshes every 5 minutes, on window focus after a minute, and on
demand; a failed refresh keeps the last board with the error inline.

### The personal assistant

Ask for something and an agent does it: every request is a job, and the panel on
the right lists them for all your projects. In Floor mode the front desk takes its
place.

- **Jobs** — a job is one request with its own thread. Type what needs doing at
  the top and press Enter; drop or paste files onto that line to send them
  along. An empty list offers a few example requests. Podium finds the project
  and starts an agent there by itself, and asks first when it is not sure or
  when you set it to (*New jobs*, below). A request about a
  [routine](#routines) starts an agent that proposes it. A job that belongs to no project gets
  a *helper* instead, which works the same way; when four are busy its card says
  that it waits in line. The list has **For you** (questions, then results, the
  longest waiting first), **Underway** and **Done**.
  Answer a question on its card. Click a card for its thread, where you can send
  a message and **Reopen** a finished job, and for the agent's terminal;
  **Back** or Esc returns to the list. What you typed and did not send yet is kept
  until you quit Podium. The title-bar button counts the jobs that need you.
- **The agent on a job** — it reports through `job_update` (what it is doing),
  `job_ask` (a question) and `job_done` (the result). Messages are typed into its
  terminal once it is free: not over your unsent draft or an open menu. A job
  keeps its agent: after a crash or a restart of Podium it comes back by itself,
  after a stop when you write something, on its conversation, and it hears what
  you wrote meanwhile. Podium asks first when it
  crashes twice in 10 minutes, or when the job was at work more than 12 hours ago
  or "remember agent sessions" is off. If the conversation is gone, a new agent
  takes over with the whole thread, in the worktree of the first one if that is
  still there. The job says so when the agent waits in its
  terminal, when it could not start, and when it stopped without a result (that
  last one not for Windows, WSL and Auggie agents). The agent of a finished job
  leaves after 10 minutes; a message brings it back.
- **Jobs in the same files** — in a git repository an agent on your job makes its
  own worktree, without asking, when "suggest worktree" is on or another agent
  runs in that project. Agents that still change the same files are told about
  each other once, and each thread names the other job. Your agents can see the
  other jobs in their project (`job_list`) and leave one a note (`job_handover`),
  which you see in its thread. An agent on a colleague's job can do neither, and
  gets no notes: what it hears could end up with that colleague.
- **From Slack and Teams** — every message there that waits for you becomes a
  job, one per thread, in the colleague's own words (see *External check*). No
  agent starts on it, and an agent that is there gets nothing new of it, until
  you say so: **Start** or **Cancel**, later **Go on** or **Ignore**. Answer the
  message yourself and the job closes, if no agent is on it.
- **Colleagues you trust** — trust someone from the question about their request,
  or under Settings → Assistant → Colleagues: an agent then starts at once on what
  they ask. An agent on a colleague's job can only read, trusted or not, until you
  press **Allow changes** on the job; from then on whatever a colleague writes
  waits for you, and so it does after you stopped the agent or removed its project
  from Podium, until you write in the thread or the terminal or start it again.
  The question and
  Settings show where someone writes and their id, and warn when another account
  has the same name. Other agents see such an agent only as "A colleague's
  request" and cannot read its terminal.
- **Writing back** — the agent on a colleague's job drafts its answer, and its
  questions for them, in the job: **Send**, **Edit** or **Don't send**. Your
  changes are kept when you close the thread, also when the agent writes a newer
  draft: you see both and yours is what goes out. It goes
  out in your name through your own Slack or Teams server, in the same thread,
  and ends with "Written by my AI assistant". To someone you trust, "On it" (your
  own words, in Settings) and short questions go out by themselves, and answers
  too with their switch on. They also hear it, once per job, when something has
  waited 15 minutes for your decision. An agent's own words only do so in a direct message,
  the one where you started to trust them; in a channel or a group you press
  Send. Podium checks every message before Claude may post it: the right place
  and exactly this text, or nothing. When it is not sure that one went out, it
  says so. In a channel of Teams, or outside a thread in a Slack channel, you
  copy the text.
- **New jobs** — Settings → Assistant → New jobs: **Start at once** (default) or
  **Ask me first**. One of yours that only looks something up or is about a
  routine always starts, and so does a routine's run.
- **What stays yours** — an agent on a job asks before it merges, makes a tag or
  a release (a [routine](#routines) with a shell is refused instead). No agent can force-push, delete a branch on the remote, push a tag or
  push to main or master in the usual spellings; one written another way (`git -C
  … push`, an alias) falls back to the normal permission prompt. Passing your own
  `--settings` in an agent's args turns the push rules off, except on a job.
- **Helpers** — a job that only looks something up gets a helper that reads: no
  shell, no file edits, and of Podium's tools only the read-only ones. The one
  that proposes a routine reads the same way. Any other
  has a shell, files and git, and asks for permission like every agent. Click
  *Terminal* in the job to see one at work. At most four run at once and the rest
  wait. They never show in a project's sidebar and do not count towards its agent
  cap. A routine's run in the Front office waits in the same line, but has the
  routine's tools and model and your settings. Without a model in your default Claude Code args a lookup runs on Haiku and
  the others on Sonnet. They start lean: no MCP servers of yours, skills,
  `CLAUDE.md`, hooks or auto-memory. Your permission rules still apply.
  Podium marks its own assistant folder as trusted in your Claude Code config
  (`~/.claude.json`, or the one in `CLAUDE_CONFIG_DIR`). Only if it cannot (a WSL
  backend, no Claude Code config yet) does the first helper ask: answer "Yes, I
  trust this folder" once in its terminal.
- **Rules** — what holds for every job, one line each, in Settings → Assistant →
  Rules: add, edit, remove, or switch one off, for everywhere or for one project.
  Agents on a job follow the ones that are on. A message in a
  thread that starts with "always", "never" or "from now on" offers to save it as
  one. When there are too many for one agent, Podium picks those that fit the job
  and says in the thread how many were left out; a rule you add or change after
  that goes to the job's next agent too. The memory file of earlier versions was
  turned into rules once and stays where it was.
- **External check** — every 5 minutes by default, and never more often, the
  Slack channels, Slack direct messages and Teams chats you listed (through your
  *own* MCP servers) are checked by a separate Haiku session. It can only read
  Slack and Teams: Podium decides about every tool it uses and refuses the rest,
  such as sending, mail, calendars and your other servers. Each check looks for messages from the last 2 days that ask you
  something and have no reply or emoji reaction from you (where your tools show
  reactions); each thread becomes a job. You are told when the check keeps failing,
  or keeps finding one of the two unreadable.
  Under **Settings → Assistant → Slack and Teams** you list what is checked,
  by name or id (`#release`, `Jane Doe`), each row with its own switch. Nothing
  listed means nothing is checked; there is no switch for all of Slack or Teams.
  The list is an instruction to the checking session, not access control: it can
  read your other conversations.
- **Desktop notifications** — Settings → Assistant → Notifications → "Desktop
  notifications". A job that needs you or has its result notifies you (toast,
  system notification and sound), also when a job that waits asks something new.
  With Podium in front that is a toast only, and nothing for the job on screen.
  So do, for an agent without a job, a question, a crash and work that is
  finished. The agent you are looking at stays quiet: the window is in front and
  its terminal is showing. Switched off, a terminal or agent that waits for input
  still shows a toast.
- **Power switch** — the power button in the title bar (next to the assistant
  button; on the front desk in Floor mode) turns the assistant off: Slack and
  Teams are not checked and nothing starts by itself. Agents at work go on. The
  choice is remembered. [Routines](#routines) wait too; **Run now** still works.

### Routines

A routine is a standing agent: a task, a place (an open project or the Front
office), a model, a schedule or only by hand, and exactly the tools you give it.

- **Make one** by asking on the job line, for example "Make a routine that runs
  `/shop-questions` every weekday at 09:00 and only reads in shop-db". An agent
  proposes it in the job's thread. Change, pause and remove work the same way.
  Or use the **Routines** button in the assistant panel (the front desk in Floor
  mode) and fill in the form. There the task can start with one of the skills of
  its place.
- **The card** of a proposal shows the whole routine: task, schedule, place,
  model and every tool by name, those that only read apart from those that can
  change or send. Nothing happens until you press its button (**Create**,
  **Save**, **Remove**, **Switch on** or **Switch off**). **Change first** opens
  it in the form, **No** drops it. Only you make or change a routine, and a
  colleague's job cannot even propose one. When two projects have the same name,
  you see their folders too.
- **Tools** — per MCP server **Reading only**, or single tools. Whether a tool
  only reads comes from the server's own mark, or else from its name. Apart from
  those: **Files** (none, read, or read and change in its folder), **Sub-agents**
  (held to the same tools, to check a text before it is sent for example) and
  **Shell**. It can always report, ask you and finish its job.
- **Each run** is a job with its own thread. It does not ask whether it may
  start. A run that finds nothing leaves the job list and stays in the routine's
  history as *Found nothing*; one you wrote on, or that asked you something,
  stays. One run at a time: while one is going or waits for you, the next is
  skipped. The agent of a finished run stops when the next one starts; write in
  its thread and it goes on. What was missed while your computer slept or Podium was closed is one
  run, on a day and in the hours of the schedule, and for a set time within a day.
  A run is also skipped, with the
  reason, when its project is not open or a chosen server is down (because its
  app is closed, say).
- **What you did not agree to stays off.** A project needs your trust in Claude
  Code first: start an agent there once and say yes. The same goes for each MCP
  server in its `.mcp.json`; until then the list shows it as *Not approved in
  Claude Code yet*.
- **The list** shows each routine's next and last run, with **Run now** and a
  switch for its schedule. A routine keeps its last 20 runs.

What it does not do:

- **With a shell there is no real limit.** It can run anything you can. Merges,
  tags, releases and force pushes in their plain forms are refused.
- A tool that runs queries can change data. The tool list says so.
- With a tool that sends, it sends without asking you.
- With file changes it can edit what you run later, such as a script or a test.
  It cannot edit `CLAUDE.md`, `AGENTS.md`, `.mcp.json` or `podium.yml`, only the
  files those refer to.
- Every run costs tokens again, also one that finds nothing.
- Your own Claude Code settings, hooks and skills stay in force. Your allow rules
  do not give it more tools, but settings an administrator manages can switch the
  lock off.
- It needs Claude Code 2.1.358 or later and does not run on Windows or WSL yet.

### Built-in MCP server

Podium runs a bearer-authenticated MCP server on an ephemeral localhost port
and exposes **37 tools** over it: process inspection and control, agent
spawning (and respawning a stuck agent with the answer in its prompt), the
full to-do, scratchpad and worktree surfaces, the Git board (`get_board`,
`move_board_item`), the job tools for an agent on a job (`job_update`,
`job_ask`, `job_done`, and between the agents on your jobs in one project
`job_list` and `job_handover`) and, for an agent on one of your own jobs,
`routine_options` and `routine_draft`, which only propose a
[routine](#routines).

Agents Podium spawns get the URL + token automatically. External clients go
through the stdio bridge (see below).

## Requirements

- **macOS or Windows** (Linux runs but isn't packaged yet)
- **Rust** toolchain (stable; see `rust-toolchain.toml`)
- **Node.js** + **pnpm**
- An agent CLI on your `PATH` if you want to spawn agents — e.g. `claude`
  ([Claude Code](https://docs.claude.com/en/docs/claude-code))
- Optional, on Windows: a WSL 2 distro, to run everything inside WSL (see
  [Windows with a WSL backend](#windows-with-a-wsl-backend))

## Build & run

Tasks run through [`just`](https://github.com/casey/just) (run `just` to list
recipes); the Tauri CLI is the local dev-dependency, so no global install.

```sh
just dev      # run the app (Vite + Tauri, hot reload)
just build    # production desktop bundle (.app + .dmg on macOS)
just ci       # rustfmt, clippy, tests, prettier, eslint, Vitest, build (shared `ci/common.just`)
```

`just dev`, `just build`, `just ci` and the other dev recipes (`just --list`) come from the shared rust-base repo: symlink a clone of
`Myrras/rust-base` as `~/.rust-base`.

## Configuring a project

Drop an optional `podium.yml` at a project root to declare dev-server
processes and agent defaults. The file is **strict** — an unknown key is a
readable error rather than a silent no-op, and a broken config still opens the
project.

```yaml
name: Webshop            # display name (default: folder name)
icon_initials: WS        # sidebar badge, max 2 chars
processes:
  - name: dev-server     # required
    command: pnpm dev    # required; run via $SHELL -lic
    cwd: web             # relative to the project root (no absolute paths, no ..)
    auto_start: true     # default false
    auto_restart: on-crash   # never (default) | on-crash | always
    env:
      PORT: "3000"
agents:
  default_adapter: claude-code   # wins over the global default
  extra_args: []                 # combined with global args per the merge mode
```

A folder without a `podium.yml` still opens fine. Reloading the config
replaces the processes it owns (stopping running ones) and leaves terminals
you added by hand alone.

## Settings

| Tab           | What's in it                                                                                                                          |
| ------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| **General**   | View (**Project mode** or **Floor mode**), theme (**dark**, **light**, **retro**, **glass dark**, **glass light**), reduce motion, terminal font size and shell command, notification sound (including your own file); on Windows, the WSL backend distro and whether Windows-drive projects run natively |
| **Agents**    | Default adapter, per-adapter command override and default args, how global and `podium.yml` args merge, "suggest worktree", "remember agent sessions" — when you quit Podium, each Claude Code agent in the list, running or not, is resumed on its conversation (after a `/clear`, the one from after it, with the same limits as a restart) the next time its project opens, with its to-dos and model; off by default, not for agents whose own args pick the session, kept for 14 days, forgotten when turned off; "remove exited agents after" — minutes after its last exit that a finished, crashed or stopped agent is removed from the list, with its terminal and to-do links (default 5, `0` = never, at most 1440; terminals and services stay); a [routine](#routines)'s run keeps only `--model` and `--effort` of the default args, and its own model wins |
| **Assistant** | New jobs: start at once or ask first. Rules (each with a switch, for everywhere or one project). Desktop notifications on/off. Slack and Teams: check interval (off, or 5 to 60 minutes) + the Slack channels, direct messages and Teams chats to check. Colleagues: whose requests start without asking you (their agents only read), whether answers go to them by themselves in a direct message, and what they read when an agent starts. |
| **Issues**    | GitHub/GitLab setups for the Git board: name, URL (`http://` kept), `gh` account or GitLab token (stored in the OS keychain)          |
| **MCP**       | One-click registration of the stdio bridge with Claude Code, Auggie and the Claude desktop app, with an installed indicator and a copyable command |

## Windows with a WSL backend

On Windows, Podium itself runs natively, but it can run **everything it
executes** inside a WSL distro: services from `podium.yml`, terminals,
agents, the personal assistant, git and worktrees, and the MCP install. Your
projects then live in the Linux filesystem, where builds and git are fast
and your Linux toolchain applies.

**Prerequisite: mirrored networking.** Agents in WSL reach Podium's MCP server
on `127.0.0.1`, which only works with WSL's mirrored networking. Add this to
`%UserProfile%\.wslconfig`, then run `wsl --shutdown`:

```ini
[wsl2]
networkingMode=mirrored
```

Podium checks this at startup in WSL mode and shows a warning if it's off.

**Turn it on.**

1. Install the agent CLIs you use (e.g. `claude`) **inside the distro**. In
   WSL mode Podium looks for them there, not on Windows.
2. In **Settings → General → Backend**, enter the distro name (for example
   `Ubuntu`; `wsl -l -q` lists yours).
3. Restart Podium. The backend is fixed at startup; the field shows a restart
   hint until you do.
4. Open projects by their WSL path, e.g.
   `\\wsl.localhost\Ubuntu\home\you\webshop`.

Commands in `podium.yml` then run through `bash -lic` inside the distro, so
your `.bashrc`/`.profile` PATH setup applies. Terminals open your distro
shell. **Settings → MCP → install** registers the bridge with the distro's
`claude`/`auggie`. Clear the field and restart to go back to native Windows.

**Projects on a Windows drive.** By default a project opened from `C:\…`
(or any other drive) runs in the distro too, through `/mnt/c/…`. If you would
rather keep those on Windows, turn on **Run Windows-drive projects natively**
under the distro field (it appears once a distro is set) and restart: a
drive project then runs its services, terminals, agents and git on Windows
itself (cmd.exe, Windows git, the Windows `claude`), while projects inside the
distro (`\\wsl.localhost\…`) keep running in WSL. With it on:

- install the agent CLIs on Windows as well — the **New agent** dialog
  checks for them where that project's agents will actually run;
- new terminals in a drive project open PowerShell, whatever the **Shell**
  setting says (that setting is for the distro's shell);
- `podium.yml` commands in a drive project are `cmd.exe` syntax, not bash.

The assistant and the MCP install always use the configured
backend.

Limits: the distro is one global setting, **Settings → Agents** reports the
CLIs found in the configured backend (the distro), and **Open in Warp** is
unchanged.

## Things you'd otherwise never find

Podium leans on direct manipulation, so a fair amount is not signposted.

**Keyboard**

| Keys                       | Where                | Does                                                             |
| -------------------------- | -------------------- | ---------------------------------------------------------------- |
| `⌘,` / `Ctrl+,`            | anywhere             | Open Settings (macOS goes through the native menu item)           |
| `Enter` / `Shift+Enter`    | job line, a job's thread | Start the job, or send / newline                              |
| `Escape`                   | an open job          | Back to the list                                                  |
| `Escape`                   | a routine's form     | Back to the list; there it closes Routines                        |
| `⌘Enter` / `Ctrl+Enter`     | New agent dialog     | Start the agent, also from the prompt field                       |
| `Enter` / `Escape`         | any inline field     | Commit / cancel a rename, tag, to-do or title edit                |
| `F5`, `⌘R` / `Ctrl+R`      | anywhere             | Deliberately swallowed — a reload would take your agents with it  |

**Mouse**

- **Double-click** a project name, process name or to-do title to rename it.
- **Click** a project's initials badge to give it its own colour;
  **right-click** it (or press **Delete** while it has focus) to reset it to
  the theme's accent.
- **Click** a subsection title (To-dos, Agents, Terminals, …) to collapse it to
  one line with a count; the collapse/expand-all button in the project header
  does every subsection of that project at once. Remembered across restarts.
  A collapsed project or section header shows how many of its hidden rows are
  working and need you, and a multi-select of to-dos
  or scratchpads keeps its "Start agent" bar while its section is folded.
- **⌘/Ctrl+click** a to-do or scratchpad title, or an agent/process row, to
  add it to a multi-select; **Shift+click** to extend the range over a list.
  Selected rows become chips at the job line, so your next
  job carries them as context; for to-dos and scratchpads the
  selection bar also starts one agent on the whole group. Selecting *text*
  anywhere — a detail pane, a terminal — does the same. Opening an item
  deliberately does not select it, and each chip has an × to drop it.
- **⌘/Ctrl+click** a spawn button to pick the adapter instead of using the
  default.
- **Drag** the project header grip to reorder projects.
- **Drag** the divider beside the sidebar or the assistant to resize it —
  both widths persist.
- **Collapse** a project header to fold all its subsections away; that too is
  remembered, per project.
- **Drop or paste** files and images straight onto the job line, at most five.
- Right-click is suppressed outside text fields — the webview's "Save as /
  Print" menu is not something a desktop app should offer.

**Behaviour worth knowing**

- Quitting while agents or terminals are running is intercepted with a
  warning, and window size and position are restored on next launch.
- Terminal scrollback survives tab switches: xterm instances live outside
  React in a registry keyed by process id.
- A routine's form keeps what you typed until you save it or quit Podium.
- Listing the tools of a place, for the form, a proposal or a run, starts its MCP
  servers and runs its hooks. No model is asked and no tool is called.
- A comment written over MCP cannot impersonate you — an author of
  "you"/"user" falls back to `agent`.
- Spawned agents get `PODIUM_PROJECT_ID` and `PODIUM_PROCESS_ID` in their
  environment; that's how an agent claims a to-do or renames its own session.
- A Claude Code agent's session title follows its Podium name, as
  `podium-<tag> <name>`, so `claude --resume` lists it by name. A rename shows
  up there at the agent's next prompt.
- `PODIUM_APP_DATA_DIR` overrides where the app (and the bridge) looks for its
  data directory.

## Pointing an external agent at Podium

Podium runs a bearer-authenticated MCP server and ships a stdio bridge
(`mcp-bridge`, a subcommand of the app binary) so external MCP clients keep
working across restarts even though the port and token rotate each launch.
Register it once — the Settings → MCP tab has one-click install cards, or by
hand for Claude Code:

```sh
claude mcp add --scope user --transport stdio podium -- /path/to/podium mcp-bridge
```

For Auggie:

```sh
auggie mcp add podium --command /path/to/podium --args mcp-bridge --replace
```

For the Claude desktop app, press **Add** on its card and restart the app.
Podium adds this to `claude_desktop_config.json` (macOS
`~/Library/Application Support/Claude/`, Windows `%APPDATA%\Claude\`) and
leaves the rest of the file as it is:

```json
{
  "mcpServers": {
    "podium": { "command": "/path/to/podium", "args": ["mcp-bridge"] }
  }
}
```

Everything stays on localhost.

Two more subcommands help statuslines and hooks: `podium todo-title` prints the
title of the to-do assigned to the current agent session (nothing when there is
none), and `podium scratchpad-create --title <t>` saves stdin as a new
scratchpad. See [the MCP server notes](docs/architecture/mcp-server.md#cli-subcommands-for-statuslines-and-hooks)
for a ccstatusline widget and a Claude Code `SessionEnd` hook.

Agents Podium spawns itself get the URL + token automatically. The token never
crosses the Tauri IPC bridge, is never logged, and reaches agents and the
stdio bridge only through 0600 files that are wiped on every start.

## Architecture

`podium-core` (zero Tauri dependency) holds the orchestration/PTY/MCP domain;
`src-tauri` is a thin IPC adapter; `src/` is the React frontend. See
[`docs/architecture/`](./docs/architecture/) for the full architecture and IPC
contract, and [`CLAUDE.md`](./CLAUDE.md) for conventions.

## Keeping this file current

This README is the user-facing half of the documentation; `CLAUDE.md` and `docs/architecture/` are the
contributor-facing half. A change that alters what a user can *see or do* —
a new feature, a shortcut, a setting, a `podium.yml` key, an MCP tool — belongs
in both, in the same PR as the change itself.
