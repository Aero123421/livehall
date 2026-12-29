//! The simulation pipeline: [`Scene`] → 2×2 impulse-response matrix.
//!
//! ```text
//!  rig stage        (venue, rig, atmosphere, quality, fs)   cached
//!    ├ room, materials, element placement, auto-splay, system tuning
//!    ├ far-field power balloon of every array and of the subwoofers
//!    └ room modes and their excitation by every source (small rooms)
//!  geometry stage   (+ listener position)                   cached
//!    ├ image sources of every element and every subwoofer
//!    ├ coherent image-source energy per octave band
//!    ├ ray tracing per array → residual (late) energy envelopes
//!    └ modal pressure and pressure gradient at the head (low bands)
//!  synthesis        (+ receiver, head yaw, mix)
//!    ├ early: band-limited fractional-delay impulses per third-octave band,
//!    │        zero-phase filter bank, causal crossover/driver filters
//!    ├ late:  STFT noise shaped by the envelopes, air absorption per bin,
//!    │        receiver diffuse-field response and coherence
//!    └ bass:  modal spectra → ears → inverse FFT (complementary crossover)
//! ```
//!
//! Moving the listener re-runs the geometry stage; turning the head or
//! changing the mix only re-runs the synthesis.

use crate::air::Atmosphere;
use crate::bands::BandSet;
use crate::error::{ensure, SceneError};
use crate::filterbank::ZeroPhaseBank;
use crate::fracdelay::SincTable;
use crate::geometry::Room;
use crate::ism::{self, ImagePath};
use crate::late::{self, LateInput};
use crate::math::{Complex64, Vec3};
use crate::modal::{self, bin_frequency, ModalField, ModalRoom, SourceClass};
use crate::par::Instant;
use crate::raytrace::{self, Balloon, Histogram, OctaveMaterials, TraceParams};
use crate::receiver::{Diffuse, Frame, ReceiverKind, ReceiverModel};
use crate::rig::{analysis_window, resolve_rig, ArrayKind, Element, ResolvedRig};
use crate::scene::{Listener, Mix, QualitySettings, Scene};
use realfft::RealFftPlanner;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// What feeds the PA.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InputLayout {
    /// One channel, sent to both sides of the PA.
    Mono,
    /// Left and right programme channels; the subwoofers get their sum.
    #[default]
    Stereo,
    /// Left, right and a separate subwoofer send ("aux-fed subs"): the line
    /// arrays play left/right, the subwoofers play only the third channel.
    StereoSub,
}

impl InputLayout {
    pub fn channels(self) -> usize {
        match self {
            InputLayout::Mono => 1,
            InputLayout::Stereo => 2,
            InputLayout::StereoSub => 3,
        }
    }

    pub fn labels(self) -> &'static [&'static str] {
        match self {
            InputLayout::Mono => &["mono"],
            InputLayout::Stereo => &["left", "right"],
            InputLayout::StereoSub => &["left", "right", "sub"],
        }
    }

    pub fn parse(name: &str) -> Option<InputLayout> {
        match name {
            "mono" | "1" => Some(InputLayout::Mono),
            "stereo" | "2" => Some(InputLayout::Stereo),
            "stereo_sub" | "stereo+sub" | "lrs" | "3" => Some(InputLayout::StereoSub),
            _ => None,
        }
    }
}

/// What is picked up at the listening position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputLayout {
    /// The two channels of the scene's receiver (binaural head, ORTF or any
    /// other microphone pair).
    #[default]
    Receiver,
    /// One omnidirectional microphone.
    Mono,
    /// First-order ambisonics, four channels in AmbiX convention (ACN order
    /// W, Y, Z, X; SN3D normalisation). The listener's yaw rotates the sound
    /// field: X points where the listener faces.
    Ambisonics,
}

impl OutputLayout {
    pub fn channels(self) -> usize {
        match self {
            OutputLayout::Receiver => 2,
            OutputLayout::Mono => 1,
            OutputLayout::Ambisonics => 4,
        }
    }

    pub fn labels(self) -> &'static [&'static str] {
        match self {
            OutputLayout::Receiver => &["left", "right"],
            OutputLayout::Mono => &["mono"],
            OutputLayout::Ambisonics => &["W", "Y", "Z", "X"],
        }
    }

    pub fn parse(name: &str) -> Option<OutputLayout> {
        match name {
            "receiver" | "stereo" | "binaural" | "2" => Some(OutputLayout::Receiver),
            "mono" | "omni" | "1" => Some(OutputLayout::Mono),
            "ambisonics" | "ambix" | "foa" | "4" => Some(OutputLayout::Ambisonics),
            _ => None,
        }
    }
}

/// Impulse responses `h[input][output]` for any input and output layout.
#[derive(Clone, Debug)]
pub struct IrSet {
    pub fs: f64,
    pub inputs: InputLayout,
    pub outputs: OutputLayout,
    pub h: Vec<Vec<Vec<f32>>>,
    pub info: SimInfo,
}

impl IrSet {
    pub fn len(&self) -> usize {
        self.h[0][0].len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Impulse responses `h[input][output]`; inputs are the left/right programme
/// channels, outputs the two receiver channels (ears or microphones).
#[derive(Clone, Debug)]
pub struct IrMatrix {
    pub fs: f64,
    pub h: [[Vec<f32>; 2]; 2],
    pub info: SimInfo,
}

impl IrMatrix {
    pub fn len(&self) -> usize {
        self.h[0][0].len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Timing {
    pub rig_ms: f64,
    pub image_sources_ms: f64,
    pub ray_tracing_ms: f64,
    pub modal_ms: f64,
    pub early_ms: f64,
    pub late_ms: f64,
    pub calibration_ms: f64,
    pub total_ms: f64,
}

/// One tuned loudspeaker array (for reports).
#[derive(Clone, Debug, Default, Serialize)]
pub struct ArrayInfo {
    /// "main", "side", "far_side", "front_fill" or "delay".
    pub kind: String,
    /// Name of the array ("main L", "front fills", …).
    pub label: String,
    /// Catalogue id of the cabinet model (empty for a custom model).
    pub cabinet: String,
    /// "left", "right", "mono" or "pan" (see `mix`).
    pub feed: String,
    /// Gains from the left and right programme channels.
    pub mix: [f64; 2],
    pub cabinets: usize,
    pub x: f64,
    pub y: f64,
    pub top_z: f64,
    pub top_tilt_deg: f64,
    pub splays_deg: Vec<f64>,
    pub delay_ms: f64,
    pub gain_db: f64,
    /// Array processing: mean gain (1–4 kHz) of each amplifier circuit from
    /// the top of the hang, dB (empty without processing).
    pub circuits_db: Vec<f64>,
}

/// Diagnostics of one simulation.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SimInfo {
    /// Number of input and output channels of the response.
    pub inputs: usize,
    pub outputs: usize,
    pub venue: String,
    pub receiver: String,
    pub ir_seconds: f64,
    /// Time after emission of IR sample 0 (the trimmed propagation delay).
    pub t0_s: f64,
    /// Arrival time of the first direct sound.
    pub direct_arrival_s: f64,
    /// Length of the image-source window.
    pub early_window_s: f64,
    pub image_paths: usize,
    pub rays: usize,
    pub volume_m3: f64,
    pub surface_m2: f64,
    /// Number of cut planes (0 = rectangular room).
    pub cut_planes: usize,
    /// Upper limit of the wave-based (modal) low band, if used.
    pub wave_bass_hz: Option<f64>,
    /// Number of room modes in the wave-based band.
    pub modes: usize,
    pub calibration_db: f64,
    /// Main hang.
    pub top_tilt_deg: f64,
    pub splays_deg: Vec<f64>,
    pub sub_gain_db: f64,
    pub sub_delay_ms: f64,
    pub top_delay_ms: f64,
    /// Number of subwoofer cabinets (ground and flown).
    pub subwoofers: usize,
    /// Delay of the flown subs relative to the ground subs, ms.
    pub flown_sub_delay_ms: f64,
    /// System EQ of the main hangs at the octave centres 63 Hz … 16 kHz, dB.
    pub system_eq_db: Vec<f64>,
    pub arrays: Vec<ArrayInfo>,
    pub reused_rig: bool,
    pub reused_geometry: bool,
    pub timing: Timing,
}

const PRE: f64 = 0.004; // kept before the first arrival
const PAD: f64 = 0.2; // zero-phase filter room before the early window
const PAD_END: f64 = 0.3; // filter ringing after the early window
const BIN_DT: f64 = 0.001;
/// Effective number of ray contributions per 100 ms below which the ray-traced
/// decay is continued by extrapolation (25 ≙ ±1 dB).
const MIN_RAY_CONTRIBUTIONS: f64 = 25.0;
const NS: usize = 5; // frequency samples per octave band (coherent energies)

/// A source cluster of the energy-based part: one line array, or the subs.
struct Cluster {
    centroid: Vec3,
    balloon: Balloon,
    /// Gains from the left and right programme channels.
    mix: [f64; 2],
    rays: usize,
    active_bands: usize,
    /// Electronic delay common to the cluster, s.
    delay: f64,
}

/// A group of sources that excite the room modes with a common delay.
struct ClassPlan {
    weights: Vec<f64>,
    dipole: bool,
    delay: f64,
    /// EQ curve of the elements (`None`: subwoofers).
    eq: Option<usize>,
    mix: [f64; 2],
}

/// Wave-based low band of a small rectangular room.
struct ModalPlan {
    room: ModalRoom,
    /// Number of third-octave bands handled by the modal solution.
    k_t: usize,
    f_t: f64,
    f_max: f64,
    classes: Vec<ClassPlan>,
    /// Typical decay time of the modes near the top of the band.
    t60: f64,
}

struct RigStage {
    key: u64,
    fs: f64,
    room: Room,
    rig: ResolvedRig,
    c: f64,
    atm: Atmosphere,
    third: BandSet,
    oct: BandSet,
    bank: ZeroPhaseBank,
    /// Sharpening of the band amplitudes of the early part
    /// ([`ZeroPhaseBank::sharpening`]), row-major.
    sharpen: Vec<f64>,
    /// Specular reflection factor per material per third-octave band.
    refl_third: Vec<Vec<f64>>,
    /// Octave band sample frequencies and reflection factors at them.
    oct_samples: Vec<Vec<f64>>,
    refl_oct: Vec<Vec<Vec<f64>>>,
    /// Crossover × EQ magnitude per EQ curve at the octave samples.
    top_mag_oct: Vec<Vec<Vec<f64>>>,
    sub_mag_oct: Vec<Vec<f64>>,
    /// Each EQ curve per third-octave band (amplitude).
    eq_third: Vec<Vec<f64>>,
    oct_mats: OctaveMaterials,
    /// One cluster per array, then the subwoofers.
    clusters: Vec<Cluster>,
    /// Every line-array element with the index of its array.
    tops: Vec<(usize, Element)>,
    settings: QualitySettings,
    early_len: f64,
    sub_bands: usize,
    modal: Option<ModalPlan>,
}

struct ModalGeo {
    /// Line arrays and subwoofers separately (their levels are mix settings).
    fields: [ModalField; 2],
    n_fft: usize,
    bins: usize,
    sigma: f64,
}

struct GeoStage {
    key: u64,
    tops_paths: Vec<ImagePath>,
    sub_paths: Vec<ImagePath>,
    t_first: f64,
    early_end: f64,
    late_end: f64,
    /// Residual energy envelopes per cluster and octave band.
    envelopes: Vec<Vec<Vec<f64>>>,
    rays: usize,
    modal: Option<ModalGeo>,
    t_ism: f64,
    t_rt: f64,
    t_modal: f64,
}

/// Stateful simulator with caches for the expensive stages.
pub struct Simulator {
    fs: f64,
    rig: Option<Arc<RigStage>>,
    geo: Option<Arc<GeoStage>>,
    calib: HashMap<u64, f64>,
    receivers: HashMap<u64, Arc<(ReceiverModel, Diffuse)>>,
}

fn hash_json<T: Serialize>(parts: &[&T]) -> u64 {
    let mut h = DefaultHasher::new();
    for p in parts {
        serde_json::to_string(p).expect("serialisable").hash(&mut h);
    }
    h.finish()
}

fn combine(a: u64, b: u64) -> u64 {
    let mut h = DefaultHasher::new();
    a.hash(&mut h);
    b.hash(&mut h);
    h.finish()
}

fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 8)
}

impl Simulator {
    pub fn new(fs: f64) -> Simulator {
        assert!(
            fs.is_finite() && (8000.0..=384_000.0).contains(&fs),
            "sample rate out of range"
        );
        Simulator {
            fs,
            rig: None,
            geo: None,
            calib: HashMap::new(),
            receivers: HashMap::new(),
        }
    }

