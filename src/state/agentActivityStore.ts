/**
 * Centralized process activity: "working" / "waiting" / "idle".
 *
 * A single polling loop (started once from App) derives each running
 * process's state once a second. "Working" comes from the backend
 * (`processActivity`): how long ago the process last printed and how long
 * that burst of output has lasted, read off its scrollback — so it covers
 * every running process, whether or not its terminal was ever opened here.
 * An otherwise quiet screen showing a permission/confirmation prompt means
 * "waiting" (needs the user); everything else is "idle" (done or paused).
 * Computing this in one place — rather than per row/pane — means the state
 * is derived once and the "needs input" alert fires exactly once per
 * transition, no matter how many views show the same process. Every running
 * process is tracked, not just agents: a terminal stalled on a `sudo`
 * password or a `[y/N]` confirmation needs the user exactly as much as an
 * agent does (the UI only surfaces "waiting" for non-agents —
 * "working"/"idle" is noise for a plain shell). The same screen read also
 * yields an agent's background-shell count, so "idle" can be qualified with
 * the work still running behind the prompt.
 *
 * A process can also report its own state (the backend's `state`: an agent's
 * Claude Code status, a terminal's foreground). When it does, that wins over
 * both heuristics below — output timing and the prompt on screen — and
 * "waiting" is the "needs input" episode. One exception: a terminal can only
 * report working or idle, so for a non-agent a reported "working" with an
 * input prompt on screen (`sudo`, `[y/N]`) reads "waiting" and is a prompt
 * episode; a reported "idle" stays idle. Without a report nothing changes.
 *
 * Prompt detection is a frontend heuristic (see `detectInputPrompt`): neither
 * coding-agent CLIs nor ordinary commands emit structured PTY events, so it
 * reads what is drawn on the terminal. Unlike "working", it only covers
 * processes with a registry terminal (otherwise there is no screen to read):
 * opened at least once, or a running terminal or non-reporting agent while
 * Floor mode is mounted (`Floor.tsx`).
 */

import { create } from "zustand";

import type { OutputActivity, ProcessId, ProcessStatus } from "../ipc/types";
import { detectBackgroundShells, detectInputPrompt } from "../lib/agentPrompt";
import {
  processActivity,
  processReportViewing,
  processReportWaiting,
} from "../ipc/commands";
import { notifyAgentWaiting, notifyAssistant } from "../lib/notify";
import { subagentProcess } from "../lib/subagents";
import { readViewportText } from "../lib/terminalRegistry";
import { useAssistantStore } from "./assistantStore";
import { useFloorStore } from "./floorStore";
import { useJobStore } from "./jobStore";
import { useLayoutStore } from "./layoutStore";
import { useProcessStore } from "./processStore";

/** The three states an agent surfaces to the user. */
export type AgentActivity = "working" | "waiting" | "idle";

/** Output younger than this counts as "working". */
const WORKING_WINDOW_MS = 2500;
/**
 * A burst shorter than this is a lone redraw — Claude Code repainting after
 * the pane was fitted, a prompt being drawn — not work. A working agent
 * animates its spinner for as long as it works, so its burst keeps growing.
 */
const MIN_BURST_MS = 300;
/** Poll cadence for the monitor loop. */
const POLL_INTERVAL_MS = 1000;

/** One running process's activity, with what the backend knows beyond it. */
export interface ProcessActivity {
  activity: AgentActivity;
  /** The process reported `activity` itself, rather than Podium guessing it. */
  reported: boolean;
  /** What a waiting process is waiting for, when it says. */
  waitingFor: string | null;
  /** Epoch ms at which `activity` began; `null` when unknown (not reported). */
  sinceMs: number | null;
  subagents: number;
  shells: number;
}

/** What a process the monitor does not track reads as. */
export const UNTRACKED_ACTIVITY: ProcessActivity = {
  activity: "idle",
  reported: false,
  waitingFor: null,
  sinceMs: null,
  subagents: 0,
  shells: 0,
};

