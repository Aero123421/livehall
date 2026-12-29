//! Wave-based low-frequency solution for rectangular rooms.
//!
//! Below the Schroeder frequency a room does not behave statistically: the
//! bass is carried by individual standing waves, and the level of each note
//! depends on where the subwoofers and the listener stand. Geometric
//! acoustics cannot describe this, so for small rooms the lowest bands are
//! computed from the modal expansion of the wave equation instead.
//!
//! With eigenfunctions `ψ_n(r) = Π cos(n_i π u_i / L_i)`, the pressure at `r`
//! for a point source at `r_s` (free-field response `e^{-jkR}/R`) is
//!
//! ```text
//! G(r, r_s, p) = Σ_n  K_n ψ_n(r) ψ_n(r_s) / (p² + 2 δ_n p + ω_n²),
//! K_n = 4π c² / (V Λ_n),      p = σ + jω   (complex frequency)
//! ```
//!
//! The damping `δ_n` of every mode follows from the wall materials through
//! first-order perturbation theory (Morse & Bolt): `δ_n = c/(2VΛ_n) ∫ ξ ψ_n² dS`
//! with the specific wall admittance `ξ` obtained by inverting Paris' formula
//! for the random-incidence absorption coefficient. Material regions (the
//! audience area on the floor) enter through the surface integral, so a mode
//! with a pressure maximum over the audience is damped more than one with a
//! node there. The uniform mode `n = (0,0,0)` (the room acting as a pressure
//! chamber) is included with its wall damping.
//!
//! Everything is evaluated at complex frequencies `p = σ + jω` (an
//! exponential time window): the inverse FFT then has no wrap-around error
//! even for weakly damped modes, and electronic delays, crossover filters
//! and the zero-phase band-splitting filters all have exact counterparts.

use crate::air::Atmosphere;
use crate::geometry::{Room, SURFACES};
use crate::math::{Complex64, Vec3};
use std::f64::consts::PI;

/// One room mode.
#[derive(Clone, Copy, Debug)]
pub struct Mode {
    /// Wavenumber components `n_i π / L_i`.
    pub k: [f64; 3],
    /// Undamped angular eigenfrequency.
    pub omega: f64,
    /// Amplitude decay rate (1/s).
    pub delta: f64,
    /// `4π c² / (V Λ_n)`.
    pub gain: f64,
}

