//! Channel-linked look-ahead brick-wall limiter (stereo by default, any
//! number of channels with [`Limiter::with_channels`]).
//!
//! The gain needed by each sample is kept for the look-ahead and for a hold
//! time after it (sliding minimum), released as described below, then
//! smoothed by a box filter as long as the look-ahead while the audio is
//! delayed by that length. A peak at time `p` therefore sees a gain that is
//! ≤ its own requirement over the whole window `[p, p+L]`, and the delayed
//! sample does not exceed the ceiling. Allocation-free after construction.
//!
//! Two things keep the limiter from colouring what it limits ([`Timing`]):
//!
//! * **Hold.** A bass note over the ceiling needs the same gain at every
//!   half-wave. A gain that starts to recover between two half-waves is
//!   modulated at twice the note's frequency: harmonics on the note and
//!   side bands on everything else. The gain therefore stays where a peak
//!   put it for 25 ms, half a period of 20 Hz, before it recovers.
//! * **Two releases.** After a peak the gain comes back quickly (80 ms).
//!   Reduction that lasts is handed over, with a time constant of a second,
//!   to a second stage that lets go slowly (3 s). A single peak is gone
//!   within a fraction of a second and leaves less than a tenth of its
//!   depth behind for a few seconds; where peaks keep coming (a loud
//!   passage, a kick drum on every beat) a part of the reduction stays
//!   between them, so the level moves less from peak to peak.
//!
//! The second stage only follows the first, and the first only follows the
//! input: where the gain ends up depends on the programme, not on what the
//! limiter did before. (A release that slows down the longer the *gain* has
//! been low feeds on itself: it stays slow because it is slow.)
//!
//! Up to version 0.4.1 the limiter had neither hold nor second stage
//! ([`Timing::classic`]): a bass note over the ceiling came out with a few
//! per cent of distortion, and the level followed every kick drum.

/// How the limiter recovers after it has turned the level down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    /// Release time constant of reduction that has not lasted (a single
    /// peak), seconds.
    pub release_s: f32,
    /// How long the gain stays where a peak put it before it starts to
    /// recover, seconds. Half a period of the lowest note that shall pass
    /// without ripple in the gain (0.025 s: 20 Hz).
    pub hold_s: f32,
    /// Release time constant of reduction that has lasted, seconds (never
    /// shorter than `release_s`).
    pub sustained_release_s: f32,
    /// Time constant with which reduction that lasts is handed over to the
    /// slow release, seconds: after this long under a steady peak level,
    /// 63 % of the reduction is released slowly. Infinite: never (one
    /// release only).
    pub sustain_s: f32,
}

impl Timing {
    /// The given release for single peaks, everything else as in
    /// [`Timing::default`].
    pub fn with_release(release_s: f32) -> Timing {
        Timing {
            release_s,
            ..Timing::default()
        }
    }

    /// The limiter as it was up to version 0.4.1: no hold, one release.
    pub fn classic(release_s: f32) -> Timing {
        Timing {
            release_s,
            hold_s: 0.0,
            sustained_release_s: release_s,
            sustain_s: f32::INFINITY,
        }
    }
}

impl Default for Timing {
    /// 25 ms hold, 80 ms release; reduction that lasts is handed over with
    /// a time constant of 1 s to a release of 3 s.
    fn default() -> Timing {
        Timing {
            release_s: 0.08,
            hold_s: 0.025,
            sustained_release_s: 3.0,
            sustain_s: 1.0,
        }
    }
}

/// Longest sliding minimum (look-ahead excluded), samples: one second at
/// rates far beyond audio. Keeps a nonsensical sampling rate from asking
/// for gigabytes.
const MAX_HOLD: usize = 1 << 22;

