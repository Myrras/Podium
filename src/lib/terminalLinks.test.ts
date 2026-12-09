import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./links", () => ({ openExternalLink: vi.fn() }));
vi.mock("../ipc/commands", () => ({
  processAttach: vi.fn().mockResolvedValue(undefined),
  processResize: vi.fn().mockResolvedValue(undefined),
  processWrite: vi.fn().mockResolvedValue(undefined),
  toIpcError: (e: unknown) => ({ kind: "unknown", message: String(e) }),
}));

import { openExternalLink } from "./links";
import { isOpenableLink, openTerminalLink } from "./terminalLinks";
import { acquireTerminal, disposeTerminal } from "./terminalRegistry";

beforeEach(() => {
  vi.mocked(openExternalLink).mockClear();
});

describe("isOpenableLink", () => {
  it("accepts absolute http(s) URLs", () => {
    expect(isOpenableLink("https://example.com/pr/1")).toBe(true);
    expect(isOpenableLink("http://localhost:3000")).toBe(true);
  });

  it("refuses other schemes and non-URLs", () => {
    expect(isOpenableLink("file:///etc/passwd")).toBe(false);
    expect(isOpenableLink("javascript:alert(1)")).toBe(false);
    expect(isOpenableLink("vscode://open")).toBe(false);
    expect(isOpenableLink("not a url")).toBe(false);
    expect(isOpenableLink("")).toBe(false);
  });
});

describe("openTerminalLink", () => {
  it("opens http(s) links in the OS browser", () => {
    openTerminalLink("https://example.com");
    expect(openExternalLink).toHaveBeenCalledWith("https://example.com");
  });

  it("never opens a refused link", () => {
    openTerminalLink("file:///tmp/x");
    expect(openExternalLink).not.toHaveBeenCalled();
  });
});

// The regression: xterm's default OSC 8 handler used confirm() +
// window.open(), which does nothing in Tauri's webview.
describe("terminal link handler", () => {
  it("routes OSC 8 hyperlinks to the OS browser", () => {
    const terminal = acquireTerminal("proc-links", {
      fontSize: 13,
      fontFamily: "monospace",
      theme: {},
    });
    try {
      const handler = terminal.options.linkHandler;
      expect(handler).toBeTruthy();
      handler?.activate(
        new MouseEvent("click"),
        "https://example.com/docs",
        undefined as never,
      );
      expect(openExternalLink).toHaveBeenCalledWith("https://example.com/docs");
    } finally {
      disposeTerminal("proc-links");
    }
  });
});
