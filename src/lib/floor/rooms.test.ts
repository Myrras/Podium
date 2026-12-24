import { renderHook } from "@testing-library/react";
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { asking, colleague, job } from "../../components/jobs/testJobs";
import type { JobSummary } from "../../ipc/jobs";
import type { ProcessInfo, ProjectInfo } from "../../ipc/types";
import { useAgentActivityStore } from "../../state/agentActivityStore";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProcessStore } from "../../state/processStore";
import { useProjectStore } from "../../state/projectStore";
import { useScratchpadStore } from "../../state/scratchpadStore";
import { useTodoStore } from "../../state/todoStore";
import { useWorktreeStore } from "../../state/worktreeStore";
import { pillState } from "../processStatus";
import {
  deskState,
  getRooms,
  overlayOf,
  roomOf,
  subscribeRooms,
  useFloorData,
  useRooms,
} from "./rooms";
import { OFFICE } from "./types";

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("../../ipc/commands", () => ({ toIpcError: vi.fn() }));
vi.mock("../terminalRegistry", () => ({ disposeTerminal: vi.fn() }));
// Counts desk-state work; behaves as the real one.
vi.mock("../processStatus", async (importOriginal) => {
  const real = await importOriginal<typeof import("../processStatus")>();
  return { ...real, pillState: vi.fn(real.pillState) };
});

const project = (id: string, over: Partial<ProjectInfo> = {}): ProjectInfo =>
  ({
    id,
    name: id,
    root: `/fake/${id}`,
    sections: {
      todos: true,
      terminals: true,
      worktrees: true,
      scratchpads: true,
      issues: true,
    },
    ...over,
  }) as ProjectInfo;

const proc = (
  id: string,
  projectId: string,
  kind: "agent" | "terminal" | "service",
  status: ProcessInfo["status"] = { state: "running", pid: 1, since: "x" },
): ProcessInfo =>
  ({
    id,
    projectId,
    kind: kind === "agent" ? { kind, adapter: "claude" } : { kind },
    status,
  }) as ProcessInfo;

const act1 = (activity: "working" | "waiting" | "idle") => ({
  activity,
  reported: true,
  waitingFor: null,
  sinceMs: null,
  subagents: 0,
  shells: 0,
});

beforeEach(() => {
  useProjectStore.setState({ projects: [] });
  useProcessStore.setState({ processes: [] });
  useAgentActivityStore.setState({ details: {} });
  useLayoutStore.setState({ floorPositions: {}, floorDeskOrder: {} });
  useAssistantStore.setState({ responses: [], subagents: [] });
  useJobStore.setState({ jobs: {}, order: [] });
  useFloorStore.setState({ jobId: null });
});

const item = (pid: string, state: string, reason: string) =>
  ({ key: `agent:${pid}`, state, reason }) as never;

describe("parked and review", () => {
  it("maps the item of an agent to an overlay", () => {
    const r = [item("a1", "parked", "question"), item("a2", "open", "review")];
    expect(overlayOf(r, "a1")).toBe("parked");
    expect(overlayOf(r, "a2")).toBe("review");
    expect(overlayOf([item("a3", "open", "question")], "a3")).toBeNull();
    expect(overlayOf(r, "zz")).toBeNull();
  });

  it("does not count a parked agent, so no waypoint follows", () => {
    useProjectStore.setState({ projects: [project("p1")] });
    useProcessStore.setState({ processes: [proc("a1", "p1", "agent")] });
    useAgentActivityStore.setState({ details: { a1: act1("waiting") } });
    expect(getRooms()[0].needs).toBe(1);
    useAssistantStore.setState({
      responses: [item("a1", "parked", "question")],
    });
    expect(getRooms()[0]).toMatchObject({ needs: 0, lit: false });
  });
});

