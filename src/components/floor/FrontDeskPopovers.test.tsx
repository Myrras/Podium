import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));
// The avatars only read a bot variant from the rooms.
vi.mock("../../lib/floor/rooms", () => ({
  useRooms: () => [],
  roomOf: () => null,
}));

import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { asking, job } from "../jobs/testJobs";
import { FrontDesk } from "./FrontDesk";
import { FrontDeskPopovers } from "./FrontDeskPopovers";

const initialJobs = useJobStore.getState();

function renderDesk() {
  const { toggleDesk } = useFloorStore.getState();
  return render(
    <>
      <FrontDesk onOpenList={() => toggleDesk("list")} />
      <FrontDeskPopovers />
    </>,
  );
}

function seedJobs(list: ReturnType<typeof job>[]) {
  useJobStore.setState(
    {
      ...initialJobs,
      jobs: Object.fromEntries(list.map((j) => [j.id, j])),
      order: list.map((j) => j.id),
    },
    true,
  );
}

/** Eight jobs with a question: six at the desk, +2 for the rest. */
const eight = [1, 2, 3, 4, 5, 6, 7, 8].map((n) =>
  asking({ id: `job-${n}`, title: `Job ${n}` }),
);
const showAll = () => screen.getByRole("button", { name: "Show all 8" });
const list = () => screen.queryByRole("list", { name: "Jobs that need you" });

beforeEach(() => {
  seedJobs(eight);
  useFloorStore.getState().reset();
});

describe("FrontDeskPopovers", () => {
  it("lists every job that needs you from +N, with the answers", async () => {
    const user = userEvent.setup();
    renderDesk();
    await user.click(showAll());
    expect(screen.getByText("What needs you")).toBeInTheDocument();
    const jobs = within(list()!);
    expect(jobs.getAllByRole("listitem")).toHaveLength(8);
    expect(
      jobs.getAllByRole("button", { name: /Fix the code/ })[0],
    ).toBeVisible();
    // Text selected in the list is not context for a new job (lib/selection.ts).
    expect(list()!.closest("[data-assistant-pane]")).not.toBeNull();

    await user.click(jobs.getByRole("button", { name: "Open Job 8" }));
    expect(useFloorStore.getState().jobId).toBe("job-8");
    expect(useFloorStore.getState().deskPopover).toBeNull();
  });

  it("opens the tray from its button and closes it again", async () => {
    const user = userEvent.setup();
    seedJobs([job({ state: "done" })]);
    renderDesk();
    const tray = screen.getByRole("button", { name: "Finished jobs: 1" });
    await user.click(tray);
    expect(screen.getByRole("heading")).toHaveTextContent("Finished jobs");
    expect(screen.getByRole("button", { name: /^Reopen/ })).toBeInTheDocument();
    await user.click(tray);
    expect(screen.queryByRole("heading")).toBeNull();
  });

  it("gives way to a fixture's popover", async () => {
    const user = userEvent.setup();
    renderDesk();
    await user.click(showAll());
    act(() =>
      useFloorStore
        .getState()
        .openPopover({ projectId: "proj-1", kind: "todos", itemId: null }),
    );
    expect(list()).toBeNull();
  });

  it("closes on Esc only with focus inside", async () => {
    const user = userEvent.setup();
    renderDesk();
    await user.click(showAll());

    fireEvent.keyDown(showAll(), { key: "Escape" });
    expect(list()).toBeInTheDocument();

    fireEvent.keyDown(list()!, { key: "Escape" });
    expect(list()).toBeNull();
    expect(useFloorStore.getState().deskPopover).toBeNull();
  });
});
