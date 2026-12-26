import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";

import type { Inventory, RoutineTools } from "../../ipc/routines";
import { inventory, NONE } from "./testRoutines";
import { ToolPicker } from "./ToolPicker";

const ask = vi.fn();
let now: RoutineTools;

function Host({
  tools,
  ...from
}: {
  tools: RoutineTools;
  inventory?: Inventory;
  error?: string;
  busy?: boolean;
  closed?: boolean;
}) {
  const [value, setValue] = useState(tools);
  now = value;
  return (
    <ToolPicker
      tools={value}
      onChange={setValue}
      place="Webshop"
      from={{
        inventory: undefined,
        error: undefined,
        busy: false,
        closed: false,
        ...from,
        ask,
      }}
    />
  );
}

const chosen = () =>
  within(screen.getByRole("list", { name: /^Chosen/ }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);
const button = (name: string) => screen.getByRole("button", { name });

describe("ToolPicker", () => {
  it("ticks what only reads at once, and the rest one by one", async () => {
    const user = userEvent.setup();
    render(<Host tools={NONE} inventory={inventory()} />);
    expect(screen.getByText("Nothing chosen yet.")).toBeInTheDocument();

    await user.click(button("data: reading only"));
    expect(now.mcp).toEqual(["mcp__data__get_rows", "mcp__data__list_tables"]);
    expect(button("data: reading only")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.queryByText(/without asking you/)).toBeNull();

    await user.click(button("claude.ai Chat: choose"));
    const changes = screen.getByRole("group", { name: "Can change or send" });
    await user.click(
      within(changes).getByRole("checkbox", { name: "send_message" }),
    );
    expect(now.mcp).toHaveLength(3);
    // What can send stands first.
    expect(chosen()).toEqual([
      "send_message claude_ai_Chat",
      "get_rows data",
      "list_tables data",
    ]);
    expect(screen.getByText(/without asking you/)).toBeInTheDocument();

    await user.click(button("Take away send_message"));
    await user.click(button("data: reading only"));
    expect(now.mcp).toEqual([]);
  });

  it("leaves what can change out of reading only", async () => {
    const user = userEvent.setup();
    render(
      <Host
        tools={{ ...NONE, mcp: ["mcp__data__run_query", "mcp__old__gone"] }}
        inventory={inventory()}
      />,
    );
    await user.click(button("data: reading only"));
    expect(now.mcp).toEqual([
      "mcp__old__gone",
      "mcp__data__get_rows",
      "mcp__data__list_tables",
    ]);
    await user.click(button("data: choose"));
    expect(
      screen.getByRole("checkbox", { name: "run_query can change data" }),
    ).not.toBeChecked();
  });

  it("searches over the servers, and Esc only clears that", async () => {
    const user = userEvent.setup();
    const onEsc = vi.fn();
    render(
      <div onKeyDown={(e) => e.key === "Escape" && onEsc()}>
        <Host tools={NONE} inventory={inventory()} />
      </div>,
    );
    const search = screen.getByRole("searchbox", { name: "Search tools" });
    await user.type(search, "SEND");
    expect(screen.getAllByRole("checkbox", { name: /_/ })).toHaveLength(1);
    expect(screen.queryByRole("region", { name: "data" })).toBeNull();
    await user.type(search, "zzz");
    expect(screen.getByText("No tool matches.")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(search).toHaveValue("");
    expect(onEsc).not.toHaveBeenCalled();
    await user.keyboard("{Escape}");
    expect(onEsc).toHaveBeenCalled();
  });

  it("keeps a tool that is not there now, says so, and why", async () => {
    const user = userEvent.setup();
    const [data, chat] = inventory().servers;
    render(
      <Host
        tools={{
          ...NONE,
          mcp: ["mcp__claude_ai_Chat__send_message", "mcp__data__get_rows"],
        }}
        inventory={inventory({
          servers: [data, { ...chat, status: "failed", tools: [] }],
        })}
      />,
    );
    expect(chosen()).toEqual(["send_message not here now", "get_rows data"]);
    expect(
      screen.getByText(/Not in Webshop now: send_message/),
    ).toHaveTextContent("(claude.ai Chat: down). Still chosen.");
    expect(now.mcp).toHaveLength(2);
    await user.click(button("Take it away"));
    expect(now.mcp).toEqual(["mcp__data__get_rows"]);
  });

  it.each([
    ["failed", "Down"],
    ["needsAuth", "Needs you to sign in"],
    ["disabled", "Switched off"],
    ["notApproved", "Not approved in Claude Code yet"],
    ["pending", "Still connecting"],
  ] as const)("shows a server that is %s", (status, said) => {
    render(
      <Host
        tools={NONE}
        inventory={inventory({
          servers: [{ name: "data", status, tools: [] }],
        })}
      />,
    );
    const server = screen.getByRole("region", { name: "data" });
    expect(server).toHaveTextContent(said);
    expect(within(server).queryByRole("button")).toBeNull();
  });

  it("says that it is busy, what went wrong, and asks again", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<Host tools={NONE} busy />);
    expect(screen.getByText(/Asking Webshop/)).toBeInTheDocument();
    await user.click(button("Ask again"));
    expect(ask).not.toHaveBeenCalled();

    rerender(<Host tools={NONE} error="It did not answer." />);
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Could not get the tools of Webshop: It did not answer.",
    );
    await user.click(button("Ask again"));
    expect(ask).toHaveBeenCalledWith(true);

    rerender(<Host tools={NONE} closed />);
    expect(screen.getByText(/Open the project Webshop/)).toBeInTheDocument();
  });

  it("gives files, sub-agents and a shell, with what a shell means", async () => {
    const user = userEvent.setup();
    render(<Host tools={NONE} />);
    await user.selectOptions(
      screen.getByRole("combobox", { name: "Files" }),
      "Read and change files",
    );
    await user.click(screen.getByRole("checkbox", { name: /^Sub-agents/ }));
    await user.click(
      screen.getByRole("checkbox", { name: /^Shell .*get around this list/ }),
    );
    expect(now).toEqual({
      mcp: [],
      files: "edit",
      shell: true,
      subagents: true,
    });
    expect(chosen()).toEqual(["Read and change files", "Sub-agents", "Shell"]);
    await user.click(button("Take away Shell"));
    expect(now.shell).toBe(false);
  });
});
