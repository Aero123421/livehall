//! Stochastic ray tracing with "diffuse rain" detection (Heinz 1993,
//! Schröder 2011) for the energy decay of the reverberant field.
//!
//! Rays carry the source's far-field power balloon, so a line array that is
//! aimed at the (absorbing) audience excites less reverberation than an
//! omnidirectional source – exactly why line arrays sound drier in large
//! rooms. Launch directions are importance-sampled from that balloon, and the
//! end of the decay, where too few rays are left to carry it, is continued
//! exponentially ([`Histogram::extrapolate_tail`]). At every
//! reflection the energy leaving the surface is "rained" onto the receiver as
//! a Lambert source: `E·cosθ/(π d²)`, in the same units as the direct sound
//! (`|p|² = 1/r²` for a unit source). Air absorption is applied afterwards as
//! a function of travel time, which is exact and costs nothing per ray.

use crate::bands::BandSet;
use crate::geometry::{tangent_basis, Face, Room};
use crate::math::{fibonacci_sphere, Complex64, Mat3, Vec3};
use crate::rng::Rng;
use std::f64::consts::PI;

/// Far-field band power `|P(d)|²` of a source, tabulated over directions.
#[derive(Clone, Debug)]
pub struct Balloon {
    n_el: usize,
    n_az: usize,
    nb: usize,
    data: Vec<f64>,
}

impl Balloon {
    /// Tabulate `|p(d, f)|²` averaged over `samples` frequencies in each band,
    /// on a grid of `n_el` elevations × `n_az` azimuths.
    pub fn compute(
        bands: &BandSet,
        n_el: usize,
        n_az: usize,
        samples: usize,
        p: impl Fn(Vec3, f64) -> Complex64,
    ) -> Balloon {
        Self::compute_power(bands, n_el, n_az, samples, |d, f| p(d, f).norm_sqr())
    }

    /// As [`Balloon::compute`] with a function returning the power directly
    /// (e.g. an incoherent sum of separate arrays).
    pub fn compute_power(
        bands: &BandSet,
        n_el: usize,
        n_az: usize,
        samples: usize,
        p: impl Fn(Vec3, f64) -> f64,
    ) -> Balloon {
        let nb = bands.len();
        let freqs: Vec<Vec<f64>> = (0..nb).map(|b| bands.sample_points(b, samples)).collect();
        let mut data = vec![0.0; n_el * n_az * nb];
        for ie in 0..n_el {
            let el = -PI / 2.0 + PI * ie as f64 / (n_el - 1) as f64;
            for ia in 0..n_az {
                let az = 2.0 * PI * ia as f64 / n_az as f64;
                let d = Vec3::new(el.cos() * az.cos(), el.cos() * az.sin(), el.sin());
                for (b, fs) in freqs.iter().enumerate() {
                    let e: f64 = fs.iter().map(|&f| p(d, f)).sum::<f64>() / fs.len() as f64;
                    data[(ie * n_az + ia) * nb + b] = e;
                }
            }
        }
        Balloon {
            n_el,
            n_az,
            nb,
            data,
        }
    }

    /// An omnidirectional balloon with the given band powers.
    pub fn omni(powers: &[f64]) -> Balloon {
        Balloon {
            n_el: 2,
            n_az: 1,
            nb: powers.len(),
            data: powers.iter().chain(powers.iter()).copied().collect(),
        }
    }

    pub fn bands(&self) -> usize {
        self.nb
    }

    /// Multiply the power in every direction and band by `k`.
    pub fn scale(&mut self, k: f64) {
        self.data.iter_mut().for_each(|v| *v *= k);
    }