describe("deskState", () => {
  it("maps pill states", () => {
    const run = proc("a", "p", "agent");
    expect(deskState(run, act1("waiting"))).toBe("needs");
    expect(deskState(run, act1("working"))).toBe("working");
    expect(deskState(run, act1("idle"))).toBe("idle");
    const exited = (crashed: boolean) =>
      proc("a", "p", "agent", {
        state: "exited",
        code: 1,
        crashed,
        stopped: false,
        at: "x",
      });
    expect(deskState(exited(true), act1("idle"))).toBe("crashed");
    expect(deskState(exited(false), act1("idle"))).toBe("ended");
    expect(
      deskState(proc("a", "p", "agent", { state: "notStarted" }), act1("idle")),
    ).toBe("ended");
  });
});

describe("rooms", () => {
  const seed = () => {
    useProjectStore.setState({
      projects: [
        project("p1"),
        project("p2", { sections: { terminals: false } as never }),
      ],
    });
    useProcessStore.setState({
      processes: [
        proc("a1", "p1", "agent"),
        proc("a2", "p1", "agent"),
        proc("t1", "p1", "terminal"),
        proc("s1", "p1", "service", {
          state: "exited",
          code: 1,
          crashed: true,
          stopped: false,
          at: "x",
        }),
        proc("t2", "p2", "terminal"),
      ],
    });
    useAgentActivityStore.setState({
      details: { a1: act1("waiting"), a2: act1("working") },
    });
  };

  it("groups processes per project", () => {
    seed();
    const [r1, r2] = getRooms();
    expect(r1.agents.map((p) => p.id)).toEqual(["a1", "a2"]);
    expect(r1.terminals).toHaveLength(1);
    expect(r1.services).toHaveLength(1);
    expect(r1).toMatchObject({ needs: 1, working: 1, crashed: 1, lit: true });
    expect(r2.terminals).toEqual([]);
    expect(r2).toMatchObject({ needs: 0, working: 0, crashed: 0, lit: false });
    expect(r1.rect.x % 40).toBe(0);
  });

  it("counts waiting terminals that have a desk as needing you", () => {
    seed();
    useAgentActivityStore.setState({
      details: { t1: act1("waiting"), t2: act1("waiting") },
    });
    const [r1, r2] = getRooms();
    expect(r1.needs).toBe(1);
    expect(r2.needs).toBe(0);
    // Only a waiting terminal with a desk lights its room.
    expect(r1.lit).toBe(true);
    expect(r2.lit).toBe(false);
    useAgentActivityStore.setState({ details: { t1: act1("working") } });
    expect(getRooms()[0].lit).toBe(false);
  });

  it("orders desks oldest first, then by the dragged order with new agents last", () => {
    const withSeq = (id: string, kind: "agent" | "terminal", seq: number) => ({
      ...proc(id, "p1", kind),
      seq,
    });
    useProjectStore.setState({ projects: [project("p1")] });
    useProcessStore.setState({
      processes: [
        withSeq("a3", "agent", 3),
        withSeq("t2", "terminal", 5),
        withSeq("a1", "agent", 1),
        withSeq("t1", "terminal", 4),
        withSeq("a2", "agent", 2),
      ],
    });
    const ids = (l: ProcessInfo[]) => l.map((p) => p.id);
    expect(ids(getRooms()[0].agents)).toEqual(["a1", "a2", "a3"]);
    expect(ids(getRooms()[0].terminals)).toEqual(["t1", "t2"]);
    const variants = getRooms()[0].variants;

    // A stale id is skipped; a1 is not in the saved order, so it goes after.
    act(() =>
      useLayoutStore
        .getState()
        .setFloorDeskOrder("/fake/p1", ["a3", "gone", "a2"]),
    );
    expect(ids(getRooms()[0].agents)).toEqual(["a3", "a2", "a1"]);
    expect(getRooms()[0].variants).toEqual(variants);

    useProcessStore.setState({
      processes: [
        ...useProcessStore.getState().processes,
        withSeq("a4", "agent", 6),
      ],
    });
    expect(ids(getRooms()[0].agents)).toEqual(["a3", "a2", "a1", "a4"]);
  });

  it("gives each agent in a room its own bot design", () => {
    seed();
    const [r1, r2] = getRooms();
    expect(Object.keys(r1.variants).sort()).toEqual(["a1", "a2"]);
    expect(r1.variants.a1).not.toBe(r1.variants.a2);
    expect(r2.variants).toEqual({});
  });

  it("is wide enough for the wall fixtures it shows", () => {
    useProjectStore.setState({
      projects: [
        project("w1"),
        project("w2", {
          sections: { todos: true, scratchpads: false, terminals: false },
        } as never),
      ],
    });
    useProcessStore.setState({
      processes: [
        proc("wa", "w1", "agent"),
        proc("ws", "w1", "service"),
        proc("wb", "w2", "agent"),
      ],
    });
    const [all, todosOnly] = getRooms();
    // To-dos, Scratchpads, Commands and Services: 374 px of wall.
    expect(all.rect.w).toBe(400);
    expect(todosOnly.rect.w).toBe(200);
  });

  it("never writes positions and finds a room by process", () => {
    seed();
    const rooms = getRooms();
    expect(useLayoutStore.getState().floorPositions).toEqual({});
    expect(roomOf("t1", rooms)?.project.id).toBe("p1");
    expect(roomOf("nope", rooms)).toBeNull();
  });

  it("pushes the neighbour aside when a room outgrows its spot", () => {
    useProjectStore.setState({ projects: [project("ga"), project("gb")] });
    useLayoutStore.setState({
      floorPositions: { "/fake/ga": [0, 0], "/fake/gb": [360, 0] },
    });
    const a1 = proc("ga1", "ga", "agent");
    const b1 = proc("gb1", "gb", "agent");
    useProcessStore.setState({ processes: [a1, b1] });
    expect(getRooms().map((r) => [r.rect.x, r.rect.y])).toEqual([
      [0, 0],
      [360, 0],
    ]);
    useProcessStore.setState({
      processes: [a1, b1, proc("ga2", "ga", "agent")],
    });
    // Every later call agrees, not only the first one after the change.
    for (let i = 0; i < 2; i++) {
      const [a, b] = getRooms();
      expect(a.rect).toMatchObject({ x: 0, y: 0, w: 360 });
      expect(b.rect).toMatchObject({ x: 400, y: 0 });
    }
  });

  it("forgets an older growth when another room grows", () => {
    useProjectStore.setState({ projects: [project("ha"), project("hb")] });
    useLayoutStore.setState({
      floorPositions: { "/fake/ha": [360, 0], "/fake/hb": [0, 280] },
    });
    const a = (n: number) => proc(`ha${n}`, "ha", "agent");
    const b = (n: number) => proc(`hb${n}`, "hb", "agent");
    useProcessStore.setState({ processes: [a(1), b(1)] });
    getRooms();
    useProcessStore.setState({ processes: [a(1), a(2), b(1)] });
    getRooms(); // ha grew; it hits nothing
    useProcessStore.setState({ processes: [a(1), a(2), b(1), b(2), b(3)] });
    // hb grew into ha: ha moves even though hb lies further right/down.
    const [ha, hb] = getRooms();
    expect(hb.rect).toMatchObject({ x: 0, y: 280, w: 520 });
    expect(ha.rect).toMatchObject({ x: 560, y: 0 });
  });

  it("useRooms keeps its identity while only activity time ticks", () => {
    seed();
    const { result } = renderHook(() => useRooms());
    const first = result.current;
    act(() =>
      useAgentActivityStore.setState({
        details: {
          a1: { ...act1("waiting"), sinceMs: 5 },
          a2: act1("working"),
        },
      }),
    );
    expect(result.current).toBe(first);
    act(() =>
      useAgentActivityStore.setState({ details: { a2: act1("working") } }),
    );
    expect(result.current).not.toBe(first);
    expect(result.current[0].needs).toBe(0);
    expect(result.current[0].working).toBe(1);
    const second = result.current;
    act(() => useAgentActivityStore.setState({ details: {} }));
    expect(result.current).not.toBe(second);
    expect(result.current[0].working).toBe(0);
  });
});

