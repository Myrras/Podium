import { beforeEach, describe, expect, it, vi } from "vitest";

// Mock the IPC layer so the store talks to fixtures, not Tauri.
vi.mock("../ipc/jobs", () => ({
  jobsList: vi.fn(),
  jobGet: vi.fn(),
  jobCreate: vi.fn(),
  jobSend: vi.fn(),
  jobAnswer: vi.fn(),
  jobSeen: vi.fn(),
  jobReopen: vi.fn(),
}));

const notifyAssistant = vi.hoisted(() => vi.fn());
vi.mock("../lib/notify", () => ({
  notifyAssistant,
  notifyAgentWaiting: vi.fn(),
}));

vi.mock("../lib/terminalRegistry", () => ({ readViewportText: vi.fn() }));

import * as ipc from "../ipc/jobs";
import type { Job, JobSummary, ThreadEntry } from "../ipc/jobs";
import { useAssistantStore } from "./assistantStore";
import { useJobStore, watchJob } from "./jobStore";
import { useProcessStore } from "./processStore";
import { useToastStore } from "./toastStore";

const mocked = vi.mocked(ipc);

function job(id: string, over: Partial<JobSummary> = {}): JobSummary {
  return {
    id,
    title: `Job ${id}`,
    state: "working",
    origin: { type: "you" },
    statusLine: "",
    attachments: [],
    linked: [],
    seen: false,
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z",
    ...over,
  };
}

function entry(id: string): ThreadEntry {
  return { id, at: "2026-01-01T00:00:00Z", from: "agent", text: `text ${id}` };
}

const store = () => useJobStore.getState();
const toasts = () => useToastStore.getState().toasts.map((t) => t.message);

beforeEach(() => {
  vi.resetAllMocks();
  useJobStore.setState({
    jobs: {},
    order: [],
    threads: {},
    loaded: false,
    asked: new Set(),
  });
  useToastStore.setState({ toasts: [] });
});

