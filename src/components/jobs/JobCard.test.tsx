import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { JobCard } from "./JobCard";
import { asking, atPrompt, colleague, job } from "./testJobs";

describe("JobCard", () => {
  it("shows title, state, project, agent and status line", () => {
    render(<JobCard job={job()} onOpen={vi.fn()} />);
    expect(screen.getByRole("button")).toHaveTextContent(
      "Fix the sample export",
    );
    expect(screen.getByText("Working")).toBeInTheDocument();
    expect(screen.getByText("sample-app · Ada")).toBeInTheDocument();
    expect(screen.getByText("Reading the files")).toBeInTheDocument();
  });

  it.each([
    ["starting", "Starting"],
    ["needsYou", "Needs you"],
    ["ready", "Ready"],
    ["done", "Done"],
  ] as const)("words the %s state", (state, word) => {
    render(<JobCard job={job({ state })} onOpen={vi.fn()} />);
    expect(screen.getByText(word)).toBeInTheDocument();
  });

  it("says who asked and whom a colleague question waits for", () => {
    const question = {
      id: "q",
      text: "Which adviser?",
      options: [],
      to: "colleague" as const,
    };
    render(
      <JobCard job={job({ origin: colleague, question })} onOpen={vi.fn()} />,
    );
    expect(screen.getByText("Waiting for Sanne")).toBeInTheDocument();
    expect(screen.getByText(/^For Sanne/)).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
  });

  it("opens from the keyboard, and answering does not open it", async () => {
    const onOpen = vi.fn();
    render(<JobCard job={asking()} onOpen={onOpen} />);
    const user = userEvent.setup();
    await user.tab();
    await user.keyboard("{Enter}");
    expect(onOpen).toHaveBeenCalledWith("job-1");
    await user.click(screen.getByRole("button", { name: /Change the test/ }));
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("announces a question that arrives", () => {
    const { rerender } = render(<JobCard job={job()} onOpen={vi.fn()} />);
    expect(screen.getByRole("status")).toBeEmptyDOMElement();
    rerender(<JobCard job={asking()} onOpen={vi.fn()} />);
    expect(screen.getByRole("status")).toHaveTextContent(
      "Fix the sample export asks: Fix the code or the test?",
    );
  });

  it("takes a very long title", () => {
    const title = "x".repeat(500);
    render(<JobCard job={job({ title })} onOpen={vi.fn()} />);
    expect(screen.getByRole("button", { name: title })).toHaveAttribute(
      "title",
      title,
    );
  });

  it("opens on the terminal for a question there", async () => {
    const onOpen = vi.fn();
    render(<JobCard job={atPrompt()} onOpen={onOpen} />);
    await userEvent.click(
      screen.getByRole("button", { name: "Open terminal" }),
    );
    expect(onOpen).toHaveBeenCalledWith("job-1", "terminal");
  });
});
