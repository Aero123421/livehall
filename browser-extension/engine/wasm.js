// Loads engine/livehall.wasm (the livehall simulation, see crates/livehall-wasm)
// and talks to it: a request is JSON, the reply JSON plus, for an impulse
// response, a block of samples.

/**
 * @param {BufferSource} bytes the WebAssembly module
 * @returns {Promise<{call: (request: object) => {reply: object, audio: Float32Array|null, frames: number, channels: number}}>}
 */
export async function loadEngine(bytes) {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const x = instance.exports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  function call(request) {
    const text = encoder.encode(JSON.stringify(request));
    const ptr = x.lh_alloc(text.length);
    new Uint8Array(x.memory.buffer, ptr, text.length).set(text);
    let status;
    try {
      status = x.lh_call(ptr, text.length);
    } finally {
      x.lh_free(ptr, text.length);
    }
    // The memory may have grown during the call: take the views afterwards.
    const reply = JSON.parse(
      decoder.decode(new Uint8Array(x.memory.buffer, x.lh_text_ptr(), x.lh_text_len())),
    );
    if (status !== 0) {
      throw new Error(reply.error || "the engine refused the request");
    }
    const frames = x.lh_audio_frames();
    const channels = x.lh_audio_channels();
    const audio =
      frames > 0
        ? new Float32Array(x.memory.buffer, x.lh_audio_ptr(), frames * channels).slice()
        : null;
    return { reply, audio, frames, channels };
  }

  return { call };
}
