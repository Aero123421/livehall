//! # livehall-wasm
//!
//! The venue simulation of livehall behind a small request interface, built
//! as a WebAssembly module for the browser extension in `browser-extension/`.
//!
//! A request is a JSON text, the reply a JSON text and, for an impulse
//! response, a block of samples. [`handle`] is the whole interface and runs
//! natively as well (that is how it is tested); the `lh_*` functions at the
//! end are the exports the JavaScript side calls.
//!
//! Requests:
//!
//! * `{"cmd":"catalog"}`: the venues, seats, rigs, listening modes and
//!   qualities, and for every venue what each rig becomes there (or why it
//!   does not fit).
//! * `{"cmd":"ir","venue":"club","seat":"foh","rig":"","mode":"binaural",
//!   "quality":"standard","sub_offset_db":0,"occupancy":null,"yaw_deg":0,
//!   "rate":48000}`: the four impulse responses left→left, left→right,
//!   right→left, right→right (the order of a true-stereo convolver), one
//!   after the other, and what the simulation reports about them.
//!
//! Only `venue` is required for `ir`.

use livehall_acoustics::presets;
use livehall_acoustics::simulate::{eyring_t_mid, info_json, receiver_by_name};
use livehall_acoustics::{Quality, RigLibrary, Scene, Simulator, VenueLibrary};
use realfft::RealFftPlanner;
use serde_json::{json, Value};

/// Listening modes, as `--mode` of the command-line tool.
pub const MODES: [&str; 6] = ["binaural", "stereo", "xy", "ab", "blumlein", "omni"];
/// Simulation qualities, as `--quality`.
pub const QUALITIES: [&str; 3] = ["draft", "standard", "high"];

/// The answer to a request.
#[derive(Clone, Debug, Default)]
pub struct Reply {
    /// JSON.
    pub text: String,
    /// `channels` blocks of `frames` samples each (empty unless an impulse
    /// response was asked for).
    pub audio: Vec<f32>,
    pub frames: usize,
    pub channels: usize,
}

/// Answers one request (see the crate documentation).
pub fn handle(request: &str) -> Result<Reply, String> {
    let req: Value = serde_json::from_str(request).map_err(|e| format!("request: {e}"))?;
    match req.get("cmd").and_then(Value::as_str) {
        Some("catalog") => Ok(Reply {
            text: catalog()?.to_string(),
            ..Reply::default()
        }),
        Some("ir") => impulse_responses(&req),
        Some(other) => Err(format!("unknown command '{other}'")),
        None => Err("request without \"cmd\"".into()),
    }
}

fn catalog() -> Result<Value, String> {
    let venues = VenueLibrary::builtin();
    let rigs = RigLibrary::builtin();
    let mut venue_list = Vec::new();
    for pack in venues.packs() {
        let scene = pack.scene().map_err(|e| e.to_string())?;
        let mut fits = serde_json::Map::new();
        for rig in rigs.packs() {
            let mut fitted = scene.clone();
            let entry = match rig.apply(&mut fitted) {
                Ok(notes) => json!({
                    "ok": true,
                    "summary": fitted.rig.summary(),
                    "sub_level_db": fitted.rig.tuning.sub_level_db,
                    "notes": notes,
                }),
                Err(e) => json!({ "ok": false, "error": e.0 }),
            };
            fits.insert(rig.id.clone(), entry);
        }
        venue_list.push(json!({
            "id": pack.id,
            "title": pack.title,
            "t_mid_s": eyring_t_mid(&scene).ok().map(round2),
            "rig": scene.rig.summary(),
            "sub_level_db": scene.rig.tuning.sub_level_db,
            "occupancy": scene.venue.occupancy,
            "rigs": fits,
        }));
    }
    let rig_list: Vec<Value> = rigs
        .packs()
        .iter()
        .map(|r| json!({ "id": r.id, "title": r.title }))
        .collect();
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "venues": venue_list,
        "seats": presets::SEATS,
        "rigs": rig_list,
        "modes": MODES,
        "qualities": QUALITIES,
    }))
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn text<'a>(req: &'a Value, key: &str, default: &'a str) -> Result<&'a str, String> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::String(s)) => Ok(s),
        Some(_) => Err(format!("\"{key}\" must be a text")),
    }
}

