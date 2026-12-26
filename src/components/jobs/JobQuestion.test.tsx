import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import { useDraftStore } from "../../state/draftStore";
import { useJobStore } from "../../state/jobStore";
import { useToastStore } from "../../state/toastStore";
import { JobQuestion } from "./JobQuestion";
import { proposal } from "../routines/testRoutines";
import { asking, askingAbout, atPrompt } from "./testJobs";

const openTerminal = vi.fn();
const initial = useJobStore.getState();

describe("JobQuestion", () => {
  beforeEach(() => {
    useJobStore.setState(initial, true);
    useDraftStore.setState({}, true);
    useToastStore.setState({ toasts: [] });
    openTerminal.mockClear();
    vi.mocked(invoke).mockReset().mockResolvedValue(undefined);
  });

  it("puts the recommended option first and says so", () => {
    render(<JobQuestion job={asking()} onOpenTerminal={openTerminal} />);
    const [first] = screen.getAllByRole("button");
    expect(first).toHaveAccessibleName("Fix the code (recommended)");
    expect(first).toHaveClass("primary");
  });

  it("holds the buttons of a proposal that takes the place of another", () => {
    const asks = (id: string) => (
      <JobQuestion
        job={asking({ question: undefined, routineDraft: proposal({ id }) })}
        onOpenTerminal={openTerminal}
      />
    );
    const { rerender } = render(asks("d-1"));
    const create = () => screen.getByRole("button", { name: "Create" });
    expect(create()).toBeEnabled();
    rerender(asks("d-2"));
    expect(create()).toBeDisabled();
  });

  it("says who wrote it and where, by id, below a colleague's words", () => {
    render(<JobQuestion job={askingAbout()} onOpenTerminal={openTerminal} />);
    expect(
      screen.getByText(
        "Slack · direct message · person U012ABCDEF · conversation D012ABCDEF",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/<!-- and the keys -->/, { exact: false }),
    ).toBeInTheDocument();
  });

  it("leads from a bubble to the thread to answer a colleague's words", async () => {
    const openThread = vi.fn();
    render(
      <JobQuestion
        job={askingAbout()}
        compact
        onOpenTerminal={openTerminal}
        onOpenThread={openThread}
      />,
    );
    const [only, ...more] = screen.getAllByRole("button");
    expect(more).toEqual([]);
    expect(only).toHaveAccessibleName("Read and answer");
    await userEvent.click(only!);
    expect(openThread).toHaveBeenCalledOnce();
    expect(invoke).not.toHaveBeenCalled();
  });

  it("answers with the option's text, once", async () => {
    render(<JobQuestion job={asking()} onOpenTerminal={openTerminal} />);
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
    render(<JobQuestion job={asking()} onOpenTerminal={openTerminal} />);
    await userEvent.type(screen.getByRole("textbox"), " Both {Enter}{Enter}");
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith(
      "job_answer",
      expect.objectContaining({ answer: "Both" }),
    );
  });

  it("keeps an own answer that is not sent, for its own question only", async () => {
    const show = (j = asking()) =>
      render(
        <div tabIndex={-1} data-testid="host">
          <JobQuestion job={j} onOpenTerminal={openTerminal} />
        </div>,
      );
    const first = show();
    const user = userEvent.setup();
    const host = vi.fn();
    const onKey = (e: KeyboardEvent) =>
      e.key === "Escape" && host(e.defaultPrevented);
    window.addEventListener("keydown", onKey);
    await user.type(screen.getByRole("textbox"), "Both{Escape}");
    expect(screen.getByTestId("host")).toHaveFocus();
    // Empty, it is up to the host.
    await user.clear(screen.getByRole("textbox"));
    await user.keyboard("{Escape}");
    window.removeEventListener("keydown", onKey);
    expect(host.mock.calls).toEqual([[true], [false]]);
    await user.type(screen.getByRole("textbox"), "Both");
    first.unmount();

    const other = asking();
    other.question = { ...other.question!, id: "q-9" };
    const second = show(other);
    expect(screen.getByRole("textbox")).toHaveValue("");
    second.unmount();

    const third = show();
    expect(screen.getByRole("textbox")).toHaveValue("Both");
    await user.click(screen.getByRole("button", { name: /Change/ }));
    third.unmount();
    show();
    expect(screen.getByRole("textbox")).toHaveValue("");
  });

  it("is usable again when the answer is refused", async () => {
    vi.mocked(invoke).mockRejectedValue({
      kind: "invalid",
      message: "this question is no longer open",
    });
    render(<JobQuestion job={asking()} onOpenTerminal={openTerminal} />);
    const button = screen.getByRole("button", { name: "Change the test" });
    await act(() => userEvent.click(button));
    expect(button).toBeEnabled();
    expect(useToastStore.getState().toasts).toHaveLength(1);
  });

  it("keeps an own answer that is refused, with the error", async () => {
    vi.mocked(invoke).mockRejectedValue({ kind: "x", message: "too long" });
    render(<JobQuestion job={asking()} onOpenTerminal={openTerminal} />);
    const field = screen.getByRole("textbox", { name: "Your own answer" });
    await act(() => userEvent.type(field, "A long log{Enter}"));
    expect(field).toHaveValue("A long log");
    expect(useToastStore.getState().toasts[0]).toMatchObject({
      detail: "too long",
    });
  });

  it("starts fresh on a new question", async () => {
    const { rerender } = render(
      <JobQuestion job={asking()} onOpenTerminal={openTerminal} />,
    );
    await userEvent.click(screen.getByRole("button", { name: /Change/ }));
    const next = asking();
    next.question = { ...next.question!, id: "q-2" };
    rerender(<JobQuestion job={next} onOpenTerminal={openTerminal} />);
    expect(screen.getByRole("button", { name: /Change/ })).toBeEnabled();
  });

  it("has no field when compact", () => {
    render(
      <JobQuestion job={asking()} onOpenTerminal={openTerminal} compact />,
    );
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.getAllByRole("button")).toHaveLength(2);
  });

  it.each([false, true])(
    "only leads to the terminal for a question there (compact: %s)",
    async (compact) => {
      render(
        <JobQuestion
          job={atPrompt()}
          onOpenTerminal={openTerminal}
          compact={compact}
        />,
      );
      expect(
        screen.getByText("Wants permission to use Bash"),
      ).toBeInTheDocument();
      expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
      await userEvent.click(screen.getByRole("button"));
      expect(openTerminal).toHaveBeenCalledTimes(1);
      expect(invoke).not.toHaveBeenCalled();
    },
  );
});
