/**
 * Work-area pane for an opened to-do: a header (editable title, done toggle,
 * close) over the description (what the to-do is about; edits save
 * automatically) and the comment thread (progress notes from you and agents)
 * with a composer. The description and comments also change from agents over
 * MCP, so the pane reads the live to-do from the store by id and reflects
 * `todo:changed` refreshes while open.
 */

import { useEffect, useRef, useState } from "react";

import type { CommentId, ProjectId, TodoId, TodoInfo } from "../ipc/types";
import {
  editCommentDrafts,
  keepDraft,
  newCommentDrafts,
} from "../lib/commentDrafts";
import { formatTime } from "../lib/dateFormat";
import { openExternalLink } from "../lib/links";
import { textPreview } from "../lib/textPreview";
import { useLayoutStore } from "../state/layoutStore";
import { useTodoStore } from "../state/todoStore";
import { CopyIdButton } from "./CopyIdButton";
import {
  CloseIcon,
  CommentIcon,
  DeleteIcon,
  EditIcon,
  LinkIcon,
  TodoIcon,
} from "./icons";
import { Markdown } from "./Markdown";
import { PopoverSlot, useInPopover } from "./Popover";
import styles from "./TodoDetailPane.module.css";

const NO_TODOS: TodoInfo[] = [];