    pub fn sample_rate(&self) -> f64 {
        self.fs
    }

    /// Simulate the scene and return the impulse-response matrix (stereo
    /// programme in, the two channels of the scene's receiver out).
    pub fn simulate(&mut self, scene: &Scene) -> Result<IrMatrix, SceneError> {
        let IrSet {
            fs, mut h, info, ..
        } = self.simulate_layout(scene, InputLayout::Stereo, OutputLayout::Receiver)?;
        let mut take = |i: usize, o: usize| std::mem::take(&mut h[i][o]);
        Ok(IrMatrix {
            fs,
            h: [[take(0, 0), take(0, 1)], [take(1, 0), take(1, 1)]],
            info,
        })
    }

    /// Simulate the scene for any input and output layout.
    ///
    /// The response is assembled from passes through the two-channel
    /// synthesis: one per receiver pair (ambisonics: W/Y and Z/X, whose late
    /// reverberation is mutually uncorrelated, as in a diffuse field) and,
    /// with a separate subwoofer send, one for the line arrays and one for
    /// the subwoofers. All passes share the geometry stage, the time origin
    /// and one calibration gain.
    pub fn simulate_layout(
        &mut self,
        scene: &Scene,
        inputs: InputLayout,
        outputs: OutputLayout,
    ) -> Result<IrSet, SceneError> {
        let t_start = Instant::now();
        scene.validate()?;
        let mut info = SimInfo {
            venue: scene.venue.name.clone(),
            receiver: scene.listener.receiver.label().to_string(),
            ..Default::default()
        };

        // ---- rig stage ------------------------------------------------
        let rig_key = [
            hash_json(&[&scene.venue]),
            hash_json(&[&scene.rig]),
            hash_json(&[&scene.atmosphere]),
            hash_json(&[&scene.quality]),
            scene.wave_bass as u64,
            self.fs.to_bits(),
        ]
        .into_iter()
        .fold(0, combine);
        let t = Instant::now();
        let rs = match &self.rig {
            Some(r) if r.key == rig_key => {
                info.reused_rig = true;
                r.clone()
            }
            _ => {
                let r = Arc::new(build_rig_stage(scene, self.fs, rig_key)?);
                self.rig = Some(r.clone());
                self.geo = None;
                self.calib.clear();
                r
            }
        };
        info.timing.rig_ms = ms(t);

        // ---- geometry stage -------------------------------------------
        let geo_key = combine(
            rig_key,
            combine(hash_json(&[&scene.listener.position]), scene.seed),
        );
        let gs = match &self.geo {
            Some(g) if g.key == geo_key => {
                info.reused_geometry = true;
                g.clone()
            }
            _ => {
                let g = Arc::new(build_geo_stage(
                    &rs,
                    scene.listener.position,
                    scene.seed,
                    geo_key,
                )?);
                self.geo = Some(g.clone());
                g
            }
        };
        if !info.reused_geometry {
            info.timing.image_sources_ms = gs.t_ism;
            info.timing.ray_tracing_ms = gs.t_rt;
            info.timing.modal_ms = gs.t_modal;
        }

        // ---- receivers (cached) and calibration at FOH --------------------
        let t = Instant::now();
        let passes: Vec<(ReceiverKind, usize)> = match outputs {
            OutputLayout::Receiver => vec![(scene.listener.receiver, 2)],
            OutputLayout::Mono => vec![(ReceiverKind::Omni, 1)],
            OutputLayout::Ambisonics => vec![
                (ReceiverKind::ambisonic_wy(), 2),
                (ReceiverKind::ambisonic_zx(), 2),
            ],
        };
        // The level reference: the scene's receiver, or the omnidirectional
        // pressure for mono and ambisonics (W is then the mono output).
        let reference = match outputs {
            OutputLayout::Receiver => scene.listener.receiver,
            _ => ReceiverKind::Omni,
        };
        let mut model = |kind: ReceiverKind| {
            let rkey = combine(hash_json(&[&kind]), rs.c.to_bits());
            let rec = self
                .receivers
                .entry(rkey)
                .or_insert_with(|| {
                    let m = ReceiverModel::new(kind, &rs.third, rs.c);
                    let d = m.diffuse();
                    Arc::new((m, d))
                })
                .clone();
            (rkey, rec)
        };
        let cal = if scene.mix.calibrate_at_foh {
            let (rkey, rec) = model(reference);
            let ckey = combine(rig_key, combine(rkey, scene.seed));
            if let Some(&g) = self.calib.get(&ckey) {
                g
            } else {
                let foh = scene.venue.foh;
                let foh_geo = if foh == scene.listener.position {
                    gs.clone()
                } else {
                    Arc::new(build_geo_stage(&rs, foh, scene.seed, 0)?)
                };
                let listener = Listener {
                    position: foh,
                    yaw_deg: 0.0,
                    receiver: reference,
                };
                let mix = Mix {
                    calibrate_at_foh: false,
                    master_db: 0.0,
                    ..Mix::default()
                };
                let (h, _, _, _) =
                    synthesize(&rs, &foh_geo, &listener, &mix, scene.seed, &rec.0, &rec.1);
                let g = (reference_loudness() / loudness(&h, rs.fs).max(1e-300)).sqrt();
                self.calib.insert(ckey, g);
                g
            }
        } else {
            1.0
        };
        info.timing.calibration_ms = ms(t);

        // ---- synthesis -----------------------------------------------------
        let gain = cal * 10f64.powf(scene.mix.master_db / 20.0);
        let fs = self.fs;
        let finish = |mut h: Ir4| -> [[Vec<f32>; 2]; 2] {
            let n = h[0][0].len();
            let fade = ((0.03 * fs) as usize).min(n / 2);
            [0, 1].map(|i| {
                [0, 1].map(|o| {
                    let v = &mut h[i][o];
                    for k in 0..fade {
                        let w = 0.5 - 0.5 * (PI * k as f64 / fade as f64).cos();
                        v[n - 1 - k] *= w;
                    }
                    v.iter()
                        .map(|&x| {
                            let y = (x * gain) as f32;
                            if y.is_finite() && y.abs() >= 1e-30 {
                                y
                            } else {
                                0.0
                            }
                        })
                        .collect()
                })
            })
        };
        // With a separate subwoofer send: one pass without the subwoofers,
        // one with nothing else.
        const OFF: f64 = -200.0;
        let variants: Vec<Mix> = match inputs {
            InputLayout::StereoSub => vec![
                Mix {
                    subs_db: OFF,
                    ..scene.mix.clone()
                },
                Mix {
                    tops_db: OFF,
                    ..scene.mix.clone()
                },
            ],
            _ => vec![scene.mix.clone()],
        };
        let sum =
            |a: &[f32], b: &[f32]| -> Vec<f32> { a.iter().zip(b).map(|(x, y)| x + y).collect() };
        let (n_in, n_out) = (inputs.channels(), outputs.channels());
        let mut out: Vec<Vec<Vec<f32>>> = vec![vec![Vec::new(); n_out]; n_in];
        let mut t0 = 0.0;
        let mut first_out = 0;
        for (r, &(kind, used)) in passes.iter().enumerate() {
            let (_, rec) = model(kind);
            let listener = Listener {
                position: scene.listener.position,
                yaw_deg: scene.listener.yaw_deg,
                receiver: kind,
            };
            // A different noise realisation for every receiver pair.
            let seed = scene.seed ^ (r as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for (v, mix) in variants.iter().enumerate() {
                let (h, t0_pass, t_early, t_late) =
                    synthesize(&rs, &gs, &listener, mix, seed, &rec.0, &rec.1);
                t0 = t0_pass;
                info.timing.early_ms += t_early;
                info.timing.late_ms += t_late;
                let mut h = finish(h);
                for o in 0..used {
                    let (left, right) =
                        (std::mem::take(&mut h[0][o]), std::mem::take(&mut h[1][o]));
                    match (inputs, v) {
                        (InputLayout::Mono, _) => out[0][first_out + o] = sum(&left, &right),
                        (InputLayout::StereoSub, 1) => out[2][first_out + o] = sum(&left, &right),
                        _ => {
                            out[0][first_out + o] = left;
                            out[1][first_out + o] = right;
                        }
                    }
                }
            }
            first_out += used;
        }
        let n = out[0][0].len();
        info.inputs = n_in;
        info.outputs = n_out;

        let rig = &rs.rig;
        info.ir_seconds = n as f64 / self.fs;
        info.t0_s = t0;
        info.direct_arrival_s = gs.t_first;
        info.early_window_s = gs.early_end - gs.t_first;
        info.image_paths = gs.tops_paths.len() + gs.sub_paths.len();
        info.rays = gs.rays;
        info.volume_m3 = rs.room.volume();
        info.surface_m2 = rs.room.surface_area();
        info.cut_planes = rs.room.cuts.len();
        if let Some(p) = &rs.modal {
            info.wave_bass_hz = Some(p.f_t);
            info.modes = p.room.modes.len();
        }
        info.calibration_db = 20.0 * cal.log10();
        info.top_tilt_deg = rig.arrays[0].top_tilt_deg;
        info.splays_deg = rig.arrays[0].splays_deg.clone();
        info.sub_gain_db = rig.sub_gain_db;
        info.sub_delay_ms = rig.sub_delay_ms;
        info.top_delay_ms = rig.top_delay_ms;
        info.subwoofers = scene.rig.sub_cabinets();
        info.flown_sub_delay_ms = rig.flown_sub_delay_ms;
        info.system_eq_db = crate::bands::OCTAVE_CENTERS[1..]
            .iter()
            .map(|&f| crate::bands::interp_logf(&rig.eq_centers, &rig.arrays[0].eq_db, f))
            .collect();
        info.arrays = rig
            .arrays
            .iter()
            .map(|a| ArrayInfo {
                kind: a.kind.label().into(),
                label: a.label.clone(),
                cabinet: a.cabinet.clone(),
                feed: a.feed_label().into(),
                mix: a.mix,
                cabinets: a.cabinets,
                x: a.elements[0].pos.x,
                y: a.elements[0].pos.y,
                top_z: a.elements[0].pos.z,
                top_tilt_deg: a.top_tilt_deg,
                splays_deg: a.splays_deg.clone(),
                delay_ms: a.delay_ms,
                gain_db: a.gain_db,
                circuits_db: a.circuits_db.clone(),
            })
            .collect();
        info.timing.total_ms = ms(t_start);
        Ok(IrSet {
            fs: self.fs,
            inputs,
            outputs,
            h: out,
            info,
        })
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn build_modal_plan(
    scene: &Scene,
    room: &Room,
    rig: &ResolvedRig,
    atm: &Atmosphere,
    third: &BandSet,
) -> Option<ModalPlan> {
    if !scene.wave_bass || !room.is_box() || room.has_open() {
        return None;
    }
    // Schroeder frequency from the low-frequency reverberation time.
    let t_lf = 0.5 * (room.eyring_time(atm, 63.0) + room.eyring_time(atm, 125.0));
    let target = 1.6 * 2000.0 * (t_lf / room.volume()).sqrt();
    if target < 31.0 {
        return None;
    }
    let (k, f_t) = third
        .crossovers()
        .into_iter()
        .enumerate()
        .filter(|(_, f)| (31.0..=180.0).contains(f))
        .min_by(|a, b| {
            let d = |f: f64| (f / target).ln().abs();
            d(a.1).partial_cmp(&d(b.1)).unwrap()
        })?;
    let f_max = 2.2 * f_t;
    let mr = ModalRoom::new(room, atm, f_max);
    let nm = mr.modes.len();
    if nm == 0 || nm > 120_000 {
        return None;
    }
    let mut classes = Vec::new();
    for arr in &rig.arrays {
        // Below ~200 Hz an element radiates as (1 − a) + a·cos φ: a monopole
        // plus a dipole along its horizontal axis. One class per EQ curve
        // (array processing gives the circuits of a hang their own).
        let mut curves: Vec<usize> = Vec::new();
        for e in &arr.elements {
            if !curves.contains(&e.eq) {
                curves.push(e.eq);
            }
        }
        for eq in curves {
            let mut mono = vec![0.0; nm];
            let mut dip = vec![0.0; nm];
            let mut delay = 0.0;
            for e in arr.elements.iter().filter(|e| e.eq == eq) {
                delay = e.delay;
                let fh = Vec3::new(e.fwd.x, e.fwd.y, 0.0).normalized();
                for (n, m) in mr.modes.iter().enumerate() {
                    let pg = mr.psi_grad(m, e.pos);
                    mono[n] += e.gain * (1.0 - e.lf_a) * pg[0];
                    dip[n] += e.gain * e.lf_a * (fh.x * pg[1] + fh.y * pg[2]);
                }
            }
            for (weights, dipole) in [(mono, false), (dip, true)] {
                classes.push(ClassPlan {
                    weights,
                    dipole,
                    delay,
                    eq: Some(eq),
                    mix: arr.mix,
                });
            }
        }
    }
    // Subwoofers grouped by electronic delay (front and rear cardioid units).
    let mut groups: Vec<(f64, Vec<f64>)> = Vec::new();
    for u in &rig.subs {
        let gi = match groups.iter().position(|g| (g.0 - u.delay).abs() < 1e-7) {
            Some(i) => i,
            None => {
                groups.push((u.delay, vec![0.0; nm]));
                groups.len() - 1
            }
        };
        for (w, m) in groups[gi].1.iter_mut().zip(&mr.modes) {
            *w += u.gain * mr.psi(m, u.pos);
        }
    }
    for (delay, weights) in groups {
        classes.push(ClassPlan {
            weights,
            dipole: false,
            delay,
            eq: None,
            mix: [0.5, 0.5],
        });
    }
    // Median decay time of the modes in the upper octave of the band.
    let mut t: Vec<f64> = mr
        .modes
        .iter()
        .filter(|m| m.omega >= PI * f_t && m.omega <= 2.0 * PI * f_t)
        .map(ModalRoom::t60)
        .collect();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let t60 = t.get(t.len() / 2).copied().unwrap_or(1.0);
    Some(ModalPlan {
        room: mr,
        k_t: k + 1,
        f_t,
        f_max,
        classes,
        t60,
    })
}

fn build_rig_stage(scene: &Scene, fs: f64, key: u64) -> Result<RigStage, SceneError> {
    let room = Room::from_venue(&scene.venue)?;
    let atm = scene.atmosphere;
    let c = atm.speed_of_sound();
    let rig = resolve_rig(&scene.rig, &scene.venue, &room, fs, &atm)?;
    let third = BandSet::third_octaves(fs);
    let oct = BandSet::octaves(fs);
    let bank = ZeroPhaseBank::new(fs, &third.crossovers(), 2);
    let sharpen = bank.sharpening(&third.centers, fs);
    let refl_third = room
        .materials
        .iter()
        .map(|m| {
            third
                .centers
                .iter()
                .map(|&f| m.specular_reflection(f))
                .collect()
        })
        .collect();
    let oct_samples: Vec<Vec<f64>> = (0..oct.len()).map(|b| oct.sample_points(b, NS)).collect();
    let refl_oct = room
        .materials
        .iter()
        .map(|m| {
            oct_samples
                .iter()
                .map(|fs_| fs_.iter().map(|&f| m.specular_reflection(f)).collect())
                .collect()
        })
        .collect();
    let na = rig.arrays.len();
    let top_mag_oct: Vec<Vec<Vec<f64>>> = (0..rig.eqs.len())
        .map(|a| {
            oct_samples
                .iter()
                .map(|v| {
                    v.iter()
                        .map(|&f| rig.top_filter.response(f, fs).norm() * rig.eq_gain(a, f))
                        .collect()
                })
                .collect()
        })
        .collect();
    let eq_third: Vec<Vec<f64>> = (0..rig.eqs.len())
        .map(|a| third.centers.iter().map(|&f| rig.eq_gain(a, f)).collect())
        .collect();
    let sub_mag_oct = oct_samples
        .iter()
        .map(|v| {
            v.iter()
                .map(|&f| rig.sub_filter.response(f, fs).norm())
                .collect()
        })
        .collect();
    let oct_mats = OctaveMaterials::new(&room, &oct);
    let settings = scene.quality.settings();

    // Far-field balloons (crossover and EQ included), one per array, computed
    // in parallel.
    let array_balloon = |a: usize| -> (Vec3, Balloon) {
        let arr = &rig.arrays[a];
        let center = arr.centroid();
        let eq0 = arr.elements[0].eq;
        let one_curve = arr.elements.iter().all(|e| e.eq == eq0);
        // EQ gains per frequency, for hangs whose circuits have their own curves.
        let cache: std::cell::RefCell<Vec<(u64, Vec<f64>)>> = Default::default();
        let b = Balloon::compute(&oct, 37, 72, 3, |d, f| {
            let k = 2.0 * PI * f / c;
            if one_curve {
                let s = arr
                    .elements
                    .iter()
                    .fold(Complex64::new(0.0, 0.0), |acc, e| {
                        acc + Complex64::from_polar(
                            e.gain * e.directivity(d, f, c),
                            k * d.dot(e.pos - center),
                        )
                    });
                return s * rig.top_filter.response(f, fs) * rig.eq_gain(eq0, f);
            }
            let mut cache = cache.borrow_mut();
            let key = f.to_bits();
            let at = match cache.iter().position(|e| e.0 == key) {
                Some(i) => i,
                None => {
                    cache.push((key, rig.eq_gains(f)));
                    cache.len() - 1
                }
            };
            let g = &cache[at].1;
            let s = arr
                .elements
                .iter()
                .fold(Complex64::new(0.0, 0.0), |acc, e| {
                    acc + Complex64::from_polar(
                        e.gain * e.directivity(d, f, c) * g[e.eq],
                        k * d.dot(e.pos - center),
                    )
                });
            s * rig.top_filter.response(f, fs)
        });
        (center, b)
    };
    let sub_center = rig.subs.iter().fold(Vec3::ZERO, |a, s| a + s.pos) / rig.subs.len() as f64;
    let sub_delay0 = rig
        .subs
        .iter()
        .map(|s| s.delay)
        .fold(f64::INFINITY, f64::min);
    // Subwoofers stand on the floor, much closer to it than a wavelength:
    // each one and its mirror image radiate as one source into the upper
    // half-space, with up to twice the power of the box in free air
    // (half-space loading). The balloon is that of the coherent pair, and
    // nothing is launched downwards.
    let sub_floor: Vec<(Vec3, usize)> = rig
        .subs
        .iter()
        .map(|u| {
            let z0 = room.floor_height(u.pos.x, u.pos.y);
            (
                Vec3::new(u.pos.x, u.pos.y, 2.0 * z0 - u.pos.z),
                room.material_at(crate::geometry::Surface::Floor, u.pos),
            )
        })
        .collect();
    let sub_balloon = || {
        Balloon::compute(&oct, 37, 36, 3, |d, f| {
            if d.z < -1e-9 {
                return Complex64::new(0.0, 0.0);
            }
            let k = 2.0 * PI * f / c;
            let s = rig.subs.iter().zip(&sub_floor).fold(
                Complex64::new(0.0, 0.0),
                |acc, (u, (image, mat))| {
                    let delay = -2.0 * PI * f * (u.delay - sub_delay0);
                    let reflection = (1.0 - room.materials[*mat].alpha(f)).max(0.0).sqrt();
                    acc + Complex64::from_polar(u.gain, k * d.dot(u.pos - sub_center) + delay)
                        + Complex64::from_polar(
                            u.gain * reflection,
                            k * d.dot(*image - sub_center) + delay,
                        )
                },
            );
            s * rig.sub_filter.response(f, fs)
        })
    };
    let workers = threads();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut balloons: Vec<Option<(Vec3, Balloon)>> = (0..na).map(|_| None).collect();
    let (results, bs) = crate::par::scope(|sc| {
        let handles: Vec<_> = (0..workers.min(na))
            .map(|_| {
                let next = &next;
                let array_balloon = &array_balloon;
                sc.spawn(move || {
                    let mut out = Vec::new();
                    loop {
                        let a = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if a >= na {
                            break;
                        }
                        out.push((a, array_balloon(a)));
                    }
                    out
                })
            })
            .collect();
        let bs = sub_balloon();
        let results: Vec<_> = handles
            .into_iter()
            .flat_map(|h| h.join().expect("balloon thread"))
            .collect();
        (results, bs)
    });
    for (a, b) in results {
        balloons[a] = Some(b);
    }
    let nb = oct.len();
    let sub_oct_bands = oct.centers.iter().filter(|&&f| f <= 250.0).count();
    let mut clusters = Vec::with_capacity(na + 1);
    // A frontal system of many hangs shares the ray budget of a stereo pair.
    let n_main = rig
        .arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::Main)
        .count();
    let main_rays = if n_main > 2 {
        (settings.rays * 2 / n_main).max(500)
    } else {
        settings.rays
    };
    for (a, b) in balloons.into_iter().enumerate() {
        let (centroid, balloon) = b.expect("every array has a balloon");
        let arr = &rig.arrays[a];
        clusters.push(Cluster {
            centroid,
            balloon,
            mix: arr.mix,
            rays: if arr.kind == ArrayKind::Main {
                main_rays
            } else {
                (settings.rays / 2).max(500)
            },
            active_bands: nb,
            delay: arr.elements[0].delay,
        });
    }
    clusters.push(Cluster {
        centroid: sub_center,
        balloon: bs,
        mix: [0.5, 0.5],
        rays: (settings.rays / 2).max(500),
        active_bands: sub_oct_bands,
        delay: sub_delay0,
    });
    let tops: Vec<(usize, Element)> = rig
        .arrays
        .iter()
        .enumerate()
        .flat_map(|(a, arr)| arr.elements.iter().map(move |e| (a, e.clone())))
        .collect();
    let early_len =
        (0.25 * (room.volume() / 20000.0).cbrt()).clamp(0.12, 0.6) * settings.early_scale;
    let sub_bands = third.centers.iter().filter(|&&f| f <= 400.0).count();
    let modal = build_modal_plan(scene, &room, &rig, &atm, &third);
    let mut stage = RigStage {
        key,
        fs,
        room,
        rig,
        c,
        atm,
        third,
        oct,
        bank,
        sharpen,
        refl_third,
        oct_samples,
        refl_oct,
        top_mag_oct,
        sub_mag_oct,
        eq_third,
        oct_mats,
        clusters,
        tops,
        settings,
        early_len,
        sub_bands,
        modal,
    };

    // ---- Subwoofer level: measured in the rendered room ------------------
    // The rig comes with the level its design calculated. What counts is
    // what a measurement at FOH shows, so the system is measured there as
    // it is rendered (`measured_sub_level`) and the subwoofers are trimmed
    // to the level the tuning asks for. Everything is linear in that gain.
    // In a small room, where the bass differs from one place to the next
    // (room modes), the microphone is moved through the five measurement
    // positions and the energies are averaged; in a large one it stays at
    // FOH, the position the system is balanced for.
    let points = crate::rig::tuning_points(&scene.venue);
    let points = if stage.modal.is_some() {
        &points[..]
    } else {
        &points[..1]
    };
    if let Some(measured) = measured_sub_level(&stage, points)? {
        let trim_db = (scene.rig.tuning.sub_level_db - measured).clamp(-12.0, 12.0);
        let g = 10f64.powf(trim_db / 20.0);
        stage.rig.subs.iter_mut().for_each(|u| u.gain *= g);
        stage.rig.sub_gain_db += trim_db;
        stage.rig.sub_trim_db = trim_db;
        let subs = stage.clusters.len() - 1;
        stage.clusters[subs].balloon.scale(g * g);
        stage.modal = build_modal_plan(scene, &stage.room, &stage.rig, &stage.atm, &stage.third);
    }
    Ok(stage)
}

/// Seed of the rays of the tuning measurement: the tuned system does not
/// depend on the seed of the scene.
const TUNING_SEED: u64 = 0x7E57_F0E1;

/// Mean `|H(f)|²` of `h` over the third-octave band around `fc`, inside the
/// analysis window of that band (see [`analysis_window`]) that opens at
/// sample `i0`.
fn windowed_band_energy(
    h: &[f64],
    fs: f64,
    i0: usize,
    fc: f64,
    planner: &mut RealFftPlanner<f64>,
) -> f64 {
    let end = (i0 + (analysis_window(fc) * fs).round() as usize).min(h.len());
    let n = 2 * end.max(512).next_power_of_two();
    let fft = planner.plan_fft_forward(n);
    let mut x = fft.make_input_vec();
    x[..end].copy_from_slice(&h[..end]);
    let mut y = fft.make_output_vec();
    fft.process(&mut x, &mut y)
        .expect("fft sizes are consistent");
    let df = fs / n as f64;
    let k0 = ((fc * 2f64.powf(-1.0 / 6.0) / df).ceil() as usize).max(1);
    let k1 = ((fc * 2f64.powf(1.0 / 6.0) / df).floor() as usize).min(y.len() - 1);
    if k1 < k0 {
        return 0.0;
    }
    y[k0..=k1].iter().map(|v| v.norm_sqr()).sum::<f64>() / (k1 - k0 + 1) as f64
}

/// Expected mean `|H(f)|²` at `f` of the late reverberation of `clusters`
/// up to the time `t_end` at an omnidirectional microphone: what
/// [`late::synthesize`] realises as noise, without the noise (the same
/// interpolation between the octave bands, air absorption and weight).
/// `gain2` is the energy gain of a cluster from its programme-channel gains.
fn late_energy(
    rs: &RigStage,
    gs: &GeoStage,
    weight: &dyn Fn(f64) -> f64,
    clusters: std::ops::Range<usize>,
    gain2: &dyn Fn([f64; 2]) -> f64,
    f: f64,
    t_end: f64,
) -> f64 {
    let centers = &rs.oct.centers;
    let nb = centers.len();
    // Position between the bands; beyond either end lies a silent band.
    let x = (f / centers[0]).log2();
    let (below, above, w) = if x < 0.0 {
        (None, Some(0), (1.0 + x).max(0.0))
    } else {
        let i = (x.floor() as usize).min(nb - 1);
        (Some(i), (i + 1 < nb).then_some(i + 1), x - i as f64)
    };
    let air = rs.atm.energy_attenuation_per_m(f) * rs.c;
    let bins = (t_end / BIN_DT).round().max(0.0) as usize;
    let mut total = 0.0;
    for s in clusters {
        let env = &gs.envelopes[s];
        let g = gain2(rs.clusters[s].mix);
        for i in 0..bins.min(env[0].len()) {
            let a = below.map_or(0.0, |b| env[b][i] * (1.0 - w));
            let b = above.map_or(0.0, |b| env[b][i] * w);
            total += g * (a + b) * (-air * (i as f64 + 0.5) * BIN_DT).exp();
        }
    }
    total * weight(f).powi(2) * rumble_filter(rs).power(f, rs.fs)
}

/// Level of the subwoofers (40–63 Hz) against the rest of the system
/// (250 Hz–2 kHz) at `points` (energies averaged), dB, as a
/// transfer-function measurement of the rendered room shows it: an
/// omnidirectional microphone at ear height, third-octave bands, each
/// inside its analysis window.
///
/// The subwoofers are measured with the same signal in both programme
/// channels (bass is mono). The rest of the system is measured one channel
/// after the other and the two are added in power: exactly on the centre
/// line of a symmetric room the left and the right hang would add in phase
/// up to the highest frequencies, which no listener a step to the side
/// ever hears.
///
/// The reflections come from the same image sources and the same
/// ray-traced envelopes as every rendering; the reverberation enters with
/// its expected energy, so the result does not depend on a noise
/// realisation. `None`: one of the two is silent.
fn measured_sub_level(rs: &RigStage, points: &[Vec3]) -> Result<Option<f64>, SceneError> {
    let model = ReceiverModel::new(ReceiverKind::Omni, &rs.third, rs.c);
    let diffuse = model.diffuse();
    const OFF: f64 = -200.0;
    let base = Mix {
        calibrate_at_foh: false,
        master_db: 0.0,
        ..Mix::default()
    };
    let na = rs.rig.arrays.len();
    let mut planner = RealFftPlanner::<f64>::new();
    let bands = |lo: f64, hi: f64| -> Vec<f64> {
        rs.third
            .centers
            .iter()
            .copied()
            .filter(|f| (lo..=hi).contains(f))
            .collect()
    };
    let top_bands = bands(240.0, 2100.0);
    let sub_bands = bands(38.0, 66.0);
    let in_power = |m: [f64; 2]| m[0] * m[0] + m[1] * m[1];
    let in_phase = |m: [f64; 2]| (m[0] + m[1]).powi(2);
    let (mut e_top, mut e_sub) = (0.0, 0.0);
    for &position in points {
        let gs = build_geo_stage_with(rs, position, TUNING_SEED, 0, 4)?;
        let listener = Listener {
            position,
            yaw_deg: 0.0,
            receiver: ReceiverKind::Omni,
        };
        // The deterministic part of the response of each programme channel.
        let deterministic = |mix: Mix| -> ([Vec<f64>; 2], f64) {
            let (mut h, t0, _, _) =
                synthesize_parts(rs, &gs, &listener, &mix, 0, &model, &diffuse, false);
            (
                [std::mem::take(&mut h[0][0]), std::mem::take(&mut h[1][0])],
                t0,
            )
        };
        let (top, t0) = deterministic(Mix {
            subs_db: OFF,
            ..base.clone()
        });
        let (sub, _) = deterministic(Mix {
            tops_db: OFF,
            ..base.clone()
        });
        let sub: Vec<f64> = sub[0].iter().zip(&sub[1]).map(|(a, b)| a + b).collect();
        let i0 = ((gs.t_first - t0) * rs.fs).round().max(0.0) as usize;
        let weight = late_weight(rs, position);
        for &fc in &top_bands {
            let window = gs.t_first + analysis_window(fc);
            e_top += windowed_band_energy(&top[0], rs.fs, i0, fc, &mut planner)
                + windowed_band_energy(&top[1], rs.fs, i0, fc, &mut planner)
                + late_energy(rs, &gs, &weight, 0..na, &in_power, fc, window);
        }
        for &fc in &sub_bands {
            let window = gs.t_first + analysis_window(fc);
            e_sub += windowed_band_energy(&sub, rs.fs, i0, fc, &mut planner)
                + late_energy(rs, &gs, &weight, na..na + 1, &in_phase, fc, window);
        }
    }
    let e_top = e_top / top_bands.len().max(1) as f64;
    let e_sub = e_sub / sub_bands.len().max(1) as f64;
    if !(e_top > 0.0 && e_sub > 0.0) {
        return Ok(None);
    }
    Ok(Some(10.0 * (e_sub / e_top).log10()))
}

/// The measurement the tuning trims the subwoofers by, taken on finished
/// renderings:
/// level of the subwoofers (40–63 Hz, both programme channels driven)
/// against the rest of the system (250 Hz–2 kHz, the two channels added in
/// power), dB, at the mixing position — or, in a room with a wave-based
/// low band, averaged over the five measurement positions. Here the
/// reverberation is noise, not its expected energy: `renderings` of them
/// with different seeds are averaged (in a reverberant hall the bass of a
/// single one is known to ±0.7 dB only, its window holding few independent
/// values). For validation and tests.
pub fn rendered_sub_level_db(scene: &Scene, fs: f64, renderings: usize) -> Result<f64, SceneError> {
    let mut sim = Simulator::new(fs);
    let mut at = scene.clone();
    at.listener.receiver = ReceiverKind::Omni;
    at.listener.yaw_deg = 0.0;
    at.mix = Mix::default();
    let points = crate::rig::tuning_points(&scene.venue);
    let mut used = 1;
    let (mut e_top, mut e_sub) = (0.0, 0.0);
    let mut planner = RealFftPlanner::<f64>::new();
    let third = BandSet::third_octaves(fs);
    let bands = |lo: f64, hi: f64| -> Vec<f64> {
        third
            .centers
            .iter()
            .copied()
            .filter(|f| (lo..=hi).contains(f))
            .collect()
    };
    let (top_bands, sub_bands) = (bands(240.0, 2100.0), bands(38.0, 66.0));
    let mut p = 0;
    while p < used {
        at.listener.position = points[p];
        for k in 0..renderings.max(1) {
            at.seed = scene.seed.wrapping_add(k as u64);
            let ir = sim.simulate_layout(&at, InputLayout::StereoSub, OutputLayout::Mono)?;
            if p == 0 && ir.info.wave_bass_hz.is_some() {
                used = points.len();
            }
            let i0 = ((ir.info.direct_arrival_s - ir.info.t0_s) * fs)
                .round()
                .max(0.0) as usize;
            let h: Vec<Vec<f64>> = (0..3)
                .map(|i| ir.h[i][0].iter().map(|v| *v as f64).collect())
                .collect();
            for &fc in &top_bands {
                e_top += windowed_band_energy(&h[0], fs, i0, fc, &mut planner)
                    + windowed_band_energy(&h[1], fs, i0, fc, &mut planner);
            }
            for &fc in &sub_bands {
                e_sub += windowed_band_energy(&h[2], fs, i0, fc, &mut planner);
            }
        }
        p += 1;
    }
    let e_top = e_top / top_bands.len().max(1) as f64;
    let e_sub = e_sub / sub_bands.len().max(1) as f64;
    ensure!(
        e_top > 0.0 && e_sub > 0.0,
        "the subwoofers or the rest of the system are silent"
    );
    Ok(10.0 * (e_sub / e_top).log10())
}

/// The rig of a scene as it plays: placed, designed and tuned
/// ([`resolve_rig`]), with the level of the subwoofers trimmed to what a
/// measurement of the rendered room at FOH shows (`sub_trim_db`).
pub fn tuned_rig(scene: &Scene, fs: f64) -> Result<ResolvedRig, SceneError> {
    scene.validate()?;
    Ok(build_rig_stage(scene, fs, 0)?.rig)
}

/// Moving average with a window that grows with time (±max(4 ms, 4 %)).
fn smooth(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    let mut pre = vec![0.0; n + 1];
    for i in 0..n {
        pre[i + 1] = pre[i] + x[i];
    }
    (0..n)
        .map(|i| {
            let h = ((0.04 * i as f64) as usize).max(4);
            let lo = i.saturating_sub(h);
            let hi = (i + h + 1).min(n);
            (pre[hi] - pre[lo]) / (hi - lo) as f64
        })
        .collect()
}

fn build_geo_stage(
    rs: &RigStage,
    listener: Vec3,
    seed: u64,
    key: u64,
) -> Result<GeoStage, SceneError> {
    build_geo_stage_with(rs, listener, seed, key, 1)
}

/// [`build_geo_stage`] with `1 / ray_divisor` of the rays (for the energy
/// inside a measurement window, which needs far fewer rays than a decay
/// that is followed down to −90 dB).
fn build_geo_stage_with(
    rs: &RigStage,
    listener: Vec3,
    seed: u64,
    key: u64,
    ray_divisor: usize,
) -> Result<GeoStage, SceneError> {
    ensure!(
        rs.room.contains(listener, 0.3),
        "listener must be inside the room"
    );
    let c = rs.c;
    let rig = &rs.rig;
    let set = &rs.settings;
    let tops = &rs.tops;
    let na = rig.arrays.len();
    let sub_cluster = na;
    let arrival = |e: &Element| (listener - e.pos).norm() / c + e.delay;
    let sub_arrival = |s: &crate::rig::SubUnit| (listener - s.pos).norm() / c + s.delay;
    let t_first = tops
        .iter()
        .map(|(_, e)| arrival(e))
        .chain(rig.subs.iter().map(sub_arrival))
        .fold(f64::INFINITY, f64::min);
    // Quality limits the reflections. Direct paths must survive, including
    // a delayed sub at the opposite end of a wide array.
    let latest_direct = tops
        .iter()
        .map(|(_, e)| arrival(e))
        .chain(rig.subs.iter().map(sub_arrival))
        .fold(t_first, f64::max);
    let early_end = (t_first + rs.early_len).max(latest_direct + 0.05);
    let max_time = (t_first + set.max_ir_seconds).max(early_end + 0.5);

    // ---- image sources ----------------------------------------------------
    let t = Instant::now();
    let (ord_t, ord_s) = if rs.room.is_box() {
        (set.ism_order, set.sub_ism_order)
    } else {
        // The general (convex) algorithm grows faster with the order.
        let o = set.ism_order.min(4);
        (o, set.sub_ism_order.min(o.max(3)))
    };
    let mut tops_paths = Vec::new();
    let mut sub_paths = Vec::new();
    let top_pos: Vec<Vec3> = tops.iter().map(|(_, e)| e.pos).collect();
    let sub_pos: Vec<Vec3> = rig.subs.iter().map(|s| s.pos).collect();
    let min_top_delay = tops
        .iter()
        .map(|(_, e)| e.delay)
        .fold(f64::INFINITY, f64::min);
    let min_sub_delay = rig
        .subs
        .iter()
        .map(|s| s.delay)
        .fold(f64::INFINITY, f64::min);
    ism::trace(
        &rs.room,
        &top_pos,
        listener,
        ord_t,
        (early_end - min_top_delay) * c,
        &mut tops_paths,
    );
    tops_paths.retain(|p| p.dist / c + tops[p.source as usize].1.delay <= early_end);
    ism::trace(
        &rs.room,
        &sub_pos,
        listener,
        ord_s,
        (early_end - min_sub_delay) * c,
        &mut sub_paths,
    );
    sub_paths.retain(|p| p.dist / c + rig.subs[p.source as usize].delay <= early_end);
    let t_ism = ms(t);

    // ---- coherent image-source energy (order ≥ 1) per octave band ---------
    let nb = rs.oct.len();
    let bins = (max_time / BIN_DT).ceil() as usize + 2;
    let mut ism_e: Vec<Histogram> = (0..=na).map(|_| Histogram::new(nb, bins, BIN_DT)).collect();
    {
        // The elements of one array radiate coherently: one group per
        // (cluster, image).
        let mut groups: HashMap<(usize, u32), Vec<usize>> = HashMap::new();
        for (i, p) in tops_paths.iter().enumerate() {
            if p.order > 0 {
                groups
                    .entry((tops[p.source as usize].0, p.image))
                    .or_default()
                    .push(i);
            }
        }
        for (i, p) in sub_paths.iter().enumerate() {
            if p.order > 0 {
                groups.entry((sub_cluster, p.image)).or_default().push(i);
            }
        }
        let mut keys: Vec<_> = groups.keys().copied().collect();
        keys.sort_unstable();
        for key in keys {
            let idx = &groups[&key];
            let cluster = key.0;
            let is_sub = cluster == sub_cluster;
            let paths = if is_sub { &sub_paths } else { &tops_paths };
            let mut wsum = 0.0;
            let mut tsum = 0.0;
            let delays: Vec<f64> = idx
                .iter()
                .map(|&i| {
                    let p = &paths[i];
                    let d = if is_sub {
                        rig.subs[p.source as usize].delay
                    } else {
                        tops[p.source as usize].1.delay
                    };
                    let tau = p.dist / c + d;
                    let w = 1.0 / (p.dist * p.dist);
                    wsum += w;
                    tsum += w * tau;
                    tau
                })
                .collect();
            let tbar = tsum / wsum;
            let bin = (tbar / BIN_DT) as usize;
            if bin >= bins {
                continue;
            }
            let band_limit = if is_sub { 4.min(nb) } else { nb };
            for b in 0..band_limit {
                let mut e = 0.0;
                for s in 0..NS {
                    let f = rs.oct_samples[b][s];
                    let w = 2.0 * PI * f;
                    let mut acc = Complex64::new(0.0, 0.0);
                    for (j, &i) in idx.iter().enumerate() {
                        let p = &paths[i];
                        let mut a = 1.0 / p.dist;
                        for h in 0..p.n_hits as usize {
                            a *= rs.refl_oct[p.hits[h] as usize][b][s];
                        }
                        if is_sub {
                            a *= rig.subs[p.source as usize].gain * rs.sub_mag_oct[b][s];
                        } else {
                            let el = &tops[p.source as usize].1;
                            a *= el.gain
                                * el.directivity(p.emit, f, c)
                                * rs.top_mag_oct[el.eq][b][s];
                        }
                        acc += Complex64::from_polar(a, -w * delays[j]);
                    }
                    e += acc.norm_sqr();
                }
                ism_e[cluster].band_mut(b)[bin] += e / NS as f64;
            }
        }
    }

    // ---- ray tracing (clusters in parallel) -----------------------------------
    let t = Instant::now();
    let params = |i: usize| TraceParams {
        n_rays: (rs.clusters[i].rays / ray_divisor.max(1)).max(300),
        max_time,
        bin_dt: BIN_DT,
        c,
        seed: seed ^ (0xA5A5_0000 + i as u64),
        active_bands: rs.clusters[i].active_bands,
    };
    let nc = rs.clusters.len();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut hists: Vec<Option<Histogram>> = (0..nc).map(|_| None).collect();
    let traced: Vec<(usize, Histogram)> = crate::par::scope(|sc| {
        let handles: Vec<_> = (0..threads().min(nc))
            .map(|_| {
                let next = &next;
                let params = &params;
                sc.spawn(move || {
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= nc {
                            break;
                        }
                        let cl = &rs.clusters[i];
                        out.push((
                            i,
                            raytrace::trace(
                                &rs.room,
                                &rs.oct_mats,
                                cl.centroid,
                                &cl.balloon,
                                listener,
                                &params(i),
                            ),
                        ));
                    }
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("ray-tracing thread"))
            .collect()
    });
    for (i, mut h) in traced {
        // Where too few rays carry the energy, continue the decay
        // exponentially (see `Histogram::extrapolate_tail`).
        h.extrapolate_tail(MIN_RAY_CONTRIBUTIONS);
        hists[i] = Some(h);
    }
    let mut hists: Vec<Histogram> = hists
        .into_iter()
        .map(|h| h.expect("every cluster traced"))
        .collect();
    let rays = (0..nc).map(|i| params(i).n_rays).sum();
    // Shift by the electronic delay of each cluster.
    for (cl, h) in rs.clusters.iter().zip(hists.iter_mut()) {
        let shift = (cl.delay / BIN_DT).round() as usize;
        if shift > 0 {
            for b in 0..h.bands {
                let v = h.band_mut(b);
                let s = shift.min(v.len());
                v.rotate_right(s);
                v[..s].fill(0.0);
            }
        }
    }
    let t_rt = ms(t);

    // ---- residual envelopes --------------------------------------------------
    let first_bin = (t_first / BIN_DT) as usize;
    let envelopes: Vec<Vec<Vec<f64>>> = (0..nc)
        .map(|cl| {
            (0..nb)
                .map(|b| {
                    let rt = smooth(hists[cl].band(b));
                    let im = smooth(ism_e[cl].band(b));
                    rt.iter()
                        .zip(&im)
                        .enumerate()
                        .map(
                            |(i, (r, m))| {
                                if i < first_bin {
                                    0.0
                                } else {
                                    (r - m).max(0.0)
                                }
                            },
                        )
                        .collect()
                })
                .collect()
        })
        .collect();

    // End of the response: −90 dB re the strongest envelope value (with air).
    let bands_used: Vec<usize> = (0..nb)
        .filter(|&b| (100.0..=5000.0).contains(&rs.oct.centers[b]))
        .collect();
    let air: Vec<f64> = rs
        .oct
        .centers
        .iter()
        .map(|&f| rs.atm.energy_attenuation_per_m(f))
        .collect();
    let with_air = |b: usize, i: usize, v: f64| v * (-air[b] * c * (i as f64 + 0.5) * BIN_DT).exp();
    let mut peak = 0.0f64;
    for env in &envelopes {
        for &b in &bands_used {
            for (i, v) in env[b].iter().enumerate() {
                peak = peak.max(with_air(b, i, *v));
            }
        }
    }
    let mut last = 0usize;
    for env in &envelopes {
        for &b in &bands_used {
            if let Some((i, _)) = env[b]
                .iter()
                .enumerate()
                .rev()
                .find(|(i, v)| with_air(b, *i, **v) > peak * 1e-9)
            {
                last = last.max(i);
            }
        }
    }
    let mut late_end = (last as f64 * BIN_DT + 0.05).max(early_end + 0.05);
    if let Some(plan) = &rs.modal {
        // Leave room for the decay of the room modes (−50 dB).
        late_end = late_end.max(t_first + 0.83 * plan.t60);
    }
    let late_end = late_end.min(max_time);

    // ---- wave-based low band ---------------------------------------------------
    let t = Instant::now();
    let modal = rs.modal.as_ref().map(|plan| {
        let fs = rs.fs;
        // Twice the length that is played. The spectrum is evaluated on a
        // damped contour and ends in a taper, whose (even) kernel puts a
        // weak echo of the direct sound before time zero; in the periodic
        // buffer that lands at the end, where undoing the damping amplifies
        // it by up to 80 dB. With the response in the first half, what ends
        // up inside it comes from more than a buffer half away and is
        // amplified by 40 dB at most: below −120 dB. (With a margin of
        // 0.35 s, as up to 0.4.2, it could reach −40 dB at the end of a
        // response that happened to fill its buffer.)
        let n_fft = ((2.0 * (late_end + 0.35) * fs).ceil() as usize).next_power_of_two();
        let sigma = (1e4f64).ln() * fs / n_fft as f64;
        let bins = (((plan.f_max * n_fft as f64 / fs).ceil() as usize) + 1).min(n_fft / 2);
        let classes: Vec<SourceClass> = plan
            .classes
            .iter()
            .map(|cl| {
                let factor = (0..bins)
                    .map(|k| {
                        let p = bin_frequency(k, n_fft, fs, sigma);
                        let z = (p / fs).exp();
                        let f = p.im / (2.0 * PI);
                        let mut v = (-p * cl.delay).exp();
                        if cl.dipole {
                            v *= c / p;
                        }
                        match cl.eq {
                            Some(q) => v * rig.top_filter.response_z(z) * rig.eq_gain(q, f),
                            None => v * rig.sub_filter.response_z(z),
                        }
                    })
                    .collect();
                SourceClass {
                    weights: cl.weights.clone(),
                    factor,
                    mix: cl.mix,
                }
            })
            .collect();
        let (tops, subs): (Vec<_>, Vec<_>) = classes
            .into_iter()
            .zip(&plan.classes)
            .partition(|(_, cl)| cl.eq.is_some());
        let field = |part: Vec<(SourceClass, &ClassPlan)>| {
            let part: Vec<SourceClass> = part.into_iter().map(|(c, _)| c).collect();
            modal::field(
                &plan.room,
                &part,
                listener,
                fs,
                n_fft,
                bins,
                sigma,
                threads(),
            )
        };
        ModalGeo {
            fields: [field(tops), field(subs)],
            n_fft,
            bins,
            sigma,
        }
    });
    let t_modal = ms(t);

    Ok(GeoStage {
        key,
        tops_paths,
        sub_paths,
        t_first,
        early_end,
        late_end,
        envelopes,
        rays,
        modal,
        t_ism,
        t_rt,
        t_modal,
    })
}

type Ir4 = [[Vec<f64>; 2]; 2];

/// Sources that share the early-synthesis buffers: the arrays with the same
/// gains from the left and right programme channels, or the subwoofers.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Group {
    Tops([f64; 2]),
    Subs,
}

/// Early + late (+ modal) synthesis. Returns `(h, t0, early_ms, late_ms)`.
fn synthesize(
    rs: &RigStage,
    gs: &GeoStage,
    listener: &Listener,
    mix: &Mix,
    seed: u64,
    receiver: &ReceiverModel,
    diffuse: &Diffuse,
) -> (Ir4, f64, f64, f64) {
    synthesize_parts(rs, gs, listener, mix, seed, receiver, diffuse, true)
}

/// Amplitude weight of the late reverberation per frequency at `position`.
///
/// Around the transition to the wave-based band the early (coherent) part
/// is cross-faded in amplitude, `w + (1 − w) = 1`. The reverberant tails of
/// the two solutions are uncorrelated, so the noise tail is weighted for
/// constant power instead: `g² + (1 − w)² = 1`.
///
/// Close to a reflecting surface a reverberant field is not uniform:
/// incident and reflected waves are in phase at the surface, and at the
/// distance `h` the mean-square pressure of a diffuse field is
/// `1 + R·sin(2kh)/(2kh)` times its value far away (Waterhouse 1955; `R`:
/// energy reflectance). For ears 1.6 m above the floor that is +1.8 dB at
/// 31.5 Hz and nothing to speak of above 100 Hz.
fn late_weight(rs: &RigStage, position: Vec3) -> impl Fn(f64) -> f64 + '_ {
    let k_lo = rs.modal.as_ref().map(|p| p.k_t).unwrap_or(0);
    let down = Vec3::new(0.0, 0.0, -1.0);
    let (drop, face) = rs.room.hit(position, down);
    let below = &rs.room.materials[rs.room.material_on(face, position + down * drop)];
    let h_floor = (drop * rs.room.normal(face).z.abs()).max(0.05);
    let (c, fs) = (rs.c, rs.fs);
    move |f: f64| {
        let x = 4.0 * PI * f / c * h_floor;
        let boundary = (1.0 + (1.0 - below.alpha(f)) * x.sin() / x)
            .max(0.25)
            .sqrt();
        if k_lo == 0 {
            return boundary;
        }
        let w = rs.bank.upper_weight(k_lo, f, fs);
        (w * (2.0 - w)).max(0.0).sqrt() * boundary
    }
}

/// High-pass for the late reverberation. Its noise is shaped in frequency
/// bins of `fs / 2048` (23 Hz at 48 kHz), so the lowest band spills below
/// the range of the loudspeakers, down to 0 Hz. Nothing plays there: what
/// the low cut of the subwoofers lets through is kept (fourth order, 0.7 of
/// its frequency: −0.3 dB at the cut-off itself, −12 dB half an octave
/// further down).
fn rumble_filter(rs: &RigStage) -> crate::iir::Cascade {
    crate::iir::butter_highpass(rs.fs, 0.7 * rs.rig.sub_low_cut_hz, 4)
}

/// [`synthesize`], with or without the late reverberation (a noise process;
/// what is left without it is the deterministic part of the response).
#[allow(clippy::too_many_arguments)]
fn synthesize_parts(
    rs: &RigStage,
    gs: &GeoStage,
    listener: &Listener,
    mix: &Mix,
    seed: u64,
    receiver: &ReceiverModel,
    diffuse: &Diffuse,
    with_late: bool,
) -> (Ir4, f64, f64, f64) {
    let fs = rs.fs;
    let c = rs.c;
    let rig = &rs.rig;
    let frame = Frame::from_yaw(listener.yaw_deg);
    let t0 = if mix.keep_propagation_delay {
        0.0
    } else {
        (gs.t_first - PRE).max(0.0)
    };
    let early_len_s = gs.early_end + PAD_END - t0;
    let total = ((gs.late_end - t0).max(early_len_s) * fs).ceil() as usize;
    let tb = t0 - PAD;
    let le = ((gs.early_end + PAD_END - tb) * fs).ceil() as usize;
    let g_direct = 10f64.powf(mix.direct_db / 20.0);
    let g_refl = 10f64.powf(mix.reflections_db / 20.0);
    let g_late = 10f64.powf(mix.late_db / 20.0);
    let g_tops = Mix::bus_gain(mix.tops_db);
    let g_subs = Mix::bus_gain(mix.subs_db);
    // Third-octave bands below `k_lo` belong to the wave-based solver.
    let k_lo = rs.modal.as_ref().map(|p| p.k_t).unwrap_or(0);

    // ---- early --------------------------------------------------------------
    let t = Instant::now();
    let tops = &rs.tops;
    let nb = rs.third.len();
    let mut groups: Vec<Group> = Vec::new();
    for a in &rig.arrays {
        if !groups.contains(&Group::Tops(a.mix)) {
            groups.push(Group::Tops(a.mix));
        }
    }
    groups.push(Group::Subs);
    let early_one = |group: Group| -> [Vec<f64>; 2] {
        let is_sub = group == Group::Subs;
        let (paths, nbt) = if is_sub {
            (&gs.sub_paths, rs.sub_bands)
        } else {
            (&gs.tops_paths, nb)
        };
        let mut bands: [Vec<Vec<f64>>; 2] = [vec![vec![0.0; le]; nbt], vec![vec![0.0; le]; nbt]];
        let mut used = vec![false; nbt];
        let mut amp = vec![0.0; nbt];
        let mut wanted = vec![0.0; nb];
        let mut sharp = vec![0.0; nb];
        let mut rg: [Vec<f64>; 2] = [vec![0.0; nb], vec![0.0; nb]];
        let mut rd: [Vec<f64>; 2] = [vec![0.0; nb], vec![0.0; nb]];
        let table = SincTable::global();
        for p in paths.iter() {
            let src = p.source as usize;
            let (gain, delay) = if is_sub {
                (rig.subs[src].gain, rig.subs[src].delay)
            } else {
                let (a, e) = &tops[src];
                if Group::Tops(rig.arrays[*a].mix) != group {
                    continue;
                }
                (e.gain, e.delay)
            };
            let tau = p.dist / c + delay;
            let g_comp =
                if p.order == 0 { g_direct } else { g_refl } * if is_sub { g_subs } else { g_tops };
            let mut any = false;
            for b in k_lo.min(nbt)..nbt {
                let f = rs.third.centers[b];
                let mut a = gain * g_comp / p.dist * rs.atm.amplitude_factor(f, p.dist);
                for h in 0..p.n_hits as usize {
                    a *= rs.refl_third[p.hits[h] as usize][b];
                }
                if !is_sub {
                    let el = &tops[src].1;
                    a *= rs.eq_third[el.eq][b];
                    // Band RMS of the directivity, with the sign at the centre.
                    let d0 = el.directivity(p.emit, f, c);
                    let d1 = el.directivity(p.emit, rs.third.lower[b] * 1.06, c);
                    let d2 = el.directivity(p.emit, rs.third.upper[b] / 1.06, c);
                    let rms = ((d0 * d0 + d1 * d1 + d2 * d2) / 3.0).sqrt();
                    a *= if d0 < 0.0 { -rms } else { rms };
                }
                amp[b] = a;
                any |= a.abs() > 1e-12;
            }
            if !any {
                continue;
            }
            receiver.response(&frame, p.arrive, &mut rg, &mut rd);
            for ch in 0..2 {
                if !is_sub {
                    // The amplitudes are meant at the band centres; the
                    // overlapping band filters would smooth them, so they
                    // are sharpened first. Below the wave-based band the
                    // curve is continued level (those bands are not played
                    // here, but they shape their neighbours).
                    let first = k_lo.min(nb - 1);
                    for b in 0..nb {
                        let bb = b.max(first);
                        wanted[b] = amp[bb] * rg[ch][bb];
                    }
                    for b in first..nb {
                        let row = &rs.sharpen[b * nb..(b + 1) * nb];
                        sharp[b] = row.iter().zip(&wanted).map(|(s, w)| s * w).sum();
                    }
                }
                for b in k_lo.min(nbt)..nbt {
                    let a = if is_sub { amp[b] * rg[ch][b] } else { sharp[b] };
                    if a == 0.0 {
                        continue;
                    }
                    used[b] = true;
                    table.splat(&mut bands[ch][b], (tau + rd[ch][b] - tb) * fs, a);
                }
            }
        }
        // The subwoofer bands are the lowest bands of the same bank; the
        // missing upper bands are simply empty.
        let filt = if is_sub {
            &rig.sub_filter
        } else {
            &rig.top_filter
        };
        bands.map(|mut b| {
            let mut u = used.clone();
            b.resize(nb, Vec::new());
            u.resize(nb, false);
            let mut out = Vec::new();
            rs.bank.synthesize(&mut b, &u, &mut out);
            if out.len() < le {
                out.resize(le, 0.0);
            }
            filt.process(&mut out);
            out
        })
    };
    // A frontal system has many groups: at most one per core at a time, so
    // that the band buffers of only a few groups exist at once.
    let workers = threads().min(groups.len()).max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut slots: Vec<Option<[Vec<f64>; 2]>> = (0..groups.len()).map(|_| None).collect();
    crate::par::scope(|sc| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let (early_one, next, groups) = (&early_one, &next, &groups);
                sc.spawn(move || {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= groups.len() {
                            break;
                        }
                        done.push((i, early_one(groups[i])));
                    }
                    done
                })
            })
            .collect();
        for h in handles {
            for (i, e) in h.join().expect("early thread") {
                slots[i] = Some(e);
            }
        }
    });
    let early: Vec<[Vec<f64>; 2]> = slots
        .into_iter()
        .map(|e| e.expect("every group synthesised"))
        .collect();
    let t_early = ms(t);

    // ---- late ----------------------------------------------------------------
    let t = Instant::now();
    let atm = rs.atm;
    let air_m = move |f: f64| atm.energy_attenuation_per_m(f);
    let mix_m: Vec<[f64; 2]> = rs
        .clusters
        .iter()
        .enumerate()
        .map(|(i, cl)| {
            // The last cluster is the subwoofers.
            let g = g_late
                * if i == rig.arrays.len() {
                    g_subs
                } else {
                    g_tops
                };
            [cl.mix[0] * g, cl.mix[1] * g]
        })
        .collect();
    let weight = late_weight(rs, listener.position);
    let mut h = if with_late {
        late::synthesize_with_sub(
            &LateInput {
                fs,
                len: total,
                t0,
                band_centers: &rs.oct.centers,
                envelopes: &gs.envelopes,
                bin_dt: BIN_DT,
                mix: &mix_m,
                air_m: &air_m,
                weight: Some(&weight),
                c,
                diffuse,
                seed: seed ^ 0x1A7E,
            },
            Some(rig.arrays.len()),
        )
    } else {
        let z = || vec![0.0; total];
        [[z(), z()], [z(), z()]]
    };
    if with_late {
        let rumble = rumble_filter(rs);
        for row in h.iter_mut() {
            for v in row.iter_mut() {
                rumble.process(v);
            }
        }
    }

    // ---- combine -------------------------------------------------------------
    let off = (PAD * fs).round() as usize;
    for (g, e) in groups.iter().zip(&early) {
        let m = match g {
            Group::Tops(mix) => *mix,
            Group::Subs => [0.5, 0.5],
        };
        for input in 0..2 {
            if m[input] == 0.0 {
                continue;
            }
            for ch in 0..2 {
                let dst = &mut h[input][ch];
                let n = dst.len().min(le.saturating_sub(off));
                for i in 0..n {
                    dst[i] += m[input] * e[ch][off + i];
                }
            }
        }
    }

    // ---- wave-based low band ---------------------------------------------------
    if let (Some(plan), Some(mg)) = (&rs.modal, &gs.modal) {
        // Per channel: pressure weight, weight of the pressure gradient
        // (displacement of the ear / microphone from the head centre) and of
        // the particle-velocity term (cardioid microphones).
        let (cp, grad, vel): ([f64; 2], [Vec3; 2], [Vec3; 2]) = match listener.receiver {
            ReceiverKind::Binaural {
                head_radius,
                ear_angle_deg,
                ..
            } => {
                // To first order in ka the pressure on a rigid sphere is
                // p + 1.5·a·(ê·∇p): the low-frequency ITD of Kuhn (1977).
                let (s, co) = ear_angle_deg.to_radians().sin_cos();
                let e0 = frame.fwd * co + frame.left * s;
                let e1 = frame.fwd * co - frame.left * s;
                (
                    [1.0, 1.0],
                    [e0 * (1.5 * head_radius), e1 * (1.5 * head_radius)],
                    [Vec3::ZERO; 2],
                )
            }
            ReceiverKind::Ortf { spacing, angle_deg } => {
                // Cardioid: ½ (p + (c/jω) ∂p/∂n) at the capsule position.
                let (s, co) = angle_deg.to_radians().sin_cos();
                let a0 = frame.fwd * co + frame.left * s;
                let a1 = frame.fwd * co - frame.left * s;
                (
                    [0.5, 0.5],
                    [frame.left * (spacing / 4.0), frame.left * (-spacing / 4.0)],
                    [a0 * 0.5, a1 * 0.5],
                )
            }
            ReceiverKind::Omni => ([1.0, 1.0], [Vec3::ZERO; 2], [Vec3::ZERO; 2]),
            ReceiverKind::Pair { left, right } => {
                // pattern·p at the capsule position + (1 − pattern)·(c/jω)·∂p/∂n.
                let mics = [left, right];
                (
                    mics.map(|m| m.gain * m.pattern),
                    mics.map(|m| m.position(&frame) * (m.gain * m.pattern)),
                    mics.map(|m| m.axis(&frame) * (m.gain * (1.0 - m.pattern))),
                )
            }
        };
        // The three mix gains cannot be separated in a modal solution: use
        // their mean (in dB).
        let g_modal = 10f64.powf((mix.direct_db + mix.reflections_db + mix.late_db) / 60.0);
        let (n, bins, sigma) = (mg.n_fft, mg.bins, mg.sigma);
        let taper_from = (bins as f64 * 0.9) as usize;
        let common: Vec<(Complex64, Complex64)> = (0..bins)
            .map(|k| {
                let p = bin_frequency(k, n, fs, sigma);
                let z = (p / fs).exp();
                let taper = if k >= taper_from {
                    let x = (k - taper_from) as f64 / (bins - taper_from).max(1) as f64;
                    0.5 + 0.5 * (PI * x).cos()
                } else {
                    1.0
                };
                (
                    rs.bank.lower_response_z(plan.k_t, z) * (p * t0).exp() * (taper * g_modal),
                    Complex64::new(c, 0.0) / p,
                )
            })
            .collect();
        let mut planner = RealFftPlanner::<f64>::new();
        let ifft = planner.plan_fft_inverse(n);
        let mut spec = ifft.make_input_vec();
        let mut time = ifft.make_output_vec();
        let mut scratch = ifft.make_scratch_vec();
        let scale = 1.0 / n as f64;
        let unwindow: Vec<f64> = (0..total.min(n))
            .map(|i| scale * (sigma * i as f64 / fs).exp())
            .collect();
        for input in 0..2 {
            let (xt, xs) = (&mg.fields[0].x[input], &mg.fields[1].x[input]);
            for ch in 0..2 {
                spec.iter_mut().for_each(|v| *v = Complex64::new(0.0, 0.0));
                let (g, v) = (grad[ch], vel[ch]);
                for k in 0..bins {
                    let x: [Complex64; 4] =
                        std::array::from_fn(|i| xt[i][k] * g_tops + xs[i][k] * g_subs);
                    let gp = x[1] * g.x + x[2] * g.y + x[3] * g.z;
                    let vp = (x[1] * v.x + x[2] * v.y + x[3] * v.z) * common[k].1;
                    spec[k] = (x[0] * cp[ch] + gp + vp) * common[k].0;
                }
                spec[0].im = 0.0;
                let _ = ifft.process_with_scratch(&mut spec, &mut time, &mut scratch);
                for (d, (y, w)) in h[input][ch].iter_mut().zip(time.iter().zip(&unwindow)) {
                    *d += y * w;
                }
            }
        }
    }
    let t_late = ms(t);
    (h, t0, t_early, t_late)
}

