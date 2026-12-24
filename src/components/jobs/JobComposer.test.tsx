import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import { useJobStore } from "../../state/jobStore";
import { useToastStore } from "../../state/toastStore";
import { JobComposer } from "./JobComposer";
import { job } from "./testJobs";

const initial = useJobStore.getState();
const line = () => screen.getByRole("textbox", { name: "Give a job" });

describe("JobComposer", () => {
  beforeEach(() => {
    useJobStore.setState(initial, true);
    useToastStore.setState({ toasts: [] });
    vi.mocked(invoke).mockReset().mockResolvedValue(job());
  });

  it("creates with Enter and clears", async () => {
    const onCreated = vi.fn();
    render(<JobComposer projectId="proj-1" onCreated={onCreated} autoFocus />);
    expect(line()).toHaveFocus();
    await userEvent.keyboard("Fix it{Enter}");
    expect(invoke).toHaveBeenCalledWith("job_create", {
      text: "Fix it",
      projectId: "proj-1",
      attachments: [],
    });
    expect(line()).toHaveValue("");
    expect(onCreated).toHaveBeenCalledWith("job-1");
  });

  it("creates once and keeps the text when refused", async () => {
    let fail: (e: unknown) => void = () => {};
    vi.mocked(invoke).mockReturnValue(
      new Promise((_, reject) => (fail = reject)),
    );
    render(<JobComposer />);
    await userEvent.type(line(), "Fix it{Enter}{Enter}");
    expect(invoke).toHaveBeenCalledTimes(1);
    fail({ kind: "x", message: "no" });
    await waitFor(() => expect(line()).not.toHaveAttribute("readonly"));
    expect(line()).toHaveValue("Fix it");
  });

  it("takes pasted and dropped files and refuses others", async () => {
    render(<JobComposer />);
    fireEvent.paste(line(), {
      clipboardData: {
        files: [new File(["hello"], "note.txt", { type: "text/plain" })],
      },
    });
    await screen.findByText("note.txt");
    fireEvent.drop(line(), {
      dataTransfer: {
        files: [
          new File(["x"], "shot.png", { type: "image/png" }),
          new File(["x"], "app.bin", { type: "application/octet-stream" }),
        ],
      },
    });
    await screen.findByText("shot.png");
    await waitFor(() =>
      expect(useToastStore.getState().toasts).toHaveLength(1),
    );
    await userEvent.type(line(), "Look{Enter}");
    expect(vi.mocked(invoke).mock.calls[0][1]).toMatchObject({
      attachments: [
        { kind: "text", name: "note.txt", text: "hello" },
        { kind: "image", name: "shot.png", mediaType: "image/png" },
      ],
    });
    expect(screen.queryByText("note.txt")).not.toBeInTheDocument();
  });
});
