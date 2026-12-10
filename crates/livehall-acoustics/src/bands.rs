//! Frequency band definitions (octave / third-octave, base-2 exact centres).

/// Octave-band centres used for energy-based parts of the model (ray tracing,
/// metrics). Exact base-2 values; the usual nominal labels are in
/// [`OCTAVE_LABELS`].
pub const OCTAVE_CENTERS: [f64; 10] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

pub const OCTAVE_LABELS: [&str; 10] = [
    "31.5", "63", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
];

/// A contiguous set of bands with their centre and edge frequencies.
#[derive(Clone, Debug, PartialEq)]
pub struct BandSet {
    pub centers: Vec<f64>,
    pub lower: Vec<f64>,
    pub upper: Vec<f64>,
}

impl BandSet {
    fn from_centers(centers: Vec<f64>, fraction: f64) -> Self {
        let k = 2f64.powf(fraction / 2.0);
        let lower = centers.iter().map(|c| c / k).collect();
        let upper = centers.iter().map(|c| c * k).collect();
        BandSet {
            centers,
            lower,
            upper,
        }
    }

    /// Octave bands 31.5 Hz – 16 kHz whose lower edge is below 0.45·fs.
    pub fn octaves(fs: f64) -> Self {
        let c: Vec<f64> = OCTAVE_CENTERS
            .iter()
            .copied()
            .filter(|&c| c / 2f64.sqrt() < 0.45 * fs)
            .collect();
        Self::from_centers(c, 1.0)
    }

    /// Third-octave bands 25 Hz – 20 kHz (base-2, 1 kHz reference) whose lower
    /// edge is below 0.45·fs.
    pub fn third_octaves(fs: f64) -> Self {
        let c: Vec<f64> = (-16..=13)
            .map(|k| 1000.0 * 2f64.powf(k as f64 / 3.0))
            .filter(|&c| c / 2f64.powf(1.0 / 6.0) < 0.45 * fs)
            .collect();
        Self::from_centers(c, 1.0 / 3.0)
    }

    pub fn len(&self) -> usize {
        self.centers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.centers.is_empty()
    }

    /// Crossover frequencies between adjacent bands (geometric means).
    pub fn crossovers(&self) -> Vec<f64> {
        self.centers
            .windows(2)
            .map(|w| (w[0] * w[1]).sqrt())
            .collect()
    }

    /// `n` log-spaced frequencies strictly inside band `b` (for band averages).
    pub fn sample_points(&self, b: usize, n: usize) -> Vec<f64> {
        let (lo, hi) = (self.lower[b].ln(), self.upper[b].ln());
        (0..n)
            .map(|i| (lo + (hi - lo) * (i as f64 + 0.5) / n as f64).exp())
            .collect()
    }

    /// Index of the band containing `f` (clamped).
    pub fn band_of(&self, f: f64) -> usize {
        let mut best = 0;
        let mut d = f64::INFINITY;
        for (i, &c) in self.centers.iter().enumerate() {
            let dd = (f.max(1e-9).ln() - c.ln()).abs();
            if dd < d {
                d = dd;
                best = i;
            }
        }
        best
    }
}

/// Linear interpolation in `log2(f)` of values tabulated at frequencies `fs`
/// (clamped outside the table).
pub fn interp_logf(freqs: &[f64], values: &[f64], f: f64) -> f64 {
    debug_assert_eq!(freqs.len(), values.len());
    let n = freqs.len();
    if f <= freqs[0] {
        return values[0];
    }
    if f >= freqs[n - 1] {
        return values[n - 1];
    }
    let lf = f.log2();
    for i in 0..n - 1 {
        if f <= freqs[i + 1] {
            let (a, b) = (freqs[i].log2(), freqs[i + 1].log2());
            let t = (lf - a) / (b - a);
            return values[i] + t * (values[i + 1] - values[i]);
        }
    }
    values[n - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_octaves_cover_audio_band() {
        let b = BandSet::third_octaves(48000.0);
        assert_eq!(b.len(), 30);
        assert!((b.centers[16] - 1000.0).abs() < 1e-9);
        assert!(b.centers[0] > 24.0 && b.centers[0] < 26.0);
        let x = b.crossovers();
        assert_eq!(x.len(), 29);
        for (i, &e) in x.iter().enumerate() {
            assert!((e - b.upper[i]).abs() < 1e-9);
        }
        // Low sample rates drop the top bands.
        assert!(BandSet::third_octaves(22050.0).len() < 30);
    }

    #[test]
    fn log_interp() {
        let f = [100.0, 1000.0];
        let v = [0.0, 1.0];
        assert!((interp_logf(&f, &v, 316.227_766) - 0.5).abs() < 1e-6);
        assert_eq!(interp_logf(&f, &v, 10.0), 0.0);
        assert_eq!(interp_logf(&f, &v, 1e5), 1.0);
    }
}
