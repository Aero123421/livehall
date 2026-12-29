//! Receivers: a binaural head (rigid sphere plus pinna echoes), an ORTF
//! microphone pair (for loudspeaker playback), an omnidirectional
//! measurement microphone and arbitrary pairs of first-order microphones
//! (XY, AB, Blumlein, ambisonic components).
//!
//! Each receiver maps an arrival direction to a per-band gain and delay for
//! each of its two channels, and provides its diffuse-field power response and
//! inter-channel coherence (used to render the late reverberation).
//!
//! The pinna is the structural model of Brown & Duda (IEEE Trans. Speech
//! Audio Process. 6(5), 1998): five echoes whose delays depend on the
//! direction in interaural-polar coordinates,
//! `τ_n = A_n·cos(θ/2)·sin(D_n·(90° − φ)) + B_n` (samples at 44.1 kHz).
//! They add the elevation-dependent spectral cues above ~4 kHz that a bare
//! sphere lacks. The echo gains sum to zero, so the model is transparent at
//! low frequencies. Here the echoes are applied as third-octave magnitudes
//! (roughly the ear's own frequency resolution), with the published
//! coefficients of one listener; the model is defined for the frontal
//! hemisphere and is mirrored for sound from behind.

use crate::bands::{interp_logf, BandSet};
use crate::math::{fibonacci_sphere, Complex64, Vec3};
use crate::sphere::SphereTable;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

fn default_head_radius() -> f64 {
    0.0875
}
fn default_ear_angle() -> f64 {
    100.0
}
fn default_ortf_spacing() -> f64 {
    0.17
}
fn default_ortf_angle() -> f64 {
    55.0
}
fn yes() -> bool {
    true
}

/// Kind of receiver at the listening position.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReceiverKind {
    /// Headphones: rigid spherical head with ears at ±`ear_angle_deg` azimuth
    /// and (optionally) pinna echoes, diffuse-field equalised.
    Binaural {
        #[serde(default = "default_head_radius")]
        head_radius: f64,
        #[serde(default = "default_ear_angle")]
        ear_angle_deg: f64,
        #[serde(default = "yes")]
        pinna: bool,
    },
    /// Loudspeakers: ORTF pair of cardioids (`spacing` m, ±`angle_deg`).
    Ortf {
        #[serde(default = "default_ortf_spacing")]
        spacing: f64,
        #[serde(default = "default_ortf_angle")]
        angle_deg: f64,
    },
    /// One omnidirectional microphone on both channels (measurement).
    Omni,
    /// Any pair of first-order microphones: coincident or spaced stereo
    /// techniques (XY, AB, Blumlein, …) and pairs of ambisonic components.
    Pair { left: Mic, right: Mic },
}

fn one() -> f64 {
    1.0
}

/// A first-order microphone in the listener's frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mic {
    /// Polar pattern `pattern + (1 − pattern)·cosθ`: 1 = omnidirectional,
    /// 0.5 = cardioid, 0 = figure-of-eight.
    pub pattern: f64,
    /// Azimuth of the axis, degrees (0 = straight ahead, positive = left).
    #[serde(default)]
    pub azimuth_deg: f64,
    /// Elevation of the axis, degrees (positive = up).
    #[serde(default)]
    pub elevation_deg: f64,
    /// Capsule position relative to the listening point, m:
    /// `[forward, left, up]`.
    #[serde(default)]
    pub offset: [f64; 3],
    /// Linear gain.
    #[serde(default = "one")]
    pub gain: f64,
}

impl Mic {
    /// A microphone at the listening point with the given pattern and axis.
    pub fn new(pattern: f64, azimuth_deg: f64, elevation_deg: f64) -> Mic {
        Mic {
            pattern,
            azimuth_deg,
            elevation_deg,
            offset: [0.0; 3],
            gain: 1.0,
        }
    }

    /// The same microphone moved `left` metres to the left.
    pub fn at_left(mut self, left: f64) -> Mic {
        self.offset[1] = left;
        self
    }

