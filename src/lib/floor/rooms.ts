import { useEffect, useRef, useSyncExternalStore } from "react";

import type { JobId, JobSummary } from "../../ipc/jobs";
import type {
  ProcessId,
  ResponseItem,
  ProcessInfo,
  ProjectId,
  ProjectInfo,
  SubagentInfo,
} from "../../ipc/types";
import {
  type ProcessActivity,
  UNTRACKED_ACTIVITY,
  useAgentActivityStore,
} from "../../state/agentActivityStore";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProcessStore } from "../../state/processStore";
import { useProjectStore } from "../../state/projectStore";
import { useScratchpadStore } from "../../state/scratchpadStore";
import { useTodoStore } from "../../state/todoStore";
import { useWorktreeStore } from "../../state/worktreeStore";
import { jobOfProcess } from "../jobs";
import { pillState } from "../processStatus";
import { subagentProcess } from "../subagents";
import { botVariants } from "./botVariant";
import { layoutRooms, roomSize, type WallFixture } from "./geometry";
import {
  OFFICE,
  type DeskModel,
  type DeskState,
  type RoomModel,
  type Size,
} from "./types";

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

/** The desk of a job: its question to the user counts whatever its agent does. */
export const jobDeskState = (
  job: JobSummary | null | undefined,
  agent: DeskState,
): DeskState => (job?.state === "needsYou" ? "needs" : agent);

/** The colleague a job is for; null when it is the user's own. */
export const askerOf = (job: JobSummary | null): string | null =>
  job?.origin.type === "colleague" ? job.origin.name : null;

export const deskKey = (d: DeskModel): JobId | ProcessId =>
  d.job ? d.job.id : d.process!.id;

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
 * `byAge` as it is, except that the ids in `saved` (a dragged desk order, of
 * jobs and agents) come first, in that order. Saved ids no longer there are
 * skipped, so a new desk lands last.
 */
function orderDesks(byAge: DeskModel[], saved: string[] = []): DeskModel[] {
  const rank = new Map(saved.map((id, i) => [id, i]));
  const at = ({ job, process }: DeskModel) =>
    rank.get(job?.id ?? "") ?? rank.get(process?.id ?? "") ?? Infinity;
  // Two unsaved desks give NaN: the sort is stable, so they stay by age.
  return [...byAge].sort((a, b) => at(a) - at(b) || 0);
}

/**
 * Hands out the previous object of an item that did not change: a snapshot
 * brings every job anew, and only the rooms of the changed ones may re-render.
 */
function keepSame<T extends { id: string }>() {
  let last: T[] = [];
  let kept = new Map<string, { json: string; item: T }>();
  let out: T[] = [];
  return (items: T[]): T[] => {
    if (items === last) return out;
    last = items;
    const next = new Map<string, { json: string; item: T }>();
    for (const item of items) {
      const json = JSON.stringify(item);
      const old = kept.get(item.id);
      next.set(item.id, old?.json === json ? old : { json, item });
    }
    kept = next;
    out = [...next.values()].map((k) => k.item);
    return out;
  };
}

/** `derive`, run again only when its input is another object. */
function once<A, B>(derive: (input: A) => B) {
  let last: { input: A; output: B } | null = null;
  return (input: A): B => {
    if (last?.input !== input) last = { input, output: derive(input) };
    return last.output;
  };
}

const sameJobs = keepSame<JobSummary>();
const jobsById = once((jobs: Record<JobId, JobSummary>) =>
  Object.fromEntries(sameJobs(Object.values(jobs)).map((j) => [j.id, j])),
);
const sameHelpers = keepSame<ProcessInfo>();
/** The assistant's sub-agents as processes: they work on the jobs without a project. */
const helpersOf = once((subagents: SubagentInfo[]) =>
  sameHelpers(subagents.map(subagentProcess)),
);
/** The processes and the sub-agents; the same array while neither changed. */
let everyone: Record<"processes" | "helpers" | "all", ProcessInfo[]> | null =
  null;
function withHelpers(processes: ProcessInfo[], helpers: ProcessInfo[]) {
  if (helpers.length === 0) return processes;
  if (everyone?.processes !== processes || everyone.helpers !== helpers)
    everyone = { processes, helpers, all: [...processes, ...helpers] };
  return everyone.all;
}

/**
 * A job's place among the desks and its bot's look, by job and by process id,
 * from the first time it was seen. An agent that starts for a job, or comes
 * back for it, is a new process: with its job's seat it sits down in the same
 * place. In memory: process ids are new every run.
 */
