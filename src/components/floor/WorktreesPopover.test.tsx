import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ProcessInfo, ProjectInfo, WorktreeInfo } from "../../ipc/types";

const m = vi.hoisted(() => ({
  worktreeRemove: vi.fn(),
  recipes: vi.fn(),
  newTerminal: vi.fn(),
  runCommand: vi.fn(),
  removals: [] as Promise<boolean>[],
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../ipc/commands", () => ({
  worktreeRemove: m.worktreeRemove,
  projectJustRecipes: m.recipes,
  toIpcError: (e: { kind?: string; message?: string }) => ({
    kind: e.kind ?? "other",
    message: e.message ?? "x",
  }),
}));
vi.mock("../../lib/terminals", () => ({
  newTerminal: m.newTerminal,
  runCommand: m.runCommand,
}));
vi.mock("../../state/toastStore", () => ({ toastError: vi.fn() }));
vi.mock("../TerminalCommandsModal", () => ({
  TerminalCommandsModal: () => null,
}));
// Records each removal's promise so a test can see it settle.
vi.mock("../../lib/worktrees", async (importOriginal) => {
  const real = await importOriginal<typeof import("../../lib/worktrees")>();
  return {
    ...real,
    removeWorktree: (...args: Parameters<typeof real.removeWorktree>) => {
      const p = real.removeWorktree(...args);
      m.removals.push(p);
      return p;
    },
  };
});

import { useFloorStore } from "../../state/floorStore";
import { useProcessStore } from "../../state/processStore";
import { useProjectStore } from "../../state/projectStore";
import { useTerminalCommandsStore } from "../../state/terminalCommandsStore";
import { useWorktreeStore } from "../../state/worktreeStore";
import { WorktreesPopover } from "./WorktreesPopover";

const project = {
  id: "p1",
  name: "Acme",
  root: "/tmp/acme",
  nativeInWslMode: false,
  sections: { terminals: true, worktrees: true },
} as unknown as ProjectInfo;
const free: WorktreeInfo = {
  name: "wt-a",
  path: "/x/a",
  branch: "b",
  inUse: false,
};
const used: WorktreeInfo = {
  name: "wt-b",
  path: "/x/b",
  branch: "b",
  inUse: true,
};
const running = {
  id: "t1",
  projectId: "p1",
  name: "Shell",
  kind: { kind: "terminal" },
  status: { state: "running", pid: 1, since: "x" },
  worktree: "wt-b",
} as unknown as ProcessInfo;

let anchor: HTMLElement;
// Reads itemId from the store, as FloorPopovers does.
function Host() {
  const itemId = useFloorStore((s) => s.popover?.itemId ?? null);
  return <WorktreesPopover projectId="p1" itemId={itemId} anchor={anchor} />;
}

function setup(p = project) {
  useProjectStore.setState({ projects: [p] }, false);
  useWorktreeStore.setState({ worktreesByProject: { p1: [free, used] } });
  useProcessStore.setState({ processes: [running] });
  useFloorStore
    .getState()
    .openPopover({ projectId: "p1", kind: "worktrees", itemId: null });
  anchor = document.createElement("button");
  document.body.append(anchor);
  return render(<Host />);
}

const btn = (name: string) => screen.getByRole("button", { name });

beforeEach(() => {
  vi.clearAllMocks();
  m.removals.length = 0;
  m.recipes.mockResolvedValue([]);
  useFloorStore.getState().reset();
  useTerminalCommandsStore.setState({
    customByRoot: { [project.root]: [{ command: "pnpm test", name: "Test" }] },
  });
});

