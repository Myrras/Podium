import { useEffect, type RefObject } from "react";

/** Grow a textarea with its text, up to the CSS max-height. */
export function useAutoGrow(
  ref: RefObject<HTMLTextAreaElement | null>,
  value: string,
) {
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "auto";
    // scrollHeight leaves the border out.
    const border = el.offsetHeight - el.clientHeight;
    if (el.scrollHeight) el.style.height = `${el.scrollHeight + border}px`;
  }, [ref, value]);
}