    /// Bilinearly interpolated band powers in direction `d` (unit).
    pub fn power(&self, d: Vec3, out: &mut [f64]) {
        let el = d.z.clamp(-1.0, 1.0).asin();
        let fe = ((el + PI / 2.0) / PI * (self.n_el - 1) as f64).clamp(0.0, (self.n_el - 1) as f64);
        let ie = (fe as usize).min(self.n_el.saturating_sub(2));
        let te = (fe - ie as f64).clamp(0.0, 1.0);
        let mut az = d.y.atan2(d.x);
        if az < 0.0 {
            az += 2.0 * PI;
        }
        let fa = az / (2.0 * PI) * self.n_az as f64;
        let ia = (fa as usize) % self.n_az;
        let ta = fa - fa.floor();
        let ia2 = (ia + 1) % self.n_az;
        let ie2 = (ie + 1).min(self.n_el - 1);
        let nb = self.nb;
        for (b, o) in out.iter_mut().enumerate().take(nb) {
            let v = |e: usize, a: usize| self.data[(e * self.n_az + a) * nb + b];
            let lo = v(ie, ia) * (1.0 - ta) + v(ie, ia2) * ta;
            let hi = v(ie2, ia) * (1.0 - ta) + v(ie2, ia2) * ta;
            *o = lo * (1.0 - te) + hi * te;
        }
    }

    /// Solid-angle average of the band powers (`W/4π` in our units).
    pub fn mean_power(&self) -> Vec<f64> {
        let dirs = fibonacci_sphere(4000);
        let mut acc = vec![0.0; self.nb];
        let mut tmp = vec![0.0; self.nb];
        for d in &dirs {
            self.power(*d, &mut tmp);
            for (a, t) in acc.iter_mut().zip(&tmp) {
                *a += t;
            }
        }
        acc.iter().map(|a| a / dirs.len() as f64).collect()
    }
}

/// Length of the segments over which the statistical reliability of a
/// histogram is judged, s.
pub const SEG_DT: f64 = 0.1;

/// Energy-time histogram per band (no air absorption applied).
#[derive(Clone, Debug)]
pub struct Histogram {
    pub bin_dt: f64,
    pub bins: usize,
    pub bands: usize,
    /// `data[band * bins + bin]`: energy (|p|²·s units of the direct sound).
    pub data: Vec<f64>,
    /// Number of [`SEG_DT`] segments.
    pub segments: usize,
    /// `sq[band * segments + segment]`: sum of the squared contributions.
    pub sq: Vec<f64>,
}

impl Histogram {
    pub fn new(bands: usize, bins: usize, bin_dt: f64) -> Self {
        let segments = (bins as f64 * bin_dt / SEG_DT).ceil() as usize + 1;
        Histogram {
            bin_dt,
            bins,
            bands,
            data: vec![0.0; bands * bins],
            segments,
            sq: vec![0.0; bands * segments],
        }
    }

    #[inline]
    pub fn band(&self, b: usize) -> &[f64] {
        &self.data[b * self.bins..(b + 1) * self.bins]
    }

    #[inline]
    pub fn band_mut(&mut self, b: usize) -> &mut [f64] {
        &mut self.data[b * self.bins..(b + 1) * self.bins]
    }

