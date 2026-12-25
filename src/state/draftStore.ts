/**
 * What the user typed and did not send or save yet, kept outside the field:
 * closing a thread, the panel or a dialog unmounts it. Memory only.
 */

import { create } from "zustand";

export const useDraftStore = create<Record<string, unknown>>(() => ({}));

/** Without a value the draft is dropped. */
export function keepDraft(key: string, value: unknown): void {
  useDraftStore.setState({ [key]: value });
}

/** One draft and how to keep it; `empty` while there is none. */
export function useDraft<T>(key: string, empty: T) {
  const draft = useDraftStore((s) => s[key] as T | undefined);
  const keep = (value: T | undefined) => keepDraft(key, value);
  return [draft ?? empty, keep] as const;
}
