//! # livehall
//!
//! Hear a live PA system in a venue: physically based simulation on a
//! background thread, zero-latency convolution on the audio thread.
//!
//! ```no_run
//! use livehall::{create, presets, EngineConfig};
//!
//! let scene = presets::preset("arena").unwrap();
//! let (controller, mut processor) = create(scene, EngineConfig::new(48_000.0)).unwrap();
//!
//! // audio thread
//! let (in_l, in_r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
//! let (mut out_l, mut out_r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
//! processor.process(&in_l, &in_r, &mut out_l, &mut out_r);
//!
//! // any other thread: walk to the back of the arena
//! controller.update(|s| s.listener.position.y = 85.0).unwrap();
//! ```
//!
//! [`Controller`] and [`Processor`] share nothing but a lock-free mailbox and
//! a few atomics. The processor never allocates, frees, locks or waits.
//!
//! ## Channels
//!
//! [`EngineConfig::with_layout`] selects what goes in ([`InputLayout`]: mono,
//! stereo, or stereo plus a subwoofer send) and what comes out
//! ([`OutputLayout`]: the two channels of the scene's receiver, mono, or
//! first-order ambisonics). [`Processor::process_multi`] takes any of them.
//!
//! ## PA rigs
//!
//! Every venue comes with its own PA. [`Controller::set_rig`] replaces it by
//! another one from the [`RigLibrary`] (point sources, line arrays with side
//! hangs and front fills, a frontal system of five hangs, …) or from a rig
//! pack of your own; the rig is fitted to the venue it is put into.
//! `docs/RIGS.md` describes the rigs and the cabinet models.
//!
//! ## For plug-in wrappers
//!
//! Everything a host asks a plug-in for is here: [`Processor::latency_samples`]
//! and [`Processor::tail_samples`], [`Processor::reset`], a click-free
//! delay-compensated bypass and dry/wet mix, 64-bit processing
//! ([`Processor::process_multi_f64`]), automatable parameters with ranges and
//! display text ([`params`], [`Controller::set_param`]), versioned state
//! ([`Controller::state_json`]), output meters ([`Controller::meters`]) and a
//! synchronous mode for offline bounces ([`Controller::set_offline`]).
//! `docs/PLUGIN.md` maps the usual plug-in callbacks onto these calls.

pub mod params;

use livehall_acoustics::simulate::preflight;
use livehall_render::{Limiter, Mailbox, MatrixConvolver, PartitionPlan, PreparedSet};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use livehall_acoustics as acoustics;
pub use livehall_acoustics::{
    presets, CabinetModel, InputLayout, IrMatrix, IrSet, Mic, OutputLayout, ReceiverKind,
    RigLibrary, RigPack, RigTemplate, Scene, SceneError, SimInfo, Simulator, Vec3, VenueLibrary,
    VenuePack,
};
pub use livehall_render as render;
pub use livehall_render::MAX_CHANNELS;
pub use params::{ParamCost, ParamId, ParamInfo, PARAMS};

/// Version of this crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Version of the format written by [`Controller::state_json`].
///
/// 1: livehall 0.2 and 0.3. 2: livehall 0.4 — the scene can hold rigs that
/// older versions do not know (cabinet models, frontal systems, fills,
/// flown subs, array processing) and would read as a plain left/right
/// system; with the new number they refuse such a state instead. 3:
/// livehall 0.5 — the venue has an occupancy, which 0.4 would drop without
/// a word and render a full house. States of versions 1 and 2 are read as
/// before.
pub const STATE_VERSION: u32 = 3;

/// Engine settings.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub sample_rate: f64,
    /// Input channels (default: stereo).
    pub inputs: InputLayout,
    /// Output channels (default: the two channels of the scene's receiver).
    pub outputs: OutputLayout,
    /// Longest impulse response the convolver can hold (seconds). The cost
    /// per sample depends on the actual length, not on this bound.
    pub max_ir_seconds: f64,
    /// Peak limiter at the output (adds `limiter_lookahead` samples latency).
    pub limiter: bool,
    pub limiter_ceiling_db: f32,
    pub limiter_lookahead: usize,
    /// Cross-fade length when the impulse response changes, ms.
    pub crossfade_ms: f64,
    /// Extra delay of the dry signal (bypass, dry/wet) in samples, on top of
    /// the latency. The response begins 4 ms before the direct sound; a
    /// wrapper that reports that pre-roll to its host as latency sets it
    /// here so that dry and processed signal stay aligned.
    pub dry_delay_samples: usize,
}

impl EngineConfig {
    pub fn new(sample_rate: f64) -> Self {
        EngineConfig {
            sample_rate,
            inputs: InputLayout::Stereo,
            outputs: OutputLayout::Receiver,
            max_ir_seconds: 10.0,
            limiter: true,
            limiter_ceiling_db: -1.0,
            limiter_lookahead: 64,
            crossfade_ms: 60.0,
            dry_delay_samples: 0,
        }
    }

    /// The same settings with other channel layouts.
    pub fn with_layout(mut self, inputs: InputLayout, outputs: OutputLayout) -> Self {
        self.inputs = inputs;
        self.outputs = outputs;
        self
    }

    /// The same settings without the output limiter (zero latency).
    pub fn without_limiter(mut self) -> Self {
        self.limiter = false;
        self
    }

    /// Latency of the processor in samples: the limiter's look-ahead, or
    /// zero without the limiter.
    pub fn latency_samples(&self) -> usize {
        if self.limiter {
            self.limiter_lookahead.max(1)
        } else {
            0
        }
    }
}

