//! Late reverberation: noise shaped in the short-time Fourier domain to the
//! energy envelopes found by the ray tracer.
//!
//! For every STFT frame and frequency bin the target energy density is taken
//! from the octave-band envelopes (log-frequency interpolation), attenuated by
//! the exact air absorption for the travel time `c·t` at that bin's frequency,
//! multiplied by the receiver's diffuse-field power response, and realised as
//! complex noise with the receiver's inter-channel coherence. Windowed
//! overlap-add then yields Gaussian noise whose energy follows the envelope.
//!
//! Sources are merged by what feeds them: everything that plays the left
//! programme channel shares one noise process (energies add), likewise the
//! right channel, and sources fed by both channels with the same gain
//! (centre clusters and towers) are coherent between the two inputs.
//! The sub send has an independent stream so the same response can be
//! reconstructed by adding the two buses after synthesis.
//!
//! Sources fed by both channels with *different* gains (the inner hangs of a
//! frontal system) each have a tail of their own that answers the left
//! input with one gain and the right input with another. Together they
//! make the responses to the two inputs partly coherent: for source
//! energies `e_s` and gains `(a_s, b_s)` the covariance of the two
//! responses is `[Σa²e, Σab·e; Σab·e, Σb²e]`. It is realised exactly, for
//! any number of such sources, with two noise processes and the Cholesky
//! factor of that matrix.
//!
//! Each frame uses its own deterministic random stream, so re-simulating a
//! slightly different scene keeps the same noise realisation and the
//! renderer's cross-fade between the two is smooth.

use crate::receiver::Diffuse;
use crate::rng::Rng;
use realfft::RealFftPlanner;
use rustfft::num_complex::Complex;

pub struct LateInput<'a> {
    pub fs: f64,
    /// Output length in samples.
    pub len: usize,
    /// Absolute time (s since emission) of output sample 0.
    pub t0: f64,
    /// Octave-band centres of the envelopes.
    pub band_centers: &'a [f64],
    /// Envelopes per source and band, absolute time. Each value is the
    /// energy-spectral-density level of the response within one histogram
    /// bin, in the units of the direct sound (`1/r²` for a unit source): a
    /// value `E` in every band corresponds to white noise of total energy `E`.
    pub envelopes: &'a [Vec<Vec<f64>>],
    pub bin_dt: f64,
    /// `mix[source] = [gain into input L, gain into input R]` (amplitude).
    pub mix: &'a [[f64; 2]],
    /// Energy attenuation of air per metre at frequency `f`.
    pub air_m: &'a dyn Fn(f64) -> f64,
    /// Optional amplitude weight per frequency (e.g. to leave the lowest
    /// bands to the wave-based solver).
    pub weight: Option<&'a dyn Fn(f64) -> f64>,
    pub c: f64,
    pub diffuse: &'a Diffuse,
    pub seed: u64,
}

/// STFT size used for a sample rate.
pub fn fft_size(fs: f64) -> usize {
    if fs <= 50_000.0 {
        2048
    } else if fs <= 100_000.0 {
        4096
    } else {
        8192
    }
}

/// Synthesise `out[input][channel]` (length `len`).
pub fn synthesize(inp: &LateInput) -> [[Vec<f64>; 2]; 2] {
    synthesize_with_sub(inp, None)
}