describe("rooms cache", () => {
  it("returns the same array for the same inputs and does not advance growth", () => {
    useProjectStore.setState({ projects: [project("ca"), project("cb")] });
    useLayoutStore.setState({
      floorPositions: { "/fake/ca": [0, 0], "/fake/cb": [360, 0] },
    });
    const a1 = proc("ca1", "ca", "agent");
    const b1 = proc("cb1", "cb", "agent");
    useProcessStore.setState({ processes: [a1, b1] });
    const first = getRooms();
    expect(getRooms()).toBe(first);
    useProcessStore.setState({
      processes: [a1, b1, proc("ca2", "ca", "agent")],
    });
    const grown = getRooms();
    expect(grown[1].rect.x).toBe(400);
    // Repeated calls and an activity tick hit the cache: the push stays.
    useAgentActivityStore.setState({ details: {} });
    for (let i = 0; i < 3; i++) expect(getRooms()).toBe(grown);
  });

  it("keeps an unchanged room's object when another room changes", () => {
    seedTwo();
    const [r1, r2] = getRooms();
    useAgentActivityStore.setState({ details: { x1: act1("waiting") } });
    const [n1, n2] = getRooms();
    expect(n1).not.toBe(r1);
    expect(n1.needs).toBe(1);
    expect(n2).toBe(r2);
  });

  it("shares one result between useRooms callers and getRooms", () => {
    seedTwo();
    const one = renderHook(() => useRooms());
    const two = renderHook(() => useRooms());
    expect(one.result.current).toBe(two.result.current);
    expect(getRooms()).toBe(one.result.current);
  });
});

