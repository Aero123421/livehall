//! Room-acoustic parameters from impulse responses (ISO 3382-1):
//! EDT, T20, T30 (Schroeder backward integration and least-squares fit),
//! clarity C80, definition D50, centre time Ts.

use crate::bands::{OCTAVE_CENTERS, OCTAVE_LABELS};
use crate::iir::{butter_highpass, butter_lowpass};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct BandMetrics {
    pub band: &'static str,
    pub center_hz: f64,
    /// Early decay time (0 … −10 dB), s.
    pub edt: Option<f64>,
    /// Reverberation time from −5 … −25 dB, s.
    pub t20: Option<f64>,
    /// Reverberation time from −5 … −35 dB, s.
    pub t30: Option<f64>,
    /// Clarity, dB.
    pub c80: f64,
    /// Definition, 0 … 1.
    pub d50: f64,
    /// Centre time, ms.
    pub ts_ms: f64,
    /// Total band energy, dB re the broadband energy.
    pub level_db: f64,
}

/// Schroeder energy decay curve in dB (0 dB at the start).
pub fn schroeder_db(x: &[f64]) -> Vec<f64> {
    let e: Vec<f64> = x.iter().map(|v| v * v).collect();
    schroeder_db_energy(&e)
}

/// Schroeder decay curve of an energy-time curve (squared pressure).
pub fn schroeder_db_energy(e: &[f64]) -> Vec<f64> {
    let mut edc = vec![0.0; e.len()];
    let mut acc = 0.0;
    for i in (0..e.len()).rev() {
        acc += e[i];
        edc[i] = acc;
    }
    let e0 = edc.first().copied().unwrap_or(0.0).max(1e-300);
    edc.iter()
        .map(|e| 10.0 * (e / e0).max(1e-300).log10())
        .collect()
}

/// Decay time (extrapolated to 60 dB) from a least-squares fit of the EDC
/// between `from_db` and `to_db` (both ≤ 0).
pub fn decay_time(edc_db: &[f64], fs: f64, from_db: f64, to_db: f64) -> Option<f64> {
    let start = edc_db.iter().position(|&v| v <= from_db)?;
    let end = edc_db.iter().position(|&v| v <= to_db)?;
    if end <= start + 2 {
        return None;
    }
    let n = (end - start) as f64;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0);
    for (i, &y) in edc_db[start..end].iter().enumerate() {
        let x = (start + i) as f64 / fs;
        sx += x;
        sy += y;
        sxx += x * x;
        sxy += x * y;
    }
    let slope = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    if slope >= 0.0 {
        return None;
    }
    Some(-60.0 / slope)
}

/// Index of the direct sound: first sample within 20 dB of the peak.
pub fn onset(x: &[f64]) -> usize {
    let peak = x.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    x.iter().position(|v| v.abs() >= 0.1 * peak).unwrap_or(0)
}

/// The same for an energy-time curve.
fn onset_energy(e: &[f64]) -> usize {
    let peak = e.iter().fold(0.0f64, |m, v| m.max(*v));
    e.iter().position(|v| *v >= 0.01 * peak).unwrap_or(0)
}

#[cfg(test)]
fn time_params(x: &[f64], fs: f64, t0: usize) -> (f64, f64, f64) {
    let e: Vec<f64> = x.iter().map(|v| v * v).collect();
    time_params_energy(&e, fs, t0)
}

fn time_params_energy(energy: &[f64], fs: f64, t0: usize) -> (f64, f64, f64) {
    let n80 = t0 + (0.080 * fs) as usize;
    let n50 = t0 + (0.050 * fs) as usize;
    let (mut e_all, mut e80, mut e50, mut te) = (0.0, 0.0, 0.0, 0.0);
    // The zero-phase filter spreads the onset to both sides of t0.
    // Integrate both lobes and keep the physical time origin for the
    // gates and the signed first moment.
    for (i, &e) in energy.iter().enumerate() {
        e_all += e;
        if i < n80 {
            e80 += e;
        }
        if i < n50 {
            e50 += e;
        }
        te += e * (i as f64 - t0 as f64) / fs;
    }
    let c80 = 10.0 * (e80.max(1e-300) / (e_all - e80).max(1e-300)).log10();
    let d50 = if e_all > 0.0 { e50 / e_all } else { 0.0 };
    let ts = if e_all > 0.0 {
        (te / e_all * 1000.0).max(0.0)
    } else {
        0.0
    };
    (c80, d50, ts)
}