/// Engine errors.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineError {
    Scene(SceneError),
    Config(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::Scene(e) => write!(f, "{e}"),
            EngineError::Config(m) => write!(f, "invalid engine configuration: {m}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<SceneError> for EngineError {
    fn from(e: SceneError) -> Self {
        EngineError::Scene(e)
    }
}

struct Request {
    scene: Option<Scene>,
    shutdown: bool,
}

struct Shared {
    mailbox: Mailbox<PreparedSet>,
    request: Mutex<Request>,
    wake: Condvar,
    /// Generation of the latest request and of the latest finished simulation.
    requested: AtomicU64,
    completed: AtomicU64,
    done: Condvar,
    done_lock: Mutex<()>,
    /// Generation of the response the processor is playing.
    playing: AtomicU64,
    // The authoritative gain in dB. Scene writers must never republish
    // an old snapshot over a concurrent audio-thread edit.
    master_gain_db: AtomicU64,
    wet: AtomicU32,
    bypass: AtomicBool,
    reset: AtomicBool,
    // Meters, written by the processor.
    peak: [AtomicU32; MAX_CHANNELS],
    gain_reduction: AtomicU32,
    tail: AtomicU64,
    info: Mutex<Option<SimInfo>>,
    error: Mutex<Option<String>>,
    busy: AtomicBool,
    offline: AtomicBool,
}

/// Control side: change the scene and the parameters from any thread.
pub struct Controller {
    shared: Arc<Shared>,
    /// The settings in force. Locked only to copy them in or out.
    settings: Mutex<Settings>,
    /// Serialises changes (validation happens while this is held, not while
    /// `settings` is, so reading never waits for a change being checked).
    writer: Mutex<()>,
    cfg: EngineConfig,
    worker: Option<JoinHandle<()>>,
}

/// Audio side: owned by the audio thread.
pub struct Processor {
    shared: Arc<Shared>,
    conv: MatrixConvolver,
    limiter: Option<Limiter>,
    gain: f32,
    target_db: f64,
    target_gain: f32,
    wet: f32,
    coef: f32,
    /// `dry[output][input]`: how the inputs appear at the outputs when
    /// bypassed.
    dry: [[f32; MAX_CHANNELS]; MAX_CHANNELS],
    /// Inputs delayed by the latency, one ring per input channel.
    dry_delay: Vec<Vec<f32>>,
    dry_pos: usize,
}

/// Output meters since the previous call of [`Controller::meters`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Meters {
    /// Peak of every output channel (linear).
    pub peak: [f32; MAX_CHANNELS],
    /// Strongest gain reduction of the limiter, dB (≤ 0).
    pub gain_reduction_db: f32,
    /// Generation of the impulse response being heard.
    pub generation: u64,
}

fn prepare(plan: &PartitionPlan, ir: &IrSet, tag: u64) -> Result<Box<PreparedSet>, EngineError> {
    let fits = |h: &[Vec<Vec<f32>>]| {
        PreparedSet::new(plan, h, tag).map_err(|e| EngineError::Config(e.into()))
    };
    if ir.len() <= plan.max_len {
        return fits(&ir.h);
    }
    // Longer than the convolver can hold (`max_ir_seconds`): cut it there
    // with a 30 ms fade instead of a step.
    let n = plan.max_len;
    let fade = ((0.03 * ir.fs) as usize).clamp(1, n);
    let cut: Vec<Vec<Vec<f32>>> =
        ir.h.iter()
            .map(|row| {
                row.iter()
                    .map(|h| {
                        let mut v = h[..n.min(h.len())].to_vec();
                        let len = v.len();
                        for (k, x) in v.iter_mut().rev().take(fade.min(len)).enumerate() {
                            *x *= 0.5 - 0.5 * (std::f32::consts::PI * k as f32 / fade as f32).cos();
                        }
                        v
                    })
                    .collect()
            })
            .collect();
    fits(&cut)
}

fn dry_matrix(inputs: InputLayout, outputs: OutputLayout) -> [[f32; MAX_CHANNELS]; MAX_CHANNELS] {
    let mut m = [[0.0; MAX_CHANNELS]; MAX_CHANNELS];
    // The programme as one channel, and as left / right.
    let (mono, left, right): ([f32; 2], [f32; 2], [f32; 2]) = match inputs {
        InputLayout::Mono => ([1.0, 0.0], [1.0, 0.0], [1.0, 0.0]),
        _ => ([0.5, 0.5], [1.0, 0.0], [0.0, 1.0]),
    };
    match outputs {
        OutputLayout::Receiver => {
            m[0][..2].copy_from_slice(&left);
            m[1][..2].copy_from_slice(&right);
        }
        OutputLayout::Mono => m[0][..2].copy_from_slice(&mono),
        OutputLayout::Ambisonics => {
            // A source straight ahead: W and X.
            m[0][..2].copy_from_slice(&mono);
            m[3][..2].copy_from_slice(&mono);
        }
    }
    m
}

/// Create an engine for `scene` with default parameters. The first impulse
/// response is computed before this returns, so the processor produces sound
/// immediately.
pub fn create(scene: Scene, cfg: EngineConfig) -> Result<(Controller, Processor), EngineError> {
    create_with(Settings::new(scene)?, cfg)
}

/// Create an engine from [`Settings`] (a scene with its parameters, e.g.
/// restored from a saved state). The first impulse response is computed
/// before this returns.
pub fn create_with(
    settings: Settings,
    cfg: EngineConfig,
) -> Result<(Controller, Processor), EngineError> {
    let scene = settings.scene.clone();
    let fs = cfg.sample_rate;
    check_sample_rate(fs)?;
    if !(cfg.max_ir_seconds.is_finite() && (0.5..=30.0).contains(&cfg.max_ir_seconds)) {
        return Err(EngineError::Config(
            "max_ir_seconds must be 0.5 … 30".into(),
        ));
    }
    if cfg.limiter && !(1..=4096).contains(&cfg.limiter_lookahead) {
        return Err(EngineError::Config(
            "limiter_lookahead must be 1 … 4096 samples".into(),
        ));
    }
    if !(cfg.limiter_ceiling_db.is_finite() && (-60.0..=0.0).contains(&cfg.limiter_ceiling_db)) {
        return Err(EngineError::Config(
            "limiter_ceiling_db must be −60 … 0 dB".into(),
        ));
    }
    if !(cfg.crossfade_ms.is_finite() && cfg.crossfade_ms > 0.0) {
        return Err(EngineError::Config("crossfade_ms must be positive".into()));
    }
    if cfg.dry_delay_samples > 1 << 20 {
        return Err(EngineError::Config(
            "dry_delay_samples must be at most 1048576".into(),
        ));
    }
    preflight(&scene, fs)?;
    let mut sim = Simulator::new(fs);
    let ir = sim.simulate_layout(&scene, cfg.inputs, cfg.outputs)?;
    let plan = PartitionPlan::new((cfg.max_ir_seconds * fs).ceil() as usize);
    let first = prepare(&plan, &ir, 1)?;
    let fade = (cfg.crossfade_ms.clamp(1.0, 1000.0) / 1000.0 * fs) as usize;
    let conv = MatrixConvolver::new(first, fade);
    let latency = cfg.latency_samples();
    let unity = 1f32.to_bits();
    let shared = Arc::new(Shared {
        mailbox: Mailbox::new(),
        request: Mutex::new(Request {
            scene: None,
            shutdown: false,
        }),
        wake: Condvar::new(),
        requested: AtomicU64::new(1),
        completed: AtomicU64::new(1),
        done: Condvar::new(),
        done_lock: Mutex::new(()),
        playing: AtomicU64::new(1),
        master_gain_db: AtomicU64::new(settings.output_gain_db.to_bits()),
        wet: AtomicU32::new(settings.wet_linear().to_bits()),
        bypass: AtomicBool::new(settings.bypass),
        reset: AtomicBool::new(false),
        peak: std::array::from_fn(|_| AtomicU32::new(0)),
        gain_reduction: AtomicU32::new(unity),
        tail: AtomicU64::new((conv.tail_len().max(cfg.dry_delay_samples + 1) + latency) as u64),
        info: Mutex::new(Some(ir.info.clone())),
        error: Mutex::new(None),
        busy: AtomicBool::new(false),
        offline: AtomicBool::new(false),
    });
    let worker = {
        let shared = shared.clone();
        let (inputs, outputs) = (cfg.inputs, cfg.outputs);
        std::thread::Builder::new()
            .name("livehall-sim".into())
            .spawn(move || worker_loop(shared, sim, plan, inputs, outputs))
            .map_err(|e| EngineError::Config(format!("cannot start worker thread: {e}")))?
    };
    let limiter = cfg.limiter.then(|| {
        Limiter::with_channels(
            cfg.outputs.channels(),
            latency,
            10f32.powf(cfg.limiter_ceiling_db / 20.0),
            0.08,
            fs as f32,
        )
    });
    let processor = Processor {
        shared: shared.clone(),
        conv,
        limiter,
        gain: settings.gain_linear(),
        target_db: settings.output_gain_db,
        target_gain: settings.gain_linear(),
        wet: if settings.bypass {
            0.0
        } else {
            settings.wet_linear()
        },
        coef: 1.0 - (-1.0 / (0.02 * fs as f32)).exp(),
        dry: dry_matrix(cfg.inputs, cfg.outputs),
        dry_delay: vec![vec![0.0; latency + cfg.dry_delay_samples]; cfg.inputs.channels()],
        dry_pos: 0,
    };
    let controller = Controller {
        shared,
        settings: Mutex::new(settings),
        writer: Mutex::new(()),
        cfg,
        worker: Some(worker),
    };
    Ok((controller, processor))
}