    /// Replace the statistically unreliable end of every band by an
    /// exponential continuation and return, per band, the time from which
    /// this was done.
    ///
    /// In a room with uneven absorption the late energy is carried by ever
    /// fewer rays — those that happened to miss the absorbing surfaces — and
    /// in the end by none: the histogram turns into isolated spikes and then
    /// falls off a cliff, long before the real decay is over. The effective
    /// number of contributions per segment, `(Σw)² / Σw²`, measures this.
    /// After the last segment where it reaches `min_contributions`, the band
    /// is replaced by the exponential decay fitted (least squares on the
    /// level in dB) to the second half of the response before that point.
    /// With the population control of [`trace`] this only concerns the very
    /// end of the decay (below −90 dB) or traces with very few rays.
    pub fn extrapolate_tail(&mut self, min_contributions: f64) -> Vec<Option<f64>> {
        let per_seg = ((SEG_DT / self.bin_dt).round() as usize).max(1);
        let full = self.bins / per_seg;
        let mut limits = vec![None; self.bands];
        for (b, slot) in limits.iter_mut().enumerate() {
            let energy: Vec<f64> = {
                let data = self.band(b);
                (0..full)
                    .map(|s| data[s * per_seg..(s + 1) * per_seg].iter().sum())
                    .collect()
            };
            let Some(peak) = (0..full)
                .filter(|&s| energy[s] > 0.0)
                .max_by(|&i, &j| energy[i].total_cmp(&energy[j]))
            else {
                continue;
            };
            let sq = &self.sq[b * self.segments..(b + 1) * self.segments];
            let reliable =
                |s: &usize| energy[*s] * energy[*s] >= min_contributions * sq[*s].max(1e-300);
            // Everything after the last reliable segment is replaced.
            let limit = (0..full).rev().find(reliable).map_or(0, |s| s + 1);
            if limit >= full || limit <= peak + 1 {
                continue;
            }
            // Fit window: the second half of the reliable part, and only
            // what lies at least 5 dB below the maximum (the build-up of the
            // reverberant field is not part of the decay).
            let level = |s: usize| ((s as f64 + 0.5) * SEG_DT, 10.0 * energy[s].log10());
            let decaying = |s: &usize| energy[*s] > 0.0 && energy[*s] < 0.316 * energy[peak];
            let window = |from: usize| -> Vec<(f64, f64)> {
                (from..limit).filter(decaying).map(level).collect()
            };
            let mut pts = window((peak + 1).max(limit / 2));
            if pts.len() < 4 {
                pts = window(peak + 1);
            }
            if pts.len() < 3 {
                pts = (peak..limit)
                    .filter(|s| energy[*s] > 0.0)
                    .map(level)
                    .collect();
            }
            if pts.len() < 2 {
                continue;
            }
            let n = pts.len() as f64;
            let (mt, ml) = pts
                .iter()
                .fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
            let (stt, stl) = pts.iter().fold((0.0, 0.0), |a, p| {
                (a.0 + (p.0 - mt) * (p.0 - mt), a.1 + (p.0 - mt) * (p.1 - ml))
            });
            // No slower than 60 dB in 20 s: the tail must end.
            let slope = (stl / stt.max(1e-12)).min(-3.0);
            // The mean of an exponential over a segment exceeds its value at
            // the segment centre by sinh(x)/x.
            let x = -slope * (10f64.ln() / 10.0) * SEG_DT / 2.0;
            let scale = x / x.sinh() / per_seg as f64;
            let bin_dt = self.bin_dt;
            for (i, v) in self
                .band_mut(b)
                .iter_mut()
                .enumerate()
                .skip(limit * per_seg)
            {
                let t = (i as f64 + 0.5) * bin_dt;
                *v = 10f64.powf((ml + slope * (t - mt)) / 10.0) * scale;
            }
            *slot = Some(limit as f64 * SEG_DT);
        }
        limits
    }
}

/// Per-material octave-band absorption and mean scattering.
pub struct OctaveMaterials {
    pub alpha: Vec<Vec<f64>>,
    pub scattering: Vec<f64>,
    pub open: Vec<bool>,
}

