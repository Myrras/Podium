import { describe, expect, it } from "vitest";

import { formatScopeLines, parseScopeLines } from "./sweepScope";

describe("sweepScope", () => {
  it("parses id and optional label, dropping blank lines", () => {
    expect(
      parseScopeLines("  C0123ABC   #general chat \n\n\nU0456DEF\n  \n"),
    ).toEqual([{ id: "C0123ABC", label: "#general chat" }, { id: "U0456DEF" }]);
    expect(parseScopeLines("")).toEqual([]);
  });

  it("formats entries back to lines", () => {
    const entries = [{ id: "C0123ABC", label: "#general" }, { id: "U0456DEF" }];
    expect(formatScopeLines(entries)).toBe("C0123ABC #general\nU0456DEF");
    expect(parseScopeLines(formatScopeLines(entries))).toEqual(entries);
  });
});