fn number(req: &Value, key: &str) -> Result<Option<f64>, String> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() => Ok(Some(x)),
            _ => Err(format!("\"{key}\" must be a number")),
        },
    }
}

/// The scene of a request: the venue, then the rig, then the listener and
/// the adjustments, in the order the command-line tool applies them.
pub fn scene_of(req: &Value) -> Result<(Scene, String, Vec<String>), String> {
    let venue = text(req, "venue", "")?;
    if venue.is_empty() {
        return Err("\"venue\" is missing".into());
    }
    let mut scene = VenueLibrary::builtin()
        .scene(venue)
        .ok_or_else(|| format!("unknown venue '{venue}'"))?;
    let mut label = venue.to_string();
    let mut notes = Vec::new();
    let rig = text(req, "rig", "")?;
    if !rig.is_empty() {
        let pack = RigLibrary::builtin()
            .get(rig)
            .cloned()
            .ok_or_else(|| format!("unknown rig '{rig}'"))?;
        notes = pack
            .apply(&mut scene)
            .map_err(|e| format!("rig '{rig}': {}", e.0))?;
        label = format!("{label} + {rig}");
    }
    let seat = text(req, "seat", "foh")?;
    scene.listener.position =
        presets::seat_position(&scene, seat).ok_or_else(|| format!("unknown seat '{seat}'"))?;
    if let Some(yaw) = number(req, "yaw_deg")? {
        scene.listener.yaw_deg = yaw;
    }
    let mode = text(req, "mode", "binaural")?;
    scene.listener.receiver =
        receiver_by_name(mode).ok_or_else(|| format!("unknown mode '{mode}'"))?;
    scene.quality = match text(req, "quality", "standard")? {
        "draft" => Quality::Draft,
        "standard" => Quality::Standard,
        "high" => Quality::High,
        q => return Err(format!("unknown quality '{q}'")),
    };
    if let Some(offset) = number(req, "sub_offset_db")? {
        scene.rig.tuning.sub_level_db += offset;
    }
    if let Some(occupancy) = number(req, "occupancy")? {
        scene.venue.occupancy = occupancy;
    }
    scene.validate().map_err(|e| e.to_string())?;
    Ok((scene, format!("{label} @ {seat}"), notes))
}

fn impulse_responses(req: &Value) -> Result<Reply, String> {
    let (scene, label, notes) = scene_of(req)?;
    let rate = number(req, "rate")?.unwrap_or(48_000.0);
    if !(8000.0..=192_000.0).contains(&rate) {
        return Err("\"rate\" must be 8000 … 192000".into());
    }
    let ir = Simulator::new(rate)
        .simulate(&scene)
        .map_err(|e| e.to_string())?;
    let frames = ir.len();
    let mut audio = Vec::with_capacity(4 * frames);
    for input in &ir.h {
        for output in input {
            audio.extend_from_slice(output);
        }
    }
    let peak = audio.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let info: Value = serde_json::from_str(&info_json(&ir.info)).map_err(|e| e.to_string())?;
    let text = json!({
        "label": label,
        "notes": notes,
        "rate": rate,
        "frames": frames,
        "channels": 4,
        "seconds": frames as f64 / rate,
        "peak": peak,
        "level_db": pink_level_db(&audio, frames, rate),
        "sub_level_db": scene.rig.tuning.sub_level_db,
        "occupancy": scene.venue.occupancy,
        "info": info,
    })
    .to_string();
    Ok(Reply {
        text,
        audio,
        frames,
        channels: 4,
    })
}