    /// Unit vector of the axis in world coordinates.
    pub fn axis(&self, frame: &Frame) -> Vec3 {
        let (sa, ca) = self.azimuth_deg.to_radians().sin_cos();
        let (se, ce) = self.elevation_deg.to_radians().sin_cos();
        frame.fwd * (ce * ca) + frame.left * (ce * sa) + frame.up * se
    }

    /// Capsule position relative to the listening point, world coordinates.
    pub fn position(&self, frame: &Frame) -> Vec3 {
        frame.fwd * self.offset[0] + frame.left * self.offset[1] + frame.up * self.offset[2]
    }

    fn is_valid(&self) -> bool {
        (0.0..=1.0).contains(&self.pattern)
            && self.azimuth_deg.is_finite()
            && (-90.0..=90.0).contains(&self.elevation_deg)
            && self.offset.iter().all(|v| v.is_finite() && v.abs() <= 2.0)
            && self.gain.is_finite()
            && self.gain > 0.0
            && self.gain <= 16.0
    }
}

impl Default for ReceiverKind {
    fn default() -> Self {
        ReceiverKind::binaural()
    }
}

impl ReceiverKind {
    pub fn binaural() -> Self {
        ReceiverKind::Binaural {
            head_radius: default_head_radius(),
            ear_angle_deg: default_ear_angle(),
            pinna: true,
        }
    }

    pub fn ortf() -> Self {
        ReceiverKind::Ortf {
            spacing: default_ortf_spacing(),
            angle_deg: default_ortf_angle(),
        }
    }

    /// XY: coincident cardioids at ±45°.
    pub fn xy() -> Self {
        ReceiverKind::Pair {
            left: Mic::new(0.5, 45.0, 0.0),
            right: Mic::new(0.5, -45.0, 0.0),
        }
    }

    /// AB: two omnidirectional microphones 40 cm apart.
    pub fn ab() -> Self {
        ReceiverKind::Pair {
            left: Mic::new(1.0, 0.0, 0.0).at_left(0.2),
            right: Mic::new(1.0, 0.0, 0.0).at_left(-0.2),
        }
    }

    /// Blumlein: coincident figures-of-eight at ±45°.
    pub fn blumlein() -> Self {
        ReceiverKind::Pair {
            left: Mic::new(0.0, 45.0, 0.0),
            right: Mic::new(0.0, -45.0, 0.0),
        }
    }

    /// First-order ambisonic components W and Y (AmbiX: ACN 0 and 1, SN3D).
    pub fn ambisonic_wy() -> Self {
        ReceiverKind::Pair {
            left: Mic::new(1.0, 0.0, 0.0),
            right: Mic::new(0.0, 90.0, 0.0),
        }
    }

    /// First-order ambisonic components Z and X (AmbiX: ACN 2 and 3, SN3D).
    pub fn ambisonic_zx() -> Self {
        ReceiverKind::Pair {
            left: Mic::new(0.0, 0.0, 90.0),
            right: Mic::new(0.0, 0.0, 0.0),
        }
    }

    pub fn is_valid(&self) -> bool {
        match *self {
            ReceiverKind::Binaural {
                head_radius,
                ear_angle_deg,
                ..
            } => (0.05..=0.15).contains(&head_radius) && (60.0..=120.0).contains(&ear_angle_deg),
            ReceiverKind::Ortf { spacing, angle_deg } => {
                (0.0..=1.0).contains(&spacing) && (0.0..=90.0).contains(&angle_deg)
            }
            ReceiverKind::Omni => true,
            ReceiverKind::Pair { left, right } => left.is_valid() && right.is_valid(),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ReceiverKind::Binaural { .. } => "binaural",
            ReceiverKind::Ortf { .. } => "stereo",
            ReceiverKind::Omni => "omni",
            ReceiverKind::Pair { .. } => "microphone pair",
        }
    }
}

/// Listener orientation (orthonormal basis).
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub fwd: Vec3,
    pub left: Vec3,
    pub up: Vec3,
}

