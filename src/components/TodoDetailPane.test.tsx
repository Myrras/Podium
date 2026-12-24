import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

// The stores pull in the IPC layer; jsdom has no Tauri bridge.
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve([])),
  Channel: class {
    onmessage: (message: unknown) => void = () => undefined;
  },
}));

const { openUrlMock } = vi.hoisted(() => ({ openUrlMock: vi.fn() }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: openUrlMock }));

import type { TodoComment, TodoInfo } from "../ipc/types";
import { editCommentDrafts, newCommentDrafts } from "../lib/commentDrafts";
import { useLayoutStore } from "../state/layoutStore";
import { useTodoStore } from "../state/todoStore";
import { Popover } from "./Popover";
import { TodoDetailPane } from "./TodoDetailPane";

const initialTodo = useTodoStore.getState();
const initialLayout = useLayoutStore.getState();

const PROJECT = "proj-1";
const TODO = "todo-1";

function comment(overrides: Partial<TodoComment> = {}): TodoComment {
  return {
    id: "comment-1",
    author: "claude",
    text: "Started on the export.",
    createdAt: "2024-04-03T13:00:00Z",
    editedAt: null,
    ...overrides,
  };
}

function todo(overrides: Partial<TodoInfo> = {}): TodoInfo {
  return {
    id: TODO,
    projectId: PROJECT,
    text: "Wire the export button",
    description: "Add a CSV export to the reports view.",
    done: false,
    createdAt: "2024-04-03T12:00:00Z",
    doneAt: null,
    archived: false,
    archivedAt: null,
    links: [],
    comments: [],
    assignedAgent: null,
    ...overrides,
  };
}

/** Seed the todo store with one to-do and spy-able mutation actions. */
function seed(overrides: Partial<TodoInfo> = {}) {
  const updateTodo = vi.fn(() => Promise.resolve(null));
  const commentTodo = vi.fn(() => Promise.resolve(null));
  const editComment = vi.fn(() => Promise.resolve(null));
  const removeComment = vi.fn(() => Promise.resolve(null));
  const removeLink = vi.fn(() => Promise.resolve(null));
  const setTodoDone = vi.fn(() => Promise.resolve());
  useTodoStore.setState(
    {
      ...initialTodo,
      todosByProject: { [PROJECT]: [todo(overrides)] },
      updateTodo,
      commentTodo,
      editComment,
      removeComment,
      removeLink,
      setTodoDone,
    },
    true,
  );
  return {
    updateTodo,
    commentTodo,
    editComment,
    removeComment,
    removeLink,
    setTodoDone,
  };
}

