import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));

import type { ProcessInfo } from "../../ipc/types";
import {
  UNTRACKED_ACTIVITY,
  useAgentActivityStore,
} from "../../state/agentActivityStore";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useProcessStore } from "../../state/processStore";
import { asking, colleague, job } from "../jobs/testJobs";
import { Desk } from "./Desk";

vi.mock("../../lib/floor/menus", async (orig) => ({
  ...(await orig<typeof import("../../lib/floor/menus")>()),
  processMenu: vi.fn(() => [{ label: "Mock item", onSelect: vi.fn() }]),
}));

const proc = (over: Partial<ProcessInfo> = {}): ProcessInfo => ({
  id: "p1",
  projectId: "proj",
  name: "Fix login",
  kind: { kind: "agent", adapter: "claude" },
  status: { state: "running", pid: 1, since: "2026-01-01T00:00:00Z" },
  restartPolicy: "never",
  command: "claude",
  worktree: null,
  color: "#58a6ff",
  viewing: false,
  seq: 0,
  ...over,
});

// The desk itself, not its focus button.
const DESK = { name: /^(?!Keep |Stop keeping )/ };

const seed = (patch: Partial<typeof UNTRACKED_ACTIVITY>) =>
  useAgentActivityStore.setState({
    details: { p1: { ...UNTRACKED_ACTIVITY, ...patch } },
  } as never);

beforeEach(() => {
  useAgentActivityStore.setState({ details: {}, activity: {} } as never);
  useAssistantStore.setState({ responses: [] });
  useFloorStore.getState().reset();
  useFloorStore.setState({ focused: [] });
  useProcessStore.setState({ activeProcessId: null } as never);
});

