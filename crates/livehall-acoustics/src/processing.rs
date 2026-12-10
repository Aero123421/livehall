//! Array processing: an individual level and EQ for each amplifier circuit of
//! a line array, chosen so that the level falls evenly from the first row to
//! the last and the air absorption of the long throws is made up for.
//!
//! This is the magnitude part of what current "array processing" systems do
//! with one filter per cabinet. Above a few hundred hertz every circuit of a
//! splayed line array covers its own stretch of the audience, so its level
//! there can be set almost independently of the others; at low frequencies
//! all cabinets reach every listener, a gain per circuit cannot shape the
//! coverage, and the processing leaves the array alone.

use crate::air::Atmosphere;
use crate::bands::BandSet;
use crate::error::{ensure, SceneError};
use crate::math::{smoothstep, Complex64, Vec3};
use crate::rig::{pressure_with, Element, Profile};
use serde::{Deserialize, Serialize};
use std::rc::Rc;

/// Settings of the array processing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArrayProcessing {
    /// Cabinets per amplifier circuit, counted from the top of the hang.
    pub cabinets_per_circuit: usize,
    /// Target: the level falls by this many dB per doubling of the distance
    /// from the hang (0 = the same level in every row, 6 = like a single
    /// loudspeaker).
    pub level_drop_db: f64,
    /// Make up for the air absorption of long throws, as far as
    /// `max_boost_db` allows. Without it the highs fade with distance as
    /// they do naturally.
    pub air_compensation: bool,
    /// Largest boost of a circuit in any band, dB.
    pub max_boost_db: f64,
    /// Largest cut of a circuit in any band, dB.
    pub max_cut_db: f64,
}

impl Default for ArrayProcessing {
    fn default() -> Self {
        ArrayProcessing {
            cabinets_per_circuit: 2,
            level_drop_db: 2.0,
            air_compensation: true,
            max_boost_db: 6.0,
            max_cut_db: 12.0,
        }
    }
}

impl ArrayProcessing {
    pub fn validate(&self) -> Result<(), SceneError> {
        ensure!(
            (1..=6).contains(&self.cabinets_per_circuit),
            "array processing: 1…6 cabinets per circuit"
        );
        ensure!(
            self.level_drop_db.is_finite() && (0.0..=6.0).contains(&self.level_drop_db),
            "array processing: level drop must be 0…6 dB per doubling of distance"
        );
        ensure!(
            self.max_boost_db.is_finite()
                && (0.0..=12.0).contains(&self.max_boost_db)
                && self.max_cut_db.is_finite()
                && (0.0..=24.0).contains(&self.max_cut_db),
            "array processing: boost 0…12 dB, cut 0…24 dB"
        );
        Ok(())
    }
}

/// `n` ear positions along the audience profile of a hang at plan position
/// `(x0, y0)` aimed at azimuth `az`, from the first row to the last, evenly
/// spaced in the logarithm of the distance.
pub fn audience_points(prof: &Profile, x0: f64, y0: f64, az: f64, n: usize) -> Vec<Vec3> {
    let near = prof.near.max(1.0);
    let far = prof.far.max(near + 1.0);
    (0..n)
        .map(|k| {
            let s = near * (far / near).powf(k as f64 / (n - 1).max(1) as f64);
            Vec3::new(x0 + s * az.sin(), y0 + s * az.cos(), prof.z_at(s))
        })
        .collect()
}