describe("TodoDetailPane", () => {
  beforeEach(() => {
    useTodoStore.setState(initialTodo, true);
    useLayoutStore.setState(initialLayout, true);
    openUrlMock.mockClear();
    newCommentDrafts.clear();
    editCommentDrafts.clear();
  });

  it("renders the to-do title, description, and comments", () => {
    seed({ comments: [comment()] });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    expect(screen.getByText("Wire the export button")).toBeInTheDocument();
    expect(
      screen.getByDisplayValue("Add a CSV export to the reports view."),
    ).toBeInTheDocument();
    expect(screen.getByText("claude")).toBeInTheDocument();
    expect(screen.getByText("Started on the export.")).toBeInTheDocument();
  });

  it("renders comment text as markdown", () => {
    seed({
      comments: [comment({ text: "Done **bold** and `code`." })],
    });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    expect(screen.getByText("bold").tagName).toBe("STRONG");
    expect(screen.getByText("code").tagName).toBe("CODE");
  });

  it("marks edited comments", () => {
    seed({
      comments: [comment({ editedAt: "2024-04-03T14:00:00Z" })],
    });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    expect(screen.getByText(/edited/)).toBeInTheDocument();
  });

  it("edits a comment via the inline editor", () => {
    const { editComment } = seed({ comments: [comment()] });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.click(screen.getByLabelText("Edit comment"));
    fireEvent.change(screen.getByRole("textbox", { name: "Edit comment" }), {
      target: { value: "Finished the export." },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(editComment).toHaveBeenCalledWith(
      PROJECT,
      TODO,
      "comment-1",
      "Finished the export.",
    );
  });

  it("deletes a comment after confirming", () => {
    const { removeComment } = seed({ comments: [comment()] });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    // First click asks for confirmation; nothing removed yet.
    fireEvent.click(screen.getByLabelText("Delete comment"));
    expect(removeComment).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(removeComment).toHaveBeenCalledWith(PROJECT, TODO, "comment-1");
  });

  it("shows the empty-comments hint when there are none", () => {
    seed();
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    expect(
      screen.getByText("No comments yet. Add one to track progress."),
    ).toBeInTheDocument();
  });

  it("autosaves the description after a typing pause (no Save button)", async () => {
    vi.useFakeTimers();
    try {
      const { updateTodo } = seed();
      render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

      fireEvent.change(
        screen.getByDisplayValue("Add a CSV export to the reports view."),
        { target: { value: "Export to CSV and XLSX." } },
      );
      // No Save button anymore — persistence is automatic.
      expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
      expect(updateTodo).not.toHaveBeenCalled();

      await vi.advanceTimersByTimeAsync(800);
      expect(updateTodo).toHaveBeenCalledWith(PROJECT, TODO, {
        description: "Export to CSV and XLSX.",
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("flushes a pending description edit on blur", () => {
    const { updateTodo } = seed();
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    const textarea = screen.getByDisplayValue(
      "Add a CSV export to the reports view.",
    );
    fireEvent.change(textarea, { target: { value: "Export to CSV." } });
    fireEvent.blur(textarea);

    expect(updateTodo).toHaveBeenCalledWith(PROJECT, TODO, {
      description: "Export to CSV.",
    });
  });

  it("flushes a pending description edit on unmount", () => {
    const { updateTodo } = seed();
    const { unmount } = render(
      <TodoDetailPane projectId={PROJECT} todoId={TODO} />,
    );

    fireEvent.change(
      screen.getByDisplayValue("Add a CSV export to the reports view."),
      { target: { value: "Half-typed edit" } },
    );
    unmount();

    expect(updateTodo).toHaveBeenCalledWith(PROJECT, TODO, {
      description: "Half-typed edit",
    });
  });

  it("renames the to-do via the header edit button and Enter", () => {
    const { updateTodo } = seed();
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.click(screen.getByRole("button", { name: "Edit title" }));
    const input = screen.getByRole("textbox", { name: "Edit title" });
    fireEvent.change(input, { target: { value: "Ship the export" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(updateTodo).toHaveBeenCalledWith(PROJECT, TODO, {
      text: "Ship the export",
    });
  });

  it("saves a title edit when a popover close blurs it", () => {
    const { updateTodo } = seed();
    const anchor = document.createElement("button");
    document.body.append(anchor);
    const onClose = vi.fn();
    render(
      <Popover anchor={anchor} onClose={onClose}>
        <TodoDetailPane projectId={PROJECT} todoId={TODO} />
      </Popover>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Edit title" }));
    const input = screen.getByRole("textbox", { name: "Edit title" });
    input.focus();
    fireEvent.change(input, { target: { value: " Ship the export " } });
    fireEvent.click(screen.getByRole("button", { name: "Close" }));

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(updateTodo).toHaveBeenCalledWith(PROJECT, TODO, {
      text: "Ship the export",
    });
  });

  it("does not save a title edit cancelled with Escape, nor on the blur after it", () => {
    const { updateTodo } = seed();
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.click(screen.getByRole("button", { name: "Edit title" }));
    const input = screen.getByRole("textbox", { name: "Edit title" });
    fireEvent.change(input, { target: { value: "Nope" } });
    // Chromium blurs the input as Esc removes it: both land in one batch.
    act(() => {
      fireEvent.keyDown(input, { key: "Escape" });
      fireEvent.blur(input);
    });

    expect(updateTodo).not.toHaveBeenCalled();
  });

  it("cancels a comment edit on Escape and marks the key handled", () => {
    const { editComment } = seed({ comments: [comment()] });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.click(screen.getByLabelText("Edit comment"));
    const box = screen.getByRole("textbox", { name: "Edit comment" });
    expect(fireEvent.keyDown(box, { key: "Escape" })).toBe(false);
    expect(screen.queryByRole("textbox", { name: "Edit comment" })).toBeNull();
    expect(editComment).not.toHaveBeenCalled();
  });

  it("cancels a title edit on Escape without saving", () => {
    const { updateTodo } = seed();
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.click(screen.getByRole("button", { name: "Edit title" }));
    const input = screen.getByRole("textbox", { name: "Edit title" });
    fireEvent.change(input, { target: { value: "Nope" } });
    fireEvent.keyDown(input, { key: "Escape" });

    expect(updateTodo).not.toHaveBeenCalled();
    expect(screen.getByText("Wire the export button")).toBeInTheDocument();
  });

  it("adds a comment via the composer", () => {
    const { commentTodo } = seed();
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.change(screen.getByPlaceholderText("Add a comment…"), {
      target: { value: "Reviewed the design." },
    });
    fireEvent.click(screen.getByRole("button", { name: "Comment" }));

    expect(commentTodo).toHaveBeenCalledWith(
      PROJECT,
      TODO,
      "Reviewed the design.",
    );
  });

  it("toggles done from the header checkbox", () => {
    const { setTodoDone } = seed();
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.click(
      screen.getByLabelText('Mark "Wire the export button" as done'),
    );
    expect(setTodoDone).toHaveBeenCalledWith(PROJECT, TODO, true);
  });

  it("closes the pane via the close button", () => {
    const clearOpenTodo = vi.fn();
    seed();
    useLayoutStore.setState({ clearOpenTodo });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    fireEvent.click(screen.getByLabelText("Close to-do"));
    expect(clearOpenTodo).toHaveBeenCalled();
  });

  it("closes itself when the to-do no longer exists", () => {
    const clearOpenTodo = vi.fn();
    useTodoStore.setState(
      { ...initialTodo, todosByProject: { [PROJECT]: [] } },
      true,
    );
    useLayoutStore.setState({ clearOpenTodo });
    const { container } = render(
      <TodoDetailPane projectId={PROJECT} todoId={TODO} />,
    );

    expect(container).toBeEmptyDOMElement();
    expect(clearOpenTodo).toHaveBeenCalled();
  });

  it("renders pinned links and removes one via its (x)", () => {
    const { removeLink } = seed({
      links: [
        {
          id: "link-1",
          label: "#42 Fix login",
          url: "https://gitlab.example.com/acme/web/-/issues/42",
          createdAt: "2024-04-03T12:00:00Z",
        },
      ],
    });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    const anchor = screen.getByRole("link", { name: "#42 Fix login" });
    expect(anchor).toHaveAttribute(
      "href",
      "https://gitlab.example.com/acme/web/-/issues/42",
    );

    fireEvent.click(
      screen.getByRole("button", { name: "Remove link #42 Fix login" }),
    );
    expect(removeLink).toHaveBeenCalledWith(PROJECT, TODO, "link-1");
  });

  it("opens a pinned link via the OS default browser instead of navigating the webview", () => {
    seed({
      links: [
        {
          id: "link-1",
          label: "#42 Fix login",
          url: "https://gitlab.example.com/acme/web/-/issues/42",
          createdAt: "2024-04-03T12:00:00Z",
        },
      ],
    });
    render(<TodoDetailPane projectId={PROJECT} todoId={TODO} />);

    const anchor = screen.getByRole("link", { name: "#42 Fix login" });
    const event = fireEvent.click(anchor);

    expect(event).toBe(false); // preventDefault() was called, so the webview never navigates
    expect(openUrlMock).toHaveBeenCalledWith(
      "https://gitlab.example.com/acme/web/-/issues/42",
    );
  });

  it("calls onClose instead of clearing the open to-do", () => {
    seed();
    const onClose = vi.fn();
    const clear = vi.fn();
    useLayoutStore.setState({ clearOpenTodo: clear } as never);
    render(
      <TodoDetailPane projectId={PROJECT} todoId={TODO} onClose={onClose} />,
    );
    fireEvent.click(screen.getByLabelText("Close to-do"));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(clear).not.toHaveBeenCalled();
  });

  const pane = (todoId = TODO) => (
    <TodoDetailPane projectId={PROJECT} todoId={todoId} />
  );
  const composer = () => screen.getByPlaceholderText("Add a comment…");
  const editor = () => screen.queryByRole("textbox", { name: "Edit comment" });
  const type = (box: HTMLElement, value: string) =>
    fireEvent.change(box, { target: { value } });

  it("keeps a new comment being typed, per to-do", () => {
    seed();
    useTodoStore.setState({
      todosByProject: { [PROJECT]: [todo(), todo({ id: "todo-2" })] },
    });
    const first = render(pane());
    type(composer(), "Half a thought");
    first.rerender(pane("todo-2"));
    expect(composer()).toHaveValue("");
    first.unmount();

    render(pane());
    expect(composer()).toHaveValue("Half a thought");
  });

  it("drops the new-comment draft once sent or emptied", async () => {
    const { commentTodo } = seed();
    commentTodo.mockResolvedValue(todo() as never);
    const first = render(pane());
    type(composer(), "Sent");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Comment" }));
    });
    first.unmount();
    const second = render(pane());
    expect(composer()).toHaveValue("");

    type(composer(), "Never mind");
    type(composer(), "");
    second.unmount();
    render(pane());
    expect(composer()).toHaveValue("");
  });

  it("reopens the comment edit typed in last", () => {
    seed({
      comments: [comment(), comment({ id: "comment-2", text: "Second." })],
    });
    const first = render(pane());
    fireEvent.click(screen.getAllByLabelText("Edit comment")[0]!);
    type(editor()!, "First, reworded");
    // The first comment's edit buttons are hidden while it is being edited.
    fireEvent.click(screen.getByRole("button", { name: "Edit comment" }));
    type(editor()!, "Second, reworded");
    first.unmount();

    render(pane());
    expect(editor()).toHaveValue("Second, reworded");
  });

  it.each(["Cancel", "Save", "emptied"])(
    "drops the edit draft on %s",
    async (how) => {
      const { editComment } = seed({ comments: [comment()] });
      editComment.mockResolvedValue(todo() as never);
      const first = render(pane());
      fireEvent.click(screen.getByLabelText("Edit comment"));
      type(editor()!, "Reworded");
      if (how === "emptied") type(editor()!, "");
      else
        await act(async () => {
          fireEvent.click(screen.getByRole("button", { name: how }));
        });
      first.unmount();

      render(pane());
      expect(editor()).toBeNull();
    },
  );
});