/// Pink-noise weighted energy (80 Hz – 12 kHz) summed over the 2×2 matrix.
fn loudness(h: &Ir4, fs: f64) -> f64 {
    let n = h[0][0].len().next_power_of_two().max(1024);
    let mut planner = RealFftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(n);
    let mut total = 0.0;
    for row in h.iter() {
        for v in row.iter() {
            let mut buf = vec![0.0; n];
            buf[..v.len()].copy_from_slice(v);
            let mut spec = fft.make_output_vec();
            fft.process(&mut buf, &mut spec).expect("fft");
            for (k, s) in spec.iter().enumerate() {
                let f = k as f64 * fs / n as f64;
                if (80.0..=12000.0).contains(&f) {
                    total += s.norm_sqr() / f * (fs / n as f64);
                }
            }
        }
    }
    total
}

/// Loudness of the dry reference (identity on the two direct paths).
fn reference_loudness() -> f64 {
    2.0 * (12000.0f64 / 80.0).ln()
}

/// Diagnostics as pretty JSON.
pub fn info_json(info: &SimInfo) -> String {
    serde_json::to_string_pretty(info).expect("info serialises")
}

/// Fast check that a scene can be simulated (validation, room and rig
/// placement) without running the simulation — and without the measurement
/// of the room the tuning makes, which no error depends on.
pub fn preflight(scene: &Scene, fs: f64) -> Result<(), SceneError> {
    scene.validate()?;
    let room = Room::from_venue(&scene.venue)?;
    crate::rig::place_rig(&scene.rig, &scene.venue, &room, fs, &scene.atmosphere)?;
    Ok(())
}