interface Seat {
  seq: number;
  look: string;
  /** The job's latest agent. */
  processId: ProcessId | null;
}
const seats = new Map<JobId | ProcessId, Seat>();

function takeSeat({ process, job }: DeskModel, newest: number): void {
  if (!job) return;
  const seat = seats.get(job.id) ??
    (process && seats.get(process.id)) ?? {
      // Between the agents of before and after it; a sub-agent has no order.
      seq: process && !process.subagent ? process.seq : newest + 0.5,
      look: process?.id ?? job.id,
      processId: null,
    };
  if (process) {
    seat.processId = process.id;
    seats.set(process.id, seat);
  }
  seats.set(job.id, seat);
}

const seqOf = (d: DeskModel): number =>
  seats.get(deskKey(d))?.seq ?? d.process?.seq ?? 0;

/** Every agent and job that may have a desk, by the id of its room. */
function deskGroups(
  processes: ProcessInfo[],
  helpers: ProcessInfo[],
  jobs: Record<JobId, JobSummary>,
  order: JobId[],
  openJob: JobId | null,
): Map<ProjectId, DeskModel[]> {
  const out = new Map<ProjectId, DeskModel[]>();
  const add = (room: ProjectId, desk: DeskModel) =>
    out.set(room, [...(out.get(room) ?? []), desk]);
  const seated = new Set<JobId>();
  const idle = order.flatMap((id) =>
    jobs[id] && !jobs[id].agent?.processId ? [jobs[id]] : [],
  );
  /**
   * The job of an agent the job does not name: its last one, which ended, or
   * its first one, which is announced before the job knows it. The dispatcher
   * names an agent after its job.
   */
  const unnamed = (p: ProcessInfo) =>
    idle.find(
      (j) =>
        !seated.has(j.id) &&
        (seats.get(j.id)?.processId === p.id ||
          (!j.agent &&
            j.title === p.name &&
            (!j.project || j.project.id === p.projectId))),
    );
  for (const process of processes) {
    if (process.kind.kind !== "agent") continue;
    const job =
      jobOfProcess(jobs, order, process.id) ?? unnamed(process) ?? null;
    if (job) seated.add(job.id);
    add(process.projectId, { process, job });
  }
  for (const id of order) {
    const job = jobs[id];
    if (!job || seated.has(id) || clears(job, openJob)) continue;
    if (job.project) {
      if (job.project.id) add(job.project.id, { process: null, job });
      continue;
    }
    // Still looking for its project: at the front desk, not in a room.
    if (job.state === "starting" && !job.agent) continue;
    const process = helpers.find((p) => p.id === job.agent?.processId) ?? null;
    add(OFFICE.id, { process, job });
  }
  const newest = processes.reduce((n, p) => (p.seq > n ? p.seq : n), 0);
  for (const desks of out.values())
    desks.forEach((desk) => takeSeat(desk, newest));
  return out;
}

/** A finished job leaves the floor once its thread is closed. */
const clears = (job: JobSummary | null, openJob: JobId | null) =>
  job?.state === "done" && job.id !== openJob;

