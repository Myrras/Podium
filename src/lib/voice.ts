/**
 * Push-to-talk recording for the assistant: microphone audio captured in the
 * webview and handed to the backend as a 16 kHz mono WAV, the format
 * whisper.cpp reads.
 */

const WHISPER_RATE = 16_000;

/** A running recording; `stop` ends it and resolves to the WAV bytes. */
export interface Recording {
  stop: () => Promise<Uint8Array>;
}

/** Start recording from the default microphone. */
export async function startRecording(): Promise<Recording> {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  const ctx = new AudioContext();
  const source = ctx.createMediaStreamSource(stream);
  // shortcut: ScriptProcessorNode is deprecated but needs no worklet module;
  // move to an AudioWorklet if WebKit drops it.
  const node = ctx.createScriptProcessor(4096, 1, 1);
  const chunks: Float32Array[] = [];
  node.onaudioprocess = (e) => {
    chunks.push(new Float32Array(e.inputBuffer.getChannelData(0)));
  };
  source.connect(node);
  node.connect(ctx.destination);
  return {
    stop: async () => {
      node.disconnect();
      source.disconnect();
      stream.getTracks().forEach((t) => t.stop());
      const rate = ctx.sampleRate;
      await ctx.close();
      return encodeWav(chunks, rate);
    },
  };
}

/**
 * Mono float samples at `rate` → 16 kHz 16-bit PCM WAV. Downsampling picks
 * the nearest sample: speech survives it, and whisper needs nothing better.
 */
export function encodeWav(chunks: Float32Array[], rate: number): Uint8Array {
  const total = chunks.reduce((n, c) => n + c.length, 0);
  const samples = new Float32Array(total);
  let at = 0;
  for (const c of chunks) {
    samples.set(c, at);
    at += c.length;
  }
  const count = Math.floor((total * WHISPER_RATE) / rate);
  const buf = new DataView(new ArrayBuffer(44 + count * 2));
  const text = (offset: number, s: string) =>
    [...s].forEach((ch, i) => buf.setUint8(offset + i, ch.charCodeAt(0)));
  text(0, "RIFF");
  buf.setUint32(4, 36 + count * 2, true);
  text(8, "WAVE");
  text(12, "fmt ");
  buf.setUint32(16, 16, true); // fmt chunk size
  buf.setUint16(20, 1, true); // PCM
  buf.setUint16(22, 1, true); // mono
  buf.setUint32(24, WHISPER_RATE, true);
  buf.setUint32(28, WHISPER_RATE * 2, true); // byte rate
  buf.setUint16(32, 2, true); // block align
  buf.setUint16(34, 16, true); // bits per sample
  text(36, "data");
  buf.setUint32(40, count * 2, true);
  for (let i = 0; i < count; i++) {
    const s = Math.max(
      -1,
      Math.min(1, samples[Math.floor((i * rate) / WHISPER_RATE)]),
    );
    buf.setInt16(44 + i * 2, Math.round(s * 0x7fff), true);
  }
  return new Uint8Array(buf.buffer);
}
