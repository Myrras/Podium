/** The panel's default view: composer, job list and one opened thread. */

import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {},
}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
vi.mock("./TerminalView", () => ({
  TerminalView: () => <div className="xterm" tabIndex={0} data-testid="term" />,
}));

import { invoke } from "@tauri-apps/api/core";

import type { JobSummary } from "../ipc/jobs";
import type { ProcessInfo, ResponseItem } from "../ipc/types";
import { useSelectionStore } from "../lib/selection";
import { useAssistantStore } from "../state/assistantStore";
import { useJobStore } from "../state/jobStore";
import { useLayoutStore } from "../state/layoutStore";
import { useProcessStore } from "../state/processStore";
import { useProjectStore } from "../state/projectStore";
import { AssistantPane, usePaneView } from "./AssistantPane";
import { asking, atPrompt, job } from "./jobs/testJobs";

const jobs = useJobStore.getState();

function seed(...list: JobSummary[]) {
  useJobStore.setState({
    jobs: Object.fromEntries(list.map((j) => [j.id, j])),
    order: list.map((j) => j.id),
  });
}

const composer = () => screen.getByRole("textbox", { name: "Give a job" });
const titles = (region: string) =>
  within(screen.getByRole("region", { name: region }))
    .getAllByRole("heading", { level: 3 })
    .map((h) => h.textContent);

function response(key: string, text: string): ResponseItem {
  return {
    id: key,
    kind: "needsYou",
    text,
    project: null,
    agent: null,
    agentColor: null,
    todo: null,
    source: "Slack",
    processId: null,
    todoId: null,
    createdAt: new Date().toISOString(),
    key,
    fingerprint: "",
    state: "open",
    reason: "other",
    sender: null,
    label: "Slack",
  };
}

const agent = {
  id: "proc-1",
  projectId: "proj-1",
  name: "Ada",
  kind: { kind: "agent" },
  status: { state: "running" },
} as unknown as ProcessInfo;

