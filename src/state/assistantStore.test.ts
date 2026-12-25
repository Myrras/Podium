import { beforeEach, describe, expect, it, vi } from "vitest";

const SCOPE = vi.hoisted(() => ({
  slackChannels: [],
  slackPeople: [],
  teams: [],
}));

// Mock the IPC command layer so the store talks to a fixture, not Tauri.
vi.mock("../ipc/commands", () => ({
  assistantNotificationsGet: vi.fn(() => Promise.resolve(true)),
  assistantNotificationsSet: vi.fn((enabled: boolean) =>
    Promise.resolve(enabled),
  ),
  assistantPollingGet: vi.fn(() =>
    Promise.resolve({
      intervalMinutes: 10,
      scope: SCOPE,
    }),
  ),
  assistantPollingSet: vi.fn((intervalMinutes: number, scope: unknown) =>
    Promise.resolve({ intervalMinutes, scope }),
  ),
  assistantEnabledSet: vi.fn((enabled: boolean) => Promise.resolve(enabled)),
  assistantSubagentsList: vi.fn(() => Promise.resolve([])),
  toIpcError: (e: unknown) => {
    if (typeof e === "object" && e !== null && "kind" in e && "message" in e) {
      return e as { kind: string; message: string };
    }
    return { kind: "unknown", message: String(e) };
  },
}));

import {
  assistantEnabledSet,
  assistantPollingGet,
  assistantPollingSet,
  assistantNotificationsGet,
  assistantNotificationsSet,
  assistantSubagentsList,
} from "../ipc/commands";
import type { ProcessInfo, SubagentInfo } from "../ipc/types";

const notifyAssistant = vi.fn();
vi.mock("../lib/notify", () => ({
  notifyAssistant: (title: string, body: string) =>
    notifyAssistant(title, body),
}));

import { useLayoutStore } from "./layoutStore";
import { useProcessStore } from "./processStore";
import { useToastStore } from "./toastStore";
import { resetAnnounced, useAssistantStore } from "./assistantStore";

/** The details of the toasts on screen. */
const toasts = () => useToastStore.getState().toasts.map((t) => t.detail);

beforeEach(() => {
  vi.clearAllMocks();
  resetAnnounced();
  useToastStore.setState({ toasts: [] });
  useAssistantStore.setState({
    enabled: true,
    desktopNotifications: true,
    polling: { intervalMinutes: 10, scope: SCOPE },
  });
});