pub struct Limiter {
    la: usize,
    /// Length of the sliding minimum: look-ahead plus hold, samples.
    window: usize,
    ceiling: f32,
    /// One-pole coefficients of the quick release and of the slow stage's
    /// release. (The envelopes are kept in double precision: in single
    /// precision a slow release stops short of unity, because the last
    /// steps are smaller than the spacing of the numbers just below 1.)
    release: f64,
    release_slow: f64,
    /// Share of the way the slow stage goes towards the quick one per
    /// sample while the quick one is lower (0: there is no slow stage).
    takeover: f64,
    /// Quick stage: the requirement, held, released quickly.
    fast: f64,
    /// Slow stage: follows the quick one, down slowly and up more slowly.
    slow: f64,
    delay: Vec<Vec<f32>>,
    dpos: usize,
    // monotonic deque of (index, gain) for the sliding minimum
    dq_idx: Vec<u64>,
    dq_val: Vec<f32>,
    dq_head: usize,
    dq_len: usize,
    t: u64,
    boxbuf: Vec<f32>,
    bpos: usize,
    bsum: f64,
    gain_reduction: f32,
}

impl Limiter {
    /// `lookahead` samples (≥ 1), `ceiling` as linear peak, `release_s`
    /// seconds for single peaks (the rest of the timing as in
    /// [`Timing::default`]).
    pub fn new(lookahead: usize, ceiling: f32, release_s: f32, fs: f32) -> Limiter {
        Limiter::with_channels(2, lookahead, ceiling, release_s, fs)
    }

    /// A limiter for `channels` linked channels.
    pub fn with_channels(
        channels: usize,
        lookahead: usize,
        ceiling: f32,
        release_s: f32,
        fs: f32,
    ) -> Limiter {
        Limiter::with_timing(
            channels,
            lookahead,
            ceiling,
            Timing::with_release(release_s),
            fs,
        )
    }

    /// A limiter for `channels` linked channels with its timing spelt out.
    ///
    /// Values that make no sense are replaced, not reported: a ceiling that
    /// is not a number counts as full scale (1.0), a negative one as 0
    /// (nothing passes), and the timing is brought into range (hold 0 … 1 s
    /// and at most 2²² samples, releases ≥ 1 ms).
    pub fn with_timing(
        channels: usize,
        lookahead: usize,
        ceiling: f32,
        timing: Timing,
        fs: f32,
    ) -> Limiter {
        let la = lookahead.max(1);
        let ceiling = if ceiling.is_nan() {
            1.0
        } else {
            ceiling.max(0.0)
        };
        let finite = |v: f32, or: f32| if v.is_finite() { v } else { or };
        let fs = finite(fs, 48000.0).max(1.0);
        let release_s = finite(timing.release_s, 0.08).max(1e-3);
        let sustained_s = finite(timing.sustained_release_s, release_s).max(release_s);
        let hold = (finite(timing.hold_s, 0.0).clamp(0.0, 1.0) as f64 * fs as f64).round();
        let hold = (hold as usize).min(MAX_HOLD);
        let coefficient = |seconds: f32| (-1.0 / (seconds as f64 * fs as f64)).exp();
        let takeover = if timing.sustain_s == f32::INFINITY {
            0.0
        } else {
            1.0 - coefficient(finite(timing.sustain_s, 1.0).max(1e-3))
        };
        let window = la + hold;
        let cap = window + 2;
        Limiter {
            la,
            window,
            ceiling,
            release: coefficient(release_s),
            release_slow: coefficient(sustained_s),
            takeover,
            fast: 1.0,
            slow: 1.0,
            delay: vec![vec![0.0; la]; channels.max(1)],
            dpos: 0,
            dq_idx: vec![0; cap],
            dq_val: vec![1.0; cap],
            dq_head: 0,
            dq_len: 0,
            t: 0,
            boxbuf: vec![1.0; la],
            bpos: 0,
            bsum: la as f64,
            gain_reduction: 1.0,
        }
    }

    pub fn latency(&self) -> usize {
        self.la
    }

    /// Lowest gain applied since the last call (for metering).
    pub fn take_gain_reduction(&mut self) -> f32 {
        std::mem::replace(&mut self.gain_reduction, 1.0)
    }

    pub fn reset(&mut self) {
        for d in self.delay.iter_mut() {
            d.fill(0.0);
        }
        self.dq_len = 0;
        self.fast = 1.0;
        self.slow = 1.0;
        self.boxbuf.fill(1.0);
        self.bsum = self.la as f64;
        self.gain_reduction = 1.0;
    }