/// Octave-band filter (zero phase, 8th-order Butterworth band edges).
pub fn octave_filter(x: &[f64], fs: f64, center: f64) -> Vec<f64> {
    let lo = center / 2f64.sqrt();
    let hi = (center * 2f64.sqrt()).min(0.45 * fs);
    let mut y = x.to_vec();
    butter_highpass(fs, lo, 4).filtfilt(&mut y);
    if hi < 0.449 * fs {
        butter_lowpass(fs, hi, 4).filtfilt(&mut y);
    }
    y
}

/// ISO 3382 parameters in the octave bands 63 Hz … 8 kHz.
pub fn analyze(ir: &[f64], fs: f64) -> Vec<BandMetrics> {
    analyze_multi(&[ir], fs)
}

/// The same from several impulse responses whose energies add: the response
/// to mutually uncorrelated excitation signals (e.g. the left and the right
/// channel of a stereo PA driven with independent noise). Unlike the response
/// to a mono signal, the result does not depend on where the microphone sits
/// in the interference pattern between the two hangs.
pub fn analyze_multi(irs: &[&[f64]], fs: f64) -> Vec<BandMetrics> {
    // Pad so that zero-phase filtering has room on both sides.
    let pad = (0.25 * fs) as usize;
    let len = irs.iter().map(|x| x.len()).max().unwrap_or(0) + 2 * pad;
    let padded: Vec<Vec<f64>> = irs
        .iter()
        .map(|ir| {
            let mut x = vec![0.0; len];
            x[pad..pad + ir.len()].copy_from_slice(ir);
            x
        })
        .collect();
    let energy = |signals: &[Vec<f64>]| {
        let mut e = vec![0.0; len];
        for x in signals {
            for (a, v) in e.iter_mut().zip(x) {
                *a += v * v;
            }
        }
        e
    };
    let broadband = energy(&padded);
    let t0 = onset_energy(&broadband);
    let e_bb: f64 = broadband.iter().sum::<f64>().max(1e-300);
    (1..9)
        .filter(|&b| OCTAVE_CENTERS[b] * 2f64.sqrt() < 0.5 * fs)
        .map(|b| {
            let filtered: Vec<Vec<f64>> = padded
                .iter()
                .map(|x| octave_filter(x, fs, OCTAVE_CENTERS[b]))
                .collect();
            let y = energy(&filtered);
            // Decay slopes still describe the post-onset decay only.
            let edc = schroeder_db_energy(&y[t0..]);
            let (c80, d50, ts) = time_params_energy(&y, fs, t0);
            let e: f64 = y.iter().sum();
            BandMetrics {
                band: OCTAVE_LABELS[b],
                center_hz: OCTAVE_CENTERS[b],
                edt: decay_time(&edc, fs, -0.0001, -10.0),
                t20: decay_time(&edc, fs, -5.0, -25.0),
                t30: decay_time(&edc, fs, -5.0, -35.0),
                c80,
                d50,
                ts_ms: ts,
                level_db: 10.0 * (e / e_bb).max(1e-300).log10(),
            }
        })
        .collect()
}