fn worker_loop(
    shared: Arc<Shared>,
    mut sim: Simulator,
    plan: PartitionPlan,
    inputs: InputLayout,
    outputs: OutputLayout,
) {
    loop {
        let (scene, generation) = {
            let mut req = shared.request.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if req.shutdown {
                    return;
                }
                if let Some(s) = req.scene.take() {
                    break (s, shared.requested.load(Ordering::Acquire));
                }
                shared.mailbox.collect();
                let (r, _) = shared
                    .wake
                    .wait_timeout(req, Duration::from_millis(50))
                    .unwrap_or_else(|e| e.into_inner());
                req = r;
            }
        };
        shared.busy.store(true, Ordering::Release);
        // A panic in the simulation must not take the worker down with it:
        // later changes would never be heard and waiting callers would hang.
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sim.simulate_layout(&scene, inputs, outputs)
                .map_err(EngineError::from)
                .and_then(|ir| prepare(&plan, &ir, generation).map(|p| (p, ir.info)))
        }));
        let result = run.unwrap_or_else(|_| {
            // Its caches may be half-written: start from a clean simulator.
            sim = Simulator::new(sim.sample_rate());
            Err(EngineError::Config(
                "internal error while simulating this scene (the previous sound is kept)".into(),
            ))
        });
        match result {
            Ok((prepared, info)) => {
                shared.mailbox.post(prepared);
                *shared.info.lock().unwrap_or_else(|e| e.into_inner()) = Some(info);
                *shared.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(e) => {
                *shared.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
            }
        }
        shared.mailbox.collect();
        shared.busy.store(false, Ordering::Release);
        shared.completed.fetch_max(generation, Ordering::AcqRel);
        let _g = shared.done_lock.lock().unwrap_or_else(|e| e.into_inner());
        shared.done.notify_all();
    }
}

/// Saved state of an engine (see [`Settings::state_json`]).
#[derive(Serialize, Deserialize)]
struct State {
    format: String,
    version: u32,
    #[serde(default)]
    written_by: String,
    scene: Scene,
    #[serde(default)]
    output_gain_db: f64,
    #[serde(default = "full")]
    dry_wet_pct: f64,
    #[serde(default)]
    bypass: bool,
    #[serde(default)]
    position_params: Option<(f64, f64, f64)>,
}

fn full() -> f64 {
    100.0
}

const STATE_FORMAT: &str = "livehall-state";

/// Everything a session stores: the scene and the parameters. It exists
/// without an engine, so a plug-in can hold, edit, save and restore it
/// while it is not active (no sample rate yet, or between two activations),
/// and create the engine from it with [`create_with`].
///
/// Every change is checked (geometry, ranges, listener inside the room); an
/// invalid change is refused and leaves the settings as they were. Whether
/// the PA can be tuned in the venue is only checked when an engine takes the
/// settings over.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    scene: Scene,
    output_gain_db: f64,
    dry_wet_pct: f64,
    bypass: bool,
    /// Position parameters as last set (the position itself may have been
    /// pulled inside the room).
    position_params: Option<(f64, f64, f64)>,
}