export function TodoDetailPane({
  projectId,
  todoId,
  onClose,
}: {
  projectId: ProjectId;
  todoId: TodoId;
  /** Replaces the sidebar's `clearOpenTodo` (Floor popover). */
  onClose?: () => void;
}) {
  const todo = useTodoStore((s) =>
    (s.todosByProject[projectId] ?? NO_TODOS).find((t) => t.id === todoId),
  );
  const updateTodo = useTodoStore((s) => s.updateTodo);
  const commentTodo = useTodoStore((s) => s.commentTodo);
  const editComment = useTodoStore((s) => s.editComment);
  const removeComment = useTodoStore((s) => s.removeComment);
  const removeLink = useTodoStore((s) => s.removeLink);
  const setTodoDone = useTodoStore((s) => s.setTodoDone);
  const clearOpenTodo = useLayoutStore((s) => s.clearOpenTodo);
  const close = onClose ?? clearOpenTodo;
  // In a Floor popover the title row moves into the popover's header, whose
  // back and × replace the pane's own close.
  const docked = useInPopover();

  const [description, setDescription] = useState("");
  const [comment, setComment] = useState("");
  const [busy, setBusy] = useState(false);
  // The comment currently open for editing / awaiting delete confirmation
  // (at most one at a time), plus the in-progress edit text.
  const [editingId, setEditingId] = useState<CommentId | null>(null);
  const [editText, setEditText] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<CommentId | null>(
    null,
  );
  // In-place title editing (mirrors the sidebar's process rename).
  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState("");
  const titleInputRef = useRef<HTMLInputElement>(null);
  // A typed title not yet committed, null once committed or cancelled: the
  // blur after Enter or Esc (Chromium blurs the input as it goes) saves nothing.
  const pendingTitle = useRef<string | null>(null);
  const savedRef = useRef<string>("");
  const seededFor = useRef<TodoId | null>(null);

  // Seed the editable description whenever a different to-do opens, or the
  // stored description changes underneath us (agent edit). While our own
  // autosave is the only writer, `stored` equals `savedRef` and local typing
  // is left alone.
  const stored = todo?.description ?? "";
  useEffect(() => {
    if (seededFor.current !== todoId || stored !== savedRef.current) {
      seededFor.current = todoId;
      setDescription(stored);
      savedRef.current = stored;
    }
  }, [todoId, stored]);

  useEffect(() => {
    setComment(newCommentDrafts.get(todoId) ?? "");
    const todos = useTodoStore.getState().todosByProject[projectId] ?? NO_TODOS;
    const comments = todos.find((t) => t.id === todoId)?.comments ?? [];
    // Reopen the unsaved edit typed in last.
    const unsaved = [...editCommentDrafts.keys()]
      .reverse()
      .find((id) => comments.some((c) => c.id === id));
    setEditingId(unsaved ?? null);
    setEditText((unsaved && editCommentDrafts.get(unsaved)) ?? "");
    setConfirmDeleteId(null);
    setEditingTitle(false);
  }, [projectId, todoId]);

  useEffect(() => {
    if (editingTitle) titleInputRef.current?.select();
  }, [editingTitle]);

  // The open to-do vanished (removed here or by an agent): close the pane.
  useEffect(() => {
    if (todo === undefined) close();
  }, [todo, close]);

  const dirty = description !== savedRef.current;

  // Autosave the description: debounce keystrokes, flush on blur/unmount —
  // no Save button. Re-armed on every render so a save skipped while another
  // mutation is in flight retries on the next quiet window.
  useEffect(() => {
    if (!dirty || todo === undefined) return;
    const timer = setTimeout(() => void saveDescription(), 800);
    return () => clearTimeout(timer);
  });

  // Flush pending edits when the pane closes or switches to another to-do.
  const latest = useRef({ dirty: false, description: "" });
  latest.current = { dirty, description };
  useEffect(() => {
    return () => {
      const pending = latest.current;
      if (!pending.dirty) return;
      const { todosByProject, updateTodo: update } = useTodoStore.getState();
      // The to-do may have been removed — that's why the pane is going away.
      const exists = (todosByProject[projectId] ?? NO_TODOS).some(
        (t) => t.id === todoId,
      );
      if (!exists) return;
      void update(projectId, todoId, { description: pending.description });
    };
  }, [projectId, todoId]);

  if (todo === undefined) return null;

  const saveDescription = async () => {
    if (!dirty || busy) return;
    setBusy(true);
    const info = await updateTodo(projectId, todoId, { description });
    setBusy(false);
    // On failure, accept the local text as current rather than retrying (and
    // toasting) every debounce window; the edit stays in the box.
    savedRef.current = info ? (info.description ?? "") : description;
  };

  const startTitleEdit = () => {
    setTitleDraft(todo.text);
    setEditingTitle(true);
  };

  const commitTitle = () => {
    const next = pendingTitle.current?.trim();
    pendingTitle.current = null;
    setEditingTitle(false);
    if (!next || next === todo.text) return;
    void updateTodo(projectId, todoId, { text: next });
  };

  const addComment = async () => {
    const text = comment.trim();
    if (!text || busy) return;
    setBusy(true);
    const info = await commentTodo(projectId, todoId, text);
    setBusy(false);
    if (!info) return;
    newCommentDrafts.delete(todoId);
    setComment("");
  };

  const startEdit = (id: CommentId, text: string) => {
    setConfirmDeleteId(null);
    setEditingId(id);
    setEditText(editCommentDrafts.get(id) ?? text);
  };

  const cancelEdit = () => {
    if (editingId !== null) editCommentDrafts.delete(editingId);
    setEditingId(null);
    setEditText("");
  };

  const saveEdit = async () => {
    const text = editText.trim();
    if (!text || editingId === null || busy) return;
    setBusy(true);
    const info = await editComment(projectId, todoId, editingId, text);
    setBusy(false);
    if (info) cancelEdit();
  };

  const deleteComment = async (id: CommentId) => {
    if (busy) return;
    setBusy(true);
    await removeComment(projectId, todoId, id);
    setBusy(false);
    setConfirmDeleteId(null);
  };

  const titleRow = (
    <>
      <input
        type="checkbox"
        className={styles.checkbox}
        data-docked={docked || undefined}
        checked={todo.done}
        aria-label={`Mark "${todo.text}" as ${todo.done ? "not done" : "done"}`}
        onChange={() => void setTodoDone(projectId, todoId, !todo.done)}
      />
      {editingTitle ? (
        <input
          ref={titleInputRef}
          className={styles.nameInput}
          value={titleDraft}
          aria-label="Edit title"
          onChange={(e) => {
            setTitleDraft(e.target.value);
            pendingTitle.current = e.target.value;
          }}
          onBlur={commitTitle}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              commitTitle();
            } else if (e.key === "Escape") {
              e.preventDefault();
              pendingTitle.current = null;
              setEditingTitle(false);
            }
          }}
        />
      ) : (
        <span
          className={styles.name}
          data-done={todo.done ? "true" : undefined}
          title={textPreview(todo.text)}
          onDoubleClick={startTitleEdit}
        >
          {todo.text}
        </span>
      )}
      {!editingTitle && (
        <button
          type="button"
          className={styles.iconBtn}
          aria-label="Edit title"
          title="Edit title"
          onClick={startTitleEdit}
        >
          <EditIcon size={12} />
        </button>
      )}
      <CopyIdButton id={todoId} className={styles.iconBtn} />
    </>
  );

  return (
    <div className={styles.pane} data-docked={docked || undefined}>
      {docked ? (
        <PopoverSlot name="header">{titleRow}</PopoverSlot>
      ) : (
        <header className={styles.header}>
          <TodoIcon className={styles.kindIcon} />
          {titleRow}
          <button
            type="button"
            className={styles.closeBtn}
            aria-label="Close to-do"
            title="Close"
            onClick={close}
          >
            <CloseIcon />
          </button>
        </header>
      )}

      <div className={styles.body}>
        {todo.links.length > 0 && (
          <ul className={styles.links}>
            {todo.links.map((link) => (
              <li key={link.id} className={styles.link}>
                <LinkIcon className={styles.linkIcon} />
                <a
                  href={link.url}
                  target="_blank"
                  rel="noreferrer"
                  className={styles.linkAnchor}
                  title={link.url}
                  onClick={(e) => {
                    e.preventDefault();
                    openExternalLink(link.url);
                  }}
                >
                  {link.label}
                </a>
                <button
                  type="button"
                  className={styles.iconBtn}
                  aria-label={`Remove link ${link.label}`}
                  title="Remove link"
                  onClick={() => void removeLink(projectId, todoId, link.id)}
                >
                  <CloseIcon size={12} />
                </button>
              </li>
            ))}
          </ul>
        )}

        <section className={styles.field}>
          <div className={styles.fieldHeader}>
            <label htmlFor="todo-pane-description">Description</label>
          </div>
          <textarea
            id="todo-pane-description"
            className={styles.description}
            value={description}
            rows={10}
            placeholder="What is this to-do about?"
            onChange={(e) => setDescription(e.target.value)}
            onBlur={() => void saveDescription()}
          />
        </section>

        <section className={styles.field}>
          <label>
            <CommentIcon size={13} /> Comments
          </label>
          {todo.comments.length > 0 ? (
            <ul className={styles.comments}>
              {todo.comments.map((c) => (
                <li key={c.id} className={styles.comment}>
                  <div className={styles.commentMeta}>
                    <span className={styles.commentAuthor}>{c.author}</span>
                    <span className={styles.commentTime}>
                      {formatTime(c.createdAt)}
                      {c.editedAt ? " · edited" : ""}
                    </span>
                    {editingId !== c.id && (
                      <div className={styles.commentActions}>
                        {confirmDeleteId === c.id ? (
                          <>
                            <span className={styles.confirmLabel}>Delete?</span>
                            <button
                              type="button"
                              className={styles.confirmDelete}
                              disabled={busy}
                              onClick={() => void deleteComment(c.id)}
                            >
                              Delete
                            </button>
                            <button
                              type="button"
                              className={styles.linkBtn}
                              onClick={() => setConfirmDeleteId(null)}
                            >
                              Cancel
                            </button>
                          </>
                        ) : (
                          <>
                            <button
                              type="button"
                              className={styles.iconBtn}
                              aria-label="Edit comment"
                              title="Edit"
                              onClick={() => startEdit(c.id, c.text)}
                            >
                              <EditIcon />
                            </button>
                            <button
                              type="button"
                              className={styles.iconBtn}
                              aria-label="Delete comment"
                              title="Delete"
                              onClick={() => setConfirmDeleteId(c.id)}
                            >
                              <DeleteIcon />
                            </button>
                          </>
                        )}
                      </div>
                    )}
                  </div>
                  {editingId === c.id ? (
                    <div className={styles.editComment}>
                      <textarea
                        className={styles.commentInput}
                        value={editText}
                        rows={3}
                        aria-label="Edit comment"
                        onChange={(e) => {
                          setEditText(e.target.value);
                          keepDraft(editCommentDrafts, c.id, e.target.value);
                        }}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                            e.preventDefault();
                            void saveEdit();
                          } else if (e.key === "Escape") {
                            e.preventDefault();
                            cancelEdit();
                          }
                        }}
                      />
                      <div className={styles.editActions}>
                        <button
                          type="button"
                          className={styles.linkBtn}
                          onClick={cancelEdit}
                        >
                          Cancel
                        </button>
                        <button
                          type="button"
                          className="primary"
                          disabled={busy || !editText.trim()}
                          onClick={() => void saveEdit()}
                        >
                          Save
                        </button>
                      </div>
                    </div>
                  ) : (
                    <div className={styles.commentText}>
                      <Markdown>{c.text}</Markdown>
                    </div>
                  )}
                </li>
              ))}
            </ul>
          ) : (
            <p className={styles.empty}>
              No comments yet. Add one to track progress.
            </p>
          )}
          <form
            className={styles.addComment}
            onSubmit={(e) => {
              e.preventDefault();
              void addComment();
            }}
          >
            <textarea
              className={styles.commentInput}
              value={comment}
              rows={2}
              placeholder="Add a comment…"
              onChange={(e) => {
                setComment(e.target.value);
                keepDraft(newCommentDrafts, todoId, e.target.value);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                  e.preventDefault();
                  void addComment();
                }
              }}
            />
            <button
              type="submit"
              className="primary"
              disabled={busy || !comment.trim()}
            >
              Comment
            </button>
          </form>
        </section>
      </div>
    </div>
  );
}
