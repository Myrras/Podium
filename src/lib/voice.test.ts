import { describe, expect, it } from "vitest";

import { encodeWav } from "./voice";

describe("encodeWav", () => {
  it("writes a 16 kHz mono 16-bit WAV, downsampled from the capture rate", () => {
    // 48 kHz capture split over two chunks: 6 samples → 2 at 16 kHz.
    const wav = encodeWav(
      [new Float32Array([1, 0, 0]), new Float32Array([-1, 0, 0])],
      48_000,
    );
    const view = new DataView(wav.buffer);
    const ascii = (at: number) => String.fromCharCode(...wav.slice(at, at + 4));

    expect(ascii(0)).toBe("RIFF");
    expect(ascii(8)).toBe("WAVE");
    expect(ascii(36)).toBe("data");
    expect(view.getUint16(22, true)).toBe(1); // mono
    expect(view.getUint32(24, true)).toBe(16_000);
    expect(view.getUint16(34, true)).toBe(16);
    expect(view.getUint32(40, true)).toBe(4);
    expect(wav.length).toBe(48);
    expect(view.getInt16(44, true)).toBe(0x7fff);
    expect(view.getInt16(46, true)).toBe(-0x7fff);
  });

  it("clips samples outside [-1, 1]", () => {
    const view = new DataView(
      encodeWav([new Float32Array([2])], 16_000).buffer,
    );
    expect(view.getInt16(44, true)).toBe(0x7fff);
  });
});