describe("assistantStore", () => {
  it("mirrors the Slack/Teams sweep from sweeping events", () => {
    useAssistantStore.setState({ sweeping: false });
    useAssistantStore.getState().apply({ type: "sweeping", active: true });
    expect(useAssistantStore.getState().sweeping).toBe(true);
    useAssistantStore.getState().apply({ type: "sweeping", active: false });
    expect(useAssistantStore.getState().sweeping).toBe(false);
  });

  it("tells once that messages are not being checked", () => {
    const failed = { type: "sweepFailed", text: "Slack is not connected." };
    useAssistantStore.getState().apply(failed as never);
    expect(notifyAssistant).toHaveBeenCalledWith(
      "Messages are not being checked",
      "Slack is not connected.",
    );
    expect(toasts()).toEqual([]);

    // With desktop notifications off it is still said, in the window.
    useAssistantStore.setState({ desktopNotifications: false });
    useAssistantStore.getState().apply(failed as never);
    expect(notifyAssistant).toHaveBeenCalledOnce();
    expect(toasts()).toEqual(["Slack is not connected."]);
  });

  describe("an agent without a job that finished", () => {
    const finished = (processId = "a-1") =>
      useAssistantStore.getState().apply({
        type: "agentFinished",
        processId,
        text: "The export writes CSV.",
      });

    it("is told by its name, once for a to-do and a result right after it", () => {
      useProcessStore.setState({
        processes: [{ id: "a-1", name: "Export" } as ProcessInfo],
      });
      finished();
      finished();
      expect(notifyAssistant).toHaveBeenCalledOnce();
      expect(notifyAssistant).toHaveBeenCalledWith(
        "Export has finished",
        "The export writes CSV.",
      );
      finished("a-2");
      expect(notifyAssistant).toHaveBeenLastCalledWith(
        "An agent has finished",
        "The export writes CSV.",
      );
    });

    it("is not told while desktop notifications are off", () => {
      useAssistantStore.setState({ desktopNotifications: false });
      finished();
      expect(notifyAssistant).not.toHaveBeenCalled();
    });
  });

  it("mirrors the notification setting and rolls back a failed save", async () => {
    await useAssistantStore.getState().loadDesktopNotifications();
    expect(assistantNotificationsGet).toHaveBeenCalled();
    expect(useAssistantStore.getState().desktopNotifications).toBe(true);

    await useAssistantStore.getState().setDesktopNotifications(false);
    expect(assistantNotificationsSet).toHaveBeenCalledWith(false);
    expect(useAssistantStore.getState().desktopNotifications).toBe(false);

    vi.mocked(assistantNotificationsSet).mockRejectedValueOnce({
      kind: "io",
      message: "disk is full",
    });
    await useAssistantStore.getState().setDesktopNotifications(true);
    expect(useAssistantStore.getState().desktopNotifications).toBe(false);
    expect(toasts()).toEqual(["disk is full"]);
  });

  it("loads the polling settings and rolls back a failed save", async () => {
    const scope = SCOPE;
    await useAssistantStore.getState().loadPolling();
    expect(assistantPollingGet).toHaveBeenCalled();
    expect(useAssistantStore.getState().polling).toEqual({
      intervalMinutes: 10,
      scope,
    });

    await useAssistantStore
      .getState()
      .setPolling({ intervalMinutes: 30, scope });
    expect(assistantPollingSet).toHaveBeenCalledWith(30, scope);
    expect(useAssistantStore.getState().polling).toEqual({
      intervalMinutes: 30,
      scope,
    });

    vi.mocked(assistantPollingSet).mockRejectedValueOnce({
      kind: "io",
      message: "disk is full",
    });
    await useAssistantStore
      .getState()
      .setPolling({ intervalMinutes: 0, scope });
    // Rolled back to what the backend last confirmed.
    expect(useAssistantStore.getState().polling).toEqual({
      intervalMinutes: 30,
      scope,
    });
    expect(toasts()).toEqual(["disk is full"]);
  });

  it("saves no polling settings before the stored ones were read", async () => {
    useAssistantStore.setState({ polling: null, pollingError: null });
    vi.mocked(assistantPollingGet).mockRejectedValueOnce({
      kind: "io",
      message: "not now",
    });
    await useAssistantStore.getState().loadPolling();
    expect(useAssistantStore.getState().pollingError).toBe("not now");

    await useAssistantStore
      .getState()
      .setPolling({ intervalMinutes: 30, scope: SCOPE });
    expect(assistantPollingSet).not.toHaveBeenCalled();
    expect(useAssistantStore.getState().polling).toBeNull();

    await useAssistantStore.getState().loadPolling();
    expect(useAssistantStore.getState().pollingError).toBeNull();
    expect(useAssistantStore.getState().polling?.intervalMinutes).toBe(10);
  });

  it("rolls the on/off switch back when saving fails", async () => {
    vi.mocked(assistantEnabledSet).mockRejectedValueOnce({
      kind: "io",
      message: "disk is full",
    });
    await useAssistantStore.getState().setEnabled(false);
    expect(useAssistantStore.getState().enabled).toBe(true);
    expect(toasts()).toEqual(["disk is full"]);

    await useAssistantStore.getState().setEnabled(false);
    expect(useAssistantStore.getState().enabled).toBe(false);
  });
});

function subagent(overrides: Partial<SubagentInfo> = {}): SubagentInfo {
  return {
    id: "sub-1",
    name: "Check open tickets",
    kind: "lookup",
    task: "Check open tickets",
    phase: "running",
    status: { state: "running", pid: 7, since: "2026-01-01T10:00:00Z" },
    createdAt: "2026-01-01T10:00:00Z",
    startedAt: "2026-01-01T10:00:00Z",
    endedAt: null,
    expiresAt: null,
    result: null,
    error: null,
    job: "job-1",
    ...overrides,
  };
}

