// Look-ahead peak limiter for two channels.
//
// The gain a sample needs (ceiling / peak, at most 1) recovers slowly
// (release), is held at its minimum over the look-ahead, and that minimum is
// averaged over the look-ahead. The audio is delayed by the look-ahead, so
// the gain is already down when a peak arrives: no output sample exceeds the
// ceiling, and the gain never jumps. Latency: `lookahead` samples.

export const LOOKAHEAD = 64;

export class Limiter {
  /**
   * @param {number} sampleRate
   * @param {{ceilingDb?: number, lookahead?: number, releaseMs?: number}} [options]
   */
  constructor(sampleRate, options = {}) {
    const { ceilingDb = -1, lookahead = LOOKAHEAD, releaseMs = 120 } = options;
    this.L = Math.max(1, lookahead | 0);
    this.setCeilingDb(ceilingDb);
    this.release = 1 - Math.exp(-1 / ((releaseMs / 1000) * sampleRate));
    const L = this.L;
    this.delayL = new Float32Array(L);
    this.delayR = new Float32Array(L);
    this.pos = 0;
    this.gain = 1;
    // Minimum of the last L + 1 gains: a queue of candidates, values rising.
    this.cap = L + 2;
    this.queueValue = new Float64Array(this.cap);
    this.queueIndex = new Float64Array(this.cap);
    this.head = 0;
    this.size = 0;
    this.n = 0;
    // Mean of the last L minima.
    this.minima = new Float64Array(L).fill(1);
    this.sum = L;
    this.sinceResum = 0;
    this.resetStats();
  }

  setCeilingDb(db) {
    this.ceiling = Math.pow(10, db / 20);
  }

  get latency() {
    return this.L;
  }

  resetStats() {
    this.peakIn = 0;
    this.peakOut = 0;
    this.minGain = 1;
  }

  /**
   * @param {Float32Array|null} inL
   * @param {Float32Array|null} inR null: mono (the left channel on both sides)
   * @param {Float32Array} outL
   * @param {Float32Array|null} outR
   */
  process(inL, inR, outL, outR) {
    const { L, cap, ceiling, release, delayL, delayR, queueValue, queueIndex, minima } = this;
    let { pos, gain, head, size, n, sum, sinceResum, peakIn, peakOut, minGain } = this;
    const frames = outL.length;
    for (let i = 0; i < frames; i++) {
      const l = inL ? inL[i] : 0;
      const r = inR ? inR[i] : l;
      const peak = Math.max(Math.abs(l), Math.abs(r));
      if (peak > peakIn) peakIn = peak;

      const wanted = peak > ceiling ? ceiling / peak : 1;
      gain += (1 - gain) * release;
      if (wanted < gain) gain = wanted;

      // Window minimum over the gains n - L … n.
      while (size > 0 && queueValue[(head + size - 1) % cap] >= gain) size--;
      const tail = (head + size) % cap;
      queueValue[tail] = gain;
      queueIndex[tail] = n;
      size++;
      if (queueIndex[head] < n - L) {
        head = (head + 1) % cap;
        size--;
      }
      const minimum = queueValue[head];

      // Mean of the last L minima.
      sum += minimum - minima[pos];
      minima[pos] = minimum;
      if (++sinceResum >= 8192) {
        sum = 0;
        for (let k = 0; k < L; k++) sum += minima[k];
        sinceResum = 0;
      }
      const g = Math.min(1, sum / L);
      if (g < minGain) minGain = g;

      const yl = delayL[pos] * g;
      const yr = delayR[pos] * g;
      delayL[pos] = l;
      delayR[pos] = r;
      pos = pos + 1 === L ? 0 : pos + 1;
      n++;

      outL[i] = yl;
      if (outR) outR[i] = yr;
      const out = Math.max(Math.abs(yl), Math.abs(yr));
      if (out > peakOut) peakOut = out;
    }
    Object.assign(this, { pos, gain, head, size, n, sum, sinceResum, peakIn, peakOut, minGain });
  }
}
