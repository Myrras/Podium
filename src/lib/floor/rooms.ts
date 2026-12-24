import { useEffect, useRef, useSyncExternalStore } from "react";

import type {
  ProcessId,
  ResponseItem,
  ProcessInfo,
  ProjectId,
  ProjectInfo,
} from "../../ipc/types";
import {
  type ProcessActivity,
  UNTRACKED_ACTIVITY,
  useAgentActivityStore,
} from "../../state/agentActivityStore";
import { useAssistantStore } from "../../state/assistantStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProcessStore } from "../../state/processStore";
import { useProjectStore } from "../../state/projectStore";
import { useScratchpadStore } from "../../state/scratchpadStore";
import { useTodoStore } from "../../state/todoStore";
import { useWorktreeStore } from "../../state/worktreeStore";
import { pillState } from "../processStatus";
import { botVariants } from "./botVariant";
import { layoutRooms, roomSize, type WallFixture } from "./geometry";
import type { DeskState, RoomModel, Size } from "./types";

export function deskState(
  process: ProcessInfo,
  activity: ProcessActivity,
): DeskState {
  switch (pillState(process.status, process.kind.kind, activity)) {
    case "needs":
      return "needs";
    case "working":
      return "working";
    case "crashed":
      return "crashed";
    case "exited":
    case "notStarted":
      return "ended";
    default:
      return "idle";
  }
}

/** What the assistant's `agent:<pid>` Responses item adds to a desk: parked (quiet) or ready to review. */
export type DeskOverlay = "parked" | "review";

export function overlayOf(
  responses: ResponseItem[],
  processId: ProcessId,
): DeskOverlay | null {
  const item = responses.find((r) => r.key === `agent:${processId}`);
  if (item?.state === "parked") return "parked";
  return item?.state === "open" && item.reason === "review" ? "review" : null;
}

/** Ids of the agents parked right now; they count for nobody. */
const parkedIds = (responses: ResponseItem[], processes: ProcessInfo[]) =>
  new Set(
    processes
      .filter((p) => overlayOf(responses, p.id) === "parked")
      .map((p) => p.id),
  );

/** The desk states and their key, kept per processes and activity object: one pass per change, shared by every subscriber. */
let states: {
  processes: ProcessInfo[];
  details: Record<string, ProcessActivity>;
  list: DeskState[];
  key: string;
} | null = null;

function deskStates(
  processes: ProcessInfo[],
  details: Record<string, ProcessActivity>,
) {
  if (states?.processes === processes && states.details === details)
    return states;
  const list = processes.map((p) =>
    deskState(p, details[p.id] ?? UNTRACKED_ACTIVITY),
  );
  states = { processes, details, list, key: list.join() };
  return states;
}

/** Last size per room key, and the keys that grew at the latest size change of any room. */
const lastSize = new Map<string, Size>();
let grownKeys = new Set<string>();

/** Kept until the next size change so every caller agrees; cleared then so an old growth never wins a later push. */
function grown(sizes: { key: string; size: Size }[]): Set<string> {
  const changed = sizes.filter(({ key, size }) => {
    const last = lastSize.get(key);
    return !last || last.w !== size.w || last.h !== size.h;
  });
  if (changed.length === 0) return grownKeys;
  grownKeys = new Set(
    changed
      .filter(({ key, size }) => {
        const last = lastSize.get(key);
        return !!last && (size.w > last.w || size.h > last.h);
      })
      .map(({ key }) => key),
  );
  for (const { key, size } of changed) lastSize.set(key, size);
  return grownKeys;
}

/**
 * `list` oldest first, except that the ids in `saved` (a dragged desk order)
 * come first, in that order. Saved ids no longer there are skipped, so a new
 * agent lands last.
 */
export function orderDesks(
  list: ProcessInfo[],
  saved: ProcessId[] = [],
): ProcessInfo[] {
  const rank = new Map(saved.map((id, i) => [id, i]));
  const at = (p: ProcessInfo) => rank.get(p.id) ?? Infinity;
  // Two unsaved ids give NaN, which falls through to seq.
  return [...list].sort((a, b) => at(a) - at(b) || a.seq - b.seq);
}