impl Frame {
    /// `yaw_deg = 0` faces the stage (−y); positive yaw turns to the right.
    pub fn from_yaw(yaw_deg: f64) -> Frame {
        let (s, c) = yaw_deg.to_radians().sin_cos();
        Frame {
            fwd: Vec3::new(s, -c, 0.0),
            left: Vec3::new(-c, -s, 0.0),
            up: Vec3::new(0.0, 0.0, 1.0),
        }
    }
}

/// Brown–Duda pinna events: `(ρ, A, B, D)`, delays in samples at 44.1 kHz.
pub const PINNA_EVENTS: [(f64, f64, f64, f64); 5] = [
    (0.5, 1.0, 2.0, 1.0),
    (-1.0, 5.0, 4.0, 0.5),
    (0.5, 5.0, 7.0, 0.5),
    (-0.25, 5.0, 11.0, 0.5),
    (0.25, 5.0, 13.0, 0.5),
];

/// Delays (s) of the five pinna events for lateral angle `theta_deg`
/// (0° = median plane) and polar elevation `phi_deg` (−90° … 90°).
pub fn pinna_delays(theta_deg: f64, phi_deg: f64) -> [f64; 5] {
    let ct = (theta_deg.to_radians() / 2.0).cos();
    PINNA_EVENTS
        .map(|(_, a, b, d)| (a * ct * (d * (90.0 - phi_deg)).to_radians().sin() + b) / 44100.0)
}

/// Pinna transfer function at frequency `f`.
pub fn pinna_response(f: f64, theta_deg: f64, phi_deg: f64) -> Complex64 {
    let taus = pinna_delays(theta_deg, phi_deg);
    let mut h = Complex64::new(1.0, 0.0);
    for (ev, tau) in PINNA_EVENTS.iter().zip(taus) {
        h += Complex64::from_polar(ev.0, -2.0 * PI * f * tau);
    }
    h
}

const PIN_STEP: f64 = 5.0;
const PIN_NT: usize = 19; // lateral angle 0…90°
const PIN_NP: usize = 37; // polar elevation −90…90°

/// Lateral angle and (front-back folded) polar elevation of direction `u`.
#[inline]
fn pinna_angles(frame: &Frame, u: Vec3) -> (f64, f64) {
    let theta = u.dot(frame.left).abs().min(1.0).asin().to_degrees();
    let mut phi = u.dot(frame.up).atan2(u.dot(frame.fwd)).to_degrees();
    if phi > 90.0 {
        phi = 180.0 - phi;
    } else if phi < -90.0 {
        phi = -180.0 - phi;
    }
    (theta, phi)
}

/// Precomputed receiver response for a band set.
pub struct ReceiverModel {
    pub kind: ReceiverKind,
    c: f64,
    centers: Vec<f64>,
    /// Binaural only: sphere magnitude and delay per band × 181 angles.
    mag: Vec<f64>,
    delay: Vec<f64>,
    /// Pinna magnitude per band × lateral × polar (empty if disabled).
    pinna: Vec<f64>,
    /// Diffuse-field equalisation gain per band.
    df_gain: Vec<f64>,
}

/// Diffuse-field statistics per band.
#[derive(Clone, Debug)]
pub struct Diffuse {
    pub centers: Vec<f64>,
    /// Diffuse-field power response of each channel.
    pub power: [Vec<f64>; 2],
    /// Real part of the normalised cross-spectrum (coherence) between channels.
    pub coherence: Vec<f64>,
}

impl Diffuse {
    /// `(power_l, power_r, coherence)` interpolated at frequency `f`.
    pub fn at(&self, f: f64) -> (f64, f64, f64) {
        (
            interp_logf(&self.centers, &self.power[0], f),
            interp_logf(&self.centers, &self.power[1], f),
            interp_logf(&self.centers, &self.coherence, f).clamp(-1.0, 1.0),
        )
    }
}

