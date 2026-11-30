import type { SweepScopeEntry } from "../ipc/types";

/** Textarea lines ("id label…") to entries; blank lines are dropped. */
export function parseScopeLines(text: string): SweepScopeEntry[] {
  return text.split("\n").flatMap((line) => {
    const m = /^\s*(\S+)(?:\s+(.*?))?\s*$/.exec(line);
    if (!m) return [];
    return [m[2] ? { id: m[1], label: m[2] } : { id: m[1] }];
  });
}

/** Entries back to textarea lines. */
export function formatScopeLines(entries: SweepScopeEntry[]): string {
  return entries.map((e) => (e.label ? `${e.id} ${e.label}` : e.id)).join("\n");
}