describe("jobStore", () => {
  it("loads the list in the backend's order", async () => {
    mocked.jobsList.mockResolvedValue([job("b"), job("a")]);
    await store().load();
    expect(store().order).toEqual(["b", "a"]);
    expect(store().jobs["a"]?.title).toBe("Job a");
  });

  it("lets a snapshot that lands during load win", async () => {
    let answer: (jobs: JobSummary[]) => void = () => undefined;
    mocked.jobsList.mockReturnValue(new Promise((r) => (answer = r)));
    const loading = store().load();
    store().applyJobs([job("a", { state: "ready" })]);
    answer([job("a"), job("stale")]);
    await loading;
    expect(store().order).toEqual(["a"]);
    expect(store().jobs["a"]?.state).toBe("ready");
  });

  it("appends entries to loaded threads only, once each", async () => {
    store().applyEntry("a", entry("1"));
    expect(store().threads).toEqual({});

    mocked.jobGet.mockResolvedValue({ ...job("a"), thread: [entry("1")] });
    await store().loadThread("a");
    store().applyEntry("a", entry("1"));
    store().applyEntry("a", entry("2"));
    expect(store().threads["a"]).toEqual([entry("1"), entry("2")]);

    store().applyJobs([job("b")]);
    expect(store().threads).toEqual({});
  });

  it("reads a thread again when an entry lands while it loads", async () => {
    let answer: (job: Job) => void = () => undefined;
    mocked.jobGet
      .mockReturnValueOnce(new Promise((r) => (answer = r)))
      .mockResolvedValueOnce({
        ...job("a"),
        thread: [entry("1"), entry("2")],
      });
    const loading = store().loadThread("a");
    store().applyEntry("a", entry("2"));
    answer({ ...job("a"), thread: [entry("1")] });
    await loading;
    expect(store().threads["a"]).toEqual([entry("1"), entry("2")]);
  });

  it("keeps the latest answer when two loads cross", async () => {
    const answers: ((jobs: JobSummary[]) => void)[] = [];
    mocked.jobsList.mockImplementation(
      () => new Promise((r) => answers.push(r)),
    );
    const threads: ((job: Job) => void)[] = [];
    mocked.jobGet.mockImplementation(() => new Promise((r) => threads.push(r)));
    const loading = [
      store().load(),
      store().load(),
      store().loadThread("a"),
      store().loadThread("a"),
    ];
    answers[1]!([job("a", { state: "ready" })]);
    threads[1]!({ ...job("a"), thread: [entry("1"), entry("2")] });
    await Promise.all([loading[1], loading[3]]);
    answers[0]!([job("a")]);
    threads[0]!({ ...job("a"), thread: [entry("1")] });
    await Promise.all(loading);
    expect(store().jobs["a"]?.state).toBe("ready");
    expect(store().threads["a"]).toEqual([entry("1"), entry("2")]);
  });

  it("creates a job without overwriting a newer snapshot of it", async () => {
    mocked.jobCreate.mockImplementation(() => {
      store().applyJobs([job("a", { state: "working" })]);
      return Promise.resolve(job("a", { state: "starting" }));
    });
    expect(await store().create("Fix the footer", "p1")).toBe("a");
    expect(mocked.jobCreate).toHaveBeenCalledWith(
      "Fix the footer",
      "p1",
      undefined,
    );
    expect(store().order).toEqual(["a"]);
    expect(store().jobs["a"]?.state).toBe("working");

    // The answer beat the event: the job is there anyway.
    mocked.jobCreate.mockReset().mockResolvedValue(job("b"));
    expect(await store().create("Another")).toBe("b");
    expect(store().order).toEqual(["b", "a"]);
  });

  it("passes the user's actions on", async () => {
    expect(await store().send("a", "go on")).toBe(true);
    expect(await store().answer("a", "q1", "Yes")).toBe(true);
    await store().seen("a");
    await store().reopen("a");
    expect(mocked.jobSend).toHaveBeenCalledWith("a", "go on");
    expect(mocked.jobAnswer).toHaveBeenCalledWith("a", "q1", "Yes");
    expect(mocked.jobSeen).toHaveBeenCalledWith("a");
    expect(mocked.jobReopen).toHaveBeenCalledWith("a");
    expect(toasts()).toEqual([]);
  });

  it("reports a refusal", async () => {
    const refusal = { kind: "invalidInput", message: "already answered" };
    mocked.jobAnswer.mockRejectedValue(refusal);
    mocked.jobCreate.mockRejectedValue(refusal);
    expect(await store().answer("a", "q1", "Yes")).toBe(false);
    expect(await store().create(" ")).toBeNull();
    expect(toasts()).toEqual([
      "Could not send the answer",
      "Could not start the job",
    ]);
  });

  describe("desktop notifications", () => {
    const asks: Partial<JobSummary> = {
      state: "needsYou",
      question: { id: "q", text: "Which one?", options: [], to: "you" },
    };
    const focus = (on: boolean) =>
      vi.spyOn(document, "hasFocus").mockReturnValue(on);
    const pings = () => notifyAssistant.mock.calls;

    beforeEach(() => {
      focus(false);
      useAssistantStore.setState({ desktopNotifications: true });
      store().applyJobs([job("a"), job("b")]);
    });

    it("tells once that a job needs the user or has its result", () => {
      store().applyJobs([job("a", asks), job("b")]);
      store().applyJobs([job("a", asks), job("b", { state: "ready" })]);
      store().applyJobs([job("a", asks), job("b", { state: "done" })]);
      expect(pings()).toEqual([
        ["Needs you", "Job a: Which one?", true],
        ["Result ready", "Job b", true],
      ]);
    });

    it("tells what an agent proposes", () => {
      const routineDraft = {
        id: "d",
        action: "off" as const,
        routine: { id: "r", name: "Shop" },
      };
      const proposes = { state: "needsYou" as const, routineDraft };
      store().applyJobs([job("a", proposes), job("b")]);
      expect(pings()).toEqual([
        ["Needs you", "Job a: Switch off the routine “Shop”?", true],
      ]);
    });

    it("tells once that a question for a colleague waits to be sent", () => {
      const out = {
        id: "o",
        kind: "question" as const,
        text: "Which page?",
        state: "draft" as const,
        at: "2026-01-01T00:00:00Z",
      };
      store().applyJobs([job("a", { outgoing: [out] }), job("b")]);
      store().applyJobs([
        job("a", { outgoing: [{ ...out, state: "failed" }] }),
        job("b"),
      ]);
      const answer = { ...out, id: "p", kind: "answer" as const, text: "Yes" };
      store().applyJobs([
        job("a"),
        job("b", { state: "ready", outgoing: [answer] }),
      ]);
      expect(pings()).toEqual([
        ["Needs you", "Job a: Which page?", true],
        ["Needs you", "Job b: Yes", true],
      ]);
    });

    it("tells once about a job it first hears of after missed events", async () => {
      const out = {
        id: "o",
        kind: "answer" as const,
        text: "Yes",
        state: "draft" as const,
        at: "2026-01-01T00:00:00Z",
      };
      const ready = { state: "ready" as const };
      const jobs = [
        job("a"),
        job("b"),
        job("asks", asks),
        job("ready", ready),
        job("sends", { ...ready, outgoing: [out] }),
        job("works"),
        // Seen before the events went missing.
        job("asks-seen", { ...asks, seen: true }),
        job("ready-seen", { ...ready, seen: true }),
        job("sends-seen", { ...ready, outgoing: [out], seen: true }),
      ];
      mocked.jobsList.mockResolvedValue(jobs);
      await store().load();
      await store().load();
      store().applyJobs(jobs);
      const told = [
        ["Needs you", "Job asks: Which one?", true],
        ["Result ready", "Job ready", true],
        ["Needs you", "Job sends: Yes", true],
      ];
      expect(pings()).toEqual(told);

      // The window loads again, and the list comes in as an event or an answer.
      for (const first of [() => store().applyJobs(jobs), store().load]) {
        useJobStore.setState({ jobs: {}, order: [], loaded: false });
        await first();
      }
      expect(pings()).toEqual(told);
    });

    const question = (id: string, text = "Which one?") => ({
      state: "needsYou" as const,
      question: { id, text, options: [], to: "you" as const },
    });

    it("only toasts in front of the window, and tells that once", () => {
      focus(true);
      const out = {
        id: "o",
        kind: "answer" as const,
        text: "Yes",
        state: "draft" as const,
        at: "2026-01-01T00:00:00Z",
      };
      store().applyJobs([job("a", asks), job("b", { state: "ready" })]);
      store().applyJobs([
        job("a", asks),
        job("b", { state: "ready", outgoing: [out] }),
      ]);
      focus(false);
      store().applyJobs([
        job("a", asks),
        job("b", { state: "ready", outgoing: [out] }),
      ]);
      expect(pings()).toEqual([
        ["Needs you", "Job a: Which one?", false],
        ["Result ready", "Job b", false],
        ["Needs you", "Job b: Yes", false],
      ]);
    });

    it("says nothing in front about the job on screen", () => {
      focus(true);
      const agent = { name: "Ada", processId: "p1" };
      useProcessStore.setState({
        processes: [
          { id: "p1", kind: { kind: "agent", adapterId: "claude-code" } },
        ] as unknown as ReturnType<
          typeof useProcessStore.getState
        >["processes"],
        activeProcessId: "p1",
      });
      const close = watchJob("a");
      store().applyJobs([job("a", asks), job("b", { ...asks, agent })]);
      expect(pings()).toEqual([]);

      // Neither is on screen any more: what comes next is told.
      close();
      useProcessStore.setState({ processes: [], activeProcessId: null });
      store().applyJobs([
        job("a", { state: "ready" }),
        job("b", { state: "ready", agent }),
      ]);
      expect(pings()).toHaveLength(2);
    });

    it("tells what a job that already waits asks anew", () => {
      const routineDraft = {
        id: "d",
        action: "off" as const,
        routine: { id: "r", name: "Shop" },
      };
      store().applyJobs([job("a", question("q1")), job("b")]);
      store().applyJobs([job("a", question("q2", "And now?")), job("b")]);
      store().applyJobs([
        job("a", { state: "needsYou", routineDraft }),
        job("b"),
      ]);
      expect(pings()).toEqual([
        ["Needs you", "Job a: Which one?", true],
        ["Needs you", "Job a: And now?", true],
        ["Needs you", "Job a: Switch off the routine “Shop”?", true],
      ]);
    });

    it("tells nothing about a changed question or one that comes back", () => {
      const routineDraft = {
        id: "d",
        action: "off" as const,
        routine: { id: "r", name: "Shop" },
      };
      const drafts = (name: string) =>
        job("b", {
          state: "needsYou",
          routineDraft: { ...routineDraft, routine: { id: "r", name } },
        });
      store().applyJobs([job("a", question("q1")), drafts("Shop")]);
      store().applyJobs([job("a", question("q1", "Which?")), drafts("Blog")]);
      expect(pings()).toHaveLength(2);

      // Put aside for a colleague's question, and back once that is answered.
      store().applyJobs([job("a", question("held")), drafts("Blog")]);
      expect(pings()).toHaveLength(3);
      store().applyJobs([job("a", question("q1")), drafts("Blog")]);
      // The same after it was off the job for a moment.
      store().applyJobs([job("a"), drafts("Blog")]);
      store().applyJobs([job("a", question("q1")), drafts("Blog")]);
      expect(pings().map(([, body]) => body)).toEqual([
        "Job a: Which one?",
        "Job b: Switch off the routine “Shop”?",
        "Job a: Which one?", // the colleague's, `held`
      ]);
    });

    it("is quiet with the setting off and at startup", () => {
      useAssistantStore.setState({ desktopNotifications: false });
      store().applyJobs([job("a", asks), job("b", asks)]);
      useAssistantStore.setState({ desktopNotifications: true });
      useJobStore.setState({ jobs: {}, order: [], loaded: false });
      store().applyJobs([job("a", asks), job("b", { state: "ready" })]);
      expect(pings()).toEqual([]);
    });
  });
});
