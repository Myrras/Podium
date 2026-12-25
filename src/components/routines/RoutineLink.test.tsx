/** The ways in: from a job to its routine, and the button beside the jobs. */

import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve({ thread: [] })),
  Channel: class {},
}));
vi.mock("../TerminalView", () => ({ TerminalView: () => null }));

import { useJobStore } from "../../state/jobStore";
import { useRoutineStore } from "../../state/routineStore";
import { AssistantPane } from "../AssistantPane";
import { FrontDesk } from "../floor/FrontDesk";
import { job } from "../jobs/testJobs";
import { routine } from "./testRoutines";

const failed = routine({
  runs: [{ at: "2024-04-03T12:00:00Z", outcome: "failed" }],
});

beforeEach(() => {
  useRoutineStore.setState({ routines: [failed], open: false, at: "list" });
  const run = job({ routine: { id: "r-1", name: "Sample questions" } });
  useJobStore.setState({ jobs: { [run.id]: run }, order: [run.id] });
});

describe("ways to the routines", () => {
  it.each([
    ["panel", <AssistantPane />],
    ["front desk", <FrontDesk />],
  ])("has a button on the %s that counts what needs a look", async (_, ui) => {
    render(ui);
    await userEvent.click(
      screen.getByRole("button", { name: "Routines, 1 needs a look" }),
    );
    expect(useRoutineStore.getState()).toMatchObject({
      open: true,
      at: "list",
    });
  });

  it("goes from a job's card and its thread to the routine", async () => {
    const user = userEvent.setup();
    render(<AssistantPane />);
    const link = () =>
      screen.getByRole("button", { name: "Routine Sample questions" });
    await user.click(link());
    expect(useRoutineStore.getState().at).toEqual({ id: "r-1" });
    // The card itself did not open.
    expect(screen.queryByRole("tab", { name: "Thread" })).toBeNull();

    useRoutineStore.setState({ open: false, at: "list" });
    await act(async () => useJobStore.setState({ wanted: "job-1" }));
    expect(screen.getByRole("tab", { name: "Thread" })).toBeInTheDocument();
    await user.click(link());
    expect(useRoutineStore.getState()).toMatchObject({
      open: true,
      at: { id: "r-1" },
    });

    act(() => useRoutineStore.setState({ routines: [] }));
    expect(screen.queryByRole("button", { name: /^Routine S/ })).toBeNull();
  });
});
