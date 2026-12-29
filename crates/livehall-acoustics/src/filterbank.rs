//! Zero-phase, perfectly reconstructing filter bank.
//!
//! Adjacent bands are split by Butterworth low/high-pass pairs designed with
//! the bilinear transform at the same pre-warped frequency; such pairs are
//! exactly power complementary, `|L|² + |H|² = 1`. Applied forwards and
//! backwards (zero phase, magnitude `|·|²`) they become *amplitude*
//! complementary: `L_zp + H_zp = 1`. Nesting the splits gives band filters
//! `F_b` with `Σ F_b = 1` exactly, evaluated in Horner form
//!
//! ```text
//! y = L₁x₁ + H₁(L₂x₂ + H₂(… + H_{B-1} x_B))
//! ```
//!
//! which needs only `2(B-1)` zero-phase passes for `B` band signals.

use crate::iir::{butter_highpass, butter_lowpass, Cascade};

pub struct ZeroPhaseBank {
    lp: Vec<Cascade>,
    hp: Vec<Cascade>,
}

impl ZeroPhaseBank {
    /// `crossovers.len() + 1` bands; `order` of each Butterworth half (1, 2, 4).
    pub fn new(fs: f64, crossovers: &[f64], order: usize) -> Self {
        ZeroPhaseBank {
            lp: crossovers
                .iter()
                .map(|&f| butter_lowpass(fs, f, order))
                .collect(),
            hp: crossovers
                .iter()
                .map(|&f| butter_highpass(fs, f, order))
                .collect(),
        }
    }

    /// Magnitude (real, zero phase) of the combined response of all bands
    /// `≥ k` at frequency `f`: `Π_{i<k} |H_i(f)|²`.
    pub fn upper_weight(&self, k: usize, f: f64, fs: f64) -> f64 {
        self.hp[..k.min(self.hp.len())]
            .iter()
            .map(|h| h.power(f, fs))
            .product()
    }

    /// Combined response of all bands `< k` at complex `z`:
    /// `1 − Π_{i<k} H_i(z)·H_i(1/z)` (exactly complementary to the bands `≥ k`).
    pub fn lower_response_z(&self, k: usize, z: crate::math::Complex64) -> crate::math::Complex64 {
        let prod = self.hp[..k.min(self.hp.len())]
            .iter()
            .fold(crate::math::Complex64::new(1.0, 0.0), |acc, h| {
                acc * h.zero_phase_z(z)
            });
        crate::math::Complex64::new(1.0, 0.0) - prod
    }

    pub fn bands(&self) -> usize {
        self.lp.len() + 1
    }

    /// Magnitude (real, zero phase) of the band filter `F_b` at frequency
    /// `f`: `Π_{i<b} |H_i(f)|² · |L_b(f)|²`.
    pub fn band_response(&self, b: usize, f: f64, fs: f64) -> f64 {
        let below: f64 = self.hp[..b.min(self.hp.len())]
            .iter()
            .map(|h| h.power(f, fs))
            .product();
        match self.lp.get(b) {
            Some(l) => below * l.power(f, fs),
            None => below,
        }
    }

    /// Matrix `S` (row-major, `bands × bands`) that sharpens a set of band
    /// amplitudes before the synthesis.
    ///
    /// The band filters overlap widely: at the centre of a third-octave
    /// band only a quarter of the response is that band's own. Amplitudes
    /// `a` that are meant as the response at the band centres come out as
    /// `M·a` (`M[k][b] = F_b(f_k)`), a smoothed copy: a curve that rises by
    /// 3 dB per octave is realised 0.8 dB too low, one that falls by 6 dB
    /// per octave 2.5 dB too high. `M` cannot simply be inverted (its
    /// inverse turns one odd band into amplitudes of ±50), but two steps of
    /// the iteration `a ← a + (a_wanted − M·a)` are safe and enough:
    /// `S = 3·I − 3·M + M²`, which leaves errors of the third order
    /// (0.01 dB and 0.3 dB for the two slopes) and raises no amplitude by
    /// more than about 15 %.
    pub fn sharpening(&self, centers: &[f64], fs: f64) -> Vec<f64> {
        let n = self.bands();
        assert_eq!(centers.len(), n);
        let m: Vec<f64> = (0..n * n)
            .map(|i| self.band_response(i % n, centers[i / n], fs))
            .collect();
        let mut s = vec![0.0; n * n];
        for k in 0..n {
            for b in 0..n {
                let mm: f64 = (0..n).map(|j| m[k * n + j] * m[j * n + b]).sum();
                s[k * n + b] = if k == b { 3.0 } else { 0.0 } - 3.0 * m[k * n + b] + mm;
            }
        }
        s
    }

