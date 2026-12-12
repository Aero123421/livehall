//! C ABI for the livehall engine (see `include/livehall.h`).
//!
//! Threading contract:
//! * `lh_process` may be called from one audio thread at a time. It never
//!   blocks: a concurrent second caller gets `LH_ERR_BUSY` and silence.
//! * All other functions may be called from any thread, concurrently.
//! * Every entry point catches panics and reports `LH_ERR_PANIC` instead of
//!   unwinding into C.
//!
//! # Safety
//!
//! All functions taking pointers are `unsafe`: handles must come from
//! `lh_create*` and not be used after `lh_destroy`; strings must be
//! NUL-terminated; sample buffers must hold `frames` floats; error buffers
//! must be writable for `err_len` bytes. NULL pointers are detected and
//! reported as `LH_ERR_NULL`.
#![allow(clippy::missing_safety_doc)]

use livehall::acoustics::presets;
use livehall::acoustics::scene::Quality;
use livehall::acoustics::simulate::receiver_by_name;
use livehall::acoustics::VenueLibrary;
use livehall::{
    create_with, Controller, EngineConfig, InputLayout, OutputLayout, ParamId, Processor, Scene,
    Settings, Vec3, MAX_CHANNELS, PARAMS,
};
use std::ffi::{c_char, c_int, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;
use std::time::Duration;

pub const LH_OK: c_int = 0;
pub const LH_ERR_NULL: c_int = -1;
pub const LH_ERR_INVALID: c_int = -2;
pub const LH_ERR_BUSY: c_int = -3;
pub const LH_ERR_PANIC: c_int = -4;

/// Version of this C interface; it changes when existing functions change
/// incompatibly (new functions do not change it).
pub const LH_ABI_VERSION: u32 = 2;

pub const LH_IN_MONO: c_int = 0;
pub const LH_IN_STEREO: c_int = 1;
pub const LH_IN_STEREO_SUB: c_int = 2;
pub const LH_OUT_RECEIVER: c_int = 0;
pub const LH_OUT_MONO: c_int = 1;
pub const LH_OUT_AMBISONICS: c_int = 2;

/// Opaque engine handle.
pub struct LhEngine {
    controller: Controller,
    audio: Mutex<Audio>,
    latency: u32,
}

/// Audio-thread state: the processor and fixed scratch buffers that make
/// in-place processing (output buffer = input buffer) safe.
struct Audio {
    processor: Processor,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    /// Copies of the inputs for `lh_process_multi` (in-place processing).
    scratch: Vec<Vec<f32>>,
}

const SCRATCH: usize = 1024;

fn write_err(buf: *mut c_char, len: usize, msg: &str) {
    if buf.is_null() || len == 0 {
        return;
    }
    // A message that does not fit is cut between two characters, so that
    // what arrives is still valid UTF-8 ("270°" is not cut inside the "°").
    let mut n = msg.len().min(len - 1);
    while !msg.is_char_boundary(n) {
        n -= 1;
    }
    // SAFETY: caller provides a writable buffer of `len` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(msg.as_ptr(), buf as *mut u8, n);
        *buf.add(n) = 0;
    }
}

fn cstr<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    // SAFETY: caller passes a NUL-terminated string.
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

fn engine<'a>(e: *const LhEngine) -> Option<&'a LhEngine> {
    // SAFETY: handles come from `lh_create*` and stay valid until `lh_destroy`.
    unsafe { e.as_ref() }
}

fn build(fs: f64, scene: Result<Scene, String>, err: *mut c_char, err_len: usize) -> *mut LhEngine {
    build_with(EngineConfig::new(fs), scene, err, err_len)
}

fn build_with(
    cfg: EngineConfig,
    scene: Result<Scene, String>,
    err: *mut c_char,
    err_len: usize,
) -> *mut LhEngine {
    let settings = scene.and_then(|s| Settings::new(s).map_err(|e| e.to_string()));
    build_from(cfg, settings, err, err_len)
}

fn build_from(
    cfg: EngineConfig,
    settings: Result<Settings, String>,
    err: *mut c_char,
    err_len: usize,
) -> *mut LhEngine {
    let settings = match settings {
        Ok(s) => s,
        Err(m) => {
            write_err(err, err_len, &m);
            return std::ptr::null_mut();
        }
    };
    match create_with(settings, cfg) {
        Ok((controller, processor)) => Box::into_raw(Box::new(LhEngine {
            controller,
            latency: processor.latency_samples() as u32,
            audio: Mutex::new(Audio {
                processor,
                scratch_l: vec![0.0; SCRATCH],
                scratch_r: vec![0.0; SCRATCH],
                scratch: vec![vec![0.0; SCRATCH]; MAX_CHANNELS],
            }),
        })),
        Err(e) => {
            write_err(err, err_len, &e.to_string());
            std::ptr::null_mut()
        }
    }
}

/// Library version, e.g. "0.1.0".
#[no_mangle]
pub extern "C" fn lh_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

/// Create an engine from a built-in preset ("club", "hall", "arena",
/// "dome", "outdoor"; NULL = "arena"). Blocks until the first impulse
/// response is ready. Returns NULL on error (message in `err`).
#[no_mangle]
pub unsafe extern "C" fn lh_create(
    sample_rate: f64,
    preset: *const c_char,
    err: *mut c_char,
    err_len: usize,
) -> *mut LhEngine {
    guard(std::ptr::null_mut(), || {
        let name = if preset.is_null() {
            Some("arena")
        } else {
            cstr(preset)
        };
        let scene = name
            .and_then(|n| VenueLibrary::builtin().scene(n))
            .ok_or_else(|| "unknown venue".to_string());
        build(sample_rate, scene, err, err_len)
    })
}

