//! Band-limited fractional-delay impulses ("splatting").
//!
//! An arrival at a non-integer time `t` (in samples) is written as a
//! Kaiser-windowed sinc centred on `t`, taken from a polyphase table with 1024
//! sub-sample phases. Coherent sums of such impulses (e.g. the elements of a
//! line array arriving a few microseconds apart) therefore interfere exactly
//! as the physical wavefronts do.

use crate::math::{bessel_i0, sinc};
use std::f64::consts::PI;
use std::sync::OnceLock;

pub const TAPS: usize = 48;
const PHASES: usize = 1024;
const BETA: f64 = 8.0;

pub struct SincTable {
    data: Vec<f64>,
}

impl SincTable {
    pub fn global() -> &'static SincTable {
        static T: OnceLock<SincTable> = OnceLock::new();
        T.get_or_init(SincTable::build)
    }

    fn build() -> SincTable {
        let half = TAPS as f64 / 2.0;
        let i0b = bessel_i0(BETA);
        let mut data = vec![0.0; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row = &mut data[p * TAPS..(p + 1) * TAPS];
            for (j, v) in row.iter_mut().enumerate() {
                // tap j sits at integer offset k = j - (TAPS/2 - 1)
                let x = j as f64 - (half - 1.0) - frac;
                let w = if x.abs() < half {
                    bessel_i0(BETA * (1.0 - (x / half).powi(2)).sqrt()) / i0b
                } else {
                    0.0
                };
                *v = sinc(PI * x) * w;
            }
            let s: f64 = row.iter().sum();
            for v in row.iter_mut() {
                *v /= s;
            }
        }
        SincTable { data }
    }

    /// Add `amp` × (band-limited impulse at time `t` samples) into `buf`.
    #[inline]
    pub fn splat(&self, buf: &mut [f64], t: f64, amp: f64) {
        if !(t.is_finite()) || t < -(TAPS as f64) {
            return;
        }
        let i0 = t.floor();
        let frac = t - i0;
        let p = ((frac * PHASES as f64).round() as usize).min(PHASES);
        let row = &self.data[p * TAPS..(p + 1) * TAPS];
        let start = i0 as i64 - (TAPS as i64 / 2 - 1);
        let n = buf.len() as i64;
        if start >= 0 && start + TAPS as i64 <= n {
            let dst = &mut buf[start as usize..start as usize + TAPS];
            for (d, k) in dst.iter_mut().zip(row) {
                *d += amp * k;
            }
        } else {
            for (j, k) in row.iter().enumerate() {
                let idx = start + j as i64;
                if idx >= 0 && idx < n {
                    buf[idx as usize] += amp * k;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Complex64;

    #[test]
    fn delay_and_flatness() {
        let t = SincTable::global();
        let n = 256;
        for &d in &[100.0, 100.25, 100.5, 100.9375] {
            let mut buf = vec![0.0; n];
            t.splat(&mut buf, d, 1.0);
            // Frequency response at a few normalised frequencies.
            for &fr in &[0.05, 0.2, 0.35, 0.42] {
                let w = 2.0 * PI * fr;
                let h: Complex64 = buf
                    .iter()
                    .enumerate()
                    .map(|(i, v)| Complex64::from_polar(*v, -w * i as f64))
                    .sum();
                let mag_db = 20.0 * h.norm().log10();
                assert!(mag_db.abs() < 0.05, "d={d} f={fr} mag {mag_db}");
                // phase delay
                let ph = (h * Complex64::from_polar(1.0, w * d)).arg();
                assert!((ph / w).abs() < 2e-3, "d={d} f={fr} delay err {}", ph / w);
            }
        }
    }
}