/// Specific admittance `ξ` of a locally reacting wall with random-incidence
/// absorption coefficient `alpha` (Paris' formula, inverted numerically):
/// `α = 8ξ [1 + ξ/(1+ξ) − 2ξ ln(1 + 1/ξ)]`.
pub fn admittance_from_alpha(alpha: f64) -> f64 {
    let paris = |x: f64| 8.0 * x * (1.0 + x / (1.0 + x) - 2.0 * x * (1.0 + 1.0 / x).ln());
    // The formula peaks at α ≈ 0.951 (ξ ≈ 0.64): more absorption is not
    // reachable with a real admittance.
    const XI_MAX: f64 = 0.638;
    if alpha <= 0.0 {
        return 0.0;
    }
    if alpha >= paris(XI_MAX) {
        return XI_MAX;
    }
    let (mut lo, mut hi) = (0.0, XI_MAX);
    for _ in 0..50 {
        let mid = 0.5 * (lo + hi);
        if paris(mid) < alpha {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// The modes of a rectangular room up to a frequency limit.
#[derive(Clone, Debug)]
pub struct ModalRoom {
    pub origin: Vec3,
    pub size: Vec3,
    pub c: f64,
    pub modes: Vec<Mode>,
}

/// `∫ cos²(k u) du` over `[a, b]`.
#[inline]
fn cos2_integral(k: f64, a: f64, b: f64) -> f64 {
    if k == 0.0 {
        b - a
    } else {
        0.5 * (b - a) + ((2.0 * k * b).sin() - (2.0 * k * a).sin()) / (4.0 * k)
    }
}

impl ModalRoom {
    fn enumerate(size: Vec3, c: f64, f_max: f64) -> Vec<([usize; 3], f64)> {
        let kmax = 2.0 * PI * f_max / c;
        let lim = |l: f64| (kmax * l / PI).floor() as usize;
        let mut v = Vec::new();
        for nx in 0..=lim(size.x) {
            for ny in 0..=lim(size.y) {
                for nz in 0..=lim(size.z) {
                    let k2 = (nx as f64 * PI / size.x).powi(2)
                        + (ny as f64 * PI / size.y).powi(2)
                        + (nz as f64 * PI / size.z).powi(2);
                    if k2 <= kmax * kmax {
                        v.push(([nx, ny, nz], c * k2.sqrt()));
                    }
                }
            }
        }
        v.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        v
    }

    /// Modes up to `f_max` with the same decay rate `delta` for every mode
    /// (`delta = 0`: rigid walls).
    pub fn uniform(origin: Vec3, size: Vec3, c: f64, f_max: f64, delta: f64) -> ModalRoom {
        let volume = size.x * size.y * size.z;
        let modes = Self::enumerate(size, c, f_max)
            .into_iter()
            .map(|(n, omega)| {
                let lambda: f64 = n.iter().map(|&i| if i == 0 { 1.0 } else { 0.5 }).product();
                Mode {
                    k: [
                        n[0] as f64 * PI / size.x,
                        n[1] as f64 * PI / size.y,
                        n[2] as f64 * PI / size.z,
                    ],
                    omega,
                    delta,
                    gain: 4.0 * PI * c * c / (volume * lambda),
                }
            })
            .collect();
        ModalRoom {
            origin,
            size,
            c,
            modes,
        }
    }

    /// Modes of a box-shaped `room` up to `f_max`, damped by its materials
    /// and by the air.
    pub fn new(room: &Room, atm: &Atmosphere, f_max: f64) -> ModalRoom {
        assert!(room.is_box(), "the modal solution needs a rectangular room");
        let c = atm.speed_of_sound();
        let size = room.size();
        let mut mr = Self::uniform(room.min, size, c, f_max, 0.0);
        let volume = size.x * size.y * size.z;
        // Material index of every cell of a G×G grid on each of the six faces.
        const G: usize = 24;
        let mut cell_mat = vec![0usize; 6 * G * G];
        for s in SURFACES {
            let (ua, va) = s.uv_axes();
            let a = s.axis();
            for i in 0..G {
                for j in 0..G {
                    let mut p = room.min;
                    p.set(
                        ua,
                        room.min.get(ua) + (i as f64 + 0.5) / G as f64 * size.get(ua),
                    );
                    p.set(
                        va,
                        room.min.get(va) + (j as f64 + 0.5) / G as f64 * size.get(va),
                    );
                    p.set(
                        a,
                        if s.is_max() {
                            room.max.get(a)
                        } else {
                            room.min.get(a)
                        },
                    );
                    cell_mat[(s.index() * G + i) * G + j] = room.material_at(s, p);
                }
            }
        }
        let nm = room.materials.len();
        let mut xi = vec![0.0; nm];
        let mut cell_int = [[0.0f64; G]; 3];
        let mut per_mat = vec![0.0; nm];
        for m in mr.modes.iter_mut() {
            let f = m.omega / (2.0 * PI);
            for (x, mat) in xi.iter_mut().zip(&room.materials) {
                *x = admittance_from_alpha(mat.alpha(f));
            }
            // ∫ cos² over each grid cell, per axis.
            for a in 0..3 {
                let l = size.get(a);
                for (i, v) in cell_int[a].iter_mut().enumerate() {
                    *v = cos2_integral(
                        m.k[a],
                        i as f64 / G as f64 * l,
                        (i + 1) as f64 / G as f64 * l,
                    );
                }
            }
            // ∫ ξ ψ² dS: on a face normal to axis a, ψ² = cos²·cos² of the
            // two in-plane axes (cos² = 1 on the wall itself).
            per_mat.iter_mut().for_each(|v| *v = 0.0);
            for s in SURFACES {
                let (ua, va) = s.uv_axes();
                let base = s.index() * G * G;
                for i in 0..G {
                    let iu = cell_int[ua][i];
                    for j in 0..G {
                        per_mat[cell_mat[base + i * G + j]] += iu * cell_int[va][j];
                    }
                }
            }
            let integral: f64 = per_mat.iter().zip(&xi).map(|(a, x)| a * x).sum();
            let lambda = m.gain.recip() * 4.0 * PI * c * c / volume;
            m.delta =
                c / (2.0 * volume * lambda) * integral + 0.5 * c * atm.energy_attenuation_per_m(f);
        }
        mr
    }

    /// Eigenfunction of mode `m` at `r`.
    #[inline]
    pub fn psi(&self, m: &Mode, r: Vec3) -> f64 {
        let u = r - self.origin;
        (m.k[0] * u.x).cos() * (m.k[1] * u.y).cos() * (m.k[2] * u.z).cos()
    }

    /// Eigenfunction and its gradient at `r`: `[ψ, ∂ψ/∂x, ∂ψ/∂y, ∂ψ/∂z]`.
    #[inline]
    pub fn psi_grad(&self, m: &Mode, r: Vec3) -> [f64; 4] {
        let u = r - self.origin;
        let (sx, cx) = (m.k[0] * u.x).sin_cos();
        let (sy, cy) = (m.k[1] * u.y).sin_cos();
        let (sz, cz) = (m.k[2] * u.z).sin_cos();
        [
            cx * cy * cz,
            -m.k[0] * sx * cy * cz,
            -m.k[1] * cx * sy * cz,
            -m.k[2] * cx * cy * sz,
        ]
    }

    /// Point-to-point transfer function at complex frequency `p`.
    pub fn transfer(&self, src: Vec3, rcv: Vec3, p: Complex64) -> Complex64 {
        let p2 = p * p;
        self.modes.iter().fold(Complex64::new(0.0, 0.0), |acc, m| {
            let w = m.gain * self.psi(m, src) * self.psi(m, rcv);
            acc + w / (p2 + p * (2.0 * m.delta) + m.omega * m.omega)
        })
    }

    /// Reverberation time (−60 dB) of a mode.
    pub fn t60(m: &Mode) -> f64 {
        3.0 * std::f64::consts::LN_10 / m.delta.max(1e-12)
    }
}

/// A group of sources that share an electronic delay and a filter: its
/// excitation of every mode (`weights`) and its transfer factor per
/// frequency bin (delay, crossover, EQ, …).
pub struct SourceClass {
    /// Per mode: `Σ g ψ_n(r_s)` (or the dipole equivalent).
    pub weights: Vec<f64>,
    /// Per bin: complex factor applied to this class.
    pub factor: Vec<Complex64>,
    /// Gains into the `[left, right]` programme inputs.
    pub mix: [f64; 2],
}

/// Pressure and pressure gradient at the receiver for both programme inputs:
/// `x[input][component][bin]`, components `P, ∂P/∂x, ∂P/∂y, ∂P/∂z`.
pub struct ModalField {
    pub x: [[Vec<Complex64>; 4]; 2],
}

/// Complex frequency of bin `k`.
#[inline]
pub fn bin_frequency(k: usize, n_fft: usize, fs: f64, sigma: f64) -> Complex64 {
    Complex64::new(sigma, 2.0 * PI * k as f64 * fs / n_fft as f64)
}

/// Evaluate the modal field at `rcv` on the first `bins` bins of an
/// `n_fft`-point spectrum (sample rate `fs`, exponential window `sigma`).
#[allow(clippy::too_many_arguments)]
pub fn field(
    room: &ModalRoom,
    classes: &[SourceClass],
    rcv: Vec3,
    fs: f64,
    n_fft: usize,
    bins: usize,
    sigma: f64,
    threads: usize,
) -> ModalField {
    let nm = room.modes.len();
    let nc = classes.len();
    // Receiver weights (with the modal gain folded in) and source weights,
    // stored mode-major for the inner loop.
    let mut recv = vec![[0.0f64; 4]; nm];
    for (r, m) in recv.iter_mut().zip(&room.modes) {
        let pg = room.psi_grad(m, rcv);
        *r = [
            pg[0] * m.gain,
            pg[1] * m.gain,
            pg[2] * m.gain,
            pg[3] * m.gain,
        ];
    }
    let mut w = vec![0.0f64; nm * nc.max(1)];
    for (ci, cl) in classes.iter().enumerate() {
        for (n, v) in cl.weights.iter().enumerate().take(nm) {
            w[n * nc + ci] = *v;
        }
    }
    let per_input: [Vec<usize>; 2] =
        [0, 1].map(|i| (0..nc).filter(|&c| classes[c].mix[i] != 0.0).collect());
    let zero = Complex64::new(0.0, 0.0);
    let work = |k0: usize, k1: usize| -> Vec<[[Complex64; 4]; 2]> {
        let mut out = vec![[[zero; 4]; 2]; k1 - k0];
        let mut coef = [vec![zero; nc], vec![zero; nc]];
        for (o, k) in out.iter_mut().zip(k0..k1) {
            let p = bin_frequency(k, n_fft, fs, sigma);
            let p2 = p * p;
            for i in 0..2 {
                for &c in &per_input[i] {
                    coef[i][c] = classes[c].factor[k] * classes[c].mix[i];
                }
            }
            for (n, m) in room.modes.iter().enumerate() {
                let r = Complex64::new(1.0, 0.0) / (p2 + p * (2.0 * m.delta) + m.omega * m.omega);
                let wn = &w[n * nc..n * nc + nc];
                let rw = &recv[n];
                for i in 0..2 {
                    let mut u = zero;
                    for &c in &per_input[i] {
                        u += coef[i][c] * wn[c];
                    }
                    let v = u * r;
                    for (acc, g) in o[i].iter_mut().zip(rw) {
                        *acc += v * *g;
                    }
                }
            }
        }
        out
    };
    let threads = threads.clamp(1, bins.max(1));
    let chunk = bins.div_ceil(threads);
    let parts: Vec<Vec<[[Complex64; 4]; 2]>> = std::thread::scope(|sc| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let (k0, k1) = ((t * chunk).min(bins), ((t + 1) * chunk).min(bins));
                let work = &work;
                sc.spawn(move || work(k0, k1))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("modal thread"))
            .collect()
    });
    let mut x: [[Vec<Complex64>; 4]; 2] =
        [0, 1].map(|_| [0, 1, 2, 3].map(|_| Vec::with_capacity(bins)));
    for part in parts {
        for bin in part {
            for i in 0..2 {
                for c in 0..4 {
                    x[i][c].push(bin[i][c]);
                }
            }
        }
    }
    ModalField { x }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::tests::box_venue;
    use crate::geometry::{MaterialSpec, SurfaceSpec};
    use crate::material::Material;

    #[test]
    fn paris_formula_inverts() {
        for alpha in [0.01, 0.1, 0.3, 0.5, 0.8, 0.94] {
            let x = admittance_from_alpha(alpha);
            let back = 8.0 * x * (1.0 + x / (1.0 + x) - 2.0 * x * (1.0 + 1.0 / x).ln());
            assert!((back - alpha).abs() < 1e-9, "{alpha}");
        }
        // Small absorption: α ≈ 8ξ.
        assert!((admittance_from_alpha(0.01) * 8.0 / 0.01 - 1.0).abs() < 0.02);
        assert_eq!(admittance_from_alpha(0.0), 0.0);
        assert!(admittance_from_alpha(1.0) < 0.64);
    }

    #[test]
    fn mode_count_follows_the_asymptotic_formula() {
        // N(f) ≈ 4πV f³/(3c³) + πS f²/(4c²) + L f/(8c)   (Kuttruff)
        let (size, c, f) = (Vec3::new(14.0, 22.0, 6.0), 343.0, 200.0);
        let m = ModalRoom::uniform(Vec3::ZERO, size, c, f, 0.0);
        let v = size.x * size.y * size.z;
        let s = 2.0 * (size.x * size.y + size.x * size.z + size.y * size.z);
        let l = 4.0 * (size.x + size.y + size.z);
        let n = 4.0 * PI * v * f.powi(3) / (3.0 * c.powi(3))
            + PI * s * f * f / (4.0 * c * c)
            + l * f / (8.0 * c);
        let got = m.modes.len() as f64;
        assert!((got / n - 1.0).abs() < 0.02, "{got} modes vs {n:.0}");
        // The uniform (pressure) mode comes first, then the first axial mode
        // of the longest dimension.
        assert_eq!(m.modes[0].omega, 0.0);
        assert!((m.modes[1].omega / (2.0 * PI) - c / (2.0 * 22.0)).abs() < 1e-9);
    }

    #[test]
    fn oblique_modes_decay_with_the_sabine_time() {
        let alpha = 0.06;
        let mut v = box_venue(9.0, 12.0, 5.0, "concrete_painted");
        let spec = SurfaceSpec {
            material: MaterialSpec::Custom(Material::new([alpha; 8], [0.0; 8])),
            regions: vec![],
        };
        v.surfaces.floor = spec.clone();
        v.surfaces.ceiling = spec.clone();
        v.surfaces.stage_wall = spec.clone();
        v.surfaces.rear_wall = spec.clone();
        v.surfaces.house_left = spec.clone();
        v.surfaces.house_right = spec;
        let room = Room::from_venue(&v).unwrap();
        let atm = Atmosphere::default();
        let mr = ModalRoom::new(&room, &atm, 150.0);
        let c = atm.speed_of_sound();
        // Sabine with the absorption that corresponds to the admittance
        // (8ξ, slightly above α for a locally reacting wall).
        let a_eff = 8.0 * admittance_from_alpha(alpha);
        let sabine =
            24.0 * std::f64::consts::LN_10 * room.volume() / (c * a_eff * room.surface_area());
        let mut n = 0;
        for m in &mr.modes {
            if m.k.iter().all(|&k| k > 0.0) {
                let t = ModalRoom::t60(m);
                assert!(
                    (t / sabine - 1.0).abs() < 0.02,
                    "T60 {t:.3} vs Sabine {sabine:.3}"
                );
                n += 1;
            }
        }
        assert!(n > 20);
        // Axial modes graze four of the six walls and decay more slowly.
        let axial = mr
            .modes
            .iter()
            .find(|m| m.k[0] == 0.0 && m.k[2] == 0.0)
            .unwrap();
        assert!(ModalRoom::t60(axial) > 1.3 * sabine);
    }

    #[test]
    fn audience_under_a_pressure_maximum_damps_a_mode_more() {
        // Absorbing audience on the rear quarter of the floor. The first
        // lengthwise mode has its pressure maximum at the rear wall, right
        // over the audience; the third has a node inside the audience area.
        let mut v = box_venue(10.0, 20.0, 6.0, "concrete_painted");
        v.surfaces.floor = SurfaceSpec::plain("concrete_painted").with_region(
            [-5.0, 5.0],
            [15.0, 20.0],
            "audience_seated",
        );
        let room = Room::from_venue(&v).unwrap();
        let mr = ModalRoom::new(&room, &Atmosphere::default(), 60.0);
        let find = |ny: usize| {
            let ky = ny as f64 * PI / 20.0;
            *mr.modes
                .iter()
                .find(|m| m.k[0] == 0.0 && m.k[2] == 0.0 && (m.k[1] - ky).abs() < 1e-9)
                .unwrap()
        };
        let (m1, m3) = (find(1), find(3));
        let ratio = m1.delta / m3.delta;
        // Ratio of the audience integrals alone; the hard surfaces add the
        // same small amount to both modes, so the measured ratio is lower.
        let upper = cos2_integral(m1.k[1], 15.0, 20.0) / cos2_integral(m3.k[1], 15.0, 20.0);
        assert!(upper > 2.0);
        assert!(
            ratio > 1.3 && ratio < upper,
            "{ratio:.2} (upper bound {upper:.2})"
        );
    }
}
