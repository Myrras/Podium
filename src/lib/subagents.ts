/**
 * Around the helpers (`SubagentInfo`): agents on a job without a project.
 *
 * A helper is an ordinary agent process, but it belongs to Podium's own scope
 * and never appears in `process_list` — so the process store never holds it.
 * The few views that need a `ProcessInfo` for one (a terminal pane, the
 * activity monitor) take it from here instead.
 */

import type { ProcessInfo, SubagentInfo } from "../ipc/types";

/** Whether it still holds (or waits for) a slot. */
export function isSubagentLive(s: SubagentInfo): boolean {
  return s.phase === "queued" || s.phase === "running";
}

/**
 * A `ProcessInfo` for a helper, built from its snapshot. Only the fields
 * the terminal pane and the activity monitor read are meaningful: there is
 * no user project behind it (`projectId` is empty), and the adapter is the
 * one every helper launches with (`SubagentConfig::adapter_id`'s default).
 */
export function subagentProcess(s: SubagentInfo): ProcessInfo {
  return {
    id: s.id,
    projectId: "",
    name: s.name,
    kind: { kind: "agent", adapter: "claude-code" },
    status: s.status,
    restartPolicy: "never",
    command: "",
    worktree: null,
    color: null,
    // The backend knows; nothing reads it here.
    viewing: false,
    seq: 0,
    subagent: {
      kind: s.kind,
      task: s.task,
      phase: s.phase,
      endedAt: s.endedAt,
    },
  };
}

/** Compact running time: "42s", "3m 05s", "1h 02m". */
export function formatElapsed(ms: number): string {
  const total = Math.floor(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const sec = total % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  if (h > 0) return `${h}h ${pad(m)}m`;
  if (m > 0) return `${m}m ${pad(sec)}s`;
  return `${sec}s`;
}
