import { describe, expect, it } from "vitest";

import { inventory, NONE, routine } from "../components/routines/testRoutines";
import type { RoutineRun, RoutineSchedule } from "../ipc/routines";
import {
  lastRun,
  mayLine,
  scheduleLine,
  sends,
  toolPrefix,
  toolsOf,
  wantsLook,
} from "./routines";

const known = toolsOf(inventory());

describe("scheduleLine", () => {
  const every = { type: "every", minutes: 3 } as const;
  it.each<[RoutineSchedule, string]>([
    [{ type: "hand" }, "Only by hand"],
    [routine().schedule, "Every 3 min, Mon-Fri 08:00-18:00"],
    [{ ...every, days: [] }, "Every 3 min"],
    [{ ...every, days: ["mon", "wed"] }, "Every 3 min, Mon, Wed"],
    [
      { ...every, days: [], from: "22:00", to: "06:00" },
      "Every 3 min, every day 22:00-06:00",
    ],
    [
      { type: "at", times: ["08:00", "12:30"], days: ["sat", "sun"] },
      "At 08:00 and 12:30, Sat, Sun",
    ],
  ])("%o", (schedule, line) => expect(scheduleLine(schedule)).toBe(line));
});

describe("lastRun", () => {
  const run = (outcome: RoutineRun["outcome"]): RoutineRun => ({
    at: "2024-04-03T12:00:00Z",
    outcome,
  });
  it.each<[RoutineRun["outcome"][], string | undefined, boolean]>([
    [[], undefined, false],
    [["quiet", "failed"], "quiet", false],
    // What waits or failed is not hidden by the runs skipped since.
    [["skipped", "skipped", "needsYou"], "needsYou", true],
    [["skipped", "failed", "done"], "failed", true],
    [["skipped", "done"], "skipped", false],
  ])("%j", (outcomes, shown, look) => {
    const r = routine({ runs: outcomes.map(run) });
    expect(lastRun(r)?.outcome).toBe(shown);
    expect(wantsLook(r)).toBe(look);
  });
});

describe("what it may do", () => {
  it("says it in one line, what changes apart from what reads", () => {
    expect(mayLine(NONE, known)).toMatch(/no tools/);
    const tools = {
      mcp: [
        "mcp__data__get_rows",
        "mcp__claude_ai_Chat__send_message",
        "mcp__old__gone",
      ],
      files: "read" as const,
      shell: true,
      subagents: true,
    };
    expect(mayLine(tools, known)).toBe(
      "It may read with get_rows; change or send with send_message; use gone (not found now); read files; start sub-agents; run anything in a shell.",
    );
    expect(mayLine({ ...NONE, mcp: tools.mcp })).toBe(
      "It may use get_rows, send_message and gone.",
    );
  });

  it("knows when it can send", () => {
    const having = (...mcp: string[]) => sends({ ...NONE, mcp }, known);
    expect(having("mcp__data__get_rows")).toBe(false);
    expect(having("mcp__claude_ai_Chat__send_message")).toBe(true);
    expect(having("mcp__old__gone")).toBe(true);
    expect(sends({ ...NONE, shell: true })).toBe(true);
  });

  it("matches a server with the names of its tools", () => {
    expect(toolPrefix("claude.ai Chat")).toBe("mcp__claude_ai_Chat__");
  });
});
