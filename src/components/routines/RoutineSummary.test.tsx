import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { toolsOf } from "../../lib/routines";
import { RoutineSummary } from "./RoutineSummary";
import { inventory, NONE, routine } from "./testRoutines";

/** What stands beside a word in the list. */
const beside = (term: string) =>
  screen.getByText(term, { selector: "dt" }).nextElementSibling;

const mcp = [
  "mcp__data__get_rows",
  "mcp__data__run_query",
  "mcp__claude_ai_Chat__send_message",
];

describe("RoutineSummary", () => {
  it("names every tool, those that only read apart", () => {
    render(
      <RoutineSummary
        others={[]}
        fields={routine({
          prompt: "<b>Look</b>\n[here](https://example.com)",
          tools: { ...NONE, mcp, files: "read" },
        })}
        tools={toolsOf(inventory())}
      />,
    );
    // As it is written: nothing in it is hidden.
    expect(beside("Does")?.textContent).toBe(
      "<b>Look</b>\n[here](https://example.com)",
    );
    expect(beside("When")).toHaveTextContent(
      "Every 3 min, Mon-Fri 08:00-18:00",
    );
    expect(beside("Where")).toHaveTextContent("Webshop");
    expect(beside("Only reads")).toHaveTextContent(/^get_rows data$/);
    expect(beside("Can change or send")).toHaveTextContent(
      "run_query data · can change data",
    );
    expect(beside("Can change or send")).toHaveTextContent("send_message");
    expect(beside("Files")).toHaveTextContent("Read files");
    expect(screen.getByText(/without asking you/)).toBeInTheDocument();
    expect(screen.queryByText("Shell")).toBeNull();
  });

  it("never passes a tool off as one that reads when it does not know", () => {
    render(
      <RoutineSummary
        others={[]}
        fields={routine({ tools: { ...NONE, mcp } })}
      />,
    );
    expect(screen.queryByText("Only reads")).toBeNull();
    expect(beside("May change or send, not known")).toHaveTextContent(
      "get_rows",
    );
    expect(screen.getByText(/without asking you/)).toBeInTheDocument();
  });

  it("says what a shell means, and when it has no tools", () => {
    render(
      <RoutineSummary
        others={[]}
        fields={routine({ tools: { ...NONE, shell: true } })}
      />,
    );
    expect(beside("Tools")).toHaveTextContent("None");
    expect(beside("Shell")).toHaveTextContent(/get around this list/);
  });
});
