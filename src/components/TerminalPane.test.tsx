import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

// Per-command invoke stub; `process_git_branch` is overridable per test.
let gitBranch: string | null = null;

// The store pulls in the IPC layer; jsdom has no Tauri bridge.
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string) =>
    cmd === "process_git_branch"
      ? Promise.resolve(gitBranch)
      : Promise.resolve([]),
  ),
  Channel: class {
    onmessage: (message: unknown) => void = () => undefined;
  },
}));

// xterm needs a real canvas; the pane's header is what's under test.
vi.mock("./TerminalView", () => ({
  TerminalView: () => <div data-testid="terminal-view" />,
}));

const focusTerminal = vi.fn();
vi.mock("../lib/terminalRegistry", () => ({
  focusTerminal: (id: string) => focusTerminal(id),
}));

import { invoke } from "@tauri-apps/api/core";

import type { ProcessInfo, ProcessKind } from "../ipc/types";
import { useAgentActivityStore } from "../state/agentActivityStore";
import { useProcessStore } from "../state/processStore";
import { TerminalPane } from "./TerminalPane";

const initialProcess = useProcessStore.getState();
const initialActivity = useAgentActivityStore.getState();

function process(id: string, name: string, kind: ProcessKind): ProcessInfo {
  return {
    id,
    projectId: "proj-1",
    name,
    kind,
    status: { state: "running", pid: 1, since: "2024-04-03T12:00:00Z" },
    restartPolicy: "never",
    command: "echo hi",
    worktree: null,
    color: null,
    viewing: false,
    seq: 0,
  };
}

