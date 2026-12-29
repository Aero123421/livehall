// The simulation runs here, off the page that plays the audio.
// in:  { id, request }
// out: { id, ok: true, reply, audio, frames, channels, ms } | { id, ok: false, error }
import { loadEngine } from "./wasm.js";

let engine = null;

async function ready() {
  if (!engine) {
    const response = await fetch(new URL("./livehall.wasm", import.meta.url));
    if (!response.ok) {
      throw new Error(`engine/livehall.wasm: HTTP ${response.status}`);
    }
    engine = await loadEngine(await response.arrayBuffer());
  }
  return engine;
}

self.onmessage = async (event) => {
  const { id, request } = event.data;
  const started = performance.now();
  try {
    const result = (await ready()).call(request);
    const ms = performance.now() - started;
    self.postMessage(
      { id, ok: true, ...result, ms },
      result.audio ? [result.audio.buffer] : [],
    );
  } catch (error) {
    // After a trap the instance is not to be trusted: load a new one next time.
    if (error instanceof WebAssembly.RuntimeError) {
      engine = null;
    }
    self.postMessage({ id, ok: false, error: String(error?.message || error) });
  }
};
