import { act, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

// jsdom leaves `navigator.platform` empty, so pin the platform explicitly;
// each test picks one via `platform`. Getters, so a change is seen at render.
const platform = vi.hoisted(() => ({ mac: false, windows: false }));
vi.mock("./lib/platform", () => ({
  get isMac() {
    return platform.mac;
  },
  get isWindows() {
    return platform.windows;
  },
}));
// What `backend_wsl_networking_mode` answers (`null` = native backend).
const backend = vi.hoisted(() => ({ networkingMode: null as string | null }));
// What `assistant_subagents_list` answers.
const assistant = vi.hoisted(() => ({
  subagents: [] as unknown[],
  jobs: [] as unknown[],
  notices: [] as string[],
  setResult: true,
  projects: [] as unknown[],
}));

// App wires up IPC on mount; jsdom has no Tauri bridge, so stub it out.
// `invoke` resolves per-command fixtures (all list commands — including
// `workspace_list` — return arrays) and `listen` resolves a no-op unlisten.
const invoke = vi.hoisted(() =>
  vi.fn((cmd: string) =>
    Promise.resolve(
      cmd === "adapters_list"
        ? [{ id: "claude-code", displayName: "Claude Code", available: true }]
        : cmd === "backend_wsl_networking_mode"
          ? backend.networkingMode
          : cmd === "assistant_subagents_list"
            ? assistant.subagents
            : cmd === "jobs_list"
              ? assistant.jobs
              : cmd === "notices_take"
                ? assistant.notices.splice(0)
                : cmd === "assistant_enabled_get"
                  ? true
                  : cmd === "assistant_enabled_set"
                    ? assistant.setResult
                    : cmd === "project_list"
                      ? assistant.projects
                      : [],
    ),
  ),
);
vi.mock("@tauri-apps/api/core", () => ({
  invoke,
  Channel: class {
    onmessage: (message: unknown) => void = () => undefined;
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
import { listen } from "@tauri-apps/api/event";
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(() => Promise.resolve(null)),
}));
// xterm needs a real canvas; an opened helper's pane header is enough.
vi.mock("./components/TerminalView", () => ({
  TerminalView: () => <div data-testid="terminal-view" />,
}));
// WindowControls (Windows only) talks to the window API on mount.
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isMaximized: () => Promise.resolve(false),
    onResized: () => Promise.resolve(() => undefined),
    minimize: () => Promise.resolve(),
    toggleMaximize: () => Promise.resolve(),
    close: () => Promise.resolve(),
  }),
}));

import userEvent from "@testing-library/user-event";

import { useAssistantStore } from "./state/assistantStore";
import { useFloorStore } from "./state/floorStore";
import { useJobStore } from "./state/jobStore";
import { useLayoutStore } from "./state/layoutStore";
import { useProjectStore } from "./state/projectStore";
import { useRoutineStore } from "./state/routineStore";
import { useToastStore } from "./state/toastStore";
import App from "./App";
import { asking, job } from "./components/jobs/testJobs";
import { routine } from "./components/routines/testRoutines";

beforeEach(() => {
  platform.mac = false;
  platform.windows = false;
  backend.networkingMode = null;
  assistant.subagents = [];
  assistant.setResult = true;
  assistant.jobs = [];
  assistant.projects = [];
  useProjectStore.setState({ projects: [] });
  useAssistantStore.setState({ subagents: [], enabled: true });
  useLayoutStore.setState({ openSubagent: null, mode: null, openBoard: null });
  invoke.mockClear();
  useToastStore.setState({ toasts: [] });
});

