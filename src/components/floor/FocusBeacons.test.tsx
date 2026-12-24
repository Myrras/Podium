import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ProcessId } from "../../ipc/types";
import { useFloorStore } from "../../state/floorStore";
import { useProcessStore } from "../../state/processStore";
import { useTodoStore } from "../../state/todoStore";
import { FocusBeacons } from "./FocusBeacons";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
const jumpTo = vi.hoisted(() => vi.fn());
vi.mock("../../lib/floor/camera", () => ({ jumpTo }));
const readViewportText = vi.hoisted(() => vi.fn());
vi.mock("../../lib/terminalRegistry", () => ({ readViewportText }));

const agent = (id: string, name: string, projectId: string) => ({
  id,
  name,
  projectId,
  color: null,
  worktree: id === "a1" ? "wt-alpha" : null,
  kind: { kind: "agent" },
  status: { state: "running", pid: 1 },
});
const rooms = vi.hoisted(() => [] as unknown[]);
vi.mock("../../lib/floor/rooms", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../lib/floor/rooms")>()),
  useRooms: () => rooms,
}));
rooms.push(
  {
    project: { id: "p1", name: "Alpha", color: null },
    rect: { x: 3000, y: 0, w: 680, h: 300 },
    agents: [agent("a1", "Ada", "p1"), agent("a3", "Cy", "p1")],
    desks: [{ process: { id: "a1" } }, { process: { id: "a3" } }],
    terminals: [],
    services: [],
    needs: 0,
    crashed: 0,
    variants: { a1: 2, a3: 3 },
  },
  {
    project: { id: "p2", name: "Beta", color: null },
    rect: { x: 0, y: 0, w: 680, h: 300 },
    agents: [agent("a2", "Bo", "p2")],
    desks: [{ process: { id: "a2" } }],
    terminals: [],
    services: [],
    needs: 0,
    crashed: 0,
    variants: { a2: 0 },
  },
);

const beacon = () =>
  screen.getByRole("button", { name: "Ada, idle, off screen. Jump to desk" });

describe("FocusBeacons", () => {
  beforeEach(() => {
    jumpTo.mockClear();
    readViewportText.mockReset();
    useFloorStore.setState(
      {
        ...useFloorStore.getState(),
        camera: { x: 0, y: 0, z: 1 },
        viewport: { w: 1000, h: 600 },
        focused: ["a1", "a2"] as ProcessId[],
        terminalId: null,
      },
      true,
    );
    useTodoStore.setState({
      todosByProject: {
        p1: [
          { text: "Fix the login form", assignedAgent: { processId: "a1" } },
        ],
      },
    } as never);
  });

  it("marks only focused agents whose desk is off screen", () => {
    render(<FocusBeacons />);
    expect(beacon()).toBeTruthy();
    expect(screen.queryByRole("button", { name: /^Bo,/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Cy,/ })).toBeNull();
  });

  it("jumps on click and opens the terminal on shift-click", () => {
    render(<FocusBeacons />);
    fireEvent.click(beacon());
    expect(jumpTo).toHaveBeenCalledWith("p1");
    fireEvent.click(beacon(), { shiftKey: true });
    expect(useFloorStore.getState().terminalId).toBe("a1");
    expect(useProcessStore.getState().activeProcessId).toBe("a1");
    expect(jumpTo).toHaveBeenCalledTimes(1);
  });

  it("focuses the map on a jump, not on shift-click", () => {
    render(
      <>
        <div data-floor-map tabIndex={-1} />
        <FocusBeacons />
      </>,
    );
    fireEvent.click(beacon(), { shiftKey: true });
    expect(document.activeElement).toBe(document.body);
    fireEvent.click(beacon());
    expect(document.activeElement).toHaveAttribute("data-floor-map");
  });

  it("focuses the map when x drops the beacon", () => {
    render(
      <>
        <div data-floor-map tabIndex={-1} />
        <FocusBeacons />
      </>,
    );
    fireEvent.focus(beacon());
    fireEvent.click(
      screen.getByRole("button", { name: "Stop keeping Ada in view" }),
    );
    expect(document.activeElement).toHaveAttribute("data-floor-map");
  });

  it("shows a card with details and the last output lines; x unfocuses", () => {
    readViewportText.mockReturnValue(
      "one\ntwo\n╭──╮\nRunning tests\nAll 12 passed\n╰──╯\n",
    );
    render(<FocusBeacons />);
    fireEvent.focus(beacon());
    expect(
      screen.getByText("Alpha · Fix the login form · wt-alpha"),
    ).toBeTruthy();
    // The frame lines drop out; the last 3 lines with text stay.
    expect(
      screen.getByText(/Running tests/, { normalizer: (t) => t }).textContent,
    ).toBe("two\nRunning tests\nAll 12 passed");
    fireEvent.click(
      screen.getByRole("button", { name: "Stop keeping Ada in view" }),
    );
    expect(useFloorStore.getState().focused).toEqual(["a2"]);
  });
});
