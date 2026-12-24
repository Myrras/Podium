import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(() => Promise.resolve(null)),
}));
vi.mock("../../lib/floor/camera", () => ({ showAgent: vi.fn() }));
// The avatars only read a bot variant from the rooms.
vi.mock("../../lib/floor/rooms", () => ({
  useRooms: () => [],
  roomOf: () => null,
}));

import type { ResponseItem } from "../../ipc/types";
import { useAssistantStore } from "../../state/assistantStore";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { asking, job } from "../jobs/testJobs";
import { FrontDesk } from "./FrontDesk";
import { FrontDeskPopovers } from "./FrontDeskPopovers";

const initialAssistant = useAssistantStore.getState();
const initialJobs = useJobStore.getState();

const question: ResponseItem = {
  id: "r-1",
  kind: "needsYou",
  text: "Which branch should the retry fix go on?",
  project: "Harbor",
  agent: "Agent 1",
  agentColor: "#3e63dd",
  todo: null,
  source: null,
  processId: "proc-1",
  todoId: null,
  createdAt: "2026-01-01T10:00:00Z",
  key: "agent:proc-1",
  fingerprint: "",
  state: "open",
  reason: "question",
  sender: null,
  label: "Agent 1 · Harbor",
};

function renderDesk() {
  const { toggleDesk } = useFloorStore.getState();
  return render(
    <>
      <FrontDesk
        onOpenChat={() => toggleDesk("chat")}
        onOpenList={() => toggleDesk("list")}
      />
      <FrontDeskPopovers />
    </>,
  );
}

function seedJobs(list: ReturnType<typeof job>[]) {
  useJobStore.setState(
    {
      ...initialJobs,
      jobs: Object.fromEntries(list.map((j) => [j.id, j])),
      order: list.map((j) => j.id),
    },
    true,
  );
}

beforeEach(() => {
  seedJobs([]);
  useFloorStore.getState().reset();
  useAssistantStore.setState(
    {
      ...initialAssistant,
      enabled: true,
      responses: [1, 2, 3, 4, 5, 6, 7].map((n) => ({
        ...question,
        id: `r-${n}`,
        key: `agent:proc-${n}`,
        processId: `proc-${n}`,
      })),
      // Mount-time loads of the chat: no backend here.
      loadAutonomy: vi.fn(() => Promise.resolve()),
      hydrate: vi.fn(() => Promise.resolve()),
      loadResponses: vi.fn(() => Promise.resolve()),
    },
    true,
  );
});

const chat = () => screen.queryByLabelText("Message the assistant");
const list = () => screen.queryByRole("region", { name: "Responses" });