function seedTwo() {
  useProjectStore.setState({ projects: [project("x"), project("y")] });
  useProcessStore.setState({
    processes: [proc("x1", "x", "agent"), proc("y1", "y", "agent")],
  });
}

describe("useFloorData", () => {
  it("refreshes every project and saves places once", () => {
    const todo = vi.fn().mockResolvedValue(undefined);
    const pad = vi.fn().mockResolvedValue(undefined);
    useTodoStore.setState({ refresh: todo });
    useScratchpadStore.setState({ refresh: pad });
    const trees = vi.fn().mockResolvedValue(undefined);
    useWorktreeStore.setState({ refresh: trees });
    useProjectStore.setState({ projects: [project("p1"), project("p2")] });
    const setFloorPositions = useLayoutStore.getState().setFloorPositions;
    const write = vi.fn(setFloorPositions);
    useLayoutStore.setState({ setFloorPositions: write });
    renderHook(() => useFloorData());
    expect(write).toHaveBeenCalledTimes(1);
    useLayoutStore.setState({ setFloorPositions });
    expect(todo).toHaveBeenCalledTimes(2);
    expect(pad).toHaveBeenCalledWith("p2");
    expect(trees.mock.calls).toEqual([["p1"], ["p2"]]);
    const saved = useLayoutStore.getState().floorPositions;
    expect(Object.keys(saved).sort()).toEqual(["/fake/p1", "/fake/p2"]);
    expect(saved["/fake/p1"]).toEqual([
      getRooms()[0].rect.x,
      getRooms()[0].rect.y,
    ]);
  });

  it("saves the places again after Reset layout, though no room moves", () => {
    useProjectStore.setState({ projects: [project("p1"), project("p2")] });
    useTodoStore.setState({ refresh: vi.fn() });
    useScratchpadStore.setState({ refresh: vi.fn() });
    useWorktreeStore.setState({ refresh: vi.fn() });
    renderHook(() => useFloorData());
    const saved = useLayoutStore.getState().floorPositions;
    const rooms = getRooms();

    act(() => useLayoutStore.getState().resetFloorPositions());

    expect(getRooms()).toBe(rooms);
    expect(useLayoutStore.getState().floorPositions).toEqual(saved);
  });

  it("refreshes only an added project, and only the lists it shows", () => {
    const todo = vi.fn().mockResolvedValue(undefined);
    const pad = vi.fn().mockResolvedValue(undefined);
    const trees = vi.fn().mockResolvedValue(undefined);
    useTodoStore.setState({ refresh: todo });
    useScratchpadStore.setState({ refresh: pad });
    useWorktreeStore.setState({ refresh: trees });
    useProjectStore.setState({ projects: [project("p1")] });
    renderHook(() => useFloorData());
    vi.clearAllMocks();

    const sections = {
      todos: true,
      terminals: true,
      worktrees: false,
      scratchpads: false,
      issues: true,
    };
    act(() =>
      useProjectStore.setState({
        projects: [project("p1"), project("p2", { sections })],
      }),
    );
    expect(todo.mock.calls).toEqual([["p2"]]);
    expect(pad).not.toHaveBeenCalled();
    expect(trees).not.toHaveBeenCalled();

    // Turning a section on loads just that list.
    act(() =>
      useProjectStore.setState({
        projects: [
          project("p1"),
          project("p2", { sections: { ...sections, worktrees: true } }),
        ],
      }),
    );
    expect(trees.mock.calls).toEqual([["p2"]]);
    expect(todo).toHaveBeenCalledTimes(1);
  });
});

