// The WebAssembly module against the catalogue the extension ships and,
// where the command-line tool is at hand (LIVEHALL_CLI=path), against the
// impulse responses of the native build.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, mkdtempSync, rmSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { loadEngine } from "../engine/wasm.js";
import { DEFAULTS, irRequest, normalize, wetGainDb } from "../settings.js";

const here = new URL("../", import.meta.url);
const engine = await loadEngine(readFileSync(new URL("engine/livehall.wasm", here)));
const catalog = JSON.parse(readFileSync(new URL("engine/catalog.json", here), "utf8"));
const manifest = JSON.parse(readFileSync(new URL("manifest.json", here), "utf8"));

/** The channels of a 32-bit float WAV file. */
function readFloatWav(path) {
  const b = readFileSync(path);
  let at = 12;
  let channels = 0;
  let data = null;
  while (at + 8 <= b.length) {
    const id = b.toString("latin1", at, at + 4);
    const size = b.readUInt32LE(at + 4);
    if (id === "fmt ") channels = b.readUInt16LE(at + 10);
    if (id === "data") data = b.subarray(at + 8, at + 8 + size);
    at += 8 + size + (size % 2);
  }
  const frames = data.length / 4 / channels;
  const out = Array.from({ length: channels }, () => new Float32Array(frames));
  for (let i = 0; i < frames; i++) {
    for (let ch = 0; ch < channels; ch++) out[ch][i] = data.readFloatLE(4 * (i * channels + ch));
  }
  return out;
}

test("the module is this version of the engine and of the extension", () => {
  assert.equal(catalog.version, manifest.version);
  const cargo = readFileSync(new URL("../Cargo.toml", here), "utf8");
  assert.equal(/^version = "([^"]+)"/m.exec(cargo)[1], manifest.version);
});

test("the module lists the venues and rigs of the shipped catalogue", () => {
  // The catalogue itself takes the module a while (it fits 18 rigs to 18
  // venues); the request is the same one that wrote the shipped file.
  const live = engine.call({ cmd: "catalog" }).reply;
  assert.deepEqual(live, catalog);
});

test("the default settings ask for something the engine has", () => {
  const settings = normalize(undefined);
  assert.deepEqual(settings, { ...DEFAULTS });
  assert.ok(catalog.venues.some((v) => v.id === settings.venue));
  assert.ok(catalog.seats.includes(settings.seat));
  assert.ok(catalog.modes.includes(settings.mode));
  assert.ok(catalog.qualities.includes(settings.quality));
  const request = irRequest(settings, 48000);
  const result = engine.call({ ...request, quality: "draft" });
  assert.equal(result.channels, 4);
  assert.equal(result.audio.length, 4 * result.frames);
  assert.ok(result.reply.info.direct_arrival_s > 0);
});

test("stored settings of the wrong kind fall back to the defaults", () => {
  const s = normalize({ venue: 7, seat: "back", trimDb: 99, occupancy: -3, extra: true });
  assert.equal(s.venue, DEFAULTS.venue);
  assert.equal(s.seat, "back");
  assert.equal(s.trimDb, 12);
  assert.equal(s.occupancy, 0);
  assert.ok(!("extra" in s));
});

test("the level of the processed path follows the settings", () => {
  const base = normalize({ matchLevel: false, trimDb: -3 });
  assert.equal(wetGainDb(base, -5), -3);
  assert.equal(wetGainDb({ ...base, matchLevel: true }, -5), 2);
});

test("every seat and listening mode gives responses", () => {
  for (const seat of catalog.seats) {
    const r = engine.call({ cmd: "ir", venue: "livehouse", seat, quality: "draft" });
    assert.ok(r.frames > 1000, seat);
    assert.ok(Number.isFinite(r.reply.level_db), seat);
  }
  for (const mode of catalog.modes) {
    const r = engine.call({ cmd: "ir", venue: "jazz-club", mode, quality: "draft" });
    assert.ok(r.audio.some((x) => x !== 0), mode);
    assert.ok(r.audio.every(Number.isFinite), mode);
  }
});

test("a request the engine cannot do is an error with its reason", () => {
  assert.throws(() => engine.call({ cmd: "ir", venue: "moon" }), /unknown venue/);
  assert.throws(() => engine.call({ cmd: "ir", venue: "club", rig: "none" }), /unknown rig/);
  // … and the module still works afterwards.
  assert.equal(engine.call({ cmd: "ir", venue: "club", quality: "draft" }).channels, 4);
});

const cli = process.env.LIVEHALL_CLI;
test(
  "the responses are those of the native build",
  { skip: cli ? false : "LIVEHALL_CLI is not set" },
  () => {
    const dir = mkdtempSync(join(tmpdir(), "livehall-ext-"));
    try {
      for (const [venue, extra, args] of [
        ["club", {}, []],
        ["cinema", { seat: "middle" }, ["--seat", "middle"]],
        ["hall", { seat: "back", mode: "stereo" }, ["--seat", "back", "--mode", "stereo"]],
        ["arena", { rig: "lcr", sub_offset_db: 3 }, ["--rig", "lcr", "--sub-db", "10"]],
      ]) {
        const wav = join(dir, `${venue}.wav`);
        execFileSync(cli, ["ir", wav, "--preset", venue, ...args], { stdio: "ignore" });
        const native = readFloatWav(wav);
        const r = engine.call({ cmd: "ir", venue, ...extra });
        assert.equal(native.length, 4, venue);
        assert.equal(native[0].length, r.frames, `${venue}: length`);
        let peak = 0;
        let worst = 0;
        for (let ch = 0; ch < 4; ch++) {
          for (let i = 0; i < r.frames; i++) {
            const a = native[ch][i];
            peak = Math.max(peak, Math.abs(a));
            worst = Math.max(worst, Math.abs(a - r.audio[ch * r.frames + i]));
          }
        }
        // The same arithmetic with another maths library: equal to well
        // below anything audible (-100 dB re the peak).
        assert.ok(worst <= 1e-5 * peak, `${venue}: differs by ${worst} at a peak of ${peak}`);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);