/// Mean of an EQ curve between 1 and 4 kHz, dB.
pub fn mid_gain_db(third: &BandSet, curve: &[f64]) -> f64 {
    let (mut sum, mut n) = (0.0, 0);
    for (b, v) in curve.iter().enumerate() {
        if (1000.0..=4000.0).contains(&third.centers[b]) {
            sum += v;
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

/// Band level (dB) at each point for the circuit gains `g_db`.
fn levels(contrib: &[Complex64], g_db: &[f64], nk: usize, nf: usize) -> Vec<f64> {
    let nz = g_db.len();
    let g: Vec<f64> = g_db.iter().map(|d| 10f64.powf(d / 20.0)).collect();
    (0..nk)
        .map(|k| {
            let mut e = 0.0;
            for j in 0..nf {
                let mut acc = Complex64::new(0.0, 0.0);
                for z in 0..nz {
                    acc += contrib[(z * nk + k) * nf + j] * g[z];
                }
                e += acc.norm_sqr();
            }
            10.0 * (e / nf as f64).max(1e-30).log10()
        })
        .collect()
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

/// EQ curve (dB per third-octave band) for each circuit of a hang.
///
/// `circuits` holds the elements of each circuit, `points` the audience
/// positions from the first row to the last, `origin` the centre of the
/// hang and `gains(f)` the amplitude gains of the elements' existing EQ
/// curves at frequency `f`.
#[allow(clippy::too_many_arguments)]
pub fn uniform_coverage(
    third: &BandSet,
    circuits: &[Vec<Element>],
    points: &[Vec3],
    origin: Vec3,
    c: f64,
    atm: &Atmosphere,
    p: &ArrayProcessing,
    gains: &dyn Fn(f64) -> Rc<[f64]>,
) -> Vec<Vec<f64>> {
    const NF: usize = 3;
    let (nb, nz, nk) = (third.len(), circuits.len(), points.len());
    let mut out = vec![vec![0.0; nb]; nz];
    if nz < 2 || nk < 2 {
        return out;
    }
    let dist: Vec<f64> = points.iter().map(|q| (*q - origin).norm()).collect();
    let r_far = dist[nk - 1];
    for b in 0..nb {
        let fc = third.centers[b];
        // Below 200 Hz the circuits cannot shape the coverage.
        let weight = smoothstep(fc.log2() - 200f64.log2());
        if weight <= 0.0 {
            continue;
        }
        let freqs = third.sample_points(b, NF);
        let mut contrib = vec![Complex64::new(0.0, 0.0); nz * nk * NF];
        for (j, &f) in freqs.iter().enumerate() {
            let g = gains(f);
            for z in 0..nz {
                for k in 0..nk {
                    contrib[(z * nk + k) * NF + j] =
                        pressure_with(&circuits[z], points[k], f, c, Some(atm), &g);
                }
            }
        }
        // Energy of each circuit alone at each point.
        let alone: Vec<f64> = (0..nz * nk)
            .map(|i| (0..NF).map(|j| contrib[i * NF + j].norm_sqr()).sum::<f64>() / NF as f64)
            .collect();
        // Target level relative to the last row.
        let air = atm.absorption_db_per_m(fc);
        let target: Vec<f64> = dist
            .iter()
            .map(|&r| {
                let natural = if p.air_compensation {
                    0.0
                } else {
                    air * (r_far - r)
                };
                -p.level_drop_db * (r / r_far).log2() + natural
            })
            .collect();
        // How far the level over the audience is from the target shape
        // (rms over the points, dB), for the circuit gains `g_db`.
        let deviation = |g_db: &[f64]| -> f64 {
            let l = levels(&contrib, g_db, nk, NF);
            let (ml, mt) = (mean(&l), mean(&target));
            (l.iter()
                .zip(&target)
                .map(|(a, t)| ((a - ml) - (t - mt)).powi(2))
                .sum::<f64>()
                / nk as f64)
                .sqrt()
        };
        let mut g_db = vec![0.0; nz];
        let mean0 = mean(&levels(&contrib, &g_db, nk, NF));
        // A step is kept only if it brings the level closer to the target;
        // otherwise the step is halved. The result is therefore never
        // further from the target than the untreated hang, and it does not
        // depend on where the iteration happens to stop. (Where the
        // circuits overlap — at low frequencies all of them reach every
        // seat — the update below is not a descent direction by itself.)
        let mut best = deviation(&g_db);
        let mut step = 0.5;
        for _ in 0..200 {
            let l = levels(&contrib, &g_db, nk, NF);
            let offset = mean(&l) - mean(&target);
            let mut next = g_db.clone();
            for z in 0..nz {
                // Error at the points this circuit is responsible for,
                // weighted with its share of the energy there.
                let (mut num, mut den) = (0.0, 0.0);
                for k in 0..nk {
                    let total: f64 = (0..nz)
                        .map(|q| 10f64.powf(g_db[q] / 10.0) * alone[q * nk + k])
                        .sum();
                    let share = 10f64.powf(g_db[z] / 10.0) * alone[z * nk + k] / total.max(1e-30);
                    num += share * (target[k] + offset - l[k]);
                    den += share;
                }
                if den > 1e-9 {
                    next[z] += step * num / den;
                }
            }
            // The processing shapes the coverage; it leaves the mean level
            // of the band where it was.
            let shift = mean0 - mean(&levels(&contrib, &next, nk, NF));
            for g in next.iter_mut() {
                *g = (*g + shift).clamp(-p.max_cut_db, p.max_boost_db);
            }
            let d = deviation(&next);
            if d < best - 1e-9 {
                best = d;
                g_db = next;
            } else {
                step *= 0.5;
                if step < 0.01 {
                    break;
                }
            }
        }
        for z in 0..nz {
            out[z][b] = g_db[z] * weight;
        }
    }
    // Gentle curves: 1-2-1 over the bands.
    for curve in out.iter_mut() {
        let prev = curve.clone();
        for b in 0..nb {
            let l = prev[b.saturating_sub(1)];
            let r = prev[(b + 1).min(nb - 1)];
            curve[b] = 0.25 * l + 0.5 * prev[b] + 0.25 * r;
        }
    }
    out
}
