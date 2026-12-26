import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("../jobs/JobThread", () => ({
  JobThread: ({
    id,
    defaultTab,
    onClose,
  }: {
    id: string;
    defaultTab: string;
    onClose: () => void;
  }) => (
    <div data-testid="thread" data-tab={defaultTab}>
      Thread of {id}
      <div className="xterm">
        <textarea aria-label="Terminal" />
      </div>
      <button onClick={onClose}>Close thread</button>
    </div>
  ),
}));

import { useFloorStore } from "../../state/floorStore";
import { useJobStore } from "../../state/jobStore";
import { job } from "../jobs/testJobs";
import { JobModal } from "./JobModal";

const open = () => act(() => useFloorStore.getState().openJob("job-1"));
const opened = () => useFloorStore.getState().jobId;

beforeEach(() => {
  useFloorStore.getState().reset();
  useJobStore.setState({ jobs: { "job-1": job() }, order: ["job-1"] });
});

describe("JobModal", () => {
  it("shows the thread of the open job only", () => {
    render(<JobModal />);
    expect(screen.queryByRole("dialog")).toBeNull();
    open();
    expect(
      screen.getByRole("dialog", { name: "Fix the sample export" }),
    ).toHaveTextContent("Thread of job-1");
  });

  it("takes the focus, closes on Esc and gives the focus back", () => {
    render(
      <>
        <button>Desk</button>
        <JobModal />
      </>,
    );
    const desk = screen.getByText("Desk");
    desk.focus();
    open();
    expect(document.activeElement).toBe(screen.getByRole("dialog"));
    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    expect(opened()).toBeNull();
    expect(document.activeElement).toBe(desk);
  });

  it("focuses the map when the desk cleared meanwhile", () => {
    const { rerender } = render(
      <>
        <div data-floor-map tabIndex={-1} />
        <button>Desk</button>
        <JobModal />
      </>,
    );
    screen.getByText("Desk").focus();
    open();
    rerender(
      <>
        <div data-floor-map tabIndex={-1} />
        {null}
        <JobModal />
      </>,
    );
    fireEvent.click(screen.getByText("Close thread"));
    expect(document.activeElement).toHaveAttribute("data-floor-map");
  });

  it("leaves Esc in the terminal to the agent", () => {
    render(<JobModal />);
    open();
    fireEvent.keyDown(screen.getByLabelText("Terminal"), { key: "Escape" });
    expect(opened()).toBe("job-1");
  });

  it("closes on a press beside the card, not on it", () => {
    render(<JobModal />);
    open();
    fireEvent.mouseDown(screen.getByRole("dialog"));
    expect(opened()).toBe("job-1");
    fireEvent.mouseDown(screen.getByRole("presentation"));
    expect(opened()).toBeNull();
  });

  it("opens on the tab that was asked for", () => {
    render(<JobModal />);
    act(() => useFloorStore.getState().openJob("job-1", "terminal"));
    expect(screen.getByTestId("thread")).toHaveAttribute(
      "data-tab",
      "terminal",
    );
  });
});
