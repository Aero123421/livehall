// The audio path: a stream (the sound of a tab) goes through the impulse
// responses of the venue and a limiter to the output.
//
//   source ─┬─ dry ──────────────────────────────┐
//           └─ convolver (4 responses) ─ level ──┴─ limiter ─ output
//
// The simulation (engine/worker.js) makes the impulse responses; the
// convolution itself is the browser's ConvolverNode. Until the first
// responses are ready, and while "compare" is on, the dry path plays.

import { irRequest, wetGainDb } from "./settings.js";
import { LOOKAHEAD } from "./engine/limiter-core.js";

const FADE_S = 0.12;
const CACHE = 6;

export class VenueAudio {
  /**
   * @param {MediaStream} stream
   * @param {object} settings
   * @param {{sampleRate?: number, context?: BaseAudioContext, worker?: Worker, onChange?: () => void}} [options]
   */
  constructor(stream, settings, options = {}) {
    this.stream = stream;
    this.settings = settings;
    this.onChange = options.onChange || (() => {});
    this.worker = options.worker || null;
    this.ownWorker = !options.worker;
    this.context = options.context || null;
    this.requestedRate = options.sampleRate || 48000;
    this.pending = new Map();
    this.nextId = 1;
    this.cache = new Map();
    this.current = null; // { key, convolver, gain, info }
    this.bypass = false;
    this.computing = false;
    this.wanted = null;
    this.error = null;
    this.lastComputeMs = null;
    this.meter = { peakIn: 0, peakOut: 0, minGain: 1 };
    this.closed = false;
  }

  async start() {
    if (!this.context) {
      try {
        this.context = new AudioContext({
          latencyHint: "interactive",
          sampleRate: this.requestedRate,
        });
      } catch {
        this.context = new AudioContext({ latencyHint: "interactive" });
      }
    }
    const ctx = this.context;
    await ctx.audioWorklet.addModule(new URL("./engine/limiter-worklet.js", import.meta.url));
    this.source = this.stream ? ctx.createMediaStreamSource(this.stream) : null;
    this.input = ctx.createGain();
    this.dry = ctx.createGain();
    this.limiter = new AudioWorkletNode(ctx, "livehall-limiter", {
      numberOfInputs: 1,
      numberOfOutputs: 1,
      outputChannelCount: [2],
      channelCount: 2,
      channelCountMode: "explicit",
      processorOptions: { ceilingDb: -1 },
    });
    this.limiter.port.onmessage = (event) => {
      this.meter = event.data;
    };
    if (this.source) this.source.connect(this.input);
    this.input.connect(this.dry).connect(this.limiter).connect(ctx.destination);
    if (!this.worker) {
      this.worker = new Worker(new URL("./engine/worker.js", import.meta.url), { type: "module" });
    }
    this.worker.onmessage = (event) => this.onWorker(event.data);
    this.worker.onerror = (event) => {
      for (const { reject } of this.pending.values()) {
        reject(new Error(event.message || "the simulation worker failed"));
      }
      this.pending.clear();
    };
    // A live context may start suspended; an offline one (tests) is rendered later.
    if (ctx.state === "suspended" && ctx instanceof AudioContext) await ctx.resume();
    this.apply(this.settings);
  }

  onWorker(message) {
    const entry = this.pending.get(message.id);
    if (!entry) return;
    this.pending.delete(message.id);
    if (message.ok) entry.resolve(message);
    else entry.reject(new Error(message.error));
  }

  ask(request) {
    return new Promise((resolve, reject) => {
      const id = this.nextId++;
      this.pending.set(id, { resolve, reject });
      this.worker.postMessage({ id, request });
    });
  }

  /** New settings: a new venue if the simulation depends on what changed, else only the level. */
  apply(settings) {
    this.settings = settings;
    const request = irRequest(settings, this.context.sampleRate);
    const key = JSON.stringify(request);
    if (this.current && this.current.key === key) {
      this.wanted = null;
      this.setLevels();
      this.onChange();
      return;
    }
    this.wanted = { key, request };
    this.pump();
  }