impl OctaveMaterials {
    pub fn new(room: &Room, bands: &BandSet) -> Self {
        OctaveMaterials {
            alpha: room
                .materials
                .iter()
                .map(|m| bands.centers.iter().map(|&f| m.alpha(f)).collect())
                .collect(),
            scattering: room
                .materials
                .iter()
                .map(|m| {
                    (m.scattering_at(500.0) + m.scattering_at(1000.0) + m.scattering_at(2000.0))
                        / 3.0
                })
                .collect(),
            open: room.materials.iter().map(|m| m.is_open()).collect(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TraceParams {
    pub n_rays: usize,
    pub max_time: f64,
    pub bin_dt: f64,
    pub c: f64,
    pub seed: u64,
    /// Only the first `active_bands` bands are traced (the others stay zero).
    pub active_bands: usize,
}

/// Cosine-weighted direction around the unit normal `n`.
#[inline]
fn lambert(n: Vec3, rng: &mut Rng) -> Vec3 {
    let u1 = rng.uniform();
    let u2 = rng.uniform();
    let r = u1.sqrt();
    let phi = 2.0 * PI * u2;
    let (a, b) = (r * phi.cos(), r * phi.sin());
    let nz = (1.0 - u1).max(0.0).sqrt().max(1e-9);
    let (t1, t2) = tangent_basis(n);
    t1 * a + t2 * b + n * nz
}

/// Trace rays from `source` and accumulate the diffuse-rain histogram at
/// `receiver`. Works for any convex room (box with cut planes).
pub fn trace(
    room: &Room,
    mats: &OctaveMaterials,
    source: Vec3,
    balloon: &Balloon,
    receiver: Vec3,
    p: &TraceParams,
) -> Histogram {
    let nb = balloon.bands();
    let active = p.active_bands.min(nb);
    let bins = (p.max_time / p.bin_dt).ceil() as usize + 1;
    let mut hist = Histogram::new(nb, bins, p.bin_dt);
    let max_dist = p.max_time * p.c;
    let mut rng = Rng::stream(p.seed, 0x5EED_7A1C);
    let rot = Mat3::random_rotation(rng.uniform(), rng.uniform(), rng.uniform());
    let n_rays = p.n_rays.max(1);
    let inv_bin = 1.0 / (p.c * p.bin_dt);
    let seg_per_bin = p.bin_dt / SEG_DT;
    let segments = hist.segments;

    // ---- importance sampling of the launch directions -------------------------
    // A line array radiates most of its power into a few percent of the
    // sphere. Rays spread evenly over the sphere would leave that power to a
    // handful of rays, so directions are drawn in proportion to the radiated
    // power instead (band-averaged, every band normalised to its mean), mixed
    // half and half with the uniform distribution so that no band is ever
    // undersampled by more than a factor of two. Candidates: a randomly
    // rotated Fibonacci lattice with eight directions per ray; selection by
    // systematic resampling; each selected direction is jittered within its
    // lattice cell.
    let m = 8 * n_rays;
    let cand: Vec<Vec3> = fibonacci_sphere(m)
        .into_iter()
        .map(|d| rot.apply(d))
        .collect();
    let mut e = vec![0.0; nb];
    let mut power = vec![0.0; m * active];
    let mut mean = vec![0.0; active];
    for (i, d) in cand.iter().enumerate() {
        balloon.power(*d, &mut e);
        for b in 0..active {
            power[i * active + b] = e[b];
            mean[b] += e[b] / m as f64;
        }
    }
    let lit = mean.iter().filter(|v| **v > 0.0).count().max(1) as f64;
    let importance: Vec<f64> = (0..m)
        .map(|i| {
            let q: f64 = (0..active)
                .filter(|&b| mean[b] > 0.0)
                .map(|b| power[i * active + b] / mean[b])
                .sum::<f64>()
                / lit;
            0.5 + 0.5 * q
        })
        .collect();
    let total: f64 = importance.iter().sum();
    let cell_cos = 1.0 - 2.0 / m as f64;
    let offset = rng.uniform();
    let (mut next, mut cumulative) = (0usize, 0.0);
    let mut rays: Vec<Ray> = Vec::with_capacity(2 * n_rays);
    let mut energy: Vec<f64> = Vec::with_capacity(2 * n_rays * active);
    let mut initial = vec![0.0; active];
    for k in 0..n_rays {
        let target = (k as f64 + offset) / n_rays as f64 * total;
        while next + 1 < m && cumulative + importance[next] < target {
            cumulative += importance[next];
            next += 1;
        }
        let i = next;
        // Energy per ray: ∫P dΩ ≈ (4π/m)·ΣP, sampled with probability
        // importance/total, n_rays times.
        let w0 = 4.0 * PI / m as f64 * total / (n_rays as f64 * importance[i]);
        if (0..active).all(|b| power[i * active + b] <= 0.0) {
            continue;
        }
        // Jitter within the lattice cell (a cap of solid angle 4π/m).
        let cos_t = 1.0 - rng.uniform() * (1.0 - cell_cos);
        let sin_t = (1.0 - cos_t * cos_t).max(0.0).sqrt();
        let phi = 2.0 * PI * rng.uniform();
        let (t1, t2) = tangent_basis(cand[i]);
        let dir =
            (cand[i] * cos_t + t1 * (sin_t * phi.cos()) + t2 * (sin_t * phi.sin())).normalized();
        rays.push(Ray {
            pos: source,
            dir,
            travelled: 0.0,
            pending: None,
            alive: true,
        });
        for b in 0..active {
            let v = power[i * active + b] * w0;
            energy.push(v);
            initial[b] += v;
        }
    }

    // ---- tracing with population control ---------------------------------------
    // All rays advance in lock-step, one mean free path at a time. After
    // every step the population is rebalanced: a ray's weight is its share
    // of the energy still in the room (the largest over the bands); rays
    // with more than twice the average weight are split into copies, rays
    // with less than half play Russian roulette (survivors are scaled up, so
    // the expectation is unchanged). Without this, in a room with uneven
    // absorption the late energy ends up with the few rays that happened to
    // miss the audience and the decay turns into noise; with it, the number
    // of rays carrying the energy stays constant down to −90 dB.
    let step = (4.0 * room.volume() / room.surface_area()).max(0.5);
    // Half-width of the surface patch a reflection close to the receiver
    // stands for (see `patch_kernel`), and the distance below which it is used.
    let patch = (0.03 * room.surface_area().sqrt()).clamp(0.75, 3.0);
    let near2 = (8.0 * patch) * (8.0 * patch);
    let mut live: Vec<bool> = initial.iter().map(|v| *v > 0.0).collect();
    let mut totals = vec![0.0; active];
    let mut next_rays: Vec<Ray> = Vec::with_capacity(2 * n_rays);
    let mut next_energy: Vec<f64> = Vec::with_capacity(2 * n_rays * active);
    let mut horizon = 0.0;
    while !rays.is_empty() && horizon < max_dist {
        horizon += step;
        for (ray, e) in rays.iter_mut().zip(energy.chunks_exact_mut(active)) {
            loop {
                let (t, face) = match ray.pending.take() {
                    Some(hit) => hit,
                    None => room.hit(ray.pos, ray.dir),
                };
                if !t.is_finite() {
                    ray.alive = false;
                    break;
                }
                if ray.travelled + t > horizon {
                    ray.pending = Some((t, face));
                    break;
                }
                ray.travelled += t;
                if ray.travelled > max_dist {
                    ray.alive = false;
                    break;
                }
                ray.pos = room.snap(face, ray.pos + ray.dir * t);
                let mat = room.material_on(face, ray.pos);
                if mats.open[mat] {
                    ray.alive = false;
                    break;
                }
                let alpha = &mats.alpha[mat];
                for b in 0..active {
                    e[b] *= 1.0 - alpha[b];
                }
                // Diffuse rain towards the receiver (always visible: convex room).
                let n = room.normal(face);
                let v = receiver - ray.pos;
                let dd2 = v.norm2();
                let dd = dd2.sqrt();
                let height = v.dot(n);
                if height > 0.0 {
                    let bin = ((ray.travelled + dd) * inv_bin) as usize;
                    if bin < bins {
                        let w = if dd2 < near2 {
                            patch_kernel(n, v, height, patch)
                        } else {
                            height / (PI * dd2 * dd)
                        };
                        let seg = (bin as f64 * seg_per_bin) as usize;
                        for b in 0..active {
                            let v = e[b] * w;
                            hist.data[b * bins + bin] += v;
                            hist.sq[b * segments + seg] += v * v;
                        }
                    }
                }
                ray.dir = if rng.uniform() < mats.scattering[mat] {
                    lambert(n, &mut rng)
                } else {
                    ray.dir - n * (2.0 * ray.dir.dot(n))
                };
            }
        }

        // Energy left in the room; a band is finished 90 dB down (what
        // little follows is continued by `Histogram::extrapolate_tail`).
        totals.iter_mut().for_each(|t| *t = 0.0);
        for (ray, e) in rays.iter().zip(energy.chunks_exact(active)) {
            if ray.alive {
                for b in 0..active {
                    totals[b] += e[b];
                }
            }
        }
        for b in 0..active {
            live[b] = live[b] && totals[b] > 1e-9 * initial[b];
        }
        let n_live = live.iter().filter(|l| **l).count();
        if n_live == 0 {
            break;
        }
        // A ray's weight: its largest share of any band's energy, relative
        // to the mean of that quantity over the population.
        let weight = |e: &[f64]| {
            (0..active)
                .filter(|&b| live[b])
                .map(|b| e[b] / totals[b])
                .fold(0.0, f64::max)
        };
        let weight_sum: f64 = rays
            .iter()
            .zip(energy.chunks_exact(active))
            .filter(|(ray, _)| ray.alive)
            .map(|(_, e)| weight(e))
            .sum();
        let weight_target = weight_sum / n_rays as f64;
        next_rays.clear();
        next_energy.clear();
        for (ray, e) in rays.iter().zip(energy.chunks_exact(active)) {
            if !ray.alive {
                continue;
            }
            let x = weight(e) / weight_target;
            let (copies, scale) = if x > 2.0 {
                let k = (x.round() as usize).min(8);
                (k, 1.0 / k as f64)
            } else if x < 0.5 {
                if rng.uniform() < x {
                    (1, 1.0 / x)
                } else {
                    (0, 0.0)
                }
            } else {
                (1, 1.0)
            };
            for _ in 0..copies {
                next_rays.push(*ray);
                next_energy.extend((0..active).map(|b| if live[b] { e[b] * scale } else { 0.0 }));
            }
        }
        std::mem::swap(&mut rays, &mut next_rays);
        std::mem::swap(&mut energy, &mut next_energy);
    }
    hist
}

/// Diffuse-rain kernel for a reflection close to the receiver.
///
/// The point kernel `cosθ/(π d²)` is exact in expectation, but half of what a
/// listener receives from the floor comes from the few square metres around
/// their feet, which only one reflection in a thousand hits: rare, huge
/// contributions. A reflection therefore stands for the square patch of
/// half-width `a` around it (the irradiance of the reverberant field is
/// uniform on that scale), and the kernel is averaged over the patch – which
/// is the solid angle the patch subtends at the receiver, known in closed
/// form for a rectangle, divided by `π` times its area.
///
/// `v`: reflection point → receiver, `height = v·n > 0`.
fn patch_kernel(n: Vec3, v: Vec3, height: f64, a: f64) -> f64 {
    let (t1, t2) = tangent_basis(n);
    // Patch corners relative to the foot of the receiver on the surface.
    let (u, w) = (v.dot(t1), v.dot(t2));
    let (x1, x2, y1, y2) = (-a - u, a - u, -a - w, a - w);
    let corner =
        |x: f64, y: f64| (x * y / (height * (height * height + x * x + y * y).sqrt())).atan();
    let solid_angle = corner(x2, y2) - corner(x1, y2) - corner(x2, y1) + corner(x1, y1);
    solid_angle.max(0.0) / (PI * 4.0 * a * a)
}

/// One ray of the population: sitting at its last reflection point `pos`
/// after `travelled` metres, heading in `dir`; `pending` caches the next hit
/// when it lies beyond the current step.
#[derive(Clone, Copy)]
struct Ray {
    pos: Vec3,
    dir: Vec3,
    travelled: f64,
    pending: Option<(f64, Face)>,
    alive: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreliable_tail_is_continued_with_the_fitted_slope() {
        // 60 dB/s decay with many small contributions up to 1.5 s, then only
        // isolated spikes and silence.
        let mut h = Histogram::new(1, 4000, 0.001);
        let level = |t: f64| 10f64.powf(-6.0 * t);
        for i in 0..1500 {
            let v = level(i as f64 * 0.001) / 50.0;
            h.data[i] = 50.0 * v;
            h.sq[i / 100] += 50.0 * v * v;
        }
        for i in [1730usize, 2210, 2950] {
            h.data[i] = 30.0 * level(i as f64 * 0.001);
            h.sq[i / 100] += h.data[i] * h.data[i];
        }
        let limits = h.extrapolate_tail(25.0);
        assert_eq!(limits, vec![Some(1.5)]);
        for i in [1600usize, 2500, 3900] {
            let expect = level((i as f64 + 0.5) * 0.001);
            let got = h.data[i];
            assert!(
                (10.0 * (got / expect).log10()).abs() < 0.3,
                "bin {i}: {got} vs {expect}"
            );
        }
        // A fully reliable histogram is left alone.
        let mut h = Histogram::new(1, 1000, 0.001);
        for i in 0..1000 {
            h.data[i] = 1.0;
            h.sq[i / 100] += 0.001;
        }
        let before = h.data.clone();
        assert_eq!(h.extrapolate_tail(25.0), vec![None]);
        assert_eq!(h.data, before);
    }

    #[test]
    fn line_array_balloon_is_sampled_where_its_power_goes() {
        // A source that radiates into 2 % of the sphere: the total energy
        // launched must still equal ∫P dΩ, with far less scatter between
        // seeds than uniform sampling would give.
        let bands = BandSet::octaves(48000.0);
        let nb = bands.len();
        let balloon =
            Balloon::compute_power(
                &bands,
                91,
                180,
                1,
                |d, _| {
                    if d.y > 0.96 {
                        1.0
                    } else {
                        1e-4
                    }
                },
            );
        let room = Room::from_venue(&uniform_venue(30.0, 40.0, 12.0, 0.3, 0.5)).unwrap();
        let mats = OctaveMaterials::new(&room, &bands);
        let exact = 4.0 * PI * balloon.mean_power()[5];
        let totals: Vec<f64> = (0..6)
            .map(|seed| {
                let h = trace(
                    &room,
                    &mats,
                    Vec3::new(0.0, 5.0, 6.0),
                    &balloon,
                    Vec3::new(2.0, 25.0, 1.6),
                    &TraceParams {
                        n_rays: 1500,
                        max_time: 3.0,
                        bin_dt: 0.001,
                        c: 343.0,
                        seed,
                        active_bands: nb,
                    },
                );
                h.band(5).iter().sum::<f64>()
            })
            .collect();
        let mean = totals.iter().sum::<f64>() / totals.len() as f64;
        let spread = totals
            .iter()
            .map(|t| (10.0 * (t / mean).log10()).abs())
            .fold(0.0, f64::max);
        assert!(spread < 0.5, "spread between seeds {spread:.2} dB");
        // Reverberant energy at the receiver per unit launched power is of the
        // order of the diffuse-field value.
        let s = room.surface_area();
        let diffuse = exact / (4.0 * PI) * 16.0 * PI * 0.7 / (s * 0.3);
        let ratio = 10.0 * (mean / diffuse).log10();
        assert!(
            ratio.abs() < 3.0,
            "level re diffuse-field estimate {ratio:.2} dB"
        );
    }

    #[test]
    fn patch_kernel_matches_point_kernel_far_away_and_its_own_integral() {
        let n = Vec3::new(0.0, 0.0, 1.0);
        // Far away the patch average equals the point kernel.
        let v = Vec3::new(30.0, -12.0, 4.0);
        let point = v.z / (PI * v.norm().powi(3));
        assert!((patch_kernel(n, v, v.z, 1.5) / point - 1.0).abs() < 5e-3);
        // Directly above the patch centre: compare with numerical integration.
        let (h, a) = (1.6, 2.0);
        let steps = 400;
        let mut acc = 0.0;
        for i in 0..steps {
            for j in 0..steps {
                let x = -a + (i as f64 + 0.5) * 2.0 * a / steps as f64;
                let y = -a + (j as f64 + 0.5) * 2.0 * a / steps as f64;
                acc += h / (PI * (h * h + x * x + y * y).powf(1.5));
            }
        }
        let numeric = acc / (steps * steps) as f64;
        let closed = patch_kernel(n, Vec3::new(0.0, 0.0, h), h, a);
        assert!(
            (closed / numeric - 1.0).abs() < 1e-4,
            "{closed} vs {numeric}"
        );
        // Off-centre, partly beside the patch.
        let v = Vec3::new(2.6, 0.7, 1.2);
        let mut acc = 0.0;
        for i in 0..steps {
            for j in 0..steps {
                let x = v.x - a + (i as f64 + 0.5) * 2.0 * a / steps as f64;
                let y = v.y - a + (j as f64 + 0.5) * 2.0 * a / steps as f64;
                acc += v.z / (PI * (v.z * v.z + x * x + y * y).powf(1.5));
            }
        }
        let numeric = acc / (steps * steps) as f64;
        let closed = patch_kernel(n, v, v.z, a);
        assert!(
            (closed / numeric - 1.0).abs() < 1e-3,
            "{closed} vs {numeric}"
        );
    }
    use crate::geometry::tests::box_venue;
    use crate::geometry::{CutSpec, MaterialSpec, SurfaceSpec};
    use crate::material::Material;

    fn uniform_venue(w: f64, d: f64, h: f64, alpha: f64, s: f64) -> crate::geometry::Venue {
        let mut v = box_venue(w, d, h, "concrete_painted");
        let spec = SurfaceSpec {
            material: MaterialSpec::Custom(Material::new([alpha; 8], [s; 8])),
            regions: vec![],
        };
        v.surfaces.floor = spec.clone();
        v.surfaces.ceiling = spec.clone();
        v.surfaces.stage_wall = spec.clone();
        v.surfaces.rear_wall = spec.clone();
        v.surfaces.house_left = spec.clone();
        v.surfaces.house_right = spec;
        v
    }

    fn total_energy(room: &Room, rx: Vec3, rays: usize) -> f64 {
        let bands = BandSet::octaves(48000.0);
        let mats = OctaveMaterials::new(room, &bands);
        let balloon = Balloon::omni(&vec![1.0; bands.len()]);
        let hist = trace(
            room,
            &mats,
            Vec3::new(-2.0, 5.0, 3.0),
            &balloon,
            rx,
            &TraceParams {
                n_rays: rays,
                max_time: 3.0,
                bin_dt: 0.001,
                c: 343.0,
                seed: 1,
                active_bands: bands.len(),
            },
        );
        hist.band(5).iter().sum()
    }

    #[test]
    fn steady_state_reverberant_energy_matches_diffuse_theory() {
        // Diffuse-field theory: reverberant |p|² = 4W(1-α)/(Sα) with W = 4π
        // for a unit omnidirectional source in our units.
        let alpha = 0.2;
        let room = Room::from_venue(&uniform_venue(14.0, 19.0, 8.0, alpha, 1.0)).unwrap();
        let total = total_energy(&room, Vec3::new(3.0, 13.0, 1.6), 20000);
        let theory = 4.0 * 4.0 * PI * (1.0 - alpha) / (room.surface_area() * alpha);
        let err_db = 10.0 * (total / theory).log10();
        assert!(err_db.abs() < 1.0, "reverberant level error {err_db:.2} dB");
    }

    #[test]
    fn cut_plane_ceiling_behaves_like_a_box_ceiling() {
        let alpha = 0.25;
        let va = uniform_venue(14.0, 19.0, 8.0, alpha, 0.6);
        let mut vb = va.clone();
        vb.height = 12.0;
        vb.cuts.push(CutSpec {
            name: "ceiling".into(),
            point: Vec3::new(0.0, 0.0, 8.0),
            normal: Vec3::new(0.0, 0.0, -1.0),
            material: va.surfaces.ceiling.material.clone(),
        });
        let (ra, rb) = (
            Room::from_venue(&va).unwrap(),
            Room::from_venue(&vb).unwrap(),
        );
        let rx = Vec3::new(3.0, 13.0, 1.6);
        let (ea, eb) = (total_energy(&ra, rx, 20000), total_energy(&rb, rx, 20000));
        let diff = 10.0 * (ea / eb).log10();
        assert!(diff.abs() < 0.3, "box vs cut ceiling: {diff:.2} dB");
    }
}
