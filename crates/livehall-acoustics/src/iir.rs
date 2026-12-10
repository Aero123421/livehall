//! Second-order IIR sections (bilinear transform with pre-warping) and
//! cascades: Butterworth and Linkwitz–Riley designs.

use crate::math::Complex64;
use std::f64::consts::PI;

/// A normalised biquad `H(z) = (b0 + b1 z⁻¹ + b2 z⁻²) / (1 + a1 z⁻¹ + a2 z⁻²)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Biquad {
    pub const IDENTITY: Biquad = Biquad {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn from_raw(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Biquad {
        Biquad {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn w0(fs: f64, f0: f64) -> (f64, f64) {
        let f0 = f0.clamp(1e-3, 0.499 * fs);
        let w0 = 2.0 * PI * f0 / fs;
        (w0.cos(), w0.sin())
    }

    /// 2nd-order low-pass (analog prototype `1/(s² + s/Q + 1)`).
    pub fn lowpass(fs: f64, f0: f64, q: f64) -> Biquad {
        let (c, s) = Self::w0(fs, f0);
        let alpha = s / (2.0 * q);
        Self::from_raw(
            (1.0 - c) / 2.0,
            1.0 - c,
            (1.0 - c) / 2.0,
            1.0 + alpha,
            -2.0 * c,
            1.0 - alpha,
        )
    }

    /// 2nd-order high-pass (analog prototype `s²/(s² + s/Q + 1)`).
    pub fn highpass(fs: f64, f0: f64, q: f64) -> Biquad {
        let (c, s) = Self::w0(fs, f0);
        let alpha = s / (2.0 * q);
        Self::from_raw(
            (1.0 + c) / 2.0,
            -(1.0 + c),
            (1.0 + c) / 2.0,
            1.0 + alpha,
            -2.0 * c,
            1.0 - alpha,
        )
    }

    /// 1st-order sections packed into a biquad.
    pub fn lowpass1(fs: f64, f0: f64) -> Biquad {
        let k = (PI * f0.clamp(1e-3, 0.499 * fs) / fs).tan();
        Self::from_raw(k, k, 0.0, 1.0 + k, k - 1.0, 0.0)
    }

    pub fn highpass1(fs: f64, f0: f64) -> Biquad {
        let k = (PI * f0.clamp(1e-3, 0.499 * fs) / fs).tan();
        Self::from_raw(1.0, -1.0, 0.0, 1.0 + k, k - 1.0, 0.0)
    }

    /// Transfer function at an arbitrary point `z` of the complex plane
    /// (analytic continuation; `z = e^{(σ+jω)/fs}` for a damped frequency).
    pub fn response_z(&self, z: Complex64) -> Complex64 {
        let z1 = Complex64::new(1.0, 0.0) / z;
        let z2 = z1 * z1;
        let num = Complex64::new(self.b0, 0.0) + z1 * self.b1 + z2 * self.b2;
        let den = Complex64::new(1.0, 0.0) + z1 * self.a1 + z2 * self.a2;
        num / den
    }

    /// Complex frequency response at `f` Hz.
    pub fn response(&self, f: f64, fs: f64) -> Complex64 {
        let w = 2.0 * PI * f / fs;
        let z1 = Complex64::from_polar(1.0, -w);
        let z2 = z1 * z1;
        let num = Complex64::new(self.b0, 0.0) + z1 * self.b1 + z2 * self.b2;
        let den = Complex64::new(1.0, 0.0) + z1 * self.a1 + z2 * self.a2;
        num / den
    }

    /// Filter `x` in place (transposed direct form II, zero initial state).
    ///
    /// The state is flushed to zero every 64 samples once it falls below
    /// 1e-100. Within 64 samples even the fastest-decaying section cannot
    /// reach the subnormal range from there, so no subnormal arithmetic (which
    /// is ~100× slower) ever happens, at a precision cost far below 1e-100.
    pub fn process(&self, x: &mut [f64]) {
        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for chunk in x.chunks_mut(64) {
            for v in chunk.iter_mut() {
                let xin = *v;
                let y = b0 * xin + s1;
                s1 = b1 * xin - a1 * y + s2;
                s2 = b2 * xin - a2 * y;
                *v = y;
            }
            if s1.abs() < 1e-100 {
                s1 = 0.0;
            }
            if s2.abs() < 1e-100 {
                s2 = 0.0;
            }
        }
    }

    /// Filter `x` in place running backwards in time (same flushing).
    pub fn process_reverse(&self, x: &mut [f64]) {
        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for chunk in x.rchunks_mut(64) {
            for v in chunk.iter_mut().rev() {
                let xin = *v;
                let y = b0 * xin + s1;
                s1 = b1 * xin - a1 * y + s2;
                s2 = b2 * xin - a2 * y;
                *v = y;
            }
            if s1.abs() < 1e-100 {
                s1 = 0.0;
            }
            if s2.abs() < 1e-100 {
                s2 = 0.0;
            }
        }
    }
}

/// A cascade of biquads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cascade(pub Vec<Biquad>);

impl Cascade {
    pub fn identity() -> Self {
        Cascade(Vec::new())
    }

    pub fn then(mut self, other: Cascade) -> Self {
        self.0.extend(other.0);
        self
    }

    pub fn response(&self, f: f64, fs: f64) -> Complex64 {
        self.0
            .iter()
            .fold(Complex64::new(1.0, 0.0), |acc, b| acc * b.response(f, fs))
    }

    /// Transfer function at a complex `z` (see [`Biquad::response_z`]).
    pub fn response_z(&self, z: Complex64) -> Complex64 {
        self.0
            .iter()
            .fold(Complex64::new(1.0, 0.0), |acc, b| acc * b.response_z(z))
    }

    /// Transfer function of the zero-phase (forward-backward) version at `z`.
    pub fn zero_phase_z(&self, z: Complex64) -> Complex64 {
        self.response_z(z) * self.response_z(Complex64::new(1.0, 0.0) / z)
    }

    pub fn power(&self, f: f64, fs: f64) -> f64 {
        self.response(f, fs).norm_sqr()
    }

    pub fn process(&self, x: &mut [f64]) {
        for b in &self.0 {
            b.process(x);
        }
    }

    /// Zero-phase filtering: forward then backward (magnitude `|H|²`).
    pub fn filtfilt(&self, x: &mut [f64]) {
        for b in &self.0 {
            b.process(x);
        }
        for b in &self.0 {
            b.process_reverse(x);
        }
    }
}

/// Q factors of the second-order sections of an even-order Butterworth filter.
pub fn butterworth_qs(order: usize) -> Vec<f64> {
    assert!(order >= 2 && order % 2 == 0, "even order required");
    (0..order / 2)
        .map(|k| {
            let theta = PI * (2 * k + 1) as f64 / (2 * order) as f64;
            1.0 / (2.0 * theta.sin())
        })
        .collect()
}

pub fn butter_lowpass(fs: f64, f0: f64, order: usize) -> Cascade {
    if order == 1 {
        return Cascade(vec![Biquad::lowpass1(fs, f0)]);
    }
    Cascade(
        butterworth_qs(order)
            .into_iter()
            .map(|q| Biquad::lowpass(fs, f0, q))
            .collect(),
    )
}

pub fn butter_highpass(fs: f64, f0: f64, order: usize) -> Cascade {
    if order == 1 {
        return Cascade(vec![Biquad::highpass1(fs, f0)]);
    }
    Cascade(
        butterworth_qs(order)
            .into_iter()
            .map(|q| Biquad::highpass(fs, f0, q))
            .collect(),
    )
}

/// 4th-order Linkwitz–Riley low-pass (two cascaded 2nd-order Butterworth).
pub fn lr4_lowpass(fs: f64, f0: f64) -> Cascade {
    let q = std::f64::consts::FRAC_1_SQRT_2;
    Cascade(vec![Biquad::lowpass(fs, f0, q), Biquad::lowpass(fs, f0, q)])
}

/// 4th-order Linkwitz–Riley high-pass.
pub fn lr4_highpass(fs: f64, f0: f64) -> Cascade {
    let q = std::f64::consts::FRAC_1_SQRT_2;
    Cascade(vec![
        Biquad::highpass(fs, f0, q),
        Biquad::highpass(fs, f0, q),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linkwitz_riley_sums_to_allpass_in_phase() {
        let fs = 48000.0;
        let lp = lr4_lowpass(fs, 90.0);
        let hp = lr4_highpass(fs, 90.0);
        for k in 0..400 {
            let f = 10.0 * 1.02f64.powi(k);
            if f > 23000.0 {
                break;
            }
            let (a, b) = (lp.response(f, fs), hp.response(f, fs));
            assert!(((a + b).norm() - 1.0).abs() < 1e-9, "f={f}");
            // LR4 low and high outputs are in phase at all frequencies.
            if a.norm() > 1e-6 && b.norm() > 1e-6 {
                assert!((a / b).arg().abs() < 1e-6, "f={f}");
            }
        }
        assert!((lp.response(90.0, fs).norm() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn butterworth_pairs_are_power_complementary() {
        let fs = 48000.0;
        for order in [1, 2, 4] {
            let lp = butter_lowpass(fs, 1000.0, order);
            let hp = butter_highpass(fs, 1000.0, order);
            for f in [20.0, 300.0, 1000.0, 2500.0, 15000.0] {
                let s = lp.power(f, fs) + hp.power(f, fs);
                assert!((s - 1.0).abs() < 1e-9, "order {order} f {f}: {s}");
            }
        }
    }

    #[test]
    fn time_domain_matches_response() {
        let fs = 48000.0;
        let c = butter_lowpass(fs, 2000.0, 4);
        let n = 4096;
        let f = 1500.0;
        let mut x: Vec<f64> = (0..n)
            .map(|i| (2.0 * PI * f * i as f64 / fs).sin())
            .collect();
        c.process(&mut x);
        let peak = x[n / 2..].iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!((peak - c.response(f, fs).norm()).abs() < 1e-3);
    }
}
