import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  Channel: class {},
}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
vi.mock("../TerminalView", () => ({ TerminalView: () => null }));
vi.mock("../../lib/terminalRegistry", () => ({ focusTerminal: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import type { JobSummary, ThreadEntry } from "../../ipc/jobs";
import { useJobStore } from "../../state/jobStore";
import { JobThread } from "./JobThread";
import { colleague, entry, job, outgoing } from "./testJobs";

const initial = useJobStore.getState();
let thread: ThreadEntry[];
let refuse: boolean;

async function open(over: Partial<JobSummary>) {
  const j = job({ origin: colleague, ...over });
  useJobStore.setState({ jobs: { [j.id]: j }, order: [j.id] });
  render(<JobThread id="job-1" />);
  await act(async () => {});
}

const button = (name: string) => screen.getByRole("button", { name });
const calls = (command: string) =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([c]) => c === command)
    .map(([, args]) => args);

describe("JobOutgoing", () => {
  beforeEach(() => {
    useJobStore.setState(initial, true);
    thread = [];
    refuse = false;
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "job_get") return Promise.resolve({ ...job(), thread });
      if (refuse) return Promise.reject({ kind: "x", message: "no" });
      return Promise.resolve(null);
    });
  });

  it("shows a draft word for word and sends it as it is", async () => {
    await open({ state: "ready", outgoing: [outgoing()] });
    const draft = screen.getByRole("group", { name: "Draft for Sanne" });
    expect(draft).toHaveTextContent("It works again. - *really*");
    expect(draft).toHaveTextContent("your AI assistant wrote it");
    expect(draft).toHaveTextContent("direct message · conversation D012ABCDEF");
    await userEvent.click(button("Send to Sanne"));
    expect(calls("job_outgoing_send")).toEqual([
      { id: "job-1", outgoingId: "o-1", text: "It works again.\n- *really*" },
    ]);
  });

  it("sends the user's own words and keeps them when that is refused", async () => {
    await open({ outgoing: [outgoing({ text: "Yes" })] });
    await userEvent.click(button("Edit"));
    const field = () =>
      screen.getByRole("textbox", { name: "Message to Sanne" });
    expect(field()).toHaveValue("Yes");
    await userEvent.type(field(), ", @here");
    refuse = true;
    await userEvent.click(button("Send to Sanne"));
    expect(field()).toHaveValue("Yes, @here");
    expect(calls("job_outgoing_send")).toEqual([
      { id: "job-1", outgoingId: "o-1", text: "Yes, @here" },
    ]);
    await userEvent.click(button("Undo changes"));
    expect(screen.getByText("Yes")).toBeInTheDocument();
  });

  it("shows all of the text once it is edited", async () => {
    vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(90);
    await open({ outgoing: [outgoing()] });
    await userEvent.click(button("Edit"));
    expect(screen.getByLabelText("Message to Sanne")).toHaveStyle({
      height: "90px",
    });
  });

  it("can be left unsent", async () => {
    await open({ outgoing: [outgoing()] });
    await userEvent.click(button("Don't send"));
    expect(calls("job_outgoing_settle")).toEqual([
      { id: "job-1", outgoingId: "o-1" },
    ]);
  });

  it("says why it was not sent, with another try and a copy", async () => {
    const writeText = vi.fn(() => Promise.resolve());
    const user = userEvent.setup();
    vi.spyOn(navigator.clipboard, "writeText").mockImplementation(writeText);
    const why = "Claude has no tool that can send in Slack.";
    await open({ outgoing: [outgoing({ text: "Yes", state: "failed", why })] });
    expect(screen.getByText(why)).toBeInTheDocument();
    await user.click(button("Copy"));
    expect(writeText).toHaveBeenCalledWith("Yes");
    await user.click(button("Try again"));
    expect(calls("job_outgoing_send")).toHaveLength(1);
  });

  it("only offers a copy when there is nowhere to send it", async () => {
    const conversation = "C012ABCDEF";
    await open({
      origin: {
        ...colleague,
        conversation,
        thread: conversation,
      } as JobSummary["origin"],
      outgoing: [outgoing({ text: "Yes" })],
    });
    const draft = screen.getByRole("group", { name: "Draft for Sanne" });
    const names = within(draft).getAllByRole("button");
    expect(names.map((b) => b.textContent)).toEqual(["Copy", "Don't send"]);
    expect(draft).toHaveTextContent("Podium can't reach this conversation");
  });

  it("asks to look first when it may have gone out", async () => {
    await open({ outgoing: [outgoing({ state: "unknown" })] });
    expect(screen.getByText(/Check it in Slack/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(button("Send again")).toBeInTheDocument();
    await userEvent.click(button("It was sent"));
    expect(calls("job_outgoing_settle")).toHaveLength(1);
  });

  it.each(["sending", "posting", "sent"] as const)(
    "has no buttons while or after it is %s",
    async (state) => {
      await open({ outgoing: [outgoing({ state })] });
      const name = state === "sent" ? "Sent to Sanne" : "Sending to Sanne…";
      const group = screen.getByRole("group", { name });
      expect(group.querySelector("button")).toBeNull();
    },
  );

  it("shows a question for the colleague once, and what was sent in its place", async () => {
    thread = [
      entry("e-1", "agent", "Which page?"),
      { ...entry("e-2", "colleague", "Page two"), at: "2024-04-03T13:00:00Z" },
    ];
    const ask = outgoing({ kind: "question", question: "q-1", entry: "e-1" });
    const question = {
      id: "q-1",
      text: "Which page?",
      options: [],
      to: "colleague" as const,
    };
    await open({
      question,
      outgoing: [{ ...ask, text: "Which page?", state: "sent" }],
    });
    expect(screen.getAllByText("Which page?")).toHaveLength(1);
    expect(screen.getByText("Waiting for Sanne")).toBeInTheDocument();
    const log = screen.getByRole("region", { name: "Messages" });
    expect(log.textContent).toMatch(/Which page\?.*Page two/);
  });

  it("needs the user while a question waits for their send", async () => {
    const question = {
      id: "q-1",
      text: "Which page?",
      options: [],
      to: "colleague" as const,
    };
    const ask = outgoing({ kind: "question", question: "q-1" });
    await open({ question, outgoing: [ask] });
    expect(screen.getByText("Needs you")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(
      "a message to Sanne waits for you",
    );
  });
});