    /// Sum of the band-filtered signals `Σ F_b · bands[b]`.
    ///
    /// `bands` is used as scratch space; `used[b]` marks band signals that are
    /// not identically zero (empty bands are skipped).
    pub fn synthesize(&self, bands: &mut [Vec<f64>], used: &[bool], out: &mut Vec<f64>) {
        let nb = self.bands();
        assert_eq!(bands.len(), nb);
        let len = bands[0].len();
        out.clear();
        out.resize(len, 0.0);
        let Some(top) = (0..nb).rev().find(|&b| used[b]) else {
            return;
        };
        // Innermost term.
        out.copy_from_slice(&bands[top]);
        if top < nb - 1 {
            self.lp[top].filtfilt(out);
        }
        for b in (0..top).rev() {
            self.hp[b].filtfilt(out);
            if used[b] {
                let x = &mut bands[b];
                self.lp[b].filtfilt(x);
                for (o, v) in out.iter_mut().zip(x.iter()) {
                    *o += *v;
                }
            }
        }
    }

    /// Zero-phase band filter `F_b` applied to `x` (for analysis and tests).
    pub fn band(&self, x: &[f64], b: usize) -> Vec<f64> {
        let mut y = x.to_vec();
        for k in 0..b {
            self.hp[k].filtfilt(&mut y);
        }
        if b < self.lp.len() {
            self.lp[b].filtfilt(&mut y);
        }
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bands::BandSet;

    #[test]
    fn perfect_reconstruction() {
        let fs = 48000.0;
        let bands = BandSet::third_octaves(fs);
        let bank = ZeroPhaseBank::new(fs, &bands.crossovers(), 2);
        let n = 48000;
        let mut sig = vec![vec![0.0; n]; bank.bands()];
        for b in sig.iter_mut() {
            b[n / 2] = 1.0;
        }
        let used = vec![true; bank.bands()];
        let mut out = Vec::new();
        bank.synthesize(&mut sig, &used, &mut out);
        for (i, v) in out.iter().enumerate() {
            let want = if i == n / 2 { 1.0 } else { 0.0 };
            assert!((v - want).abs() < 1e-9, "i={i} v={v}");
        }
    }

    #[test]
    fn horner_equals_sum_of_band_filters() {
        let fs = 48000.0;
        let bands = BandSet::octaves(fs);
        let bank = ZeroPhaseBank::new(fs, &bands.crossovers(), 2);
        let n = 8192;
        let mut sig: Vec<Vec<f64>> = (0..bank.bands())
            .map(|b| {
                let mut v = vec![0.0; n];
                v[n / 2 + b * 37] = (b as f64 + 1.0) * if b % 2 == 0 { 1.0 } else { -0.5 };
                v
            })
            .collect();
        let mut used = vec![true; bank.bands()];
        used[3] = false;
        sig[3].fill(0.0);
        let filtered: Vec<Vec<f64>> = (0..bank.bands()).map(|b| bank.band(&sig[b], b)).collect();
        let reference: Vec<f64> = (0..n)
            .map(|i| filtered.iter().map(|f| f[i]).sum())
            .collect();
        let mut out = Vec::new();
        bank.synthesize(&mut sig, &used, &mut out);
        let err = out
            .iter()
            .zip(&reference)
            .fold(0.0f64, |m, (a, b)| m.max((a - b).abs()));
        assert!(err < 1e-9, "{err}");
    }
}
