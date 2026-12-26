import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import type { RoutineDraft } from "../../ipc/routines";
import { fieldsOf } from "../../lib/routines";
import { useProjectStore } from "../../state/projectStore";
import { useRoutineStore } from "../../state/routineStore";
import { RoutineDraftCard } from "./RoutineDraftCard";
import { NONE, proposal, routine } from "./testRoutines";

const button = (name: string) => screen.getByRole("button", { name });
const buttons = () =>
  screen.getAllByRole("button").map((button) => button.textContent);

function show(over?: Partial<RoutineDraft>) {
  render(<RoutineDraftCard job="job-1" draft={proposal(over)} />);
  return userEvent.setup();
}

describe("RoutineDraftCard", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset().mockResolvedValue(null);
    useRoutineStore.setState({ open: false, at: "list" });
    useProjectStore.setState({ projects: [] });
  });

  it("shows all of it, the agent's words as they are, and asks for this one", async () => {
    const user = show();
    expect(screen.getByRole("heading")).toHaveTextContent(
      "Create the routine “Sample questions”?",
    );
    expect(screen.getByText(/as <b>you<\/b> asked/)).toBeInTheDocument();
    for (const text of [
      "Look for new questions",
      "Every 3 min, Mon-Fri 08:00-18:00",
      "Webshop",
      "Sonnet",
      "get_rows",
      "send_message",
    ])
      expect(screen.getByText(text)).toBeInTheDocument();
    expect(buttons()).toEqual(["Create", "Change first", "No"]);
    // A second click while the first is on its way.
    await user.dblClick(button("Create"));
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ["routine_draft_accept", { jobId: "job-1", draftId: "d-1" }],
    ]);
  });

  it("says why it was refused and can be tried again", async () => {
    const why = "This routine was changed after this was proposed";
    vi.mocked(invoke).mockRejectedValueOnce({ kind: "x", message: why });
    const user = show();
    await user.click(button("Create"));
    expect(await screen.findByRole("alert")).toHaveTextContent(why);
    await user.click(button("No"));
    expect(invoke).toHaveBeenLastCalledWith("routine_draft_dismiss", {
      jobId: "job-1",
      draftId: "d-1",
    });
  });

  it("puts what changes against what it was", async () => {
    const before = fieldsOf(
      routine({
        schedule: { type: "hand" },
        tools: { ...NONE, mcp: ["mcp__data__run_query"], shell: true },
      }),
    );
    const user = show({
      action: "change",
      routine: { id: "r-1", name: "Sample questions" },
      before,
    });
    const changes = within(
      screen.getByText("What changes").parentElement as HTMLElement,
    );
    const beside = (term: string) =>
      changes.getByText(term, { selector: "dt" }).nextElementSibling;
    expect(beside("When")).toHaveTextContent(/^Only by handEvery 3 min/);
    expect(beside("Shell")).toHaveTextContent("YesNo");
    expect(beside("May also use")).toHaveTextContent(/get_rows.*send_message/);
    expect(beside("No longer uses")).toHaveTextContent("run_query");
    expect(changes.queryByText("Where")).toBeNull();
    expect(changes.queryByText("Model")).toBeNull();
    await user.click(button("Change first"));
    expect(useRoutineStore.getState()).toMatchObject({
      open: true,
      at: { job: "job-1" },
    });
    expect(invoke).not.toHaveBeenCalled();
    expect(buttons()[0]).toBe("Save");
  });

  const shop = (root: string, name = "Shop") => ({ root, name });
  const at = (place: ReturnType<typeof shop>) =>
    fieldsOf(
      routine({
        place: { type: "project", ...place },
        tools: { ...NONE, shell: true },
      }),
    );
  const where = () =>
    screen
      .getAllByText("Where", { selector: "dt" })
      .map((term) => term.nextElementSibling?.textContent);

  it("shows both folders of a move to another project with the same name", () => {
    show({
      action: "change",
      routine: { id: "r-1", name: "Sample questions" },
      before: at(shop("/a/shop")),
      fields: at(shop("/b/shop")),
    });
    expect(where()).toEqual(["Shop (/a/shop)Shop (/b/shop)", "Shop (/b/shop)"]);
  });

  it("does not call another name of the same project a move", () => {
    show({
      action: "change",
      routine: { id: "r-1", name: "Sample questions" },
      before: at(shop("/a/shop")),
      fields: at(shop("/a/shop", "Web shop")),
    });
    expect(where()).toEqual(["Web shop"]);
  });

  it.each([
    ["Shop", "Shop (/b/shop)"],
    ["sho\u200bp ", "sho\u200bp  (/b/shop)"],
    ["Front office", "Front office (/b/shop)"],
    ["front\noffice", "front\noffice (/b/shop)"],
    ["Shop (/a/shop)", "Shop (/a/shop) (/b/shop)"],
    ["Blog", "Blog"],
  ])("shows the folder when %j could be another place", (name, said) => {
    useProjectStore.setState({
      projects: [shop("/a/shop"), shop("/b/shop", name)],
    } as never);
    show({ fields: at(shop("/b/shop", name)) });
    expect(where()).toEqual([said]);
  });

  it("takes no click that was meant for the card before it", async () => {
    vi.useFakeTimers();
    try {
      render(<RoutineDraftCard job="job-1" draft={proposal()} justCame />);
      for (const name of ["Create", "Change first", "No"])
        expect(button(name)).toBeDisabled();
      await act(() => vi.advanceTimersByTimeAsync(999));
      expect(button("Create")).toBeDisabled();
      await act(() => vi.advanceTimersByTimeAsync(1));
      expect(button("Create")).toBeEnabled();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    ["remove", "Remove"],
    ["on", "Switch on"],
    ["off", "Switch off"],
  ] as const)("shows which routine it would %s", (action, label) => {
    show({
      action,
      routine: { id: "r-1", name: "Sample questions" },
      before: fieldsOf(routine()),
      fields: undefined,
    });
    expect(screen.getByRole("heading")).toHaveTextContent(
      `${label} the routine “Sample questions”?`,
    );
    expect(screen.getByText("Look for new questions")).toBeInTheDocument();
    expect(buttons()).toEqual([label, "No"]);
  });
});
