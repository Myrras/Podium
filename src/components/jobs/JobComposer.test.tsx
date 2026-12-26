import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import { useDraftStore } from "../../state/draftStore";
import { useJobStore } from "../../state/jobStore";
import { useToastStore } from "../../state/toastStore";
import { JobComposer } from "./JobComposer";
import { job } from "./testJobs";

const initial = useJobStore.getState();
const line = () => screen.getByRole("textbox", { name: "Give a job" });

describe("JobComposer", () => {
  beforeEach(() => {
    useJobStore.setState(initial, true);
    useDraftStore.setState({}, true);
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
    expect(useToastStore.getState().toasts[0]).toMatchObject({ detail: "no" });
  });

  it("keeps the text and the files when the panel closes, until they are sent", async () => {
    const first = render(<JobComposer />);
    await userEvent.type(line(), "See the note");
    const files = [new File(["hello"], "note.txt", { type: "text/plain" })];
    fireEvent.paste(line(), { clipboardData: { files } });
    await screen.findByText("note.txt");
    first.unmount();

    const second = render(<JobComposer />);
    expect(line()).toHaveValue("See the note");
    expect(screen.getByText("note.txt")).toBeInTheDocument();
    await userEvent.type(line(), "{Enter}");
    expect(invoke).toHaveBeenCalledWith(
      "job_create",
      expect.objectContaining({
        text: "See the note",
        attachments: [expect.objectContaining({ name: "note.txt" })],
      }),
    );
    second.unmount();
    render(<JobComposer />);
    expect(line()).toHaveValue("");
    expect(screen.queryByText("note.txt")).toBeNull();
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

  it("names every file past the fifth, also of two drops at once", async () => {
    render(<JobComposer />);
    const texts = (...names: string[]) =>
      names.map((name) => new File(["x"], name, { type: "text/plain" }));
    const unreadable = texts("gone.txt")[0];
    unreadable.text = () => Promise.reject(new Error("gone"));
    fireEvent.drop(line(), {
      dataTransfer: {
        files: [unreadable, ...texts("1.txt", "2.txt", "3.txt", "4.txt")],
      },
    });
    await screen.findByText("4.txt");
    fireEvent.drop(line(), {
      dataTransfer: { files: texts("a.txt", "b.txt", "c.txt") },
    });
    fireEvent.paste(line(), {
      clipboardData: { files: texts("d.txt", "e.txt") },
    });
    const toasts = () =>
      useToastStore
        .getState()
        .toasts.map((t) => t.detail)
        .join();
    await waitFor(() =>
      expect(useToastStore.getState().toasts).toHaveLength(3),
    );
    expect(toasts()).toContain("gone.txt");
    const shown = screen
      .getAllByRole("button", { name: /^Remove/ })
      .map((b) => b.getAttribute("aria-label")!.slice("Remove ".length));
    expect(shown).toHaveLength(5);
    for (const name of ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"])
      expect(toasts().includes(name)).toBe(!shown.includes(name));

    // Room again.
    await userEvent.click(screen.getByRole("button", { name: "Remove 1.txt" }));
    fireEvent.paste(line(), { clipboardData: { files: texts("f.txt") } });
    await screen.findByText("f.txt");
  });
});
