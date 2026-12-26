import { describe, expect, it } from "vitest";

import type { SubagentInfo } from "../ipc/types";
import { formatElapsed, isSubagentLive, subagentProcess } from "./subagents";

function subagent(overrides: Partial<SubagentInfo> = {}): SubagentInfo {
  return {
    id: "sub-1",
    name: "Ticket check",
    kind: "lookup",
    task: "Check the open tickets",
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

describe("helpers", () => {
  it("formats running times compactly", () => {
    expect(formatElapsed(0)).toBe("0s");
    expect(formatElapsed(42_900)).toBe("42s");
    expect(formatElapsed(185_000)).toBe("3m 05s");
    expect(formatElapsed(3_720_000)).toBe("1h 02m");
  });

  it("knows which still hold or wait for a slot", () => {
    expect(isSubagentLive(subagent({ phase: "queued" }))).toBe(true);
    expect(isSubagentLive(subagent())).toBe(true);
    expect(isSubagentLive(subagent({ phase: "stopped" }))).toBe(false);
  });

  it("builds an agent ProcessInfo carrying the helper's meta", () => {
    const info = subagentProcess(
      subagent({ phase: "done", endedAt: "2026-01-01T10:00:30Z" }),
    );
    expect(info).toMatchObject({
      id: "sub-1",
      name: "Ticket check",
      kind: { kind: "agent" },
      subagent: {
        kind: "lookup",
        task: "Check the open tickets",
        phase: "done",
        endedAt: "2026-01-01T10:00:30Z",
      },
    });
  });
});