/// Create an engine from a scene in JSON (see `livehall scene`).
#[no_mangle]
pub unsafe extern "C" fn lh_create_json(
    sample_rate: f64,
    json: *const c_char,
    err: *mut c_char,
    err_len: usize,
) -> *mut LhEngine {
    guard(std::ptr::null_mut(), || {
        let scene = cstr(json)
            .ok_or_else(|| "scene JSON is NULL or not UTF-8".to_string())
            .and_then(|s| Scene::from_json(s).map_err(|e| e.to_string()));
        build(sample_rate, scene, err, err_len)
    })
}

/// Destroy an engine (waits for a running simulation to finish).
#[no_mangle]
pub unsafe extern "C" fn lh_destroy(e: *mut LhEngine) {
    if e.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the pointer came from Box::into_raw in `build`.
        drop(unsafe { Box::from_raw(e) });
    }));
}

/// Process `frames` samples (audio thread; real-time safe). In-place
/// processing is allowed: any of the four pointers may be equal.
#[no_mangle]
pub unsafe extern "C" fn lh_process(
    e: *mut LhEngine,
    in_l: *const f32,
    in_r: *const f32,
    out_l: *mut f32,
    out_r: *mut f32,
    frames: u32,
) -> c_int {
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            return LH_ERR_NULL;
        };
        if in_l.is_null() || in_r.is_null() || out_l.is_null() || out_r.is_null() {
            return LH_ERR_NULL;
        }
        let n = frames as usize;
        let Ok(mut guard) = eng.audio.try_lock() else {
            // Concurrent misuse: never block the audio thread.
            for k in 0..n {
                // SAFETY: caller guarantees `frames` writable samples.
                unsafe {
                    *out_l.add(k) = 0.0;
                    *out_r.add(k) = 0.0;
                }
            }
            return LH_ERR_BUSY;
        };
        let a = &mut *guard;
        let mut done = 0;
        while done < n {
            let m = (n - done).min(SCRATCH);
            // SAFETY: the caller guarantees `frames` readable/writable samples
            // at each pointer. Inputs are copied into our own buffers before
            // any output is written, so aliasing pointers are fine; only one
            // slice per pointer is alive at any time.
            unsafe {
                std::ptr::copy_nonoverlapping(in_l.add(done), a.scratch_l.as_mut_ptr(), m);
                std::ptr::copy_nonoverlapping(in_r.add(done), a.scratch_r.as_mut_ptr(), m);
            }
            let (ol, or) = if out_l == out_r {
                // Same output buffer for both channels: render left only.
                (
                    unsafe { std::slice::from_raw_parts_mut(out_l.add(done), m) },
                    None,
                )
            } else {
                unsafe {
                    (
                        std::slice::from_raw_parts_mut(out_l.add(done), m),
                        Some(std::slice::from_raw_parts_mut(out_r.add(done), m)),
                    )
                }
            };
            match or {
                Some(or) => a
                    .processor
                    .process(&a.scratch_l[..m], &a.scratch_r[..m], ol, or),
                None => {
                    let mut tmp = [0f32; SCRATCH];
                    a.processor
                        .process(&a.scratch_l[..m], &a.scratch_r[..m], ol, &mut tmp[..m]);
                }
            }
            done += m;
        }
        LH_OK
    })
}

/// Output latency in samples.
#[no_mangle]
pub unsafe extern "C" fn lh_latency(e: *const LhEngine) -> u32 {
    guard(0, || engine(e).map(|eng| eng.latency).unwrap_or(0))
}

fn update(e: *const LhEngine, f: impl FnOnce(&mut Scene) -> Result<(), String>) -> c_int {
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            return LH_ERR_NULL;
        };
        // Read, edit and write in one step (atomic against other callers).
        let mut failed = false;
        let result = eng.controller.update(|scene| {
            let mut edited = scene.clone();
            match f(&mut edited) {
                Ok(()) => *scene = edited,
                Err(_) => failed = true,
            }
        });
        if failed || result.is_err() {
            LH_ERR_INVALID
        } else {
            LH_OK
        }
    })
}

/// Move the listener (metres; x = house right, y = away from the stage,
/// z = up) and turn the head (degrees, 0 = facing the stage, + = right).
#[no_mangle]
pub unsafe extern "C" fn lh_set_listener(
    e: *mut LhEngine,
    x: f64,
    y: f64,
    z: f64,
    yaw_deg: f64,
) -> c_int {
    update(e, |s| {
        s.listener.position = Vec3::new(x, y, z);
        s.listener.yaw_deg = yaw_deg;
        Ok(())
    })
}

/// Move the listener to a named seat: "front", "foh", "middle", "back",
/// "side", "stands".
#[no_mangle]
pub unsafe extern "C" fn lh_set_seat(e: *mut LhEngine, seat: *const c_char) -> c_int {
    let Some(seat) = cstr(seat) else {
        return LH_ERR_NULL;
    };
    update(e, |s| {
        s.listener.position = presets::seat_position(s, seat).ok_or("unknown seat")?;
        Ok(())
    })
}

/// Switch to another preset venue (keeps receiver, mix and quality; the
/// listener goes to that venue's FOH seat).
#[no_mangle]
pub unsafe extern "C" fn lh_set_preset(e: *mut LhEngine, preset: *const c_char) -> c_int {
    let Some(name) = cstr(preset) else {
        return LH_ERR_NULL;
    };
    update(e, |s| {
        let mut n = VenueLibrary::builtin().scene(name).ok_or("unknown venue")?;
        n.listener.receiver = s.listener.receiver;
        n.mix = s.mix.clone();
        n.quality = s.quality;
        *s = n;
        Ok(())
    })
}

/// 0 = binaural (headphones), 1 = stereo (ORTF, loudspeakers), 2 = omni.
#[no_mangle]
pub unsafe extern "C" fn lh_set_receiver(e: *mut LhEngine, receiver: c_int) -> c_int {
    let name = match receiver {
        0 => "binaural",
        1 => "stereo",
        2 => "omni",
        _ => return LH_ERR_INVALID,
    };
    update(e, |s| {
        s.listener.receiver = receiver_by_name(name).ok_or("receiver")?;
        Ok(())
    })
}

