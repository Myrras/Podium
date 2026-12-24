import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
vi.mock("../GitBoard", () => ({
  GitBoard: ({ projectId }: { projectId: string }) => (
    <div>Board of {projectId}</div>
  ),
}));
vi.mock("./FloorMap", () => ({ FloorMap: () => <div>Map</div> }));
vi.mock("./FloorWaypoints", () => ({
  FloorWaypoints: () => <div>Waypoints</div>,
}));
vi.mock("./FrontDesk", () => ({
  FrontDesk: (p: { onOpenChat: () => void; onOpenList: () => void }) => (
    <div>
      Front desk
      <button onClick={p.onOpenChat}>Bot</button>
      <button onClick={p.onOpenList}>Count</button>
    </div>
  ),
}));
// The real one closes without the real desk's anchors.
vi.mock("./FrontDeskPopovers", () => ({ FrontDeskPopovers: () => null }));
vi.mock("./FocusBeacons", () => ({ FocusBeacons: () => null }));
const terminals = vi.hoisted(() => new Set<string>());
const acquireTerminal = vi.hoisted(() =>
  vi.fn(
    (id: string, _options?: unknown, _recent?: boolean) =>
      void terminals.add(id),
  ),
);
vi.mock("../../lib/terminalRegistry", () => ({
  acquireTerminal,
  hasTerminal: (id: string) => terminals.has(id),
  disposeTerminal: vi.fn(),
}));

import { useAgentActivityStore } from "../../state/agentActivityStore";
import { useFloorStore } from "../../state/floorStore";
import { useIssueStore } from "../../state/issueStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProcessStore } from "../../state/processStore";
import { Floor } from "./Floor";

const stopRefresh = vi.fn();
const startAutoRefresh = vi.fn((_id: string) => stopRefresh);
const loadOverview = vi.fn(() => Promise.resolve());

beforeEach(() => {
  vi.clearAllMocks();
  useIssueStore.setState({ startAutoRefresh, loadOverview });
  useLayoutStore.setState({ openBoard: null });
  useFloorStore.getState().reset();
  terminals.clear();
});

describe("Floor", () => {
  it("shows map, waypoints and the front desk in one box", () => {
    render(<Floor />);
    expect(screen.getByText("Map").parentElement).toBe(
      screen.getByText("Waypoints").parentElement,
    );
    expect(screen.getByText("Front desk").parentElement).toBe(
      screen.getByText("Map").parentElement,
    );
    expect(screen.queryByText(/Board of/)).toBeNull();
  });

  it("shows the Git board in a dialog over the map when one is opened", () => {
    render(<Floor />);
    act(() => useLayoutStore.setState({ openBoard: { projectId: "proj-1" } }));
    expect(screen.getByRole("dialog", { name: "Git board" })).toHaveTextContent(
      "Board of proj-1",
    );
    expect(screen.getByText("Map")).toBeInTheDocument();
  });

  it("starts on the map, dropping a board or sub-agent left open in Project mode", () => {
    useLayoutStore.setState({
      openBoard: { projectId: "proj-1" },
      openSubagent: "sub-1",
    });
    render(<Floor />);
    expect(screen.getByText("Map")).toBeInTheDocument();
    expect(screen.queryByText(/Board of/)).toBeNull();
    expect(startAutoRefresh).not.toHaveBeenCalled();
    expect(useLayoutStore.getState().openSubagent).toBeNull();
  });

  it("keeps the open board refreshing and stops when it closes", () => {
    render(<Floor />);
    expect(startAutoRefresh).not.toHaveBeenCalled();

    act(() => useLayoutStore.setState({ openBoard: { projectId: "proj-1" } }));
    expect(startAutoRefresh).toHaveBeenCalledWith("proj-1");
    expect(loadOverview).toHaveBeenCalledTimes(1);

    act(() => useLayoutStore.setState({ openBoard: null }));
    expect(stopRefresh).toHaveBeenCalledTimes(1);
  });

  it("wires the front desk: bot toggles the chat, count the list", () => {
    render(<Floor />);
    const desk = () => useFloorStore.getState().deskPopover;
    fireEvent.click(screen.getByText("Bot"));
    expect(desk()).toBe("chat");
    fireEvent.click(screen.getByText("Count"));
    expect(desk()).toBe("list");
    fireEvent.click(screen.getByText("Count"));
    expect(desk()).toBeNull();
  });

  it("resets the floor store on unmount", () => {
    const { unmount } = render(<Floor />);
    useFloorStore.getState().openTerminal("proc-1");
    unmount();
    expect(useFloorStore.getState().terminalId).toBeNull();
  });

  it("prunes focused agents that have no process", () => {
    useProcessStore.setState({
      processes: [{ id: "a", kind: { kind: "terminal" }, status: "running" }],
    } as never);
    useFloorStore.setState({ focused: ["a", "gone"] });
    render(<Floor />);
    expect(useFloorStore.getState().focused).toEqual(["a"]);
    act(() => useProcessStore.setState({ processes: [] } as never));
    expect(useFloorStore.getState().focused).toEqual([]);
  });

  it("gives each process whose prompt is read off the screen a terminal", () => {
    const proc = (id: string, kind: string, state = "running") => ({
      id,
      kind: { kind },
      status: { state },
    });
    const processes = [
      proc("shell", "terminal"),
      proc("quiet", "agent"),
      proc("reports", "agent"),
      proc("unpolled", "agent"),
      proc("web", "service"),
      proc("stopped", "terminal", "exited"),
    ];
    useProcessStore.setState({ processes } as never);
    useAgentActivityStore.setState({
      details: { quiet: { reported: false }, reports: { reported: true } },
    } as never);
    render(<Floor />);
    const acquired = () => acquireTerminal.mock.calls.map(([id]) => id);
    expect(acquired()).toEqual(["shell", "quiet"]);

    // A command started later gets one too, and nothing is acquired twice.
    act(() =>
      useProcessStore.setState({
        processes: [...processes, proc("later", "terminal")],
      } as never),
    );
    expect(acquired()).toEqual(["shell", "quiet", "later"]);
  });

  it("acquires only a just-started process as recent", () => {
    const proc = (id: string, ageMs: number) => ({
      id,
      kind: { kind: "terminal" },
      status: {
        state: "running",
        since: new Date(Date.now() - ageMs).toISOString(),
      },
    });
    useProcessStore.setState({
      processes: [proc("fresh", 0), proc("old", 3_600_000)],
    } as never);
    render(<Floor />);
    expect(
      acquireTerminal.mock.calls.map(([id, , recent]) => [id, recent]),
    ).toEqual([
      ["fresh", true],
      ["old", false],
    ]);
  });
});