describe("TerminalPane header actions", () => {
  beforeEach(() => {
    useProcessStore.setState(initialProcess, true);
    useAgentActivityStore.setState(initialActivity, true);
    gitBranch = null;
  });

  it("offers stop and restart for services", () => {
    render(
      <TerminalPane process={process("s1", "dev", { kind: "service" })} />,
    );

    expect(screen.getByRole("button", { name: "Stop dev" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Restart dev" })).toBeVisible();
  });

  it("hides start/stop/restart for agents", () => {
    render(
      <TerminalPane
        process={process("a1", "claude", {
          kind: "agent",
          adapter: "claude-code",
        })}
      />,
    );

    expect(screen.queryByRole("button", { name: "Start claude" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop claude" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Restart claude" })).toBeNull();
  });

  it("shows the git branch and worktree in the header", async () => {
    gitBranch = "podium/fix-login";
    const proc = process("a1", "claude", {
      kind: "agent",
      adapter: "claude-code",
    });
    proc.worktree = "fix-login";
    render(<TerminalPane process={proc} />);

    expect(await screen.findByText("podium/fix-login")).toBeVisible();
    expect(screen.getByText("fix-login")).toBeVisible();
  });

  it("labels a sub-agent and stops it through the assistant", () => {
    const proc = process("sub-1", "Repo sweep", {
      kind: "agent",
      adapter: "claude-code",
    });
    proc.subagent = {
      kind: "full",
      task: "Repo sweep",
      phase: "running",
      endedAt: null,
    };
    render(<TerminalPane process={proc} />);

    expect(screen.getByText("Assistant sub-agent · full")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Stop Repo sweep" }));
    expect(invoke).toHaveBeenCalledWith("assistant_subagent_stop", {
      id: "sub-1",
    });
  });

  it("offers no stop once a sub-agent has ended", () => {
    const proc = process("sub-1", "Repo sweep", {
      kind: "agent",
      adapter: "claude-code",
    });
    proc.subagent = {
      kind: "lookup",
      task: "Repo sweep",
      phase: "done",
      endedAt: "2026-01-01T10:05:00Z",
    };
    render(<TerminalPane process={proc} />);

    expect(screen.getByText("Assistant sub-agent · lookup")).toBeVisible();
    expect(
      screen.queryByRole("button", { name: "Stop Repo sweep" }),
    ).toBeNull();
  });

  describe("status pill", () => {
    const agent = { kind: "agent", adapter: "claude-code" } as const;
    const seed = (
      id: string,
      activity: "working" | "waiting",
      waitingFor: string | null,
    ) =>
      useAgentActivityStore.setState({
        activity: { [id]: activity },
        details: {
          [id]: {
            activity,
            reported: true,
            waitingFor,
            sinceMs: null,
            subagents: 0,
            shells: 0,
          },
        },
      });

    it("shows Working for a working agent", () => {
      seed("a1", "working", null);
      render(<TerminalPane process={process("a1", "claude", agent)} />);
      expect(screen.getByText("Working")).toBeVisible();
    });

    it("shows Needs you with the reason", () => {
      seed("a1", "waiting", "Allow edit to foo.ts?");
      render(<TerminalPane process={process("a1", "claude", agent)} />);
      expect(screen.getByText("Needs you")).toBeVisible();
      expect(screen.getByText("Allow edit to foo.ts?")).toBeVisible();
    });

    it("shows Exited with the exit detail", () => {
      const proc = process("s1", "dev", { kind: "service" });
      proc.status = {
        state: "exited",
        code: 0,
        crashed: false,
        stopped: false,
        at: "2024-04-03T12:05:00Z",
      };
      render(<TerminalPane process={proc} />);
      expect(screen.getByText("Exited")).toBeVisible();
    });
  });

  describe("caller props", () => {
    const service = () => process("s1", "dev", { kind: "service" });
    beforeEach(() => useProcessStore.setState({ processes: [service()] }));

    it("renders as before without them", () => {
      const { container } = render(<TerminalPane process={service()} />);
      expect(container.querySelector("header svg")).not.toBeNull();
      expect(screen.queryByRole("button", { name: "dev" })).toBeNull();
      expect(screen.getByText("dev")).toBeVisible();
    });

    it("puts leading in place of the icon and renders trailing", () => {
      const { container } = render(
        <TerminalPane
          process={service()}
          leading={<button type="button">Lead</button>}
          trailing={<button type="button">Trail</button>}
        />,
      );
      const header = container.querySelector("header")!;
      expect(header.firstElementChild).toBe(
        screen.getByRole("button", { name: "Lead" }),
      );
      expect(header.lastElementChild).toContainElement(
        screen.getByRole("button", { name: "Trail" }),
      );
    });

    it("hides the built-in actions with hideActions", () => {
      render(<TerminalPane process={service()} hideActions />);
      expect(screen.queryByRole("button", { name: "Stop dev" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Restart dev" })).toBeNull();
    });

    it("renames inline: Enter saves, blank is null", () => {
      const onRename = vi.fn();
      render(<TerminalPane process={service()} onRename={onRename} />);
      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      fireEvent.change(screen.getByLabelText("Name"), {
        target: { value: "  web " },
      });
      fireEvent.keyDown(screen.getByLabelText("Name"), { key: "Enter" });
      expect(onRename).toHaveBeenLastCalledWith("web");

      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      fireEvent.change(screen.getByLabelText("Name"), {
        target: { value: " " },
      });
      fireEvent.blur(screen.getByLabelText("Name"));
      expect(onRename).toHaveBeenLastCalledWith(null);
    });

    it.each(["blur", "Enter"])(
      "saves nothing on %s without typing, keeping a rename made meanwhile",
      (how) => {
        const onRename = vi.fn();
        const { rerender } = render(
          <TerminalPane process={service()} onRename={onRename} />,
        );
        fireEvent.click(screen.getByRole("button", { name: "dev" }));
        rerender(
          <TerminalPane
            process={{ ...service(), name: "api" }}
            onRename={onRename}
          />,
        );
        const input = screen.getByLabelText("Name");
        if (how === "blur") fireEvent.blur(input);
        else fireEvent.keyDown(input, { key: how });
        expect(onRename).not.toHaveBeenCalled();
        expect(screen.queryByLabelText("Name")).toBeNull();
      },
    );

    it.each(["Enter", "Escape"])(
      "gives the terminal the keyboard back on %s, not on a blur",
      (key) => {
        render(<TerminalPane process={service()} onRename={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "dev" }));
        fireEvent.blur(screen.getByLabelText("Name"));
        expect(focusTerminal).not.toHaveBeenCalled();

        fireEvent.click(screen.getByRole("button", { name: "dev" }));
        fireEvent.keyDown(screen.getByLabelText("Name"), { key });
        expect(focusTerminal).toHaveBeenCalledWith(service().id);
      },
    );

    it("commits on blur only: an unmount alone or an Esc saves nothing", () => {
      const onRename = vi.fn();
      const first = render(
        <TerminalPane process={service()} onRename={onRename} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      fireEvent.change(screen.getByLabelText("Name"), {
        target: { value: " web " },
      });
      // The Floor modal blurs before it closes; a bare unmount is no commit.
      first.unmount();
      expect(onRename).not.toHaveBeenCalled();

      const second = render(
        <TerminalPane process={service()} onRename={onRename} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      fireEvent.change(screen.getByLabelText("Name"), {
        target: { value: "draft" },
      });
      fireEvent.keyDown(screen.getByLabelText("Name"), { key: "Escape" });
      second.unmount();
      expect(onRename).not.toHaveBeenCalled();
    });

    // Chromium/WebView2 blurs the input while Enter/Esc removes it: the blur
    // lands before React re-renders, so both fire in one batch here.
    it("saves nothing on the blur after Esc", () => {
      const onRename = vi.fn();
      const { unmount } = render(
        <TerminalPane process={service()} onRename={onRename} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      const input = screen.getByLabelText("Name");
      fireEvent.change(input, { target: { value: "draft" } });
      act(() => {
        fireEvent.keyDown(input, { key: "Escape" });
        fireEvent.blur(input);
      });
      unmount();
      expect(onRename).not.toHaveBeenCalled();
    });

    it("saves once on Enter followed by a blur", () => {
      const onRename = vi.fn();
      const { unmount } = render(
        <TerminalPane process={service()} onRename={onRename} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      const input = screen.getByLabelText("Name");
      fireEvent.change(input, { target: { value: "web" } });
      act(() => {
        fireEvent.keyDown(input, { key: "Enter" });
        fireEvent.blur(input);
      });
      unmount();
      expect(onRename).toHaveBeenCalledTimes(1);
      expect(onRename).toHaveBeenCalledWith("web");
    });

    it("does not rename on blur once the process is gone", () => {
      const onRename = vi.fn();
      const { unmount } = render(
        <TerminalPane process={service()} onRename={onRename} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      fireEvent.change(screen.getByLabelText("Name"), {
        target: { value: "web" },
      });
      act(() => useProcessStore.setState({ processes: [] }));
      fireEvent.blur(screen.getByLabelText("Name"));
      unmount();
      expect(onRename).not.toHaveBeenCalled();
    });

    it("cancels the edit on Esc without letting it bubble", () => {
      const onRename = vi.fn();
      const outer = vi.fn();
      render(
        <div onKeyDown={outer}>
          <TerminalPane process={service()} onRename={onRename} />
        </div>,
      );
      fireEvent.click(screen.getByRole("button", { name: "dev" }));
      fireEvent.change(screen.getByLabelText("Name"), {
        target: { value: "draft" },
      });
      const notCancelled = fireEvent.keyDown(screen.getByLabelText("Name"), {
        key: "Escape",
      });
      expect(notCancelled).toBe(false);
      expect(outer).not.toHaveBeenCalled();
      expect(onRename).not.toHaveBeenCalled();
      expect(screen.getByRole("button", { name: "dev" })).toBeVisible();
    });
  });
});