describe("Desk", () => {
  it("shows a working agent with time, capped sub-agents and shells", () => {
    seed({
      activity: "working",
      sinceMs: Date.now() - 4 * 60_000,
      subagents: 5,
      shells: 4,
    });
    const { container } = render(<Desk process={proc()} />);
    expect(screen.getByText("working 4m")).toBeTruthy();
    expect(container.querySelectorAll("b")).toHaveLength(2);
    expect(screen.getAllByText("+2")).toHaveLength(1);
    expect(screen.getByText("+1")).toBeTruthy();
  });

  it("flags only a working desk so other animations pause", () => {
    seed({ activity: "working" });
    const a = render(<Desk process={proc()} />);
    expect(a.getByRole("button", DESK)).toHaveAttribute("data-working");
    a.unmount();
    seed({ activity: "waiting" });
    const b = render(<Desk process={proc()} />);
    expect(b.getByRole("button", DESK)).not.toHaveAttribute("data-working");
  });

  it("dims mini bots on an idle desk, not on a working one", () => {
    seed({ activity: "waiting", subagents: 2 });
    const a = render(<Desk process={proc()} />);
    const idle = a.container.querySelector("[class*=minis]");
    expect(idle?.children).toHaveLength(2);
    expect(idle).toHaveAttribute("data-dim");
    a.unmount();
    seed({ activity: "working", subagents: 2 });
    const b = render(<Desk process={proc()} />);
    expect(b.container.querySelector("[class*=minis]")).not.toHaveAttribute(
      "data-dim",
    );
  });

  it("caps mini bots at 3 plus a +N counter", () => {
    seed({ activity: "waiting", subagents: 5 });
    const { container } = render(<Desk process={proc()} />);
    const minis = container.querySelector("[class*=minis]");
    expect(minis?.querySelectorAll(":scope > :not(b)")).toHaveLength(3);
    expect(screen.getByText("+2")).toBeTruthy();
  });

  it("marks needs with ? and crashed with !", () => {
    seed({ activity: "waiting" });
    const a = render(<Desk process={proc()} />);
    expect(a.container.textContent).toContain("?");
    a.unmount();
    const b = render(
      <Desk
        process={proc({
          status: { state: "exited", code: 1, crashed: true } as never,
        })}
      />,
    );
    expect(b.container.textContent).toContain("!");
    expect(screen.getByText("crashed")).toBeTruthy();
  });

  it("puts an idle bot to sleep: grey with floating Zs, ended shows no Z", () => {
    seed({ activity: "idle" });
    const a = render(<Desk process={proc()} />);
    expect(a.container.querySelector("[class*=zzz]")?.textContent).toBe("zzZ");
    const bot = a.container.querySelector(
      "[data-state=idle] > i",
    ) as HTMLElement;
    expect(bot.style.backgroundImage).toContain(encodeURIComponent("#8b949e"));
    a.unmount();
    const b = render(
      <Desk
        process={proc({ status: { state: "exited", code: 0 } as never })}
      />,
    );
    expect(b.getByText("ended")).toBeTruthy();
    expect(b.container.querySelector("[class*=zzz]")).toBeNull();
  });

  it("draws the bot design it is given", () => {
    const imgs = [0, 1, 2].map((variant) => {
      const r = render(<Desk process={proc()} variant={variant} />);
      const img = (r.container.querySelector("[data-state] > i") as HTMLElement)
        .style.backgroundImage;
      r.unmount();
      return img;
    });
    expect(new Set(imgs).size).toBe(3);
  });

  it("renders a terminal desk without a bot", () => {
    render(<Desk process={proc({ kind: { kind: "terminal" } })} />);
    expect(screen.getByText("terminal")).toBeTruthy();
  });

  it("shows a stopped terminal grey and labelled stopped, a running one not", () => {
    const term = (status: unknown) =>
      proc({ kind: { kind: "terminal" }, status: status as never });
    const a = render(<Desk process={term({ state: "notStarted" })} />);
    expect(a.getByText("stopped")).toBeTruthy();
    expect(a.getByRole("button", DESK)).toHaveAttribute("data-stopped");
    a.unmount();
    const b = render(
      <Desk process={term({ state: "exited", code: 1, crashed: true })} />,
    );
    expect(b.container.textContent).toContain("!");
    b.unmount();
    const c = render(<Desk process={term(proc().status)} />);
    expect(c.getByText("terminal")).toBeTruthy();
    expect(c.getByRole("button", DESK)).not.toHaveAttribute("data-stopped");
    expect(c.container.textContent).not.toContain("!");
  });

  it("marks a waiting terminal like a waiting agent", () => {
    seed({ activity: "waiting", sinceMs: Date.now() - 4 * 60_000 });
    render(<Desk process={proc({ kind: { kind: "terminal" } })} />);
    expect(screen.getByText("waiting 4m")).toBeTruthy();
    expect(screen.getByText("?")).toBeTruthy();
    expect(screen.getByRole("button")).toHaveAttribute("data-state", "needs");
  });

  it("opens one process menu on right-click and keeps left click opening", () => {
    render(<Desk process={proc()} />);
    const btn = screen.getByRole("button", { name: /^Fix login,/ });
    const ev = fireEvent.contextMenu(btn, { clientX: 10, clientY: 20 });
    expect(ev).toBe(false);
    expect(screen.getByText("Mock item")).toBeTruthy();
    fireEvent.contextMenu(btn, { clientX: 30, clientY: 40 });
    expect(screen.getAllByText("Mock item")).toHaveLength(1);
    fireEvent.click(btn);
    expect(useFloorStore.getState().terminalId).toBe("p1");
  });

  it("pins and opens on click, reports hover, marks the active desk", () => {
    useProcessStore.setState({ activeProcessId: "p1" } as never);
    render(<Desk process={proc()} />);
    const btn = screen.getByRole("button", DESK);
    expect(btn.dataset.active).toBe("true");
    fireEvent.mouseEnter(btn);
    expect(useFloorStore.getState().hoverDesk).toBe("p1");
    fireEvent.mouseLeave(btn);
    expect(useFloorStore.getState().hoverDesk).toBeNull();
    useProcessStore.setState({ activeProcessId: null } as never);
    fireEvent.click(btn);
    expect(useProcessStore.getState().activeProcessId).toBe("p1");
    expect(useFloorStore.getState().terminalId).toBe("p1");
  });

  it("sets a title with the full name and state, plus sprite counts", () => {
    seed({
      activity: "working",
      sinceMs: Date.now() - 4 * 60_000,
      subagents: 3,
      shells: 1,
    });
    const a = render(<Desk process={proc({ name: "harbor-api" })} />);
    expect(a.getByRole("button", DESK)).toHaveAttribute(
      "title",
      "harbor-api, working 4m",
    );
    expect(a.getByTitle("3 helpers")).toBeTruthy();
    expect(a.getByTitle("1 background shell")).toBeTruthy();
    a.unmount();
    const t = render(
      <Desk
        process={proc({ name: "shell", kind: { kind: "terminal" } as never })}
      />,
    );
    expect(t.getByRole("button", DESK)).toHaveAttribute(
      "title",
      "shell, terminal",
    );
    t.unmount();
    const s2 = render(
      <Desk
        process={proc({
          name: "build",
          kind: { kind: "terminal" } as never,
          status: { state: "exited", code: 0 } as never,
        })}
      />,
    );
    expect(s2.getByRole("button", DESK)).toHaveAttribute(
      "title",
      "build, stopped",
    );
  });

  it("keeps an agent in view from its button without opening the desk", () => {
    render(<Desk process={proc()} />);
    const btn = screen.getByRole("button", { name: "Keep Fix login in view" });
    expect(btn.getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(btn);
    expect(useFloorStore.getState().focused).toEqual(["p1"]);
    expect(useFloorStore.getState().terminalId).toBeNull();
    const on = screen.getByRole("button", {
      name: "Stop keeping Fix login in view",
    });
    expect(on.getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(on);
    expect(useFloorStore.getState().focused).toEqual([]);
  });

  it("toggles focus with F on a hovered desk, but not while typing", () => {
    render(
      <>
        <input aria-label="field" />
        <Desk process={proc()} />
      </>,
    );
    fireEvent.keyDown(window, { key: "f" });
    expect(useFloorStore.getState().focused).toEqual([]);
    const desk = screen.getByRole("button", { name: /^Fix login,/ });
    desk.focus();
    fireEvent.keyDown(desk, { key: "f" });
    expect(useFloorStore.getState().focused).toEqual(["p1"]);
    fireEvent.keyDown(screen.getByLabelText("field"), { key: "f" });
    expect(useFloorStore.getState().focused).toEqual(["p1"]);
  });

  it("toggles one desk per F: the hovered agent desk, else the focused one", () => {
    let hovered: Element | null = null;
    // jsdom has no real :hover: match the rest of the selector on the fake one.
    const query = document.querySelector.bind(document);
    const spy = vi.spyOn(document, "querySelector").mockImplementation((s) => {
      if (!s.endsWith(":hover")) return query(s);
      return hovered?.matches(s.replace(":hover", "")) ? hovered : null;
    });
    render(
      <>
        <Desk process={proc()} />
        <Desk process={proc({ id: "p2", name: "Add search" })} />
        <Desk
          process={proc({
            id: "t1",
            name: "Shell",
            kind: { kind: "terminal" },
          })}
        />
      </>,
    );
    const desk = (name: RegExp) => screen.getByRole("button", { name });
    desk(/^Fix login,/).focus();

    hovered = desk(/^Add search,/).parentElement;
    fireEvent.keyDown(window, { key: "f" });
    expect(useFloorStore.getState().focused).toEqual(["p2"]);
    fireEvent.keyDown(window, { key: "f", repeat: true });
    expect(useFloorStore.getState().focused).toEqual(["p2"]);

    hovered = desk(/^Shell,/).parentElement;
    fireEvent.keyDown(window, { key: "f" });
    expect(useFloorStore.getState().focused).toEqual(["p2", "p1"]);
    spy.mockRestore();
  });

  it("has no focus button on a terminal", () => {
    render(<Desk process={proc({ kind: { kind: "terminal" } as never })} />);
    expect(screen.queryByRole("button", { name: /in view/ })).toBeNull();
  });

  const file = (state: string, reason: string) =>
    useAssistantStore.setState({
      responses: [{ key: "agent:p1", state, reason }],
    } as never);

  it("shows a check and 'ready to review' for a review item", () => {
    seed({ activity: "idle" });
    file("open", "review");
    const { container, getByText } = render(<Desk process={proc()} />);
    expect(getByText("ready to review")).toBeTruthy();
    expect(container.textContent).toContain("✓");
    expect(container.querySelector("[data-overlay=review]")).toBeTruthy();
  });

  it("lets a live needs state win over a review item", () => {
    seed({ activity: "waiting" });
    file("open", "review");
    const { container, getByText } = render(<Desk process={proc()} />);
    expect(getByText("waiting")).toBeTruthy();
    expect(container.textContent).toContain("?");
    expect(container.textContent).not.toContain("✓");
    expect(container.querySelector("[data-overlay]")).toBeNull();
  });

  it("makes a parked agent quiet: hollow ?, label, no Zs", () => {
    seed({ activity: "waiting" });
    file("parked", "question");
    const { container, getByText } = render(<Desk process={proc()} />);
    expect(getByText("parked")).toBeTruthy();
    expect(container.textContent).toContain("?");
    expect(container.querySelector("[class*=hollow]")).toBeTruthy();
    expect(container.querySelector("[class*=zzz]")).toBeNull();
    expect(container.querySelector("[data-overlay=parked]")).toBeTruthy();
  });

  it("rings the desk while it is the hovered one", () => {
    const { getByRole } = render(<Desk process={proc()} />);
    expect(getByRole("button", { name: /^Fix login/ })).not.toHaveAttribute(
      "data-ring",
    );
    fireEvent.mouseEnter(getByRole("button", { name: /^Fix login/ }));
    expect(useFloorStore.getState().hoverDesk).toBe("p1");
    expect(getByRole("button", { name: /^Fix login/ })).toHaveAttribute(
      "data-ring",
    );
  });
});

describe("Desk of a job", () => {
  const show = (over: Parameters<typeof job>[0] = {}) =>
    render(<Desk process={proc()} job={job(over)} />);

  it("shows the title and the status line, else the state", () => {
    seed({ activity: "working", sinceMs: Date.now() - 4 * 60_000 });
    const a = show();
    expect(screen.getByText("Fix the sample export")).toBeTruthy();
    expect(screen.getByText("Reading the files")).toBeTruthy();
    const desk = screen.getByRole("button", {
      name: "Fix the sample export, working 4m",
    });
    expect(desk.title).toContain("Fix the sample export");
    a.unmount();
    show({ statusLine: "" });
    expect(screen.getByText("working 4m")).toBeTruthy();
  });

  it("names the colleague it is for, beside the desk and in its name", () => {
    seed({ activity: "working" });
    const { container } = show({ origin: colleague });
    expect(container.querySelector("[class*=asker]")).toBeTruthy();
    expect(screen.getByText(/^for Sanne, Reading the files$/)).toBeTruthy();
    expect(
      screen.getByRole("button", {
        name: "Fix the sample export, working, for Sanne",
      }),
    ).toBeTruthy();
  });

  it("needs you while its job does, and leaves the mark of a question to the bubble", () => {
    seed({ activity: "idle" });
    const { container } = render(<Desk process={proc()} job={asking()} />);
    expect(screen.getByRole("button", DESK)).toHaveAttribute(
      "data-state",
      "needs",
    );
    expect(
      container.querySelector("[class*=ask]:not([class*=asker])"),
    ).toBeNull();
  });

  it("checks a result off with the review mark", () => {
    seed({ activity: "idle" });
    const { container } = show({ state: "ready" });
    expect(container).toHaveTextContent("✓");
    expect(screen.getByRole("button", DESK)).toHaveAttribute(
      "data-overlay",
      "review",
    );
  });

  it("says the agent is gone, not what it did last", () => {
    render(
      <Desk
        process={proc({ status: { state: "exited", crashed: true } as never })}
        job={job()}
      />,
    );
    expect(screen.getByText("crashed")).toBeTruthy();
    expect(screen.queryByText("Reading the files")).toBeNull();
  });

  it("opens the thread, not the terminal", () => {
    show();
    fireEvent.click(screen.getByRole("button", DESK));
    expect(useFloorStore.getState()).toMatchObject({
      jobId: "job-1",
      terminalId: null,
    });
    fireEvent.contextMenu(screen.getByRole("button", DESK));
    expect(screen.getByRole("menuitem", { name: "Open thread" })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: "Keep in view" })).toBeTruthy();
  });

  it("cannot keep a sub-agent of the assistant in view", () => {
    render(<Desk process={proc({ subagent: {} as never })} job={job()} />);
    expect(screen.queryByRole("button", { name: /^Keep / })).toBeNull();
  });
});
