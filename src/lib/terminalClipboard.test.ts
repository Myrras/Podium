import { afterEach, describe, expect, it, vi } from "vitest";

import {
  type CopyKeyEvent,
  decodeOsc52,
  isCopyShortcut,
  writeClipboard,
} from "./terminalClipboard";

function b64(text: string): string {
  return btoa(String.fromCharCode(...new TextEncoder().encode(text)));
}

describe("decodeOsc52", () => {
  it("decodes a clipboard write", () => {
    expect(decodeOsc52(`c;${b64("hello world")}`)).toBe("hello world");
  });

  it("accepts any selection target, including an empty one", () => {
    expect(decodeOsc52(`;${b64("abc")}`)).toBe("abc");
    expect(decodeOsc52(`pc;${b64("abc")}`)).toBe("abc");
  });

  it("decodes multi-byte UTF-8", () => {
    expect(decodeOsc52(`c;${b64("café → ✓")}`)).toBe("café → ✓");
  });

  it("refuses a clipboard read request", () => {
    expect(decodeOsc52("c;?")).toBeNull();
  });

  it("ignores a clear request and malformed payloads", () => {
    expect(decodeOsc52("c;")).toBeNull();
    expect(decodeOsc52("no-separator")).toBeNull();
    expect(decodeOsc52("c;***not base64***")).toBeNull();
    // Valid base64, but not UTF-8.
    expect(decodeOsc52("c;//79")).toBeNull();
  });
});

describe("isCopyShortcut", () => {
  const key = (over: Partial<CopyKeyEvent> = {}): CopyKeyEvent => ({
    type: "keydown",
    key: "c",
    ctrlKey: true,
    shiftKey: false,
    altKey: false,
    metaKey: false,
    ...over,
  });

  it("copies on Ctrl+C only while there is a selection", () => {
    expect(isCopyShortcut(key(), true, false)).toBe(true);
    expect(isCopyShortcut(key(), false, false)).toBe(false); // still ^C
  });

  it("always treats Ctrl+Shift+C as copy", () => {
    const ev = key({ key: "C", shiftKey: true });
    expect(isCopyShortcut(ev, true, false)).toBe(true);
    expect(isCopyShortcut(ev, false, false)).toBe(true);
  });

  it("leaves macOS, other keys and keyup alone", () => {
    expect(isCopyShortcut(key(), true, true)).toBe(false);
    expect(isCopyShortcut(key({ key: "v" }), true, false)).toBe(false);
    expect(isCopyShortcut(key({ ctrlKey: false }), true, false)).toBe(false);
    expect(isCopyShortcut(key({ altKey: true }), true, false)).toBe(false);
    expect(isCopyShortcut(key({ type: "keyup" }), true, false)).toBe(false);
  });
});

describe("writeClipboard", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("writes the text to the clipboard", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { clipboard: { writeText } });
    const onError = vi.fn();
    writeClipboard("some text", onError);
    await Promise.resolve();
    expect(writeText).toHaveBeenCalledWith("some text");
    expect(onError).not.toHaveBeenCalled();
  });

  it("reports a rejected write", async () => {
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    vi.stubGlobal("navigator", { clipboard: { writeText } });
    const onError = vi.fn();
    writeClipboard("some text", onError);
    await vi.waitFor(() => expect(onError).toHaveBeenCalledWith("denied"));
  });
});
