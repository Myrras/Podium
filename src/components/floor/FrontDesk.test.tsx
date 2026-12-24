import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
vi.mock("../../lib/floor/camera", () => ({ showAgent: vi.fn() }));
// The avatars only read a bot variant from the rooms.
vi.mock("../../lib/floor/rooms", () => ({
  useRooms: () => [],
  roomOf: () => null,
}));

import type { JobSummary } from "../../ipc/jobs";
import type { ResponseItem } from "../../ipc/types";
import { showAgent } from "../../lib/floor/camera";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { asking, colleague, job } from "../jobs/testJobs";
import { Popover } from "../Popover";
import { FrontDesk } from "./FrontDesk";

const initialAssistant = useAssistantStore.getState();

function item(n: number, overrides: Partial<ResponseItem> = {}): ResponseItem {
  return {
    id: `r-${n}`,
    kind: "needsYou",
    text: `Question ${n} about the retry fix`,
    project: "Harbor",
    agent: `Agent ${n}`,
    agentColor: "#3e63dd",
    todo: null,
    source: null,
    processId: `proc-${n}`,
    todoId: null,
    // Higher n = newer.
    createdAt: new Date(Date.UTC(2026, 0, 1, 10, n)).toISOString(),
    key: `agent:proc-${n}`,
    fingerprint: "",
    state: "open",
    reason: "question",
    sender: null,
    label: `Agent ${n} · Harbor`,
    ...overrides,
  };
}

const parkResponse = vi.fn(() => Promise.resolve());
const dismissResponse = vi.fn(() => Promise.resolve());
const replyResponse = vi.fn(() => Promise.resolve(true));

function seed(responses: ResponseItem[]) {
  useAssistantStore.setState(
    {
      ...initialAssistant,
      enabled: true,
      responses,
      parkResponse,
      dismissResponse,
      replyResponse,
    },
    true,
  );
}

const figures = () =>
  Array.from(document.querySelectorAll("button[aria-label^='Agent']")).map(
    (b) => b.getAttribute("aria-label"),
  );

beforeEach(() => {
  vi.clearAllMocks();
  useFloorStore.getState().reset();
});