/** Room model; `state` gives each process's desk state, `order` the dragged desk order per project root. */
function buildRooms(
  projects: ProjectInfo[],
  processes: ProcessInfo[],
  saved: Record<string, [number, number]>,
  order: Record<string, ProcessId[]>,
  state: (p: ProcessInfo) => DeskState,
  parked: Set<ProcessId>,
): RoomModel[] {
  const parts = projects.map((project) => {
    const own = processes.filter((p) => p.projectId === project.id);
    const kind = (k: string) =>
      orderDesks(own.filter((p) => p.kind.kind === k));
    const byAge = kind("agent");
    const agents = orderDesks(byAge, order[project.root]);
    const terminals = project.sections.terminals ? kind("terminal") : [];
    const services = kind("service");
    // A parked agent is quiet: it adds to no count.
    const states = agents.filter((p) => !parked.has(p.id)).map(state);
    // The fixtures RoomWall hangs, so the room is wide enough for them.
    const fixtures = (
      [
        project.sections.todos && "todos",
        project.sections.scratchpads && "scratchpads",
        project.sections.terminals && "commands",
        services.length > 0 && "services",
      ] as const
    ).filter((f): f is WallFixture => f !== false);
    return {
      project,
      agents,
      terminals,
      services,
      size: roomSize(agents.length + terminals.length, fixtures),
      needs: states.filter((s) => s === "needs").length,
      working: states.filter((s) => s === "working").length,
      crashed:
        states.filter((s) => s === "crashed").length +
        services.filter((s) => state(s) === "crashed").length,
      lit: states.some((s) => s === "working" || s === "needs"),
      // By age, not desk order: dragging a desk must not change a bot's look.
      variants: Object.fromEntries(botVariants(byAge.map((p) => p.id))),
    };
  });
  const items = parts.map((r) => ({
    key: r.project.root,
    size: r.size,
    hasDesks: r.agents.length + r.terminals.length > 0,
  }));
  const grew = grown(items);
  const places = layoutRooms(
    items.map((i) => ({ ...i, grown: grew.has(i.key) })),
    saved,
  );
  return parts.map(({ size, ...r }) => {
    const [x, y] = places[r.project.root];
    return { ...r, rect: { x, y, ...size } };
  });
}

const sameList = (a: ProcessInfo[], b: ProcessInfo[]) =>
  a.length === b.length && a.every((p, i) => p === b[i]);

/** `variants` follows `agents`, so it needs no check of its own. */
const sameRoom = (a: RoomModel, b: RoomModel) =>
  a.project === b.project &&
  a.needs === b.needs &&
  a.working === b.working &&
  a.crashed === b.crashed &&
  a.lit === b.lit &&
  a.rect.x === b.rect.x &&
  a.rect.y === b.rect.y &&
  a.rect.w === b.rect.w &&
  a.rect.h === b.rect.h &&
  sameList(a.agents, b.agents) &&
  sameList(a.terminals, b.terminals) &&
  sameList(a.services, b.services);

/** The last inputs and result; every caller shares it, so the layout runs once per change. */
let cache: {
  projects: ProjectInfo[];
  processes: ProcessInfo[];
  saved: Record<string, [number, number]>;
  order: Record<string, ProcessId[]>;
  states: string;
  parked: string;
  rooms: RoomModel[];
} | null = null;

