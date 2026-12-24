# Floor mode

An alternative to the sidebar and work area: a map with a room per project and
a desk per agent. Frontend only, except `ProcessInfo.seq` (creation order,
kept across a process restart) and `list_processes` sorted by it. UI in
`src/components/floor/`, pure logic in `src/lib/floor/`.

## Mode and entry

`layoutStore.mode` is `"project" | "floor" | null`, persisted in `podium.layout`.
`null` = not chosen: `ModeChooser` (a `Modal`) shows and the app renders Project
mode. Closing it without a choice keeps `null` (asked again next start). The
choice is changed in Settings > General > Appearance > View (`setMode`).
`App` renders `Floor` inside `<main>` when `mode === "floor"`; every
subscription stays mounted in App. `Floor` calls `floorStore.reset()` on unmount.

## Stores

- `layoutStore` (persisted): `floorPositions` (`project.root` → `[x, y]`),
  `setFloorPosition`, `setFloorPositions` (several, one write),
  `resetFloorPositions`; `floorDeskOrder` (`project.root` → agent ids, as
  dragged) and `setFloorDeskOrder`; `forgetProject(root)` drops the
  position and desk order too. Process ids are new after an app restart, so a
  saved desk order then matches nothing and desks fall back to oldest first.
- `floorStore` (memory): `camera {x,y,z}`, `animate`, `viewport`, `focus`
  (`"all"` | project id | `null` after a manual pan or zoom), `popover`,
  `terminalId`, `hoverDesk`, `agentModal`, `scratchpadAgentModal`, `fitted`
  (FloorMap fitted all once) and `moved` (`setCamera` ran since the last
  reset). The first fit skips when `moved` is set; it checks the flag, not the
  camera object, because StrictMode's simulated unmount runs `reset()`.
  After it, a changed room count fits all again while `focus` is `"all"`
  (projects are restored one by one); a remount or a room drag does not.
  `setCamera` defaults to `focus: null, animate: false`; `openTerminal` closes
  the popovers.
- `floorStore.deskPopover` (`"chat" | "list" | "tray" | null`): the front desk's
  popover. `openDesk`/`toggleDesk` clear `popover` and `openPopover` clears
  `deskPopover`, so one popover is open at a time. The bot, the queue's +N button
  and the nameplate + (`startAgentIn`: `setDraft` then `openDesk("chat")`) open them.
- The front desk holds the assistant's power button (`enabled`); the title bar
  shows the Assistant and power buttons only in Project mode.
- The pinned desk is `processStore.activeProcessId`; the open modal is
  `floorStore.terminalId`.

## Library (`src/lib/floor/`)

- `types.ts`: `RoomModel`, `DeskState` (`working | needs | idle | ended | crashed`),
  `Camera`, `Rect`, `Size`, popover and modal request types.
- `geometry.ts`: pure numbers, no DOM: `roomSize` (desk rows of fixed `DESK_H`),
  `snap` and `hits` (40 px grid, one cell apart), `layoutRooms` (saved spots
  first; overlapping rooms are pushed right or down, the one that did not grow
  moves; spots are kept when a room shrinks), `bounds`, `frame`, `zoomAt`, `toScreen`; zoom
  0.3 to 2, far below 0.4.
- `rooms.ts`: `deskState`, `useRooms`/`getRooms` (never write), `roomOf`,
  `useFloorData` (loads to-dos, scratchpads and worktrees once per added project and
  enabled section, forgetting removed projects, and writes back changed room
  positions in one `setFloorPositions`, also after Reset layout cleared them;
  only `FloorMap` calls it).
  `orderDesks` sorts a room's desks by `seq` (oldest first), with the ids of
  `floorDeskOrder` first in that order, so a new agent lands last; bot
  variants follow `seq`, so a drag never changes a bot's look.
  `getRooms` caches by input (projects, processes, positions, desk order, desk states), so
  the layout runs once per change for every caller; an unchanged room keeps its
  object so `memo(Room)` skips it. The desk states are mapped once per
  processes or activity object, not per subscriber. `useRooms` is
  `useSyncExternalStore` over `subscribeRooms`, which skips layout-store
  changes that leave `floorPositions` and `floorDeskOrder` alone.
  `grown` tracks which rooms grew at the latest size change, for `layoutRooms`.
- `camera.ts`: `jumpTo("all" | projectId)` (animated), `zoomBy`, `showAgent`.
- `startAgent.ts`: `startAgentIn` for the nameplate +. As assistant context it
  attaches one project at most (`setSelectedProject`); × on its chip detaches
  it in the selection store.