/// Level of direct sound, early reflections and late reverberation (dB).
#[no_mangle]
pub unsafe extern "C" fn lh_set_mix(
    e: *mut LhEngine,
    direct_db: f64,
    reflections_db: f64,
    late_db: f64,
) -> c_int {
    update(e, |s| {
        s.mix.direct_db = direct_db;
        s.mix.reflections_db = reflections_db;
        s.mix.late_db = late_db;
        Ok(())
    })
}

/// 0 = draft, 1 = standard, 2 = high.
#[no_mangle]
pub unsafe extern "C" fn lh_set_quality(e: *mut LhEngine, quality: c_int) -> c_int {
    let q = match quality {
        0 => Quality::Draft,
        1 => Quality::Standard,
        2 => Quality::High,
        _ => return LH_ERR_INVALID,
    };
    update(e, |s| {
        s.quality = q;
        Ok(())
    })
}

/// Replace the whole scene with JSON.
#[no_mangle]
pub unsafe extern "C" fn lh_set_scene_json(
    e: *mut LhEngine,
    json: *const c_char,
    err: *mut c_char,
    err_len: usize,
) -> c_int {
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            return LH_ERR_NULL;
        };
        let Some(text) = cstr(json) else {
            return LH_ERR_NULL;
        };
        match Scene::from_json(text)
            .map_err(|e| e.to_string())
            .and_then(|s| eng.controller.set_scene(s).map_err(|e| e.to_string()))
        {
            Ok(()) => LH_OK,
            Err(m) => {
                write_err(err, err_len, &m);
                LH_ERR_INVALID
            }
        }
    })
}

/// Output gain in dB (real-time safe; smoothed).
#[no_mangle]
pub unsafe extern "C" fn lh_set_master_gain_db(e: *mut LhEngine, db: f32) {
    guard((), || {
        if let Some(eng) = engine(e) {
            eng.controller.set_master_gain_db(db);
        }
    });
}

/// Wait until the latest change has been simulated. 1 = done, 0 = timeout.
#[no_mangle]
pub unsafe extern "C" fn lh_wait(e: *mut LhEngine, timeout_ms: u32) -> c_int {
    guard(LH_ERR_PANIC, || match engine(e) {
        Some(eng) => eng
            .controller
            .wait_simulated(Duration::from_millis(timeout_ms as u64)) as c_int,
        None => LH_ERR_NULL,
    })
}

/// 1 if the audio output already reflects the latest change.
#[no_mangle]
pub unsafe extern "C" fn lh_is_current(e: *const LhEngine) -> c_int {
    guard(0, || {
        engine(e)
            .map(|eng| eng.controller.is_current() as c_int)
            .unwrap_or(0)
    })
}

/// Current scene as JSON. Free with `lh_string_free`.
#[no_mangle]
pub unsafe extern "C" fn lh_scene_json(e: *const LhEngine) -> *mut c_char {
    guard(std::ptr::null_mut(), || match engine(e) {
        Some(eng) => CString::new(eng.controller.scene().to_json())
            .map(|c| c.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    })
}

/// Diagnostics of the latest simulation as JSON. Free with `lh_string_free`.
#[no_mangle]
pub unsafe extern "C" fn lh_info_json(e: *const LhEngine) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let Some(eng) = engine(e) else {
            return std::ptr::null_mut();
        };
        let Some(info) = eng.controller.info() else {
            return std::ptr::null_mut();
        };
        let json = livehall::acoustics::simulate::info_json(&info);
        CString::new(json)
            .map(|c| c.into_raw())
            .unwrap_or(std::ptr::null_mut())
    })
}

/// Free a string returned by this library.
#[no_mangle]
pub unsafe extern "C" fn lh_string_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: the string was created by CString::into_raw above.
        drop(unsafe { CString::from_raw(s) });
    }
}

/// Copy the error of the latest background simulation into `buf`.
/// Returns 1 if there was an error, 0 otherwise.
#[no_mangle]
pub unsafe extern "C" fn lh_last_error(e: *const LhEngine, buf: *mut c_char, len: usize) -> c_int {
    guard(0, || {
        match engine(e).and_then(|eng| eng.controller.last_error()) {
            Some(m) => {
                write_err(buf, len, &m);
                1
            }
            None => 0,
        }
    })
}

// ---------------------------------------------------------------------------
// Channel layouts, plug-in support, venue packs (ABI version 2)
// ---------------------------------------------------------------------------

/// Version of this C interface (see `LH_ABI_VERSION`).
#[no_mangle]
pub extern "C" fn lh_abi_version() -> u32 {
    LH_ABI_VERSION
}

/// Settings from a string: a venue id, or the JSON of a scene, of a saved
/// state or of a venue pack.
fn settings_from(text: &str) -> Result<Settings, String> {
    let from_scene = |scene: Scene| Settings::new(scene).map_err(|e| e.to_string());
    if !text.trim_start().starts_with('{') {
        return VenueLibrary::builtin()
            .scene(text)
            .ok_or_else(|| format!("unknown venue '{text}'"))
            .and_then(from_scene);
    }
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    match value.get("format").and_then(|f| f.as_str()) {
        Some("livehall-venue") => livehall::acoustics::VenuePack::from_json(text)
            .and_then(|p| p.scene())
            .map_err(|e| e.to_string())
            .and_then(from_scene),
        _ => Settings::from_state_json(text).map_err(|e| e.to_string()),
    }
}

