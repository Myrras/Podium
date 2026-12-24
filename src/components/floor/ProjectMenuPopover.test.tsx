import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ProjectInfo, WorktreeInfo } from "../../ipc/types";

const m = vi.hoisted(() => ({
  rename: vi.fn(),
  color: vi.fn(),
  close: vi.fn(),
  reload: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { useFloorStore } from "../../state/floorStore";
import { useLayoutStore } from "../../state/layoutStore";
import { useProjectStore } from "../../state/projectStore";
import { useWorktreeStore } from "../../state/worktreeStore";
import { ProjectMenuPopover } from "./ProjectMenuPopover";

const project = {
  id: "p1",
  name: "Acme",
  color: "#112233",
  nativeInWslMode: false,
  sections: {
    todos: true,
    terminals: true,
    worktrees: true,
    scratchpads: true,
    issues: true,
  },
} as unknown as ProjectInfo;
const free: WorktreeInfo = {
  name: "wt-a",
  path: "/x/a",
  branch: "b",
  inUse: false,
};
function setup(p = project) {
  useProjectStore.setState(
    {
      projects: [p],
      renameProject: m.rename,
      setProjectColor: m.color,
      closeProject: m.close,
      reloadProjectConfig: m.reload,
    } as never,
    false,
  );
  useWorktreeStore.setState({ worktreesByProject: { p1: [free] } }, false);
  useFloorStore.setState({
    popover: { projectId: "p1", kind: "menu", itemId: null },
  });
  const anchor = document.createElement("button");
  document.body.append(anchor);
  return {
    ...render(
      <ProjectMenuPopover projectId="p1" itemId={null} anchor={anchor} />,
    ),
    anchor,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  m.rename.mockResolvedValue(undefined);
  m.color.mockResolvedValue(undefined);
  m.close.mockResolvedValue(undefined);
});

describe("ProjectMenuPopover", () => {
  it("shows the podium.yml error, only when there is one", () => {
    setup().unmount();
    expect(screen.queryByRole("alert")).toBeNull();
    setup({ ...project, configError: "bad indent on line 3" });
    expect(screen.getByRole("alert").textContent).toBe("bad indent on line 3");
  });

  it("renames, blank becomes null", () => {
    setup();
    const input = screen.getByLabelText("Project name");
    fireEvent.change(input, { target: { value: "Beta" } });
    fireEvent.blur(input);
    expect(m.rename).toHaveBeenCalledWith("p1", "Beta");
    fireEvent.change(input, { target: { value: "  " } });
    fireEvent.blur(input);
    expect(m.rename).toHaveBeenLastCalledWith("p1", null);
  });

  it("Esc closes the popover after blurring the name, which saves it", () => {
    const { unmount } = setup();
    const input = screen.getByLabelText("Project name");
    input.focus();
    fireEvent.change(input, { target: { value: "Gamma" } });
    fireEvent.keyDown(input, { key: "Escape" });
    expect(useFloorStore.getState().popover).toBeNull();
    expect(m.rename).toHaveBeenCalledWith("p1", "Gamma");
    unmount();
    expect(m.rename).toHaveBeenCalledTimes(1);
    expect(m.rename).toHaveBeenCalledWith("p1", "Gamma");
  });

  it("does not rename on unmount when the name is unchanged or already saved", () => {
    const { unmount } = setup();
    const input = screen.getByLabelText("Project name");
    fireEvent.change(input, { target: { value: "Beta" } });
    fireEvent.blur(input);
    unmount();
    expect(m.rename).toHaveBeenCalledTimes(1);
  });

  it("shows the store's name again after a save, also for a blanked one", async () => {
    let finish!: () => void;
    m.rename.mockImplementation(
      () => new Promise<void>((resolve) => (finish = resolve)),
    );
    setup();
    const input = screen.getByLabelText("Project name") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "" } });
    fireEvent.blur(input);
    expect(m.rename).toHaveBeenCalledWith("p1", null);
    // The override is gone: the store now holds the folder name.
    act(() =>
      useProjectStore.setState({
        projects: [{ ...project, name: "acme-dir" }],
      }),
    );
    await act(async () => finish());
    expect(input.value).toBe("acme-dir");

    // A failed rename shows the unchanged store name.
    m.rename.mockResolvedValueOnce(undefined);
    fireEvent.change(input, { target: { value: "Beta" } });
    fireEvent.blur(input);
    await act(async () => {});
    expect(input.value).toBe("acme-dir");
  });

  it("Remove project drops an unsaved name edit: no rename for a removed project", () => {
    setup();
    const input = screen.getByLabelText("Project name") as HTMLInputElement;
    input.focus();
    fireEvent.change(input, { target: { value: "Gamma" } });
    const remove = screen.getByText("Remove project");
    // A real mousedown blurs the field after its handlers ran.
    fireEvent.mouseDown(remove);
    input.blur();
    fireEvent.click(remove);
    fireEvent.click(screen.getByText("Remove"));
    expect(m.close).toHaveBeenCalledWith("p1");
    expect(m.rename).not.toHaveBeenCalled();
    expect(input.value).toBe("Acme");
  });

  it("commits the colour on the native change event only", () => {
    setup();
    const el = screen.getByLabelText("Project colour") as HTMLInputElement;
    fireEvent.input(el, { target: { value: "#445566" } });
    expect(m.color).not.toHaveBeenCalled();
    fireEvent.change(el, { target: { value: "#445566" } });
    expect(m.color).toHaveBeenCalledWith("p1", "#445566");
    fireEvent.click(screen.getByText("No colour"));
    expect(m.color).toHaveBeenLastCalledWith("p1", null);
  });

  it("shows the current colour after No colour and commits picking the old one again", () => {
    setup();
    const swatch = () =>
      screen.getByLabelText("Project colour") as HTMLInputElement;
    expect(swatch().value).toBe("#112233");
    fireEvent.click(screen.getByText("No colour"));
    act(() =>
      useProjectStore.setState({ projects: [{ ...project, color: null }] }),
    );
    // jsdom has no --accent: the theme accent resolves to black.
    expect(swatch().value).toBe("#000000");
    fireEvent.change(swatch(), { target: { value: "#112233" } });
    expect(m.color).toHaveBeenLastCalledWith("p1", "#112233");
  });

  it("keeps one colour input, so a second pick saves too", () => {
    setup();
    const el = screen.getByLabelText("Project colour") as HTMLInputElement;
    const stored = (color: string | null) =>
      act(() =>
        useProjectStore.setState({ projects: [{ ...project, color }] }),
      );
    fireEvent.change(el, { target: { value: "#445566" } });
    stored("#445566");
    expect(screen.getByLabelText("Project colour")).toBe(el);
    fireEvent.change(el, { target: { value: "#778899" } });
    expect(m.color).toHaveBeenLastCalledWith("p1", "#778899");
    stored("#778899");
    stored(null);
    expect(screen.getByLabelText("Project colour")).toBe(el);
    // jsdom has no --accent: the theme accent resolves to black.
    expect(el.value).toBe("#000000");
  });

  it("Enter saves the name and keeps focus on the popover, so Esc closes it", () => {
    setup();
    const input = screen.getByLabelText("Project name");
    input.focus();
    fireEvent.change(input, { target: { value: "Gamma" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(m.rename).toHaveBeenCalledWith("p1", "Gamma");
    expect(document.activeElement).not.toBe(document.body);
    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    expect(useFloorStore.getState().popover).toBeNull();
  });

  it("has no worktree items: they have their own nameplate button", () => {
    setup();
    expect(screen.queryByText("Worktrees")).toBeNull();
    expect(screen.queryByText("wt-a")).toBeNull();
  });

  it("hides the board by section", () => {
    setup({ ...project, sections: { ...project.sections, issues: false } });
    expect(screen.queryByText("Git board")).toBeNull();
  });

  it("has no New terminal item", () => {
    setup();
    expect(screen.queryByText("New terminal")).toBeNull();
  });

  it("runs board, reload", () => {
    const open = vi.fn();
    useLayoutStore.setState({ openBoardInWorkArea: open } as never);
    setup();
    fireEvent.click(screen.getByText("Reload podium.yml"));
    expect(m.reload).toHaveBeenCalledWith("p1");
    fireEvent.click(screen.getByText("Git board"));
    expect(open).toHaveBeenCalledWith("p1");
    expect(useFloorStore.getState().popover).toBeNull();
  });

  it("removes the project only after the inline confirm", () => {
    setup();
    fireEvent.click(screen.getByText("Remove project"));
    expect(
      screen.getByText("Remove Acme from Podium? The folder stays on disk."),
    ).toBeTruthy();
    fireEvent.click(screen.getByText("Keep"));
    expect(m.close).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText("Remove project"));
    fireEvent.click(screen.getByText("Remove"));
    expect(m.close).toHaveBeenCalledWith("p1");
  });
});