impl Settings {
    /// Default parameters for `scene`.
    pub fn new(scene: Scene) -> Result<Settings, EngineError> {
        scene.validate()?;
        Ok(Settings {
            scene,
            output_gain_db: 0.0,
            dry_wet_pct: 100.0,
            bypass: false,
            position_params: None,
        })
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// Replace the scene.
    pub fn set_scene(&mut self, scene: Scene) -> Result<(), EngineError> {
        self.update(|s| *s = scene)
    }

    /// Modify the scene in place.
    pub fn update(&mut self, f: impl FnOnce(&mut Scene)) -> Result<(), EngineError> {
        let mut scene = self.scene.clone();
        f(&mut scene);
        scene.validate()?;
        if scene.listener.position != self.scene.listener.position {
            // Moved by other means: the stored parameters no longer apply.
            self.position_params = None;
        }
        self.scene = scene;
        Ok(())
    }

    /// Replace the PA by a rig template, fitted to the current venue (see
    /// [`RigTemplate::design`]). Returns the notes of the design: what was
    /// left out or reduced because the venue has no use or no room for it.
    ///
    /// The rig brings its own system tuning (crossover, sub level, target
    /// curve, array processing): the `SubTuning` parameter has the rig's
    /// value afterwards.
    pub fn set_rig(&mut self, pack: &RigPack) -> Result<Vec<String>, EngineError> {
        let design = pack.rig.design(&self.scene.venue, &self.scene.atmosphere)?;
        self.update(|s| s.rig = design.rig)?;
        Ok(design.notes)
    }

    fn gain_linear(&self) -> f32 {
        10f32.powf(self.output_gain_db as f32 / 20.0)
    }

    fn wet_linear(&self) -> f32 {
        (self.dry_wet_pct / 100.0) as f32
    }

    fn position(&self) -> (f64, f64, f64) {
        self.position_params
            .unwrap_or_else(|| params::listener_to_params(&self.scene))
    }

    /// Set a parameter to a plain value (clamped to its range).
    pub fn set_param(&mut self, id: ParamId, value: f64) -> Result<(), EngineError> {
        let info = id.info();
        if !value.is_finite() {
            return Err(EngineError::Config(format!(
                "parameter {}: the value must be finite",
                info.key
            )));
        }
        let v = value.clamp(info.min, info.max);
        // The bottom of a bus level range switches the bus off.
        let bus = |v: f64| if v <= info.min { -200.0 } else { v };
        let mut scene = self.scene.clone();
        let mut position_params = self.position_params;
        match id {
            ParamId::OutputGain => self.output_gain_db = v,
            ParamId::DryWet => self.dry_wet_pct = v,
            ParamId::Bypass => self.bypass = v >= 0.5,
            ParamId::ListenerX | ParamId::ListenerY | ParamId::EarHeight => {
                // Projection to the audience controls is many-to-one.
                // Replaying a host snapshot must preserve explicit coordinates.
                if self.param(id) == v {
                    return Ok(());
                }
                let (mut x, mut y, mut h) = self.position();
                match id {
                    ParamId::ListenerX => x = v,
                    ParamId::ListenerY => y = v,
                    _ => h = v,
                }
                scene.listener.position = params::listener_from_params(&scene, x, y, h)
                    .ok_or_else(|| {
                        EngineError::Config("no valid listening position in this venue".into())
                    })?;
                position_params = Some((x, y, h));
            }
            ParamId::Yaw => scene.listener.yaw_deg = v,
            ParamId::DirectLevel => scene.mix.direct_db = v,
            ParamId::ReflectionsLevel => scene.mix.reflections_db = v,
            ParamId::ReverbLevel => scene.mix.late_db = v,
            ParamId::TopsLevel => scene.mix.tops_db = bus(v),
            ParamId::SubsLevel => scene.mix.subs_db = bus(v),
            ParamId::SubTuning => scene.rig.tuning.sub_level_db = v,
            ParamId::Temperature => scene.atmosphere.temperature_c = v,
            ParamId::Humidity => scene.atmosphere.humidity_pct = v,
            ParamId::Diffusion => scene.venue.diffusion = v,
        }
        if scene != self.scene {
            scene.validate()?;
            self.scene = scene;
        }
        self.position_params = position_params;
        Ok(())
    }

    /// The plain value of a parameter: exactly what was set (after clamping
    /// to the range). Scene values outside a parameter's range — possible
    /// when the scene was edited directly — read as the nearest end of it.
    pub fn param(&self, id: ParamId) -> f64 {
        let info = id.info();
        let s = &self.scene;
        let v = match id {
            ParamId::OutputGain => self.output_gain_db,
            ParamId::DryWet => self.dry_wet_pct,
            ParamId::Bypass => self.bypass as u8 as f64,
            ParamId::ListenerX => self.position().0,
            ParamId::ListenerY => self.position().1,
            ParamId::EarHeight => self.position().2,
            ParamId::Yaw => {
                // Wrapped into −180 … 180 if the scene holds another turn.
                let yaw = s.listener.yaw_deg;
                if (-180.0..=180.0).contains(&yaw) {
                    yaw
                } else {
                    (yaw + 180.0).rem_euclid(360.0) - 180.0
                }
            }
            ParamId::DirectLevel => s.mix.direct_db,
            ParamId::ReflectionsLevel => s.mix.reflections_db,
            ParamId::ReverbLevel => s.mix.late_db,
            ParamId::TopsLevel => s.mix.tops_db,
            ParamId::SubsLevel => s.mix.subs_db,
            ParamId::SubTuning => s.rig.tuning.sub_level_db,
            ParamId::Temperature => s.atmosphere.temperature_c,
            ParamId::Humidity => s.atmosphere.humidity_pct,
            ParamId::Diffusion => s.venue.diffusion,
        };
        v.clamp(info.min, info.max)
    }

    /// The complete state as JSON: the scene and the parameters, with a
    /// format version. The channel layouts are not part of it (they belong
    /// to the engine configuration).
    pub fn state_json(&self) -> String {
        let state = State {
            format: STATE_FORMAT.into(),
            version: STATE_VERSION,
            written_by: VERSION.into(),
            scene: self.scene.clone(),
            output_gain_db: self.output_gain_db,
            dry_wet_pct: self.dry_wet_pct,
            bypass: self.bypass,
            position_params: self.position_params,
        };
        serde_json::to_string_pretty(&state).expect("state serialises")
    }

    /// Settings from a state written by [`Settings::state_json`] of this or
    /// an older version, or from a plain scene (as written by
    /// `Scene::to_json`). Fields that are missing take their defaults.
    pub fn from_state_json(json: &str) -> Result<Settings, EngineError> {
        let bad = |m: String| EngineError::Config(format!("state: {m}"));
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| bad(e.to_string()))?;
        if value.get("format").is_none() {
            return Settings::new(Scene::from_json(json)?);
        }
        let state: State = serde_json::from_value(value).map_err(|e| bad(e.to_string()))?;
        if state.format != STATE_FORMAT {
            return Err(bad(format!("unknown format \"{}\"", state.format)));
        }
        if state.version > STATE_VERSION {
            return Err(bad(format!(
                "written by a newer version (format {}, this is {STATE_VERSION})",
                state.version
            )));
        }
        let mut settings = Settings::new(state.scene)?;
        settings.position_params = state.position_params;
        settings.set_param(ParamId::OutputGain, state.output_gain_db)?;
        settings.set_param(ParamId::DryWet, state.dry_wet_pct)?;
        settings.bypass = state.bypass;
        Ok(settings)
    }
}

impl Controller {
    pub fn sample_rate(&self) -> f64 {
        self.cfg.sample_rate
    }

