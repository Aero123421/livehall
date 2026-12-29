//! Exact scattering of a plane wave by a rigid sphere – the classical
//! spherical-head HRTF (Rayleigh; Duda & Martens, JASA 104, 1998).
//!
//! For a plane wave and a point on the sphere at angle ψ from the source
//! direction, with μ = k·a:
//!
//! ```text
//! p(μ, θ) = (i / μ²) Σₘ iᵐ (2m+1) Pₘ(cos θ) / h'ₘ(μ),   θ = π − ψ
//! ```
//!
//! (time convention e^{-iωt}, `hₘ = hₘ⁽¹⁾`). The result is normalised to the
//! free-field pressure at the centre of the head. It is tabulated once per
//! process over μ ∈ [0, 50] and ψ ∈ [0°, 180°].

use crate::math::Complex64;
use std::sync::OnceLock;

/// Largest tabulated μ = k·a (20 kHz with a 13 cm head radius).
pub const MU_MAX: f64 = 50.0;
const MU_STEP: f64 = 0.02;
const N_MU: usize = (MU_MAX / MU_STEP) as usize + 1;
const N_PSI: usize = 181;

/// Pressure on a rigid sphere relative to the free field at its centre, in the
/// `e^{+jωt}` convention used by this crate (a delay τ appears as `e^{-jωτ}`).
/// `cos_psi` is the cosine of the angle between the surface point and the
/// direction towards the source.
pub fn sphere_pressure(mu: f64, cos_psi: f64) -> Complex64 {
    if mu < 1e-9 {
        return Complex64::new(1.0, 0.0);
    }
    let coeffs = series_coefficients(mu);
    evaluate(&coeffs, -cos_psi).conj()
}

/// `cₘ = (i/μ²) iᵐ (2m+1) / h'ₘ(μ)`.
fn series_coefficients(mu: f64) -> Vec<Complex64> {
    let i = Complex64::new(0.0, 1.0);
    let max_m = (mu + 4.0 * mu.cbrt() + 14.0).ceil() as usize;
    let e = Complex64::from_polar(1.0, mu);
    // Spherical Hankel functions of the first kind.
    let mut h_prev = -i * e / mu; // h0
    let mut h = -(e / mu) * (Complex64::new(1.0, 0.0) + i / mu); // h1
    let pre = i / (mu * mu);
    let mut coeffs = Vec::with_capacity(max_m + 1);
    // m = 0: h0' = -h1
    coeffs.push(pre / (-h));
    let mut ipow = i; // i^m for m = 1
    for m in 1..=max_m {
        let dh = h_prev - h * ((m as f64 + 1.0) / mu);
        let c = pre * ipow * (2.0 * m as f64 + 1.0) / dh;
        if !c.re.is_finite() || !c.im.is_finite() {
            break;
        }
        coeffs.push(c);
        if c.norm() < 1e-16 && m as f64 > mu {
            break;
        }
        let h_next = h * ((2.0 * m as f64 + 1.0) / mu) - h_prev;
        h_prev = h;
        h = h_next;
        ipow *= i;
    }
    coeffs
}

/// `Σ cₘ Pₘ(x)` using the Legendre recurrence.
fn evaluate(coeffs: &[Complex64], x: f64) -> Complex64 {
    let mut p_prev = 1.0;
    let mut p = x;
    let mut sum = coeffs[0] * p_prev;
    if coeffs.len() > 1 {
        sum += coeffs[1] * p;
    }
    for (m, c) in coeffs.iter().enumerate().skip(2) {
        let mf = m as f64;
        let p_next = ((2.0 * mf - 1.0) * x * p - (mf - 1.0) * p_prev) / mf;
        p_prev = p;
        p = p_next;
        sum += c * p;
    }
    sum
}

/// Tabulated magnitude and unwrapped phase of the sphere response.
pub struct SphereTable {
    mag: Vec<f32>,
    phase: Vec<f32>,
}