/** The rooms of the current stores, outside React; unchanged inputs return the same array. */
export function getRooms(): RoomModel[] {
  const projects = useProjectStore.getState().projects;
  const processes = useProcessStore.getState().processes;
  const { floorPositions: saved, floorDeskOrder: order } =
    useLayoutStore.getState();
  // Activity ticks every second: depend on the desk states only.
  const { list, key } = deskStates(
    processes,
    useAgentActivityStore.getState().details,
  );
  const parked = parkedIds(useAssistantStore.getState().responses, processes);
  const parkedKey = [...parked].join();
  if (
    cache?.parked === parkedKey &&
    cache?.projects === projects &&
    cache.processes === processes &&
    cache.saved === saved &&
    cache.order === order &&
    cache.states === key
  )
    return cache.rooms;
  const byId = new Map(processes.map((p, i) => [p.id, list[i]]));
  const prev = new Map(cache?.rooms.map((r) => [r.project.id, r]));
  // Keep an unchanged room's object, so memo(Room) skips it.
  const rooms = buildRooms(
    projects,
    processes,
    saved,
    order,
    (p) => byId.get(p.id)!,
    parked,
  ).map((r) => {
    const old = prev.get(r.project.id);
    return old && sameRoom(old, r) ? old : r;
  });
  const same =
    cache?.rooms.length === rooms.length &&
    rooms.every((r, i) => r === cache!.rooms[i]);
  cache = {
    projects,
    processes,
    saved,
    order,
    states: key,
    parked: parkedKey,
    rooms: same ? cache!.rooms : rooms,
  };
  return cache.rooms;
}

/** Calls `onChange` on each change of a store the rooms read. */
export const subscribeRooms = (onChange: () => void) => {
  const off = [
    useProjectStore.subscribe(onChange),
    useProcessStore.subscribe(onChange),
    // The rooms read only floorPositions and floorDeskOrder from the layout store.
    useLayoutStore.subscribe((s, prev) => {
      if (
        s.floorPositions !== prev.floorPositions ||
        s.floorDeskOrder !== prev.floorDeskOrder
      )
        onChange();
    }),
    useAgentActivityStore.subscribe(onChange),
    useAssistantStore.subscribe((s, prev) => {
      if (s.responses !== prev.responses) onChange();
    }),
  ];
  return () => off.forEach((f) => f());
};

/** `getRooms` in React; re-renders only when the rooms change. */
export function useRooms(): RoomModel[] {
  return useSyncExternalStore(subscribeRooms, getRooms);
}

export function roomOf(
  processId: ProcessId,
  rooms: RoomModel[],
): RoomModel | null {
  return (
    rooms.find((r) =>
      [r.agents, r.terminals, r.services].some((l) =>
        l.some((p) => p.id === processId),
      ),
    ) ?? null
  );
}

// The section each list belongs to, and its store's refresh.
const LISTS = {
  todos: (id: ProjectId) => useTodoStore.getState().refresh(id),
  scratchpads: (id: ProjectId) => useScratchpadStore.getState().refresh(id),
  worktrees: (id: ProjectId) => useWorktreeStore.getState().refresh(id),
};
type ListKind = keyof typeof LISTS;

/**
 * Loads the to-dos, scratchpads and worktrees each project shows, once per
 * project and list (a new project or a section turned on), and saves room
 * places; FloorMap calls it.
 */
export function useFloorData(): void {
  const keys = useProjectStore((s) =>
    s.projects
      .flatMap((p) =>
        (Object.keys(LISTS) as ListKind[])
          .filter((k) => p.sections[k])
          .map((k) => `${k}\t${p.id}`),
      )
      .join("\n"),
  );
  const loaded = useRef(new Set<string>());
  useEffect(() => {
    const now = new Set(keys ? keys.split("\n") : []);
    for (const key of now) {
      if (loaded.current.has(key)) continue;
      const [kind, id] = key.split("\t") as [ListKind, ProjectId];
      void LISTS[kind](id);
    }
    // Forgets removed projects, so one added back loads again.
    loaded.current = now;
  }, [keys]);

  const rooms = useRooms();
  // Reset layout can leave `rooms` the same: the cleared positions rerun this.
  const saved = useLayoutStore((s) => s.floorPositions);
  useEffect(() => {
    const moved: Record<string, [number, number]> = {};
    for (const { project, rect } of rooms) {
      const at = saved[project.root];
      if (!at || at[0] !== rect.x || at[1] !== rect.y)
        moved[project.root] = [rect.x, rect.y];
    }
    if (Object.keys(moved).length > 0)
      useLayoutStore.getState().setFloorPositions(moved);
  }, [rooms, saved]);
}