    #[inline]
    fn push_min(&mut self, g: f32) -> f32 {
        let cap = self.dq_idx.len();
        // Drop larger values from the back.
        while self.dq_len > 0 {
            let back = (self.dq_head + self.dq_len - 1) % cap;
            if self.dq_val[back] >= g {
                self.dq_len -= 1;
            } else {
                break;
            }
        }
        let slot = (self.dq_head + self.dq_len) % cap;
        self.dq_idx[slot] = self.t;
        self.dq_val[slot] = g;
        self.dq_len += 1;
        // Drop values older than the window [t - window, t].
        while self.dq_idx[self.dq_head] + (self.window as u64) < self.t {
            self.dq_head = (self.dq_head + 1) % cap;
            self.dq_len -= 1;
        }
        self.dq_val[self.dq_head]
    }

    /// Gain for the sample that leaves the delay line now, given the peak of
    /// the sample that enters it.
    #[inline]
    fn gain_for(&mut self, peak: f32) -> f32 {
        let need = if peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        let h = self.push_min(need) as f64;
        self.t += 1;
        // Quick stage: down at once, back with the short release.
        if h < self.fast {
            self.fast = h;
        } else {
            self.fast = h + (self.fast - h) * self.release;
            // The curve never quite arrives; the last millionth is a step,
            // so that an idle limiter passes its input bit for bit again.
            if h >= 1.0 && self.fast > 1.0 - 1e-6 {
                self.fast = 1.0;
            }
        }
        // Slow stage: follows the quick one, down with the take-over time
        // and back with the long release. It never looks at itself to
        // decide how fast to go, so two different pasts end in one gain.
        if self.fast < self.slow {
            self.slow += (self.fast - self.slow) * self.takeover;
        } else {
            self.slow = self.fast + (self.slow - self.fast) * self.release_slow;
            if self.fast >= 1.0 && self.slow > 1.0 - 1e-6 {
                self.slow = 1.0;
            }
        }
        let envelope = self.fast.min(self.slow);
        // Rounded down, so that the gain never exceeds what was asked for.
        let held = {
            let v = envelope as f32;
            if v as f64 > envelope && v > 0.0 {
                f32::from_bits(v.to_bits() - 1)
            } else {
                v
            }
        };
        let old = self.boxbuf[self.bpos];
        self.boxbuf[self.bpos] = held;
        self.bsum += held as f64 - old as f64;
        self.bpos += 1;
        if self.bpos == self.la {
            self.bpos = 0;
            // Re-sum exactly once per window to stop rounding drift.
            self.bsum = self.boxbuf.iter().map(|&v| v as f64).sum();
        }
        // Every value in the box is ≤ the requirement of the sample that
        // leaves the delay now, so their mean is too, up to the rounding of
        // the running sum (a few parts in 10⁷); `process_multi` clamps the
        // product to the ceiling, which is what makes the ceiling exact.
        let g = ((self.bsum / self.la as f64) as f32).min(1.0);
        self.gain_reduction = self.gain_reduction.min(g);
        g
    }