describe("FrontDeskPopovers", () => {
  it("opens the overview list from +N", async () => {
    const user = userEvent.setup();
    renderDesk();
    await user.click(screen.getByRole("button", { name: "Show all 7" }));
    expect(list()).toBeInTheDocument();
    expect(screen.getByText("What needs you")).toBeInTheDocument();
    expect(chat()).toBeNull();
    // Text selected in the list is not assistant context (lib/selection.ts).
    expect(list()!.closest("[data-assistant-pane]")).not.toBeNull();
  });

  it("lists the jobs that need you above the responses, with their answers", async () => {
    const user = userEvent.setup();
    seedJobs([asking({ title: "Fix the sample export" })]);
    renderDesk();
    await user.click(screen.getByRole("button", { name: "Show all 8" }));
    const jobs = within(
      screen.getByRole("list", { name: "Jobs that need you" }),
    );
    expect(jobs.getByRole("button", { name: /Fix the code/ })).toBeVisible();
    expect(list()).toBeInTheDocument();
    await user.click(
      jobs.getByRole("button", { name: "Open Fix the sample export" }),
    );
    expect(useFloorStore.getState().jobId).toBe("job-1");
    expect(useFloorStore.getState().deskPopover).toBeNull();
  });

  it("leaves the empty responses list out below jobs", async () => {
    const user = userEvent.setup();
    useAssistantStore.setState({ responses: [] });
    seedJobs(
      [1, 2, 3, 4, 5, 6, 7].map((n) => job({ id: `j${n}`, state: "ready" })),
    );
    renderDesk();
    await user.click(screen.getByRole("button", { name: "Show all 7" }));
    expect(
      screen.getByRole("list", { name: "Jobs that need you" }),
    ).toBeInTheDocument();
    expect(list()).toBeNull();
  });

  it("leaves the items of agents that have a job out of the list", async () => {
    const user = userEvent.setup();
    const [first, ...rest] = useAssistantStore.getState().responses;
    useAssistantStore.setState({
      responses: [{ ...first, text: "The job already says this" }, ...rest],
    });
    seedJobs([asking({ agent: { name: "Ada", processId: "proc-1" } })]);
    renderDesk();
    // One job and the six other items.
    await user.click(screen.getByRole("button", { name: "Show all 7" }));
    expect(within(list()!).queryByText("The job already says this")).toBeNull();
    expect(within(list()!).getAllByText(question.text).length).toBeGreaterThan(
      0,
    );
  });

  it("leaves the responses list out when jobs cover all of it", async () => {
    const user = userEvent.setup();
    seedJobs(
      [1, 2, 3, 4, 5, 6, 7].map((n) =>
        job({
          id: `j${n}`,
          state: "ready",
          agent: { name: "Ada", processId: `proc-${n}` },
        }),
      ),
    );
    renderDesk();
    await user.click(screen.getByRole("button", { name: "Show all 7" }));
    expect(
      screen.getByRole("list", { name: "Jobs that need you" }),
    ).toBeInTheDocument();
    expect(list()).toBeNull();
  });

  it("opens the tray from its button and closes it again", async () => {
    const user = userEvent.setup();
    seedJobs([job({ state: "done" })]);
    renderDesk();
    const tray = screen.getByRole("button", { name: "Finished jobs: 1" });
    await user.click(tray);
    expect(screen.getByRole("heading")).toHaveTextContent("Finished jobs");
    expect(screen.getByRole("button", { name: /^Reopen/ })).toBeInTheDocument();
    await user.click(tray);
    expect(screen.queryByRole("heading")).toBeNull();
  });

  it("opens the chat from the bot, with the bot's state line and controls", async () => {
    const user = userEvent.setup();
    renderDesk();
    await user.click(screen.getByRole("button", { name: "Open chat" }));
    expect(chat()).toBeInTheDocument();
    expect(screen.getByRole("heading")).toHaveTextContent("AssistantIdle");
    expect(screen.getByLabelText("Autonomy")).toBeInTheDocument();
    expect(screen.getByLabelText("Assistant memory")).toBeInTheDocument();
    expect(list()).toBeNull();
  });

  it("keeps one popover open at a time", async () => {
    const user = userEvent.setup();
    renderDesk();
    await user.click(screen.getByRole("button", { name: "Open chat" }));
    await user.click(screen.getByRole("button", { name: "Show all 7" }));
    expect(list()).toBeInTheDocument();
    expect(chat()).not.toBeVisible();

    // A fixture popover replaces the desk's.
    act(() =>
      useFloorStore
        .getState()
        .openPopover({ projectId: "proj-1", kind: "todos", itemId: null }),
    );
    expect(list()).toBeNull();
  });

  it("closes on Esc only with focus inside", async () => {
    const user = userEvent.setup();
    renderDesk();
    const bot = screen.getByRole("button", { name: "Open chat" });
    await user.click(bot);

    fireEvent.keyDown(screen.getByRole("button", { name: "Show all 7" }), {
      key: "Escape",
    });
    expect(chat()).toBeInTheDocument();

    fireEvent.keyDown(chat()!, { key: "Escape" });
    expect(chat()).not.toBeVisible();
    expect(useFloorStore.getState().deskPopover).toBeNull();
  });

  it("keeps the chat mounted while closed, hidden and inert, so reopening is instant", async () => {
    const user = userEvent.setup();
    renderDesk();
    const bot = screen.getByRole("button", { name: "Open chat" });
    await user.click(bot);
    const input = chat();
    expect(input).toBeVisible();

    fireEvent.keyDown(input!, { key: "Escape" });
    const popover = input!.closest<HTMLElement>('[role="group"]')!;
    expect(popover).not.toBeVisible();
    expect(popover).toHaveAttribute("inert");

    // The hidden chat's outside-click handler is off: a click in the list keeps it open.
    await user.click(screen.getByRole("button", { name: "Show all 7" }));
    fireEvent.mouseDown(list()!);
    expect(useFloorStore.getState().deskPopover).toBe("list");

    await user.click(bot);
    expect(chat()).toBe(input);
    expect(chat()).toBeVisible();
    expect(popover).not.toHaveAttribute("inert");
    // Mounted once: the chat's loads ran on the first open only.
    expect(useAssistantStore.getState().loadResponses).toHaveBeenCalledTimes(1);
    expect(useAssistantStore.getState().loadAutonomy).toHaveBeenCalledTimes(1);
  });

  it("takes over a handed-over draft in the chat", () => {
    renderDesk();
    act(() => {
      useAssistantStore.getState().setDraft("Start an agent in Harbor on ");
      useFloorStore.getState().openDesk("chat");
    });
    expect(chat()).toHaveValue("Start an agent in Harbor on ");
  });
});