describe("desk-state work", () => {
  beforeEach(() => {
    useProjectStore.setState({ projects: [project("p")] });
    useProcessStore.setState({
      processes: [proc("a1", "p", "agent"), proc("a2", "p", "agent")],
    });
  });

  it("maps the desk states once per store change, not once per subscriber", () => {
    for (let i = 0; i < 3; i++) renderHook(() => useRooms());
    vi.mocked(pillState).mockClear();
    act(() =>
      useAgentActivityStore.setState({ details: { a1: act1("working") } }),
    );
    expect(pillState).toHaveBeenCalledTimes(2);
  });

  it("ignores a layout store change outside floorPositions and floorDeskOrder", () => {
    renderHook(() => useRooms());
    const onChange = vi.fn();
    const off = subscribeRooms(onChange);
    vi.mocked(pillState).mockClear();
    act(() => useLayoutStore.setState({ mode: "floor" }));
    expect(onChange).not.toHaveBeenCalled();
    expect(pillState).not.toHaveBeenCalled();
    act(() => useLayoutStore.getState().setFloorPosition("/fake/p", [400, 0]));
    expect(onChange).toHaveBeenCalledTimes(1);
    act(() => useLayoutStore.getState().setFloorDeskOrder("/fake/p", ["a2"]));
    expect(onChange).toHaveBeenCalledTimes(2);
    off();
  });
});