    /// Process a stereo pair in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.process_multi(&mut [l, r]);
    }

    /// Process up to as many channels as the limiter was built for, in place
    /// (further channels are left untouched). The shortest slice sets the
    /// length.
    pub fn process_multi(&mut self, channels: &mut [&mut [f32]]) {
        let n = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        let nc = channels.len().min(self.delay.len());
        for i in 0..n {
            // Non-finite samples are silence (they would defeat the ceiling).
            for c in channels[..nc].iter_mut() {
                if !c[i].is_finite() {
                    c[i] = 0.0;
                }
            }
            let peak = channels[..nc].iter().fold(0f32, |m, c| m.max(c[i].abs()));
            let g = self.gain_for(peak);
            for (c, d) in channels[..nc].iter_mut().zip(self.delay.iter_mut()) {
                let y = std::mem::replace(&mut d[self.dpos], c[i]);
                c[i] = (y * g).clamp(-self.ceiling, self.ceiling);
            }
            self.dpos = (self.dpos + 1) % self.la;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f32 = 48000.0;
    const CEILING: f32 = 0.891; // -1 dBFS
    const LA: usize = 64;

    fn rng(seed: u64) -> impl FnMut() -> f32 {
        let mut s = seed;
        move || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((s >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        }
    }

    /// The gain the limiter applies to each sample of a mono signal.
    fn gains(lim: &mut Limiter, x: &[f32]) -> Vec<f32> {
        let la = lim.latency();
        let mut g = Vec::with_capacity(x.len());
        let mut cell = [0f32];
        for i in 0..x.len() + la {
            cell[0] = x.get(i).copied().unwrap_or(0.0);
            lim.process_multi(&mut [&mut cell[..]]);
            g.push(lim.take_gain_reduction());
        }
        g.split_off(la)
    }

    fn mono(timing: Timing) -> Limiter {
        Limiter::with_timing(1, LA, CEILING, timing, FS)
    }

    fn db(g: f32) -> f32 {
        20.0 * g.log10()
    }

    fn sine(f: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
        (0..(seconds * FS) as usize)
            .map(|i| amplitude * (2.0 * std::f32::consts::PI * f * i as f32 / FS).sin())
            .collect()
    }

    /// Kick drums (decaying 55 Hz bursts, `over` times the ceiling) every
    /// `period_s` from `from_s` on, added to `x`.
    fn add_kicks(x: &mut [f32], from_s: f32, period_s: f32, over: f32) {
        let burst = (0.25 * FS) as usize;
        let mut start = (from_s * FS) as usize;
        while start < x.len() {
            for i in 0..burst.min(x.len() - start) {
                let t = i as f32 / FS;
                x[start + i] += over
                    * CEILING
                    * (2.0 * std::f32::consts::PI * 55.0 * t).sin()
                    * (-12.0 * t).exp();
            }
            start += (period_s * FS) as usize;
        }
    }

    /// A kick drum on every beat, 7 dB over the ceiling, over a quiet
    /// steady tone.
    fn kicks(seconds: f32, period_s: f32) -> Vec<f32> {
        let mut x = sine(1000.0, 0.05, seconds);
        add_kicks(&mut x, 0.0, period_s, 2.2);
        x
    }

    fn range_db(g: &[f32]) -> f32 {
        let (lo, hi) = g
            .iter()
            .fold((f32::MAX, 0f32), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        db(hi) - db(lo)
    }

    fn highest(g: &[f32]) -> f32 {
        g.iter().fold(0f32, |m, &v| m.max(v))
    }

    /// The algorithm as the documentation states it, written the slow and
    /// obvious way: the gain of every input sample.
    fn reference(x: &[f32], timing: Timing) -> Vec<f32> {
        let hold = (timing.hold_s * FS).round() as usize;
        let c = |s: f32| (-1.0 / (s as f64 * FS as f64)).exp();
        let (release, release_slow) = (c(timing.release_s), c(timing.sustained_release_s));
        let takeover = if timing.sustain_s == f32::INFINITY {
            0.0
        } else {
            1.0 - c(timing.sustain_s)
        };
        let need = |i: usize| -> f32 {
            let peak = x.get(i).map_or(0.0, |v| v.abs());
            if peak > CEILING {
                CEILING / peak
            } else {
                1.0
            }
        };
        let (mut fast, mut slow) = (1f64, 1f64);
        let mut envelope = Vec::with_capacity(x.len() + LA);
        for t in 0..x.len() + LA {
            // What the samples of the look-ahead and of the hold need.
            let h = (t.saturating_sub(LA + hold)..=t)
                .map(need)
                .fold(1f32, f32::min) as f64;
            if h < fast {
                fast = h;
            } else {
                fast = h + (fast - h) * release;
                if h >= 1.0 && fast > 1.0 - 1e-6 {
                    fast = 1.0;
                }
            }
            if fast < slow {
                slow += (fast - slow) * takeover;
            } else {
                slow = fast + (slow - fast) * release_slow;
                if fast >= 1.0 && slow > 1.0 - 1e-6 {
                    slow = 1.0;
                }
            }
            envelope.push(fast.min(slow));
        }
        // Sample i leaves the delay at step i + LA, with the mean of the
        // envelope over the LA steps up to then.
        (0..x.len())
            .map(|i| (envelope[i + 1..=i + LA].iter().sum::<f64>() / LA as f64) as f32)
            .collect()
    }

    #[test]
    fn never_exceeds_ceiling() {
        for timing in [Timing::default(), Timing::classic(0.05)] {
            let mut lim = Limiter::with_timing(2, LA, CEILING, timing, FS);
            let mut rnd = rng(7);
            let n = 200_000;
            let mut l: Vec<f32> = (0..n)
                .map(|i| rnd() * if (i / 3000) % 3 == 0 { 8.0 } else { 0.3 })
                .collect();
            let mut r: Vec<f32> = l.iter().map(|v| -0.5 * v).collect();
            for c in (0..n).step_by(511) {
                let e = (c + 511).min(n);
                lim.process(&mut l[c..e], &mut r[c..e]);
            }
            let peak = l.iter().chain(r.iter()).fold(0f32, |m, v| m.max(v.abs()));
            assert!(peak <= CEILING, "peak {peak}");
        }
    }

    #[test]
    fn the_gain_alone_keeps_the_ceiling() {
        // The clamp at the output makes the ceiling exact. It must have
        // nothing to do but rounding: the gain itself is low enough for
        // every sample.
        for timing in [Timing::default(), Timing::classic(0.05)] {
            let mut rnd = rng(11);
            let x: Vec<f32> = (0..150_000)
                .map(|i| rnd() * if (i / 2500) % 4 == 0 { 6.0 } else { 0.4 })
                .collect();
            let g = gains(&mut mono(timing), &x);
            let worst = x
                .iter()
                .zip(g.iter())
                .fold(0f32, |m, (v, g)| m.max(v.abs() * g / CEILING));
            assert!(worst <= 1.0 + 1e-6, "{worst} times the ceiling");
        }
    }

    #[test]
    fn matches_the_algorithm_as_documented() {
        let mut rnd = rng(3);
        let mut x: Vec<f32> = (0..96_000)
            .map(|i| rnd() * if (i / 7000) % 2 == 0 { 3.0 } else { 0.2 })
            .collect();
        x.extend(kicks(1.5, 0.3));
        for timing in [
            Timing::default(),
            Timing::classic(0.08),
            Timing {
                release_s: 0.02,
                hold_s: 0.004,
                sustained_release_s: 0.5,
                sustain_s: 0.2,
            },
        ] {
            let got = gains(&mut mono(timing), &x);
            let want = reference(&x, timing);
            let worst = got
                .iter()
                .zip(want.iter())
                .fold(0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(worst < 1e-6, "{timing:?}: differs by {worst}");
        }
    }

    #[test]
    fn transparent_below_ceiling_and_recovers() {
        let mut lim = Limiter::new(64, 0.9, 0.05, 48000.0);
        let mut rnd = rng(9);
        let n = 30_000;
        let x: Vec<f32> = (0..n).map(|_| rnd() * 0.5).collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        lim.process(&mut l, &mut r);
        for i in 64..n {
            assert_eq!(l[i], x[i - 64]);
        }
        // A single loud click, then quiet: the gain returns to unity, and
        // not only nearly: in the end the limiter passes its input bit for
        // bit again (the slow stage takes its time over the last bit).
        let mut l = vec![0.1f32; 60 * 48_000];
        l[100] = 10.0;
        let mut r = l.clone();
        lim.process(&mut l, &mut r);
        assert!((l[164] - 0.9).abs() < 1e-6);
        assert!((l[48_000] - 0.1).abs() < 0.01, "{} after 1 s", l[48_000]);
        assert_eq!(*l.last().unwrap(), 0.1);
        assert_eq!(*r.last().unwrap(), 0.1);
    }

    #[test]
    fn a_bass_note_over_the_ceiling_keeps_its_shape() {
        // Twice the ceiling, 20 Hz to 100 Hz: once the gain is down it does
        // not move, so the note is turned down and nothing else.
        for f in [20.0, 30.0, 50.0, 100.0] {
            let x = sine(f, 2.0 * CEILING, 2.0);
            let g = gains(&mut mono(Timing::default()), &x);
            let settled = &g[(0.5 * FS) as usize..];
            assert!(range_db(settled) < 1e-4, "{f} Hz: {} dB", range_db(settled));
            assert!(
                (settled[0] - 0.5).abs() < 1e-3,
                "{f} Hz: gain {}",
                settled[0]
            );
        }
        // What the hold is for: without it the gain recovers between the
        // half-waves (0.4.1 and earlier).
        let x = sine(50.0, 2.0 * CEILING, 2.0);
        let g = gains(&mut mono(Timing::classic(0.08)), &x);
        let ripple = range_db(&g[(0.5 * FS) as usize..]);
        assert!(ripple > 0.1, "classic ripple {ripple} dB");
    }

    #[test]
    fn the_gain_stays_down_for_the_hold() {
        // On any signal: the gain of a sample is not above what any sample
        // of the 25 ms before it needed. (Without the hold it is: the gain
        // comes back between two half-waves of a bass note.)
        let mut x = kicks(2.0, 0.469);
        let mut rnd = rng(5);
        for v in x.iter_mut() {
            *v += 0.3 * rnd();
        }
        let hold = (0.025 * FS) as usize;
        let need: Vec<f32> = x
            .iter()
            .map(|v| (CEILING / v.abs().max(CEILING)).min(1.0))
            .collect();
        let breaks = |g: &[f32]| {
            (0..x.len())
                .filter(|&i| {
                    let lowest = need[i.saturating_sub(hold)..=i]
                        .iter()
                        .fold(1f32, |m, &v| m.min(v));
                    g[i] > lowest * (1.0 + 1e-6)
                })
                .count()
        };
        assert_eq!(breaks(&gains(&mut mono(Timing::default()), &x)), 0);
        assert!(breaks(&gains(&mut mono(Timing::classic(0.08)), &x)) > 1000);
    }

    #[test]
    fn a_single_peak_leaves_little_behind() {
        let mut x = sine(1000.0, 0.2, 60.0);
        let at = FS as usize;
        x[at] = 4.0 * CEILING; // 12 dB over
        let timing = Timing::default();
        let g = gains(&mut mono(timing), &x);
        assert!((g[at] - 0.25).abs() < 1e-3, "gain at the peak {}", g[at]);
        // Untouched before the look-ahead, back within 1 dB after 0.3 s.
        assert!(g[at - 80] == 1.0);
        let after = |s: f32| g[at + (s * FS) as usize];
        assert!(db(after(0.3)) > -1.0, "{} dB after 0.3 s", db(after(0.3)));
        // What stays for the slow release is what the slow stage could take
        // over while the quick one was down: at most the time that takes
        // (look-ahead, hold and one release) over the take-over time.
        let quick = LA as f32 / FS + timing.hold_s + timing.release_s;
        let share = (1.0 - after(0.5)) / (1.0 - 0.25);
        assert!(
            share < quick / timing.sustain_s,
            "{share} of the reduction is left after 0.5 s"
        );
        assert!(db(after(10.0)) > -0.1, "{} dB after 10 s", db(after(10.0)));
        assert_eq!(*g.last().unwrap(), 1.0);
    }

    #[test]
    fn a_kick_on_every_beat_moves_the_level_less() {
        let x = kicks(20.0, 0.469);
        let tail = (12.0 * FS) as usize;
        let new = gains(&mut mono(Timing::default()), &x);
        let old = gains(&mut mono(Timing::classic(0.08)), &x);
        // With one quick release the level comes all the way back before
        // every beat. The slow stage keeps a part of the reduction, so the
        // level between the beats stays down and swings less.
        assert!(db(highest(&old[tail..])) > -0.1);
        assert!(db(highest(&new[tail..])) < -1.0);
        let (new, old) = (range_db(&new[tail..]), range_db(&old[tail..]));
        assert!(old > 6.0, "classic swing {old} dB");
        assert!(new < old - 1.0, "swing {new} dB, classic {old} dB");
    }

    #[test]
    fn what_the_limiter_did_before_does_not_matter() {
        // A hit every two seconds, once from idle and once after ten
        // seconds of a kick on every beat. A limiter whose release depends
        // on its own gain stays down after the loud passage for as long as
        // the hits keep coming; this one forgets it with the slow release.
        let seconds = 40.0;
        let mut idle = sine(1000.0, 0.05, seconds);
        let mut loud = idle.clone();
        add_kicks(&mut loud[..(10.0 * FS) as usize], 0.0, 0.469, 2.2);
        add_kicks(&mut loud, 10.0, 2.0, 2.2);
        add_kicks(&mut idle, 0.0, 2.0, 2.2);
        let a = gains(&mut mono(Timing::default()), &idle);
        let b = gains(&mut mono(Timing::default()), &loud);
        // Five slow time constants after the loud passage.
        let from = (25.0 * FS) as usize;
        let apart = a[from..]
            .iter()
            .zip(b[from..].iter())
            .fold(0f32, |m, (a, b)| m.max((db(*a) - db(*b)).abs()));
        assert!(apart < 0.05, "{apart} dB apart");
        // And the level between the sparse hits comes back.
        assert!(db(highest(&b[from..])) > -1.0);
    }

    #[test]
    fn no_tempo_and_no_level_at_which_the_behaviour_flips() {
        // The gain just before a kick, once settled: the faster the kicks
        // and the further over the ceiling, the lower, without a jump.
        let before_kick = |period: f32, over: f32| {
            let mut x = sine(1000.0, 0.05, 30.0);
            add_kicks(&mut x, 0.0, period, over);
            let g = gains(&mut mono(Timing::default()), &x);
            let last = ((25.0 / period).floor() * period * FS) as usize;
            db(g[last - 200])
        };
        let by_tempo: Vec<f32> = [40.0, 60.0, 70.0, 75.0, 80.0, 100.0, 128.0, 160.0]
            .iter()
            .map(|bpm| before_kick(60.0 / bpm, 2.2))
            .collect();
        for w in by_tempo.windows(2) {
            assert!(w[1] < w[0], "{by_tempo:?}");
            assert!(w[0] - w[1] < 1.0, "{by_tempo:?}");
        }
        assert!(by_tempo[0] < -0.3, "{by_tempo:?}");
        let by_level: Vec<f32> = [1.0f32, 2.0, 3.0, 4.0, 6.0, 9.0]
            .iter()
            .map(|over| before_kick(0.469, 10f32.powf(over / 20.0)))
            .collect();
        for w in by_level.windows(2) {
            assert!(w[1] < w[0], "{by_level:?}");
            assert!(w[0] - w[1] < 1.5, "{by_level:?}");
        }
        assert!(by_level[0] < -0.1, "{by_level:?}");
    }

    #[test]
    fn sparse_hits_are_still_limited_one_by_one() {
        // A hit every two seconds is not a loud passage: the level between
        // the hits is back within 1 dB, most of the time.
        let x = kicks(20.0, 2.0);
        let g = gains(&mut mono(Timing::default()), &x);
        let tail = &g[(10.0 * FS) as usize..];
        let down = tail.iter().filter(|&&v| db(v) < -1.0).count() as f32 / tail.len() as f32;
        assert!(down < 0.25, "{down} of the time below -1 dB");
        assert!(db(highest(tail)) > -1.0);
    }

    #[test]
    fn lasting_reduction_is_released_slowly_and_completely() {
        // Five seconds of a tone 6 dB over the ceiling: the slow stage has
        // taken the reduction over, and lets go with its own time constant.
        let timing = Timing::default();
        let mut x = sine(1000.0, 2.0 * CEILING, 5.0);
        x.extend(sine(1000.0, 0.05, 60.0));
        let g = gains(&mut mono(timing), &x);
        let end = (5.0 * FS) as usize + (timing.hold_s * FS) as usize + LA;
        assert!((g[end - LA] - 0.5).abs() < 0.01, "gain {}", g[end - LA]);
        let target = 1.0 - (1.0 - g[end]) / std::f32::consts::E;
        let t = g[end..].iter().position(|&v| v >= target).unwrap() as f32 / FS;
        assert!(
            (t / timing.sustained_release_s - 1.0).abs() < 0.1,
            "1/e after {t} s"
        );
        assert_eq!(*g.last().unwrap(), 1.0);
    }

    #[test]
    fn the_level_comes_back_after_a_loud_passage() {
        let mut x = kicks(6.0, 0.469);
        x.extend(sine(1000.0, 0.05, 60.0));
        let g = gains(&mut mono(Timing::default()), &x);
        let end = (6.25 * FS) as usize;
        let at = |s: f32| db(g[end + (s * FS) as usize]);
        assert!(at(0.0) < -1.0, "{} dB at the end of the passage", at(0.0));
        assert!(at(10.0) > -0.5, "{} dB after 10 s", at(10.0));
        assert_eq!(*g.last().unwrap(), 1.0);
    }

    #[test]
    fn reset_forgets_the_loud_passage() {
        let loud = kicks(6.0, 0.469);
        let probe = kicks(1.0, 0.469);
        let mut used = mono(Timing::default());
        gains(&mut used, &loud);
        used.reset();
        let a = gains(&mut used, &probe);
        let b = gains(&mut mono(Timing::default()), &probe);
        assert_eq!(a, b);
    }

    #[test]
    fn reset_clears_the_meter() {
        let mut lim = mono(Timing::default());
        let mut y = kicks(0.5, 0.3);
        lim.process_multi(&mut [&mut y[..]]);
        lim.reset();
        assert_eq!(lim.take_gain_reduction(), 1.0);
    }

    #[test]
    fn odd_timings_are_made_sane() {
        let x = kicks(1.0, 0.3);
        for timing in [
            Timing {
                release_s: f32::NAN,
                hold_s: f32::INFINITY,
                sustained_release_s: -1.0,
                sustain_s: 0.0,
            },
            Timing {
                release_s: 0.0,
                hold_s: -3.0,
                sustained_release_s: f32::NAN,
                sustain_s: f32::NAN,
            },
            Timing {
                release_s: 5.0,
                hold_s: 0.5,
                sustained_release_s: 1.0,
                sustain_s: 1e9,
            },
            Timing {
                release_s: f32::INFINITY,
                hold_s: f32::NAN,
                sustained_release_s: f32::INFINITY,
                sustain_s: f32::NEG_INFINITY,
            },
        ] {
            let mut lim = Limiter::with_timing(1, 1, CEILING, timing, FS);
            let mut y = x.clone();
            lim.process_multi(&mut [&mut y[..]]);
            assert!(y.iter().all(|v| v.is_finite() && v.abs() <= CEILING));
        }
        // A sampling rate that is not one, and one so high that a hold of a
        // second would not fit into memory.
        for fs in [f32::NAN, -1.0, 0.0, 1e12, f32::INFINITY] {
            let timing = Timing {
                hold_s: 1.0,
                ..Timing::default()
            };
            let mut lim = Limiter::with_timing(1, 64, CEILING, timing, fs);
            let mut y = x.clone();
            lim.process_multi(&mut [&mut y[..]]);
            assert!(y.iter().all(|v| v.abs() <= CEILING), "fs {fs}");
        }
    }

    #[test]
    fn an_odd_ceiling_is_made_sane() {
        // The limiter runs in the audio thread: a ceiling that is not a
        // number, negative, zero or infinite must not bring it down.
        let x = kicks(0.5, 0.3);
        for (ceiling, limit) in [
            (f32::NAN, 1.0),
            (-0.5, 0.0),
            (0.0, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (f32::INFINITY, f32::INFINITY),
        ] {
            let mut lim = Limiter::with_timing(1, 64, ceiling, Timing::default(), FS);
            let mut y = x.clone();
            lim.process_multi(&mut [&mut y[..]]);
            assert!(
                y.iter().all(|v| v.is_finite() && v.abs() <= limit),
                "ceiling {ceiling}"
            );
        }
    }
}