/** Whether the backend's output timing reads as recent, sustained output. */
export function isWorking(output: OutputActivity | undefined): boolean {
  return (
    output !== undefined &&
    output.quietMs <= WORKING_WINDOW_MS &&
    output.burstMs >= MIN_BURST_MS
  );
}

function computeActivity(
  processId: ProcessId,
  isAgent: boolean,
  output: OutputActivity | undefined,
): {
  activity: AgentActivity;
  /** Whether the screen shows an input prompt right now, regardless of
   * recent output — one prompt on screen = one notification episode. */
  prompting: boolean;
  /** Background shells: the backend's count, else the one on screen. */
  shells: number;
  /** The process reported `activity` itself. */
  reported: boolean;
} {
  const screen = readViewportText(processId);
  const shells =
    output !== undefined && output.shells > 0
      ? output.shells
      : screen === null
        ? 0
        : detectBackgroundShells(screen);
  const state = output?.state ?? null;
  if (state !== null) {
    // What the process says wins over output timing and the prompt regex;
    // its "waiting" is the prompt episode. A terminal can only report working
    // or idle, so for non-agents a prompt on screen under "working" is
    // waiting. A reported idle stays idle.
    if (!isAgent && state === "working" && screen !== null) {
      if (detectInputPrompt(screen)) {
        return { activity: "waiting", prompting: true, shells, reported: true };
      }
    }
    return {
      activity: state,
      prompting: state === "waiting",
      shells,
      reported: true,
    };
  }
  const prompting = screen !== null && detectInputPrompt(screen);
  const activity = isWorking(output)
    ? "working"
    : prompting
      ? "waiting"
      : "idle";
  return { activity, prompting, shells, reported: false };
}

/**
 * Epoch ms at which a reported state began. The backend sends an age, so
 * `now - age` wobbles by each poll's latency: a start that moved by less than
 * a poll keeps its previous value, and a clock counting from it never jumps.
 */
function stableSince(
  prev: ProcessActivity | undefined,
  activity: AgentActivity,
  stateMs: number | null,
  now: number,
): number | null {
  if (stateMs === null) return null;
  const since = now - stateMs;
  const same =
    prev?.reported === true &&
    prev.activity === activity &&
    prev.sinceMs !== null &&
    Math.abs(since - prev.sinceMs) < POLL_INTERVAL_MS;
  return same ? prev.sinceMs : since;
}

function sameActivity(a: ProcessActivity, b: ProcessActivity): boolean {
  return (
    a.activity === b.activity &&
    a.reported === b.reported &&
    a.waitingFor === b.waitingFor &&
    a.sinceMs === b.sinceMs &&
    a.subagents === b.subagents &&
    a.shells === b.shells
  );
}

/** The terminal open in a job's thread. Nothing renders from it. */
let threadTerminal: ProcessId | null = null;

/** A job's thread shows this terminal; call the result when it no longer does. */
export function watchInThread(id: ProcessId): () => void {
  threadTerminal = id;
  return () => {
    if (threadTerminal === id) threadTerminal = null;
  };
}

/**
 * The processes whose terminal the user is looking at right now: that of an
 * open job's thread, then the one in the work area.
 */
function viewedProcessIds(): ProcessId[] {
  if (!document.hasFocus()) return [];
  return [threadTerminal, workAreaProcessId()].filter((id) => id !== null);
}

/**
 * The process whose terminal is in the work area: the active process, unless a
 * to-do, scratchpad or Git board pane covers it. In Floor mode it is the
 * process open in the terminal modal instead.
 */
function workAreaProcessId(): ProcessId | null {
  const layout = useLayoutStore.getState();
  if (layout.mode === "floor") {
    return layout.openSubagent ?? useFloorStore.getState().terminalId;
  }
  if (
    layout.openTodo !== null ||
    layout.openScratchpad !== null ||
    layout.openBoard !== null
  ) {
    return null;
  }
  // A helper's terminal is opened through the layout store, not the
  // process store's focus (it is never in that store).
  if (layout.openSubagent !== null) return layout.openSubagent;
  return useProcessStore.getState().activeProcessId;
}