impl ReceiverModel {
    pub fn new(kind: ReceiverKind, bands: &BandSet, c: f64) -> ReceiverModel {
        let nb = bands.len();
        let mut model = ReceiverModel {
            kind,
            c,
            centers: bands.centers.clone(),
            mag: Vec::new(),
            delay: Vec::new(),
            pinna: Vec::new(),
            df_gain: vec![1.0; nb],
        };
        if let ReceiverKind::Binaural {
            head_radius: a,
            pinna,
            ..
        } = kind
        {
            let table = SphereTable::global();
            model.mag = vec![0.0; nb * 181];
            model.delay = vec![0.0; nb * 181];
            for b in 0..nb {
                let pts = bands.sample_points(b, 8);
                let mu_c = 2.0 * PI * bands.centers[b] * a / c;
                for k in 0..181 {
                    let psi = k as f64;
                    let p2: f64 = pts
                        .iter()
                        .map(|&f| table.lookup(2.0 * PI * f * a / c, psi).0.powi(2))
                        .sum::<f64>()
                        / pts.len() as f64;
                    model.mag[b * 181 + k] = p2.sqrt();
                    model.delay[b * 181 + k] = table.delay(mu_c, psi, a, c);
                }
            }
            if pinna {
                model.pinna = vec![1.0; nb * PIN_NT * PIN_NP];
                // The echoes are shorter than 0.5 ms: below 500 Hz the pinna
                // filter is unity within 0.1 dB.
                let active: Vec<(usize, Vec<f64>)> = (0..nb)
                    .filter(|&b| bands.upper[b] >= 500.0)
                    .map(|b| (b, bands.sample_points(b, 8)))
                    .collect();
                for it in 0..PIN_NT {
                    for ip in 0..PIN_NP {
                        let (th, ph) = (it as f64 * PIN_STEP, ip as f64 * PIN_STEP - 90.0);
                        let taus = pinna_delays(th, ph);
                        for (b, pts) in &active {
                            let p2: f64 = pts
                                .iter()
                                .map(|&f| {
                                    let w = -2.0 * PI * f;
                                    let mut h = Complex64::new(1.0, 0.0);
                                    for (k, ev) in PINNA_EVENTS.iter().enumerate() {
                                        h += Complex64::from_polar(ev.0, w * taus[k]);
                                    }
                                    h.norm_sqr()
                                })
                                .sum::<f64>()
                                / pts.len() as f64;
                            model.pinna[(b * PIN_NT + it) * PIN_NP + ip] = p2.sqrt();
                        }
                    }
                }
            }
            // Diffuse-field equalisation (the usual reference for headphone
            // playback): unit power averaged over all directions.
            let frame = Frame::from_yaw(0.0);
            let dirs = fibonacci_sphere(3000);
            let mut g = [vec![0.0; nb], vec![0.0; nb]];
            let mut d = g.clone();
            let mut acc = vec![0.0; nb];
            for u in &dirs {
                model.response(&frame, *u, &mut g, &mut d);
                for b in 0..nb {
                    acc[b] += g[0][b] * g[0][b];
                }
            }
            model.df_gain = acc
                .iter()
                .map(|e| 1.0 / (e / dirs.len() as f64).max(1e-30).sqrt())
                .collect();
        }
        model
    }

    pub fn bands(&self) -> usize {
        self.centers.len()
    }