/** Room model; `state` gives each process's desk state, `order` the dragged desk order per project root. */
function buildRooms(
  projects: ProjectInfo[],
  processes: ProcessInfo[],
  saved: Record<string, [number, number]>,
  order: Record<string, ProcessId[]>,
  state: (p: ProcessInfo) => DeskState,
  parked: Set<ProcessId>,
  groups: Map<ProjectId, DeskModel[]>,
  openJob: JobId | null,
): RoomModel[] {
  const office = groups.has(OFFICE.id) ? [OFFICE] : [];
  const parts = [...projects, ...office].map((project) => {
    const own = processes.filter((p) => p.projectId === project.id);
    const kind = (k: string) =>
      own.filter((p) => p.kind.kind === k).sort((a, b) => a.seq - b.seq);
    const byAge = (groups.get(project.id) ?? []).sort(
      (a, b) =>
        seqOf(a) - seqOf(b) ||
        (a.job?.createdAt ?? "").localeCompare(b.job?.createdAt ?? ""),
    );
    const all = orderDesks(byAge, order[project.root]);
    const desks = all.filter((d) => !clears(d.job, openJob));
    const lookOf = (d: DeskModel) => seats.get(deskKey(d))?.look ?? deskKey(d);
    const looks = botVariants(byAge.map(lookOf));
    const isParked = (d: DeskModel) =>
      !!d.process && parked.has(d.process.id) && d.job?.state !== "needsYou";
    const stateOf = (d: DeskModel) =>
      jobDeskState(d.job, d.process ? state(d.process) : "ended");
    const terminals = project.sections.terminals ? kind("terminal") : [];
    const services = kind("service");
    // A parked agent is quiet: it adds to no count.
    const states = desks.filter((d) => !isParked(d)).map(stateOf);
    // The fixtures RoomWall hangs, so the room is wide enough for them.
    const fixtures = (
      [
        project.sections.todos && "todos",
        project.sections.scratchpads && "scratchpads",
        project.sections.terminals && "commands",
        services.length > 0 && "services",
      ] as const
    ).filter((f): f is WallFixture => f !== false);
    const needs = [...states, ...terminals.map(state)].filter(
      (s) => s === "needs",
    ).length;
    const working = states.filter((s) => s === "working").length;
    return {
      project,
      desks,
      marks: desks.flatMap((d, i) =>
        isParked(d) || stateOf(d) === "needs" ? [i] : [],
      ),
      agents: all.flatMap((d) => d.process ?? []),
      terminals,
      services,
      size: roomSize(desks.length + terminals.length, fixtures),
      needs,
      working,
      crashed:
        states.filter((s) => s === "crashed").length +
        services.filter((s) => state(s) === "crashed").length,
      lit: working > 0 || needs > 0,
      // By age, not desk order: dragging a desk must not change a bot's look.
      variants: Object.fromEntries(
        byAge.flatMap((d) =>
          [d.process?.id, d.job?.id].flatMap((id) =>
            id ? [[id, looks.get(lookOf(d))!]] : [],
          ),
        ),
      ),
    };
  });
  const items = parts.map((r) => ({
    key: r.project.root,
    size: r.size,
    hasDesks: r.desks.length + r.terminals.length > 0,
    yields: r.project === OFFICE,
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

const sameDesks = (a: DeskModel[], b: DeskModel[]) =>
  a.length === b.length &&
  a.every((d, i) => d.process === b[i].process && d.job === b[i].job);

/** `variants` follows `agents` and `desks`, so it needs no check of its own. */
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
  a.marks.join() === b.marks.join() &&
  sameDesks(a.desks, b.desks) &&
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
  jobs: Record<JobId, JobSummary>;
  helpers: ProcessInfo[];
  openJob: JobId | null;
  rooms: RoomModel[];
} | null = null;

/** The rooms of the current stores, outside React; unchanged inputs return the same array. */
export function getRooms(): RoomModel[] {
  const projects = useProjectStore.getState().projects;
  const processes = useProcessStore.getState().processes;
  const { floorPositions: saved, floorDeskOrder: order } =
    useLayoutStore.getState();
  const { responses, subagents } = useAssistantStore.getState();
  const { jobs, order: jobOrder } = useJobStore.getState();
  const { jobId: openJob } = useFloorStore.getState();
  const helpers = helpersOf(subagents);
  const agents = withHelpers(processes, helpers);
  // Activity ticks every second: depend on the desk states only.
  const { list, key } = deskStates(
    agents,
    useAgentActivityStore.getState().details,
  );
  const parked = parkedIds(responses, processes);
  const parkedKey = [...parked].join();
  if (
    cache?.parked === parkedKey &&
    cache?.projects === projects &&
    cache.processes === processes &&
    cache.saved === saved &&
    cache.order === order &&
    cache.states === key &&
    cache.jobs === jobs &&
    cache.helpers === helpers &&
    cache.openJob === openJob
  )
    return cache.rooms;
  const byId = new Map(agents.map((p, i) => [p.id, list[i]]));
  const prev = new Map(cache?.rooms.map((r) => [r.project.id, r]));
  // Keep an unchanged room's object, so memo(Room) skips it.
  const rooms = buildRooms(
    projects,
    processes,
    saved,
    order,
    (p) => byId.get(p.id)!,
    parked,
    deskGroups(processes, helpers, jobsById(jobs), jobOrder, openJob),
    openJob,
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
    jobs,
    helpers,
    openJob,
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
      if (s.responses !== prev.responses || s.subagents !== prev.subagents)
        onChange();
    }),
    useJobStore.subscribe((s, prev) => {
      if (s.jobs !== prev.jobs) onChange();
    }),
    useFloorStore.subscribe((s, prev) => {
      if (s.jobId !== prev.jobId) onChange();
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