impl SphereTable {
    /// Process-wide table (computed on first use, ≈ 50 ms).
    pub fn global() -> &'static SphereTable {
        static T: OnceLock<SphereTable> = OnceLock::new();
        T.get_or_init(SphereTable::compute)
    }

    fn compute() -> SphereTable {
        let mut mag = vec![0f32; N_MU * N_PSI];
        let mut phase = vec![0f32; N_MU * N_PSI];
        let xs: Vec<f64> = (0..N_PSI).map(|k| -(k as f64).to_radians().cos()).collect();
        let mut last_raw = vec![0f64; N_PSI];
        let mut unwrapped = vec![0f64; N_PSI];
        for im in 0..N_MU {
            let mu = im as f64 * MU_STEP;
            let coeffs = if im == 0 {
                Vec::new()
            } else {
                series_coefficients(mu)
            };
            for k in 0..N_PSI {
                let p = if im == 0 {
                    Complex64::new(1.0, 0.0)
                } else {
                    evaluate(&coeffs, xs[k]).conj()
                };
                let raw = p.arg();
                if im > 0 {
                    let mut d = raw - last_raw[k];
                    while d > std::f64::consts::PI {
                        d -= std::f64::consts::TAU;
                    }
                    while d < -std::f64::consts::PI {
                        d += std::f64::consts::TAU;
                    }
                    unwrapped[k] += d;
                }
                last_raw[k] = raw;
                mag[k * N_MU + im] = p.norm() as f32;
                phase[k * N_MU + im] = unwrapped[k] as f32;
            }
        }
        SphereTable { mag, phase }
    }

    /// Bilinear lookup: `(|p|, unwrapped phase)` at `mu` and angle `psi_deg`.
    pub fn lookup(&self, mu: f64, psi_deg: f64) -> (f64, f64) {
        let fm = (mu / MU_STEP).clamp(0.0, (N_MU - 1) as f64);
        let fp = psi_deg.clamp(0.0, 180.0);
        let (im, ip) = ((fm as usize).min(N_MU - 2), (fp as usize).min(N_PSI - 2));
        let (tm, tp) = (fm - im as f64, fp - ip as f64);
        let at = |v: &Vec<f32>, k: usize, m: usize| v[k * N_MU + m] as f64;
        let bil = |v: &Vec<f32>| {
            let a = at(v, ip, im) * (1.0 - tm) + at(v, ip, im + 1) * tm;
            let b = at(v, ip + 1, im) * (1.0 - tm) + at(v, ip + 1, im + 1) * tm;
            a * (1.0 - tp) + b * tp
        };
        (bil(&self.mag), bil(&self.phase))
    }

    /// Phase delay (s) relative to the head centre for head radius `a`.
    pub fn delay(&self, mu: f64, psi_deg: f64, a: f64, c: f64) -> f64 {
        let mu = mu.max(MU_STEP);
        let (_, ph) = self.lookup(mu, psi_deg);
        -ph / mu * a / c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_frequency_limit_is_transparent() {
        for psi in [0.0, 45.0, 90.0, 135.0, 180.0f64] {
            let p = sphere_pressure(0.01, psi.to_radians().cos());
            assert!((p.norm() - 1.0).abs() < 1e-3, "psi {psi}: {}", p.norm());
        }
    }

    #[test]
    fn high_frequency_ipsilateral_pressure_doubling() {
        // At normal incidence the rigid surface doubles the pressure (+6 dB).
        let mut acc = 0.0;
        let n = 40;
        for i in 0..n {
            let mu = 30.0 + i as f64 * 0.25;
            acc += sphere_pressure(mu, 1.0).norm_sqr();
        }
        let db = 10.0 * (acc / n as f64).log10();
        assert!((db - 6.02).abs() < 0.5, "{db}");
    }

    #[test]
    fn table_matches_direct_evaluation() {
        let t = SphereTable::global();
        for &(mu, psi) in &[(0.5, 30.0f64), (3.3, 100.0), (12.7, 170.0), (40.0, 10.0)] {
            let p = sphere_pressure(mu, f64::to_radians(psi).cos());
            let (m, _) = t.lookup(mu, psi);
            assert!(
                (m - p.norm()).abs() < 2e-3 * p.norm().max(0.1),
                "mu {mu} psi {psi}"
            );
        }
    }

    #[test]
    fn itd_matches_kuhn_and_woodworth() {
        // Ears at ±90°, source at azimuth θ in the horizontal plane:
        // low-frequency ITD ≈ 3(a/c)·sinθ (Kuhn 1977),
        // high-frequency ITD ≈ (a/c)(θ + sinθ) (Woodworth).
        let (a, c) = (0.0875, 343.0);
        let t = SphereTable::global();
        for az in [20.0f64, 45.0, 70.0] {
            let th = az.to_radians();
            let psi_near = 90.0 - az; // angle between source and ipsilateral ear
            let psi_far = 90.0 + az;
            let lf_mu = 2.0 * std::f64::consts::PI * 150.0 * a / c;
            let itd_lf = t.delay(lf_mu, psi_far, a, c) - t.delay(lf_mu, psi_near, a, c);
            let kuhn = 3.0 * a / c * th.sin();
            assert!(
                (itd_lf / kuhn - 1.0).abs() < 0.06,
                "LF az {az}: {itd_lf} vs {kuhn}"
            );
            // High frequency: group delay of the onset ~ use 8 kHz phase delay.
            let hf_mu = 2.0 * std::f64::consts::PI * 8000.0 * a / c;
            let itd_hf = t.delay(hf_mu, psi_far, a, c) - t.delay(hf_mu, psi_near, a, c);
            let wood = a / c * (th + th.sin());
            assert!(
                (itd_hf / wood - 1.0).abs() < 0.12,
                "HF az {az}: {itd_hf} vs {wood}"
            );
        }
    }
}