/**
 * The agent the user is looking at right now, or `null` (another view, a
 * non-agent process, or the window is not in front). One in a job's thread
 * comes first. The activity monitor reports it to the backend, which tells
 * nobody about an agent they are looking at.
 */
export function viewedAgentId(): ProcessId | null {
  const { processes } = useProcessStore.getState();
  const { subagents } = useAssistantStore.getState();
  const isAgent = (id: ProcessId) =>
    processes.some((p) => p.id === id && p.kind.kind === "agent") ||
    subagents.some((a) => a.id === id);
  return viewedProcessIds().find(isAgent) ?? null;
}

/**
 * Is the user currently looking at this process's terminal? Used to suppress
 * the "needs input" ping — you don't want a notification for the window
 * you're already watching. Covers terminals too (a `sudo` prompt).
 */
function isViewingAgent(processId: ProcessId): boolean {
  return viewedProcessIds().includes(processId);
}

/**
 * Whether the job of this agent says that it waits (`jobStore`). Not while the
 * job has a question open to a colleague: a prompt does not replace that.
 */
function jobTells(processId: ProcessId): boolean {
  return Object.values(useJobStore.getState().jobs).some(
    (j) => j.agent?.processId === processId && j.question?.to !== "colleague",
  );
}

/**
 * Ping the desktop for an agent that crashed, unless the user sees it happen
 * or its job says so. Call it on each `process:status`, before the store has
 * the new one.
 */
export function noteCrash(id: ProcessId, status: ProcessStatus): void {
  if (status.state !== "exited" || !status.crashed || status.stopped) return;
  const agent = useProcessStore
    .getState()
    .processes.find((p) => p.id === id && p.kind.kind === "agent");
  if (!agent || agent.status.state === "exited") return;
  if (isViewingAgent(id) || jobTells(id)) return;
  if (useAssistantStore.getState().desktopNotifications)
    notifyAssistant("An agent crashed", `${agent.name} stopped by itself.`);
}

interface AgentActivityState {
  /** Latest activity per running-agent process id. */
  activity: Record<string, AgentActivity>;
  /**
   * Everything known per running process id (see `useProcessActivity`). An
   * entry keeps its identity while nothing in it changed, so a component
   * selecting one only re-renders on a real change.
   */
  details: Record<string, ProcessActivity>;
  /**
   * Agents already alerted (pinged, or seen by the user) for the prompt
   * currently on their screen. Kept out of `activity` (which drives UI) —
   * this only gates the notification. The flag lives as long as the prompt
   * does: viewing the agent acknowledges the episode (no ping on a later
   * switch-away), and only a fresh prompt after this one clears pings again.
   */
  notified: Record<string, true>;
  /**
   * One monitor step: recompute from the backend's output timing (keyed by
   * process id), fire alerts on new "waiting" transitions.
   */
  tick: (output: Record<ProcessId, OutputActivity>) => void;
}