describe("App — WSL networking warning", () => {
  const warning = "WSL networking is not mirrored";

  it("warns once, stickily, when WSL networking is not mirrored", async () => {
    platform.windows = true;
    backend.networkingMode = "nat";
    render(<App />);

    expect(await screen.findByText(warning)).toBeInTheDocument();
    const toasts = useToastStore.getState().toasts;
    expect(toasts.filter((t) => t.message === warning)).toHaveLength(1);
    expect(toasts.find((t) => t.message === warning)?.sticky).toBe(true);
  });

  it.each([["mirrored"], [null]])(
    "stays quiet when the mode is %s",
    async (mode) => {
      platform.windows = true;
      backend.networkingMode = mode;
      render(<App />);

      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith("backend_wsl_networking_mode"),
      );
      expect(screen.queryByText(warning)).toBeNull();
    },
  );

  it("does not ask off Windows", async () => {
    backend.networkingMode = "nat";
    render(<App />);

    await screen.findByText("Welcome to Podium");
    expect(invoke).not.toHaveBeenCalledWith("backend_wsl_networking_mode");
    expect(screen.queryByText(warning)).toBeNull();
  });
});

describe("App", () => {
  it("says that a file was damaged, until the user closes it", async () => {
    assistant.notices = ["Podium could not read its jobs."];
    render(<App />);
    await screen.findByText("Podium could not read its jobs.");
    expect(useToastStore.getState().toasts).toMatchObject([{ sticky: true }]);
  });

  it("renders the shell with the brand and the empty sidebar state", () => {
    render(<App />);

    expect(screen.getByText("Podium")).toBeInTheDocument();
    expect(screen.getByText("Welcome to Podium")).toBeInTheDocument();
    expect(
      screen.getByText("No projects yet. Add one to get started."),
    ).toBeInTheDocument();
  });

  it("shows the add-project affordances while the workspace is empty", () => {
    render(<App />);

    expect(screen.getByText("Open a folder…")).toBeInTheDocument();
    expect(screen.getByText("Add project…")).toBeInTheDocument();
  });

  it("toggles the assistant panel from the title bar", async () => {
    useLayoutStore.setState({ assistantOpen: false });
    const user = userEvent.setup();
    render(<App />);

    expect(screen.queryByLabelText("Personal assistant")).toBeNull();
    const toggle = screen.getByLabelText("Assistant");
    await user.click(toggle);
    expect(screen.getByLabelText("Personal assistant")).toBeInTheDocument();
    expect(toggle).toHaveAttribute("aria-pressed", "true");

    await user.click(screen.getByLabelText("Hide assistant"));
    expect(screen.queryByLabelText("Personal assistant")).toBeNull();
  });

  it("counts the jobs that need you on the assistant button", async () => {
    assistant.jobs = [
      asking(),
      job({ id: "job-2", state: "ready" }),
      job({ id: "job-3" }),
    ];
    render(<App />);

    expect(
      await screen.findByRole("button", {
        name: "Assistant, 2 jobs need you",
      }),
    ).toHaveTextContent("2");
  });

  it("turns the assistant off and on from the title bar", async () => {
    useLayoutStore.setState({ assistantOpen: true });
    const user = userEvent.setup();
    render(<App />);

    assistant.setResult = false;
    const power = screen.getByRole("button", { name: "Assistant power" });
    expect(power).toHaveAttribute("aria-pressed", "true");
    expect(power).toHaveAttribute("title", "Turn assistant off");
    await user.click(power);
    expect(invoke).toHaveBeenCalledWith("assistant_enabled_set", {
      enabled: false,
    });
    expect(await screen.findByText(/The assistant is off/)).toBeInTheDocument();

    assistant.setResult = true;
    expect(power).toHaveAttribute("aria-pressed", "false");
    expect(power).toHaveAttribute("title", "Turn assistant on");
    await user.click(power);
    expect(invoke).toHaveBeenCalledWith("assistant_enabled_set", {
      enabled: true,
    });
    await waitFor(() =>
      expect(screen.queryByText(/The assistant is off/)).toBeNull(),
    );
  });

  it("loads helpers and jobs again on return and after missed events", async () => {
    render(<App />);
    const handler = () =>
      vi
        .mocked(listen)
        .mock.calls.find(([name]) => name === "events:missed")?.[1];
    await waitFor(() => expect(handler()).toBeDefined());
    const { resyncs } = useJobStore.getState();
    for (const [n, again] of [
      () => window.dispatchEvent(new Event("focus")),
      () => handler()?.({ event: "events:missed", id: 0, payload: null }),
    ].entries()) {
      invoke.mockClear();
      again();
      for (const list of [
        "assistant_subagents_list",
        "jobs_list",
        "routines_list",
      ])
        expect(invoke).toHaveBeenCalledWith(list);
      expect(useJobStore.getState().resyncs).toBe(resyncs + n + 1);
    }
  });

  it("loads projects, processes and what a project holds after missed events only", async () => {
    render(<App />);
    const handler = () =>
      vi
        .mocked(listen)
        .mock.calls.find(([name]) => name === "events:missed")?.[1];
    await waitFor(() => expect(handler()).toBeDefined());
    // Startup has its own pulls; let them finish.
    await new Promise((resolve) => setTimeout(resolve, 0));
    const project = (id: string) => ({
      id,
      name: "Webshop",
      root: `/fake/${id}`,
      iconInitials: "WS",
      configError: null,
      renamed: false,
      sections: {
        todos: true,
        terminals: true,
        worktrees: true,
        scratchpads: true,
        issues: false,
      },
      color: null,
      nativeInWslMode: false,
    });
    assistant.projects = [project("proj-1")];

    invoke.mockClear();
    window.dispatchEvent(new Event("focus"));
    expect(invoke).not.toHaveBeenCalledWith("project_list");
    expect(invoke).not.toHaveBeenCalledWith("process_list", expect.anything());

    // Closed while the event about it was lost.
    act(() => {
      useProjectStore.setState({ projects: [project("proj-2")] });
      useLayoutStore.setState({ openBoard: { projectId: "proj-2" } });
    });
    handler()?.({ event: "events:missed", id: 0, payload: null });
    expect(invoke).toHaveBeenCalledWith("project_list");
    expect(invoke).toHaveBeenCalledWith("process_list", { projectId: null });
    for (const list of ["todo_list", "scratchpad_list", "worktree_list"])
      await waitFor(() =>
        expect(invoke).toHaveBeenCalledWith(list, { projectId: "proj-1" }),
      );
    expect(invoke).toHaveBeenCalledWith("issues_board_cached", {
      projectId: "proj-1",
      mine: true,
    });
    expect(useLayoutStore.getState().openBoard).toBeNull();
  });

  it("follows the routines", async () => {
    render(<App />);
    const handler = () =>
      vi
        .mocked(listen)
        .mock.calls.find(([name]) => name === "routines:changed")?.[1];
    await waitFor(() => expect(handler()).toBeDefined());
    const routines = [routine()];
    handler()?.({ event: "routines:changed", id: 0, payload: { routines } });
    expect(useRoutineStore.getState().routines).toBe(routines);
    useRoutineStore.setState({ routines: [] });
  });

  it("closes the open Git board when its project closes", async () => {
    useLayoutStore.setState({ openBoard: { projectId: "proj-1" } });
    render(<App />);
    const handler = () =>
      vi
        .mocked(listen)
        .mock.calls.find(([name]) => name === "project:closed")?.[1];
    await waitFor(() => expect(handler()).toBeDefined());
    const fire = (projectId: string) =>
      handler()?.({ event: "project:closed", id: 0, payload: { projectId } });

    fire("proj-2");
    expect(useLayoutStore.getState().openBoard).toEqual({
      projectId: "proj-1",
    });
    fire("proj-1");
    expect(useLayoutStore.getState().openBoard).toBeNull();
  });

  it("draws its own window controls on Windows", () => {
    platform.windows = true;
    render(<App />);

    expect(screen.getByLabelText("Minimize")).toBeInTheDocument();
    expect(screen.getByLabelText("Close")).toBeInTheDocument();
    expect(screen.getByLabelText("Settings")).toBeInTheDocument();
  });

  it("leaves the window controls to the native traffic lights on macOS", () => {
    platform.mac = true;
    render(<App />);

    expect(screen.queryByLabelText("Minimize")).toBeNull();
    expect(screen.queryByLabelText("Close")).toBeNull();
    // Settings lives in the native menu bar (⌘,) there.
    expect(screen.queryByLabelText("Settings")).toBeNull();
    expect(screen.getByText("Podium").closest("header")).toHaveAttribute(
      "data-tauri-drag-region",
      "true",
    );
  });
});