/// Mean of `T30` (or `T20` if unavailable) over the 500 Hz and 1 kHz bands.
pub fn t_mid(m: &[BandMetrics]) -> Option<f64> {
    let v: Vec<f64> = m
        .iter()
        .filter(|b| b.center_hz == 500.0 || b.center_hz == 1000.0)
        .filter_map(|b| b.t30.or(b.t20))
        .collect();
    if v.is_empty() {
        None
    } else {
        Some(v.iter().sum::<f64>() / v.len() as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// Relative standard deviation of a reverberation-time estimate from a
    /// single noise decay (ISO 3382-2:2008, eq. 1, N = 1).
    pub(crate) fn iso_rel_sigma(bandwidth: f64, t: f64) -> f64 {
        let bt = bandwidth * t;
        0.88 * ((1.0 + 1.52 / bt) / bt).sqrt()
    }

    #[test]
    fn recovers_exponential_decay() {
        let fs = 48000.0;
        let t60 = 1.7;
        let n = (3.0 * fs) as usize;
        let runs = 6;
        let mut sum30 = [0.0; 8];
        let mut sum20 = [0.0; 8];
        let mut centers = [0.0; 8];
        for seed in 0..runs {
            let mut r = Rng::new(100 + seed);
            let mut ir: Vec<f64> = (0..n)
                .map(|i| r.gaussian() * 10f64.powf(-3.0 * i as f64 / fs / t60))
                .collect();
            ir[0] = 30.0; // a direct sound
            for (i, b) in analyze(&ir, fs).iter().enumerate() {
                sum30[i] += b.t30.unwrap() / runs as f64;
                sum20[i] += b.t20.unwrap() / runs as f64;
                centers[i] = b.center_hz;
            }
        }
        for i in 0..8 {
            let bw = centers[i] * (2f64.sqrt() - 1.0 / 2f64.sqrt());
            let tol = 3.5 * iso_rel_sigma(bw, t60) / (runs as f64).sqrt();
            assert!(
                (sum30[i] / t60 - 1.0).abs() < tol,
                "{} Hz: T30 {:.3} (tol {:.1}%)",
                centers[i],
                sum30[i],
                tol * 100.0
            );
            assert!(
                (sum20[i] / t60 - 1.0).abs() < 1.3 * tol,
                "{} Hz: T20 {:.3}",
                centers[i],
                sum20[i]
            );
        }
    }

    #[test]
    fn uncorrelated_sources_add_as_energies() {
        // Two identical responses, one of them polarity-inverted: the mono sum
        // vanishes, the energy sum is that of one response plus 3 dB — and all
        // time-domain parameters are those of the single response.
        let fs = 48000.0;
        let mut r = Rng::new(9);
        let a: Vec<f64> = (0..48000)
            .map(|i| r.gaussian() * 10f64.powf(-3.0 * i as f64 / fs / 0.8))
            .collect();
        let b: Vec<f64> = a.iter().map(|v| -v).collect();
        let one = analyze(&a, fs);
        let two = analyze_multi(&[&a, &b], fs);
        for (x, y) in one.iter().zip(&two) {
            assert!((x.c80 - y.c80).abs() < 1e-9);
            assert!((x.t30.unwrap() - y.t30.unwrap()).abs() < 1e-9);
            assert!((x.level_db - y.level_db).abs() < 1e-9);
        }
    }

    #[test]
    fn clarity_of_known_response() {
        // Two impulses: equal energy before and after 80 ms → C80 = 0 dB.
        let fs = 48000.0;
        let mut ir = vec![0.0; 48000];
        ir[100] = 1.0;
        ir[100 + (0.2 * fs) as usize] = 1.0;
        let (c80, d50, _) = time_params(&ir, fs, 100);
        assert!(c80.abs() < 1e-9);
        assert!((d50 - 0.5).abs() < 1e-12);
        let band = |ir: &[f64]| {
            analyze(ir, fs)
                .into_iter()
                .find(|b| b.center_hz == 1000.0)
                .unwrap()
        };
        let m = band(&ir);
        assert!(
            m.c80.abs() < 1e-6 && (m.d50 - 0.5).abs() < 1e-6 && (m.ts_ms - 100.).abs() < 1e-5,
            "{m:?}"
        );
        for ms in [48, 52, 78, 82] {
            ir.fill(0.);
            ir[0] = 1.;
            ir[ms * 48] = 1.;
            let m = band(&ir);
            assert_eq!(m.c80 > 3., ms < 80);
            assert_eq!(m.d50 > 0.75, ms < 50);
            assert!((m.ts_ms - ms as f64 / 2.).abs() < 0.01);
        }
    }
}
