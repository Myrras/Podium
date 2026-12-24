/** Keeps the keyboard on a surface (popover, modal card) and hands it back to an opener. */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

type Ref = (el: HTMLDivElement | null) => void | (() => void);

/**
 * A ref for a `tabIndex={-1}` surface that takes the focus back when its focused
 * element is removed: WebKit drops it on <body> without a blur, and the
 * surface's key handlers go dead. Focus the user moves away (a click on
 * non-focusable content) stays away. `also` is the element's other callback ref.
 * Call `release` before a close blurs a field, so the surface does not refocus.
 */
export function useKeepFocus(also?: Ref) {
  // State, not set up in the ref: `also` may change in the commit that removes the focused element.
  const [surface, setSurface] = useState<HTMLDivElement | null>(null);
  const inside = useRef(false);
  const ref = useCallback(
    (el: HTMLDivElement | null) => {
      const off = also?.(el);
      setSurface(el);
      return () => {
        off?.();
        setSurface(null);
      };
    },
    [also],
  );
  useLayoutEffect(() => {
    if (!surface) return;
    inside.current = surface.contains(document.activeElement);
    const onFocusIn = (e: FocusEvent) => {
      inside.current = surface.contains(e.target as Node);
    };
    const onFocusOut = (e: FocusEvent) => {
      if (e.relatedTarget) return;
      const lost = e.target as Node;
      // Chromium fires this just before a removal, so look once that is done.
      queueMicrotask(() => {
        if (lost.isConnected && !surface.contains(document.activeElement))
          inside.current = false;
      });
    };
    const observer = new MutationObserver(() => {
      if (inside.current && document.activeElement === document.body)
        surface.focus({ preventScroll: true });
    });
    document.addEventListener("focusin", onFocusIn);
    surface.addEventListener("focusout", onFocusOut);
    observer.observe(surface, { childList: true, subtree: true });
    return () => {
      document.removeEventListener("focusin", onFocusIn);
      surface.removeEventListener("focusout", onFocusOut);
      observer.disconnect();
    };
  }, [surface]);
  const release = useCallback(() => {
    inside.current = false;
  }, []);
  return [ref, release] as const;
}

/**
 * On close: focus back to `opener`, but only when it is on <body> or still in
 * the closing `surface`, so whatever the close opened keeps it.
 */
export function returnFocus(
  opener: Element | null,
  surface: Element | null,
): void {
  const at = document.activeElement;
  if (at === document.body || surface?.contains(at))
    (opener as HTMLElement | null)?.focus?.({ preventScroll: true });
}

function focusSelector(selector: string): void {
  document.querySelector<HTMLElement>(selector)?.focus({ preventScroll: true });
}

/** For a click whose own button goes away: the map's Esc handler keeps working. */
export function focusFloorMap(): void {
  focusSelector("[data-floor-map]");
}

/**
 * While `open`, remembers what had the focus and gives it back on close, or to
 * `fallback` (a selector) when that is gone. Declare it before an effect that
 * moves focus in.
 */
export function useReturnFocus(open: boolean, fallback: string): void {
  useEffect(() => {
    if (!open) return;
    const opener = document.activeElement;
    return () => {
      returnFocus(opener, null);
      if (document.activeElement === document.body) focusSelector(fallback);
    };
  }, [open, fallback]);
}