describe("FrontDesk", () => {
  it("shows the assistant power state and toggles it", async () => {
    const setEnabled = vi.fn(() => Promise.resolve());
    seed([]);
    useAssistantStore.setState({ setEnabled });
    render(<FrontDesk />);
    const power = screen.getByRole("button", { name: "Assistant power" });
    expect(power).toHaveAttribute("aria-pressed", "true");
    expect(power).toHaveAttribute("title", "Turn assistant off");
    await userEvent.click(power);
    expect(setEnabled).toHaveBeenCalledWith(false);

    act(() => useAssistantStore.setState({ enabled: false }));
    expect(power).toHaveAttribute("aria-pressed", "false");
    expect(power).toHaveAttribute("title", "Turn assistant on");
    await userEvent.click(power);
    expect(setEnabled).toHaveBeenCalledWith(true);
  });

  it("queues open items newest first, at most six, then +N", () => {
    seed([1, 2, 3, 4, 5, 6, 7, 8].map((n) => item(n)));
    render(<FrontDesk />);
    expect(figures()).toEqual([
      "Agent 8",
      "Agent 7",
      "Agent 6",
      "Agent 5",
      "Agent 4",
      "Agent 3",
    ]);
    expect(screen.getByText("+2")).toBeInTheDocument();
  });

  it("leaves parked items out of the queue", () => {
    seed([item(1), item(2, { state: "parked" })]);
    render(<FrontDesk />);
    expect(figures()).toEqual(["Agent 1"]);
  });

  it("has no count button, only the desk line", () => {
    seed([item(1, { state: "parked" })]);
    render(<FrontDesk />);
    expect(figures()).toEqual([]);
    expect(screen.queryByText(/need(s)? you/i)).toBeNull();
    expect(screen.getByText("Idle")).toBeInTheDocument();
  });

  it("shows the bot reading letters only while the Slack/Teams check runs", () => {
    seed([]);
    useAssistantStore.setState({ sweeping: true });
    const { container, unmount } = render(<FrontDesk />);
    expect(screen.getByText("Checking Slack & Teams")).toBeInTheDocument();
    expect(
      container.querySelector('[title="Checking Slack and Teams"]'),
    ).not.toBeNull();
    expect(screen.getByText("Checking Slack & Teams")).toHaveAttribute(
      "title",
      "Checking Slack & Teams",
    );
    expect(container.querySelector('[data-state="working"]')).not.toBeNull();
    unmount();

    seed([]);
    const idle = render(<FrontDesk />);
    expect(screen.getByText("Idle")).toBeInTheDocument();
    expect(
      idle.container.querySelector('[title="Checking Slack and Teams"]'),
    ).toBeNull();
  });

  it("answering wins over the Slack/Teams check", () => {
    seed([]);
    useAssistantStore.setState({ sweeping: true, busy: true });
    render(<FrontDesk />);
    expect(screen.getByText("Answering")).toBeInTheDocument();
    expect(screen.queryByText("Checking Slack & Teams")).toBeNull();
  });

  it("rings the agent's desk while a figure is hovered or focused", () => {
    seed([item(1)]);
    render(<FrontDesk />);
    const fig = screen.getByRole("button", { name: "Agent 1" });
    fireEvent.mouseEnter(fig.parentElement!);
    expect(useFloorStore.getState().hoverDesk).toBe("proc-1");
    fireEvent.mouseLeave(fig.parentElement!);
    expect(useFloorStore.getState().hoverDesk).toBeNull();

    fireEvent.focus(fig);
    expect(useFloorStore.getState().hoverDesk).toBe("proc-1");
    fireEvent.blur(fig);
    expect(useFloorStore.getState().hoverDesk).toBeNull();
  });

  it("drops the ring when the hovered figure leaves the queue", () => {
    seed([item(1)]);
    render(<FrontDesk />);
    fireEvent.mouseEnter(
      screen.getByRole("button", { name: "Agent 1" }).parentElement!,
    );
    act(() => seed([]));
    expect(useFloorStore.getState().hoverDesk).toBeNull();
  });

  it("goes to the agent on a figure click and dismisses its item", async () => {
    seed([item(1)]);
    render(<FrontDesk />);
    await userEvent.click(screen.getByRole("button", { name: "Agent 1" }));
    expect(showAgent).toHaveBeenCalledWith("proc-1");
    expect(dismissResponse).toHaveBeenCalledWith("agent:proc-1");
  });

  it("keeps the assistant's own item about an agent on a figure click", async () => {
    seed([item(1, { key: "process:proc-1", reason: "other" })]);
    render(<FrontDesk />);
    await userEvent.click(screen.getByRole("button", { name: "Agent 1" }));
    expect(showAgent).toHaveBeenCalledWith("proc-1");
    expect(dismissResponse).not.toHaveBeenCalled();
  });

  it("parks, dismisses and replies from the card with the item", async () => {
    const user = userEvent.setup();
    seed([item(1)]);
    render(<FrontDesk />);
    const card = within(
      screen.getByRole("button", { name: "Agent 1" }).parentElement!,
    );
    expect(card.getByText("Asks")).toBeInTheDocument();
    expect(
      card.getByText("Question 1 about the retry fix"),
    ).toBeInTheDocument();

    await user.click(
      card.getByRole("button", { name: "Park until it changes" }),
    );
    expect(parkResponse).toHaveBeenCalledWith("agent:proc-1");
    await user.click(card.getByRole("button", { name: "Dismiss" }));
    expect(dismissResponse).toHaveBeenCalledWith("agent:proc-1");

    await user.click(card.getByRole("button", { name: "Reply" }));
    await user.type(card.getByLabelText("Reply text"), "Rebase it{Enter}");
    expect(replyResponse).toHaveBeenCalledWith("r-1", "Rebase it");
  });

  it("Esc in the reply field closes it, not the enclosing popover", async () => {
    const user = userEvent.setup();
    seed([item(1)]);
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const onClose = vi.fn();
    render(
      <Popover anchor={anchor} title="Desk" onClose={onClose}>
        <FrontDesk />
      </Popover>,
    );
    await user.click(screen.getByRole("button", { name: "Reply" }));
    await user.type(screen.getByLabelText("Reply text"), "{Escape}");
    expect(screen.queryByLabelText("Reply text")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("gives a message only Reply and Done", async () => {
    const user = userEvent.setup();
    seed([
      item(1, {
        reason: "message",
        processId: null,
        sender: "Dana",
        source: "Slack",
        key: "msg:slack:c1:t1",
      }),
    ]);
    render(<FrontDesk />);
    const card = within(
      screen.getByRole("button", { name: "Dana" }).parentElement!,
    );
    expect(card.getByRole("button", { name: "Reply" })).toBeInTheDocument();
    expect(
      card.queryByRole("button", { name: "Park until it changes" }),
    ).toBeNull();
    expect(card.queryByRole("button", { name: "Dismiss" })).toBeNull();
    await user.click(card.getByRole("button", { name: "Done: mark as read" }));
    expect(dismissResponse).toHaveBeenCalledWith("msg:slack:c1:t1");
  });

  it("opens chat from the bot and the list from +N", async () => {
    const onOpenChat = vi.fn();
    const onOpenList = vi.fn();
    seed([1, 2, 3, 4, 5, 6, 7].map((n) => item(n)));
    render(<FrontDesk onOpenChat={onOpenChat} onOpenList={onOpenList} />);
    await userEvent.click(screen.getByRole("button", { name: "Open chat" }));
    expect(onOpenChat).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Show all 7" }));
    expect(onOpenList).toHaveBeenCalledTimes(1);
  });
});

describe("FrontDesk jobs", () => {
  const initialJobs = useJobStore.getState();
  const answer = vi.fn(() => Promise.resolve(true));

  /** `list` newest update first, as the backend sends it. */
  function seedJobs(list: JobSummary[]) {
    useJobStore.setState(
      {
        ...initialJobs,
        jobs: Object.fromEntries(list.map((j) => [j.id, j])),
        order: list.map((j) => j.id),
        answer,
      },
      true,
    );
  }
  const ready = (over: Partial<JobSummary> = {}) =>
    job({ state: "ready", statusLine: "Pushed, checks are green", ...over });
  const queue = () => screen.getByRole("list", { name: "Needs you" });
  const names = () =>
    within(queue())
      .getAllByRole("button", {
        name: /: (asks you|has a result)|^Agent |^Show all/,
      })
      .map((b) => b.getAttribute("aria-label"));

  beforeEach(() => seedJobs([]));

  it("keeps the job line on the desk", () => {
    seed([]);
    render(<FrontDesk />);
    expect(
      screen.getByRole("textbox", { name: "Give a job" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start" })).toBeInTheDocument();
  });

  it("starts a job from the line with Enter", async () => {
    seed([]);
    const create = vi.fn(() => Promise.resolve("job-9"));
    useJobStore.setState({ create });
    render(<FrontDesk />);
    const line = screen.getByRole("textbox", { name: "Give a job" });
    await userEvent.type(line, "Fix the sample export{Enter}");
    expect(create).toHaveBeenCalledWith("Fix the sample export", undefined, []);
    expect(line).toHaveValue("");
  });

  it("queues questions, then results, longest waiting first, then responses", () => {
    seed([item(1)]);
    seedJobs([
      ready({ id: "r2", title: "New result" }),
      asking({ id: "q2", title: "New question" }),
      job({ id: "w", title: "Underway" }),
      ready({ id: "r1", title: "Old result" }),
      asking({ id: "q1", title: "Old question" }),
    ]);
    render(<FrontDesk />);
    expect(names()).toEqual([
      "Old question: asks you",
      "New question: asks you",
      "Old result: has a result",
      "New result: has a result",
      "Agent 1",
    ]);
  });

  it("shows six figures and counts the rest", () => {
    seed([item(1)]);
    seedJobs(
      [1, 2, 3, 4, 5, 6, 7, 8].map((n) =>
        ready({ id: `j${n}`, title: `Job ${n}` }),
      ),
    );
    render(<FrontDesk />);
    expect(names()).toHaveLength(7);
    expect(names()[6]).toBe("Show all 9");
    expect(within(queue()).getByText("+3")).toBeInTheDocument();
  });

  it("leaves out the response about an agent that has a job", () => {
    seed([item(1), item(2), item(3, { key: "process:proc-1" })]);
    seedJobs([job({ agent: { name: "Ada", processId: "proc-1" } })]);
    render(<FrontDesk />);
    expect(figures()).toEqual(["Agent 3", "Agent 2"]);
  });

  it("answers a question from its card", async () => {
    seed([]);
    seedJobs([asking()]);
    render(<FrontDesk />);
    const card = within(
      screen.getByRole("button", { name: /asks you/ }).parentElement!,
    );
    expect(card.getByText("Fix the code or the test?")).toBeInTheDocument();
    expect(card.queryByRole("button", { name: /^Open/ })).toBeNull();
    await userEvent.click(card.getByRole("button", { name: /Fix the code/ }));
    expect(answer).toHaveBeenCalledWith("job-1", "q-1", "Fix the code");
  });

  it("shows a result's status line with Open, and opens from either", async () => {
    seed([]);
    seedJobs([ready()]);
    render(<FrontDesk />);
    const card = within(
      screen.getByRole("button", { name: /has a result/ }).parentElement!,
    );
    expect(card.getByText("Pushed, checks are green")).toBeInTheDocument();
    await userEvent.click(
      card.getByRole("button", { name: "Open Fix the sample export" }),
    );
    expect(useFloorStore.getState().jobId).toBe("job-1");

    act(() => useFloorStore.getState().closeJob());
    await userEvent.click(screen.getByRole("button", { name: /has a result/ }));
    expect(useFloorStore.getState().jobId).toBe("job-1");
  });

  it("opens a figure with the keyboard and tabs into its card", async () => {
    const user = userEvent.setup();
    seed([]);
    seedJobs([ready()]);
    render(<FrontDesk />);
    const fig = screen.getByRole("button", { name: /has a result/ });
    fig.focus();
    await user.keyboard("{Enter}");
    expect(useFloorStore.getState().jobId).toBe("job-1");
    await user.tab();
    expect(
      screen.getByRole("button", { name: "Open Fix the sample export" }),
    ).toHaveFocus();
  });

  it("keeps the keyboard at the desk when the answered figure leaves", async () => {
    seed([]);
    seedJobs([asking()]);
    render(<FrontDesk />);
    const fig = screen.getByRole("button", { name: /asks you/ });
    const desk = queue().parentElement!;
    act(() => fig.focus());
    await act(async () => seedJobs([job()]));
    expect(desk).toHaveFocus();
  });

  it("names a colleague under their figure and in the card", () => {
    seed([]);
    seedJobs([asking({ origin: colleague })]);
    render(<FrontDesk />);
    const fig = screen.getByRole("button", {
      name: "Fix the sample export: asks you, for Sanne",
    });
    expect(within(fig).getByText("Sanne")).toBeInTheDocument();
    expect(screen.getByText(/^For Sanne/)).toBeInTheDocument();
  });

  it("rings the agent's desk, if the job has one", () => {
    seed([]);
    seedJobs([
      ready({ id: "a", title: "A", agent: { name: "Ada", processId: "p-9" } }),
      ready({ id: "b", title: "B" }),
    ]);
    render(<FrontDesk />);
    fireEvent.mouseEnter(
      screen.getByRole("button", { name: /^A:/ }).parentElement!,
    );
    expect(useFloorStore.getState().hoverDesk).toBe("p-9");
    fireEvent.mouseLeave(
      screen.getByRole("button", { name: /^A:/ }).parentElement!,
    );
    fireEvent.mouseEnter(
      screen.getByRole("button", { name: /^B:/ }).parentElement!,
    );
    expect(useFloorStore.getState().hoverDesk).toBeNull();
  });

  it("says how many jobs need you", () => {
    seed([]);
    seedJobs([asking()]);
    render(<FrontDesk />);
    expect(screen.getByText("1 job needs you")).toBeInTheDocument();
    act(() => seedJobs([asking(), ready({ id: "r" })]));
    expect(screen.getByText("2 jobs need you")).toBeInTheDocument();
    act(() => seedJobs([job()]));
    expect(screen.getByText("Idle")).toBeInTheDocument();
  });

  it("announces a new question once, and keeps the announcer mounted before it", () => {
    seed([]);
    seedJobs([job()]);
    render(<FrontDesk />);
    const said = () =>
      screen
        .queryAllByRole("status")
        .filter((el) => el.textContent?.includes("asks:"));
    expect(screen.getAllByRole("status")).toHaveLength(1);
    expect(said()).toHaveLength(0);
    act(() => seedJobs([asking()]));
    expect(said()).toHaveLength(1);
  });
});
