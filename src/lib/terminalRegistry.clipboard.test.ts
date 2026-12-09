import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("../ipc/commands", () => ({
  processAttach: vi.fn().mockResolvedValue(undefined),
  processResize: vi.fn().mockResolvedValue(undefined),
  processWrite: vi.fn().mockResolvedValue(undefined),
  toIpcError: (e: unknown) => ({ kind: "unknown", message: String(e) }),
}));

import { acquireTerminal, disposeTerminal } from "./terminalRegistry";

const options = { fontSize: 13, fontFamily: "monospace", theme: {} };

function write(
  terminal: { write(d: string, cb: () => void): void },
  d: string,
) {
  return new Promise<void>((resolve) => terminal.write(d, resolve));
}

// The regression: TUIs with mouse tracking (Claude Code) copy their own
// selection with OSC 52, which xterm dropped — nothing reached the clipboard.
describe("terminal OSC 52 clipboard", () => {
  afterEach(() => {
    disposeTerminal("proc-clip");
    vi.unstubAllGlobals();
  });

  it("puts an OSC 52 write on the clipboard and refuses a read", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });
    const terminal = acquireTerminal("proc-clip", options);

    await write(terminal, `\x1b]52;c;${btoa("copied line")}\x07`);
    expect(writeText).toHaveBeenCalledWith("copied line");

    writeText.mockClear();
    await write(terminal, "\x1b]52;c;?\x07");
    expect(writeText).not.toHaveBeenCalled();
  });
});
