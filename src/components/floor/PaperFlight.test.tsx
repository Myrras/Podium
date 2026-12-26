import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
const rooms = vi.hoisted(() => ({ list: [] as unknown[] }));
vi.mock("../../lib/floor/rooms", () => ({ useRooms: () => rooms.list }));

import type { JobSummary } from "../../ipc/jobs";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { job } from "../jobs/testJobs";
import { FLIGHT_MS, PaperFlight } from "./PaperFlight";

const initialJobs = useJobStore.getState();
const NOW = Date.UTC(2026, 0, 1, 12);

const room = (name: string, x: number, y: number) => ({
  project: { root: `/tmp/${name}` },
  rect: { x, y, w: 200, h: 200 },
});

const inRoom = (id: string, name = "sample", over: Partial<JobSummary> = {}) =>
  job({
    id,
    project: { root: `/tmp/${name}`, name },
    createdAt: new Date(NOW + 1000).toISOString(),
    ...over,
  });

function seed(list: JobSummary[]) {
  useJobStore.setState(
    {
      ...initialJobs,
      jobs: Object.fromEntries(list.map((j) => [j.id, j])),
      order: list.map((j) => j.id),
    },
    true,
  );
}

const put = (list: JobSummary[]) => act(() => seed(list));
const papers = () => [
  ...document.querySelectorAll<HTMLElement>("[data-paper]"),
];
const target = (p: HTMLElement) => p.style.getPropertyValue("--to");

function renderFlight() {
  const desk = { current: document.createElement("div") };
  const view = render(<PaperFlight from={desk} />);
  return { rerender: () => view.rerender(<PaperFlight from={desk} />) };
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(NOW);
  rooms.list = [room("sample", 100, 100), room("far", 3000, 100)];
  useFloorStore.getState().reset();
  useFloorStore.getState().setViewport({ w: 1000, h: 800 });
  useFloorStore.getState().setCamera({ x: 0, y: 0, z: 1 });
  seed([]);
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("PaperFlight", () => {
  it("flies once when a job gets its project, then disappears", () => {
    renderFlight();
    put([inRoom("a", "sample", { project: undefined })]);
    expect(papers()).toHaveLength(0);
    put([inRoom("a")]);
    expect(papers()).toHaveLength(1);
    // Room centre (200, 200) less half the paper.
    expect(target(papers()[0])).toBe("translate(184px, 184px)");
    expect(papers()[0].parentElement).toHaveAttribute("aria-hidden", "true");
    act(() => vi.advanceTimersByTime(FLIGHT_MS - 1));
    expect(papers()).toHaveLength(1);
    act(() => vi.advanceTimersByTime(1));
    expect(papers()).toHaveLength(0);
    put([inRoom("a", "sample", { statusLine: "Still here" })]);
    expect(papers()).toHaveLength(0);
  });

  it("follows the camera", () => {
    renderFlight();
    act(() => useFloorStore.getState().setCamera({ x: 40, y: -20, z: 0.5 }));
    put([inRoom("a")]);
    // Centre (200, 200) * 0.5 + (40, -20) = (140, 80).
    expect(target(papers()[0])).toBe("translate(124px, 64px)");
  });

  it("heads for the edge marker's side when the room is off screen", () => {
    renderFlight();
    put([inRoom("a", "far")]);
    const [x, y] = target(papers()[0])
      .match(/-?[\d.]+/g)!
      .map(Number);
    // Inside the viewport, against its right edge.
    expect(x).toBeGreaterThan(900);
    expect(x).toBeLessThanOrEqual(1000 - 32);
    expect(y).toBeGreaterThan(0);
    expect(y).toBeLessThan(800);
  });

  it("waits for a room that is still opening", () => {
    const view = renderFlight();
    put([inRoom("a", "late")]);
    expect(papers()).toHaveLength(0);
    rooms.list = [...rooms.list, room("late", 400, 100)];
    view.rerender();
    expect(papers()).toHaveLength(1);
  });

  it("does not fly for jobs from before the floor opened", () => {
    const old = { createdAt: new Date(NOW - 1000).toISOString() };
    seed([inRoom("a", "sample", old)]);
    renderFlight();
    // One that loads late, and one that only now gets its project.
    put([
      inRoom("a", "sample", old),
      inRoom("b", "sample", old),
      inRoom("c", "sample", { ...old, project: undefined }),
    ]);
    put([inRoom("c", "sample", old)]);
    expect(papers()).toHaveLength(0);
  });

  it("keeps at most five in the air", () => {
    renderFlight();
    put([1, 2, 3, 4, 5, 6, 7].map((n) => inRoom(`j${n}`)));
    expect(papers()).toHaveLength(5);
    act(() => vi.advanceTimersByTime(FLIGHT_MS));
    expect(papers()).toHaveLength(0);
    put([1, 2, 3, 4, 5, 6, 7, 8].map((n) => inRoom(`j${n}`)));
    expect(papers()).toHaveLength(1);
  });

  it("does nothing with reduced motion", () => {
    vi.stubGlobal("matchMedia", () => ({ matches: true }));
    renderFlight();
    put([inRoom("a")]);
    expect(papers()).toHaveLength(0);
  });
});