  async pump() {
    if (this.computing) return;
    this.computing = true;
    try {
      while (this.wanted && !this.closed) {
        const { key, request } = this.wanted;
        this.wanted = null;
        this.error = null;
        this.onChange();
        try {
          let entry = this.cache.get(key);
          if (!entry) {
            const result = await this.ask(request);
            if (this.closed) return;
            entry = { buffer: this.bufferOf(result), info: result.reply };
            this.lastComputeMs = result.ms;
            this.cache.set(key, entry);
            while (this.cache.size > CACHE) {
              this.cache.delete(this.cache.keys().next().value);
            }
          } else {
            // Most recently used last.
            this.cache.delete(key);
            this.cache.set(key, entry);
          }
          if (!this.wanted) this.install(key, entry);
        } catch (error) {
          this.error = String(error?.message || error);
        }
      }
    } finally {
      this.computing = false;
      this.onChange();
    }
  }

  bufferOf(result) {
    const { audio, frames, channels } = result;
    const buffer = this.context.createBuffer(channels, frames, this.context.sampleRate);
    for (let ch = 0; ch < channels; ch++) {
      buffer.copyToChannel(audio.subarray(ch * frames, (ch + 1) * frames), ch);
    }
    return buffer;
  }

  install(key, entry) {
    const ctx = this.context;
    const convolver = ctx.createConvolver();
    convolver.normalize = false;
    convolver.channelCount = 2;
    convolver.channelCountMode = "explicit";
    convolver.channelInterpretation = "speakers";
    convolver.buffer = entry.buffer;
    const gain = ctx.createGain();
    gain.gain.value = 0;
    this.input.connect(convolver).connect(gain).connect(this.limiter);
    const old = this.current;
    this.current = { key, convolver, gain, info: entry.info };
    if (old) {
      const now = ctx.currentTime;
      old.gain.gain.cancelScheduledValues(now);
      old.gain.gain.setValueAtTime(old.gain.gain.value, now);
      old.gain.gain.linearRampToValueAtTime(0, now + FADE_S);
      setTimeout(
        () => {
          try {
            this.input.disconnect(old.convolver);
            old.convolver.disconnect();
            old.gain.disconnect();
          } catch {
            // already gone with the context
          }
        },
        (FADE_S + 0.1) * 1000,
      );
    }
    this.setLevels();
  }

  setLevels() {
    const ctx = this.context;
    const now = ctx.currentTime;
    const wet = this.current && !this.bypass;
    const ramp = (param, value) => {
      param.cancelScheduledValues(now);
      param.setValueAtTime(param.value, now);
      param.linearRampToValueAtTime(value, now + FADE_S);
    };
    ramp(this.dry.gain, wet ? 0 : 1);
    if (this.current) {
      const db = wetGainDb(this.settings, this.current.info.level_db);
      ramp(this.current.gain.gain, wet ? Math.pow(10, db / 20) : 0);
    }
  }

  setBypass(on) {
    this.bypass = !!on;
    this.setLevels();
    this.onChange();
  }

  status() {
    const ctx = this.context;
    const info = this.current?.info || null;
    const track = this.stream?.getAudioTracks?.()[0];
    const captureLatency = track?.getSettings?.().latency;
    return {
      running: !this.closed,
      state: ctx?.state || "closed",
      sampleRate: ctx?.sampleRate || 0,
      baseLatencyMs: (ctx?.baseLatency || 0) * 1000,
      outputLatencyMs: (ctx?.outputLatency || 0) * 1000,
      lookaheadMs: ctx ? (LOOKAHEAD / ctx.sampleRate) * 1000 : 0,
      captureLatencyMs: Number.isFinite(captureLatency) ? captureLatency * 1000 : null,
      computing: this.computing,
      computeMs: this.lastComputeMs,
      bypass: this.bypass,
      error: this.error,
      meter: this.meter,
      venue: info
        ? {
            label: info.label,
            notes: info.notes,
            seconds: info.seconds,
            levelDb: info.level_db,
            wetGainDb: wetGainDb(this.settings, info.level_db),
            subLevelDb: info.sub_level_db,
            directArrivalMs: info.info.direct_arrival_s * 1000,
            trimmedMs: info.info.t0_s * 1000,
            venueName: info.info.venue,
            receiver: info.info.receiver,
          }
        : null,
    };
  }

  async close() {
    if (this.closed) return;
    this.closed = true;
    this.wanted = null;
    for (const track of this.stream?.getTracks?.() || []) track.stop();
    if (this.ownWorker && this.worker) this.worker.terminate();
    try {
      if (this.context?.close) await this.context.close();
    } catch {
      // closing twice is harmless
    }
  }
}
