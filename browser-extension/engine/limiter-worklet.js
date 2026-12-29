// The limiter on the audio thread. Reports peaks and gain reduction to the
// page about ten times a second.
import { Limiter } from "./limiter-core.js";

class LimiterProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const o = options?.processorOptions || {};
    this.limiter = new Limiter(sampleRate, { ceilingDb: o.ceilingDb ?? -1 });
    this.sinceReport = 0;
    this.reportEvery = Math.round(sampleRate / 10);
    this.port.onmessage = (event) => {
      if (typeof event.data?.ceilingDb === "number") {
        this.limiter.setCeilingDb(event.data.ceilingDb);
      }
    };
  }

  process(inputs, outputs) {
    const input = inputs[0];
    const output = outputs[0];
    if (!output || output.length === 0) return true;
    const inL = input && input.length > 0 ? input[0] : null;
    const inR = input && input.length > 1 ? input[1] : null;
    this.limiter.process(inL, inR, output[0], output.length > 1 ? output[1] : null);
    this.sinceReport += output[0].length;
    if (this.sinceReport >= this.reportEvery) {
      const { peakIn, peakOut, minGain } = this.limiter;
      this.port.postMessage({ peakIn, peakOut, minGain });
      this.limiter.resetStats();
      this.sinceReport = 0;
    }
    return true;
  }
}

registerProcessor("livehall-limiter", LimiterProcessor);
