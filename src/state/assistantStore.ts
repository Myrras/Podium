/**
 * The personal assistant's settings and state: whether it is on, how much it
 * may start by itself, the routine check of Slack and Teams, and the helpers
 * (agents on a job without a project). The jobs themselves are in `jobStore`.
 */

import { create } from "zustand";

import {
  assistantAutonomyGet,
  assistantAutonomySet,
  assistantPollingGet,
  assistantPollingSet,
  assistantEnabledGet,
  assistantEnabledSet,
  assistantProactivityGet,
  assistantProactivitySet,
  assistantSubagentStop,
  assistantSubagentsList,
  toIpcError,
} from "../ipc/commands";
import type {
  AssistantEvent,
  AutonomyMode,
  PollingSettings,
  ProcessId,
  ProcessStatus,
  SubagentInfo,
} from "../ipc/types";
import { notifyAssistant } from "../lib/notify";
import { useLayoutStore } from "./layoutStore";
import { useProcessStore } from "./processStore";
import { toastError, toastInfo } from "./toastStore";

/**
 * Bumped on every `subagentsChanged` snapshot, so a `loadSubagents` fetch
 * that started before one can tell its answer is stale.
 */
let subagentsSnapshotGen = 0;

/** The latest `loadSubagents`: only its answer counts. */
let lastSubagentsLoad = 0;

/**
 * The ended helper rows that are past their `expiresAt` at `now`. The
 * backend drops them itself and says so in a snapshot, but that snapshot can
 * come late (a sleeping laptop, a webview held back while its window was
 * hidden), so the store also lets them go on its own.
 */
function expiredSubagents(subagents: SubagentInfo[], now: number): Set<string> {
  return new Set(
    subagents
      .filter((a) => a.expiresAt !== null && Date.parse(a.expiresAt) <= now)
      .map((a) => a.id),
  );
}

/** The one timer for the next row to expire (see `scheduleSubagentExpiry`). */
let subagentExpiryTimer: ReturnType<typeof setTimeout> | null = null;

/** An agent that ticks its to-do off also hands in its result: one alert. */
const SAME_NEWS_MS = 60_000;

/** When each agent was last announced as finished (epoch ms). */
const announced = new Map<ProcessId, number>();

/** Forget who was announced — for tests, which share this module's state. */
export function resetAnnounced(): void {
  announced.clear();
}

/** An agent on no job has finished; the backend keeps quiet about the one in view. */
function agentFinished(id: ProcessId, text: string): void {
  // `proactive` is the "Desktop notifications" setting.
  if (!useAssistantStore.getState().proactive) return;
  const now = Date.now();
  if (now - (announced.get(id) ?? -Infinity) < SAME_NEWS_MS) return;
  announced.set(id, now);
  const agent = useProcessStore.getState().processes.find((p) => p.id === id);
  notifyAssistant(`${agent?.name ?? "An agent"} has finished`, text);
}

const NOT_SAVED = "Setting not saved";

interface AssistantState {
  /** What a new job may start without asking; mirrors the persisted setting. */
  autonomy: AutonomyMode;
  /** Whether desktop notifications are on (Settings → Notifications). */
  proactive: boolean;
  /**
   * The routine check of external sources (Slack/Teams); mirrors the
   * persisted setting. Seeded with the backend's own defaults so the tab
   * shows a sane value before the load round-trip completes.
   */
  polling: PollingSettings;
  /**
   * The helpers, oldest first — mirrors the backend via `subagentsChanged`
   * snapshots, with `process:status` applied in between.
   */
  subagents: SubagentInfo[];
  /**
   * The Slack/Teams sweep is running (`sweeping` events). Not reset when the
   * assistant is switched off: the run still ends with its own event, and
   * the desk shows "off" meanwhile.
   */
  sweeping: boolean;
  /** Load the helpers (on app start). */
  loadSubagents: () => Promise<void>;
  /** Stop (or cancel, while queued) one helper — no confirm, the user's click. */
  stopSubagent: (id: ProcessId) => Promise<void>;
  /** Event applier for `process:status` on a helper's process. */
  applySubagentStatus: (id: ProcessId, status: ProcessStatus) => void;
  /** Drop the ended rows past their `expiresAt` (driven by its own timer). */
  pruneExpiredSubagents: (now?: number) => void;
  /** Load the stored autonomy mode (Settings → Assistant). */
  loadAutonomy: () => Promise<void>;
  /** Change the autonomy mode. */
  setAutonomy: (mode: AutonomyMode) => Promise<void>;
  /** Whether the assistant is switched on; off = nothing comes in by itself. */
  enabled: boolean;
  /** Load the on/off switch (on app start). */
  loadEnabled: () => Promise<void>;
  /** Turn the assistant on or off. */
  setEnabled: (enabled: boolean) => Promise<void>;
  /** Load the stored notification setting. */
  loadProactivity: () => Promise<void>;
  /** Turn desktop notifications on or off. */
  setProactivity: (enabled: boolean) => Promise<void>;
  /** Load the stored polling settings (Settings → Assistant). */
  loadPolling: () => Promise<void>;
  /** Replace the polling settings (interval + per-source toggles) as one. */
  setPolling: (settings: PollingSettings) => Promise<void>;
  /** Apply one `assistant:event`. */
  apply: (event: AssistantEvent) => void;
  /** Text for the job composer to take over (then cleared); `null` = none. */
  draft: string | null;
  setDraft: (text: string | null) => void;
  /** Bumped to ask the job composer for focus (the floor's + button). */
  focusRequest: number;
  requestFocus: () => void;
}