describe("assistantStore — helpers", () => {
  beforeEach(() => {
    vi.mocked(assistantSubagentsList).mockReset();
    vi.mocked(assistantSubagentsList).mockResolvedValue([]);
    useAssistantStore.setState({ subagents: [] });
    useLayoutStore.setState({ openSubagent: null });
  });

  it("loads the list and mirrors subagentsChanged snapshots", async () => {
    vi.mocked(assistantSubagentsList).mockResolvedValueOnce([subagent()]);
    await useAssistantStore.getState().loadSubagents();
    expect(useAssistantStore.getState().subagents).toEqual([subagent()]);

    const done = subagent({ phase: "done", result: "Two tickets open." });
    useAssistantStore
      .getState()
      .apply({ type: "subagentsChanged", subagents: [done] });
    expect(useAssistantStore.getState().subagents).toEqual([done]);
  });

  it("drops a fetched list when a snapshot landed while it was in flight", async () => {
    let resolve!: (items: SubagentInfo[]) => void;
    vi.mocked(assistantSubagentsList).mockReturnValueOnce(
      new Promise((r) => (resolve = r)),
    );
    const loading = useAssistantStore.getState().loadSubagents();
    const newer = subagent({ id: "sub-2", phase: "queued" });
    useAssistantStore
      .getState()
      .apply({ type: "subagentsChanged", subagents: [newer] });
    resolve([subagent()]);
    await loading;
    expect(useAssistantStore.getState().subagents).toEqual([newer]);
  });

  it("applies a process status to its helper only", () => {
    useAssistantStore.setState({ subagents: [subagent()] });
    const exited = {
      state: "exited" as const,
      code: 0,
      crashed: false,
      stopped: true,
      at: "2026-01-01T10:05:00Z",
    };
    useAssistantStore.getState().applySubagentStatus("other", exited);
    expect(useAssistantStore.getState().subagents[0].status.state).toBe(
      "running",
    );
    useAssistantStore.getState().applySubagentStatus("sub-1", exited);
    expect(useAssistantStore.getState().subagents[0].status).toEqual(exited);
  });

  it("closes the open helper terminal once its row drops off", () => {
    useLayoutStore.setState({ openSubagent: "sub-1" });
    useAssistantStore
      .getState()
      .apply({ type: "subagentsChanged", subagents: [subagent()] });
    expect(useLayoutStore.getState().openSubagent).toBe("sub-1");

    useAssistantStore
      .getState()
      .apply({ type: "subagentsChanged", subagents: [] });
    expect(useLayoutStore.getState().openSubagent).toBeNull();
  });

  it("lets an ended row go at its expiresAt with no snapshot", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-01-01T10:10:00Z"));
      useLayoutStore.setState({ openSubagent: "sub-1" });
      const ended = subagent({
        phase: "done",
        endedAt: "2026-01-01T10:10:00Z",
        expiresAt: "2026-01-01T10:15:00Z",
      });
      const live = subagent({ id: "sub-2" });
      useAssistantStore
        .getState()
        .apply({ type: "subagentsChanged", subagents: [ended, live] });

      vi.advanceTimersByTime(4 * 60 * 1000);
      expect(useAssistantStore.getState().subagents).toHaveLength(2);

      // Nothing else happens: no event, no snapshot.
      vi.advanceTimersByTime(60 * 1000);
      expect(useAssistantStore.getState().subagents).toEqual([live]);
      expect(useLayoutStore.getState().openSubagent).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("prunes only the rows already past their expiresAt", () => {
    const at = Date.parse("2026-01-01T10:15:00Z");
    const gone = subagent({
      id: "a",
      phase: "failed",
      expiresAt: "2026-01-01T10:14:59Z",
    });
    const due = subagent({
      id: "b",
      phase: "done",
      expiresAt: "2026-01-01T10:15:01Z",
    });
    const live = subagent({ id: "c" });
    useAssistantStore.setState({ subagents: [gone, due, live] });
    useAssistantStore.getState().pruneExpiredSubagents(at);
    expect(useAssistantStore.getState().subagents).toEqual([due, live]);
  });
});
