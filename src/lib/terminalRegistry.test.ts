import { beforeEach, describe, expect, it, vi } from "vitest";

import { processAttach, processWrite } from "../ipc/commands";
import type { ProcessId } from "../ipc/types";
import {
  acquireTerminal,
  applyFontSizeToTerminals,
  applyThemeToTerminals,
  disposeTerminal,
  focusTerminal,
  hasTerminal,
  proposeGrid,
  readViewportText,
  reparentTerminalElement,
} from "./terminalRegistry";

vi.mock("../ipc/commands", () => ({
  processAttach: vi.fn(() => new Promise(() => {})),
  processResize: vi.fn(),
  processWrite: vi.fn(),
  toIpcError: vi.fn(),
}));

// `fitTerminal` needs a real renderer (xterm cell metrics), so we test the
// pure grid math it delegates to. The regression this guards: the proposal
// must depend only on host size and device cell size — never on the current
// grid — so refitting an unchanged host never churns the terminal.
describe("proposeGrid", () => {
  // 33 device px per row at dpr 2 = 16.5 CSS px — the fractional cell height
  // that made FitAddon's css-based math flip-flop.
  const cell = { width: 17, height: 33 };

  it("floors the grid to whole cells that fit the content box", () => {
    // 330 CSS px * dpr 2 = 660 device px = exactly 20 rows of 33.
    expect(proposeGrid(340, 330, cell, 2)).toEqual({ cols: 40, rows: 20 });
    // One CSS px less: 658 device px no longer fits 20 rows.
    expect(proposeGrid(340, 329, cell, 2)).toEqual({ cols: 40, rows: 19 });
  });

  it("is stable: same inputs always yield the same grid", () => {
    const first = proposeGrid(512.4, 387.6, cell, 2);
    expect(proposeGrid(512.4, 387.6, cell, 2)).toEqual(first);
  });

  it("never exceeds the available height", () => {
    for (let avail = 50; avail < 400; avail += 7.3) {
      const grid = proposeGrid(300, avail, cell, 2);
      if (!grid) continue;
      // Rendered height in CSS px must fit the content box (±0.5px canvas
      // rounding, absorbed by the host's bottom gutter).
      expect((grid.rows * cell.height) / 2).toBeLessThanOrEqual(avail + 0.5);
    }
  });

  it("clamps to the 2x1 minimum grid", () => {
    expect(proposeGrid(1, 1, cell, 2)).toEqual({ cols: 2, rows: 1 });
  });

  it("returns null when host or renderer is not measurable", () => {
    expect(proposeGrid(0, 300, cell, 2)).toBeNull();
    expect(proposeGrid(300, -10, cell, 2)).toBeNull();
    expect(proposeGrid(300, 300, { width: 0, height: 0 }, 2)).toBeNull();
    expect(proposeGrid(300, 300, { width: NaN, height: 33 }, 2)).toBeNull();
  });
});

// `attachToElement` itself needs a real browser (xterm's `terminal.open`
// touches `matchMedia`/canvas, which jsdom lacks), so we test the pure DOM
// reparenting it delegates to — this is the exact path that regressed when
// switching between terminals/agents left the previous one visible.
describe("reparentTerminalElement", () => {
  let host: HTMLDivElement;

  beforeEach(() => {
    document.body.replaceChildren();
    host = document.createElement("div");
    document.body.appendChild(host);
  });

  it("moves the terminal element into the host", () => {
    const el = document.createElement("div");
    reparentTerminalElement(el, host);
    expect(el.parentNode).toBe(host);
    expect(host.childElementCount).toBe(1);
  });

  it("evicts a previous terminal when a reused host already holds one", () => {
    const first = document.createElement("div");
    const second = document.createElement("div");
    reparentTerminalElement(first, host);
    reparentTerminalElement(second, host);

    // The host must hold *only* the current terminal — the stacking bug was
    // the old element lingering alongside the new one.
    expect(host.childElementCount).toBe(1);
    expect(host.firstElementChild).toBe(second);
    expect(first.parentNode).toBeNull();
  });

  it("is a no-op when the element is already the sole child", () => {
    const el = document.createElement("div");
    host.appendChild(el);
    reparentTerminalElement(el, host);
    expect(host.firstElementChild).toBe(el);
    expect(host.childElementCount).toBe(1);
  });
});

