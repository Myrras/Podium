/**
 * Unsent comment text of the to-do pane, kept outside it: closing a Floor
 * popover (or switching to-dos) unmounts or resets the pane. Memory only.
 */

import type { CommentId, TodoId } from "../ipc/types";

export const newCommentDrafts = new Map<TodoId, string>();
export const editCommentDrafts = new Map<CommentId, string>();

/** Stores what is typed; emptied text drops the draft. */
export function keepDraft<K>(
  drafts: Map<K, string>,
  key: K,
  text: string,
): void {
  drafts.delete(key); // re-inserted, so the last typed is the last key
  if (text) drafts.set(key, text);
}