describe("jobs on the floor", () => {
  /** Newest update first, as the backend sends them; a new object each time. */
  const setJobs = (...jobs: JobSummary[]) =>
    useJobStore.getState().applyJobs(structuredClone(jobs));
  const at = (id: string) => ({ id, root: `/fake/${id}`, name: id });
  const agentOf = (processId?: string) => ({ processId, name: "Ada" });
  const agent = (id: string, seq: number, over: Partial<ProcessInfo> = {}) => ({
    ...proc(id, "p1", "agent"),
    name: id,
    seq,
    ...over,
  });
  const desks = (i = 0) =>
    getRooms()[i].desks.map(
      (d) => `${d.job?.id ?? "-"}/${d.process?.id ?? "-"}`,
    );
  const setProcesses = (...processes: ProcessInfo[]) =>
    useProcessStore.setState({ processes });
  const helper = (id: string) =>
    ({
      id,
      name: id,
      kind: "lookup",
      task: "x",
      phase: "running",
      status: { state: "running", pid: 1, since: "x" },
    }) as never;

  beforeEach(() => {
    useProjectStore.setState({ projects: [project("p1")] });
  });

  it("puts the job at its agent's desk, and gives one without an agent its own", () => {
    setProcesses(agent("d1", 1), agent("d2", 2));
    setJobs(
      job({ id: "dj2", project: at("p1"), agent: agentOf() }),
      job({ id: "dj1", project: at("p1"), agent: agentOf("d1") }),
      job({ id: "dj3", project: { root: "/fake/closed", name: "closed" } }),
    );
    expect(desks()).toEqual(["dj1/d1", "-/d2", "dj2/-"]);
    expect(getRooms()).toHaveLength(1);
    // The room is as large as its desks.
    expect(getRooms()[0].rect.w).toBe(520);
  });

  it("lets the agent take over the desk where it stands, also one that comes back", () => {
    const mine = {
      id: "sj1",
      title: "First",
      project: at("p1"),
      createdAt: "2024-04-03T11:00:00Z",
    };
    setProcesses(agent("s1", 11));
    setJobs(
      job({
        id: "sj2",
        title: "Second",
        project: at("p1"),
        agent: undefined,
        state: "starting",
      }),
      job({ ...mine, agent: undefined, state: "starting" }),
    );
    expect(desks()).toEqual(["-/s1", "sj1/-", "sj2/-"]);
    const { rect } = getRooms()[0];
    // Announced before its job knows it: known by the name the dispatcher gave it.
    setProcesses(agent("s1", 11), agent("s2", 12, { name: "First" }));
    expect(desks()).toEqual(["-/s1", "sj1/s2", "sj2/-"]);
    const second = job({
      id: "sj2",
      title: "Second",
      project: at("p1"),
      agent: undefined,
      state: "starting",
    });
    setJobs(job({ ...mine, agent: agentOf("s2") }), second);
    expect(desks()).toEqual(["-/s1", "sj1/s2", "sj2/-"]);
    const look = getRooms()[0].variants.s2;
    // Ended: the job lets go of the process, which is still in the list.
    setJobs(job({ ...mine, agent: agentOf() }), second);
    expect(desks()).toEqual(["-/s1", "sj1/s2", "sj2/-"]);
    setProcesses(agent("s1", 11), agent("s9", 19));
    setJobs(job({ ...mine, agent: agentOf("s9") }), second);
    expect(desks()).toEqual(["-/s1", "sj1/s9", "sj2/-"]);
    expect(getRooms()[0].variants.s9).toBe(look);
    expect(getRooms()[0].rect).toEqual(rect);
  });

  it("gives a job one desk when two agents carry its name", () => {
    setProcesses(
      agent("t1", 1, { name: "Same" }),
      agent("t2", 2, { name: "Same" }),
    );
    setJobs(
      job({ id: "tj", title: "Same", project: at("p1"), agent: undefined }),
    );
    expect(desks()).toEqual(["tj/t1", "-/t2"]);
  });

  it("follows a dragged order of jobs and agents", () => {
    setProcesses(agent("o1", 1), agent("o2", 2));
    setJobs(job({ id: "oj1", project: at("p1"), agent: agentOf("o1") }));
    useLayoutStore
      .getState()
      .setFloorDeskOrder("/fake/p1", ["o2", "oj1", "o1"]);
    expect(desks()).toEqual(["-/o2", "oj1/o1"]);
    // Another job for the same agent: its desk stays.
    setJobs(job({ id: "oj2", project: at("p1"), agent: agentOf("o1") }));
    expect(desks()).toEqual(["-/o2", "oj2/o1"]);
  });

  it("clears a finished job once its thread is closed, with its agent running", () => {
    setProcesses(agent("f1", 1), agent("f2", 2));
    const done = { id: "fj1", project: at("p1"), agent: agentOf("f1") };
    useFloorStore.setState({ jobId: "fj1" });
    setJobs(job({ ...done, state: "done" }));
    expect(desks()).toEqual(["fj1/f1", "-/f2"]);
    useFloorStore.getState().closeJob();
    expect(desks()).toEqual(["-/f2"]);
    expect(getRooms()[0].agents.map((p) => p.id)).toEqual(["f1", "f2"]);
    setJobs(job({ ...done, state: "working" }));
    expect(desks()).toEqual(["fj1/f1", "-/f2"]);
  });

  it("counts and marks jobs that need the user, with or without an agent", () => {
    setProcesses(agent("n1", 1), agent("n2", 2));
    useAgentActivityStore.setState({ details: { n1: act1("working") } });
    setJobs(
      asking({ id: "nj2", project: at("p1"), agent: undefined }),
      asking({ id: "nj1", project: at("p1"), agent: agentOf("n1") }),
    );
    expect(getRooms()[0]).toMatchObject({
      needs: 2,
      working: 0,
      marks: [0, 2],
      lit: true,
    });
    // Parked in the overview does not silence a question of its job.
    useAssistantStore.setState({
      responses: [item("n1", "parked", "question")],
    });
    expect(getRooms()[0].needs).toBe(2);
  });

  it("keeps the rooms of unchanged jobs over a new snapshot", () => {
    useProjectStore.setState({ projects: [project("p1"), project("p2")] });
    const one = job({ id: "k1", project: at("p1") });
    const two = job({ id: "k2", project: at("p2") });
    setJobs(one, two);
    const before = getRooms();
    setJobs(one, two);
    expect(getRooms()).toBe(before);
    setJobs({ ...two, statusLine: "Something else" }, one);
    const after = getRooms();
    expect(after[0]).toBe(before[0]);
    expect(after[1]).not.toBe(before[1]);
  });

  it("opens the Front office only for jobs without a project", () => {
    const { result } = renderHook(() => useRooms());
    const office = () =>
      result.current.find((r) => r.project === OFFICE)?.desks;
    // Not placed yet: it may still get a project.
    act(() =>
      setJobs(
        job({
          id: "w1",
          project: undefined,
          agent: undefined,
          state: "starting",
        }),
      ),
    );
    expect(office()).toBeUndefined();
    act(() => useAssistantStore.setState({ subagents: [helper("h1")] }));
    expect(office()).toBeUndefined();
    act(() =>
      setJobs(
        job({
          id: "w1",
          project: undefined,
          agent: agentOf("h1"),
          origin: colleague,
        }),
      ),
    );
    expect(office()).toMatchObject([
      {
        job: { id: "w1" },
        process: { id: "h1", subagent: { kind: "lookup" } },
      },
    ]);
    // Its agent dropped off the list: the job keeps its desk.
    act(() => useAssistantStore.setState({ subagents: [] }));
    expect(office()).toMatchObject([{ job: { id: "w1" }, process: null }]);
    act(() => setJobs(job({ id: "w1", project: undefined, state: "done" })));
    expect(office()).toBeUndefined();
  });

  it("shows what a sub-agent of the Front office does", () => {
    useAssistantStore.setState({ subagents: [helper("h2")] });
    useAgentActivityStore.setState({ details: { h2: act1("working") } });
    setJobs(job({ id: "v1", project: undefined, agent: agentOf("h2") }));
    expect(getRooms()[1]).toMatchObject({ project: OFFICE, working: 1 });
    expect(roomOf("h2", getRooms())?.project).toBe(OFFICE);
  });

  it("keeps the desk of a Front office agent that ended and came back", () => {
    const seats = () => getRooms()[1].desks.map((d) => d.job?.id);
    const agents = () => getRooms()[1].desks.map((d) => d.process?.id);
    setJobs(
      job({ id: "b1", project: undefined, agent: agentOf("h1") }),
      job({ id: "b2", project: undefined, agent: agentOf("h2") }),
    );
    useAssistantStore.setState({ subagents: [helper("h1"), helper("h2")] });
    const before = seats();
    // Ended: still listed for a while.
    const ended = {
      ...(helper("h1") as object),
      phase: "done",
      status: { state: "exited", code: 0, at: "x", stopped: true },
    } as never;
    useAssistantStore.setState({ subagents: [ended, helper("h2")] });
    expect(agents()).toContain("h1");
    // Back: a new process, at the end of the list.
    useAssistantStore.setState({ subagents: [helper("h2"), helper("h3")] });
    setJobs(
      job({ id: "b1", project: undefined, agent: agentOf("h3") }),
      job({ id: "b2", project: undefined, agent: agentOf("h2") }),
    );
    expect(agents().sort()).toEqual(["h2", "h3"]);
    expect(seats()).toEqual(before);
  });

  it("never moves a project's room for the Front office", () => {
    useLayoutStore.setState({
      floorPositions: { "/fake/p1": [0, 0], [OFFICE.root]: [40, 40] },
    });
    setJobs(job({ id: "u1", project: undefined }));
    const [p1, office] = getRooms();
    expect(p1.rect).toMatchObject({ x: 0, y: 0 });
    expect(office.rect).toMatchObject({ x: p1.rect.w + 40, y: 0 });
  });
});