/// Create an engine with explicit channel layouts.
///
/// `venue`: a venue id ("club", "theater", …; NULL = "arena") or JSON: a
/// scene, a saved state (restored completely) or a venue pack. `inputs`: `LH_IN_*`, `outputs`:
/// `LH_OUT_*`. `limiter`: non-zero adds the output limiter (and its
/// look-ahead as latency, see `lh_latency`).
#[no_mangle]
pub unsafe extern "C" fn lh_create_ex(
    sample_rate: f64,
    venue: *const c_char,
    inputs: c_int,
    outputs: c_int,
    limiter: c_int,
    err: *mut c_char,
    err_len: usize,
) -> *mut LhEngine {
    guard(std::ptr::null_mut(), || {
        let inputs = match inputs {
            LH_IN_MONO => InputLayout::Mono,
            LH_IN_STEREO => InputLayout::Stereo,
            LH_IN_STEREO_SUB => InputLayout::StereoSub,
            _ => {
                write_err(err, err_len, "unknown input layout");
                return std::ptr::null_mut();
            }
        };
        let outputs = match outputs {
            LH_OUT_RECEIVER => OutputLayout::Receiver,
            LH_OUT_MONO => OutputLayout::Mono,
            LH_OUT_AMBISONICS => OutputLayout::Ambisonics,
            _ => {
                write_err(err, err_len, "unknown output layout");
                return std::ptr::null_mut();
            }
        };
        let text = if venue.is_null() {
            Some("arena")
        } else {
            cstr(venue)
        };
        let settings = text
            .ok_or_else(|| "venue is not UTF-8".to_string())
            .and_then(settings_from);
        let mut cfg = EngineConfig::new(sample_rate).with_layout(inputs, outputs);
        cfg.limiter = limiter != 0;
        build_from(cfg, settings, err, err_len)
    })
}

/// Number of input channels of the engine.
#[no_mangle]
pub unsafe extern "C" fn lh_input_channels(e: *const LhEngine) -> u32 {
    guard(0, || {
        engine(e).map_or(0, |eng| eng.controller.config().inputs.channels() as u32)
    })
}

/// Number of output channels of the engine.
#[no_mangle]
pub unsafe extern "C" fn lh_output_channels(e: *const LhEngine) -> u32 {
    guard(0, || {
        engine(e).map_or(0, |eng| eng.controller.config().outputs.channels() as u32)
    })
}

/// Process `frames` samples of any layout (audio thread; real-time safe).
/// `inputs` points to `n_in` channel pointers, `outputs` to `n_out`; a NULL
/// input channel is silence. Inputs may alias outputs (in-place processing);
/// two outputs must not be the same buffer.
#[no_mangle]
pub unsafe extern "C" fn lh_process_multi(
    e: *mut LhEngine,
    inputs: *const *const f32,
    n_in: u32,
    outputs: *const *mut f32,
    n_out: u32,
    frames: u32,
) -> c_int {
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            return LH_ERR_NULL;
        };
        let (n_in, n_out) = (n_in as usize, n_out as usize);
        if (n_in > 0 && inputs.is_null()) || (n_out > 0 && outputs.is_null()) {
            return LH_ERR_NULL;
        }
        if n_in > MAX_CHANNELS || n_out > MAX_CHANNELS {
            return LH_ERR_INVALID;
        }
        // SAFETY: the caller passes `n_in` / `n_out` readable pointers.
        let ins: &[*const f32] = if n_in == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(inputs, n_in) }
        };
        let outs: &[*mut f32] = if n_out == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(outputs, n_out) }
        };
        if outs.iter().any(|p| p.is_null()) {
            return LH_ERR_NULL;
        }
        for (i, a) in outs.iter().enumerate() {
            if outs[..i].contains(a) {
                return LH_ERR_INVALID;
            }
        }
        let n = frames as usize;
        let Ok(mut guard) = eng.audio.try_lock() else {
            for &p in outs {
                // SAFETY: `frames` writable samples per output channel.
                unsafe { std::slice::from_raw_parts_mut(p, n) }.fill(0.0);
            }
            return LH_ERR_BUSY;
        };
        let a = &mut *guard;
        let mut done = 0;
        while done < n {
            let m = (n - done).min(SCRATCH);
            // Copy the inputs first: afterwards only the output slices are
            // alive, so inputs may alias outputs.
            for (buf, &p) in a.scratch.iter_mut().zip(ins) {
                if p.is_null() {
                    buf[..m].fill(0.0);
                } else {
                    // SAFETY: `frames` readable samples per input channel.
                    unsafe { std::ptr::copy_nonoverlapping(p.add(done), buf.as_mut_ptr(), m) };
                }
            }
            let in_refs: [&[f32]; MAX_CHANNELS] = std::array::from_fn(|c| &a.scratch[c][..m]);
            let mut out_refs: [&mut [f32]; MAX_CHANNELS] = std::array::from_fn(|c| {
                match outs.get(c) {
                    // SAFETY: distinct, non-NULL, `frames` writable samples.
                    Some(&p) => unsafe { std::slice::from_raw_parts_mut(p.add(done), m) },
                    None => &mut [][..],
                }
            });
            a.processor
                .process_multi(&in_refs[..n_in], &mut out_refs[..n_out]);
            done += m;
        }
        LH_OK
    })
}

/// How long the output rings after the input stops, in samples (the length
/// of the longer of the response and dry path, plus the latency).
#[no_mangle]
pub unsafe extern "C" fn lh_tail(e: *const LhEngine) -> u64 {
    guard(0, || {
        engine(e).map_or(0, |eng| eng.controller.tail_samples())
    })
}

/// Clear the signal state at the start of the next processed block (e.g.
/// when playback restarts). May be called from any thread.
#[no_mangle]
pub unsafe extern "C" fn lh_reset(e: *mut LhEngine) -> c_int {
    guard(LH_ERR_PANIC, || match engine(e) {
        Some(eng) => {
            eng.controller.request_reset();
            LH_OK
        }
        None => LH_ERR_NULL,
    })
}

