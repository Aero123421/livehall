//! The PA system: flown arrays (main hangs, side hangs, 270° hangs, delay
//! towers), front fills, ground-stacked and flown subwoofer arrays, the
//! crossover, array processing and the automatic system tuning.
//!
//! Nothing about the array behaviour (near-field cylindrical spreading, lobing,
//! cardioid rejection, end-fire steering, power alley, …) is hard-coded: each
//! cabinet and each subwoofer is an individual source and the behaviour
//! emerges from the coherent sum of their contributions.
//!
//! The automatic tuning follows what a system engineer does on site:
//! splay angles for even coverage of the audience profile (floor and raked
//! stands), optional array processing per amplifier circuit, time alignment
//! and phase alignment of subs and tops at front of house, a house-curve EQ
//! from several measurement positions, tonal matching of side hangs built
//! from other cabinets, and for front fills and delay towers the delay, level
//! and EQ in their own zone.

use crate::air::Atmosphere;
use crate::bands::{interp_logf, BandSet};
use crate::cabinet::cabinet_or_name;
pub use crate::cabinet::{CabinetKind, CabinetModel};
use crate::error::{ensure, SceneError};
use crate::geometry::{Room, Venue};
use crate::iir::{butter_highpass, butter_lowpass, lr4_highpass, lr4_lowpass, Cascade};
use crate::math::{sinc, smoothstep, Complex64, Vec3};
use crate::processing::{self, ArrayProcessing};
use crate::raytrace::{self, Balloon, OctaveMaterials, TraceParams};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

fn default_step() -> f64 {
    0.5
}

fn default_max_splay() -> f64 {
    10.0
}

fn default_haas() -> f64 {
    10.0
}

fn two() -> usize {
    2
}

/// How the inter-element angles of a hang are chosen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Splay {
    /// Designed automatically for even level over the audience profile
    /// (splay ∝ 1 / throw distance), quantised to the rigging steps and
    /// limited by what the cabinets allow.
    Auto {
        #[serde(default = "default_step")]
        step_deg: f64,
        #[serde(default = "default_max_splay")]
        max_deg: f64,
    },
    /// Explicit rigging: tilt of the top element (negative = down) and the
    /// angles between consecutive elements.
    Manual {
        top_tilt_deg: f64,
        splays_deg: Vec<f64>,
    },
}

impl Splay {
    /// Automatic design with the usual rigging steps.
    pub fn auto() -> Splay {
        Splay::Auto {
            step_deg: default_step(),
            max_deg: default_max_splay(),
        }
    }
}

/// The lower part of a hang built from another cabinet model, typically a
/// wider one for the listeners close to the stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DownfillSpec {
    pub cabinets: usize,
    #[serde(deserialize_with = "cabinet_or_name")]
    pub cabinet: CabinetModel,
}

/// The main hangs.
///
/// `hangs = 2` (the default) is the classic left/right pair at `±x`.
/// `hangs = 1` is a single centre cluster playing the mono sum. With three
/// or more, the hangs are spread evenly from `−x` to `+x` as a frontal
/// system: the left and right programme channels are placed at the outer
/// hangs and panned over the inner ones (constant power), so that every
/// listener hears the stereo image from the direction of the stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineArraySpec {
    pub cabinets: usize,
    #[serde(default, deserialize_with = "cabinet_or_name")]
    pub cabinet: CabinetModel,
    /// Distance of the outer hangs from the centre line.
    pub x: f64,
    /// `y` of the front face of the hang.
    pub y: f64,
    /// Height of the top rigging point (front-top corner of the first element).
    pub trim_height: f64,
    /// Horizontal toe-in towards the centre line, degrees.
    #[serde(default)]
    pub toe_in_deg: f64,
    pub splay: Splay,
    /// Number of hangs (1…9).
    #[serde(default = "two", skip_serializing_if = "crate::strict::two")]
    pub hangs: usize,
    /// Cabinets of another model below the main ones.
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub downfill: Option<DownfillSpec>,
}

/// A pair of side hangs ("out-fills"), mirrored, aimed away from the centre
/// line to cover the sides of a wide audience and the stands. The left side
/// hang plays the left channel, the right one the right channel.
///
/// The same description serves for the second pair further round the stage
/// ([`Rig::far_side`], the "270°" hangs of an arena), which also covers the
/// seats beside the stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SideHangSpec {
    pub cabinets: usize,
    #[serde(default, deserialize_with = "cabinet_or_name")]
    pub cabinet: CabinetModel,
    /// Distance from the centre line (hangs at ±x).
    pub x: f64,
    pub y: f64,
    pub trim_height: f64,
    /// Horizontal angle away from the centre line, degrees.
    pub outward_deg: f64,
    pub splay: Splay,
    /// Level of the side hangs relative to the main hangs, dB.
    #[serde(default)]
    pub gain_db: f64,
}

fn fill_cabinet() -> CabinetModel {
    CabinetModel::named("fill-8").expect("catalogue has fill-8")
}

/// A row of small loudspeakers along the front edge of the stage for the
/// first rows, which the main hangs pass over. Delay, level and EQ are set
/// automatically in the zone a few metres in front of the row: the fills
/// arrive there together with the main hangs and are as loud, 4 m in front
/// of the row and on average along it, as the main hangs are at the mixing
/// position — measured as a system is levelled on site, with the same
/// signal in both channels, the powers of the main hangs added.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrontFillSpec {
    /// Number of loudspeakers, spread evenly over `span`.
    pub count: usize,
    #[serde(default = "fill_cabinet", deserialize_with = "cabinet_or_name")]
    pub cabinet: CabinetModel,
    /// `y` of the row.
    pub y: f64,
    /// Width of the row, metres.
    pub span: f64,
    /// Height of the loudspeakers above the floor.
    pub height: f64,
    /// Vertical aim, degrees (negative = down).
    #[serde(default)]
    pub tilt_deg: f64,
    /// Trim of the automatic level, dB.
    #[serde(default)]
    pub gain_db: f64,
    /// The left half plays the left channel and the right half the right
    /// channel (needs an even count); otherwise all play the mono sum.
    #[serde(default, skip_serializing_if = "crate::strict::is_false")]
    pub stereo: bool,
}

/// Delay towers: a mirrored pair at `±x` (left tower plays the left channel,
/// right tower the right channel) or, with `x = 0`, a single tower on the
/// centre line playing the mono sum. Delay, level and EQ are set
/// automatically; `gain_db` trims the automatic level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DelayTowerSpec {
    pub cabinets: usize,
    #[serde(default, deserialize_with = "cabinet_or_name")]
    pub cabinet: CabinetModel,
    pub x: f64,
    pub y: f64,
    pub trim_height: f64,
    /// Horizontal aim away from the centre line, degrees (0 = straight back).
    #[serde(default)]
    pub aim_deg: f64,
    pub splay: Splay,
    /// The main system arrives this many milliseconds before the tower in the
    /// tower's coverage zone, so the sound still appears to come from the stage.
    #[serde(default = "default_haas")]
    pub haas_ms: f64,
    #[serde(default)]
    pub gain_db: f64,
}

/// Ground-stacked subwoofer arrangement (all units are fed the mono sum).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "layout", rename_all = "snake_case")]
pub enum SubLayout {
    /// Left/right ground stacks, `per_side` units side by side around `±x`.
    Stacks {
        x: f64,
        y: f64,
        per_side: usize,
        spacing: f64,
    },
    /// Gradient-cardioid stacks: each forward unit has a rear unit `depth`
    /// metres behind it, delayed by `depth/c` and polarity-inverted.
    CardioidStacks {
        x: f64,
        y: f64,
        per_side: usize,
        spacing: f64,
        depth: f64,
    },
    /// A straight line of `count` units across the stage front. With
    /// `arc_deg`, the units are delayed as if the line were bent into an arc
    /// of that opening angle ("arc delay"), which widens the coverage.
    Broadside {
        y: f64,
        count: usize,
        span: f64,
        #[serde(default, skip_serializing_if = "crate::strict::zero")]
        arc_deg: f64,
    },
    /// A broadside line of gradient-cardioid pairs.
    CardioidBroadside {
        y: f64,
        count: usize,
        span: f64,
        depth: f64,
        #[serde(default, skip_serializing_if = "crate::strict::zero")]
        arc_deg: f64,
    },
    /// End-fire arrays: at each of the `per_side` positions around `±x`
    /// (one group on the centre line if `x = 0`) a row of `rows` units, one
    /// behind the other `depth` metres apart. Each unit is delayed so that
    /// all arrive together towards the audience; behind the array the
    /// contributions cancel around the frequency whose quarter wavelength is
    /// `depth`.
    EndFire {
        x: f64,
        y: f64,
        per_side: usize,
        spacing: f64,
        rows: usize,
        depth: f64,
    },
}

impl SubLayout {
    /// Number of subwoofer cabinets.
    pub fn units(&self) -> usize {
        match *self {
            SubLayout::Stacks { per_side, .. } => 2 * per_side,
            SubLayout::CardioidStacks { per_side, .. } => 4 * per_side,
            SubLayout::Broadside { count, .. } => count,
            SubLayout::CardioidBroadside { count, .. } => 2 * count,
            SubLayout::EndFire {
                x, per_side, rows, ..
            } => per_side * rows * if x.abs() < 1e-9 { 1 } else { 2 },
        }
    }

    /// Short description for listings.
    pub fn describe(&self) -> String {
        match *self {
            SubLayout::Stacks { per_side, .. } => format!("{} in left/right stacks", 2 * per_side),
            SubLayout::CardioidStacks { per_side, .. } => {
                format!("{} in cardioid left/right stacks", 4 * per_side)
            }
            SubLayout::Broadside { count, arc_deg, .. } => {
                if arc_deg > 0.0 {
                    format!("{count} in a line across the stage, {arc_deg:.0}° arc delay")
                } else {
                    format!("{count} in a line across the stage")
                }
            }
            SubLayout::CardioidBroadside { count, arc_deg, .. } => {
                if arc_deg > 0.0 {
                    format!(
                        "{} in a cardioid line across the stage, {arc_deg:.0}° arc delay",
                        2 * count
                    )
                } else {
                    format!("{} in a cardioid line across the stage", 2 * count)
                }
            }
            SubLayout::EndFire { rows, .. } => {
                format!("{} in end-fire rows of {rows}", self.units())
            }
        }
    }
}

fn default_unit_height() -> f64 {
    0.55
}

fn default_flown_depth() -> f64 {
    0.9
}

/// Flown subwoofer arrays: vertical lines of `per_side` units beside or
/// behind the main hangs (one line on the centre line if `x = 0`). They
/// play the same signal as the ground subwoofers and are delayed so that
/// the two add up as far as they can at front of house, over the whole
/// sub band (not only so that their first arrivals coincide).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlownSubSpec {
    pub per_side: usize,
    pub x: f64,
    pub y: f64,
    /// Height of the top of the line.
    pub trim_height: f64,
    /// Height of one unit.
    #[serde(default = "default_unit_height")]
    pub unit_height: f64,
    /// Cardioid units: each has a rear source `depth` behind it, delayed and
    /// polarity-inverted.
    #[serde(default)]
    pub cardioid: bool,
    #[serde(default = "default_flown_depth")]
    pub depth: f64,
    /// Level of a flown unit relative to a ground unit, dB.
    #[serde(default)]
    pub gain_db: f64,
}

/// Processing of the system (crossover, sub level, alignment, target curve,
/// array processing).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemTuning {
    /// Linkwitz–Riley 24 dB/oct crossover between subs and tops, Hz.
    pub crossover_hz: f64,
    /// Subwoofer level relative to the tops, as measured in the room at FOH
    /// (direct plus reverberant sound), dB. The default is +7 since 0.5.1
    /// (+4 before).
    pub sub_level_db: f64,
    /// Low cut-off (vented-box tuning) of the subs, Hz.
    pub sub_low_cut_hz: f64,
    /// Time- and phase-align subs and tops at the FOH position.
    pub align_at_foh: bool,
    /// Extra delay added to the subs after alignment, ms (may be negative).
    pub sub_delay_offset_ms: f64,
    /// Target curve of the system EQ: flat up to this frequency …
    pub hf_knee_hz: f64,
    /// … and falling by this many dB per octave above it.
    pub hf_slope_db_oct: f64,
    /// Array processing of the flown line arrays (none by default).
    #[serde(skip_serializing_if = "crate::strict::none")]
    pub processing: Option<ArrayProcessing>,
}

impl Default for SystemTuning {
    fn default() -> Self {
        SystemTuning {
            crossover_hz: 90.0,
            sub_level_db: 7.0,
            sub_low_cut_hz: 30.0,
            align_at_foh: true,
            sub_delay_offset_ms: 0.0,
            hf_knee_hz: 2000.0,
            hf_slope_db_oct: 1.0,
            processing: None,
        }
    }
}