    /// Gain and delay (s) per channel and band for sound arriving from unit
    /// direction `u` (pointing from the listener towards the source).
    pub fn response(
        &self,
        frame: &Frame,
        u: Vec3,
        gain: &mut [Vec<f64>; 2],
        delay: &mut [Vec<f64>; 2],
    ) {
        let nb = self.centers.len();
        match self.kind {
            ReceiverKind::Binaural { ear_angle_deg, .. } => {
                let (s, c) = ear_angle_deg.to_radians().sin_cos();
                let ears = [
                    frame.fwd * c + frame.left * s,
                    frame.fwd * c - frame.left * s,
                ];
                for (ch, ear) in ears.iter().enumerate() {
                    let psi = u.dot(*ear).clamp(-1.0, 1.0).acos().to_degrees();
                    let k = (psi as usize).min(179);
                    let t = psi - k as f64;
                    for b in 0..nb {
                        let i = b * 181 + k;
                        gain[ch][b] =
                            (self.mag[i] * (1.0 - t) + self.mag[i + 1] * t) * self.df_gain[b];
                        delay[ch][b] = self.delay[i] * (1.0 - t) + self.delay[i + 1] * t;
                    }
                }
                if !self.pinna.is_empty() {
                    // The pinna filter depends on the direction relative to
                    // the median plane only, so it is the same for both ears.
                    let (theta, phi) = pinna_angles(frame, u);
                    let ft = (theta / PIN_STEP).clamp(0.0, (PIN_NT - 1) as f64);
                    let fp = ((phi + 90.0) / PIN_STEP).clamp(0.0, (PIN_NP - 1) as f64);
                    let (it, ip) = ((ft as usize).min(PIN_NT - 2), (fp as usize).min(PIN_NP - 2));
                    let (tt, tp) = (ft - it as f64, fp - ip as f64);
                    for b in 0..nb {
                        let at = |i: usize, j: usize| self.pinna[(b * PIN_NT + i) * PIN_NP + j];
                        let lo = at(it, ip) * (1.0 - tp) + at(it, ip + 1) * tp;
                        let hi = at(it + 1, ip) * (1.0 - tp) + at(it + 1, ip + 1) * tp;
                        let p = lo * (1.0 - tt) + hi * tt;
                        gain[0][b] *= p;
                        gain[1][b] *= p;
                    }
                }
            }
            ReceiverKind::Ortf { spacing, angle_deg } => {
                let (s, c) = angle_deg.to_radians().sin_cos();
                let axes = [
                    frame.fwd * c + frame.left * s,
                    frame.fwd * c - frame.left * s,
                ];
                let pos = [frame.left * (spacing / 2.0), frame.left * (-spacing / 2.0)];
                for ch in 0..2 {
                    let g = 0.5 * (1.0 + u.dot(axes[ch]));
                    let d = -pos[ch].dot(u) / self.c;
                    gain[ch][..nb].fill(g);
                    delay[ch][..nb].fill(d);
                }
            }
            ReceiverKind::Omni => {
                for ch in 0..2 {
                    gain[ch][..nb].fill(1.0);
                    delay[ch][..nb].fill(0.0);
                }
            }
            ReceiverKind::Pair { left, right } => {
                for (ch, mic) in [left, right].iter().enumerate() {
                    let g = mic.gain * (mic.pattern + (1.0 - mic.pattern) * u.dot(mic.axis(frame)));
                    let d = -mic.position(frame).dot(u) / self.c;
                    gain[ch][..nb].fill(g);
                    delay[ch][..nb].fill(d);
                }
            }
        }
    }

