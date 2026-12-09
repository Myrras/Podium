/**
 * Clipboard support for the xterm.js terminals.
 *
 * xterm.js ships no clipboard integration of its own beyond the browser's
 * native `copy` event, and that is not enough for two cases:
 *
 * - **OSC 52.** TUIs that turn on mouse tracking (recent Claude Code
 *   versions do) handle text selection themselves, so xterm never has a
 *   selection to copy; they instead emit `ESC ] 52 ; <sel> ; <base64> BEL`
 *   asking the *terminal* to put the text on the clipboard. Without a handler
 *   xterm silently drops that sequence and nothing gets copied.
 * - **Ctrl+C on Windows/Linux.** xterm sends every Ctrl+C to the PTY as
 *   `^C`, so a mouse selection could never be copied with the keyboard.
 *   Ctrl+Shift+C always copies; plain Ctrl+C copies only while there is a
 *   selection (and otherwise still interrupts), the way Windows Terminal
 *   behaves. macOS needs none of this: Cmd+C never reaches the PTY.
 *
 * The helpers here are pure so they can be unit-tested without a renderer;
 * `terminalRegistry` wires them into each terminal.
 */

import { base64ToBytes } from "./termProtocol";

/**
 * Decode an OSC 52 payload (`<selection>;<base64>`, the part after `52;`)
 * into the text to put on the clipboard.
 *
 * Returns `null` for anything that is not a write: a `?` payload is a
 * clipboard *read* request, which we deliberately never answer — that would
 * let any process in a terminal (or any file `cat`-ed into one) read the
 * user's clipboard. An empty payload ("clear the clipboard") is ignored too.
 */
export function decodeOsc52(data: string): string | null {
  const sep = data.indexOf(";");
  if (sep < 0) return null;
  const payload = data.slice(sep + 1);
  if (payload === "" || payload === "?") return null;
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(
      base64ToBytes(payload),
    );
  } catch {
    return null; // not base64, or not UTF-8
  }
}

/** The slice of a `KeyboardEvent` the copy-shortcut check reads. */
export interface CopyKeyEvent {
  type: string;
  key: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}

/**
 * Whether a keydown is a copy shortcut, to be kept away from the PTY.
 * Ctrl+Shift+C always is (even with nothing selected it must not send `^C`);
 * plain Ctrl+C only with a selection, so it still interrupts otherwise.
 * Always `false` on macOS, where Cmd+C is handled natively.
 */
export function isCopyShortcut(
  event: CopyKeyEvent,
  hasSelection: boolean,
  isMac: boolean,
): boolean {
  if (isMac || event.type !== "keydown") return false;
  if (!event.ctrlKey || event.altKey || event.metaKey) return false;
  if (event.key.toLowerCase() !== "c") return false;
  return event.shiftKey || hasSelection;
}

/** Write text to the system clipboard, reporting failures to `onError`. */
export function writeClipboard(
  text: string,
  onError: (message: string) => void,
): void {
  if (!navigator.clipboard) {
    onError("clipboard API unavailable");
    return;
  }
  navigator.clipboard.writeText(text).catch((e: unknown) => {
    onError(e instanceof Error ? e.message : String(e));
  });
}
