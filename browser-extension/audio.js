// The audio path: a stream (the sound of a tab) goes through the impulse
// responses of the venue and a limiter to the output.
//
//   source ─┬─ dry ──────────────────────────────┐
//           └─ convolver ─ level ─ venue fade ──┴─ limiter ─ output
//
// The simulation (engine/worker.js) makes the impulse responses; the
// convolution itself is the browser's ConvolverNode. Until the first
// responses are ready, and while "compare" is on, the dry path plays.

import { irRequest, wetGainDb } from "./settings.js";
import { LOOKAHEAD } from "./engine/limiter-core.js";

const FADE_S = 0.12;
const CACHE = 6;

function ramp(param, value, now) {
  // Anchor both ramps at the same audio time, including the first
  // scheduled change on a GainNode created long before this fade.
  const start = param.value;
  param.cancelScheduledValues(now);
  param.setValueAtTime(start, now);
  param.linearRampToValueAtTime(value, now + FADE_S);
}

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
    this.paths = new Set();
    this.current = null;
    this.desiredKey = null;
    this.inFlight = null;
    this.timer = null;
    this.bypass = false;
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
    this.wet = ctx.createGain();
    this.wet.gain.value = 0;
    this.wet.connect(this.limiter);
    // Start dry. Defer worker construction until an uncached request.
    if (ctx.state === "suspended" && ctx instanceof AudioContext) await ctx.resume();
    this.apply(this.settings);
  }

  get computing() {
    return !this.closed && !this.error && this.desiredKey !== null &&
      this.desiredKey !== this.current?.key;
  }

  ensureWorker() {
    if (!this.worker) {
      if (!this.ownWorker) throw new Error("The supplied worker failed. Restart audio.");
      this.worker = new Worker(new URL("./engine/worker.js", import.meta.url), { type: "module" });
    }
    const worker = this.worker;
    worker.onmessage = (event) => this.onWorker(event.data);
    worker.onerror = worker.onmessageerror = (event) => {
      if (worker === this.worker) this.dropWorker(event.message || "The simulation worker failed.");
    };
    return worker;
  }

  dropWorker(reason) {
    const worker = this.worker;
    this.worker = null;
    if (worker) {
      worker.onmessage = worker.onerror = worker.onmessageerror = null;
      if (this.ownWorker) worker.terminate();
    }
    for (const { reject } of this.pending.values()) reject(new Error(reason));
    this.pending.clear();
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
      const worker = this.ensureWorker();
      const id = this.nextId++;
      this.pending.set(id, { resolve, reject });
      try {
        worker.postMessage({ id, request });
      } catch (error) {
        this.dropWorker(error.message);
      }
    });
  }

  // Record intent immediately. Only the expensive simulation is debounced.
  // A newer choice can be the currently playing IR, even with an empty queue.
  apply(settings, delay = 0) {
    if (this.closed) return;
    const levelsChanged = settings.trimDb !== this.settings.trimDb ||
      settings.matchLevel !== this.settings.matchLevel;
    this.settings = settings;
    if (!this.context || !this.input) return;
    if (levelsChanged) this.setLevels();
    const request = irRequest(settings, this.context.sampleRate);
    const key = JSON.stringify(request);
    if (key === this.desiredKey && !this.error) return;
    this.desiredKey = key;
    this.error = null;
    clearTimeout(this.timer);
    this.timer = null;
    this.wanted = null;
    if (this.current?.key !== key && this.inFlight !== key) {
      this.wanted = { key, request };
      if (delay && !this.cache.has(key)) {
        this.timer = setTimeout(() => {
          this.timer = null;
          this.pump();
        }, delay);
      } else {
        this.pump();
      }
    }
    this.onChange();
  }

  async pump() {
    if (this.inFlight || this.closed) return;
    while (this.wanted && !this.timer && !this.closed) {
      const { key, request } = this.wanted;
      this.wanted = null;
      this.inFlight = key;
      try {
        let entry = this.cache.get(key);
        if (!entry) {
          const result = await this.ask(request);
          if (this.closed) return;
          entry = { buffer: this.bufferOf(result), info: result.reply, ms: result.ms };
        }
        this.cache.delete(key);
        this.cache.set(key, entry);
        if (this.cache.size > CACHE) this.cache.delete(this.cache.keys().next().value);
        if (this.desiredKey === key) {
          this.install(key, entry);
          this.lastComputeMs = entry.ms;
        }
      } catch (error) {
        if (!this.closed && this.desiredKey === key) this.error = String(error?.message || error);
      } finally {
        this.inFlight = null;
        if (!this.closed) this.onChange();
      }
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
    // Keep level automation independent of the fade envelope. Trim and
    // level matching affect both paths while a fade is in progress.
    const level = ctx.createGain();
    const fade = ctx.createGain();
    const old = this.current;
    level.gain.value = this.levelFor(entry.info);
    fade.gain.value = old ? 0 : 1;
    this.input.connect(convolver).connect(level).connect(fade).connect(this.wet);
    this.current = { key, convolver, level, fade, info: entry.info };
    this.paths.add(this.current);
    if (old) {
      const now = ctx.currentTime;
      ramp(old.fade.gain, 0, now);
      ramp(fade.gain, 1, now);
      // A suspended context does not advance its audio clock.
      const retire = () => {
        if (this.closed || ctx.state === "closed") return;
        if (ctx.currentTime < now + FADE_S) {
          setTimeout(retire, 150);
          return;
        }
        this.paths.delete(old);
        this.input.disconnect(old.convolver);
        old.convolver.disconnect();
        old.level.disconnect();
        old.fade.disconnect();
      };
      setTimeout(retire, (FADE_S + 0.1) * 1000);
    } else {
      this.setBypass(this.bypass);
    }
  }

  levelFor(info) {
    return Math.pow(10, wetGainDb(this.settings, info.level_db) / 20);
  }

  setLevels() {
    const now = this.context.currentTime;
    for (const path of this.paths) ramp(path.level.gain, this.levelFor(path.info), now);
  }

  setBypass(on) {
    this.bypass = !!on;
    if (!this.wet) return;
    const wet = this.current && !this.bypass;
    const now = this.context.currentTime;
    ramp(this.dry.gain, wet ? 0 : 1, now);
    ramp(this.wet.gain, wet ? 1 : 0, now);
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
    clearTimeout(this.timer);
    this.dropWorker("Audio closed");
    this.cache.clear();
    this.paths.clear();
    try {
      if (this.context?.close) await this.context.close();
    } catch {
      // closing twice is harmless
    }
  }
}