impl SystemTuning {
    /// Target curve of the tuned system relative to the mid band, dB.
    pub fn target_db(&self, f: f64) -> f64 {
        if f <= self.hf_knee_hz {
            0.0
        } else {
            -(self.hf_slope_db_oct * (f / self.hf_knee_hz).log2())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rig {
    pub main: LineArraySpec,
    /// Optional side hangs (out-fills).
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub side: Option<SideHangSpec>,
    /// Optional second pair of side hangs further round the stage ("270°").
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub far_side: Option<SideHangSpec>,
    /// Optional row of front fills along the stage edge.
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub front_fills: Option<FrontFillSpec>,
    /// Delay towers (at most 8 entries).
    #[serde(default, skip_serializing_if = "crate::strict::empty_vec")]
    pub delays: Vec<DelayTowerSpec>,
    pub subs: SubLayout,
    /// Optional flown subwoofer arrays (in addition to the ground subs).
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub flown_subs: Option<FlownSubSpec>,
    #[serde(default)]
    pub tuning: SystemTuning,
}

impl Rig {
    /// Total number of cabinets flown or stacked as tops and fills.
    pub fn top_cabinets(&self) -> usize {
        let hang =
            |n: usize, d: &Option<DownfillSpec>| n + d.as_ref().map(|d| d.cabinets).unwrap_or(0);
        self.main.hangs * hang(self.main.cabinets, &self.main.downfill)
            + self.side.as_ref().map(|s| 2 * s.cabinets).unwrap_or(0)
            + self.far_side.as_ref().map(|s| 2 * s.cabinets).unwrap_or(0)
            + self.front_fills.as_ref().map(|f| f.count).unwrap_or(0)
            + self
                .delays
                .iter()
                .map(|d| d.cabinets * if d.x.abs() < 1e-6 { 1 } else { 2 })
                .sum::<usize>()
    }

    /// Total number of subwoofers.
    pub fn sub_cabinets(&self) -> usize {
        self.subs.units()
            + self
                .flown_subs
                .as_ref()
                .map(|f| f.per_side * if f.x.abs() < 1e-9 { 1 } else { 2 })
                .unwrap_or(0)
    }

    /// One-line summary of the rig for listings.
    pub fn summary(&self) -> String {
        let m = &self.main;
        let name = |c: &CabinetModel| {
            if c.name.is_empty() {
                String::new()
            } else {
                format!(" {}", c.name)
            }
        };
        let mut text = match m.hangs {
            1 => format!("centre cluster of {}{}", m.cabinets, name(&m.cabinet)),
            2 => format!("{}{} per side", m.cabinets, name(&m.cabinet)),
            n => format!("{n} hangs of {}{}", m.cabinets, name(&m.cabinet)),
        };
        if let Some(d) = &m.downfill {
            text += &format!(" over {}{}", d.cabinets, name(&d.cabinet));
        }
        if let Some(s) = &self.side {
            text += &format!(", side hangs of {}", s.cabinets);
        }
        if let Some(s) = &self.far_side {
            text += &format!(", 270° hangs of {}", s.cabinets);
        }
        if let Some(f) = &self.front_fills {
            text += &format!(", {} front fills", f.count);
        }
        if !self.delays.is_empty() {
            text += &format!(", {} delay tower positions", self.delays.len());
        }
        text += &format!(", subs: {}", self.subs.describe());
        if let Some(f) = &self.flown_subs {
            let n = f.per_side * if f.x.abs() < 1e-9 { 1 } else { 2 };
            text += &format!(
                " plus {n} flown{}",
                if f.cardioid { " (cardioid)" } else { "" }
            );
        }
        if self.tuning.processing.is_some() {
            text += ", array processing";
        }
        text
    }
}

/// One placed loudspeaker: a line-array element, one segment of a
/// constant-curvature element or a point source.
#[derive(Clone, Debug)]
pub struct Element {
    /// Acoustic centre (centre of the front face).
    pub pos: Vec3,
    pub fwd: Vec3,
    pub up: Vec3,
    pub right: Vec3,
    /// Radiating height (`height · fill`) of a flat wavefront.
    pub h_eff: f64,
    /// Exponents of the constant-directivity horizontal pattern towards
    /// `−right` and towards `+right`.
    pub n_cd: [f64; 2],
    /// Exponent of the vertical horn pattern of a point source (0 for a
    /// line-array element, whose vertical pattern is that of its wavefront).
    pub n_v: f64,
    /// Low-frequency pattern `(1 − a) + a·cos φ`.
    pub lf_a: f64,
    pub cd_freq: f64,
    pub gain: f64,
    /// Electronic delay, s.
    pub delay: f64,
    /// Index of the element's EQ curve in [`ResolvedRig::eqs`].
    pub eq: usize,
}

impl Element {
    /// A line-array element with symmetric horizontal coverage (for tests
    /// and experiments).
    pub fn line(pos: Vec3, fwd: Vec3, up: Vec3, h_eff: f64, coverage_deg: f64) -> Element {
        let n = cd_exponent(coverage_deg);
        Element {
            pos,
            fwd,
            up,
            right: fwd.cross(up),
            h_eff,
            n_cd: [n, n],
            n_v: 0.0,
            lf_a: 0.25,
            cd_freq: 800.0,
            gain: 1.0,
            delay: 0.0,
            eq: 0,
        }
    }

    /// Far-field pressure directivity (signed) towards unit direction `d`.
    ///
    /// Vertical: uniform line segment `sinc(π f h sinθ / c)` (the waveguide's
    /// flat wavefront), or for a point source the horn pattern
    /// `((1+cos θ)/2)^n`. Horizontal: `(1 − a) + a·cos φ` at low frequencies
    /// blending into a constant-directivity pattern `((1+cos φ)/2)^n` above
    /// `cd_freq/4`…`cd_freq`.
    #[inline]
    pub fn directivity(&self, d: Vec3, f: f64, c: f64) -> f64 {
        let df = d.dot(self.fwd);
        let du = d.dot(self.up).clamp(-1.0, 1.0);
        let dr = d.dot(self.right);
        let cphi = df / (df * df + dr * dr).sqrt().max(1e-12);
        let n = if dr < 0.0 { self.n_cd[0] } else { self.n_cd[1] };
        let mut cd = ((1.0 + cphi) * 0.5).max(0.0).powf(n);
        let lf = (1.0 - self.lf_a) + self.lf_a * cphi;
        let t = smoothstep((f.max(1.0).log2() - (self.cd_freq * 0.25).log2()) / 2.0);
        let dv = if self.n_v > 0.0 {
            cd *= ((1.0 + (1.0 - du * du).sqrt()) * 0.5).powf(self.n_v);
            1.0
        } else {
            sinc(PI * f * self.h_eff * du / c)
        };
        dv * (lf + (cd - lf) * t)
    }
}

/// One subwoofer (monopole). A negative gain means inverted polarity.
#[derive(Clone, Debug)]
pub struct SubUnit {
    pub pos: Vec3,
    pub gain: f64,
    /// Electronic delay, s.
    pub delay: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayKind {
    Main,
    Side,
    /// Second pair of side hangs ("270°").
    FarSide,
    FrontFill,
    Delay,
}

impl ArrayKind {
    pub fn label(self) -> &'static str {
        match self {
            ArrayKind::Main => "main",
            ArrayKind::Side => "side",
            ArrayKind::FarSide => "far_side",
            ArrayKind::FrontFill => "front_fill",
            ArrayKind::Delay => "delay",
        }
    }
}

/// One placed and tuned loudspeaker array.
#[derive(Clone, Debug)]
pub struct Array {
    pub kind: ArrayKind,
    /// Human-readable name ("main L", "side R", "front fills", …).
    pub label: String,
    /// Catalogue id of the (upper) cabinet model, if it has one.
    pub cabinet: String,
    /// Gains from the `[left, right]` programme channels.
    pub mix: [f64; 2],
    pub elements: Vec<Element>,
    /// System EQ of the array in third-octave bands, dB (the elements'
    /// curves in [`ResolvedRig::eqs`] add the cabinet's band limits and the
    /// array processing).
    pub eq_db: Vec<f64>,
    /// Number of cabinets (a constant-curvature cabinet is several elements).
    pub cabinets: usize,
    pub top_tilt_deg: f64,
    pub splays_deg: Vec<f64>,
    /// Electronic delay of the array, ms.
    pub delay_ms: f64,
    /// Gain of the array relative to the main hangs, dB.
    pub gain_db: f64,
    /// Array processing: mean gain (1–4 kHz) of each amplifier circuit from
    /// the top of the hang, dB (empty without processing).
    pub circuits_db: Vec<f64>,
}

impl Array {
    /// Mean position of the elements.
    pub fn centroid(&self) -> Vec3 {
        self.elements.iter().fold(Vec3::ZERO, |a, e| a + e.pos) / self.elements.len() as f64
    }

    /// "left", "right", "mono" or "pan" (a mix of both channels).
    pub fn feed_label(&self) -> &'static str {
        let [l, r] = self.mix;
        if r == 0.0 {
            "left"
        } else if l == 0.0 {
            "right"
        } else if l == r {
            "mono"
        } else {
            "pan"
        }
    }
}

/// The rig with every element placed and the system tuned.
#[derive(Clone, Debug)]
pub struct ResolvedRig {
    /// Main hangs, side hangs, 270° hangs, front fills, then delay towers.
    pub arrays: Vec<Array>,
    pub subs: Vec<SubUnit>,
    pub top_filter: Cascade,
    pub sub_filter: Cascade,
    /// Band centres of the EQ curves.
    pub eq_centers: Vec<f64>,
    /// EQ curves (dB per band) the elements refer to.
    pub eqs: Vec<Vec<f64>>,
    /// Result of the FOH tuning.
    pub sub_gain_db: f64,
    /// Part of `sub_gain_db` that comes from the measurement of the rendered
    /// room at FOH (see `simulate::tuned_rig`), dB; 0 for a rig as
    /// [`resolve_rig`] returns it.
    pub sub_trim_db: f64,
    /// Low cut-off of the subwoofers, Hz (the lowest frequency the system
    /// reproduces).
    pub sub_low_cut_hz: f64,
    pub sub_delay_ms: f64,
    pub top_delay_ms: f64,
    /// Delay of the flown subs relative to the ground subs, ms (positive:
    /// the flown subs are delayed).
    pub flown_sub_delay_ms: f64,
}

impl ResolvedRig {
    /// Amplitude gain of EQ curve `eq` at frequency `f`.
    pub fn eq_gain(&self, eq: usize, f: f64) -> f64 {
        let eq = &self.eqs[eq];
        if eq.is_empty() {
            return 1.0;
        }
        10f64.powf(interp_logf(&self.eq_centers, eq, f) / 20.0)
    }

    /// Amplitude gains of all EQ curves at frequency `f`.
    pub fn eq_gains(&self, f: f64) -> Vec<f64> {
        (0..self.eqs.len()).map(|i| self.eq_gain(i, f)).collect()
    }

    /// Direct field of all arrays at `p` for a mono programme (crossover,
    /// EQ, air absorption).
    pub fn tops_pressure(&self, p: Vec3, f: f64, fs: f64, c: f64, atm: &Atmosphere) -> Complex64 {
        let h = self.top_filter.response(f, fs);
        let g = self.eq_gains(f);
        self.arrays.iter().fold(Complex64::new(0.0, 0.0), |acc, a| {
            acc + pressure_with(&a.elements, p, f, c, Some(atm), &g) * (a.mix[0] + a.mix[1])
        }) * h
    }

    /// Direct field of the whole system (mono programme) at `p`.
    pub fn direct_pressure(&self, p: Vec3, f: f64, fs: f64, c: f64, atm: &Atmosphere) -> Complex64 {
        let air = 10f64.powf(-atm.absorption_db_per_m(f) / 20.0);
        let w = 2.0 * PI * f;
        let subs = self.subs.iter().fold(Complex64::new(0.0, 0.0), |acc, s| {
            let r = (p - s.pos).norm().max(0.05);
            acc + Complex64::from_polar(s.gain / r * air.powf(r), -w * (r / c + s.delay))
        });
        self.tops_pressure(p, f, fs, c, atm) + subs * self.sub_filter.response(f, fs)
    }
}

/// Target "house curve" of the default tuning relative to the mid band: flat
/// to 2 kHz, then −1 dB per octave (the usual gentle roll-off of a tuned PA).
/// See [`SystemTuning::target_db`] for the configurable curve.
pub fn house_curve_db(f: f64) -> f64 {
    SystemTuning::default().target_db(f)
}

/// Gains from the `[left, right]` programme channels to hang `i` of `hangs`
/// main hangs (see [`LineArraySpec`]). With three or more hangs each channel
/// radiates the same total power as from one hang of a left/right pair.
pub fn pan_mix(hangs: usize, i: usize) -> [f64; 2] {
    match hangs {
        0 | 1 => [0.5, 0.5],
        2 => {
            if i == 0 {
                [1.0, 0.0]
            } else {
                [0.0, 1.0]
            }
        }
        n => {
            // Mirror-symmetric by construction: hang i and hang n−1−i swap
            // the two gains exactly.
            let j = i.min(n - 1 - i);
            let norm = (n as f64 / 2.0).sqrt();
            let clean = |v: f64| if v.abs() < 1e-12 { 0.0 } else { v };
            let (near, far) = if 2 * j == n - 1 {
                let v = (PI / 4.0).cos() / norm;
                (v, v)
            } else {
                let theta = j as f64 / (n - 1) as f64 * PI / 2.0;
                (clean(theta.cos() / norm), clean(theta.sin() / norm))
            };
            if i == j {
                [near, far]
            } else {
                [far, near]
            }
        }
    }
}

/// Exponent `n` such that `((1+cos(cov/2))/2)^n = 0.5`.
fn cd_exponent(coverage_deg: f64) -> f64 {
    let half = (coverage_deg.clamp(20.0, 300.0) / 2.0).to_radians();
    let base = (1.0 + half.cos()) / 2.0;
    if base >= 0.999_999 {
        return 0.0;
    }
    0.5f64.ln() / base.max(1e-9).ln()
}

/// Ear-height profile of the audience along a horizontal direction: the
/// floor, then any raked seating, as seen from a hang.
#[derive(Clone, Debug)]
pub struct Profile {
    /// Horizontal distance from the hang, increasing.
    pub s: Vec<f64>,
    /// Ear height at that distance.
    pub z: Vec<f64>,
    /// Start and end of the audience along the profile.
    pub near: f64,
    pub far: f64,
    /// How much of the profile is audience, metres (0 where a hang aims at
    /// a wall or at an empty floor).
    pub covered: f64,
}

impl Profile {
    /// A flat audience plane from `near` to `far` at height `ear`.
    pub fn flat(near: f64, far: f64, ear: f64) -> Profile {
        Profile {
            s: vec![0.0, far.max(near + 1.0)],
            z: vec![ear, ear],
            near,
            far: far.max(near + 1.0),
            covered: far.max(near + 1.0) - near,
        }
    }

    /// Ear height at distance `s` (clamped).
    pub fn z_at(&self, s: f64) -> f64 {
        crate::math::interp_linear(&self.s, &self.z, s)
    }

    /// The point of the audience at the fraction `frac` of the way from the
    /// near to the far end, for a hang at plan position `(x0, y0)` aimed at
    /// azimuth `az`.
    pub fn point(&self, x0: f64, y0: f64, az: f64, frac: f64) -> Vec3 {
        let s = self.near + frac * (self.far - self.near);
        Vec3::new(x0 + s * az.sin(), y0 + s * az.cos(), self.z_at(s))
    }

    /// Sample the room along azimuth `az` (0 = +y, positive towards +x) from
    /// the plan position `(x0, y0)`.
    pub fn sample(room: &Room, venue: &Venue, x0: f64, y0: f64, az: f64, min_near: f64) -> Profile {
        Profile::sample_with(room, venue, x0, y0, az, min_near, false)
    }

    /// As [`Profile::sample`]; with `beside_stage` the raked seating beside
    /// the stage counts as audience too (for hangs that are aimed there).
    pub fn sample_with(
        room: &Room,
        venue: &Venue,
        x0: f64,
        y0: f64,
        az: f64,
        min_near: f64,
        beside_stage: bool,
    ) -> Profile {
        let (sa, ca) = az.sin_cos();
        let a = &venue.audience;
        let step = 0.25;
        let (mut s, mut z) = (Vec::new(), Vec::new());
        let (mut near, mut far) = (None, None);
        let mut covered = 0.0;
        for k in 0..8000 {
            let sk = k as f64 * step;
            let (x, y) = (x0 + sk * sa, y0 + sk * ca);
            if x < room.min.x || x > room.max.x || y < room.min.y || y > room.max.y {
                break;
            }
            let fh = room.floor_height(x, y);
            let ze = fh + a.ear_height;
            if ze > room.ceiling_height(x, y) - 0.2 {
                break;
            }
            s.push(sk);
            z.push(ze);
            let on_floor = x.abs() <= a.half_width && y >= a.y[0] && y <= a.y[1];
            // Raked seating counts as audience, except beside/behind the stage.
            let on_stand = fh > 0.05 && (beside_stage || y >= venue.stage_depth);
            if (on_floor || on_stand) && sk >= min_near {
                if near.is_none() {
                    near = Some(sk);
                }
                far = Some(sk);
                covered += step;
            }
        }
        if s.len() < 2 {
            return Profile {
                covered,
                ..Profile::flat(min_near.max(1.0), min_near.max(1.0) + 10.0, a.ear_height)
            };
        }
        let near = near.unwrap_or(min_near).max(0.5);
        let far = far.unwrap_or(near + 10.0).max(near + 1.0);
        Profile {
            s,
            z,
            near,
            far,
            covered,
        }
    }
}

/// Geometry of a hang in its vertical aiming plane: element centres `(s, z)`
/// (s = horizontal distance along the aim azimuth from the rigging point).
fn hang_profile(trim: f64, heights: &[f64], tilts: &[f64]) -> Vec<(f64, f64)> {
    let mut q = (0.0f64, trim);
    let mut out = Vec::with_capacity(tilts.len());
    for (&e, &h) in tilts.iter().zip(heights) {
        let up = (-e.sin(), e.cos());
        out.push((q.0 - up.0 * h / 2.0, q.1 - up.1 * h / 2.0));
        q = (q.0 - up.0 * h, q.1 - up.1 * h);
    }
    out
}

/// Where an element at `(s0, z0)` aimed at elevation `e` meets the audience
/// profile: `(horizontal distance, throw)`.
fn aim_distance(p: &Profile, s0: f64, z0: f64, e: f64) -> (f64, f64) {
    let far_ext = p.far * 1.5;
    let z_far = p.z_at(p.far);
    if e <= -1.5 {
        // Aimed (almost) straight down or backwards: it lands below the hang.
        return (s0, (z0 - p.z_at(s0.max(p.s[0]))).max(0.1));
    }
    if e < -1e-6 {
        let te = e.tan();
        let mut prev_s = s0.max(p.s[0]);
        let mut prev_f = z0 + (prev_s - s0) * te - p.z_at(prev_s);
        if prev_f <= 0.0 {
            // Already below the ear line where the profile starts: it lands
            // right in front of the hang.
            let zh = p.z_at(prev_s);
            return (
                prev_s,
                ((prev_s - s0).powi(2) + (z0 - zh).powi(2)).sqrt().max(0.1),
            );
        }
        let tail = [(far_ext, z_far)];
        let samples =
            p.s.iter()
                .zip(&p.z)
                .map(|(a, b)| (*a, *b))
                .filter(|(si, _)| *si <= p.far)
                .chain(tail);
        for (si, zi) in samples {
            if si <= prev_s {
                continue;
            }
            let f = z0 + (si - s0) * te - zi;
            if prev_f > 0.0 && f <= 0.0 {
                let t = prev_f / (prev_f - f);
                let sh = prev_s + t * (si - prev_s);
                let zh = z0 + (sh - s0) * te;
                return (sh, ((sh - s0).powi(2) + (zh - z0).powi(2)).sqrt());
            }
            prev_s = si;
            prev_f = f;
        }
    }
    (
        far_ext,
        ((far_ext - s0).powi(2) + (z0 - z_far).powi(2)).sqrt(),
    )
}

/// Automatic splay design (see [`Splay::Auto`]) for a hang of identical
/// cabinets. Returns `(top_tilt_rad, splays_rad)` already quantised to
/// `step_deg`.
pub fn design_splays(
    n: usize,
    h: f64,
    trim: f64,
    prof: &Profile,
    step_deg: f64,
    max_deg: f64,
) -> (f64, Vec<f64>) {
    let max = max_deg.to_radians();
    design_splays_mixed(
        &vec![h; n],
        &vec![(0.0, max); n.saturating_sub(1)],
        trim,
        prof,
        step_deg,
    )
}

/// Automatic splay design for a hang of cabinets with individual heights
/// (top to bottom) and, for each joint between two cabinets, the smallest
/// and largest angle the rigging allows (radians).
pub fn design_splays_mixed(
    heights: &[f64],
    limits: &[(f64, f64)],
    trim: f64,
    prof: &Profile,
    step_deg: f64,
) -> (f64, Vec<f64>) {
    let n = heights.len();
    let near = prof.near.max(0.5);
    let far = prof.far.max(near + 1.0);
    let z_far = prof.z_at(far);
    // March for a given proportionality constant k (splay_i = k / throw_i).
    let march = |k: f64, e0: f64| -> (Vec<f64>, f64) {
        let mut tilts = vec![e0];
        let mut splays = Vec::with_capacity(n.saturating_sub(1));
        for i in 0..n.saturating_sub(1) {
            let (s, z) = hang_profile(trim, heights, &tilts)[i];
            let (_, r) = aim_distance(prof, s, z, tilts[i]);
            let d = (k / r.max(1.0)).clamp(limits[i].0, limits[i].1);
            splays.push(d);
            tilts.push(tilts[i] - d);
        }
        let (s, z) = hang_profile(trim, heights, &tilts)[n - 1];
        let (hit, _) = aim_distance(prof, s, z, tilts[n - 1]);
        (splays, hit)
    };
    // The top element aims a little beyond the far end of the audience, as
    // array designers do, so the last rows are inside its beam.
    let target = far + 0.04 * (far - near);
    let mut e0 = 0.0;
    for _ in 0..3 {
        let (s, z) = hang_profile(trim, &heights[..1], &[e0])[0];
        // The axis of the top element is the upper edge of the array's
        // coverage, so it is aimed ¾° above the last row.
        e0 = (z_far - z).atan2(target - s) + 0.75f64.to_radians();
    }
    let (_, hit0) = march(0.0, e0);
    let k = if n < 2 || hit0 <= near {
        0.0
    } else {
        let (mut lo, mut hi) = (0.0, 200.0);
        for _ in 0..60 {
            let mid = 0.5 * (lo + hi);
            let (_, hit) = march(mid, e0);
            if hit > near {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    };
    let (raw, _) = march(k, e0);
    // Quantise with error diffusion.
    let step = step_deg.max(0.01).to_radians();
    let mut err = 0.0;
    let splays: Vec<f64> = raw
        .iter()
        .zip(limits)
        .map(|(&d, lim)| {
            let q = (((d + err) / step).round() * step).clamp(lim.0, lim.1);
            err += d - q;
            q
        })
        .collect();
    let tilt_step = 0.5f64.to_radians();
    ((e0 / tilt_step).round() * tilt_step, splays)
}

/// Tilt of the top cabinet and the angles between the cabinets of a hang.
fn design_hang(
    cabs: &[&CabinetModel],
    trim: f64,
    splay: &Splay,
    prof: &dyn Fn() -> Profile,
) -> (f64, Vec<f64>) {
    match splay {
        Splay::Manual {
            top_tilt_deg,
            splays_deg,
        } => (
            top_tilt_deg.to_radians(),
            splays_deg.iter().map(|d| d.to_radians()).collect(),
        ),
        Splay::Auto { step_deg, max_deg } => {
            let heights: Vec<f64> = cabs.iter().map(|c| c.height).collect();
            // The joint below cabinet i is limited by the rigging of the
            // cabinet that hangs from it. Constant-curvature cabinets and
            // point sources are not splayed by throw distance: they hang at
            // their vertical coverage angle to each other, so that the
            // −6 dB edges of neighbours meet and the cabinets overlap as
            // little as possible (overlapping horns comb-filter).
            let limits: Vec<(f64, f64)> = cabs
                .windows(2)
                .map(|w| {
                    if w[0].kind != CabinetKind::Line && w[1].kind != CabinetKind::Line {
                        let fixed = (0.5 * (w[0].vertical_deg + w[1].vertical_deg)).to_radians();
                        (fixed, fixed)
                    } else {
                        (0.0, max_deg.min(w[1].max_splay_deg).to_radians())
                    }
                })
                .collect();
            // The top cabinet is aimed just above the last row: for a line
            // element that is the upper edge of the coverage, for a point
            // source or a constant-curvature cabinet the axis, so that the
            // furthest listeners are on axis.
            design_splays_mixed(&heights, &limits, trim, &prof(), *step_deg)
        }
    }
}

fn validate_splay(s: &Splay, cabinets: usize, what: &str) -> Result<(), SceneError> {
    ensure!(
        (1..=32).contains(&cabinets),
        "{what} must have 1…32 cabinets"
    );
    match s {
        Splay::Auto { step_deg, max_deg } => {
            ensure!(
                step_deg.is_finite() && *step_deg > 0.0 && *step_deg <= 5.0,
                "{what}: splay step must be 0…5°"
            );
            ensure!(
                max_deg.is_finite() && *max_deg > 0.0 && *max_deg <= 20.0,
                "{what}: max splay must be 0…20°"
            );
        }
        Splay::Manual {
            top_tilt_deg,
            splays_deg,
        } => {
            ensure!(
                top_tilt_deg.is_finite() && top_tilt_deg.abs() <= 60.0,
                "{what}: top tilt must be within ±60°"
            );
            ensure!(
                splays_deg.len() + 1 == cabinets,
                "{what}: manual splay needs cabinets−1 angles"
            );
            ensure!(
                splays_deg
                    .iter()
                    .all(|s| s.is_finite() && (0.0..=20.0).contains(s)),
                "{what}: splay angles must be 0…20°"
            );
        }
    }
    Ok(())
}

/// The angles between the cabinets of one hang add up to at most this;
/// beyond it the lower end points back towards the stage.
const MAX_ARC_DEG: f64 = 120.0;

/// Check the arc of a hang: the manual angles, or the fixed angles at which
/// constant-curvature cabinets and point sources hang to each other.
fn validate_arc(cabs: &[&CabinetModel], splay: &Splay, what: &str) -> Result<(), SceneError> {
    let arc: f64 = match splay {
        Splay::Manual { splays_deg, .. } => splays_deg.iter().sum(),
        Splay::Auto { .. } => cabs
            .windows(2)
            .filter(|w| w[0].kind != CabinetKind::Line && w[1].kind != CabinetKind::Line)
            .map(|w| 0.5 * (w[0].vertical_deg + w[1].vertical_deg))
            .sum(),
    };
    ensure!(
        arc <= MAX_ARC_DEG,
        "{what}: the angles between its cabinets add up to {arc:.0}° (at most {MAX_ARC_DEG:.0}°)"
    );
    Ok(())
}

fn validate_side(sd: &SideHangSpec, what: &str, max_outward: f64) -> Result<(), SceneError> {
    sd.cabinet.validate(what)?;
    validate_splay(&sd.splay, sd.cabinets, what)?;
    validate_arc(&vec![&sd.cabinet; sd.cabinets], &sd.splay, what)?;
    ensure!(
        sd.x.is_finite() && sd.y.is_finite() && sd.trim_height.is_finite(),
        "{what} position must be finite"
    );
    ensure!(
        sd.x >= 0.0,
        "{what}: x is the distance from the centre line and cannot be negative"
    );
    ensure!(
        sd.outward_deg.is_finite() && (0.0..=max_outward).contains(&sd.outward_deg),
        "{what} outward angle must be 0…{max_outward:.0}°"
    );
    ensure!(
        sd.gain_db.is_finite() && sd.gain_db.abs() <= 24.0,
        "{what} gain must be within ±24 dB"
    );
    Ok(())
}

impl Rig {
    pub fn validate(&self) -> Result<(), SceneError> {
        let m = &self.main;
        m.cabinet.validate("line array")?;
        let total = m.cabinets + m.downfill.as_ref().map(|d| d.cabinets).unwrap_or(0);
        if let Some(d) = &m.downfill {
            d.cabinet.validate("down-fill")?;
            ensure!(
                d.cabinets >= 1 && m.cabinets >= 1,
                "a hang with down-fill needs at least one cabinet of each model"
            );
        }
        validate_splay(&m.splay, total, "line array")?;
        let mut main_cabs: Vec<&CabinetModel> = vec![&m.cabinet; m.cabinets];
        if let Some(d) = &m.downfill {
            main_cabs.extend(std::iter::repeat(&d.cabinet).take(d.cabinets));
        }
        validate_arc(&main_cabs, &m.splay, "line array")?;
        ensure!((1..=9).contains(&m.hangs), "the main system has 1…9 hangs");
        ensure!(
            m.x.is_finite() && m.y.is_finite() && m.trim_height.is_finite(),
            "line array position must be finite"
        );
        ensure!(
            m.x >= 0.0,
            "line array: x is the distance of the outer hangs from the centre line and cannot \
             be negative"
        );
        ensure!(
            m.hangs == 1 || m.x > 0.0,
            "line array: {} hangs need x > 0 (hangs = 1 is a centre cluster)",
            m.hangs
        );
        ensure!(
            m.toe_in_deg.is_finite() && m.toe_in_deg.abs() <= 60.0,
            "toe-in must be within ±60°"
        );
        if let Some(sd) = &self.side {
            validate_side(sd, "side hang", 85.0)?;
        }
        if let Some(sd) = &self.far_side {
            validate_side(sd, "270° hang", 150.0)?;
        }
        if let Some(ff) = &self.front_fills {
            ff.cabinet.validate("front fill")?;
            ensure!(
                (1..=24).contains(&ff.count),
                "front fills: 1…24 loudspeakers"
            );
            ensure!(
                !ff.stereo || ff.count % 2 == 0,
                "stereo front fills need an even number of loudspeakers"
            );
            ensure!(
                ff.y.is_finite()
                    && ff.span.is_finite()
                    && ff.span >= 0.0
                    && ff.height.is_finite()
                    && (0.2..=6.0).contains(&ff.height),
                "front fill position must be finite, 0.2…6 m above the floor"
            );
            ensure!(
                ff.tilt_deg.is_finite() && ff.tilt_deg.abs() <= 45.0,
                "front fill tilt must be within ±45°"
            );
            ensure!(
                ff.gain_db.is_finite() && ff.gain_db.abs() <= 24.0,
                "front fill gain must be within ±24 dB"
            );
        }
        ensure!(self.delays.len() <= 8, "at most 8 delay tower entries");
        for d in &self.delays {
            d.cabinet.validate("delay tower")?;
            validate_splay(&d.splay, d.cabinets, "delay tower")?;
            validate_arc(&vec![&d.cabinet; d.cabinets], &d.splay, "delay tower")?;
            ensure!(
                d.x.is_finite() && d.y.is_finite() && d.trim_height.is_finite(),
                "delay tower position must be finite"
            );
            ensure!(
                d.aim_deg.is_finite() && d.aim_deg.abs() <= 85.0,
                "delay tower aim must be within ±85°"
            );
            ensure!(
                d.haas_ms.is_finite() && (0.0..=50.0).contains(&d.haas_ms),
                "delay tower Haas offset must be 0…50 ms"
            );
            ensure!(
                d.gain_db.is_finite() && d.gain_db.abs() <= 24.0,
                "delay tower gain must be within ±24 dB"
            );
        }
        let t = &self.tuning;
        ensure!(
            t.crossover_hz.is_finite() && (40.0..=200.0).contains(&t.crossover_hz),
            "crossover must be 40…200 Hz"
        );
        ensure!(
            t.sub_level_db.is_finite() && t.sub_level_db.abs() <= 24.0,
            "sub level must be within ±24 dB"
        );
        ensure!(
            t.sub_low_cut_hz.is_finite() && (10.0..=60.0).contains(&t.sub_low_cut_hz),
            "sub low cut must be 10…60 Hz"
        );
        ensure!(
            t.sub_delay_offset_ms.is_finite() && t.sub_delay_offset_ms.abs() <= 100.0,
            "sub delay offset must be within ±100 ms"
        );
        ensure!(
            t.hf_knee_hz.is_finite()
                && (500.0..=16000.0).contains(&t.hf_knee_hz)
                && t.hf_slope_db_oct.is_finite()
                && (0.0..=6.0).contains(&t.hf_slope_db_oct),
            "target curve: knee 500 Hz…16 kHz, slope 0…6 dB per octave"
        );
        if let Some(p) = &t.processing {
            p.validate()?;
        }
        let arc_ok = |a: f64| a.is_finite() && (0.0..=160.0).contains(&a);
        let units_ok = match &self.subs {
            SubLayout::Stacks {
                x,
                y,
                per_side,
                spacing,
            } => {
                x.is_finite()
                    && y.is_finite()
                    && spacing.is_finite()
                    && *spacing >= 0.0
                    && (1..=24).contains(per_side)
            }
            SubLayout::CardioidStacks {
                x,
                y,
                per_side,
                spacing,
                depth,
            } => {
                x.is_finite()
                    && y.is_finite()
                    && spacing.is_finite()
                    && *spacing >= 0.0
                    && depth.is_finite()
                    && (0.2..=3.0).contains(depth)
                    && (1..=24).contains(per_side)
            }
            SubLayout::Broadside {
                y,
                count,
                span,
                arc_deg,
            } => {
                y.is_finite()
                    && span.is_finite()
                    && *span >= 0.0
                    && (1..=48).contains(count)
                    && arc_ok(*arc_deg)
            }
            SubLayout::CardioidBroadside {
                y,
                count,
                span,
                depth,
                arc_deg,
            } => {
                y.is_finite()
                    && span.is_finite()
                    && *span >= 0.0
                    && depth.is_finite()
                    && (0.2..=3.0).contains(depth)
                    && (1..=48).contains(count)
                    && arc_ok(*arc_deg)
            }
            SubLayout::EndFire {
                x,
                y,
                per_side,
                spacing,
                rows,
                depth,
            } => {
                x.is_finite()
                    && y.is_finite()
                    && spacing.is_finite()
                    && *spacing >= 0.0
                    && depth.is_finite()
                    && (0.4..=4.0).contains(depth)
                    && (1..=12).contains(per_side)
                    && (2..=6).contains(rows)
            }
        };
        ensure!(units_ok, "invalid subwoofer layout parameters");
        if let Some(f) = &self.flown_subs {
            ensure!(
                (1..=16).contains(&f.per_side),
                "flown subs: 1…16 units per line"
            );
            ensure!(
                f.x.is_finite()
                    && f.y.is_finite()
                    && f.trim_height.is_finite()
                    && f.unit_height.is_finite()
                    && (0.3..=1.2).contains(&f.unit_height)
                    && f.depth.is_finite()
                    && (0.2..=3.0).contains(&f.depth),
                "invalid flown subwoofer parameters"
            );
            ensure!(
                f.gain_db.is_finite() && f.gain_db.abs() <= 24.0,
                "flown sub gain must be within ±24 dB"
            );
        }
        Ok(())
    }
}

const SUB_HEIGHT: f64 = 0.45;

/// Delay of the unit at `x` of a line of width `span` that is electronically
/// bent into an arc of `arc_deg`: the distance it would have to move back.
fn arc_delay(x: f64, span: f64, arc_deg: f64, c: f64) -> f64 {
    if arc_deg <= 0.0 || span <= 0.0 {
        return 0.0;
    }
    let radius = 0.5 * span / (0.5 * arc_deg.to_radians()).sin();
    (radius - (radius * radius - x * x).max(0.0).sqrt()) / c
}

/// The ground subwoofers.
pub(crate) fn sub_units(layout: &SubLayout, c: f64) -> Vec<SubUnit> {
    let row = |center: f64, n: usize, spacing: f64| -> Vec<f64> {
        (0..n)
            .map(|i| center + (i as f64 - (n as f64 - 1.0) / 2.0) * spacing)
            .collect()
    };
    let mut u = Vec::new();
    let mut push_pair = |x: f64, y: f64, depth: Option<f64>, extra: f64| {
        u.push(SubUnit {
            pos: Vec3::new(x, y, SUB_HEIGHT),
            gain: 1.0,
            delay: extra,
        });
        if let Some(d) = depth {
            u.push(SubUnit {
                pos: Vec3::new(x, y - d, SUB_HEIGHT),
                gain: -1.0,
                delay: d / c + extra,
            });
        }
    };
    match *layout {
        SubLayout::Stacks {
            x,
            y,
            per_side,
            spacing,
        } => {
            for side in [-1.0, 1.0] {
                for xi in row(side * x, per_side, spacing) {
                    push_pair(xi, y, None, 0.0);
                }
            }
        }
        SubLayout::CardioidStacks {
            x,
            y,
            per_side,
            spacing,
            depth,
        } => {
            for side in [-1.0, 1.0] {
                for xi in row(side * x, per_side, spacing) {
                    push_pair(xi, y, Some(depth), 0.0);
                }
            }
        }
        SubLayout::Broadside {
            y,
            count,
            span,
            arc_deg,
        } => {
            let sp = if count > 1 {
                span / (count as f64 - 1.0)
            } else {
                0.0
            };
            for xi in row(0.0, count, sp) {
                push_pair(xi, y, None, arc_delay(xi, span, arc_deg, c));
            }
        }
        SubLayout::CardioidBroadside {
            y,
            count,
            span,
            depth,
            arc_deg,
        } => {
            let sp = if count > 1 {
                span / (count as f64 - 1.0)
            } else {
                0.0
            };
            for xi in row(0.0, count, sp) {
                push_pair(xi, y, Some(depth), arc_delay(xi, span, arc_deg, c));
            }
        }
        SubLayout::EndFire {
            x,
            y,
            per_side,
            spacing,
            rows,
            depth,
        } => {
            let sides: &[f64] = if x.abs() < 1e-9 { &[1.0] } else { &[-1.0, 1.0] };
            for &side in sides {
                for xi in row(side * x, per_side, spacing) {
                    for k in 0..rows {
                        // The rearmost unit fires first; each unit in front
                        // of it waits until that wave has reached it.
                        u.push(SubUnit {
                            pos: Vec3::new(xi, y - k as f64 * depth, SUB_HEIGHT),
                            gain: 1.0,
                            delay: (rows - 1 - k) as f64 * depth / c,
                        });
                    }
                }
            }
        }
    }
    u
}

/// The flown subwoofers.
fn flown_units(spec: &FlownSubSpec, c: f64) -> Vec<SubUnit> {
    let g = 10f64.powf(spec.gain_db / 20.0);
    let sides: &[f64] = if spec.x.abs() < 1e-9 {
        &[1.0]
    } else {
        &[-1.0, 1.0]
    };
    let mut u = Vec::new();
    for &side in sides {
        for k in 0..spec.per_side {
            let z = spec.trim_height - (k as f64 + 0.5) * spec.unit_height;
            u.push(SubUnit {
                pos: Vec3::new(side * spec.x, spec.y, z),
                gain: g,
                delay: 0.0,
            });
            if spec.cardioid {
                u.push(SubUnit {
                    pos: Vec3::new(side * spec.x, spec.y - spec.depth, z),
                    gain: -g,
                    delay: spec.depth / c,
                });
            }
        }
    }
    u
}

/// Energy-weighted mean arrival time of a group of subwoofers at `p`.
fn sub_arrival(subs: &[SubUnit], p: Vec3, c: f64) -> f64 {
    let (mut wsum, mut tsum) = (0.0, 0.0);
    for s in subs {
        let r = (p - s.pos).norm();
        let w = (s.gain / r).powi(2);
        wsum += w;
        tsum += w * (r / c + s.delay);
    }
    tsum / wsum.max(1e-30)
}

/// Frequencies that sample the pass band of the subwoofers, each with the
/// magnitude of the sub filter as its weight.
fn sub_band(sub_filter: &Cascade, fs: f64, crossover_hz: f64) -> Vec<(f64, f64)> {
    let n = ((1.6 * crossover_hz - 16.0) / 2.0).ceil().max(8.0) as usize;
    (0..=n)
        .map(|i| {
            let f = 16.0 + 2.0 * i as f64;
            (f, sub_filter.response(f, fs).norm())
        })
        .collect()
}

/// Largest value of `score` over `lo…hi`: a grid of `step`, then a finer one
/// around the best point.
fn argmax(lo: f64, hi: f64, step: f64, score: impl Fn(f64) -> f64) -> f64 {
    let scan = |lo: f64, hi: f64, step: f64| {
        let n = ((hi - lo) / step).ceil().max(1.0) as usize;
        (0..=n)
            .map(|i| lo + (hi - lo) * i as f64 / n as f64)
            .map(|t| (score(t), t))
            .fold(
                (f64::NEG_INFINITY, lo),
                |a, b| if b.0 > a.0 { b } else { a },
            )
            .1
    };
    let coarse = scan(lo, hi, step);
    scan(
        (coarse - step).max(lo),
        (coarse + step).min(hi),
        step / 20.0,
    )
}

/// When a group of subwoofers arrives at `p`: the peak of the envelope of
/// its summed impulse response in the sub band.
///
/// For a single source, or sources that arrive together, this is the
/// arrival time. Where they do not (an arc-delayed line: the ends arrive
/// later than the middle) it follows the part that adds up, which the mean
/// of the individual arrival times does not.
pub fn sub_envelope_arrival(subs: &[SubUnit], p: Vec3, c: f64, band: &[(f64, f64)]) -> f64 {
    let response: Vec<Complex64> = band
        .iter()
        .map(|&(f, w)| subs_pressure(subs, p, f, c) * w)
        .collect();
    let arrival = |s: &SubUnit| (p - s.pos).norm() / c + s.delay;
    let first = subs.iter().map(arrival).fold(f64::INFINITY, f64::min);
    let last = subs.iter().map(arrival).fold(f64::NEG_INFINITY, f64::max);
    argmax(first - 0.004, last + 0.004, 0.0005, |t| {
        band.iter()
            .zip(&response)
            .fold(Complex64::new(0.0, 0.0), |acc, (&(f, _), r)| {
                acc + r * Complex64::from_polar(1.0, 2.0 * PI * f * t)
            })
            .norm_sqr()
    })
}

/// The delay of group `b` relative to group `a` (negative: `a` is the one
/// to delay) at which the two add up best at `p`: the largest energy of
/// their sum over the sub band, searched within one period of the middle of
/// the band around the delay that lets them arrive together.
///
/// Arrival times alone do not align two subwoofer systems: a gradient
/// (cardioid) block and an arc-delayed line each have a phase response of
/// their own, and what counts is that the two are in phase where they
/// overlap.
pub fn sub_sum_delay(a: &[SubUnit], b: &[SubUnit], p: Vec3, c: f64, band: &[(f64, f64)]) -> f64 {
    // Only the cross term of |A + B e^{-jwd}|^2 depends on the delay.
    let cross: Vec<Complex64> = band
        .iter()
        .map(|&(f, w)| subs_pressure(a, p, f, c) * subs_pressure(b, p, f, c).conj() * (w * w))
        .collect();
    let together = sub_envelope_arrival(a, p, c, band) - sub_envelope_arrival(b, p, c, band);
    let (wsum, fsum) = band.iter().fold((0.0, 0.0), |acc, &(f, w)| {
        (acc.0 + w * w, acc.1 + w * w * f)
    });
    let period = wsum / fsum.max(1e-30);
    argmax(together - period, together + period, 0.0005, |d| {
        band.iter()
            .zip(&cross)
            .map(|(&(f, _), x)| (x * Complex64::from_polar(1.0, 2.0 * PI * f * d)).re)
            .sum()
    })
}

/// Coherent direct-field pressure of a set of elements at `p` (no room).
pub fn elements_pressure(elements: &[Element], p: Vec3, f: f64, c: f64) -> Complex64 {
    let w = 2.0 * PI * f;
    elements.iter().fold(Complex64::new(0.0, 0.0), |acc, e| {
        let v = p - e.pos;
        let r = v.norm().max(0.05);
        let a = e.gain * e.directivity(v / r, f, c) / r;
        acc + Complex64::from_polar(a, -w * (r / c + e.delay))
    })
}

/// As [`elements_pressure`], including air absorption.
pub fn elements_pressure_air(
    elements: &[Element],
    p: Vec3,
    f: f64,
    c: f64,
    atm: &Atmosphere,
) -> Complex64 {
    let w = 2.0 * PI * f;
    let alpha = atm.absorption_db_per_m(f);
    elements.iter().fold(Complex64::new(0.0, 0.0), |acc, e| {
        let v = p - e.pos;
        let r = v.norm().max(0.05);
        let a = e.gain * e.directivity(v / r, f, c) / r * 10f64.powf(-alpha * r / 20.0);
        acc + Complex64::from_polar(a, -w * (r / c + e.delay))
    })
}

/// Coherent direct-field pressure of a set of elements at `p` with the
/// per-curve EQ gains `eq` (indexed by [`Element::eq`]) and, if `atm` is
/// given, air absorption.
pub fn pressure_with(
    elements: &[Element],
    p: Vec3,
    f: f64,
    c: f64,
    atm: Option<&Atmosphere>,
    eq: &[f64],
) -> Complex64 {
    let w = 2.0 * PI * f;
    let alpha = atm.map(|a| a.absorption_db_per_m(f));
    elements.iter().fold(Complex64::new(0.0, 0.0), |acc, e| {
        let v = p - e.pos;
        let r = v.norm().max(0.05);
        let mut a = e.gain * e.directivity(v / r, f, c) / r;
        if let Some(alpha) = alpha {
            a *= 10f64.powf(-alpha * r / 20.0);
        }
        acc + Complex64::from_polar(a * eq[e.eq], -w * (r / c + e.delay))
    })
}

/// Coherent direct-field pressure of the subwoofers at `p` (no room).
pub fn subs_pressure(subs: &[SubUnit], p: Vec3, f: f64, c: f64) -> Complex64 {
    let w = 2.0 * PI * f;
    subs.iter().fold(Complex64::new(0.0, 0.0), |acc, s| {
        let r = (p - s.pos).norm().max(0.05);
        acc + Complex64::from_polar(s.gain / r, -w * (r / c + s.delay))
    })
}

/// Energy-weighted mean arrival time (propagation + electronic delay) of a
/// set of elements at `p`, weighted with their 250 Hz directivity.
pub fn mean_arrival<'a>(elements: impl Iterator<Item = &'a Element>, p: Vec3, c: f64) -> f64 {
    let (mut wsum, mut tsum) = (0.0, 0.0);
    for e in elements {
        let v = p - e.pos;
        let r = v.norm().max(0.05);
        let w = (e.gain * e.directivity(v / r, 250.0, c) / r).powi(2);
        wsum += w;
        tsum += w * (r / c + e.delay);
    }
    tsum / wsum.max(1e-30)
}

/// Far-field pressure (re 1 m, phase re `centre`) of a group of elements in
/// direction `d`.
fn far_field(elements: &[Element], centre: Vec3, d: Vec3, f: f64, c: f64, eq: &[f64]) -> Complex64 {
    let k = 2.0 * PI * f / c;
    elements.iter().fold(Complex64::new(0.0, 0.0), |acc, e| {
        acc + Complex64::from_polar(
            e.gain * e.directivity(d, f, c) * eq[e.eq],
            k * d.dot(e.pos - centre) - 2.0 * PI * f * e.delay,
        )
    })
}

/// Length of the analysis window of the tuning "measurement" at frequency
/// `f`, s: constant relative resolution of 1/24 octave, about 35 periods
/// (0.28 s at 125 Hz, 35 ms at 1 kHz, 4 ms at 8 kHz). Like a transfer-function
/// measurement with frequency-dependent windows it sees the room at low
/// frequencies and little but the direct sound at high frequencies.
pub fn analysis_window(f: f64) -> f64 {
    35.0 / f
}

/// The five positions of the measurement microphone: FOH, a quarter and
/// four fifths of the way down the audience on the centre line, and half way
/// down on either side.
pub fn tuning_points(venue: &Venue) -> [Vec3; 5] {
    let a = &venue.audience;
    let mid = 0.5 * (a.y[0] + a.y[1]);
    let span = a.y[1] - a.y[0];
    [
        Vec3::new(venue.foh.x, venue.foh.y, a.ear_height),
        Vec3::new(0.0, a.y[0] + 0.25 * span, a.ear_height),
        Vec3::new(0.0, a.y[0] + 0.8 * span, a.ear_height),
        Vec3::new(0.45 * a.half_width, mid, a.ear_height),
        Vec3::new(-0.45 * a.half_width, mid, a.ear_height),
    ]
}

/// Time resolution of [`RoomResponse`], s.
const PROBE_DT: f64 = 0.001;
/// Longest analysis window the measurement has to cover, s (40 Hz).
const PROBE_WINDOW: f64 = 0.9;

/// The room as a measurement of the system sees it: the energy that arrives
/// after the direct sound, per octave band and as a function of the time
/// since the direct sound, at every measurement point.
///
/// It is ray-traced in the room that is rendered afterwards, with the same
/// tracer, the same materials and the same kind of source (one far-field
/// pattern per array, the subwoofers with their mirror images in the floor)
/// as the reverberation itself, so the tuning sees the reflections and the
/// reverberation the listener is going to hear, not an estimate of them.
/// The sources are traced without crossover and system EQ; these scale the
/// energy afterwards, frequency by frequency.
struct RoomResponse {
    centers: Vec<f64>,
    /// `cum[point][band][bin]`: energy that has arrived by the end of the
    /// bin, in the units of the direct sound (`|p|²`, 1/r² for a unit source).
    cum: Vec<Vec<Vec<f64>>>,
}

impl RoomResponse {
    /// A room that returns nothing: the system as it would measure in the
    /// open, for placing and checking a rig without tracing the room.
    fn none(oct: &BandSet, points: usize) -> RoomResponse {
        RoomResponse {
            centers: oct.centers.clone(),
            cum: vec![vec![vec![0.0]; oct.len()]; points],
        }
    }

    /// Trace `sources` (position and far-field power pattern of each) to
    /// every one of `points`. The window of a point starts with the first
    /// direct sound that reaches it.
    fn measure(
        room: &Room,
        oct: &BandSet,
        c: f64,
        points: &[Vec3],
        sources: &[(Vec3, Balloon)],
        seed: u64,
    ) -> RoomResponse {
        let mats = OctaveMaterials::new(room, oct);
        let nb = oct.len();
        let bins = (PROBE_WINDOW / PROBE_DT).ceil() as usize + 1;
        let t0: Vec<f64> = points
            .iter()
            .map(|&p| {
                sources
                    .iter()
                    .map(|(s, _)| (p - *s).norm() / c)
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        // Every reflection of every ray contributes (diffuse rain), so the
        // energy inside a window is known to a few percent from about ten
        // thousand contributions: few rays where the walls are close.
        let free_path = (4.0 * room.volume() / room.surface_area()).max(0.5);
        let per_ray = (PROBE_WINDOW * c / free_path).max(1.0);
        let rays = ((12_000.0 / per_ray).ceil() as usize).clamp(250, 1500);
        let rays = (rays / sources.len().max(1)).max(150);
        let jobs: Vec<(usize, usize)> = (0..points.len())
            .flat_map(|p| (0..sources.len()).map(move |s| (p, s)))
            .collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 8)
            .min(jobs.len().max(1));
        let traced: Vec<(usize, raytrace::Histogram)> = std::thread::scope(|sc| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let (next, jobs, mats, t0) = (&next, &jobs, &mats, &t0);
                    sc.spawn(move || {
                        let mut out = Vec::new();
                        loop {
                            let j = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if j >= jobs.len() {
                                break;
                            }
                            let (p, s) = jobs[j];
                            let (pos, balloon) = &sources[s];
                            let params = TraceParams {
                                n_rays: rays,
                                max_time: t0[p] + PROBE_WINDOW,
                                bin_dt: PROBE_DT,
                                c,
                                seed: seed ^ (0x7E57_0000 + j as u64),
                                active_bands: nb,
                            };
                            out.push((
                                j,
                                raytrace::trace(room, mats, *pos, balloon, points[p], &params),
                            ));
                        }
                        out
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().expect("room measurement thread"))
                .collect()
        });
        // Added up in the order of the jobs, whatever thread traced them.
        let mut hists: Vec<Option<raytrace::Histogram>> = jobs.iter().map(|_| None).collect();
        for (j, h) in traced {
            hists[j] = Some(h);
        }
        let mut cum = vec![vec![vec![0.0; bins]; nb]; points.len()];
        for (j, h) in hists.into_iter().enumerate() {
            let h = h.expect("every job traced");
            let p = jobs[j].0;
            let first = (t0[p] / PROBE_DT).floor() as usize;
            for (b, acc) in cum[p].iter_mut().enumerate() {
                let data = h.band(b);
                for (i, v) in acc.iter_mut().enumerate() {
                    if let Some(e) = data.get(first + i) {
                        *v += e;
                    }
                }
            }
        }
        for point in cum.iter_mut() {
            for band in point.iter_mut() {
                let mut sum = 0.0;
                for v in band.iter_mut() {
                    sum += *v;
                    *v = sum;
                }
            }
        }
        RoomResponse {
            centers: oct.centers.clone(),
            cum,
        }
    }

    /// Energy at measurement point `point` inside the analysis window of
    /// frequency `f`, for a source spectrum of one (interpolated between the
    /// octave bands).
    fn at(&self, point: usize, f: f64) -> f64 {
        let bin = (analysis_window(f) / PROBE_DT) as usize;
        let bands = &self.cum[point];
        let value = |b: usize| bands[b][bin.min(bands[b].len() - 1)];
        let nb = self.centers.len();
        if f <= self.centers[0] {
            return value(0);
        }
        if f >= self.centers[nb - 1] {
            return value(nb - 1);
        }
        let i = (0..nb - 1)
            .find(|&i| f < self.centers[i + 1])
            .unwrap_or(nb - 2);
        let w = (f / self.centers[i]).log2() / (self.centers[i + 1] / self.centers[i]).log2();
        value(i) * (1.0 - w) + value(i + 1) * w
    }

    /// As [`RoomResponse::at`], averaged over all measurement points.
    fn mean(&self, f: f64) -> f64 {
        (0..self.cum.len()).map(|p| self.at(p, f)).sum::<f64>() / self.cum.len().max(1) as f64
    }
}

/// Exponents of the horizontal pattern towards `−right` and `+right`;
/// `outer` is +1 if the side facing away from the centre line is `+right`,
/// −1 if it is `−right` and 0 for a cabinet on the centre line.
fn horizontal_exponents(cab: &CabinetModel, outer: f64) -> [f64; 2] {
    if cab.asymmetry_deg == 0.0 || outer == 0.0 {
        let n = cd_exponent(cab.coverage_deg);
        return [n, n];
    }
    let inner = cd_exponent(cab.coverage_deg - 2.0 * cab.asymmetry_deg);
    let outward = cd_exponent(cab.coverage_deg + 2.0 * cab.asymmetry_deg);
    if outer > 0.0 {
        [inner, outward]
    } else {
        [outward, inner]
    }
}

/// Place the cabinets of one hang (rigging point `top`, azimuth `az`,
/// cabinet elevations `tilts`). Returns the elements and, for each, the
/// index of its cabinet (a constant-curvature cabinet is several elements).
pub(crate) fn place_array(
    cabs: &[&CabinetModel],
    top: Vec3,
    az: f64,
    tilts: &[f64],
    outer: f64,
    room: &Room,
    what: &str,
) -> Result<(Vec<Element>, Vec<usize>), SceneError> {
    let (sa, ca) = az.sin_cos();
    let right = Vec3::new(ca, -sa, 0.0);
    let mut q = top;
    let mut out = Vec::with_capacity(tilts.len());
    let mut cab_of = Vec::with_capacity(tilts.len());
    for (ci, (cab, &e)) in cabs.iter().zip(tilts).enumerate() {
        let n_cd = horizontal_exponents(cab, outer);
        // The arc of a constant-curvature cabinet: flat segments of at most 3°.
        let segments = if cab.kind == CabinetKind::Curved {
            ((cab.vertical_deg / 3.0).ceil() as usize).max(2)
        } else {
            1
        };
        let (h, n_v, h_fill) = match cab.kind {
            CabinetKind::Point => (cab.height, cd_exponent(cab.vertical_deg), 0.0),
            _ => (cab.height / segments as f64, 0.0, cab.fill),
        };
        for j in 0..segments {
            let tilt = if segments == 1 {
                e
            } else {
                e + (0.5 - (j as f64 + 0.5) / segments as f64) * cab.vertical_deg.to_radians()
            };
            let (se, ce) = tilt.sin_cos();
            let fwd = Vec3::new(sa * ce, ca * ce, se);
            let up = Vec3::new(-sa * se, -ca * se, ce);
            let pos = q - up * (h / 2.0);
            q -= up * h;
            out.push(Element {
                pos,
                fwd,
                up,
                right,
                h_eff: h * h_fill,
                n_cd,
                n_v,
                lf_a: cab.lf_cardioid,
                cd_freq: cab.cd_freq,
                gain: 1.0 / segments as f64,
                delay: 0.0,
                eq: 0,
            });
            cab_of.push(ci);
        }
    }
    for e in &out {
        ensure!(
            room.contains(e.pos, 0.1),
            "{what}: element at ({:.1}, {:.1}, {:.1}) is outside the room (check trim height / position)",
            e.pos.x,
            e.pos.y,
            e.pos.z
        );
    }
    ensure!(
        q.z > room.floor_height(q.x, q.y) + 0.3,
        "{what} reaches the floor (bottom at {:.2} m)",
        q.z
    );
    Ok((out, cab_of))
}

fn tilts_from(top_tilt: f64, splays: &[f64]) -> Vec<f64> {
    let mut tilts = vec![top_tilt];
    for s in splays {
        tilts.push(tilts.last().unwrap() - s);
    }
    tilts
}

/// Third-octave band levels (dB) of a response averaged over `points`, plus
/// the reverberant energy `room_energy(band)`.
fn band_levels(
    third: &BandSet,
    points: &[Vec3],
    resp: impl Fn(Vec3, f64) -> Complex64,
    room_energy: impl Fn(usize) -> f64,
) -> Vec<f64> {
    let nb = third.len();
    let mut lvl = Vec::with_capacity(nb);
    for b in 0..nb {
        let fsmp = third.sample_points(b, 7);
        let mut e = 0.0;
        for &p in points {
            for &f in &fsmp {
                e += resp(p, f).norm_sqr();
            }
        }
        let e = e / (fsmp.len() * points.len()) as f64 + room_energy(b);
        lvl.push(10.0 * e.max(1e-30).log10());
    }
    lvl
}

/// Indices of the bands the levels are referred to (250 Hz – 2 kHz).
fn reference_bands(third: &BandSet) -> Vec<usize> {
    (0..third.len())
        .filter(|&b| (250.0..=2000.0).contains(&third.centers[b]))
        .collect()
}

/// 1-2-1 smoothing over third-octave bands.
fn smooth_bands(v: &mut [f64]) {
    let nb = v.len();
    let prev = v.to_vec();
    for b in 0..nb {
        let l = prev[b.saturating_sub(1)];
        let r = prev[(b + 1).min(nb - 1)];
        v[b] = 0.25 * l + 0.5 * prev[b] + 0.25 * r;
    }
}

/// Target-curve EQ (third-octave, dB, normalised to 0 dB in 250 Hz – 2 kHz)
/// from the direct-sound response averaged over measurement `points`, plus
/// the reverberant energy `room_energy(band)` the measurement window sees.
fn design_eq(
    third: &BandSet,
    points: &[Vec3],
    f_lo: f64,
    target: &dyn Fn(f64) -> f64,
    resp: impl Fn(Vec3, f64) -> Complex64,
    room_energy: impl Fn(usize) -> f64,
) -> Vec<f64> {
    let nb = third.len();
    let lvl = band_levels(third, points, resp, room_energy);
    let in_ref = reference_bands(third);
    let reference = in_ref.iter().map(|&b| lvl[b]).sum::<f64>() / in_ref.len().max(1) as f64;
    let first = (0..nb).find(|&b| third.centers[b] >= f_lo).unwrap_or(0);
    let mut corr: Vec<f64> = (0..nb)
        .map(|b| {
            let bb = b.max(first);
            (reference + target(third.centers[bb]) - lvl[bb]).clamp(-12.0, 15.0)
        })
        .collect();
    // Smooth (1-2-1 over third-octave bands, twice) to keep the EQ gentle.
    for _ in 0..2 {
        smooth_bands(&mut corr);
    }
    // Normalise to 0 dB in the reference band (levels are set elsewhere).
    let norm = in_ref.iter().map(|&b| corr[b]).sum::<f64>() / in_ref.len().max(1) as f64;
    corr.iter_mut().for_each(|v| *v -= norm);
    corr
}

/// The EQ curves that exist before the system EQ: the band limits of the
/// cabinets and the array processing. Curve 0 is flat.
struct EqBank {
    centers: Vec<f64>,
    curves: Vec<Vec<f64>>,
    cabinets: Vec<(u64, u64, usize)>,
    cache: std::cell::RefCell<Vec<(u64, std::rc::Rc<[f64]>)>>,
}

impl EqBank {
    fn new(centers: &[f64]) -> EqBank {
        EqBank {
            centers: centers.to_vec(),
            curves: vec![Vec::new()],
            cabinets: Vec::new(),
            cache: Default::default(),
        }
    }

    fn add(&mut self, curve: Vec<f64>) -> usize {
        self.cache.borrow_mut().clear();
        self.curves.push(curve);
        self.curves.len() - 1
    }

    /// Curve of a cabinet's band limits relative to the reference cabinet
    /// (whose HF corner is part of the system's top filter).
    fn cabinet(&mut self, cab: &CabinetModel, reference: &CabinetModel) -> usize {
        if cab.lf_corner_hz == 0.0 && cab.hf_corner_hz == reference.hf_corner_hz {
            return 0;
        }
        let key = (cab.lf_corner_hz.to_bits(), cab.hf_corner_hz.to_bits());
        if let Some(hit) = self.cabinets.iter().find(|k| (k.0, k.1) == key) {
            return hit.2;
        }
        let curve = self
            .centers
            .iter()
            .map(|&f| {
                (20.0 * (cab.band_magnitude(f) / reference.hf_magnitude(f)).log10()).max(-60.0)
            })
            .collect();
        let id = self.add(curve);
        self.cabinets.push((key.0, key.1, id));
        id
    }

    fn gain(&self, id: usize, f: f64) -> f64 {
        let curve = &self.curves[id];
        if curve.is_empty() {
            return 1.0;
        }
        10f64.powf(interp_logf(&self.centers, curve, f) / 20.0)
    }

    /// Amplitude gains of all curves at `f`.
    fn gains(&self, f: f64) -> std::rc::Rc<[f64]> {
        let key = f.to_bits();
        if let Some(hit) = self.cache.borrow().iter().find(|e| e.0 == key) {
            return hit.1.clone();
        }
        let g: std::rc::Rc<[f64]> = (0..self.curves.len()).map(|i| self.gain(i, f)).collect();
        let mut cache = self.cache.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.push((key, g.clone()));
        g
    }
}

/// Sum of two EQ curves (an empty curve is flat).
fn add_curves(a: &[f64], b: &[f64]) -> Vec<f64> {
    if b.is_empty() {
        a.to_vec()
    } else if a.is_empty() {
        b.to_vec()
    } else {
        a.iter().zip(b).map(|(x, y)| x + y).collect()
    }
}

/// A hang of the front system while it is being tuned.
struct Hang {
    array: Array,
    /// Plan position and aim of the hang.
    x0: f64,
    y0: f64,
    az: f64,
    /// Horizontal distance at which the hang's part of the audience begins.
    min_near: f64,
    beside_stage: bool,
    /// Cabinet index of each element, and whether all cabinets are line elements.
    cab_of: Vec<usize>,
    all_line: bool,
    /// The cabinets differ from the main hang's.
    other_cabinet: bool,
}

impl Hang {
    fn profile(&self, room: &Room, venue: &Venue) -> Profile {
        Profile::sample_with(
            room,
            venue,
            self.x0,
            self.y0,
            self.az,
            self.min_near,
            self.beside_stage,
        )
    }

    fn zone(&self, room: &Room, venue: &Venue) -> [Vec3; 3] {
        let prof = self.profile(room, venue);
        [0.25, 0.5, 0.8].map(|f| prof.point(self.x0, self.y0, self.az, f))
    }
}

/// Whether a main hang with programme gains `mix` is a time and level
/// reference for a system on side `side` (−1 left, 0 centre, +1 right).
fn same_side(side: f64, mix: [f64; 2]) -> bool {
    if side < 0.0 {
        mix[0] >= mix[1]
    } else if side > 0.0 {
        mix[1] >= mix[0]
    } else {
        true
    }
}

/// What a fill or a delay tower is made as loud as (see `resolve_rig`).
#[derive(Clone, Copy)]
enum Level {
    /// One main hang at FOH: the rule of 0.3, kept for the towers of a
    /// left/right system.
    OneHang,
    /// The fraction `share` of what the main hangs deliver together at FOH,
    /// for a system with programme gains `mix`.
    OfSystem { share: f64, mix: [f64; 2] },
}

/// The main hang that is the reference of a system on side `side`: the
/// outermost one on that side (for the centre line the first one), so that
/// left and right systems refer to mirror images of each other.
fn reference_hang(hangs: &[Hang], side: f64) -> Option<&Hang> {
    let is_ref = |h: &&Hang| h.array.kind == ArrayKind::Main && same_side(side, h.array.mix);
    if side > 0.0 {
        hangs.iter().rev().find(is_ref)
    } else {
        hangs.iter().find(is_ref)
    }
}

/// Place every element and subwoofer and tune the system.
pub fn resolve_rig(
    rig: &Rig,
    venue: &Venue,
    room: &Room,
    fs: f64,
    atm: &Atmosphere,
) -> Result<ResolvedRig, SceneError> {
    resolve(rig, venue, room, fs, atm, true)
}

/// [`resolve_rig`] without the measurement of the room: the same placement
/// of every element, the same splay angles and delays and every check that
/// can reject a rig, several times faster. The system EQ and the level of
/// the subwoofers are those of the system in the open, not the ones a
/// rendering will use. For validating a scene and for fitting a rig to a
/// venue, where only the geometry and the errors matter.
pub fn place_rig(
    rig: &Rig,
    venue: &Venue,
    room: &Room,
    fs: f64,
    atm: &Atmosphere,
) -> Result<ResolvedRig, SceneError> {
    resolve(rig, venue, room, fs, atm, false)
}

fn resolve(
    rig: &Rig,
    venue: &Venue,
    room: &Room,
    fs: f64,
    atm: &Atmosphere,
    measure_room: bool,
) -> Result<ResolvedRig, SceneError> {
    rig.validate()?;
    let c = atm.speed_of_sound();
    let t = &rig.tuning;
    let third = BandSet::third_octaves(fs);
    let target = |f: f64| t.target_db(f);
    let m = &rig.main;
    let mut bank = EqBank::new(&third.centers);

    #[allow(clippy::too_many_arguments)]
    let build = |bank: &mut EqBank,
                 kind: ArrayKind,
                 label: String,
                 cabs: &[&CabinetModel],
                 (x0, y0, trim): (f64, f64, f64),
                 az: f64,
                 outer: f64,
                 splay: &Splay,
                 gain_db: f64,
                 mix: [f64; 2],
                 what: &str|
     -> Result<Hang, SceneError> {
        let beside_stage = kind == ArrayKind::FarSide;
        // The first rows belong to the front fills, if there are any: the
        // main hangs need not bend down to them.
        let min_near = match (&rig.front_fills, kind) {
            (Some(ff), ArrayKind::Main) => (ff.y + 5.0 - y0).max(0.0),
            _ => 0.0,
        };
        let prof = || Profile::sample_with(room, venue, x0, y0, az, min_near, beside_stage);
        let (tilt, splays) = design_hang(cabs, trim, splay, &prof);
        let (mut elements, cab_of) = place_array(
            cabs,
            Vec3::new(x0, y0, trim),
            az,
            &tilts_from(tilt, &splays),
            outer,
            room,
            what,
        )?;
        let g = 10f64.powf(gain_db / 20.0);
        for (e, &ci) in elements.iter_mut().zip(&cab_of) {
            if kind != ArrayKind::Main {
                e.gain *= g;
            }
            e.eq = bank.cabinet(cabs[ci], &m.cabinet);
        }
        Ok(Hang {
            array: Array {
                kind,
                label,
                cabinet: cabs[0].name.clone(),
                mix,
                elements,
                eq_db: Vec::new(),
                cabinets: cabs.len(),
                top_tilt_deg: tilt.to_degrees(),
                splays_deg: splays.iter().map(|s| s.to_degrees()).collect(),
                delay_ms: 0.0,
                gain_db,
                circuits_db: Vec::new(),
            },
            x0,
            y0,
            az,
            min_near,
            beside_stage,
            cab_of,
            all_line: cabs.iter().all(|c| c.kind == CabinetKind::Line),
            other_cabinet: cabs.iter().any(|c| !c.same_sound(&m.cabinet)),
        })
    };
    let sides = [(-1.0, [1.0, 0.0], "L"), (1.0, [0.0, 1.0], "R")];
    let mut hangs: Vec<Hang> = Vec::new();

    // ---- Main hangs --------------------------------------------------------
    let mut main_cabs: Vec<&CabinetModel> = vec![&m.cabinet; m.cabinets];
    if let Some(d) = &m.downfill {
        main_cabs.extend(std::iter::repeat(&d.cabinet).take(d.cabinets));
    }
    for i in 0..m.hangs {
        // Position of the hang across the stage, −1 (left) … +1 (right).
        let p = if m.hangs == 1 {
            0.0
        } else {
            -1.0 + 2.0 * i as f64 / (m.hangs - 1) as f64
        };
        // Toe-in rotates each hang towards the centre line.
        let az = -p * m.toe_in_deg.to_radians();
        let label = match m.hangs {
            1 => "main C".to_string(),
            2 => format!("main {}", sides[i].2),
            n => format!("main {}/{n}", i + 1),
        };
        let outer = if p == 0.0 { 0.0 } else { p.signum() };
        hangs.push(build(
            &mut bank,
            ArrayKind::Main,
            label,
            &main_cabs,
            (p * m.x, m.y, m.trim_height),
            az,
            outer,
            &m.splay,
            0.0,
            pan_mix(m.hangs, i),
            "line array",
        )?);
    }
    // ---- Side hangs and 270° hangs -----------------------------------------
    let side_specs = [
        (&rig.side, ArrayKind::Side, "side", "side hang"),
        (&rig.far_side, ArrayKind::FarSide, "270", "270° hang"),
    ];
    for (spec, kind, name, what) in side_specs {
        if let Some(sd) = spec {
            let cabs: Vec<&CabinetModel> = vec![&sd.cabinet; sd.cabinets];
            for (sx, mix, tag) in sides {
                hangs.push(build(
                    &mut bank,
                    kind,
                    format!("{name} {tag}"),
                    &cabs,
                    (sx * sd.x, sd.y, sd.trim_height),
                    sx * sd.outward_deg.to_radians(),
                    sx,
                    &sd.splay,
                    sd.gain_db,
                    mix,
                    what,
                )?);
            }
        }
    }

    let hf = m.cabinet.hf_corner_hz.min(0.45 * fs);
    let top_filter = lr4_highpass(fs, t.crossover_hz).then(butter_lowpass(fs, hf, 2));
    let sub_filter = lr4_lowpass(fs, t.crossover_hz).then(butter_highpass(fs, t.sub_low_cut_hz, 4));

    // ---- Subwoofers ----------------------------------------------------------
    let mut subs = sub_units(&rig.subs, c);
    for s in &subs {
        ensure!(
            room.contains(s.pos, 0.05),
            "subwoofer at ({:.1}, {:.1}) is outside the room",
            s.pos.x,
            s.pos.y
        );
    }
    let foh = venue.foh;
    let mut flown_sub_delay = 0.0;
    if let Some(spec) = &rig.flown_subs {
        let mut flown = flown_units(spec, c);
        let lowest =
            flown.iter().map(|u| u.pos.z).fold(f64::INFINITY, f64::min) - 0.5 * spec.unit_height;
        ensure!(
            lowest > room.floor_height(spec.x, spec.y) + 0.3,
            "flown subs reach the floor (bottom at {lowest:.2} m)"
        );
        for s in &flown {
            ensure!(
                room.contains(s.pos, 0.05),
                "flown subs at ({:.1}, {:.1}, {:.1}) are outside the room",
                s.pos.x,
                s.pos.y,
                s.pos.z
            );
        }
        // Ground and flown subs are aligned with each other at FOH first:
        // delayed against each other until their sum is largest.
        let d = sub_sum_delay(
            &subs,
            &flown,
            foh,
            c,
            &sub_band(&sub_filter, fs, t.crossover_hz),
        );
        if d >= 0.0 {
            flown.iter_mut().for_each(|u| u.delay += d);
        } else {
            subs.iter_mut().for_each(|u| u.delay -= d);
        }
        flown_sub_delay = d;
        subs.extend(flown);
    }

    // ---- Array processing ----------------------------------------------------
    // Each amplifier circuit of a line array gets its own level and EQ, so
    // that the level falls evenly from the first row to the last and the
    // air absorption of the long throws is made up for.
    if let Some(proc) = &t.processing {
        for h in hangs.iter_mut() {
            let n_circuits = h.array.cabinets.div_ceil(proc.cabinets_per_circuit);
            if !h.all_line || n_circuits < 2 {
                continue;
            }
            let prof = h.profile(room, venue);
            let circuits: Vec<Vec<Element>> = (0..n_circuits)
                .map(|z| {
                    h.array
                        .elements
                        .iter()
                        .zip(&h.cab_of)
                        .filter(|(_, &ci)| ci / proc.cabinets_per_circuit == z)
                        .map(|(e, _)| e.clone())
                        .collect()
                })
                .collect();
            let points = processing::audience_points(&prof, h.x0, h.y0, h.az, 20);
            let curves = processing::uniform_coverage(
                &third,
                &circuits,
                &points,
                h.array.centroid(),
                c,
                atm,
                proc,
                &|f| bank.gains(f),
            );
            h.array.circuits_db = curves
                .iter()
                .map(|curve| processing::mid_gain_db(&third, curve))
                .collect();
            // New curves: circuit + cabinet band limits.
            let mut ids: Vec<(usize, usize, usize)> = Vec::new();
            for (e, &ci) in h.array.elements.iter_mut().zip(&h.cab_of) {
                let z = ci / proc.cabinets_per_circuit;
                let id = match ids.iter().find(|k| (k.0, k.1) == (z, e.eq)) {
                    Some(k) => k.2,
                    None => {
                        let curve = add_curves(&curves[z], &bank.curves[e.eq]);
                        let id = bank.add(curve);
                        ids.push((z, e.eq, id));
                        id
                    }
                };
                e.eq = id;
            }
        }
    }
    let n_front = hangs.len();
    // Band limits of the cabinets of the fills and towers.
    let fill_pre = rig
        .front_fills
        .as_ref()
        .map(|ff| bank.cabinet(&ff.cabinet, &m.cabinet));
    let tower_pre: Vec<usize> = rig
        .delays
        .iter()
        .map(|d| bank.cabinet(&d.cabinet, &m.cabinet))
        .collect();

    // ---- Time alignment of subs and tops at FOH -----------------------------
    // The front system as it plays a mono programme.
    let mut front: Vec<Element> = hangs
        .iter()
        .flat_map(|h| {
            let w = h.array.mix[0] + h.array.mix[1];
            h.array.elements.iter().map(move |e| {
                let mut e = e.clone();
                e.gain *= w;
                e
            })
        })
        .collect();
    let tau_top = mean_arrival(front.iter(), foh, c);
    // Subwoofers that do not all arrive together (an arc-delayed line, flown
    // and ground subs) are timed by the part that adds up.
    let spread = rig.flown_subs.is_some()
        || matches!(
            rig.subs,
            SubLayout::Broadside { arc_deg, .. } | SubLayout::CardioidBroadside { arc_deg, .. }
                if arc_deg > 0.0
        );
    let tau_sub = if spread {
        sub_envelope_arrival(&subs, foh, c, &sub_band(&sub_filter, fs, t.crossover_hz))
    } else {
        sub_arrival(&subs, foh, c)
    };
    let (mut sub_delay, mut top_delay) = (0.0, 0.0);
    if t.align_at_foh {
        let d = tau_top - tau_sub;
        if d >= 0.0 {
            sub_delay = d;
        } else {
            top_delay = -d;
        }
    }
    subs.iter_mut().for_each(|s| s.delay += sub_delay);
    front.iter_mut().for_each(|e| e.delay = top_delay);

    // ---- The room, as the measurement sees it --------------------------------
    // Five audience positions, like a system engineer with a measurement
    // microphone. What the microphone picks up is the direct sound plus
    // the part of the reflections and the reverberation that falls into a
    // frequency-dependent analysis window (see `analysis_window`): at low
    // frequencies the room is part of the response, at high frequencies
    // only the direct sound counts. The room's part is ray-traced in the
    // room that is rendered (see `RoomResponse`).
    let a = &venue.audience;
    let points = tuning_points(venue);
    let oct = BandSet::octaves(fs);
    let (front_room, sub_room) = if measure_room {
        // One source per hang, as it plays a mono programme (hangs are far
        // apart: their reflections add in energy).
        let front_sources: Vec<(Vec3, Balloon)> = hangs
            .iter()
            .filter(|h| h.array.mix[0] + h.array.mix[1] != 0.0)
            .map(|h| {
                let w = h.array.mix[0] + h.array.mix[1];
                let at = h.array.centroid();
                let balloon = Balloon::compute(&oct, 19, 36, 2, |d, f| {
                    far_field(&h.array.elements, at, d, f, c, &bank.gains(f)) * w
                });
                (at, balloon)
            })
            .collect();
        let front_room = RoomResponse::measure(room, &oct, c, &points, &front_sources, 0x700F);
        let sub_centre = subs.iter().fold(Vec3::ZERO, |a, u| a + u.pos) / subs.len() as f64;
        // Each sub radiates together with its mirror image in the floor into
        // the upper half-space (half-space loading: up to twice the free-air
        // power).
        let sub_images: Vec<(Vec3, usize)> = subs
            .iter()
            .map(|u| {
                let z0 = room.floor_height(u.pos.x, u.pos.y);
                (
                    Vec3::new(u.pos.x, u.pos.y, 2.0 * z0 - u.pos.z),
                    room.material_at(crate::geometry::Surface::Floor, u.pos),
                )
            })
            .collect();
        let sub_balloon = Balloon::compute(&oct, 19, 36, 2, |d, f| {
            if d.z < 0.0 {
                return Complex64::new(0.0, 0.0);
            }
            let k = 2.0 * PI * f / c;
            subs.iter()
                .zip(&sub_images)
                .fold(Complex64::new(0.0, 0.0), |acc, (u, (image, mat))| {
                    let delay = -2.0 * PI * f * u.delay;
                    let reflection = (1.0 - room.materials[*mat].alpha(f)).max(0.0).sqrt();
                    acc + Complex64::from_polar(u.gain, k * d.dot(u.pos - sub_centre) + delay)
                        + Complex64::from_polar(
                            u.gain * reflection,
                            k * d.dot(*image - sub_centre) + delay,
                        )
                })
        });
        let sub_room = RoomResponse::measure(
            room,
            &oct,
            c,
            &points[..1],
            &[(sub_centre, sub_balloon)],
            0x50B5,
        );
        (front_room, sub_room)
    } else {
        (
            RoomResponse::none(&oct, points.len()),
            RoomResponse::none(&oct, 1),
        )
    };

    // ---- System EQ of the front system --------------------------------------
    // The response averaged over the five positions is corrected towards
    // the target curve. The loudspeakers are measured as they are, without
    // the crossover (which then adds up flat with the subwoofers), from
    // just below the crossover frequency upwards: a room that answers
    // loudly in the low-mids gets them cut. This also compensates the line
    // array's low-frequency coupling and the air absorption of long throws.
    let f_lo = 1.6 * t.crossover_hz;
    let f_lo_front = 0.8 * t.crossover_hz;
    let front_eq = design_eq(
        &third,
        &points,
        f_lo_front,
        &target,
        |p, f| pressure_with(&front, p, f, c, Some(atm), &bank.gains(f)),
        |b| {
            let fsmp = third.sample_points(b, 3);
            fsmp.iter().map(|&f| front_room.mean(f)).sum::<f64>() / fsmp.len() as f64
        },
    );
    let eq_gain = |eq: &[f64], f: f64| 10f64.powf(interp_logf(&third.centers, eq, f) / 20.0);

    // ---- Phase alignment at the crossover ------------------------------------
    // Arrival-time alignment is only a first guess: the summed array and a
    // cardioid sub block have their own phase at the crossover frequency (a
    // gradient pair alone adds ~90°). Like a transfer-function measurement,
    // nudge the delay (within half a period) until subs and tops are in
    // phase at FOH.
    let shift = |delta: f64,
                 sub_delay: &mut f64,
                 top_delay: &mut f64,
                 subs: &mut [SubUnit],
                 front: &mut [Element]| {
        let mut new_sub = *sub_delay + delta;
        if new_sub < 0.0 {
            *top_delay -= new_sub;
            new_sub = 0.0;
            front.iter_mut().for_each(|e| e.delay = *top_delay);
        }
        subs.iter_mut()
            .for_each(|s| s.delay += new_sub - *sub_delay);
        *sub_delay = new_sub;
    };
    if t.align_at_foh {
        // No single frequency stands for the whole crossover: a sub array
        // has a spread of arrival times, the hangs of a frontal system
        // interfere at FOH, and where the sub array is wide for its distance
        // the phase at the crossover frequency alone can pick a delay a
        // whole period away from the best one. The system is aligned on
        // what the phase match is for: the largest sum of subs and tops
        // over the region where both play, within one period of the first
        // guess.
        let fx = t.crossover_hz;
        let cross: Vec<(f64, Complex64)> = (0..)
            .map(|i| 0.6 * fx + 2.0 * i as f64)
            .take_while(|&f| f <= 1.6 * fx)
            .map(|f| {
                let pt = pressure_with(&front, foh, f, c, None, &bank.gains(f))
                    * top_filter.response(f, fs)
                    * eq_gain(&front_eq, f);
                let ps = subs_pressure(&subs, foh, f, c) * sub_filter.response(f, fs);
                (f, pt * ps.conj())
            })
            .collect();
        let delta = argmax(-1.0 / fx, 1.0 / fx, 0.0005, |d| {
            cross
                .iter()
                .map(|&(f, x)| (x * Complex64::from_polar(1.0, 2.0 * PI * f * d)).re)
                .sum()
        });
        shift(delta, &mut sub_delay, &mut top_delay, &mut subs, &mut front);
    }
    // User offset on top of the automatic alignment.
    if t.sub_delay_offset_ms != 0.0 {
        shift(
            t.sub_delay_offset_ms / 1000.0,
            &mut sub_delay,
            &mut top_delay,
            &mut subs,
            &mut front,
        );
    }

    // ---- Subwoofer level ---------------------------------------------------------
    // Balanced as it is measured in the room at FOH: the direct sound and
    // what the room adds inside the analysis window (`RoomResponse`).
    // Omnidirectional subs excite far more reverberation than line arrays
    // aimed at the audience, so in a live room they need less gain than in
    // the open air.
    let top_freqs = [200.0, 250.0, 315.0, 400.0];
    let sub_freqs = [40.0, 45.0, 50.0, 56.0, 63.0, 71.0];
    // The floor reflection of a subwoofer standing on the floor is part of
    // the source (half-space loading: up to +6 dB) and is not in the room
    // measurement, which starts from the pair. Every other reflection is.
    let floor = |pos: Vec3, f: f64| -> (Vec3, f64) {
        let z0 = room.min.z;
        let mirrored = Vec3::new(foh.x, foh.y, 2.0 * z0 - foh.z);
        let t = (pos.z - z0) / ((pos.z - z0) + (foh.z - z0)).max(1e-9);
        let hit = Vec3::new(pos.x + (foh.x - pos.x) * t, pos.y + (foh.y - pos.y) * t, z0);
        let m = room.material_at(crate::geometry::Surface::Floor, hit);
        (mirrored, room.materials[m].specular_reflection(f))
    };
    let e_top: f64 = top_freqs
        .iter()
        .map(|&f| {
            let g = bank.gains(f);
            let filters = (top_filter.response(f, fs) * eq_gain(&front_eq, f)).norm_sqr();
            (pressure_with(&front, foh, f, c, None, &g).norm_sqr() + front_room.at(0, f)) * filters
        })
        .sum::<f64>()
        / top_freqs.len() as f64;
    let e_sub: f64 = sub_freqs
        .iter()
        .map(|&f| {
            let w = 2.0 * PI * f;
            let image = subs.iter().fold(Complex64::new(0.0, 0.0), |acc, u| {
                let (mirrored, refl) = floor(u.pos, f);
                let r = (mirrored - u.pos).norm();
                acc + Complex64::from_polar(u.gain * refl / r, -w * (r / c + u.delay))
            });
            ((subs_pressure(&subs, foh, f, c) + image).norm_sqr() + sub_room.at(0, f))
                * sub_filter.response(f, fs).norm_sqr()
        })
        .sum::<f64>()
        / sub_freqs.len() as f64;
    ensure!(
        e_sub > 0.0 && e_top > 0.0,
        "system tuning failed: no energy at FOH"
    );
    let sub_gain = (e_top / e_sub).sqrt() * 10f64.powf(t.sub_level_db / 20.0);
    subs.iter_mut().for_each(|s| s.gain *= sub_gain);

    for h in hangs.iter_mut() {
        h.array
            .elements
            .iter_mut()
            .for_each(|e| e.delay = top_delay);
        h.array.delay_ms = top_delay * 1000.0;
        h.array.eq_db = front_eq.clone();
    }

    // ---- Tonal matching of side hangs built from other cabinets ----------------
    // A shorter hang of smaller cabinets couples less at low frequencies and
    // rolls off differently: its EQ is the system EQ plus the difference
    // between the direct sound of a main hang and its own, each in its zone.
    let shape = |h: &Hang| -> Vec<f64> {
        let zone = h.zone(room, venue);
        let lvl = band_levels(
            &third,
            &zone,
            |p, f| pressure_with(&h.array.elements, p, f, c, Some(atm), &bank.gains(f)),
            |_| 0.0,
        );
        let in_ref = reference_bands(&third);
        let reference = in_ref.iter().map(|&b| lvl[b]).sum::<f64>() / in_ref.len().max(1) as f64;
        lvl.iter().map(|v| v - reference).collect()
    };
    let first_band = (0..third.len())
        .find(|&b| third.centers[b] >= f_lo)
        .unwrap_or(0);
    let matched: Vec<Option<Vec<f64>>> = hangs
        .iter()
        .map(|h| {
            if h.array.kind == ArrayKind::Main || !h.other_cabinet {
                return None;
            }
            let side = if h.x0 < 0.0 { -1.0 } else { 1.0 };
            let main = reference_hang(&hangs, side)?;
            let (own, reference) = (shape(h), shape(main));
            let mut d: Vec<f64> = (0..third.len())
                .map(|b| {
                    let bb = b.max(first_band);
                    (reference[bb] - own[bb]).clamp(-9.0, 9.0)
                })
                .collect();
            for _ in 0..2 {
                smooth_bands(&mut d);
            }
            Some(add_curves(&front_eq, &d))
        })
        .collect();
    for (h, eq) in hangs.iter_mut().zip(matched) {
        if let Some(eq) = eq {
            h.array.eq_db = eq;
        }
    }

    // ---- Front fills and delay towers ------------------------------------------
    // Each is tuned in its own zone on its direct sound alone (these systems
    // are there to restore clarity, not level in the reverberant field): EQ
    // towards the target curve, delay so that the main system arrives first
    // by the Haas margin, and a level that makes it as loud in its zone as
    // the main system is at FOH.
    //
    // "As loud" is meant the way a system is levelled on site, with the
    // same signal in both channels: the powers of the main hangs at FOH
    // added (as they add everywhere but on the exact centre line, where
    // the hangs of a left/right pair arrive in phase), against the power
    // of the fill or tower in its zone. A row of front fills is all its
    // listeners hear, so it is as loud as the whole main system; a pair of
    // towers shares that, each tower half. The towers of a left/right
    // system keep the rule of 0.3 — each as loud as one main hang — which
    // is the same thing for a pair.
    let mids = [500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0];
    // Two octaves in steps of 1/24 octave: enough to average over the comb
    // of several loudspeakers that play the same signal.
    let dense: Vec<f64> = (0..=48)
        .map(|i| 500.0 * 2f64.powf(i as f64 / 24.0))
        .collect();
    let foh_ear = Vec3::new(foh.x, foh.y, a.ear_height);
    // Power of the main hangs at FOH for the same signal in both channels.
    let system_power = || -> f64 {
        dense
            .iter()
            .map(|&f| {
                let g = bank.gains(f);
                hangs[..n_front]
                    .iter()
                    .filter(|h| h.array.kind == ArrayKind::Main)
                    .map(|h| {
                        pressure_with(&h.array.elements, foh_ear, f, c, Some(atm), &g).norm_sqr()
                            * (h.array.mix[0] + h.array.mix[1]).powi(2)
                    })
                    .sum::<f64>()
                    * eq_gain(&front_eq, f).powi(2)
            })
            .sum()
    };
    let tune = |elements: &mut [Element],
                zone: [Vec3; 3],
                // Where the level is taken (the middle of the zone, or
                // several points for a row of loudspeakers).
                level_at: &[Vec3],
                side: f64,
                haas: f64,
                trim_db: f64,
                level: Level,
                what: &str|
     -> Result<(Vec<f64>, f64, f64), SceneError> {
        let p_ref = zone[1];
        let eq = design_eq(
            &third,
            &zone,
            f_lo,
            &target,
            |p, f| {
                pressure_with(elements, p, f, c, Some(atm), &bank.gains(f))
                    * top_filter.response(f, fs)
            },
            |_| 0.0,
        );
        // The main hang(s) of the same channel are the time reference.
        let reference = |h: &&Hang| h.array.kind == ArrayKind::Main && same_side(side, h.array.mix);
        let t_main = mean_arrival(
            hangs[..n_front]
                .iter()
                .filter(reference)
                .flat_map(|h| h.array.elements.iter()),
            p_ref,
            c,
        );
        let t_own = mean_arrival(elements.iter(), p_ref, c);
        let delay = (t_main - t_own + haas).max(0.0);
        let own = |freqs: &[f64]| -> f64 {
            freqs
                .iter()
                .map(|&f| {
                    let g = bank.gains(f);
                    level_at
                        .iter()
                        .map(|&p| pressure_with(elements, p, f, c, Some(atm), &g).norm_sqr())
                        .sum::<f64>()
                        / level_at.len() as f64
                        * eq_gain(&eq, f).powi(2)
                })
                .sum()
        };
        let (l_main, l_own) = match level {
            Level::OfSystem { share, mix } => (
                share * system_power(),
                own(&dense) * (mix[0] + mix[1]).powi(2),
            ),
            Level::OneHang => {
                let main = reference_hang(&hangs[..n_front], side).expect("a main hang exists");
                let l_main: f64 = mids
                    .iter()
                    .map(|&f| {
                        (pressure_with(
                            &main.array.elements,
                            foh_ear,
                            f,
                            c,
                            Some(atm),
                            &bank.gains(f),
                        ) * eq_gain(&front_eq, f))
                        .norm_sqr()
                    })
                    .sum();
                let l_own: f64 = mids
                    .iter()
                    .map(|&f| {
                        (pressure_with(elements, p_ref, f, c, Some(atm), &bank.gains(f))
                            * eq_gain(&eq, f))
                        .norm_sqr()
                    })
                    .sum();
                (l_main, l_own)
            }
        };
        ensure!(
            l_own > 0.0 && l_main > 0.0,
            "{what} tuning failed: no energy in its zone"
        );
        let gain = (l_main / l_own).sqrt() * 10f64.powf(trim_db / 20.0);
        elements.iter_mut().for_each(|e| {
            e.gain *= gain;
            e.delay = delay;
        });
        Ok((eq, delay, gain))
    };
    let mut satellites: Vec<Array> = Vec::new();

    if let Some(ff) = &rig.front_fills {
        let n = ff.count;
        let xs: Vec<f64> = (0..n)
            .map(|i| {
                if n == 1 {
                    0.0
                } else {
                    (i as f64 / (n - 1) as f64 - 0.5) * ff.span
                }
            })
            .collect();
        let groups: Vec<(Vec<f64>, [f64; 2], f64, &str)> = if ff.stereo {
            vec![
                (xs[..n / 2].to_vec(), [1.0, 0.0], -1.0, "front fills L"),
                (xs[n / 2..].to_vec(), [0.0, 1.0], 1.0, "front fills R"),
            ]
        } else {
            vec![(xs, [0.5, 0.5], 0.0, "front fills")]
        };
        let tilt = ff.tilt_deg.to_radians();
        let up = Vec3::new(0.0, -tilt.sin(), tilt.cos());
        let pre = fill_pre.expect("computed with the front fills");
        for (xs, mix, side, label) in groups {
            let mut elements = Vec::with_capacity(xs.len());
            for &x in &xs {
                let centre = Vec3::new(x, ff.y, room.floor_height(x, ff.y) + ff.height);
                let (mut placed, _) = place_array(
                    &[&ff.cabinet],
                    centre + up * (0.5 * ff.cabinet.height),
                    0.0,
                    &[tilt],
                    0.0,
                    room,
                    "front fill",
                )?;
                placed.iter_mut().for_each(|e| e.eq = pre);
                elements.extend(placed);
            }
            // The zone lies in front of the loudspeaker in the middle of the
            // group; of the two middle ones of an even number, the one
            // nearer the centre line (so that left and right groups mirror
            // each other).
            let k = xs.len();
            let x_ref = if k % 2 == 1 || xs[k / 2].abs() <= xs[k / 2 - 1].abs() {
                xs[k / 2]
            } else {
                xs[k / 2 - 1]
            };
            let zone = [2.5, 4.0, 6.0].map(|d: f64| {
                let y = (ff.y + d).min(room.max.y - 0.5);
                Vec3::new(x_ref, y, room.floor_height(x_ref, y) + a.ear_height)
            });
            // Neighbouring fills play the same signal and interfere, so
            // the level is the average along the row, from half-way to one
            // neighbour to half-way to the other, 4 m in front of it.
            let spacing = if n > 1 { ff.span / (n - 1) as f64 } else { 0.0 };
            let level_at: Vec<Vec3> = (0..32)
                .map(|i| x_ref + spacing * ((i as f64 + 0.5) / 32.0 - 0.5))
                .map(|x| x.clamp(xs[0], xs[k - 1]))
                .map(|x| Vec3::new(x, zone[1].y, room.floor_height(x, zone[1].y) + a.ear_height))
                .collect();
            let (eq, delay, gain) = tune(
                &mut elements,
                zone,
                &level_at,
                side,
                0.0,
                ff.gain_db,
                Level::OfSystem { share: 1.0, mix },
                "front fill",
            )?;
            satellites.push(Array {
                kind: ArrayKind::FrontFill,
                label: label.to_string(),
                cabinet: ff.cabinet.name.clone(),
                mix,
                cabinets: elements.len(),
                elements,
                eq_db: eq,
                top_tilt_deg: ff.tilt_deg,
                splays_deg: Vec::new(),
                delay_ms: delay * 1000.0,
                gain_db: 20.0 * gain.log10(),
                circuits_db: Vec::new(),
            });
        }
    }

    for (ti, spec) in rig.delays.iter().enumerate() {
        let pair: Vec<(f64, [f64; 2], String)> = if spec.x.abs() < 1e-6 {
            vec![(0.0, [0.5, 0.5], format!("delay {}", ti + 1))]
        } else {
            vec![
                (-1.0, [1.0, 0.0], format!("delay {} L", ti + 1)),
                (1.0, [0.0, 1.0], format!("delay {} R", ti + 1)),
            ]
        };
        let cabs: Vec<&CabinetModel> = vec![&spec.cabinet; spec.cabinets];
        let pre = tower_pre[ti];
        let what = format!("delay tower {}", ti + 1);
        ensure!(
            spec.y > venue.stage_depth,
            "{what} stands on the stage (y = {:.1} m, the stage ends at {:.1} m)",
            spec.y,
            venue.stage_depth
        );
        for (sx, mix, label) in pair {
            let az = sx * spec.aim_deg.to_radians();
            let x0 = sx * spec.x.abs();
            let min_near = (0.5 * spec.trim_height).max(4.0);
            let prof = Profile::sample(room, venue, x0, spec.y, az, min_near);
            let (tilt, splays) =
                design_hang(&cabs, spec.trim_height, &spec.splay, &|| prof.clone());
            let (mut elements, _) = place_array(
                &cabs,
                Vec3::new(x0, spec.y, spec.trim_height),
                az,
                &tilts_from(tilt, &splays),
                sx,
                room,
                &what,
            )?;
            elements.iter_mut().for_each(|e| e.eq = pre);
            let zone = [0.25, 0.5, 0.8].map(|f| prof.point(x0, spec.y, az, f));
            let level = if m.hangs == 2 {
                Level::OneHang
            } else if spec.x.abs() < 1e-6 {
                Level::OfSystem { share: 1.0, mix }
            } else {
                Level::OfSystem { share: 0.5, mix }
            };
            let (eq, delay, gain) = tune(
                &mut elements,
                zone,
                &zone[1..2],
                sx,
                spec.haas_ms / 1000.0,
                spec.gain_db,
                level,
                &what,
            )?;
            satellites.push(Array {
                kind: ArrayKind::Delay,
                label,
                cabinet: spec.cabinet.name.clone(),
                mix,
                cabinets: spec.cabinets,
                elements,
                eq_db: eq,
                top_tilt_deg: tilt.to_degrees(),
                splays_deg: splays.iter().map(|s| s.to_degrees()).collect(),
                delay_ms: delay * 1000.0,
                gain_db: 20.0 * gain.log10(),
                circuits_db: Vec::new(),
            });
        }
    }

    // ---- Final EQ curves: system EQ + cabinet band limits + processing ---------
    let mut arrays: Vec<Array> = hangs.into_iter().map(|h| h.array).collect();
    arrays.extend(satellites);
    let mut eqs: Vec<Vec<f64>> = Vec::new();
    for arr in arrays.iter_mut() {
        let mut ids: Vec<(usize, usize)> = Vec::new();
        for e in arr.elements.iter_mut() {
            let id = match ids.iter().find(|k| k.0 == e.eq) {
                Some(k) => k.1,
                None => {
                    eqs.push(add_curves(&arr.eq_db, &bank.curves[e.eq]));
                    ids.push((e.eq, eqs.len() - 1));
                    eqs.len() - 1
                }
            };
            e.eq = id;
        }
    }

    Ok(ResolvedRig {
        arrays,
        subs,
        top_filter,
        sub_filter,
        eq_centers: third.centers.clone(),
        eqs,
        sub_gain_db: 20.0 * sub_gain.log10(),
        sub_trim_db: 0.0,
        sub_low_cut_hz: t.sub_low_cut_hz,
        sub_delay_ms: sub_delay * 1000.0,
        top_delay_ms: top_delay * 1000.0,
        flown_sub_delay_ms: flown_sub_delay * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn straight_array(n: usize, h: f64) -> Vec<Element> {
        (0..n)
            .map(|i| {
                Element::line(
                    Vec3::new(0.0, 0.0, -(i as f64 + 0.5) * h + n as f64 * h / 2.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    Vec3::new(0.0, 0.0, 1.0),
                    h * 0.9,
                    100.0,
                )
            })
            .collect()
    }

    fn band_level(el: &[Element], p: Vec3, f0: f64, c: f64) -> f64 {
        // Third-octave band average of |p|² (31 points).
        let n = 31;
        let mut e = 0.0;
        for i in 0..n {
            let f = f0 * 2f64.powf((i as f64 / (n - 1) as f64 - 0.5) / 3.0);
            e += elements_pressure(el, p, f, c).norm_sqr();
        }
        10.0 * (e / n as f64).log10()
    }

    #[test]
    fn horizontal_coverage_is_minus_6db_at_half_angle() {
        let e = &straight_array(1, 0.35)[0];
        let half = 50f64.to_radians();
        let d = Vec3::new(half.sin(), half.cos(), 0.0);
        let r = e.directivity(d, 8000.0, 343.0)
            / e.directivity(Vec3::new(0.0, 1.0, 0.0), 8000.0, 343.0);
        assert!((20.0 * r.log10() + 6.02).abs() < 0.05);
    }

    /// Least-squares slope of band level versus log2(distance), dB per doubling.
    fn decay_slope(el: &[Element], f0: f64, r0: f64, r1: f64) -> f64 {
        let c = 343.0;
        let n = 25;
        let pts: Vec<(f64, f64)> = (0..n)
            .map(|i| {
                let r = r0 * (r1 / r0).powf(i as f64 / (n - 1) as f64);
                (r.log2(), band_level(el, Vec3::new(0.0, r, 0.0), f0, c))
            })
            .collect();
        let mx = pts.iter().map(|p| p.0).sum::<f64>() / n as f64;
        let my = pts.iter().map(|p| p.1).sum::<f64>() / n as f64;
        let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
        sxy / sxx
    }

    #[test]
    fn line_array_near_field_is_cylindrical_far_field_is_spherical() {
        // A straight 16 x 0.35 m array (L = 5.6 m). At 8 kHz the Fresnel
        // region extends to several hundred metres: there the on-axis level
        // falls by about 3 dB per distance doubling (with Fresnel ripple),
        // far beyond it by 6 dB. Nothing in the model prescribes this; it
        // emerges from the coherent sum of the 16 elements.
        let el = straight_array(16, 0.35);
        let near = decay_slope(&el, 8000.0, 4.0, 64.0);
        assert!(
            (-3.8..=-2.4).contains(&near),
            "near-field slope {near:.2} dB/dd"
        );
        let far = decay_slope(&el, 8000.0, 3000.0, 12000.0);
        assert!((far + 6.02).abs() < 0.15, "far-field slope {far:.2} dB/dd");
        // A single element is a point source beyond its own (short) near field.
        let mut single = straight_array(1, 0.35);
        single[0].pos = Vec3::ZERO;
        let one = decay_slope(&single, 2000.0, 8.0, 64.0);
        assert!((one + 6.02).abs() < 0.1, "single element slope {one:.2}");
    }

    #[test]
    fn cardioid_pair_rejects_rear() {
        let c = 343.0;
        let subs = sub_units(
            &SubLayout::CardioidStacks {
                x: 0.0,
                y: 0.0,
                per_side: 1,
                spacing: 0.0,
                depth: 0.7,
            },
            c,
        );
        for f in [40.0, 63.0, 100.0] {
            let front = subs_pressure(&subs, Vec3::new(0.0, 30.0, SUB_HEIGHT), f, c).norm();
            let back = subs_pressure(&subs, Vec3::new(0.0, -30.0, SUB_HEIGHT), f, c).norm();
            assert!(20.0 * (front / back).log10() > 30.0, "f={f}");
        }
    }

    #[test]
    fn auto_splay_is_progressive() {
        let prof = Profile::flat(8.0, 80.0, 1.6);
        let (tilt, s) = design_splays(14, 0.35, 16.0, &prof, 0.5, 10.0);
        assert!(tilt.to_degrees() < 0.0);
        assert_eq!(s.len(), 13);
        let first: f64 = s[..4].iter().sum();
        let last: f64 = s[s.len() - 4..].iter().sum();
        assert!(
            last > 2.0 * first,
            "J-curve expected: tilt {:.1}, {:?}",
            tilt.to_degrees(),
            s.iter().map(|x| x.to_degrees()).collect::<Vec<_>>()
        );
        for x in &s {
            let d = x.to_degrees() / 0.5;
            assert!((d - d.round()).abs() < 1e-9);
        }
    }

    #[test]
    fn splay_design_follows_a_raked_profile() {
        // Floor to 40 m, then a rake rising 10 m over the next 15 m. The top
        // box must aim at the top of the rake (upwards of the flat-floor aim).
        let s: Vec<f64> = (0..=220).map(|i| i as f64 * 0.25).collect();
        let z: Vec<f64> = s
            .iter()
            .map(|&x| {
                1.6 + if x > 40.0 {
                    (x - 40.0) * 10.0 / 15.0
                } else {
                    0.0
                }
            })
            .collect();
        let raked = Profile {
            s,
            z,
            near: 6.0,
            far: 55.0,
            covered: 49.0,
        };
        let flat = Profile::flat(6.0, 55.0, 1.6);
        let (t_raked, s_raked) = design_splays(12, 0.35, 14.0, &raked, 0.5, 10.0);
        let (t_flat, s_flat) = design_splays(12, 0.35, 14.0, &flat, 0.5, 10.0);
        assert!(t_raked > t_flat + 0.1, "{t_raked} vs {t_flat}");
        // Both cover down to the same near point: the raked design needs
        // more total curvature.
        let (sum_r, sum_f): (f64, f64) = (s_raked.iter().sum(), s_flat.iter().sum());
        assert!(sum_r > sum_f);
    }
}