describe("App — helpers", () => {
  const subagent = {
    id: "sub-1",
    name: "Repo sweep",
    kind: "full",
    task: "Repo sweep",
    phase: "running",
    status: { state: "running", pid: 7, since: "2026-01-01T10:00:00Z" },
    createdAt: "2026-01-01T10:00:00Z",
    startedAt: "2026-01-01T10:00:00Z",
    endedAt: null,
    result: null,
    error: null,
  };

  it("loads them on start, panel closed or not", async () => {
    useLayoutStore.setState({ assistantOpen: false });
    assistant.subagents = [subagent];
    render(<App />);

    await waitFor(() =>
      expect(useAssistantStore.getState().subagents).toHaveLength(1),
    );
    expect(invoke).toHaveBeenCalledWith("assistant_subagents_list");
  });

  it("shows an opened helper's terminal in the work area", async () => {
    assistant.subagents = [subagent];
    useLayoutStore.setState({ openSubagent: "sub-1" });
    render(<App />);

    expect(
      await screen.findByText("Assistant helper · full"),
    ).toBeInTheDocument();
    expect(screen.queryByText("Welcome to Podium")).toBeNull();
  });

  it("applies process status events to a helper", async () => {
    assistant.subagents = [subagent];
    render(<App />);
    await waitFor(() =>
      expect(useAssistantStore.getState().subagents).toHaveLength(1),
    );
    const handler = () =>
      vi
        .mocked(listen)
        .mock.calls.find(([name]) => name === "process:status")?.[1];
    await waitFor(() => expect(handler()).toBeDefined());

    const status = { state: "stopping" };
    handler()?.({
      event: "process:status",
      id: 0,
      payload: { projectId: "internal", processId: "sub-1", status },
    });
    expect(useAssistantStore.getState().subagents[0].status).toEqual(status);
  });
});

