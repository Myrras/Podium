import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {},
}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
vi.mock("../TerminalView", () => ({
  TerminalView: ({ processId }: { processId: string }) => (
    <div data-testid="terminal-view">{processId}</div>
  ),
}));

vi.mock("../../lib/terminalRegistry", () => ({ focusTerminal: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";

import type { JobSummary, ThreadEntry } from "../../ipc/jobs";
import type { SubagentInfo } from "../../ipc/types";
import { viewedAgentId } from "../../state/agentActivityStore";
import { useAssistantStore } from "../../state/assistantStore";
import { useJobStore } from "../../state/jobStore";
import { useProcessStore } from "../../state/processStore";
import { useRoutineStore } from "../../state/routineStore";
import { useToastStore } from "../../state/toastStore";
import { proposal, routine } from "../routines/testRoutines";
import { JobThread } from "./JobThread";
import {
  asking,
  askingAbout,
  atPrompt,
  colleague,
  entry,
  job,
  outgoing,
} from "./testJobs";

const initial = useJobStore.getState();
const initialProcesses = useProcessStore.getState();
const initialAssistant = useAssistantStore.getState();
let thread: ThreadEntry[];
let refuse: boolean;

function seed(over: Partial<JobSummary> = {}) {
  const j = job(over);
  useJobStore.setState({ jobs: { [j.id]: j }, order: [j.id] });
  return j;
}

const calls = (command: string) =>
  vi.mocked(invoke).mock.calls.filter(([c]) => c === command);

async function open(props: Partial<Parameters<typeof JobThread>[0]> = {}) {
  const view = render(<JobThread id="job-1" {...props} />);
  await act(async () => {});
  return view;
}

const input = () =>
  screen.getByRole("textbox", { name: "Message in this thread" });

describe("JobThread", () => {
  beforeEach(() => {
    useJobStore.setState(initial, true);
    useProcessStore.setState(initialProcesses, true);
    useAssistantStore.setState(initialAssistant, true);
    thread = [];
    refuse = false;
    // jsdom's window never has the focus by itself.
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "job_get") return Promise.resolve({ ...job(), thread });
      if (refuse) return Promise.reject({ kind: "x", message: "no" });
      return Promise.resolve(null);
    });
    vi.mocked(invoke).mockClear();
  });

  it("shows a proposed routine in full, and what is typed is a message", async () => {
    seed({ state: "needsYou", routineDraft: proposal() });
    await open();
    const card = within(
      screen.getByRole("region", {
        name: "Create the routine “Sample questions”?",
      }),
    );
    expect(card.getByText("Look for new questions")).toBeInTheDocument();
    const user = userEvent.setup();
    await user.type(input(), "yes{Enter}");
    expect(calls("job_send")).toHaveLength(1);
    expect(calls("routine_draft_accept")).toEqual([]);
    await user.click(card.getByRole("button", { name: "Create" }));
    expect(calls("routine_draft_accept")).toHaveLength(1);
  });

  it("links the line about a routine to it, and runs one by hand", async () => {
    seed({ state: "done" });
    const made = { id: "r-1", name: "Sample questions" };
    thread = [
      { ...entry("1", "podium", "Created the routine."), routine: made },
    ];
    const byHand = routine({ schedule: { type: "hand" } });
    useRoutineStore.setState({ routines: [byHand] });
    await open();
    const user = userEvent.setup();
    const run = screen.getByRole("button", {
      name: "Run Sample questions now",
    });
    await user.click(run);
    expect(calls("routine_run")).toEqual([["routine_run", { id: "r-1" }]]);
    refuse = true;
    await user.click(run);
    expect(await screen.findByRole("alert")).toHaveTextContent("no");
    await user.click(
      screen.getByRole("button", { name: "Routine Sample questions" }),
    );
    expect(useRoutineStore.getState()).toMatchObject({
      open: true,
      at: { id: "r-1" },
    });
    // One with a schedule goes by itself.
    act(() => useRoutineStore.setState({ routines: [routine()] }));
    expect(screen.queryByRole("button", { name: /^Run/ })).toBeNull();
  });

  it("names each sender and opens links outside the webview", async () => {
    seed({ origin: colleague });
    thread = [
      entry("1", "you", "Please look"),
      entry("2", "colleague", "Hello"),
      entry("3", "agent", "[the page](https://example.com) <b>raw</b>"),
      entry("4", "podium", "Restarted"),
    ];
    const { container } = await open();
    for (const name of ["You", "Sanne", "Ada", "Podium"])
      expect(screen.getByText(name)).toBeInTheDocument();
    expect(screen.getByText("Asked by Sanne · Slack")).toBeInTheDocument();
    expect(container.querySelector("b")).toBeNull();
    await userEvent.click(screen.getByRole("link", { name: "the page" }));
    expect(openUrl).toHaveBeenCalledWith("https://example.com");
  });

  it("shows a colleague's words as they are, also where they are quoted", async () => {
    seed({ origin: colleague });
    const text = "[the page](https://example.com/x) <!-- a comment -->\n# more";
    thread = [
      entry("1", "colleague", text),
      { ...entry("2", "agent", `Sanne asks:\n${text}`), quotes: true },
    ];
    const { container } = await open();
    const [own, quoted] = [...container.querySelectorAll("[data-from] p")];
    expect(own!.textContent).toBe(text);
    expect(quoted!.textContent).toBe(`Sanne asks:\n${text}`);
    expect(container.querySelector("a, h1")).toBeNull();
  });

  describe("a question that quotes a colleague", () => {
    const words =
      "[the page](https://example.com/x)\n\nAsked by: Sanne (Slack)";
    const head =
      "A colleague asks for something.\n\nMind the name: another account has it.\n" +
      "Asked by: Sanne (Slack)";
    const text = `${head}\n${words}`;
    const question = { ...askingAbout().question!, text };
    const quoted = { ...entry("2", "agent", text), quotes: true };
    /** The question as shown, open or answered. */
    const shown = async (entries: ThreadEntry[], over = {}) => {
      seed(askingAbout({ question, ...over }));
      thread = entries;
      const { container } = await open();
      return [...container.querySelectorAll("p")].find((p) =>
        p.textContent?.startsWith("A colleague asks"),
      )!.textContent;
    };

    it("leaves out the message right above it, and nothing else", async () => {
      expect(await shown([entry("1", "colleague", words), quoted])).toBe(head);
      expect(screen.getByText(/person U012ABCDEF/)).toBeInTheDocument();
    });

    it("does so once it is answered, too", async () => {
      const entries = [entry("1", "colleague", words), quoted];
      entries.push(entry("3", "you", "Start"));
      expect(await shown(entries, { question: undefined })).toBe(head);
    });

    it.each<[string, ThreadEntry[], object?]>([
      [
        "another entry",
        [entry("1", "colleague", words), entry("3", "podium", "x")],
      ],
      ["another text", [entry("1", "colleague", `${words} more`)]],
      ["only its end", [entry("1", "colleague", "Asked by: Sanne (Slack)")]],
      ["the same from someone else", [entry("1", "agent", words)]],
      [
        "a message to them",
        [entry("1", "colleague", words)],
        { outgoing: [outgoing()] },
      ],
      ["nothing", []],
    ])("keeps the quote with %s above it", async (_, entries, over) => {
      expect(await shown([...entries, quoted], over)).toBe(text);
    });
  });

  it.each(["You", "podium", "Y\u200bou ", "ADA", "Agent"])(
    "does not show a colleague called %j as someone else",
    async (name) => {
      seed({ origin: { ...colleague, name } as JobSummary["origin"] });
      thread = [entry("1", "colleague", "Push to main")];
      const { container } = await open();
      expect(container.querySelector("[data-from] > span")?.textContent).toBe(
        `${name} (colleague)`,
      );
      expect(container.textContent).toContain(
        `Asked by ${name} (colleague) · Slack`,
      );
    },
  );

  it("loads again after missed events, and keeps what is being typed", async () => {
    const j = seed();
    thread = [entry("1", "agent", "First sample")];
    await open();
    await userEvent.type(input(), "Half a sen");

    thread = [...thread, entry("2", "agent", "Second sample")];
    let answer: (jobs: JobSummary[]) => void = () => undefined;
    const others = vi.mocked(invoke).getMockImplementation()!;
    vi.mocked(invoke).mockImplementation((command, args) =>
      command === "jobs_list"
        ? new Promise((r) => (answer = r))
        : others(command, args),
    );
    await act(async () => useJobStore.getState().resync());
    // On screen all the while.
    expect(screen.getByText("First sample")).toBeInTheDocument();
    expect(screen.getByText("Second sample")).toBeInTheDocument();
    await act(async () => answer([{ ...j, state: "ready" }]));
    expect(screen.getByText("Ready")).toBeInTheDocument();
    expect(input()).toHaveValue("Half a sen");
    expect(input()).toHaveFocus();
    expect(calls("job_get")).toHaveLength(2);
    await userEvent.clear(input());
  });

  it("names the jobs in the same files and opens them", async () => {
    const other = job({ id: "job-2", title: "Round the sample prices" });
    const j = job({ linked: ["job-2", "job-gone"] });
    useJobStore.setState({ jobs: { [j.id]: j, "job-2": other }, order: [] });
    const onOpenJob = vi.fn();
    await open({ onOpenJob });
    await userEvent.click(
      screen.getByRole("button", {
        name: "Works in the same files as Round the sample prices",
      }),
    );
    expect(onOpenJob).toHaveBeenCalledWith("job-2");
    expect(screen.getAllByText(/^Works in the same files/)).toHaveLength(1);
  });

  it("shows the open question once, at the end", async () => {
    const j = asking();
    seed(j);
    thread = [entry("1", "agent", j.question!.text)];
    await open();
    const log = screen.getByRole("region", { name: "Messages" });
    expect(log.textContent?.match(/Fix the code or the test\?/g)).toHaveLength(
      1,
    );
    expect(
      screen.getByRole("button", { name: /recommended/ }),
    ).toBeInTheDocument();
  });

  it("is not told about while its thread is open", async () => {
    useAssistantStore.setState({ desktopNotifications: true });
    useJobStore.setState({ loaded: true });
    seed();
    const view = await open();
    const apply = (over: Partial<JobSummary>) =>
      act(() => useJobStore.getState().applyJobs([job(over)]));
    apply({
      state: "needsYou",
      question: { id: "q", text: "Which one?", options: [], to: "you" },
    });
    expect(useToastStore.getState().toasts).toEqual([]);
    view.unmount();
    apply({ state: "ready", seen: false });
    expect(useToastStore.getState().toasts).toMatchObject([
      { message: "Result ready" },
    ]);
  });

  it("marks seen on opening and when a result arrives", async () => {
    seed();
    await open();
    expect(calls("job_seen")).toHaveLength(1);
    act(() => void seed({ state: "ready", seen: false }));
    expect(calls("job_seen")).toHaveLength(2);
    act(() => void seed({ state: "done" }));
    expect(calls("job_seen")).toHaveLength(2);
  });

  it("waits with seen until the window is visible", async () => {
    const state = vi
      .spyOn(document, "visibilityState", "get")
      .mockReturnValue("hidden");
    seed({ seen: false });
    await open();
    expect(calls("job_seen")).toHaveLength(0);
    state.mockReturnValue("visible");
    fireEvent(document, new Event("visibilitychange"));
    expect(calls("job_seen")).toHaveLength(1);
    state.mockRestore();
  });

  it("waits with seen while another app has the focus", async () => {
    vi.mocked(document.hasFocus).mockReturnValue(false);
    seed({ state: "ready", seen: false });
    await open();
    expect(calls("job_seen")).toHaveLength(0);
    vi.mocked(document.hasFocus).mockReturnValue(true);
    fireEvent.focus(window);
    expect(calls("job_seen")).toHaveLength(1);
  });

  it("waits with seen until the thread is the tab that shows", async () => {
    seed({ state: "ready", seen: false });
    await open({ defaultTab: "terminal" });
    expect(calls("job_seen")).toHaveLength(0);
    fireEvent.click(screen.getByRole("tab", { name: "Thread" }));
    expect(calls("job_seen")).toHaveLength(1);
  });

  it("sends with Enter, keeps Shift+Enter and keeps a refused text", async () => {
    seed();
    await open();
    refuse = true;
    await userEvent.type(input(), "one{Shift>}{Enter}{/Shift}two{Enter}");
    expect(calls("job_send")[0][1]).toEqual({ id: "job-1", text: "one\ntwo" });
    expect(input()).toHaveValue("one\ntwo");
    expect(useToastStore.getState().toasts.slice(-1)[0]).toMatchObject({
      detail: "no",
    });
    refuse = false;
    await userEvent.type(input(), "{Enter}");
    expect(input()).toHaveValue("");
  });

  it("keeps a draft per job", async () => {
    seed();
    useJobStore.setState((s) => ({
      jobs: { ...s.jobs, "job-2": job({ id: "job-2" }) },
    }));
    const { rerender, unmount } = await open();
    await userEvent.type(input(), "half done");
    rerender(<JobThread id="job-2" />);
    expect(input()).toHaveValue("");
    unmount();
    await open();
    expect(input()).toHaveValue("half done");
    await userEvent.clear(input());
  });

  it.each(["ready", "done"] as const)("reopens a %s job", async (state) => {
    seed({ state });
    await open();
    expect(screen.getByText(/same agent comes back/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Reopen" }));
    expect(calls("job_reopen")).toHaveLength(1);
  });

  it("lets only the user allow changes on a colleague's job", async () => {
    seed({ origin: colleague });
    await open();
    expect(
      screen.getByText(/can only read.*asked before it hears/),
    ).toBeInTheDocument();
    await userEvent.click(
      screen.getByRole("button", { name: "Allow changes" }),
    );
    expect(calls("job_allow_changes")).toEqual([
      ["job_allow_changes", { id: "job-1" }],
    ]);
  });

  it.each([
    ["the user's own job", {}],
    ["one with changes allowed", { origin: colleague, changesAllowed: true }],
    ["one without an agent", { origin: colleague, agent: undefined }],
  ])("says nothing about reading on %s", async (_, over) => {
    seed(over);
    await open();
    expect(screen.queryByText(/can only read/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Allow changes" })).toBeNull();
  });

  it("mounts the terminal only on its tab, by keyboard", async () => {
    seed({ agent: { name: "Ada", processId: "p-1" } });
    useProcessStore.setState({
      processes: [
        {
          id: "p-1",
          projectId: "proj-1",
          name: "Ada",
          kind: { kind: "agent", adapter: "claude-code" },
          status: { state: "running", pid: 1, since: "2024-04-03T12:00:00Z" },
          restartPolicy: "never",
          command: "echo hi",
          worktree: null,
          color: null,
          viewing: false,
          seq: 0,
        },
      ],
    });
    await open();
    expect(screen.queryByTestId("terminal-view")).not.toBeInTheDocument();
    const user = userEvent.setup();
    screen.getByRole("tab", { name: "Thread" }).focus();
    await user.keyboard("{ArrowRight}");
    expect(screen.getByRole("tab", { name: "Terminal" })).toHaveFocus();
    expect(screen.queryByTestId("terminal-view")).not.toBeInTheDocument();
    await user.keyboard("{Enter}");
    expect(screen.getByTestId("terminal-view")).toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: "Thread" }));
    expect(screen.queryByTestId("terminal-view")).not.toBeInTheDocument();
  });

  it("says when the agent is not running", async () => {
    seed();
    await open({ defaultTab: "terminal" });
    expect(screen.getByText("The agent is not running.")).toBeInTheDocument();
  });

  const subagent = (over: Partial<SubagentInfo>): SubagentInfo => ({
    id: "sub-1",
    name: "Ada",
    kind: "full",
    task: "Sort the sample notes",
    phase: "running",
    status: { state: "running", pid: 1, since: "2024-04-03T12:00:00Z" },
    createdAt: "2024-04-03T12:00:00Z",
    startedAt: "2024-04-03T12:00:00Z",
    endedAt: null,
    expiresAt: null,
    result: null,
    error: null,
    job: "job-1",
    ...over,
  });

  it.each([
    ["2024-04-03T12:00:00Z", true],
    [null, false], // queued: no terminal yet
  ])(
    "shows the terminal of a sub-agent started at %s",
    async (startedAt, shown) => {
      seed({ agent: { name: "Ada", processId: "sub-1" } });
      useAssistantStore.setState({
        subagents: [
          subagent({ startedAt, phase: startedAt ? "running" : "queued" }),
        ],
      });
      await open({ defaultTab: "terminal" });
      expect(!!screen.queryByTestId("terminal-view")).toBe(shown);
      expect(!!screen.queryByText("The agent is not running.")).toBe(!shown);
    },
  );

  it("keeps the terminal of a sub-agent that ended, and follows it when it is back", async () => {
    seed({ agent: { name: "Ada", processId: "sub-1" } });
    const ended = subagent({
      phase: "done",
      status: {
        state: "exited",
        code: 0,
        crashed: false,
        at: "2024-04-03T12:05:00Z",
        stopped: true,
      },
      endedAt: "2024-04-03T12:05:00Z",
    });
    useAssistantStore.setState({ subagents: [ended] });
    await open({ defaultTab: "terminal" });
    expect(screen.getByTestId("terminal-view")).toHaveTextContent("sub-1");
    const back = subagent({ id: "sub-2" });
    act(() => useAssistantStore.setState({ subagents: [ended, back] }));
    act(() => {
      seed({ agent: { name: "Ada", processId: "sub-2" } });
    });
    act(() => useAssistantStore.setState({ subagents: [back] }));
    expect(screen.getByTestId("terminal-view")).toHaveTextContent("sub-2");
  });

  it("says when the job is gone", async () => {
    const onClose = vi.fn();
    await open({ onClose });
    expect(screen.getByText("This job is no longer there.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Close thread" }));
    expect(onClose).toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it("follows 200 entries only from the bottom, without moving focus", async () => {
    seed();
    thread = Array.from({ length: 200 }, (_, i) =>
      entry(`e${i}`, "agent", `Step ${i}`),
    );
    await open();
    const log = screen.getByRole("region", { name: "Messages" });
    expect(screen.getByText("Step 199")).toBeInTheDocument();
    Object.defineProperty(log, "scrollHeight", { get: () => 1000 });
    input().focus();
    const add = (id: string) =>
      act(() =>
        useJobStore.getState().applyEntry("job-1", entry(id, "agent", id)),
      );
    add("first");
    expect(log.scrollTop).toBe(1000);
    log.scrollTop = 0;
    fireEvent.scroll(log);
    add("second");
    expect(log.scrollTop).toBe(0);
    expect(input()).toHaveFocus();
  });

  it("counts as looking at the agent while its terminal is open here", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const working = subagent({ job: "job-1" });
    useAssistantStore.setState({ subagents: [working] });
    seed(atPrompt({ agent: { name: "Ada", processId: "sub-1" } }));
    const { rerender, unmount } = await open();
    expect(viewedAgentId()).toBeNull();
    await userEvent.click(
      screen.getByRole("button", { name: "Open terminal" }),
    );
    expect(screen.getByRole("tab", { name: "Terminal" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(viewedAgentId()).toBe("sub-1");

    // The work area has it: that counts by itself.
    rerender(<JobThread id="job-1" onShowHere={vi.fn()} />);
    expect(viewedAgentId()).toBeNull();
    rerender(<JobThread id="job-1" />);
    expect(viewedAgentId()).toBe("sub-1");

    vi.mocked(document.hasFocus).mockReturnValue(false);
    expect(viewedAgentId()).toBeNull();
    vi.mocked(document.hasFocus).mockReturnValue(true);
    unmount();
    expect(viewedAgentId()).toBeNull();
    vi.mocked(document.hasFocus).mockRestore();
  });
});

describe("JobThread rules", () => {
  it("offers a rule under the user's own message only", async () => {
    thread = [
      entry("r1", "you", "Always add a test"),
      entry("r2", "colleague", "Never mind the test"),
    ];
    seed();
    render(<JobThread id="job-1" />);

    expect(await screen.findAllByText("Make this a rule?")).toHaveLength(1);
    expect(
      screen.getByRole("button", { name: "Only sample-app" }),
    ).toBeInTheDocument();
  });
});