export const useAgentActivityStore = create<AgentActivityState>((set, get) => ({
  activity: {},
  details: {},
  notified: {},
  tick: (output) => {
    // The helpers are running agents too, but never in the process store — so
    // add them, or one stuck on a prompt would never be noticed.
    const processes = [
      ...useProcessStore.getState().processes,
      ...useAssistantStore
        .getState()
        .subagents.filter((a) => a.status.state === "running")
        .map(subagentProcess),
    ];
    const prev = get().activity;
    const prevNotified = get().notified;
    const prevDetails = get().details;
    const next: Record<string, AgentActivity> = {};
    const details: Record<string, ProcessActivity> = {};
    const notified: Record<string, true> = {};
    const now = Date.now();
    let changed = false;
    let detailsChanged = false;

    for (const p of processes) {
      if (p.status.state !== "running") continue;
      const out: OutputActivity | undefined = output[p.id];
      const {
        activity,
        prompting,
        shells: count,
        reported,
      } = computeActivity(p.id, p.kind.kind === "agent", out);
      next[p.id] = activity;
      if (prev[p.id] !== activity) changed = true;

      const before: ProcessActivity | undefined = prevDetails[p.id];
      const detail: ProcessActivity = {
        activity,
        reported,
        waitingFor: out?.waitingFor ?? null,
        sinceMs: reported
          ? stableSince(before, activity, out?.stateMs ?? null, now)
          : null,
        subagents: out?.subagents ?? 0,
        shells: count,
      };
      if (before !== undefined && sameActivity(before, detail)) {
        details[p.id] = before;
      } else {
        details[p.id] = detail;
        detailsChanged = true;
      }

      if (!prompting) {
        // No prompt on screen: the episode (if any) is over; the flag drops
        // so the next prompt alerts again.
        continue;
      }
      if (prevNotified[p.id] || isViewingAgent(p.id)) {
        // Already pinged, or the user is looking at the prompt right now —
        // either way this episode is acknowledged and never pings again
        // (also covers the working↔waiting flicker of a live prompt).
        notified[p.id] = true;
      } else if (activity === "waiting") {
        // Off, it is still said in the window, also for an agent on a job:
        // the job says nothing then.
        const { desktopNotifications } = useAssistantStore.getState();
        if (!desktopNotifications || !jobTells(p.id))
          notifyAgentWaiting(
            p.name,
            p.kind.kind === "agent",
            desktopNotifications,
          );
        // Tell the backend at once, once per episode: the agent's job shows it.
        if (p.kind.kind === "agent") void processReportWaiting(p.id);
        notified[p.id] = true;
      }
    }
    // Processes that stopped/were removed drop out of the maps.
    for (const id of Object.keys(prev)) {
      if (!(id in next)) {
        changed = true;
        break;
      }
    }
    if (Object.keys(prevDetails).some((id) => !(id in details))) {
      detailsChanged = true;
    }

    set((s) => ({
      activity: changed ? next : s.activity,
      details: detailsChanged ? details : s.details,
      notified,
    }));
  },
}));

/**
 * The value last sent to the backend (`null`: no agent in view), so a change
 * is reported once and not every second.
 */
let reportedViewing: ProcessId | null = null;

/** Tell the backend which agent is in view, when that changed. */
function reportViewing(): void {
  const viewing = viewedAgentId();
  if (viewing === reportedViewing) return;
  const previous = reportedViewing;
  reportedViewing = viewing;
  // A failed report is retried: forget it so the next tick sends it again.
  processReportViewing(viewing).catch(() => {
    if (reportedViewing === viewing) reportedViewing = previous;
  });
}

/**
 * Start the activity monitor. Call once (App mount); returns a stop function.
 * Each tick asks the backend for output timing first and schedules the next
 * tick only after applying it, so a slow answer can never let two ticks
 * overlap and race each other's writes. The same tick reports which agent
 * is in view; window focus changes report it at once instead of waiting for
 * the next tick.
 */
export function startAgentActivityMonitor(): () => void {
  let stopped = false;
  let timer: ReturnType<typeof setTimeout>;
  // A fresh monitor starts from "nothing reported", matching a fresh backend.
  reportedViewing = null;
  const poll = async () => {
    // A failed poll is one idle tick, not worth a log line every second.
    const output = await processActivity().catch(() => ({}));
    if (stopped) return;
    useAgentActivityStore.getState().tick(output);
    reportViewing();
    timer = setTimeout(poll, POLL_INTERVAL_MS);
  };
  timer = setTimeout(poll, POLL_INTERVAL_MS);
  window.addEventListener("focus", reportViewing);
  window.addEventListener("blur", reportViewing);
  return () => {
    stopped = true;
    clearTimeout(timer);
    window.removeEventListener("focus", reportViewing);
    window.removeEventListener("blur", reportViewing);
    // Nothing in view once the monitor is gone (a stopped monitor must not
    // leave the backend believing the last agent is still watched).
    if (reportedViewing !== null) {
      reportedViewing = null;
      processReportViewing(null).catch(() => undefined);
    }
  };
}
