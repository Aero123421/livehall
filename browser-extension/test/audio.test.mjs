// Drive the real scheduling code with manually completed Worker replies.
import test from "node:test";
import assert from "node:assert/strict";
import { setImmediate as tick } from "node:timers/promises";
import { VenueAudio } from "../audio.js";
import { normalize } from "../settings.js";

function setup() {
  const audio = new VenueAudio(null, normalize({}), { context: { sampleRate: 48000 } });
  audio.input = {};
  audio.bufferOf = () => null;
  audio.install = (key, { info }) => { audio.current = { key, info }; };
  const jobs = [];
  audio.ask = (request) => new Promise((resolve, reject) => {
    jobs.push({
      venue: request.venue,
      finish: () => resolve({ reply: request.venue, ms: 5 }),
      fail: () => reject(new Error(request.venue)),
    });
  });
  const select = (venue, delay = 0) => audio.apply(normalize({ venue }), delay);
  return { audio, select, jobs };
}

test("return to the active venue discards stale successes and errors", async () => {
  const { audio, select, jobs } = setup();
  select("hall");
  jobs[0].finish();
  await tick();
  select("arena");
  select("hall");
  assert.equal(audio.computing, false);
  jobs[1].finish();
  await tick();
  assert.equal(audio.current.info, "hall");
  select("club");
  select("hall");
  jobs[2].fail();
  await tick();
  assert.equal(audio.error, null);
  select("dome");
  jobs[3].fail();
  await tick();
  assert.equal(audio.error, "dome");
  select("hall");
  assert.equal(audio.error, null);
  assert.equal(jobs.length, 4);
});

test("a new request invalidates an older one before its debounce expires", async () => {
  const { audio, select, jobs } = setup();
  select("hall");
  select("arena", 5000);
  jobs[0].finish();
  await tick();
  assert.equal(audio.current, null);
  assert.equal(audio.computing, true);
  select("club");
  audio.apply(normalize({ venue: "club", trimDb: 3 }));
  jobs[1].finish();
  await tick();
  assert.deepEqual(jobs.map((j) => j.venue), ["hall", "club"]);
  assert.equal(audio.current.info, "club");
  assert.equal(audio.settings.trimDb, 3);
});

test("failed worker is replaced, request errors are recoverable, close drains pending work", async (t) => {
  const workers = [];
  const original = globalThis.Worker;
  t.after(() => {
    if (original === undefined) delete globalThis.Worker;
    else globalThis.Worker = original;
  });
  globalThis.Worker = class {
    constructor() { workers.push(this); }
    postMessage({ id }) { this.id = id; }
    terminate() { this.dead = true; }
    reply(ok) { this.onmessage({ data: { id: this.id, ok, reply: "ready", error: "invalid" } }); }
  };
  const { audio, select } = setup();
  delete audio.ask;
  select("hall");
  workers[0].onerror({ message: "load failed" });
  await tick();
  assert.equal(audio.error, "load failed");
  assert.equal(workers[0].dead, true);
  select("club");
  workers[1].reply(false);
  await tick();
  assert.equal(audio.error, "invalid");
  select("club");
  workers[1].reply(true);
  await tick();
  assert.equal(audio.error, null);
  assert.equal(audio.current.info, "ready");
  assert.equal(workers.length, 2);
  select("arena");
  await audio.close();
  await tick();
  assert.equal(audio.inFlight, null);
  assert.equal(audio.pending.size, 0);
  assert.equal(audio.computing, false);
});

test("background replays changes saved while tab capture is starting", async (t) => {
  let receive;
  let saved = { venue: "hall" };
  let ready, resume;
  const pending = new Promise((resolve) => { ready = resolve; });
  let playing = null;
  const noop = () => {};
  globalThis.chrome = {
    storage: {
      local: {
        set: async ({ settings }) => { saved = settings; },
        get: async () => ({ settings: saved }),
      },
      session: { set: noop },
    },
    action: { setBadgeBackgroundColor: noop, setBadgeText: noop },
    tabs: { onRemoved: { addListener: noop } },
    commands: { onCommand: { addListener: noop } },
    runtime: {
      onMessage: { addListener: (f) => { receive = f; } },
      onStartup: { addListener: noop },
      onInstalled: { addListener: noop },
      getContexts: async () => [{}],
      sendMessage: async ({ type, settings }) => {
        if (type === "start") {
          await new Promise((resolve) => { resume = resolve; ready(); });
          playing = settings.venue;
        } else if (playing && type === "settings") playing = settings.venue;
        return { running: !!playing };
      },
    },
  };
  t.after(() => { delete globalThis.chrome; });
  await import("../background.js");
  const send = (msg) => new Promise((resolve) => receive({ ...msg, target: "background" }, {}, resolve));
  const start = send({ type: "start", tabId: 1, streamId: "mock" });
  await pending;
  await send({ type: "settings", settings: { venue: "arena" } });
  assert.equal(saved.venue, "arena");
  resume();
  assert.equal((await start).running, true);
  assert.equal(playing, "arena");
});