/// Synchronous mode for offline rendering: while on, every change returns
/// only when its simulation has finished (never use from the audio thread).
#[no_mangle]
pub unsafe extern "C" fn lh_set_offline(e: *mut LhEngine, offline: c_int) -> c_int {
    guard(LH_ERR_PANIC, || match engine(e) {
        Some(eng) => {
            eng.controller.set_offline(offline != 0);
            LH_OK
        }
        None => LH_ERR_NULL,
    })
}

/// Description of an automatable parameter. The strings are static.
#[repr(C)]
pub struct LhParamInfo {
    pub id: u32,
    pub key: *const c_char,
    pub name: *const c_char,
    pub unit: *const c_char,
    pub min: f64,
    pub max: f64,
    pub default_value: f64,
    /// Non-zero for on/off parameters.
    pub stepped: c_int,
    /// 0 = real-time, 1 = re-synthesis (~0.1 s), 2 = geometry (~0.3 s),
    /// 3 = venue (~1 s).
    pub cost: c_int,
}

fn param_strings() -> &'static Vec<[CString; 3]> {
    static STRINGS: std::sync::OnceLock<Vec<[CString; 3]>> = std::sync::OnceLock::new();
    STRINGS.get_or_init(|| {
        PARAMS
            .iter()
            .map(|p| [p.key, p.name, p.unit].map(|s| CString::new(s).unwrap_or_default()))
            .collect()
    })
}

/// Number of parameters; their ids are 0 … count − 1.
#[no_mangle]
pub extern "C" fn lh_param_count() -> u32 {
    PARAMS.len() as u32
}

/// Describe parameter `id`.
#[no_mangle]
pub unsafe extern "C" fn lh_param_info(id: u32, out: *mut LhParamInfo) -> c_int {
    guard(LH_ERR_PANIC, || {
        if out.is_null() {
            return LH_ERR_NULL;
        }
        let Some(p) = PARAMS.get(id as usize) else {
            return LH_ERR_INVALID;
        };
        let strings = &param_strings()[id as usize];
        let info = LhParamInfo {
            id,
            key: strings[0].as_ptr(),
            name: strings[1].as_ptr(),
            unit: strings[2].as_ptr(),
            min: p.min,
            max: p.max,
            default_value: p.default,
            stepped: p.stepped as c_int,
            cost: p.cost as c_int,
        };
        // SAFETY: `out` is writable for one LhParamInfo.
        unsafe { out.write(info) };
        LH_OK
    })
}

/// Set parameter `id` to a plain value (clamped to its range).
#[no_mangle]
pub unsafe extern "C" fn lh_set_param(e: *mut LhEngine, id: u32, value: f64) -> c_int {
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            return LH_ERR_NULL;
        };
        match ParamId::from_index(id) {
            Some(p) if eng.controller.set_param(p, value).is_ok() => LH_OK,
            _ => LH_ERR_INVALID,
        }
    })
}

/// The plain value of parameter `id` (NaN for an unknown id or handle).
#[no_mangle]
pub unsafe extern "C" fn lh_get_param(e: *const LhEngine, id: u32) -> f64 {
    guard(f64::NAN, || match (engine(e), ParamId::from_index(id)) {
        (Some(eng), Some(p)) => eng.controller.param(p),
        _ => f64::NAN,
    })
}

/// Display text of a plain value of parameter `id`, e.g. "-3.0 dB".
#[no_mangle]
pub unsafe extern "C" fn lh_param_text(id: u32, value: f64, buf: *mut c_char, len: usize) -> c_int {
    guard(LH_ERR_PANIC, || match ParamId::from_index(id) {
        Some(p) => {
            write_err(buf, len, &p.format(value));
            LH_OK
        }
        None => LH_ERR_INVALID,
    })
}

/// The complete state (scene and real-time parameters) as JSON, for a
/// host's session file. Free with `lh_string_free`.
#[no_mangle]
pub unsafe extern "C" fn lh_state_json(e: *const LhEngine) -> *mut c_char {
    guard(std::ptr::null_mut(), || match engine(e) {
        Some(eng) => CString::new(eng.controller.state_json())
            .map(|c| c.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    })
}

/// Restore a state written by `lh_state_json` of this or an older version;
/// a plain scene or a venue pack is accepted too. On error nothing changes.
#[no_mangle]
pub unsafe extern "C" fn lh_set_state_json(e: *mut LhEngine, json: *const c_char) -> c_int {
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            return LH_ERR_NULL;
        };
        let Some(text) = cstr(json) else {
            return LH_ERR_NULL;
        };
        // A state, a scene or a venue pack.
        match settings_from(text)
            .and_then(|s| eng.controller.apply_settings(s).map_err(|e| e.to_string()))
        {
            Ok(()) => LH_OK,
            Err(_) => LH_ERR_INVALID,
        }
    })
}

/// Output meters since the previous call: `peak` receives the linear peak of
/// each of up to four output channels, `gain_reduction_db` the strongest
/// gain reduction of the limiter (≤ 0). Either pointer may be NULL.
#[no_mangle]
pub unsafe extern "C" fn lh_meters(
    e: *const LhEngine,
    peak: *mut f32,
    gain_reduction_db: *mut f32,
) -> c_int {
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            return LH_ERR_NULL;
        };
        let m = eng.controller.meters();
        if !peak.is_null() {
            // SAFETY: `peak` is writable for four floats.
            unsafe { std::ptr::copy_nonoverlapping(m.peak.as_ptr(), peak, MAX_CHANNELS) };
        }
        if !gain_reduction_db.is_null() {
            // SAFETY: writable for one float.
            unsafe { gain_reduction_db.write(m.gain_reduction_db) };
        }
        LH_OK
    })
}

/// The built-in venues as a JSON array of `{"id", "title"}`. Free with
/// `lh_string_free`.
#[no_mangle]
pub extern "C" fn lh_venues_json() -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let list: Vec<serde_json::Value> = VenueLibrary::builtin()
            .packs()
            .iter()
            .map(|p| serde_json::json!({"id": p.id, "title": p.title}))
            .collect();
        CString::new(serde_json::Value::Array(list).to_string())
            .map(|c| c.into_raw())
            .unwrap_or(std::ptr::null_mut())
    })
}

