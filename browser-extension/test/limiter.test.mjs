// node --test "browser-extension/test/*.test.mjs"
import test from "node:test";
import assert from "node:assert/strict";
import { Limiter, LOOKAHEAD } from "../engine/limiter-core.js";

const FS = 48000;

function run(limiter, left, right, block = 128) {
  const outL = new Float32Array(left.length);
  const outR = new Float32Array(left.length);
  for (let i = 0; i < left.length; i += block) {
    const end = Math.min(left.length, i + block);
    limiter.process(
      left.subarray(i, end),
      right ? right.subarray(i, end) : null,
      outL.subarray(i, end),
      outR.subarray(i, end),
    );
  }
  return [outL, outR];
}

// A small generator so the test is the same on every run.
function noise(n, seed) {
  let s = seed >>> 0;
  const x = new Float32Array(n);
  for (let i = 0; i < n; i++) {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    x[i] = s / 2147483648 - 1;
  }
  return x;
}

test("quiet audio passes unchanged, delayed by the look-ahead", () => {
  const x = noise(FS / 2, 1).map((v) => 0.5 * v);
  const y = noise(FS / 2, 2).map((v) => 0.5 * v);
  const limiter = new Limiter(FS);
  const [l, r] = run(limiter, x, y);
  assert.equal(limiter.latency, LOOKAHEAD);
  for (let i = LOOKAHEAD; i < x.length; i++) {
    assert.equal(l[i], x[i - LOOKAHEAD]);
    assert.equal(r[i], y[i - LOOKAHEAD]);
  }
  assert.equal(limiter.minGain, 1);
});

test("no output sample exceeds the ceiling, whatever comes in", () => {
  for (const [seed, gain, block] of [
    [3, 4, 128],
    [4, 20, 128],
    [5, 2, 37],
    [6, 100, 1],
  ]) {
    const x = noise(FS, seed).map((v) => gain * v);
    const y = noise(FS, seed + 100).map((v) => gain * v * 0.7);
    // Single very large samples and a burst after silence.
    x[1000] = 50;
    y[20000] = -80;
    x.fill(0, 30000, 34000);
    y.fill(0, 30000, 34000);
    const limiter = new Limiter(FS, { ceilingDb: -1 });
    const [l, r] = run(limiter, x, y, block);
    const ceiling = Math.pow(10, -1 / 20);
    let peak = 0;
    for (let i = 0; i < l.length; i++) {
      peak = Math.max(peak, Math.abs(l[i]), Math.abs(r[i]));
    }
    assert.ok(peak <= ceiling * (1 + 1e-6), `peak ${peak} at gain ${gain}`);
    assert.ok(peak > 0.5 * ceiling, "the limiter does not turn everything down");
  }
});

test("the gain moves smoothly: no jump larger than one look-ahead step", () => {
  const x = new Float32Array(FS).fill(0.25);
  for (let i = 10000; i < 10400; i++) x[i] = 4; // 24 dB over, for 400 samples
  const limiter = new Limiter(FS, { ceilingDb: 0 });
  const [l] = run(limiter, x, x);
  let jump = 0;
  for (let i = LOOKAHEAD + 1; i < l.length; i++) {
    const a = l[i] / x[i - LOOKAHEAD];
    const b = l[i - 1] / x[i - 1 - LOOKAHEAD];
    jump = Math.max(jump, Math.abs(a - b));
  }
  assert.ok(jump <= 1 / LOOKAHEAD + 1e-6, `largest gain step ${jump}`);
  // … and it comes back after the burst.
  assert.ok(Math.abs(l[l.length - 1] - 0.25) < 1e-3);
});

test("a mono input is limited and copied to both sides", () => {
  const x = noise(8000, 9).map((v) => 3 * v);
  const limiter = new Limiter(FS);
  const [l, r] = run(limiter, x, null);
  assert.deepEqual(l, r);
});

test("statistics report the peaks and the deepest gain", () => {
  const x = new Float32Array(4800).fill(0.1);
  x[2000] = 2;
  const limiter = new Limiter(FS, { ceilingDb: 0 });
  run(limiter, x, x);
  assert.ok(Math.abs(limiter.peakIn - 2) < 1e-6);
  assert.ok(limiter.peakOut <= 1 + 1e-6);
  assert.ok(Math.abs(limiter.minGain - 0.5) < 1e-3);
  limiter.resetStats();
  assert.equal(limiter.minGain, 1);
});
