import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import { useFloorStore } from "../../state/floorStore";
import { asking, colleague, job, outgoing } from "../jobs/testJobs";
import { JobDesk } from "./JobDesk";

beforeEach(() => useFloorStore.getState().reset());

describe("JobDesk", () => {
  it("is an empty desk while its agent is on its way", () => {
    render(
      <JobDesk
        job={job({
          state: "starting",
          agent: undefined,
          statusLine: "Starting an agent…",
        })}
      />,
    );
    const desk = screen.getByRole("button", {
      name: "Fix the sample export, starting",
    });
    expect(desk).toHaveAttribute("data-empty");
    expect(desk).toHaveTextContent("Starting an agent…");
  });

  it("sleeps without its agent, and does not repeat what that did last", () => {
    render(<JobDesk job={job({ origin: colleague })} />);
    const desk = screen.getByRole("button", {
      name: "Fix the sample export, not running, for Sanne",
    });
    expect(desk).toHaveAttribute("data-state", "ended");
    expect(desk).not.toHaveAttribute("data-empty");
    expect(desk).toHaveTextContent("for Sanne, not running");
    expect(desk).not.toHaveTextContent("Reading the files");
  });

  it("still needs you, or has its result", () => {
    const a = render(<JobDesk job={asking()} />);
    expect(screen.getByRole("button")).toHaveAttribute("data-state", "needs");
    a.unmount();
    render(<JobDesk job={job({ state: "ready" })} />);
    expect(screen.getByRole("button")).toHaveTextContent("✓");
  });

  it("says that a message for a colleague waits to be sent", () => {
    render(<JobDesk job={job({ state: "ready", outgoing: [outgoing()] })} />);
    const desk = screen.getByRole("button", {
      name: "Fix the sample export, an answer to send",
    });
    expect(desk).toHaveAttribute("data-state", "needs");
    expect(desk).toHaveTextContent("\u2709");
    expect(desk).not.toHaveTextContent("✓");
  });

  it("opens the thread, also from its menu", () => {
    render(<JobDesk job={job()} />);
    fireEvent.click(screen.getByRole("button"));
    expect(useFloorStore.getState().jobId).toBe("job-1");
    useFloorStore.getState().closeJob();
    fireEvent.contextMenu(screen.getByRole("button"));
    expect(screen.getAllByRole("menuitem")).toHaveLength(1);
    fireEvent.click(screen.getByRole("menuitem", { name: "Open thread" }));
    expect(useFloorStore.getState().jobId).toBe("job-1");
  });
});