describe("App — Floor mode", () => {
  it("renders Project mode while no mode is chosen", () => {
    render(<App />);
    expect(screen.getByText("Welcome to Podium")).toBeInTheDocument();
    expect(screen.getByLabelText("Resize sidebar")).toBeInTheDocument();
  });

  it("replaces sidebar, work area and assistant pane with the Floor and its front desk", async () => {
    useLayoutStore.setState({ mode: "floor", assistantOpen: true });
    const user = userEvent.setup();
    render(<App />);
    expect(screen.queryByText("Welcome to Podium")).toBeNull();
    expect(screen.queryByLabelText("Resize sidebar")).toBeNull();
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(screen.getByText("Front desk")).toBeInTheDocument();
    expect(screen.queryByLabelText("Personal assistant")).toBeNull();
    expect(screen.queryByLabelText("Resize assistant")).toBeNull();

    // Both assistant buttons live on the front desk in Floor mode.
    expect(screen.queryByLabelText("Assistant")).toBeNull();
    expect(screen.getByRole("button", { name: "Assistant power" })).toBe(
      within(screen.getByText("Front desk").parentElement!).getByRole(
        "button",
        { name: "Assistant power" },
      ),
    );
    await user.click(screen.getByRole("button", { name: /^Finished jobs/ }));
    expect(useFloorStore.getState().deskPopover).toBe("tray");
    expect(useLayoutStore.getState().assistantOpen).toBe(true);
  });

  it("keeps the assistant pane in Project mode", () => {
    useLayoutStore.setState({ mode: "project", assistantOpen: true });
    render(<App />);
    expect(screen.getByLabelText("Personal assistant")).toBeInTheDocument();
    expect(screen.queryByText("Front desk")).toBeNull();
    expect(screen.getByLabelText("Assistant")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Assistant power" }),
    ).toBeInTheDocument();
  });

  it("keeps the app-level subscriptions in Floor mode", async () => {
    useLayoutStore.setState({ mode: "floor" });
    render(<App />);
    await waitFor(() =>
      expect(vi.mocked(listen)).toHaveBeenCalledWith(
        "project:closed",
        expect.any(Function),
      ),
    );
    expect(invoke).toHaveBeenCalledWith("assistant_subagents_list");
  });
});
