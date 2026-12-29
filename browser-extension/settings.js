// The settings of the extension: one object, kept in chrome.storage.local.

export const DEFAULTS = Object.freeze({
  venue: "hall",
  seat: "foh",
  rig: "", // "": the rig that comes with the venue
  mode: "binaural",
  quality: "standard",
  subOffsetDb: 0,
  occupancy: 1,
  yawDeg: 0,
  // Off: the venue plays at its own level (a few dB below the original),
  // which leaves the limiter little to do with loud masters.
  matchLevel: false,
  trimDb: 0,
});

/** Settings with every key present and of the right type. */
export function normalize(stored) {
  const s = { ...DEFAULTS };
  if (stored && typeof stored === "object") {
    for (const key of Object.keys(DEFAULTS)) {
      if (typeof stored[key] === typeof DEFAULTS[key]) s[key] = stored[key];
    }
  }
  s.subOffsetDb = clamp(s.subOffsetDb, -12, 12);
  s.occupancy = clamp(s.occupancy, 0, 1);
  s.yawDeg = clamp(s.yawDeg, -180, 180);
  s.trimDb = clamp(s.trimDb, -30, 12);
  return s;
}

function clamp(x, lo, hi) {
  return Number.isFinite(x) ? Math.min(hi, Math.max(lo, x)) : lo;
}

/** The request to the engine for these settings (see crates/livehall-wasm). */
export function irRequest(settings, rate) {
  return {
    cmd: "ir",
    venue: settings.venue,
    seat: settings.seat,
    rig: settings.rig,
    mode: settings.mode,
    quality: settings.quality,
    sub_offset_db: settings.subOffsetDb,
    occupancy: settings.occupancy,
    yaw_deg: settings.yawDeg,
    rate,
  };
}

/** The gain of the processed path in dB for an impulse response of that level. */
export function wetGainDb(settings, levelDb) {
  return settings.trimDb - (settings.matchLevel ? levelDb : 0);
}

export async function load() {
  const { settings } = await chrome.storage.local.get("settings");
  return normalize(settings);
}

export async function save(settings) {
  await chrome.storage.local.set({ settings: normalize(settings) });
}