    /// Diffuse-field statistics (numerical integration over the sphere).
    pub fn diffuse(&self) -> Diffuse {
        let nb = self.centers.len();
        let dirs = fibonacci_sphere(2000);
        let frame = Frame::from_yaw(0.0);
        let mut g: [Vec<f64>; 2] = [vec![0.0; nb], vec![0.0; nb]];
        let mut d: [Vec<f64>; 2] = [vec![0.0; nb], vec![0.0; nb]];
        let mut pl = vec![0.0; nb];
        let mut pr = vec![0.0; nb];
        let mut cross = vec![Complex64::new(0.0, 0.0); nb];
        for u in &dirs {
            self.response(&frame, *u, &mut g, &mut d);
            for b in 0..nb {
                let w = 2.0 * PI * self.centers[b];
                let hl = Complex64::from_polar(g[0][b], -w * d[0][b]);
                let hr = Complex64::from_polar(g[1][b], -w * d[1][b]);
                pl[b] += hl.norm_sqr();
                pr[b] += hr.norm_sqr();
                cross[b] += hl * hr.conj();
            }
        }
        let n = dirs.len() as f64;
        let coherence = (0..nb)
            .map(|b| {
                let den = (pl[b] * pr[b]).sqrt();
                if den > 0.0 {
                    (cross[b].re / den).clamp(-1.0, 1.0)
                } else {
                    1.0
                }
            })
            .collect();
        Diffuse {
            centers: self.centers.clone(),
            power: [
                pl.iter().map(|v| v / n).collect(),
                pr.iter().map(|v| v / n).collect(),
            ],
            coherence,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(kind: ReceiverKind) -> (ReceiverModel, BandSet) {
        let bands = BandSet::third_octaves(48000.0);
        (ReceiverModel::new(kind, &bands, 343.0), bands)
    }

    #[test]
    fn ambisonic_pairs_encode_direction_with_sn3d_gains() {
        let f = Frame::from_yaw(0.0);
        let (wy, bands) = model(ReceiverKind::ambisonic_wy());
        let (zx, _) = model(ReceiverKind::ambisonic_zx());
        let mut g = [vec![0.0; bands.len()], vec![0.0; bands.len()]];
        let mut d = g.clone();
        let (az, el) = (35f64.to_radians(), 20f64.to_radians());
        let u = f.fwd * (el.cos() * az.cos()) + f.left * (el.cos() * az.sin()) + f.up * el.sin();
        wy.response(&f, u, &mut g, &mut d);
        assert!((g[0][5] - 1.0).abs() < 1e-12, "W");
        assert!((g[1][5] - az.sin() * el.cos()).abs() < 1e-12, "Y");
        assert!(d[0][5] == 0.0 && d[1][5] == 0.0, "coincident");
        zx.response(&f, u, &mut g, &mut d);
        assert!((g[0][5] - el.sin()).abs() < 1e-12, "Z");
        assert!((g[1][5] - az.cos() * el.cos()).abs() < 1e-12, "X");
        // From the right, Y is negative.
        wy.response(&f, f.left * -1.0, &mut g, &mut d);
        assert!((g[1][5] + 1.0).abs() < 1e-12);
        // Diffuse field: W has power 1, first-order components 1/3, and the
        // components are uncorrelated.
        let dwy = wy.diffuse();
        let dzx = zx.diffuse();
        assert!((dwy.power[0][5] - 1.0).abs() < 1e-9);
        for p in [dwy.power[1][5], dzx.power[0][5], dzx.power[1][5]] {
            assert!((p - 1.0 / 3.0).abs() < 2e-3, "{p}");
        }
        assert!(dwy.coherence[5].abs() < 2e-3 && dzx.coherence[5].abs() < 2e-3);
    }

    #[test]
    fn spaced_omnis_decorrelate_with_frequency_like_a_sinc() {
        let (ab, bands) = model(ReceiverKind::ab());
        let d = ab.diffuse();
        for f in [100.0, 400.0, 1000.0] {
            let b = bands.band_of(f);
            let x = 2.0 * PI * bands.centers[b] * 0.4 / 343.0;
            assert!((d.coherence[b] - x.sin() / x).abs() < 0.02, "{f} Hz");
        }
        assert!(ReceiverKind::xy().is_valid() && ReceiverKind::blumlein().is_valid());
        let bad = ReceiverKind::Pair {
            left: Mic::new(1.5, 0.0, 0.0),
            right: Mic::new(0.5, 0.0, 0.0),
        };
        assert!(!bad.is_valid());
    }

    #[test]
    fn frame_is_orthonormal_and_faces_stage() {
        let f = Frame::from_yaw(0.0);
        assert!((f.fwd - Vec3::new(0.0, -1.0, 0.0)).norm() < 1e-12);
        // Facing the stage, house left (−x) is on the listener's left.
        assert!((f.left - Vec3::new(-1.0, 0.0, 0.0)).norm() < 1e-12);
        let f = Frame::from_yaw(37.0);
        assert!(f.fwd.dot(f.left).abs() < 1e-12);
        assert!((f.fwd.norm() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn binaural_left_source_is_louder_and_earlier_on_left() {
        let (r, bands) = model(ReceiverKind::binaural());
        let f = Frame::from_yaw(0.0);
        let mut g = [vec![0.0; bands.len()], vec![0.0; bands.len()]];
        let mut d = g.clone();
        r.response(&f, f.left, &mut g, &mut d);
        let b4k = bands.band_of(4000.0);
        assert!(g[0][b4k] > 2.0 * g[1][b4k]);
        assert!(d[0][b4k] < d[1][b4k]);
        let b100 = bands.band_of(100.0);
        assert!((g[0][b100] / g[1][b100] - 1.0).abs() < 0.15);
    }

    #[test]
    fn diffuse_coherence_behaves() {
        let (r, _) = model(ReceiverKind::binaural());
        let df = r.diffuse();
        // Coherent at low frequency, nearly incoherent at high frequency.
        assert!(df.at(50.0).2 > 0.9);
        assert!(df.at(4000.0).2.abs() < 0.2);
        // Diffuse-field equalised: unity diffuse power in every band.
        for f in [100.0, 1000.0, 8000.0, 12500.0] {
            assert!((df.at(f).0 - 1.0).abs() < 0.03, "{f}: {}", df.at(f).0);
        }
        // Omni: fully coherent, unity power.
        let o = model(ReceiverKind::Omni).0.diffuse();
        assert!((o.at(1000.0).0 - 1.0).abs() < 1e-12 && (o.at(1000.0).2 - 1.0).abs() < 1e-12);
        // Cardioid diffuse power = 1/3.
        let c = model(ReceiverKind::ortf()).0.diffuse();
        assert!((c.at(1000.0).0 - 1.0 / 3.0).abs() < 0.01);
    }

    #[test]
    fn pinna_is_transparent_at_low_frequency_and_elevation_dependent_above() {
        // The echo gains sum to zero: unity at DC.
        assert!((pinna_response(1.0, 20.0, 10.0).norm() - 1.0).abs() < 1e-3);
        for th in [0.0, 30.0, 60.0] {
            for ph in [-40.0, 0.0, 40.0, 80.0] {
                let db = 20.0 * pinna_response(300.0, th, ph).norm().log10();
                assert!(db.abs() < 0.2, "theta {th} phi {ph}: {db}");
            }
        }
        // Above 5 kHz the spectrum changes with elevation: compare the band
        // gains of a source straight ahead with one 45° up.
        let (with, bands) = model(ReceiverKind::binaural());
        let (without, _) = model(ReceiverKind::Binaural {
            head_radius: 0.0875,
            ear_angle_deg: 100.0,
            pinna: false,
        });
        let f = Frame::from_yaw(0.0);
        let up45 = (f.fwd + f.up).normalized();
        let nb = bands.len();
        let mut g0 = [vec![0.0; nb], vec![0.0; nb]];
        let mut g1 = g0.clone();
        let mut d = g0.clone();
        let spread = |m: &ReceiverModel,
                      g0: &mut [Vec<f64>; 2],
                      g1: &mut [Vec<f64>; 2],
                      d: &mut [Vec<f64>; 2]| {
            m.response(&f, f.fwd, g0, d);
            m.response(&f, up45, g1, d);
            (bands.band_of(5000.0)..nb)
                .map(|b| (20.0 * (g1[0][b] / g0[0][b]).log10()).abs())
                .fold(0.0, f64::max)
        };
        let s_with = spread(&with, &mut g0, &mut g1, &mut d);
        let s_without = spread(&without, &mut g0, &mut g1, &mut d);
        assert!(s_with > 3.0, "pinna elevation cue only {s_with:.1} dB");
        assert!(
            s_without < 1.5,
            "sphere alone should barely change: {s_without:.1} dB"
        );
        // Left/right symmetry is preserved in the median plane.
        with.response(&f, up45, &mut g0, &mut d);
        for b in 0..nb {
            assert!((g0[0][b] - g0[1][b]).abs() < 1e-9);
        }
    }
}
