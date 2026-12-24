import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => undefined)),
}));

import type { JobSummary } from "../../ipc/jobs";
import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { colleague, job } from "../jobs/testJobs";
import { TrayButton, TrayList } from "./FrontDeskTray";

const initialJobs = useJobStore.getState();
const reopen = vi.fn(() => Promise.resolve());

function seed(list: JobSummary[]) {
  useJobStore.setState(
    {
      ...initialJobs,
      jobs: Object.fromEntries(list.map((j) => [j.id, j])),
      order: list.map((j) => j.id),
      reopen,
    },
    true,
  );
}

const done = (n: number, over: Partial<JobSummary> = {}) =>
  job({
    id: `j${n}`,
    title: `Finished ${n}`,
    state: "done",
    // Higher n = newer.
    updatedAt: new Date(Date.UTC(2026, 0, 1, 10, n)).toISOString(),
    ...over,
  });

const titles = () =>
  screen
    .getAllByRole("listitem")
    .map((li) => li.querySelector("span")!.textContent);

beforeEach(() => {
  vi.clearAllMocks();
  useFloorStore.getState().reset();
});

describe("tray", () => {
  it("counts finished jobs, and is quiet when empty", async () => {
    seed([job()]);
    render(<TrayButton />);
    const tray = screen.getByRole("button", { name: "Finished jobs" });
    expect(tray).toHaveTextContent("");
    act(() => seed([done(1), done(2), job({ id: "w" })]));
    expect(tray).toHaveAccessibleName("Finished jobs: 2");
    expect(tray).toHaveTextContent("2");
    await userEvent.click(tray);
    expect(useFloorStore.getState().deskPopover).toBe("tray");
    expect(tray).toHaveAttribute("aria-expanded", "true");
  });

  it("says when nothing is finished", () => {
    seed([job()]);
    render(<TrayList />);
    expect(screen.getByText("Nothing finished yet.")).toBeInTheDocument();
  });

  it("lists finished jobs newest first, with who asked and when", () => {
    seed([done(1), done(3, { origin: colleague }), done(2), job({ id: "w" })]);
    render(<TrayList />);
    expect(titles()).toEqual(["Finished 3", "Finished 2", "Finished 1"]);
    expect(screen.getByText(/^Sanne · .+ ago$/)).toBeInTheDocument();
    expect(screen.getAllByText(/^You · .+ ago$/)).toHaveLength(2);
    expect(screen.queryByRole("searchbox")).toBeNull();
  });

  it("does not show a colleague called You as the user", () => {
    seed([
      done(1, { origin: { ...colleague, name: "You" } as typeof colleague }),
    ]);
    render(<TrayList />);
    expect(screen.getByText(/^You \(colleague\) · /)).toBeInTheDocument();
  });

  it("opens and reopens with the keyboard", async () => {
    const user = userEvent.setup();
    seed([done(1)]);
    render(<TrayList />);
    await user.tab();
    await user.keyboard("{Enter}");
    expect(useFloorStore.getState().jobId).toBe("j1");
    await user.tab();
    await user.keyboard("{Enter}");
    expect(reopen).toHaveBeenCalledWith("j1");
  });

  it("is searchable past ten jobs, by title or by who asked", async () => {
    const user = userEvent.setup();
    const list = Array.from({ length: 11 }, (_, i) => done(i + 1));
    list[0] = done(1, { origin: colleague });
    seed(list);
    render(<TrayList />);
    const search = screen.getByRole("searchbox");
    await user.type(search, "finished 11");
    expect(titles()).toEqual(["Finished 11"]);
    await user.clear(search);
    await user.type(search, "sanne");
    expect(titles()).toEqual(["Finished 1"]);
    await user.type(search, "zzz");
    expect(screen.getByText("No match.")).toBeInTheDocument();
    await user.type(search, "{Escape}");
    expect(search).toHaveValue("");
    expect(titles()).toHaveLength(11);
  });
});
