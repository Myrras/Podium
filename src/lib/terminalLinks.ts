/**
 * Clickable links in the xterm.js terminals.
 *
 * Two kinds of link reach a terminal:
 *
 * - **OSC 8 hyperlinks**, which programs such as Claude Code emit
 *   (`ESC ] 8 ; ; <url> ST text ESC ] 8 ; ; ST`). xterm.js detects these
 *   itself, but its default handler asks `confirm()` and then calls
 *   `window.open()`, a new-window request Tauri's webview has no handler
 *   for. So clicking did nothing.
 * - **Plain URLs** in the output, which xterm.js only detects with the
 *   web-links addon.
 *
 * Both now go to the OS default browser through `openExternalLink`
 * (`tauri-plugin-opener`), and only for `http`/`https`: a program writing to
 * the terminal must not be able to get a `file:`, `javascript:` or custom
 * scheme URL launched by a click.
 */

import type { Terminal } from "@xterm/xterm";
import { WebLinksAddon } from "@xterm/addon-web-links";

import { openExternalLink } from "./links";

/** Whether a terminal link may be opened: absolute `http(s)` URLs only. */
export function isOpenableLink(uri: string): boolean {
  try {
    const { protocol } = new URL(uri);
    return protocol === "http:" || protocol === "https:";
  } catch {
    return false;
  }
}

/** Open a link clicked in a terminal, if it is safe to (see above). */
export function openTerminalLink(uri: string): void {
  if (isOpenableLink(uri)) openExternalLink(uri);
}

/** Make OSC 8 hyperlinks and plain URLs in `terminal` clickable. */
export function installLinks(terminal: Terminal): void {
  terminal.options.linkHandler = {
    activate: (_event, uri) => openTerminalLink(uri),
  };
  terminal.loadAddon(new WebLinksAddon((_event, uri) => openTerminalLink(uri)));
}