pub(crate) fn synthesize_with_sub(inp: &LateInput, sub: Option<usize>) -> [[Vec<f64>; 2]; 2] {
    let n = fft_size(inp.fs);
    let hop = n / 4;
    let nbins = n / 2 + 1;
    let ns = inp.envelopes.len();
    let nb = inp.band_centers.len();
    let len = inp.len;
    let mut out: [[Vec<f64>; 2]; 2] = [
        [vec![0.0; len], vec![0.0; len]],
        [vec![0.0; len], vec![0.0; len]],
    ];
    if len == 0 || ns == 0 || nb == 0 {
        return out;
    }

    let window: Vec<f64> = (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos())
        .collect();
    // Overlap-add constant Σ w² for hop = n/4.
    let cw: f64 = window.iter().map(|w| w * w).sum::<f64>() / hop as f64;

    // Per-bin interpolation between octave bands: hat functions in log
    // frequency applied to the *linear* energy density. For octave bands the
    // hat integrates to the band's energy within 0.1 dB, and a band whose
    // neighbours are silent keeps its energy. Virtual silent bands one octave
    // beyond each end taper the spectrum to zero.
    let df = inp.fs / n as f64;
    // Index into the padded band list: 0 = virtual low, 1..=nb real, nb+1 = virtual high.
    let mut b0 = vec![0usize; nbins];
    let mut wt = vec![0f64; nbins];
    let mut air_step = vec![0f64; nbins];
    let mut extra = vec![1f64; nbins];
    let mut pw = [vec![0f64; nbins], vec![0f64; nbins]];
    let mut coh_a = vec![0f64; nbins];
    let mut coh_b = vec![0f64; nbins];
    let mut logc: Vec<f64> = Vec::with_capacity(nb + 2);
    logc.push(inp.band_centers[0].log2() - 1.0);
    logc.extend(inp.band_centers.iter().map(|c| c.log2()));
    logc.push(inp.band_centers[nb - 1].log2() + 1.0);
    for k in 1..nbins - 1 {
        let f = k as f64 * df;
        let lf = f.log2();
        if lf <= logc[0] {
            b0[k] = 0;
            wt[k] = 0.0;
        } else if lf >= logc[nb + 1] {
            b0[k] = nb;
            wt[k] = 1.0;
        } else {
            let mut i = 0;
            while logc[i + 1] < lf {
                i += 1;
            }
            b0[k] = i;
            wt[k] = (lf - logc[i]) / (logc[i + 1] - logc[i]);
        }
        let m = (inp.air_m)(f);
        air_step[k] = (-m * inp.c * hop as f64 / inp.fs).exp();
        if let Some(w) = inp.weight {
            extra[k] = w(f).max(0.0).powi(2);
        }
        let (pl, pr, rho) = inp.diffuse.at(f);
        pw[0][k] = pl.max(0.0).sqrt();
        pw[1][k] = pr.max(0.0).sqrt();
        coh_a[k] = rho;
        coh_b[k] = (1.0 - rho * rho).max(0.0).sqrt();
    }

    // Envelope lookup: energy per *sample* in band b of source s at time t.
    let bin_samples = inp.bin_dt * inp.fs;
    let env_at = |s: usize, b: usize, t: f64| -> f64 {
        let e = &inp.envelopes[s][b];
        if e.is_empty() {
            return 0.0;
        }
        let x = t / inp.bin_dt - 0.5;
        if x <= 0.0 {
            return e[0] / bin_samples;
        }
        let i = x as usize;
        if i + 1 >= e.len() {
            return 0.0;
        }
        let f = x - i as f64;
        (e[i] * (1.0 - f) + e[i + 1] * f) / bin_samples
    };

    // 0 and 1 are L and R. Preserve the old sub stream (2). Route equal
    // main feeds to a separate stream (3), even in a pass with subs muted.
    // Unequal feeds need the two correlated responses below.
    const COV: usize = 4;
    let group_of = |s: usize| -> usize {
        match (inp.mix[s][0] != 0.0, inp.mix[s][1] != 0.0) {
            (true, false) => 0,
            (false, true) => 1,
            (true, true) if inp.mix[s][0] != inp.mix[s][1] => COV,
            (true, true) if sub.is_some() && sub != Some(s) => 3,
            _ => 2,
        }
    };

    let mut planner = RealFftPlanner::<f64>::new();
    let ifft = planner.plan_fft_inverse(n);
    let mut spec = ifft.make_input_vec();
    let mut frame = ifft.make_output_vec();
    let mut scratch = ifft.make_scratch_vec();

    // Frame m covers output samples [m·hop - (n - hop), m·hop + hop).
    let first_start = -((n - hop) as i64);
    let frames = (len as i64 - first_start) / hop as i64 + 1;
    let t_first = inp.t0 + (first_start as f64 + n as f64 / 2.0) / inp.fs;
    let mut air: Vec<f64> = (0..nbins)
        .map(|k| {
            if k == 0 || k == nbins - 1 {
                0.0
            } else {
                (-(inp.air_m)(k as f64 * df) * inp.c * t_first.max(0.0)).exp()
            }
        })
        .collect();

    // Padded per-source band densities (energy per sample per Hz).
    let mut dens = vec![0f64; nb + 2];
    // Per group and input: energy per bin (before air and receiver).
    let mut energy = vec![vec![0f64; nbins]; 2 * COV];
    // Unequal feeds: covariance of the responses to the two inputs per bin
    // (left·left, right·right, left·right).
    let mut cov = vec![vec![0f64; nbins]; 3];
    let mut z1 = vec![Complex::new(0.0, 0.0); nbins];
    let mut z2 = vec![Complex::new(0.0, 0.0); nbins];
    // Second process for unequal feeds.
    let mut y1 = vec![Complex::new(0.0, 0.0); nbins];
    let mut y2 = vec![Complex::new(0.0, 0.0); nbins];
    let zero = Complex::new(0.0, 0.0);
    let mut specs: Vec<Vec<Complex<f64>>> = vec![vec![zero; nbins]; 4];
    for m in 0..frames {
        let start = first_start + m * hop as i64;
        let t_center = inp.t0 + (start as f64 + n as f64 / 2.0) / inp.fs;
        for e in energy.iter_mut().chain(cov.iter_mut()) {
            e.iter_mut().for_each(|v| *v = 0.0);
        }
        let mut active = [false; COV + 1];
        for s in 0..ns {
            let mut any = false;
            for b in 0..nb {
                // ESD level → energy per sample per Hz (one-sided spectrum).
                let e = env_at(s, b, t_center) / (0.5 * inp.fs);
                any |= e > 0.0;
                dens[b + 1] = e;
            }
            if !any {
                continue;
            }
            let g = group_of(s);
            active[g] = true;
            if g == COV {
                let (a, b) = (inp.mix[s][0], inp.mix[s][1]);
                for k in 1..nbins - 1 {
                    let e = dens[b0[k]] * (1.0 - wt[k]) + dens[b0[k] + 1] * wt[k];
                    cov[0][k] += a * a * e;
                    cov[1][k] += b * b * e;
                    cov[2][k] += a * b * e;
                }
                continue;
            }
            for input in 0..2 {
                let mix2 = inp.mix[s][input] * inp.mix[s][input];
                if mix2 == 0.0 {
                    continue;
                }
                let acc = &mut energy[g * 2 + input];
                for k in 1..nbins - 1 {
                    let e = dens[b0[k]] * (1.0 - wt[k]) + dens[b0[k] + 1] * wt[k];
                    acc[k] += mix2 * e;
                }
            }
        }
        if active.iter().any(|a| *a) {
            for s in specs.iter_mut() {
                s.iter_mut().for_each(|c| *c = zero);
            }
            if active[COV] {
                // Two independent processes (each with the receiver's
                // coherence between its channels) …
                for (g, a, b) in [(3u64, &mut z1, &mut z2), (4, &mut y1, &mut y2)] {
                    let mut r1 = Rng::stream(inp.seed ^ ((g + 1) << 40), m as u64 * 2);
                    let mut r2 = Rng::stream(inp.seed ^ ((g + 1) << 40), m as u64 * 2 + 1);
                    for k in 1..nbins - 1 {
                        a[k] = Complex::new(
                            r1.unit_variance_f32() as f64,
                            r1.unit_variance_f32() as f64,
                        ) * std::f64::consts::FRAC_1_SQRT_2;
                        let n = Complex::new(
                            r2.unit_variance_f32() as f64,
                            r2.unit_variance_f32() as f64,
                        ) * std::f64::consts::FRAC_1_SQRT_2;
                        b[k] = a[k] * coh_a[k] + n * coh_b[k];
                    }
                }
                // … mixed with the Cholesky factor of the covariance: the
                // left input hears the first, the right input a part of
                // the first and the rest from the second.
                for ch in 0..2 {
                    let (za, zb) = if ch == 0 { (&z1, &y1) } else { (&z2, &y2) };
                    let p = &pw[ch];
                    for k in 1..nbins - 1 {
                        let (c11, c22, c12) = (cov[0][k], cov[1][k], cov[2][k]);
                        if c11 <= 0.0 && c22 <= 0.0 {
                            continue;
                        }
                        let unit = (df * air[k] * extra[k] / (2.0 * cw)).sqrt() * p[k];
                        let m11 = c11.sqrt();
                        let m21 = if m11 > 0.0 { c12 / m11 } else { 0.0 };
                        // One source alone is fully coherent: no rest.
                        let rest = c22 - m21 * m21;
                        let m22 = if rest > 1e-12 * c22 { rest.sqrt() } else { 0.0 };
                        specs[ch][k] += za[k] * (m11 * unit);
                        specs[2 + ch][k] += (za[k] * m21 + zb[k] * m22) * unit;
                    }
                }
            }
            for (g, _) in active[..COV].iter().enumerate().filter(|(_, a)| **a) {
                // Streams 3 and 4 are reserved for the covariance pair.
                let stream = if g == 3 { 5 } else { g as u64 };
                let mut r1 = Rng::stream(inp.seed ^ ((stream + 1) << 40), m as u64 * 2);
                let mut r2 = Rng::stream(inp.seed ^ ((stream + 1) << 40), m as u64 * 2 + 1);
                for k in 1..nbins - 1 {
                    z1[k] =
                        Complex::new(r1.unit_variance_f32() as f64, r1.unit_variance_f32() as f64)
                            * std::f64::consts::FRAC_1_SQRT_2;
                    let b =
                        Complex::new(r2.unit_variance_f32() as f64, r2.unit_variance_f32() as f64)
                            * std::f64::consts::FRAC_1_SQRT_2;
                    // Second channel with the receiver's diffuse-field coherence.
                    z2[k] = z1[k] * coh_a[k] + b * coh_b[k];
                }
                for input in 0..2 {
                    let e = &energy[g * 2 + input];
                    for ch in 0..2 {
                        let z = if ch == 0 { &z1 } else { &z2 };
                        let sp = &mut specs[input * 2 + ch];
                        let p = &pw[ch];
                        for k in 1..nbins - 1 {
                            if e[k] > 0.0 {
                                // energy per sample per Hz × Δf × air × weight
                                // → |G'|² = s_k / (2 C_w)
                                let sk = e[k] * df * air[k] * extra[k];
                                sp[k] += z[k] * ((sk / (2.0 * cw)).sqrt() * p[k]);
                            }
                        }
                    }
                }
            }
            for input in 0..2 {
                for ch in 0..2 {
                    spec.copy_from_slice(&specs[input * 2 + ch]);
                    ifft.process_with_scratch(&mut spec, &mut frame, &mut scratch)
                        .expect("fft sizes are consistent");
                    let o = &mut out[input][ch];
                    for (i, (&v, &w)) in frame.iter().zip(&window).enumerate() {
                        let idx = start + i as i64;
                        if idx >= 0 && (idx as usize) < len {
                            o[idx as usize] += v * w;
                        }
                    }
                }
            }
        }
        for k in 1..nbins - 1 {
            air[k] *= air_step[k];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bands::BandSet;
    use crate::receiver::{ReceiverKind, ReceiverModel};

    fn variance(x: &[f64]) -> f64 {
        x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64
    }

    #[test]
    fn stationary_level_and_coherence() {
        let fs = 48000.0;
        let oct = BandSet::octaves(fs);
        let bin_dt = 0.001;
        let bins = 2000;
        // 1 kHz band only, constant ESD level 1e-3 per bin (per 48 samples).
        let mut env = vec![vec![0.0; bins]; oct.len()];
        env[5].fill(1e-3);
        let envelopes = vec![env];
        let third = BandSet::third_octaves(fs);
        let diffuse = ReceiverModel::new(ReceiverKind::Omni, &third, 343.0).diffuse();
        let no_air = |_f: f64| 0.0;
        let out = synthesize(&LateInput {
            fs,
            len: 96000,
            t0: 0.0,
            band_centers: &oct.centers,
            envelopes: &envelopes,
            bin_dt,
            mix: &[[1.0, 0.5]],
            air_m: &no_air,
            weight: None,
            c: 343.0,
            diffuse: &diffuse,
            seed: 3,
        });
        // In-band energy per sample = 1e-3/48 · BW/(fs/2).
        let bw = oct.upper[5] - oct.lower[5];
        let want = 1e-3 / 48.0 * bw / (fs / 2.0);
        let ratio_db = 10.0 * (variance(&out[0][0][20000..76000]) / want).log10();
        assert!(ratio_db.abs() < 0.6, "level error {ratio_db:.2} dB");
        // Omni: both channels identical; input R is input L scaled by 0.5.
        for i in (20000..76000).step_by(997) {
            assert!((out[0][0][i] - out[0][1][i]).abs() < 1e-12);
            assert!((out[1][0][i] - 0.5 * out[0][0][i]).abs() < 1e-12);
        }
    }

    #[test]
    fn sources_with_the_same_feed_add_in_energy_and_feeds_are_independent() {
        let fs = 48000.0;
        let oct = BandSet::octaves(fs);
        let env = vec![vec![1e-3; 1500]; oct.len()];
        // Two sources on the left input, one on the right.
        let envelopes = [env.clone(), env.clone(), env];
        let third = BandSet::third_octaves(fs);
        let diffuse = ReceiverModel::new(ReceiverKind::Omni, &third, 343.0).diffuse();
        let no_air = |_f: f64| 0.0;
        let half = |_f: f64| 0.5;
        let run = |mix: &[[f64; 2]], weight: Option<&dyn Fn(f64) -> f64>| {
            synthesize(&LateInput {
                fs,
                len: 60000,
                t0: 0.0,
                band_centers: &oct.centers,
                envelopes: &envelopes[..mix.len()],
                bin_dt: 0.001,
                mix,
                air_m: &no_air,
                weight,
                c: 343.0,
                diffuse: &diffuse,
                seed: 11,
            })
        };
        let one = run(&[[1.0, 0.0]], None);
        let three = run(&[[1.0, 0.0], [1.0, 0.0], [0.0, 1.0]], None);
        let seg = 10000..50000;
        let (v1, v2) = (
            variance(&one[0][0][seg.clone()]),
            variance(&three[0][0][seg.clone()]),
        );
        assert!((10.0 * (v2 / v1).log10() - 3.01).abs() < 0.1);
        // Left and right inputs are uncorrelated.
        let (l, r) = (&three[0][0][seg.clone()], &three[1][0][seg.clone()]);
        let corr = l.iter().zip(r).map(|(a, b)| a * b).sum::<f64>()
            / (variance(l) * variance(r)).sqrt()
            / l.len() as f64;
        assert!(corr.abs() < 0.05, "L/R correlation {corr}");
        assert!((variance(r) / v1 - 1.0).abs() < 0.1);
        // An amplitude weight of 0.5 lowers the level by 6 dB.
        let weighted = run(&[[1.0, 0.0]], Some(&half));
        let d = 10.0 * (variance(&weighted[0][0][seg.clone()]) / v1).log10();
        assert!((d + 6.02).abs() < 0.05, "{d}");

        // Two sources that both play both inputs, with different gains (the
        // inner hangs of a frontal system): each has a tail of its own.
        // The responses to the two inputs have the energy Σa²e and Σb²e and
        // the correlation Σab·e / √(Σa²e · Σb²e) — here 0.6, neither the 0
        // of separate feeds nor the 1 of one shared tail — and a mono
        // programme, which adds them, gets Σ(a + b)²e.
        let inner = run(&[[0.6, 0.2], [0.2, 0.6]], None);
        let (l, r) = (&inner[0][0][seg.clone()], &inner[1][0][seg.clone()]);
        for (x, name) in [(l, "left"), (r, "right")] {
            let d = 10.0 * (variance(x) / (0.4 * v1)).log10();
            assert!(d.abs() < 0.3, "{name} input: {d:.2} dB");
        }
        let corr = l.iter().zip(r).map(|(a, b)| a * b).sum::<f64>()
            / (variance(l) * variance(r)).sqrt()
            / l.len() as f64;
        assert!((corr - 0.6).abs() < 0.05, "correlation {corr}");
        let mono: Vec<f64> = l.iter().zip(r).map(|(a, b)| a + b).collect();
        let d = 10.0 * (variance(&mono) / (1.28 * v1)).log10();
        assert!(d.abs() < 0.3, "mono programme: {d:.2} dB");
        // A source that plays both inputs with the same gain is not
        // affected by them: its tail is the same in both.
        let with_centre = run(&[[0.6, 0.2], [0.2, 0.6], [0.5, 0.5]], None);
        let centre = run(&[[0.5, 0.5]], None);
        for i in seg.step_by(499) {
            let rest = with_centre[0][0][i] - inner[0][0][i];
            assert!((rest - centre[0][0][i]).abs() < 1e-12);
            assert!((centre[0][0][i] - centre[1][0][i]).abs() < 1e-12);
        }
    }
}