describe("WorktreesPopover", () => {
  it("reloads the worktrees through the store action", async () => {
    const refresh = vi.fn().mockResolvedValue(undefined);
    useWorktreeStore.setState({ refresh });
    setup();
    fireEvent.click(btn("Reload worktrees"));
    expect(refresh).toHaveBeenCalledWith("p1");
    await waitFor(() =>
      expect((btn("Reload worktrees") as HTMLButtonElement).disabled).toBe(
        false,
      ),
    );
  });

  it("shows the reload button in the empty state", () => {
    setup();
    act(() => useWorktreeStore.setState({ worktreesByProject: { p1: [] } }));
    expect(screen.getByText("No worktrees.")).toBeTruthy();
    expect(btn("Reload worktrees")).toBeTruthy();
  });

  it("lists the worktrees without an agent label", () => {
    setup();
    expect(screen.getByText("wt-a")).toBeTruthy();
    expect(screen.getByText("wt-b")).toBeTruthy();
    expect(screen.queryByText("Free")).toBeNull();
    expect(screen.queryByRole("button", { name: /agent/ })).toBeNull();
  });

  it("opens a terminal in the worktree", async () => {
    m.newTerminal.mockResolvedValue("t9");
    setup();
    fireEvent.click(btn("Open a terminal in wt-a"));
    expect(m.newTerminal).toHaveBeenCalledWith(project, free);
    await waitFor(() => expect(useFloorStore.getState().terminalId).toBe("t9"));
  });

  it("has no terminal or command icon when terminals are off", () => {
    setup({ ...project, sections: { ...project.sections, terminals: false } });
    expect(
      screen.queryByRole("button", { name: /Open a terminal|Run a command/ }),
    ).toBeNull();
  });

  it("runs a command in the worktree", async () => {
    setup();
    fireEvent.click(btn("Run a command in wt-a"));
    expect(screen.getByText("Commands in wt-a")).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: /^Test/ }));
    expect(m.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({ id: "p1" }),
      "pnpm test",
      "Test (wt-a)",
      ".podium/worktrees/wt-a",
    );
    expect(useFloorStore.getState().popover).toBeNull();
  });

  it("goes back from the commands to the worktrees", () => {
    setup();
    fireEvent.click(btn("Run a command in wt-a"));
    fireEvent.click(btn("Back to the worktrees"));
    expect(btn("Run a command in wt-a")).toBeTruthy();
  });

  it("removes a free worktree", async () => {
    m.worktreeRemove.mockResolvedValue([used]);
    setup();
    await act(async () => {
      fireEvent.click(btn("Remove worktree wt-a"));
    });
    expect(m.worktreeRemove).toHaveBeenCalledWith("p1", "wt-a", false);
    expect(useWorktreeStore.getState().worktreesByProject.p1).toEqual([used]);
    expect(screen.queryByText("wt-a")).toBeNull();
  });

  it("a dirty worktree asks inline and retries with force", async () => {
    m.worktreeRemove
      .mockRejectedValueOnce({ kind: "worktreeDirty", message: "dirty" })
      .mockResolvedValueOnce([used]);
    setup();
    await act(async () => {
      fireEvent.click(btn("Remove worktree wt-a"));
    });
    expect(screen.getByText(/uncommitted changes/)).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByText("Discard and remove"));
    });
    expect(m.worktreeRemove).toHaveBeenLastCalledWith("p1", "wt-a", true);
  });

  it("Keep answers the dirty question with no", async () => {
    m.worktreeRemove.mockRejectedValueOnce({
      kind: "worktreeDirty",
      message: "dirty",
    });
    setup();
    await act(async () => {
      fireEvent.click(btn("Remove worktree wt-a"));
    });
    await act(async () => {
      fireEvent.click(screen.getByText("Keep"));
    });
    expect(screen.queryByText(/uncommitted changes/)).toBeNull();
    expect(m.worktreeRemove).toHaveBeenCalledTimes(1);
    expect((btn("Remove worktree wt-a") as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  it("closing with the dirty question open answers no", async () => {
    m.worktreeRemove.mockRejectedValueOnce({
      kind: "worktreeDirty",
      message: "dirty",
    });
    const { unmount } = setup();
    await act(async () => {
      fireEvent.click(btn("Remove worktree wt-a"));
    });
    let result: boolean | undefined;
    void m.removals[0].then((r) => (result = r));
    unmount();
    await act(async () => {});
    expect(result).toBe(false);
    expect(m.worktreeRemove).toHaveBeenCalledTimes(1);
  });

  it("a dirty answer after opening the commands is no, with no prompt back", async () => {
    let reject!: (e: unknown) => void;
    m.worktreeRemove.mockReturnValueOnce(
      new Promise((_resolve, r) => (reject = r)),
    );
    setup();
    fireEvent.click(btn("Remove worktree wt-a"));
    fireEvent.click(btn("Run a command in wt-a"));
    fireEvent.click(btn("Back to the worktrees"));
    let result: boolean | undefined;
    void m.removals[0].then((r) => (result = r));
    await act(async () => reject({ kind: "worktreeDirty", message: "dirty" }));
    expect(result).toBe(false);
    expect(screen.queryByText(/uncommitted changes/)).toBeNull();
    expect((btn("Remove worktree wt-a") as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  it("has no remove while a process runs in it, whatever inUse says", () => {
    setup();
    act(() =>
      useProcessStore.setState({
        processes: [{ ...running, worktree: "wt-a" }],
      }),
    );
    expect(
      screen.queryByRole("button", { name: "Remove worktree wt-a" }),
    ).toBeNull();
    // wt-b still says inUse, but nothing runs in it.
    expect(btn("Remove worktree wt-b")).toBeTruthy();
  });
});