describe("applyThemeToTerminals", () => {
  it("enables allowTransparency only under glass themes", () => {
    const id = "p-glass-test" as ProcessId;
    const term = acquireTerminal(id, {
      fontSize: 12,
      fontFamily: "monospace",
      theme: {},
    });
    const root = document.documentElement;
    root.setAttribute("data-theme", "glass-dark");
    applyThemeToTerminals({});
    expect(term.options.allowTransparency).toBe(true);
    root.setAttribute("data-theme", "dark");
    applyThemeToTerminals({});
    expect(term.options.allowTransparency).toBe(false);
    root.removeAttribute("data-theme");
    disposeTerminal(id);
  });
});

describe("a terminal never opened in the DOM", () => {
  it("parses output on the PTY's 80x24 grid and survives resizing calls", async () => {
    const id = "p-unopened" as ProcessId;
    const term = acquireTerminal(id, {
      fontSize: 12,
      fontFamily: "monospace",
      theme: {},
    });
    expect(hasTerminal(id)).toBe(true);
    expect([term.cols, term.rows]).toEqual([80, 24]);
    await new Promise<void>((done) => term.write("Continue? [y/N]", done));
    applyFontSizeToTerminals(14); // fits each terminal too
    expect(readViewportText(id)).toContain("Continue? [y/N]");
    disposeTerminal(id);
    expect(hasTerminal(id)).toBe(false);
  });
});

describe("a snapshot replayed into an unopened terminal", () => {
  it("leaves the queries in it unanswered, and answers live ones", async () => {
    vi.mocked(processWrite).mockResolvedValue(undefined);
    const id = "p-replay" as ProcessId;
    const term = acquireTerminal(id, {
      fontSize: 12,
      fontFamily: "monospace",
      theme: {},
    });
    const onEvent = vi.mocked(processAttach).mock.lastCall![1];
    const parsed = () => new Promise<void>((done) => term.write("", done));
    const dataB64 = btoa("\x1b[c"); // device attributes query
    // Twice before either is parsed, as a re-attach after `lagged` can.
    onEvent({ type: "snapshot", seq: 1, dataB64 });
    onEvent({ type: "snapshot", seq: 1, dataB64 });
    await parsed();
    expect(processWrite).not.toHaveBeenCalled();

    onEvent({ type: "data", seq: 1, dataB64 });
    await parsed();
    expect(processWrite).toHaveBeenCalledTimes(1);
    disposeTerminal(id);
  });
});

describe("the first snapshot of a just-started process", () => {
  it("is answered once, unlike an old process's", async () => {
    vi.mocked(processWrite).mockClear().mockResolvedValue(undefined);
    const options = { fontSize: 12, fontFamily: "monospace", theme: {} };
    const dataB64 = btoa("\x1b[c"); // device attributes query
    const replay = async (id: ProcessId, recent: boolean) => {
      const term = acquireTerminal(id, options, recent);
      const onEvent = vi.mocked(processAttach).mock.lastCall![1];
      const snapshot = async () => {
        onEvent({ type: "snapshot", seq: 1, dataB64 });
        await new Promise<void>((done) => term.write("", done));
      };
      await snapshot();
      return snapshot;
    };

    const again = await replay("p-recent" as ProcessId, true);
    expect(processWrite).toHaveBeenCalledTimes(1);
    expect(vi.mocked(processWrite).mock.lastCall![0]).toBe("p-recent");
    await again();
    await replay("p-old" as ProcessId, false);
    expect(processWrite).toHaveBeenCalledTimes(1);
    disposeTerminal("p-recent" as ProcessId);
    disposeTerminal("p-old" as ProcessId);
  });
});

describe("focusTerminal", () => {
  it("focuses a mounted terminal only", () => {
    const options = { fontSize: 12, fontFamily: "monospace", theme: {} };
    const terminal = acquireTerminal("focus-me" as ProcessId, options);
    const focus = vi.spyOn(terminal, "focus");
    focusTerminal("focus-me" as ProcessId); // never opened
    focusTerminal("unknown" as ProcessId);
    expect(focus).not.toHaveBeenCalled();
    Object.defineProperty(terminal, "element", { value: document.body });
    focusTerminal("focus-me" as ProcessId);
    expect(focus).toHaveBeenCalledTimes(1);
  });
});
