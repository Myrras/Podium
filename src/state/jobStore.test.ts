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

import * as ipc from "../ipc/jobs";
import type { Job, JobSummary, ThreadEntry } from "../ipc/jobs";
import { useJobStore } from "./jobStore";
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
  useJobStore.setState({ jobs: {}, order: [], threads: {} });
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
});
