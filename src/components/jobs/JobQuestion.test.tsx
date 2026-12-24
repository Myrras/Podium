import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import { useJobStore } from "../../state/jobStore";
import { useToastStore } from "../../state/toastStore";
import { JobQuestion } from "./JobQuestion";
import { asking } from "./testJobs";

const initial = useJobStore.getState();

describe("JobQuestion", () => {
  beforeEach(() => {
    useJobStore.setState(initial, true);
    useToastStore.setState({ toasts: [] });
    vi.mocked(invoke).mockReset().mockResolvedValue(undefined);
  });

  it("puts the recommended option first and says so", () => {
    render(<JobQuestion job={asking()} />);
    const [first] = screen.getAllByRole("button");
    expect(first).toHaveAccessibleName("Fix the code (recommended)");
    expect(first).toHaveClass("primary");
  });

  it("answers with the option's text, once", async () => {
    render(<JobQuestion job={asking()} />);
    const user = userEvent.setup();
    await user.tab();
    await user.keyboard("{Enter}");
    await user.click(screen.getByRole("button", { name: "Change the test" }));
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("job_answer", {
      id: "job-1",
      questionId: "q-1",
      answer: "Fix the code",
    });
    for (const button of screen.getAllByRole("button"))
      expect(button).toBeDisabled();
  });

  it("answers with the user's own text", async () => {
    render(<JobQuestion job={asking()} />);
    await userEvent.type(screen.getByRole("textbox"), " Both {Enter}{Enter}");
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith(
      "job_answer",
      expect.objectContaining({ answer: "Both" }),
    );
  });

  it("is usable again when the answer is refused", async () => {
    vi.mocked(invoke).mockRejectedValue({
      kind: "invalid",
      message: "this question is no longer open",
    });
    render(<JobQuestion job={asking()} />);
    const button = screen.getByRole("button", { name: "Change the test" });
    await act(() => userEvent.click(button));
    expect(button).toBeEnabled();
    expect(useToastStore.getState().toasts).toHaveLength(1);
  });

  it("starts fresh on a new question", async () => {
    const { rerender } = render(<JobQuestion job={asking()} />);
    await userEvent.click(screen.getByRole("button", { name: /Change/ }));
    const next = asking();
    next.question = { ...next.question!, id: "q-2" };
    rerender(<JobQuestion job={next} />);
    expect(screen.getByRole("button", { name: /Change/ })).toBeEnabled();
  });

  it("has no field when compact", () => {
    render(<JobQuestion job={asking()} compact />);
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.getAllByRole("button")).toHaveLength(2);
  });
});