describe("AssistantPane jobs", () => {
  beforeEach(() => {
    vi.mocked(invoke)
      .mockReset()
      .mockImplementation((cmd) =>
        Promise.resolve(
          cmd === "job_get"
            ? { thread: [] }
            : cmd === "job_create"
              ? job({ id: "new" })
              : null,
        ),
      );
    useJobStore.setState(jobs, true);
    usePaneView.setState({ chat: false });
    useAssistantStore.setState({
      responses: [],
      draft: null,
      focusRequest: 0,
      subagents: [],
    });
    useSelectionStore.setState({ text: "", items: [] });
    useProjectStore.setState({
      projects: [
        { id: "proj-1", name: "Webshop", root: "/tmp/webshop", sections: {} },
      ],
    } as never);
    useProcessStore.setState({ processes: [], activeProcessId: null });
    useLayoutStore.setState({
      openTodo: null,
      openBoard: null,
      openScratchpad: null,
      openSubagent: null,
    });
  });

  it("starts on the job list, with one line and examples when there is no job yet", async () => {
    const user = userEvent.setup();
    render(<AssistantPane />);
    expect(screen.getByText(/Say what needs doing/)).toBeInTheDocument();
    expect(screen.queryByLabelText("Message the assistant")).toBeNull();
    expect(screen.queryByText(/The assistant is off/)).toBeNull();

    // A click fills the input, another one takes its place.
    await user.click(
      screen.getByRole("button", { name: "Fix the failing test" }),
    );
    expect(composer()).toHaveValue("Fix the failing test");
    expect(composer()).toHaveFocus();
    await user.click(
      screen.getByRole("button", { name: /how this project is put together/ }),
    );
    expect(composer()).toHaveValue("Explain how this project is put together");

    // What the user typed stays.
    await user.clear(composer());
    await user.type(composer(), "Mine");
    await user.click(
      screen.getByRole("button", { name: "Fix the failing test" }),
    );
    expect(composer()).toHaveValue("Mine\nFix the failing test");
  });

  it("offers no examples without a project", () => {
    useProjectStore.setState({ projects: [] });
    render(<AssistantPane />);
    expect(screen.getByText("Nothing on the go.")).toBeInTheDocument();
    expect(screen.queryByText(/Say what needs doing/)).toBeNull();
  });

  it("says in one line what off means, and still takes a job", async () => {
    const user = userEvent.setup();
    useAssistantStore.setState({ enabled: false });
    render(<AssistantPane />);
    expect(screen.getByText(/The assistant is off/)).toHaveTextContent(
      "A job you type still runs.",
    );
    await user.type(composer(), "Fix the footer{Enter}");
    expect(invoke).toHaveBeenCalledWith(
      "job_create",
      expect.objectContaining({ text: "Fix the footer" }),
    );
    useAssistantStore.setState({ enabled: true });
  });

  it("groups and orders the jobs, with Done folded and paged", async () => {
    const user = userEvent.setup();
    seed(
      job({ id: "r", title: "Result", state: "ready" }),
      job({ id: "w", title: "Running" }),
      asking({ id: "q2", title: "Newer question" }),
      asking({ id: "q1", title: "Older question" }),
      ...Array.from({ length: 25 }, (_, i) =>
        job({ id: `d${i}`, title: `Done ${i}`, state: "done" }),
      ),
    );
    render(<AssistantPane />);

    expect(titles("For you")).toEqual([
      "Older question",
      "Newer question",
      "Result",
    ]);
    expect(titles("Underway")).toEqual(["Running"]);
    expect(screen.queryByText("Done 0")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Done (25)" }));
    expect(titles("Done")).toHaveLength(20);
    expect(titles("Done")[0]).toBe("Done 0");
    await user.click(screen.getByRole("button", { name: "Show more" }));
    expect(titles("Done")).toHaveLength(25);
  });

  it("opens a thread and returns to the same place with the card focused", async () => {
    const user = userEvent.setup();
    seed(job({ title: "Running" }));
    render(<AssistantPane />);
    const list = screen.getByRole("region", { name: "Underway" }).parentElement!
      .parentElement!;
    list.scrollTop = 120;

    await user.click(screen.getByRole("button", { name: "Running" }));
    expect(screen.getByRole("tab", { name: "Thread" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "← Back" })).toHaveFocus();
    expect(list).not.toBeVisible();
    list.scrollTop = 0;

    await user.click(screen.getByRole("button", { name: "← Back" }));
    expect(list.scrollTop).toBe(120);
    expect(screen.getByRole("button", { name: "Running" })).toHaveFocus();
  });

  it("keeps the card of an opened result in view once it is done", async () => {
    const user = userEvent.setup();
    seed(job({ title: "Result", state: "ready" }));
    render(<AssistantPane />);
    await user.click(screen.getByRole("button", { name: "Result" }));
    act(() => seed(job({ title: "Result", state: "done" })));
    await user.keyboard("{Escape}");
    expect(screen.getByRole("button", { name: "Result" })).toHaveFocus();
  });

  it("leaves Esc to the terminal", async () => {
    const user = userEvent.setup();
    useProcessStore.setState({ processes: [agent] });
    seed(job({ agent: { name: "Ada", processId: "proc-1" } }));
    render(<AssistantPane />);
    await user.click(
      screen.getByRole("button", { name: "Fix the sample export" }),
    );
    await user.click(screen.getByRole("tab", { name: "Terminal" }));

    fireEvent.keyDown(screen.getByTestId("term"), { key: "Escape" });
    expect(screen.getByRole("tab", { name: "Terminal" })).toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("tab", { name: "Terminal" }), {
      key: "Escape",
    });
    expect(screen.queryByRole("tab", { name: "Terminal" })).toBeNull();
  });

  it("does not mount a terminal that the work area shows", async () => {
    const user = userEvent.setup();
    useProcessStore.setState({
      processes: [agent],
      activeProcessId: "proc-1",
    });
    seed(job({ agent: { name: "Ada", processId: "proc-1" } }));
    render(<AssistantPane />);
    await user.click(
      screen.getByRole("button", { name: "Fix the sample export" }),
    );
    await user.click(screen.getByRole("tab", { name: "Terminal" }));
    expect(screen.queryByTestId("term")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Show it here" }));
    expect(useProcessStore.getState().activeProcessId).toBeNull();
    expect(screen.getByTestId("term")).toBeInTheDocument();
  });

  it("does not mount a sub-agent's terminal that the work area shows", async () => {
    const user = userEvent.setup();
    useAssistantStore.setState({
      subagents: [
        {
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
          question: null,
          job: null,
        },
      ],
    });
    useLayoutStore.setState({ openSubagent: "sub-1" });
    seed(job({ agent: { name: "Ada", processId: "sub-1" } }));
    render(<AssistantPane />);
    await user.click(
      screen.getByRole("button", { name: "Fix the sample export" }),
    );
    await user.click(screen.getByRole("tab", { name: "Terminal" }));
    expect(screen.queryByTestId("term")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Show it here" }));
    expect(useLayoutStore.getState().openSubagent).toBeNull();
    expect(screen.getByTestId("term")).toBeInTheDocument();
  });

  it("starts a job in the attached project, with the other context", async () => {
    const user = userEvent.setup();
    useSelectionStore.setState({
      text: "a stack trace",
      items: [{ kind: "project", projectId: "proj-1", id: "proj-1" }],
    });
    render(<AssistantPane />);
    expect(screen.getByText("In Webshop")).toBeInTheDocument();

    await user.type(composer(), "Fix it{Enter}");
    expect(invoke).toHaveBeenCalledWith("job_create", {
      text: "Fix it",
      projectId: "proj-1",
      attachments: [expect.objectContaining({ name: "Selected text" })],
    });
    // The project was for that job only.
    expect(screen.queryByText("In Webshop")).toBeNull();
  });

  it("detaches the project and removes a context chip", async () => {
    const user = userEvent.setup();
    useSelectionStore.setState({
      text: "a stack trace",
      items: [{ kind: "project", projectId: "proj-1", id: "proj-1" }],
    });
    render(<AssistantPane />);
    await user.click(screen.getByRole("button", { name: "Detach Webshop" }));
    await user.click(
      screen.getByRole("button", {
        name: "Remove Selected text from context",
      }),
    );
    expect(screen.queryByRole("list", { name: "Context" })).toBeNull();

    await user.type(composer(), "Fix it{Enter}");
    expect(invoke).toHaveBeenCalledWith("job_create", {
      text: "Fix it",
      projectId: undefined,
      attachments: [],
    });
  });

  it("takes a focus request and handed-over text", () => {
    render(<AssistantPane />);
    act(() => useAssistantStore.getState().requestFocus());
    expect(composer()).toHaveFocus();

    act(() => useAssistantStore.getState().setDraft("Start on "));
    act(() => useAssistantStore.getState().setDraft("the export"));
    expect(composer()).toHaveValue("Start on \nthe export");
    expect(useAssistantStore.getState().draft).toBeNull();
  });

  it("switches to the chat and remembers it", async () => {
    const user = userEvent.setup();
    const first = render(<AssistantPane />);
    await user.click(screen.getByRole("button", { name: "Chat" }));
    expect(screen.getByRole("button", { name: "Chat" })).toHaveFocus();
    expect(screen.getByRole("button", { name: "Chat" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.queryByRole("textbox", { name: "Give a job" })).toBeNull();

    first.unmount();
    render(<AssistantPane />);
    expect(screen.getByLabelText("Message the assistant")).toBeInTheDocument();
  });

  it("shows Responses under For you, without the agents that have a job", () => {
    seed(job({ agent: { name: "Ada", processId: "proc-1" } }));
    useAssistantStore.setState({
      responses: [
        response("agent:proc-1", "Ada has a question"),
        response("msg:slack:c:t", "Sanne asked something"),
      ],
    });
    render(<AssistantPane />);
    const forYou = screen.getByRole("region", { name: "For you" });
    expect(forYou).toHaveTextContent("Sanne asked something");
    expect(screen.queryByText("Ada has a question")).toBeNull();

    act(() =>
      useAssistantStore.setState({
        responses: [response("agent:proc-1", "Ada has a question")],
      }),
    );
    expect(screen.queryByRole("region", { name: "For you" })).toBeNull();
  });

  it("opens a job on its terminal, and the next one on its thread", async () => {
    const user = userEvent.setup();
    seed(atPrompt());
    render(<AssistantPane />);
    await user.click(screen.getByRole("button", { name: "Open terminal" }));
    const tab = () => screen.getByRole("tab", { selected: true });
    expect(tab()).toHaveAccessibleName("Terminal");
    await user.click(screen.getByRole("button", { name: /Back/ }));
    await user.click(
      screen.getByRole("button", { name: "Fix the sample export" }),
    );
    expect(tab()).toHaveAccessibleName("Thread");
  });
});