/// The built-in PA rigs as a JSON array of `{"id", "title", "description"}`.
/// Free with `lh_string_free`.
#[no_mangle]
pub extern "C" fn lh_rigs_json() -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let list: Vec<serde_json::Value> = livehall::RigLibrary::builtin()
            .packs()
            .iter()
            .map(
                |p| serde_json::json!({"id": p.id, "title": p.title, "description": p.description}),
            )
            .collect();
        CString::new(serde_json::Value::Array(list).to_string())
            .map(|c| c.into_raw())
            .unwrap_or(std::ptr::null_mut())
    })
}

/// The cabinet models a rig can use, as a JSON array of
/// `{"id", "description", "model"}`. Free with `lh_string_free`.
#[no_mangle]
pub extern "C" fn lh_cabinets_json() -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        serde_json::to_string(&livehall::acoustics::cabinet::catalogue())
            .ok()
            .and_then(|s| CString::new(s).ok())
            .map(|c| c.into_raw())
            .unwrap_or(std::ptr::null_mut())
    })
}

/// Replace the PA by another rig, fitted to the current venue. `rig`: a rig
/// id (see `lh_rigs_json`) or a rig pack (JSON). `notes` (may be NULL)
/// receives what the design left out because the venue has no use or no
/// room for it, one note per line — or, on error, the reason; it always
/// holds a terminated string when the function returns (an empty one if
/// there is nothing to say). On error nothing changes.
///
/// The rig brings its own system tuning: the sub-tuning parameter has the
/// rig's value afterwards (read it again if you display it).
#[no_mangle]
pub unsafe extern "C" fn lh_set_rig(
    e: *mut LhEngine,
    rig: *const c_char,
    notes: *mut c_char,
    notes_len: usize,
) -> c_int {
    write_err(notes, notes_len, "");
    guard(LH_ERR_PANIC, || {
        let Some(eng) = engine(e) else {
            write_err(notes, notes_len, "the engine handle is NULL");
            return LH_ERR_NULL;
        };
        let Some(text) = cstr(rig) else {
            write_err(notes, notes_len, "the rig is NULL or not UTF-8");
            return LH_ERR_NULL;
        };
        let pack = if text.trim_start().starts_with('{') {
            livehall::RigPack::from_json(text).map_err(|e| e.0)
        } else {
            livehall::RigLibrary::builtin()
                .get(text)
                .cloned()
                .ok_or_else(|| format!("unknown rig '{text}'"))
        };
        match pack.and_then(|p| eng.controller.set_rig(&p).map_err(|e| e.to_string())) {
            Ok(n) => {
                write_err(notes, notes_len, &n.join("\n"));
                LH_OK
            }
            Err(m) => {
                write_err(notes, notes_len, &m);
                LH_ERR_INVALID
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_complete_text_whatever_happens() {
        unsafe {
            let mut err = [0 as c_char; 256];
            let e = lh_create(48000.0, c"hall".as_ptr(), err.as_mut_ptr(), err.len());
            assert!(!e.is_null());
            lh_set_offline(e, 1);
            // The notes of this rig in the hall contain "270°".
            let mut full = [0x7f as c_char; 512];
            assert_eq!(
                lh_set_rig(e, c"arena-270".as_ptr(), full.as_mut_ptr(), full.len()),
                LH_OK
            );
            let text = CStr::from_ptr(full.as_ptr()).to_str().unwrap().to_string();
            let cut = text.find('°').expect("a degree sign in the notes");
            // A buffer that ends inside the two bytes of the "°": 0.4.0
            // copied half the character, and the text was no longer UTF-8.
            for len in [cut + 1, cut + 2, cut + 3, 1, 2] {
                let mut small = vec![0x7f as c_char; len + 4];
                assert_eq!(
                    lh_set_rig(e, c"arena-270".as_ptr(), small.as_mut_ptr(), len),
                    LH_OK
                );
                let got = CStr::from_ptr(small.as_ptr())
                    .to_str()
                    .unwrap_or_else(|_| panic!("not UTF-8 with a buffer of {len}"));
                assert!(text.starts_with(got) && got.len() < len, "{len}: {got:?}");
                // Nothing is written beyond the buffer.
                assert!(small[len..].iter().all(|&c| c == 0x7f));
            }
            // Whatever the result, the buffer holds a terminated string
            // afterwards, not what was in it before.
            for (engine, rig, code) in [
                (std::ptr::null_mut(), c"touring".as_ptr(), LH_ERR_NULL),
                (e, std::ptr::null(), LH_ERR_NULL),
                (e, c"no-such-rig".as_ptr(), LH_ERR_INVALID),
                (e, c"touring".as_ptr(), LH_OK),
            ] {
                let mut notes = [0x7f as c_char; 64];
                assert_eq!(
                    lh_set_rig(engine, rig, notes.as_mut_ptr(), notes.len()),
                    code
                );
                let n = CStr::from_ptr(notes.as_ptr()).to_str().unwrap();
                assert!(n.len() < 64 && !n.contains('\u{7f}'), "{code}: {n:?}");
                assert_eq!(n.is_empty(), code == LH_OK, "{code}: {n:?}");
            }
            lh_destroy(e);
        }
    }

    #[test]
    fn rigs_are_listed_and_switched() {
        unsafe {
            let list = lh_rigs_json();
            let text = CStr::from_ptr(list).to_str().unwrap().to_string();
            lh_string_free(list);
            let rigs: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(rigs.as_array().unwrap().len() >= 10);
            assert!(text.contains("\"touring\"") && text.contains("\"frontal-5\""));
            let cabs = lh_cabinets_json();
            let text = CStr::from_ptr(cabs).to_str().unwrap().to_string();
            lh_string_free(cabs);
            assert!(text.contains("large-line") && text.contains("coverage_deg"));

            let mut err = [0 as c_char; 256];
            let e = lh_create(48000.0, c"hall".as_ptr(), err.as_mut_ptr(), err.len());
            assert!(!e.is_null());
            lh_set_offline(e, 1);
            let scene = lh_scene_json(e);
            let before = CStr::from_ptr(scene).to_str().unwrap().to_string();
            lh_string_free(scene);
            let mut notes = [0 as c_char; 512];
            // A rig by id, with a note about what the hall has no use for.
            assert_eq!(
                lh_set_rig(
                    e,
                    c"touring-large".as_ptr(),
                    notes.as_mut_ptr(),
                    notes.len()
                ),
                LH_OK
            );
            let n = CStr::from_ptr(notes.as_ptr()).to_str().unwrap();
            assert!(n.contains("side hangs left out"), "{n}");
            let scene = lh_scene_json(e);
            let after = CStr::from_ptr(scene).to_str().unwrap().to_string();
            lh_string_free(scene);
            assert!(after.contains("large-line") && after.contains("front_fills"));
            assert_ne!(before, after);
            // The sound follows.
            let info = lh_info_json(e);
            let text = CStr::from_ptr(info).to_str().unwrap().to_string();
            lh_string_free(info);
            assert!(text.contains("front fills"), "{text}");
            // An unknown rig and a broken pack change nothing and say why.
            assert_eq!(
                lh_set_rig(e, c"no-such-rig".as_ptr(), notes.as_mut_ptr(), notes.len()),
                LH_ERR_INVALID
            );
            let n = CStr::from_ptr(notes.as_ptr()).to_str().unwrap();
            assert!(n.contains("unknown rig"), "{n}");
            assert_eq!(
                lh_set_rig(
                    e,
                    c"{\"format\":\"livehall-rig\"}".as_ptr(),
                    std::ptr::null_mut(),
                    0
                ),
                LH_ERR_INVALID
            );
            let scene = lh_scene_json(e);
            assert_eq!(CStr::from_ptr(scene).to_str().unwrap(), after);
            lh_string_free(scene);
            // A rig pack as JSON.
            let pack = c"{\"format\":\"livehall-rig\",\"version\":1,\"id\":\"mine\",\"title\":\"Mine\",\"rig\":{\"mains\":{\"cabinet\":\"compact-line\"},\"subs\":{\"arrangement\":\"stacks\"}}}";
            assert_eq!(
                lh_set_rig(e, pack.as_ptr(), notes.as_mut_ptr(), notes.len()),
                LH_OK
            );
            assert_eq!(
                lh_set_rig(
                    std::ptr::null_mut(),
                    c"touring".as_ptr(),
                    std::ptr::null_mut(),
                    0
                ),
                LH_ERR_NULL
            );
            lh_destroy(e);
        }
    }

    #[test]
    fn c_api_round_trip() {
        unsafe { round_trip() }
    }

    unsafe fn round_trip() {
        let mut err = [0 as c_char; 256];
        let e = lh_create(48000.0, c"club".as_ptr(), err.as_mut_ptr(), err.len());
        assert!(!e.is_null());
        let n = 512;
        let x = vec![0.1f32; n];
        let mut l = vec![0f32; n];
        let mut r = vec![0f32; n];
        assert_eq!(
            lh_process(
                e,
                x.as_ptr(),
                x.as_ptr(),
                l.as_mut_ptr(),
                r.as_mut_ptr(),
                n as u32
            ),
            LH_OK
        );
        assert_eq!(lh_set_seat(e, c"back".as_ptr()), LH_OK);
        assert_eq!(lh_set_seat(e, c"nowhere".as_ptr()), LH_ERR_INVALID);
        assert_eq!(lh_set_listener(e, 1e6, 0.0, 0.0, 0.0), LH_ERR_INVALID);
        assert_eq!(lh_set_receiver(e, 7), LH_ERR_INVALID);
        assert_eq!(lh_wait(e, 30_000), 1);
        let s = lh_scene_json(e);
        assert!(!s.is_null());
        let text = unsafe { CStr::from_ptr(s) }.to_str().unwrap().to_owned();
        lh_string_free(s);
        assert_eq!(
            lh_set_scene_json(
                e,
                CString::new(text).unwrap().as_ptr(),
                err.as_mut_ptr(),
                err.len()
            ),
            LH_OK
        );
        assert_eq!(
            lh_set_scene_json(e, c"{}".as_ptr(), err.as_mut_ptr(), err.len()),
            LH_ERR_INVALID
        );
        let info = lh_info_json(e);
        assert!(!info.is_null());
        lh_string_free(info);
        assert_eq!(lh_latency(e), 64);
        // In-place processing (output = input) is allowed.
        let mut buf = vec![0.25f32; 3000];
        let p = buf.as_mut_ptr();
        assert_eq!(lh_process(e, p, p, p, p, buf.len() as u32), LH_OK);
        assert!(buf.iter().all(|v| v.is_finite()));
        assert_eq!(
            lh_process(
                std::ptr::null_mut(),
                x.as_ptr(),
                x.as_ptr(),
                l.as_mut_ptr(),
                r.as_mut_ptr(),
                1
            ),
            LH_ERR_NULL
        );
        lh_destroy(e);
        // Errors are reported, not crashes.
        let bad = lh_create(48000.0, c"nope".as_ptr(), err.as_mut_ptr(), err.len());
        assert!(bad.is_null());
        let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_str().unwrap();
        assert!(msg.contains("unknown venue"));
    }

    #[test]
    fn layouts_parameters_state_and_meters() {
        unsafe { plugin_surface() }
    }

    unsafe fn plugin_surface() {
        assert_eq!(lh_abi_version(), LH_ABI_VERSION);
        let mut err = [0 as c_char; 256];
        let club = CString::new("livehouse").unwrap();
        // Unknown layouts and venues are refused with a message.
        assert!(lh_create_ex(48000.0, club.as_ptr(), 9, 0, 1, err.as_mut_ptr(), 256).is_null());
        let nowhere = CString::new("atlantis").unwrap();
        assert!(lh_create_ex(48000.0, nowhere.as_ptr(), 1, 0, 1, err.as_mut_ptr(), 256).is_null());
        assert!(CStr::from_ptr(err.as_ptr())
            .to_str()
            .unwrap()
            .contains("atlantis"));
        // Left, right and subwoofer send in, first-order ambisonics out.
        let e = lh_create_ex(
            48000.0,
            club.as_ptr(),
            LH_IN_STEREO_SUB,
            LH_OUT_AMBISONICS,
            1,
            err.as_mut_ptr(),
            256,
        );
        assert!(!e.is_null(), "{:?}", CStr::from_ptr(err.as_ptr()));
        assert_eq!((lh_input_channels(e), lh_output_channels(e)), (3, 4));
        assert_eq!(lh_latency(e), 64);
        assert!(lh_tail(e) > 4800);

        // Parameters: table, set/get, text.
        assert_eq!(lh_param_count() as usize, PARAMS.len());
        let mut info = std::mem::zeroed::<LhParamInfo>();
        assert_eq!(lh_param_info(1, &mut info), LH_OK);
        assert_eq!(CStr::from_ptr(info.key).to_str().unwrap(), "dry_wet");
        assert_eq!(
            (info.min, info.max, info.default_value),
            (0.0, 100.0, 100.0)
        );
        assert_eq!(lh_param_info(999, &mut info), LH_ERR_INVALID);
        assert_eq!(lh_set_param(e, 0, -6.0), LH_OK);
        assert!((lh_get_param(e, 0) + 6.0).abs() < 1e-3);
        assert_eq!(lh_set_param(e, 999, 0.0), LH_ERR_INVALID);
        assert!(lh_get_param(e, 999).is_nan());
        let mut text = [0 as c_char; 32];
        assert_eq!(lh_param_text(0, -6.0, text.as_mut_ptr(), 32), LH_OK);
        assert_eq!(CStr::from_ptr(text.as_ptr()).to_str().unwrap(), "-6.0 dB");

        // Processing: three inputs (one NULL = silence), four outputs, one of
        // them in place on an input.
        let n = 2048usize;
        let mut left: Vec<f32> = (0..n)
            .map(|i| ((i * 37 % 101) as f32 / 50.0 - 1.0) * 0.2)
            .collect();
        let right = left.clone();
        let mut y = vec![vec![0f32; n]; 3];
        let ins = [left.as_ptr(), right.as_ptr(), std::ptr::null()];
        let outs = [
            left.as_mut_ptr(),
            y[0].as_mut_ptr(),
            y[1].as_mut_ptr(),
            y[2].as_mut_ptr(),
        ];
        assert_eq!(
            lh_process_multi(e, ins.as_ptr(), 3, outs.as_ptr(), 4, n as u32),
            LH_OK
        );
        assert!(left.iter().chain(y.iter().flatten()).all(|v| v.is_finite()));
        assert!(
            y[2].iter().any(|v| *v != 0.0),
            "X carries the sound from the front"
        );
        // The same output buffer twice is refused.
        let twice = [y[0].as_mut_ptr(), y[0].as_mut_ptr()];
        assert_eq!(
            lh_process_multi(e, ins.as_ptr(), 3, twice.as_ptr(), 2, 16),
            LH_ERR_INVALID
        );
        assert_eq!(
            lh_process_multi(e, ins.as_ptr(), 9, outs.as_ptr(), 4, 16),
            LH_ERR_INVALID
        );
        assert_eq!(
            lh_process_multi(e, std::ptr::null(), 3, outs.as_ptr(), 4, 16),
            LH_ERR_NULL
        );

        // Meters, reset, offline mode.
        let mut peak = [0f32; 4];
        let mut gr = 1f32;
        assert_eq!(lh_meters(e, peak.as_mut_ptr(), &mut gr), LH_OK);
        assert!(peak[0] > 0.0 && gr <= 0.0);
        assert_eq!(lh_reset(e), LH_OK);
        assert_eq!(lh_set_offline(e, 1), LH_OK);
        assert_eq!(lh_set_param(e, 6, 45.0), LH_OK); // yaw; returns when simulated
        assert_eq!(lh_wait(e, 0), 1);

        // State: out, changed, back in.
        let state = lh_state_json(e);
        assert!(!state.is_null());
        assert_eq!(lh_set_param(e, 6, -90.0), LH_OK);
        assert_eq!(lh_set_state_json(e, state), LH_OK);
        assert!((lh_get_param(e, 6) - 45.0).abs() < 1e-9);
        let junk = CString::new("{\"format\": \"livehall-state\", \"version\": 77}").unwrap();
        assert_eq!(lh_set_state_json(e, junk.as_ptr()), LH_ERR_INVALID);
        // A saved state also creates an engine.
        let e2 = lh_create_ex(
            48000.0,
            state,
            LH_IN_MONO,
            LH_OUT_MONO,
            0,
            err.as_mut_ptr(),
            256,
        );
        assert!(!e2.is_null());
        assert_eq!(
            (
                lh_input_channels(e2),
                lh_output_channels(e2),
                lh_latency(e2)
            ),
            (1, 1, 0)
        );
        lh_string_free(state);
        lh_destroy(e2);
        lh_destroy(e);

        let venues = lh_venues_json();
        let list = CStr::from_ptr(venues).to_str().unwrap().to_string();
        assert!(list.contains("\"theater\"") && list.contains("\"club\""));
        lh_string_free(venues);
        // NULL handles are reported, not dereferenced.
        assert_eq!(lh_set_param(std::ptr::null_mut(), 0, 0.0), LH_ERR_NULL);
        assert_eq!(lh_tail(std::ptr::null()), 0);
    }
}