/// How much louder than its input a programme with a pink spectrum comes out
/// of the four responses, in dB: the power gain for uncorrelated left and
/// right inputs, averaged over the two outputs, with every frequency from
/// 20 Hz to 20 kHz weighted by 1/f. Four responses that pass the signal
/// through (left→left and right→right a unit impulse) give 0 dB.
pub fn pink_level_db(audio: &[f32], frames: usize, rate: f64) -> f64 {
    if frames == 0 || audio.len() < 4 * frames {
        return 0.0;
    }
    let n = frames.next_power_of_two().max(1024);
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
    let mut time = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let top = (20_000.0f64).min(0.5 * rate);
    let (mut weighted, mut weights) = (0.0f64, 0.0f64);
    for ch in 0..4 {
        time[..frames].copy_from_slice(&audio[ch * frames..(ch + 1) * frames]);
        time[frames..].fill(0.0);
        if fft.process(&mut time, &mut spectrum).is_err() {
            return 0.0;
        }
        for (k, bin) in spectrum.iter().enumerate().skip(1) {
            let f = k as f64 * rate / n as f64;
            if (20.0..=top).contains(&f) {
                let p = bin.re as f64 * bin.re as f64 + bin.im as f64 * bin.im as f64;
                weighted += p / f;
                if ch == 0 {
                    weights += 1.0 / f;
                }
            }
        }
    }
    if weights <= 0.0 || weighted <= 0.0 {
        return 0.0;
    }
    10.0 * (weighted / (2.0 * weights)).log10()
}

// ---- The exports of the WebAssembly module ---------------------------------
//
// One request at a time: `lh_alloc` a buffer, write the request (UTF-8) into
// it, `lh_call`, read the reply through the `lh_text_*` and `lh_audio_*`
// functions, `lh_free` the request buffer. The reply stays valid until the
// next `lh_call`.

use std::cell::RefCell;

thread_local! {
    static LAST: RefCell<Reply> = RefCell::new(Reply::default());
}

/// Reserves `len` bytes for a request.
#[no_mangle]
pub extern "C" fn lh_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len.max(1));
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// Releases a buffer of [`lh_alloc`].
///
/// # Safety
/// `ptr` must come from `lh_alloc(len)` and not have been freed.
#[no_mangle]
pub unsafe extern "C" fn lh_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        drop(Vec::from_raw_parts(ptr, 0, len.max(1)));
    }
}

/// Answers the request in `ptr[..len]`. Returns 0, or 1 if the request
/// failed (the text of the reply is then `{"error": "…"}`).
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn lh_call(ptr: *const u8, len: usize) -> i32 {
    let bytes = if ptr.is_null() {
        &[][..]
    } else {
        std::slice::from_raw_parts(ptr, len)
    };
    let result = std::str::from_utf8(bytes)
        .map_err(|e| format!("request: {e}"))
        .and_then(handle);
    let (reply, status) = match result {
        Ok(reply) => (reply, 0),
        Err(error) => (
            Reply {
                text: json!({ "error": error }).to_string(),
                ..Reply::default()
            },
            1,
        ),
    };
    LAST.with(|last| *last.borrow_mut() = reply);
    status
}

/// The text of the last reply (UTF-8, not terminated).
#[no_mangle]
pub extern "C" fn lh_text_ptr() -> *const u8 {
    LAST.with(|last| last.borrow().text.as_ptr())
}

#[no_mangle]
pub extern "C" fn lh_text_len() -> usize {
    LAST.with(|last| last.borrow().text.len())
}

/// The samples of the last reply: `lh_audio_channels()` blocks of
/// `lh_audio_frames()` 32-bit floats.
#[no_mangle]
pub extern "C" fn lh_audio_ptr() -> *const f32 {
    LAST.with(|last| last.borrow().audio.as_ptr())
}

#[no_mangle]
pub extern "C" fn lh_audio_frames() -> usize {
    LAST.with(|last| last.borrow().frames)
}

#[no_mangle]
pub extern "C" fn lh_audio_channels() -> usize {
    LAST.with(|last| last.borrow().channels)
}