export const useAssistantStore = create<AssistantState>((set, get) => ({
  autonomy: "confirm-destructive",
  proactive: true,
  enabled: true,
  polling: {
    intervalMinutes: 5,
    scope: {
      slackChannels: [],
      slackPeople: [],
      teams: [],
    },
  },
  subagents: [],
  sweeping: false,
  draft: null,
  setDraft: (draft) => set({ draft }),
  focusRequest: 0,
  requestFocus: () => set((s) => ({ focusRequest: s.focusRequest + 1 })),
  loadSubagents: async () => {
    const gen = subagentsSnapshotGen;
    const mine = ++lastSubagentsLoad;
    try {
      const subagents = await assistantSubagentsList();
      // A snapshot that landed while this was in flight is newer.
      if (gen === subagentsSnapshotGen && mine === lastSubagentsLoad)
        set({ subagents });
    } catch {
      // An empty list is a fine fallback; the next snapshot corrects it.
    }
  },
  stopSubagent: async (id) => {
    try {
      // The phase change arrives as a `subagentsChanged` snapshot.
      await assistantSubagentStop(id);
    } catch (e) {
      toastError("Could not stop the agent", toIpcError(e).message);
    }
  },
  applySubagentStatus: (id, status) => {
    if (!get().subagents.some((a) => a.id === id)) return;
    set((s) => ({
      subagents: s.subagents.map((a) => (a.id === id ? { ...a, status } : a)),
    }));
  },
  pruneExpiredSubagents: (now = Date.now()) => {
    const expired = expiredSubagents(get().subagents, now);
    if (expired.size === 0) return;
    // A row that dropped off takes its open terminal with it, as for a
    // snapshot without it.
    const layout = useLayoutStore.getState();
    if (layout.openSubagent !== null && expired.has(layout.openSubagent)) {
      layout.clearOpenSubagent();
    }
    set((s) => ({ subagents: s.subagents.filter((a) => !expired.has(a.id)) }));
  },
  loadAutonomy: async () => {
    try {
      set({ autonomy: await assistantAutonomyGet() });
    } catch {
      // The tab still works on the default; the backend stays the truth.
    }
  },
  setAutonomy: async (mode) => {
    const previous = get().autonomy;
    set({ autonomy: mode });
    try {
      set({ autonomy: await assistantAutonomySet(mode) });
    } catch (e) {
      set({ autonomy: previous });
      toastError(NOT_SAVED, toIpcError(e).message);
    }
  },
  loadEnabled: async () => {
    try {
      set({ enabled: await assistantEnabledGet() });
    } catch {
      // Stay on the default; the backend stays the truth.
    }
  },
  setEnabled: async (enabled) => {
    const previous = get().enabled;
    set({ enabled });
    try {
      set({ enabled: await assistantEnabledSet(enabled) });
    } catch (e) {
      set({ enabled: previous });
      toastError(NOT_SAVED, toIpcError(e).message);
    }
  },
  loadProactivity: async () => {
    try {
      set({ proactive: await assistantProactivityGet() });
    } catch {
      // The tab still works on the default; the backend stays the truth.
    }
  },
  setProactivity: async (enabled) => {
    const previous = get().proactive;
    set({ proactive: enabled });
    try {
      set({ proactive: await assistantProactivitySet(enabled) });
    } catch (e) {
      set({ proactive: previous });
      toastError(NOT_SAVED, toIpcError(e).message);
    }
  },
  loadPolling: async () => {
    try {
      set({ polling: await assistantPollingGet() });
    } catch {
      // The tab still works on the default; the backend stays the truth.
    }
  },
  setPolling: async (settings) => {
    const previous = get().polling;
    set({ polling: settings });
    try {
      set({
        polling: await assistantPollingSet(
          settings.intervalMinutes,
          settings.scope,
        ),
      });
    } catch (e) {
      set({ polling: previous });
      toastError(NOT_SAVED, toIpcError(e).message);
    }
  },
  apply: (event) => {
    switch (event.type) {
      case "subagentsChanged": {
        subagentsSnapshotGen++;
        // A helper whose row dropped off takes its open terminal with it.
        const layout = useLayoutStore.getState();
        if (
          layout.openSubagent !== null &&
          !event.subagents.some((a) => a.id === layout.openSubagent)
        ) {
          layout.clearOpenSubagent();
        }
        return set({ subagents: event.subagents });
      }
      case "sweeping":
        return set({ sweeping: event.active });
      case "sweepFailed": {
        const title = "Messages are not being checked";
        if (get().proactive) notifyAssistant(title, event.text);
        else toastInfo(title, event.text);
        return;
      }
      case "agentFinished":
        return agentFinished(event.processId, event.text);
    }
  },
}));

/**
 * Keep one timer armed for the earliest `expiresAt` in the list, re-armed on
 * every change to it, so an ended row leaves the screen about when the
 * backend drops it — with no other event needed.
 */
function scheduleSubagentExpiry(subagents: SubagentInfo[]) {
  if (subagentExpiryTimer !== null) clearTimeout(subagentExpiryTimer);
  subagentExpiryTimer = null;
  const next = Math.min(
    ...subagents
      .filter((a) => a.expiresAt !== null)
      .map((a) => Date.parse(a.expiresAt as string)),
  );
  if (!Number.isFinite(next)) return;
  subagentExpiryTimer = setTimeout(
    () => useAssistantStore.getState().pruneExpiredSubagents(),
    Math.max(0, next - Date.now()),
  );
}

useAssistantStore.subscribe((state, prev) => {
  if (state.subagents !== prev.subagents) {
    scheduleSubagentExpiry(state.subagents);
  }
});