/// Mid-frequency reverberation time predicted by Eyring's formula including
/// air absorption (for reports).
pub fn eyring_t_mid(scene: &Scene) -> Result<f64, SceneError> {
    let room = Room::from_venue(&scene.venue)?;
    let atm = scene.atmosphere;
    Ok(0.5 * (room.eyring_time(&atm, 500.0) + room.eyring_time(&atm, 1000.0)))
}

/// The receiver kinds offered to users, by CLI name.
pub fn receiver_by_name(name: &str) -> Option<ReceiverKind> {
    match name {
        "binaural" | "headphones" => Some(ReceiverKind::binaural()),
        "stereo" | "ortf" | "speakers" => Some(ReceiverKind::ortf()),
        "omni" | "mono" => Some(ReceiverKind::Omni),
        "xy" => Some(ReceiverKind::xy()),
        "ab" => Some(ReceiverKind::ab()),
        "blumlein" => Some(ReceiverKind::blumlein()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_sub_direct_path_survives_the_draft_window() {
        let mut s = crate::presets::preset("club").unwrap();
        s.quality = crate::Quality::Draft;
        let mut rs = build_rig_stage(&s, 48000., 0).unwrap();
        let pos = s.listener.position;
        let last = rs.rig.subs.len() - 1;
        assert!(last > 0);
        for delay in [0., 0.16] {
            rs.rig.subs[last].delay = delay;
            let gs = build_geo_stage(&rs, pos, s.seed, 0).unwrap();
            for i in 0..=last {
                assert!(gs
                    .sub_paths
                    .iter()
                    .any(|p| p.source as usize == i && p.order == 0));
            }
        }
    }
}