- `menus.ts`: right-click items (`processMenu`, `todoMenu`, `scratchpadMenu`) for
  `ContextMenu`; used by desks, wall notes, notebooks, rack lights and the to-do
  and scratchpad popover rows. Items that stop or remove something set `confirm`
  on `MenuItem` (`ContextMenu.tsx`) and ask inside the menu. `openProcess` (pin
  and open the modal) and `todoAgentAction` (Open the agent / Start agent) are
  the one way to do those; desks, Next and the to-do popover footer use them.
  `WorktreesPopover.tsx` shares worktree removal (`src/lib/worktrees.ts`) and
  the project menu the rename rule (`src/lib/projectName.ts`) with the sidebar.
  The `worktrees` fixture kind (the nameplate's Worktrees button) reuses
  `CommandsFixturePopover` scoped to one worktree (`itemId` = its name; cwd
  `.podium/worktrees/<wt>`) for its run-a-command view, and passes the worktree
  to Edit commands too. A row has no agent actions (agents start in the project
  root). Its terminal and command icons follow `sections.terminals`; remove is
  hidden while a process of the project is active in the worktree.
- `terminalCommands.ts` (`useTerminalCommands`) and `terminals.ts` `runCommand`:
  justfile recipes and saved commands, run in a new terminal.
- `waypoints.ts`: edge markers for rooms that need you and are out of view.
  `edgeSpot` places one marker on the viewport edge, clear of the others: along
  it forward, then back, then on a row or column further inward (up to the
  middle); `beacons.ts` uses it for focused agents (`deskRect` mirrors
  `Room`'s flex-wrap desk grid), clear of the room waypoints too.
- `sprites.ts` + `Bot.tsx`: pixel art as SVG data URLs, 8 bot heads; only a
  working bot moves. `botVariant.ts` gives each agent in a room its own head (`RoomModel.variants`, set in `buildRooms`). Idle
  and ended bots are grey; the desk adds a floating Zzz for idle only.

## Components

`Floor` → `FloorHeader`, `FloorMap` + `FloorWaypoints` + `FocusBeacons` + `FrontDesk`, then
`FloorStatusBar`, `FloorPopovers`,
`FrontDeskPopovers` (anchored on `data-desk="<chat|list|tray>"`: `ResponsesSection`,
or `AssistantChat` with its controls in the popover header; after its first open
the chat popover stays mounted, hidden and inert via `Popover`'s `open={false}`,
so reopening keeps log, scroll and state without refetching; hidden, it
releases kept focus and never calls `onClose`), `FloorTerminalModal`,
`FloorBoardModal`, `FloorAgentModals`. `FloorMap` → `Room` → `RoomNameplate`, `RoomWall`, `Desk`.
`Room` makes its agent desks draggable (native HTML5 drag, `Desk`'s `drag`
prop): a drop on another desk of the same room takes that desk's place
(`reorderIds`) and saves the room's order with `setFloorDeskOrder`. Desks are
buttons, so `FloorMap` never starts a pan on them.

- The Git board (`openBoard`) is `FloorBoardModal`: a portal overlay like the
  terminal modal, with `BoardRefresh` and `GitBoard` in a card sized by
  `useSavedSize("board")`. The map stays mounted behind it. Esc closes it unless
  the search field handled it (`preventDefault`); `FloorMap` and `FloorHeader`
  ignore Esc while it is open.
- The camera never goes through React state: `FloorMap` subscribes to the store
  and writes the world layer's `transform`, `--z` and `data-far` (z < 0.4;
  labels hide with `:global([data-far])`). Only transform and opacity animate;
  `--z` is registered with `@property` so it animates with the layer, and
  nameplates and desk marks counter-scale by `1 / --z`. `FloorWaypoints` does
  the same: React renders the set of markers, a store subscription writes their
  positions, and they transition only when `animate` is set.
- Pan starts from a pointerdown whose target is outside
  `button, [role="button"], a, input, textarea, select, [data-no-pan]`, after
  4 px. Every clickable thing on the map is a `<button>` or has `data-no-pan`.
  A pointerdown from a portalled `ContextMenu` (outside the map in the DOM,
  inside it for React) is ignored.
- The map and its waypoint layer are clipped (`overflow: clip`), never
  scrolled. A keyboard (`:focus-visible`) focus on something on the map that is
  not fully in view jumps to its room.
- A room moves by dragging its nameplate (snapped to the grid, a colliding
  spot is dropped) or with the arrow keys on it. A drag start (past the click
  slop) closes the open popover. A cancelled drag
  (`pointercancel`) snaps back and saves nothing.
- Popovers anchor on `data-fixture="<projectId>:<todos|scratchpads|commands|services|menu>"`;
  `FloorPopovers` looks it up on each render and closes when it is gone, so
  fixtures stay mounted while open. `Popover` also closes when its anchor is
  hidden (`checkVisibility`: the nameplate buttons below z 0.4). One popover at
  a time. `Popover` places
  itself on open, on window resize, through a `ResizeObserver` on anchor and
  popover, and one frame after each move of its optional `follow`
  subscription; an animated move is followed with rAF for `MOTION.slow`
  (`--dur-4`), then the loop stops. A drag of its resize corner (the popover's
  own size callback with a changed inline size) does not move it; a changed
  `sizeKey` places it again. `Popover` and `ContextMenu` know nothing
  of the floor: the fixture popovers, `Desk` and `RoomWall` pass
  `followCamera` (`lib/floor/follow.ts`, fires on each `floorStore` camera
  change and when a room moves or resizes, a push or re-layout, so the popover
  re-places to its fixture). Both clamp to the window with `clampToViewport` (`lib/viewport.ts`).
- A right-click menu closes on Esc, an outside mousedown or wheel, a window
  resize and each `follow` move (pan, zoom or jump), so it never stays at a
  stale spot. `useContextMenu(follow?)` defaults to the enclosing popover's
  `follow`, so the to-do and scratchpad rows in a popover close theirs too.
- A section hidden in `ProjectInfo.sections` hides its fixture (Commands follows
  `terminals`). Services show only when the project has any.
- A `podium.yml` error (`configError`) shows as an icon on the nameplate and as
  text in the project menu and the Services popover.
- To-do and scratchpad popovers fill the `Popover` header and footer through
  `PopoverSlot`. They pass `sizeKey` only while an item is open (`todo`,
  `scratchpad`), not for the lists; the terminal modal's card uses `terminal`
  and the Git board `board`. Leaving the key clears the inline size. CSS `resize: both`, and `useSavedSize`
  (`lib/useSavedSize.ts`) restores the size saved in localStorage
  (`podium.size.<key>`) when it fits the window and saves each dragged size
  (only when the inline size changed, so a CSS max-size clamp is not saved).
  An inline width or height marks a user size, so `Popover` sets its default
  width through `--popover-w`. No fullscreen in a popover: the scratchpad pane
  offers it only outside one. The Commands popover (`CommandsFixturePopover`) lists commands
  with a search field (arrow keys, Enter) and has Edit commands in the header.
- A terminal stalled on a prompt (state `needs`) counts as needing you like a
  waiting agent: `?` on its desk, the room's `needs` and Next.
- Stopped terminals: `Desk` greys the art and labels it "stopped". The terminal
  modal shows the state; × closes it (after a confirmation); the nameplate's Git board icon calls `openBoardInWorkArea` and its terminal icon calls
  `newTerminal` and opens the new terminal in the modal (`openTerminal`).

## Front desk

`FrontDesk` is pinned to the bottom-right of the map area, outside the world
layer. It is where jobs ([jobs.md](jobs.md)) start and come back.

- The job line is `JobComposer`, always on the desk.
- Queue (a list): one figure per job in `groupJobs().forYou` (questions, then
  results, longest waiting first), then the open Responses items, except an
  `agent:<process id>` item about an agent that has a job. Six show; "+N" opens
  the `list` popover (the `forYou` jobs, then `ResponsesSection`, without the
  same agent items: `jobAgentKeys` in `lib/jobs.ts`).
- Of the popovers only `chat` and `list` show the Responses, so an open `tray`
  does not hold back their notifications (`assistantStore`).
- A job figure's card (`JobBrief`, CSS hover or focus-within) holds the question
  with `JobQuestion`, or the status line and Open; the figure itself calls
  `openJob`. A colleague's job is a person sprite with their name. Hover and
  focus set `hoverDesk` to the agent's process id.
- New questions are announced only here: one `QuestionAnnouncer` per job,
  mounted before the question arrives.
- `FrontDeskTray`: the button with the number of finished jobs (no number when
  empty) and the `tray` popover's list, newest first, searchable past 10, with
  Reopen.
- `PaperFlight`, mounted by `FrontDesk` beside the desk: a paper flies to the
  room when a job created since the floor opened gets its project. The target is
  computed from the room's rect and the camera at take-off; for a room off
  screen it is the edge (`edgeSpot`). At most 5 at once, none with reduced
  motion. `FLIGHT_MS` mirrors the CSS duration.

## Jobs on the floor

A desk is a job (see `jobs.md`). `RoomModel.desks` lists the room's desks in the
order they stand: an agent with its job, an agent without one, or a job without
a running agent. `RoomModel.agents` still holds every agent, also one whose desk
is cleared.

- **Which desk.** `deskGroups` (`rooms.ts`) pairs an agent with `jobOfProcess`.
  Two gaps are bridged so a job never has two desks: an ended process the job
  let go of but which is still listed, and a new agent that is announced before
  its job knows it (matched on the name, which the dispatcher takes from the
  job). A job of a closed project has no desk.
- **Same place.** `seats` (memory) remembers a job's place and its bot's look by
  job and process id, so an agent that starts or comes back sits down where the
  job stood. A dragged order saves both ids. `Room` keys a desk by its job, so
  `JobDesk` is swapped for `Desk` in the same slot.
- **State.** `needsYou` counts as "needs" whatever the agent does (also over
  Parked). `ready` shows the review mark. The label is the status line, except
  when the agent is gone.
- **Click.** A job opens its thread (`openJob` → `JobModal`), an agent without a
  job its terminal. `JobModal` uses the terminal modal's card, with its own saved
  size (`job`). Esc closes it, except from the terminal.
- **Clearing.** A `done` job has no desk unless its thread is open
  (`floorStore.jobId`). Its process keeps running. `Room` shows the desk that
  left as an inert copy that fades out where it stood; a whole room that goes
  (the Front office) does not fade.
- **Front office** (`OFFICE` in `types.ts`): the room of jobs without a project,
  only there while it has a desk. A `starting` job without an agent is left out,
  since it may still get a project. Its agents are the assistant's sub-agents:
  they are in `assistantStore.subagents`, not in `processStore`, so they come in
  through `subagentProcess`, cannot be kept in view, and their terminal opens
  with `openSubagentInWorkArea`. In `layoutRooms` it `yields`: it takes a free
  spot and never pushes a room.
- **Links.** `JobLinks` draws a line between two desks of the room whose jobs name
  each other in `linked`: straight between neighbours, else through the gaps
  around the desks (`linkPath`). It comes before the desks, so they cover it. Not
  below `FAR_Z`, where only its label stays.
- **Snapshots.** `jobs:changed` brings every job as a new object. `keepSame` hands
  out the old one for a job that did not change, so only the rooms of changed
  jobs re-render.

### The question bubble

`JobBubble` is the "?" mark (a button beside the desk button, so a press never
drags the desk or opens the thread) plus the bubble around `JobQuestion`. `Room`
opens one per room: the longest-waiting question, or the one whose mark was last
hovered, focused or clicked. An open bubble stays while others come and go.
A click on the mark of the open bubble closes it: the questions asked by then
stay shut until the mark is entered, focused or clicked again, a new one still
opens by itself.
Below `BUBBLE_Z` it closes, and the mark opens the thread.

`bubbleSpot` (`geometry.ts`) places it: above the desk, else right, left or
below, whichever fits first. It covers no "?" mark of the room
(`RoomModel.marks`) and stays between the room's sides, its floor and one grid
cell above it. Rooms are at least one cell apart, so bubbles of two rooms cannot
meet either. A bubble that fits nowhere is cut to the largest spot and scrolls.
It knows the desk's layout from `Desk.module.css` (pad and mark), which is why
every desk starts at the top of its slot. The bubble may cover the wall and the
names of other desks.

## Focus mode

`floorStore.focused` lists the agents kept in view, in focus order;
`toggleFocus` and `unfocus` change it. It is memory only (process ids change
every run), survives `reset()`, and drops processes that disappear. The desk's
target button and F toggle it. `FocusBeacons` (next to `FloorWaypoints`, same
pattern: React renders the set, a store subscription writes positions) shows a
beacon on the map edge for each focused agent whose desk centre is out of view:
bot head, state dot and time in that state; needs input adds an opacity-only
pulsing halo. Hover or focus opens a card with project, to-do, worktree and the
last 3 non-frame lines of `readViewportText` (the live xterm screen, read on
render, never logged; empty without a registry terminal) and an × that
calls `unfocus`. Click is `jumpTo` the agent's room; Shift-click `openProcess`.

## Terminals for prompt detection

The activity monitor reads input prompts off the xterm screen, and Floor opens a
terminal only in the modal. While mounted, `Floor` therefore calls
`acquireTerminal` (never opened in the DOM) for each running terminal, and each
running agent whose activity is not `reported`; services and stopped processes
get none. An unopened xterm has the PTY's default 80x24 grid, and its replies to
queries in a replayed snapshot are not sent to the PTY, except for the first
snapshot of a process started less than 5 s ago. Sub-agents are not covered.

## Esc and terminal rules

- No `keydown` listener on `window` or `document`. Esc "show all" is an
  `onKeyDown` on the map viewport and one on the header root; both do nothing
  while a popover or the terminal modal is open. So that Esc works after a
  click, the header root is `tabIndex={-1}` (WebKit focuses that instead of the
  clicked button), and a jump from an edge marker or beacon, which then
  unmounts, focuses the map viewport (`focusFloorMap`; not in `jumpTo`, which
  automatic refits also use).
- A popover closes on Esc only while focus is inside it (it takes focus on open
  and gives it back to the anchor on Esc and ×, unless `onClose` focused
  something else; an outside mousedown leaves focus to the click). A `Modal`'s
  backdrop is `data-popover-keep`, so cancelling a modal keeps the popover.
- Key handlers sit on the surface, so focus must not end up on `<body>`.
  WebKit drops it there without a blur when the focused element is removed:
  `useKeepFocus` (popover, board card, terminal card, map viewport) then focuses
  the surface again. A `focusout` to nothing from an element still there a
  microtask later means the user moved away: no refocus. A close calls its
  `release` before blurring a field.
  `ContextMenu` and `Modal` give focus back to where it was (`returnFocus`),
  only if it is still inside them or on `<body>`. The terminal modal and the
  board do the same (`useReturnFocus`), with the map viewport
  (`[data-floor-map]`) when the opener is gone; swapping their content (Next)
  keeps the first opener. `Modal` focuses its card once mounted, unless a child
  took the focus. The Commands search field takes no focus while Edit commands
  is open. The Git board's search field clears on Esc; empty,
  it blurs and lets Esc through, so the next handler closes the board.
- The board's card ignores keys bubbled from a modal portalled out of it.
- Close blurs first: `Popover` (Esc, ×, outside mousedown, a vanished anchor)
  and `FloorTerminalModal` (× and the overlay) blur a focused element inside
  them (`blurWithin`) before they close, so a field's own onBlur commit saves
  it. React delivers no blur for an element its commit removes, so fields keep
  no unmount commit of their own. An Esc a field uses to cancel its edit calls
  `preventDefault`, so it neither closes nor commits. Only real autosave
  flushes (to-do description, scratchpad content) still run on unmount.
- `FloorTerminalModal` is a portal overlay, not `Modal`: Esc must reach the
  terminal (Claude Code uses it) and the card must not scale (xterm mouse
  mapping). It closes with its button or a mousedown on the overlay. Esc in the
  rename field only cancels the edit. Enter or Esc there, and the end of the
  Stop/Close question, focus the terminal again (`focusTerminal`); a rename
  that ends by a click elsewhere does not. Tab is trapped in the card; a
  focused xterm sends Tab and Esc to the PTY.
- The modal has one header bar: `TerminalPane`'s, filled through its optional
  `leading`, `trailing`, `onRename` (agents and terminals only) and `hideActions`
  props (the modal draws no bar of its own). Stop is an icon at the far left.
- Agent actions map to existing commands: Resume = `startProcess`, Stop
  = `stopProcess`. Stop (`stopIfRunning`, shared by the menus and the modal)
  re-reads the status when confirmed and stops only a running process. Close
  agent/terminal (`closeProcess`) reads the current process when it runs, calls
  `processStop` while it is active, keeps the process and its modal (toast)
  when the stop fails, and otherwise calls `removeProcess` and then hides the
  modal. × closes the agent or
  terminal (Shift skips the confirm; services and sub-agents only hide); a click
  beside the card hides the modal and keeps the process running; `Next: <name>` opens the next
  waiting agent or terminal. Stop and × (close) ask first in a confirm
  dialog inside the card (Esc only cancels it).

## Not built

Multi-select as assistant context, Open in Warp,
section toggles in Floor mode, a Stopping light, keyboard travel between rooms,
answer buttons in the modal.