    /// The settings the engine was created with.
    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }

    /// A copy of the current settings (scene and parameters).
    pub fn settings(&self) -> Settings {
        let guard = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        let mut result = guard.clone();
        result.output_gain_db = self.param(ParamId::OutputGain);
        result
    }

    /// The current scene.
    pub fn scene(&self) -> Scene {
        self.settings().scene
    }

    /// Change the settings: `f` edits a copy, which replaces the current
    /// settings if it is valid. Changes are serialised; readers never wait
    /// for a change that is being checked.
    fn change(
        &self,
        f: impl FnOnce(&mut Settings) -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let scene_changed = {
            let _writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let current = self.settings();
            let mut next = current.clone();
            f(&mut next)?;
            if next == current {
                return Ok(());
            }
            let scene_changed = next.scene != current.scene;
            // Tuning the PA is the expensive part of the check; it only
            // depends on the venue, the rig and the air.
            let same_system = next.scene.venue == current.scene.venue
                && next.scene.rig == current.scene.rig
                && next.scene.atmosphere == current.scene.atmosphere;
            if !same_system {
                preflight(&next.scene, self.cfg.sample_rate)?;
            }
            let mut stored = self.settings.lock().unwrap_or_else(|e| e.into_inner());
            // Only a state replacement can change the gain through here.
            if next.output_gain_db != current.output_gain_db {
                self.store_gain_db(next.output_gain_db);
            }
            self.shared
                .wet
                .store(next.wet_linear().to_bits(), Ordering::Release);
            self.shared.bypass.store(next.bypass, Ordering::Release);
            *stored = next.clone();
            drop(stored);
            if scene_changed {
                let mut req = self
                    .shared
                    .request
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                self.shared.requested.fetch_add(1, Ordering::AcqRel);
                req.scene = Some(next.scene);
                self.shared.wake.notify_one();
            }
            scene_changed
        };
        if scene_changed && self.shared.offline.load(Ordering::Acquire) {
            self.wait_simulated(Duration::from_secs(300));
        }
        Ok(())
    }

    /// Replace the scene. Invalid scenes are rejected immediately and the
    /// current sound is kept. The simulation runs in the background; rapid
    /// successive calls are coalesced (only the newest scene is computed).
    /// A scene equal to the current one does nothing.
    pub fn set_scene(&self, scene: Scene) -> Result<(), EngineError> {
        self.change(|s| s.set_scene(scene))
    }

    /// Modify the current scene in place (atomically with respect to other
    /// callers).
    pub fn update(&self, f: impl FnOnce(&mut Scene)) -> Result<(), EngineError> {
        self.change(|s| s.update(f))
    }

    /// Replace the PA by a rig template, fitted to the current venue (see
    /// [`RigTemplate::design`]); the sound changes as after any other
    /// change of the scene. Returns the notes of the design.
    ///
    /// The rig that is installed is always one designed for the venue it
    /// ends up in, also when another thread changes the venue at the same
    /// moment. The rig brings its own system tuning: the `SubTuning`
    /// parameter has the rig's value afterwards (read it again if you
    /// display it).
    pub fn set_rig(&self, pack: &RigPack) -> Result<Vec<String>, EngineError> {
        // The design can take a while (it places and tunes the rig several
        // times until it fits), so it runs outside the lock, for the venue
        // as it is now — and is only installed if that is still the venue.
        for _ in 0..4 {
            let scene = self.scene();
            let design = pack.rig.design(&scene.venue, &scene.atmosphere)?;
            let mut installed = false;
            self.change(|s| {
                if s.scene.venue == scene.venue && s.scene.atmosphere == scene.atmosphere {
                    installed = true;
                    s.update(|now| now.rig = design.rig)
                } else {
                    Ok(())
                }
            })?;
            if installed {
                return Ok(design.notes);
            }
        }
        // The venue keeps changing under us: design while holding the lock.
        let mut notes = Vec::new();
        self.change(|s| {
            notes = s.set_rig(pack)?;
            Ok(())
        })?;
        Ok(notes)
    }

    /// Replace scene and parameters at once.
    pub fn apply_settings(&self, settings: Settings) -> Result<(), EngineError> {
        self.change(|s| {
            *s = settings;
            Ok(())
        })
    }

    /// Move / turn the listener.
    pub fn set_listener(&self, position: Vec3, yaw_deg: f64) -> Result<(), EngineError> {
        self.update(|s| {
            s.listener.position = position;
            s.listener.yaw_deg = yaw_deg;
        })
    }

    fn store_gain_db(&self, db: f64) {
        let range = ParamId::OutputGain.info();
        self.shared
            .master_gain_db
            .store(db.clamp(range.min, range.max).to_bits(), Ordering::Release);
    }

    /// Output gain in dB (the parameter [`ParamId::OutputGain`]: −60 … +12,
    /// real-time safe, smoothed). Stores the target without taking the
    /// settings lock. The next block starts smoothing towards it.
    pub fn set_master_gain_db(&self, db: f32) {
        if db.is_finite() {
            self.store_gain_db(db as f64);
        }
    }

    /// Set a parameter to a plain value (clamped to its range). Real-time
    /// parameters take effect at once; the others queue a simulation like
    /// [`Controller::update`]. Setting a parameter to the value it has does
    /// nothing. Not for the audio thread.
    pub fn set_param(&self, id: ParamId, value: f64) -> Result<(), EngineError> {
        if id == ParamId::OutputGain && value.is_finite() {
            self.store_gain_db(value);
            return Ok(());
        }
        self.change(|s| s.set_param(id, value))
    }

    /// The plain value of a parameter (see [`Settings::param`]).
    pub fn param(&self, id: ParamId) -> f64 {
        if id == ParamId::OutputGain {
            return f64::from_bits(self.shared.master_gain_db.load(Ordering::Acquire));
        }
        self.settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .param(id)
    }

    /// The complete state as JSON (see [`Settings::state_json`]).
    pub fn state_json(&self) -> String {
        self.settings().state_json()
    }

    /// Restore a state written by [`Controller::state_json`] of this or an
    /// older version, or a plain scene. On any error nothing is changed.
    pub fn set_state_json(&self, json: &str) -> Result<(), EngineError> {
        self.apply_settings(Settings::from_state_json(json)?)
    }

    /// Synchronous mode for offline rendering ("bounce"): while it is on,
    /// every change of the scene or of a parameter returns only when its
    /// simulation has finished. The processor then takes the new response
    /// over at the same sample in every run (it warms the response up for
    /// one cycle of its largest partition, about 0.1–0.2 s, and cross-fades),
    /// so a render is reproducible sample for sample.
    /// Never call the changing functions from the audio thread.
    pub fn set_offline(&self, offline: bool) {
        self.shared.offline.store(offline, Ordering::Release);
    }

    /// Ask the processor to clear its signal state at the start of its next
    /// block (for hosts that announce transport changes off the audio
    /// thread).
    pub fn request_reset(&self) {
        self.shared.reset.store(true, Ordering::Release);
    }

    /// Output peaks and limiter activity since the previous call.
    pub fn meters(&self) -> Meters {
        let mut m = Meters {
            generation: self.shared.playing.load(Ordering::Acquire),
            ..Meters::default()
        };
        for (p, a) in m.peak.iter_mut().zip(&self.shared.peak) {
            *p = f32::from_bits(a.swap(0, Ordering::AcqRel));
        }
        let g = f32::from_bits(
            self.shared
                .gain_reduction
                .swap(1f32.to_bits(), Ordering::AcqRel),
        );
        m.gain_reduction_db = 20.0 * g.clamp(1e-6, 1.0).log10();
        m
    }

    /// Latency of the processor in samples (constant for the engine's life).
    pub fn latency_samples(&self) -> usize {
        self.cfg.latency_samples()
    }

    /// How long the output rings after the input stops, in samples: the
    /// longer of the active response and the dry path, plus the latency.
    pub fn tail_samples(&self) -> u64 {
        self.shared.tail.load(Ordering::Acquire)
    }

    /// Wait until the newest scene has been simulated (not necessarily heard
    /// yet). Returns false on timeout.
    pub fn wait_simulated(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut g = self
            .shared
            .done_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        loop {
            if self.shared.completed.load(Ordering::Acquire)
                >= self.shared.requested.load(Ordering::Acquire)
            {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            g = self
                .shared
                .done
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// True once the processor is playing the newest scene.
    pub fn is_current(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire) >= self.shared.requested.load(Ordering::Acquire)
    }

    /// True while a simulation is running.
    pub fn is_busy(&self) -> bool {
        self.shared.busy.load(Ordering::Acquire)
    }

    /// Diagnostics of the latest successful simulation.
    pub fn info(&self) -> Option<SimInfo> {
        self.shared
            .info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Error of the latest simulation, if it failed.
    pub fn last_error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        {
            let mut req = self
                .shared
                .request
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            req.shutdown = true;
            self.shared.wake.notify_all();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Processor {
    fn poll_response(&mut self) {
        let mb = &self.shared.mailbox;
        if let Some(old) = self.conv.take_retired() {
            if let Err(back) = mb.retire(old) {
                self.conv.put_back_retired(back);
            }
        }
        if self.conv.can_accept() {
            if let Some(ir) = mb.take() {
                if let Err(ir) = self.conv.offer(ir) {
                    // Cannot happen (same plan and shape); never free here.
                    if let Err(ir) = mb.retire(ir) {
                        std::mem::forget(ir);
                    }
                }
            }
        }
    }

    fn gain_target(&mut self) -> f32 {
        let db = f64::from_bits(self.shared.master_gain_db.load(Ordering::Acquire));
        if db != self.target_db {
            self.target_db = db;
            self.target_gain = 10f32.powf(db as f32 / 20.);
        }
        self.target_gain
    }

    fn wet_target(&self) -> f32 {
        if self.shared.bypass.load(Ordering::Acquire) {
            0.0
        } else {
            f32::from_bits(self.shared.wet.load(Ordering::Acquire)).clamp(0.0, 1.0)
        }
    }

    /// Process one stereo block (any length): two inputs, two outputs. With
    /// other layouts the channels that exist are used (see
    /// [`Processor::process_multi`]). Real-time safe.
    pub fn process(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        self.process_multi(&[in_l, in_r], &mut [out_l, out_r]);
    }

    /// Process one block (any length) of any layout: `inputs` in the order
    /// of the engine's [`InputLayout`], `outputs` in the order of its
    /// [`OutputLayout`]. Missing input channels count as silence, surplus
    /// ones are ignored; missing output channels are dropped, surplus ones
    /// are cleared. The shortest slice sets the number of frames.
    ///
    /// Real-time safe: no allocation, no locks, no waiting. Non-finite input
    /// is treated as silence.
    pub fn process_multi(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        if self.shared.reset.swap(false, Ordering::AcqRel) {
            self.reset();
        } else {
            self.poll_response();
        }
        let (n_in, n_out) = (self.conv.inputs(), self.conv.outputs());
        // One frame count for everything: the shortest of the slices.
        let n = inputs
            .iter()
            .take(n_in)
            .map(|x| x.len())
            .chain(outputs.iter().map(|y| y.len()))
            .min()
            .unwrap_or(0);
        let used_in = inputs.len().min(n_in);
        let inputs: [&[f32]; MAX_CHANNELS] =
            std::array::from_fn(|c| inputs.get(c).map_or(&[][..], |x| &x[..n]));
        let inputs = &inputs[..used_in];
        let (used, surplus) = outputs.split_at_mut(outputs.len().min(n_out));
        for y in surplus.iter_mut() {
            y[..n].fill(0.0);
        }
        let used_out = used.len();
        let mut used = used.iter_mut();
        let mut outputs: [&mut [f32]; MAX_CHANNELS] =
            std::array::from_fn(|_| used.next().map_or(&mut [][..], |y| &mut y[..n]));
        let outputs = &mut outputs[..used_out];
        for y in outputs.iter_mut() {
            // Channels the convolver is not given stay silent.
            y.fill(0.0);
        }
        self.conv.process(inputs, outputs);
        self.shared
            .playing
            .store(self.conv.active_tag(), Ordering::Release);

        // Output gain (smoothed).
        let target = self.gain_target();
        for i in 0..n {
            self.gain += (target - self.gain) * self.coef;
            if (target - self.gain).abs() < 1e-6 {
                self.gain = target;
            }
            for y in outputs.iter_mut() {
                y[i] *= self.gain;
            }
        }
        if let Some(lim) = self.limiter.as_mut() {
            lim.process_multi(outputs);
            let g = lim.take_gain_reduction();
            self.shared
                .gain_reduction
                .fetch_min(g.to_bits(), Ordering::AcqRel);
        }

        // Dry/wet and bypass against the delay-compensated input.
        let wet_target = self.wet_target();
        let latency = self.dry_delay.first().map_or(0, |d| d.len());
        for i in 0..n {
            let mut x = [0f32; MAX_CHANNELS];
            for (c, slot) in x.iter_mut().enumerate().take(n_in) {
                let v = inputs.get(c).map_or(0.0, |s| s[i]);
                let v = if v.is_finite() {
                    v.clamp(-1.0e6, 1.0e6)
                } else {
                    0.0
                };
                *slot = if latency == 0 {
                    v
                } else {
                    std::mem::replace(&mut self.dry_delay[c][self.dry_pos], v)
                };
            }
            if latency > 0 {
                self.dry_pos = (self.dry_pos + 1) % latency;
            }
            self.wet += (wet_target - self.wet) * self.coef;
            if (wet_target - self.wet).abs() < 1e-6 {
                // Settle exactly: a one-pole never arrives and would idle
                // among subnormal numbers.
                self.wet = wet_target;
            }
            if self.wet < 0.9999 || wet_target < 1.0 {
                for (o, y) in outputs.iter_mut().enumerate() {
                    let dry: f32 = self.dry[o].iter().zip(&x).map(|(g, v)| g * v).sum();
                    y[i] = y[i] * self.wet + dry * (1.0 - self.wet);
                }
            }
        }

        // Meters.
        for (y, peak) in outputs.iter().zip(&self.shared.peak) {
            let p = y.iter().fold(0f32, |m, v| m.max(v.abs()));
            if p.is_finite() {
                peak.fetch_max(p.to_bits(), Ordering::AcqRel);
            }
        }
        self.shared
            .tail
            .store(self.tail_samples() as u64, Ordering::Release);
    }

    /// [`Processor::process_multi`] for 64-bit buffers (converted in blocks
    /// of 256 frames on the stack). Real-time safe.
    pub fn process_multi_f64(&mut self, inputs: &[&[f64]], outputs: &mut [&mut [f64]]) {
        const CHUNK: usize = 256;
        let n = inputs
            .iter()
            .map(|x| x.len())
            .chain(outputs.iter().map(|y| y.len()))
            .min()
            .unwrap_or(0);
        let n_in = inputs.len().min(MAX_CHANNELS);
        let n_out = outputs.len().min(MAX_CHANNELS);
        let mut xin = [[0f32; CHUNK]; MAX_CHANNELS];
        let mut yout = [[0f32; CHUNK]; MAX_CHANNELS];
        let mut start = 0;
        while start < n {
            let len = CHUNK.min(n - start);
            for (buf, x) in xin.iter_mut().zip(inputs) {
                for (d, v) in buf[..len].iter_mut().zip(&x[start..start + len]) {
                    *d = *v as f32;
                }
            }
            {
                let ins: [&[f32]; MAX_CHANNELS] = std::array::from_fn(|c| &xin[c][..len]);
                let mut outs = yout.each_mut().map(|b| &mut b[..len]);
                self.process_multi(&ins[..n_in], &mut outs[..n_out]);
            }
            for (y, buf) in outputs.iter_mut().zip(&yout) {
                for (d, v) in y[start..start + len].iter_mut().zip(&buf[..len]) {
                    *d = *v as f64;
                }
            }
            for y in outputs.iter_mut().skip(MAX_CHANNELS) {
                y[start..start + len].fill(0.0);
            }
            start += len;
        }
    }

    /// Number of input channels the engine was created with.
    pub fn input_channels(&self) -> usize {
        self.conv.inputs()
    }

    /// Number of output channels the engine was created with.
    pub fn output_channels(&self) -> usize {
        self.conv.outputs()
    }

    /// Generation of the impulse response being heard (increases with every
    /// applied scene change).
    pub fn active_generation(&self) -> u64 {
        self.conv.active_tag()
    }

    /// Output latency in samples (the limiter's look-ahead; zero without the
    /// limiter). Constant for the life of the engine.
    pub fn latency_samples(&self) -> usize {
        self.limiter.as_ref().map(|l| l.latency()).unwrap_or(0)
    }

    /// How long the output rings after the input stops, in samples.
    pub fn tail_samples(&self) -> usize {
        let dry = self.dry_delay.first().map_or(0, |d| d.len() + 1);
        (self.conv.tail_len() + self.latency_samples()).max(dry)
    }

    /// Clear the signal state (e.g. when playback restarts). Real-time safe.
    pub fn reset(&mut self) {
        // Finish any in-flight swap and adopt a newer queued response
        // before the first sample, even when the transport loops rapidly.
        let already_reset = self.conv.is_swapping();
        if already_reset {
            self.conv.reset();
        }
        self.poll_response();
        if !already_reset || self.conv.is_swapping() {
            self.conv.reset();
        }
        self.shared
            .playing
            .store(self.conv.active_tag(), Ordering::Release);
        self.shared
            .tail
            .store(self.tail_samples() as u64, Ordering::Release);
        self.gain = self.gain_target();
        self.wet = self.wet_target();
        if let Some(l) = self.limiter.as_mut() {
            l.reset();
        }
        for d in self.dry_delay.iter_mut() {
            d.fill(0.0);
        }
        self.dry_pos = 0;
    }
}

/// Render a whole stereo signal offline (adds the reverberation tail).
/// Returns `(left, right, info)`. `limiter`: see [`render_offline_layout`].
pub fn render_offline(
    scene: &Scene,
    fs: f64,
    in_l: &[f32],
    in_r: &[f32],
    limiter: bool,
) -> Result<(Vec<f32>, Vec<f32>, SimInfo), EngineError> {
    let (mut out, info) = render_offline_layout(
        scene,
        fs,
        InputLayout::Stereo,
        OutputLayout::Receiver,
        &[in_l, in_r],
        limiter,
    )?;
    let right = out.pop().unwrap_or_default();
    let left = out.pop().unwrap_or_default();
    Ok((left, right, info))
}

/// Render a whole signal of any layout offline (adds the reverberation
/// tail). `input` has one slice per input channel; returns one vector per
/// output channel.
///
/// `limiter` runs the real-time engine's output limiter over the result
/// ([`limit`], ceiling −1 dBFS). A finished piece of music often comes out
/// above full scale (the venue adds level, a loud master has no headroom to
/// spare); for a file the cleaner answer is `limiter = false` followed by
/// [`fit_to_ceiling`], which turns the whole rendering down instead of
/// working on its peaks.
pub fn render_offline_layout(
    scene: &Scene,
    fs: f64,
    inputs: InputLayout,
    outputs: OutputLayout,
    input: &[&[f32]],
    limiter: bool,
) -> Result<(Vec<Vec<f32>>, SimInfo), EngineError> {
    if input.len() != inputs.channels() {
        return Err(EngineError::Config(format!(
            "{} input channel(s) given, the layout has {}",
            input.len(),
            inputs.channels()
        )));
    }
    check_sample_rate(fs)?;
    preflight(scene, fs)?;
    let mut sim = Simulator::new(fs);
    let ir = sim.simulate_layout(scene, inputs, outputs)?;
    let plan = PartitionPlan::new(ir.len().max(64));
    let mut conv = MatrixConvolver::new(prepare(&plan, &ir, 1)?, 64);
    let n = input.iter().map(|x| x.len()).max().unwrap_or(0) + ir.len();
    let mut y = vec![vec![0f32; n]; outputs.channels()];
    // Blocks that reach past the end of a channel (the reverberation tail,
    // a shorter channel) are padded with silence here; the input itself is
    // not copied.
    let mut padded = vec![vec![0f32; 4096]; input.len()];
    for start in (0..n).step_by(4096) {
        let e = (start + 4096).min(n);
        for (c, pad) in input.iter().zip(padded.iter_mut()) {
            if e > c.len() {
                let have = c.len().saturating_sub(start);
                pad[..have].copy_from_slice(&c[start.min(c.len())..]);
                pad[have..].fill(0.0);
            }
        }
        let ins: Vec<&[f32]> = input
            .iter()
            .zip(&padded)
            .map(|(c, pad)| {
                if e <= c.len() {
                    &c[start..e]
                } else {
                    &pad[..e - start]
                }
            })
            .collect();
        let mut outs: Vec<&mut [f32]> = y.iter_mut().map(|c| &mut c[start..e]).collect();
        conv.process(&ins, &mut outs);
    }
    if limiter {
        limit(&mut y, fs, OFFLINE_CEILING_DB);
    }
    Ok((y, ir.info))
}

/// The sampling rates the engine works at.
fn check_sample_rate(fs: f64) -> Result<(), EngineError> {
    if fs.is_finite() && (8000.0..=384_000.0).contains(&fs) {
        Ok(())
    } else {
        Err(EngineError::Config(
            "sample rate must be 8 kHz … 384 kHz".into(),
        ))
    }
}

/// Ceiling of the offline renderer's limiter and the usual ceiling for
/// [`fit_to_ceiling`], dBFS.
pub const OFFLINE_CEILING_DB: f32 = -1.0;

/// What the output limiter did to a rendering ([`limit`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LimiterReport {
    /// Strongest gain reduction, dB (≤ 0; 0: the limiter never worked).
    pub max_reduction_db: f32,
    /// Share of the rendering during which the gain was down by more than
    /// 0.1 dB, 0 … 1. After a peak the limiter comes back over seconds, so
    /// on dense music this is most of the time even where it works little.
    pub active: f32,
    /// Share of the rendering during which the gain was down by more than
    /// 1 dB, 0 … 1: the time it audibly holds the level down.
    pub deep: f32,
}

/// Run the output limiter of the real-time engine over a finished rendering
/// (all channels linked, 64 samples look-ahead, compensated: the result is
/// not shifted and as long as the longest channel; shorter channels are
/// filled up with silence to that length). A `ceiling_db` above 0 or not a
/// number counts as 0 dBFS.
///
/// A limiter is the right tool where the future is not known. For a whole
/// file [`fit_to_ceiling`] is better: it changes the level, not the sound.
pub fn limit(channels: &mut [Vec<f32>], fs: f64, ceiling_db: f32) -> LimiterReport {
    limit_with(channels, fs, ceiling_db, render::limiter::Timing::default())
}

/// [`limit`] with the limiter's timing spelt out, for example
/// [`Timing::classic`](render::limiter::Timing::classic) to hear what the
/// limiter of 0.4.1 did to a rendering.
pub fn limit_with(
    channels: &mut [Vec<f32>],
    fs: f64,
    ceiling_db: f32,
    timing: render::limiter::Timing,
) -> LimiterReport {
    const LOOKAHEAD: usize = 64;
    const STEP: usize = 32;
    let n = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    if channels.is_empty() || n == 0 {
        return LimiterReport::default();
    }
    for c in channels.iter_mut() {
        c.resize(n + LOOKAHEAD, 0.0);
    }
    let mut lim = Limiter::with_timing(
        channels.len(),
        LOOKAHEAD,
        10f32.powf(ceiling_db.min(0.0) / 20.0),
        timing,
        fs as f32,
    );
    let mut lowest = 1f32;
    let mut working = 0usize;
    let mut deep = 0usize;
    let mut steps = 0usize;
    for start in (0..n + LOOKAHEAD).step_by(STEP) {
        let end = (start + STEP).min(n + LOOKAHEAD);
        let mut block: Vec<&mut [f32]> = channels.iter_mut().map(|c| &mut c[start..end]).collect();
        lim.process_multi(&mut block);
        let g = lim.take_gain_reduction();
        lowest = lowest.min(g);
        steps += 1;
        if g < 0.988_553 {
            working += 1;
        }
        if g < 0.891_251 {
            deep += 1;
        }
    }
    for c in channels.iter_mut() {
        c.drain(..LOOKAHEAD);
    }
    LimiterReport {
        max_reduction_db: 20.0 * lowest.clamp(1e-6, 1.0).log10(),
        active: working as f32 / steps.max(1) as f32,
        deep: deep as f32 / steps.max(1) as f32,
    }
}

/// Turn a finished rendering down as a whole, just far enough for its
/// highest peak to sit at `ceiling_db` (dBFS). A rendering that stays under
/// the ceiling is left alone, and nothing is ever turned up. Returns the
/// gain that was applied, in dB (≤ 0).
///
/// Unlike a limiter this changes nothing but the level: the balance between
/// loud and quiet passages, the attack of a kick drum and the shape of a
/// bass note stay as they were rendered. Samples that are not finite are
/// set to zero. A `ceiling_db` above 0 or not a number counts as 0 dBFS.
///
/// The gain depends on the one highest peak of this rendering, so two
/// renderings (two seats, two songs) are turned down by different amounts
/// and can no longer be compared in level. To keep them in relation, give
/// all of them one gain instead.
pub fn fit_to_ceiling(channels: &mut [Vec<f32>], ceiling_db: f32) -> f32 {
    let mut peak = 0f32;
    for v in channels.iter_mut().flat_map(|c| c.iter_mut()) {
        if !v.is_finite() {
            *v = 0.0;
        }
        peak = peak.max(v.abs());
    }
    let ceiling = 10f32.powf(ceiling_db.min(0.0) / 20.0);
    if peak <= ceiling {
        return 0.0;
    }
    let gain = ceiling / peak;
    for v in channels.iter_mut().flat_map(|c| c.iter_mut()) {
        // The product can round up by an ulp; the ceiling is a promise.
        *v = (*v * gain).clamp(-ceiling, ceiling);
    }
    20.0 * gain.log10()
}
