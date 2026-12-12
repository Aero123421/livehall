//! Zero-latency, non-uniformly partitioned convolution of a 2-in/2-out
//! impulse-response matrix, with seamless replacement of the matrix.
//!
//! ```text
//! taps   [0,64)      direct-form FIR (zero latency)
//!        [64,1024)   uniformly partitioned, P = 64     (FFT 128)
//!        [1024,4096) uniformly partitioned, P = 1024   (FFT 2048)
//!        [4096,L)    uniformly partitioned, P = 4096   (FFT 8192)
//! ```
//!
//! Every stage starts at an offset equal to its partition size, so its output
//! for the next block is complete exactly when needed: no added latency. The
//! frequency-domain multiply-accumulate of the large partitions is spread
//! evenly over the 64-sample sub-blocks of the stage period, so the work per
//! callback is nearly constant (no CPU spikes every 4096 samples).
//!
//! Replacing the impulse response: the input spectra (frequency-domain delay
//! lines) are shared, the new matrix is warmed up for one period of the
//! largest stage alongside the old one, then the outputs are cross-faded with
//! a raised-cosine. Nothing is allocated or freed on the audio thread: the
//! old matrix is handed back through [`Convolver::take_retired`].

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

/// Sub-block size: head length and partition size of the first stage.
pub const BLOCK: usize = 64;
const STAGE_P: [usize; 3] = [64, 1024, 4096];

/// Partitioning of an impulse response of at most `max_len` taps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartitionPlan {
    pub max_len: usize,
    /// `(partition size, first tap, number of partitions)` per stage.
    pub stages: Vec<(usize, usize, usize)>,
}

impl PartitionPlan {
    pub fn new(max_len: usize) -> PartitionPlan {
        let max_len = max_len.max(BLOCK);
        let mut stages = Vec::new();
        for (s, &p) in STAGE_P.iter().enumerate() {
            let start = p;
            let end = if s + 1 < STAGE_P.len() {
                STAGE_P[s + 1]
            } else {
                usize::MAX
            };
            let end = end.min(max_len.max(start));
            let n = (end - start).div_ceil(p);
            stages.push((p, start, n));
        }
        PartitionPlan { max_len, stages }
    }
}

/// Frequency-domain partitions of one stage, split real/imaginary for SIMD.
/// Layout: `[(partition * 4 + combo) * bins + bin]`, `combo = input * 2 + output`.
struct StageSpectra {
    re: Vec<f32>,
    im: Vec<f32>,
    active: usize,
}

/// An impulse-response matrix prepared for the convolver (built off the
/// audio thread).
pub struct PreparedIr {
    /// Free-form identifier (e.g. a generation counter) reported by
    /// [`Convolver::active_tag`].
    pub tag: u64,
    plan: PartitionPlan,
    /// Time-reversed head taps per combo.
    head: [[f32; BLOCK]; 4],
    stages: Vec<StageSpectra>,
    len: usize,
}

impl PreparedIr {
    /// `ir[input][output]`; responses longer than `plan.max_len` are truncated.
    pub fn new(plan: &PartitionPlan, ir: [[&[f32]; 2]; 2]) -> PreparedIr {
        let mut planner = RealFftPlanner::<f32>::new();
        let mut head = [[0f32; BLOCK]; 4];
        let mut len = 0;
        for i in 0..2 {
            for o in 0..2 {
                let h = ir[i][o];
                let n = h.len().min(plan.max_len);
                len = len.max(n);
                for k in 0..BLOCK.min(n) {
                    head[i * 2 + o][BLOCK - 1 - k] = sanitize_tap(h[k]);
                }
            }
        }
        let mut stages = Vec::new();
        for &(p, start, nparts) in &plan.stages {
            let bins = p + 1;
            let fft = planner.plan_fft_forward(2 * p);
            let mut re = vec![0f32; nparts * 4 * bins];
            let mut im = vec![0f32; nparts * 4 * bins];
            let mut active = 0;
            let mut tbuf = fft.make_input_vec();
            let mut sbuf = fft.make_output_vec();
            let scale = 1.0 / (2 * p) as f32;
            for j in 0..nparts {
                for c in 0..4 {
                    let h = ir[c / 2][c % 2];
                    let n = h.len().min(plan.max_len);
                    let a = start + j * p;
                    tbuf.fill(0.0);
                    let mut nonzero = false;
                    for k in 0..p {
                        if a + k < n {
                            let v = sanitize_tap(h[a + k]);
                            tbuf[k] = v;
                            nonzero |= v != 0.0;
                        }
                    }
                    if !nonzero {
                        continue;
                    }
                    active = active.max(j + 1);
                    fft.process(&mut tbuf, &mut sbuf).expect("fft sizes match");
                    let off = (j * 4 + c) * bins;
                    for k in 0..bins {
                        re[off + k] = sbuf[k].re * scale;
                        im[off + k] = sbuf[k].im * scale;
                    }
                }
            }
            stages.push(StageSpectra { re, im, active });
        }
        PreparedIr {
            tag: 0,
            plan: plan.clone(),
            head,
            stages,
            len,
        }
    }

    /// Number of taps actually used.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn plan(&self) -> &PartitionPlan {
        &self.plan
    }
}

/// Impulse-response taps: non-finite values and values below −340 dB are zero.
#[inline]
fn sanitize_tap(x: f32) -> f32 {
    if x.is_finite() && x.abs() > 1e-17 {
        x
    } else {
        0.0
    }
}

/// Largest input magnitude passed on (+120 dB re full scale): finite input
/// can then never overflow the sums of the convolution.
const INPUT_LIMIT: f32 = 1.0e6;

/// Input samples: non-finite values and values below −260 dB are silence,
/// larger ones than [`INPUT_LIMIT`] are clipped to it.
///
/// Together with [`sanitize_tap`] this keeps the products of the convolution
/// above 1e-30, far from the subnormal range of `f32` (< 1.2e-38). The
/// structure is purely feed-forward, so the few subnormals that rounding can
/// still produce (when terms cancel) appear only in isolated samples and can
/// never persist or accumulate: there is no sustained subnormal arithmetic
/// and no need to change the CPU's floating-point control register.
#[inline]
fn sanitize(x: f32) -> f32 {
    if x.is_finite() && x.abs() > 1e-13 {
        x.clamp(-INPUT_LIMIT, INPUT_LIMIT)
    } else {
        0.0
    }
}

/// A zeroed buffer whose pages are already mapped: memory from the allocator
/// is otherwise only backed by the kernel when it is first written, and that
/// first write would happen on the audio thread.
fn touched(len: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; len];
    for x in v.iter_mut().step_by(512) {
        *x = std::hint::black_box(0.0);
    }
    v
}

/// Per IR-set state of a stage.
struct SetState {
    acc_re: [Vec<f32>; 2],
    acc_im: [Vec<f32>; 2],
    z: [Vec<f32>; 2],
}

impl SetState {
    fn new(p: usize) -> Self {
        let bins = p + 1;
        SetState {
            acc_re: [touched(bins), touched(bins)],
            acc_im: [touched(bins), touched(bins)],
            z: [touched(p), touched(p)],
        }
    }

    fn clear(&mut self) {
        for v in self
            .acc_re
            .iter_mut()
            .chain(self.acc_im.iter_mut())
            .chain(self.z.iter_mut())
        {
            v.fill(0.0);
        }
    }
}

struct Stage {
    p: usize,
    bins: usize,
    nparts: usize,
    subs: usize,
    slice: usize,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    tbuf: Vec<f32>,
    sbuf: Vec<Complex<f32>>,
    fscratch: Vec<Complex<f32>>,
    iscratch: Vec<Complex<f32>>,
    /// Frequency-domain delay line `[(slot * 2 + input) * bins + bin]`.
    fdl_re: Vec<f32>,
    fdl_im: Vec<f32>,
    /// Slots written since the last reset; the others count as silence, so
    /// that a reset does not have to clear megabytes of spectra.
    valid: Vec<bool>,
    newest: usize,
    sets: [SetState; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Swap {
    Idle,
    Warming,
    Fading(usize),
}

/// The real-time convolver (owned by the audio thread).
pub struct Convolver {
    plan: PartitionPlan,
    stages: Vec<Stage>,
    /// Input ring buffers (power-of-two length).
    ring: [Vec<f32>; 2],
    ring_mask: usize,
    written: usize,
    /// Last `BLOCK - 1` samples plus the current block, per input.
    head_hist: [[f32; 2 * BLOCK]; 2],
    /// Position within the current sub-block.
    q: usize,
    /// Completed sub-blocks.
    blocks: usize,
    major: usize,
    sets: [Option<Box<PreparedIr>>; 2],
    cur: usize,
    pending: Option<Box<PreparedIr>>,
    retired: Option<Box<PreparedIr>>,
    swap: Swap,
    fade_len: usize,
    out_cur: [[f32; BLOCK]; 2],
    out_next: [[f32; BLOCK]; 2],
}

impl Convolver {
    /// Create a convolver for `ir` (its plan defines the maximum length).
    /// `fade_len` (samples, rounded up to a multiple of 64) is the cross-fade
    /// length used when the impulse response is replaced.
    pub fn new(ir: Box<PreparedIr>, fade_len: usize) -> Convolver {
        let plan = ir.plan.clone();
        let mut planner = RealFftPlanner::<f32>::new();
        let mut stages = Vec::new();
        let mut major = BLOCK;
        for &(p, _, nparts) in &plan.stages {
            let fwd = planner.plan_fft_forward(2 * p);
            let inv = planner.plan_fft_inverse(2 * p);
            let bins = p + 1;
            let subs = p / BLOCK;
            let slots = nparts.max(1);
            if nparts > 0 {
                major = major.max(p);
            }
            stages.push(Stage {
                p,
                bins,
                nparts,
                subs,
                slice: nparts.saturating_sub(1).div_ceil(subs).max(1),
                tbuf: fwd.make_input_vec(),
                sbuf: fwd.make_output_vec(),
                fscratch: fwd.make_scratch_vec(),
                iscratch: inv.make_scratch_vec(),
                fwd,
                inv,
                fdl_re: touched(slots * 2 * bins),
                fdl_im: touched(slots * 2 * bins),
                valid: vec![false; slots],
                newest: 0,
                sets: [SetState::new(p), SetState::new(p)],
            });
        }
        let ring_len = (2 * STAGE_P[STAGE_P.len() - 1]).next_power_of_two();
        Convolver {
            plan,
            stages,
            ring: [touched(ring_len), touched(ring_len)],
            ring_mask: ring_len - 1,
            written: 0,
            head_hist: [[0.0; 2 * BLOCK]; 2],
            q: 0,
            blocks: 0,
            major,
            sets: [Some(ir), None],
            cur: 0,
            pending: None,
            retired: None,
            swap: Swap::Idle,
            fade_len: fade_len.div_ceil(BLOCK).max(1) * BLOCK,
            out_cur: [[0.0; BLOCK]; 2],
            out_next: [[0.0; BLOCK]; 2],
        }
    }

    pub fn plan(&self) -> &PartitionPlan {
        &self.plan
    }

    /// True if a new impulse response can be accepted now.
    pub fn can_accept(&self) -> bool {
        self.pending.is_none() && self.retired.is_none() && self.swap == Swap::Idle
    }

    /// Queue a replacement. Returns it back if busy or the plan differs.
    pub fn offer(&mut self, ir: Box<PreparedIr>) -> Result<(), Box<PreparedIr>> {
        if !self.can_accept() || ir.plan != self.plan {
            return Err(ir);
        }
        self.pending = Some(ir);
        Ok(())
    }

    /// The previous impulse response after a completed swap (to be freed
    /// elsewhere).
    pub fn take_retired(&mut self) -> Option<Box<PreparedIr>> {
        self.retired.take()
    }

    /// Return a retired response that could not be handed off yet.
    pub fn put_back_retired(&mut self, ir: Box<PreparedIr>) {
        debug_assert!(self.retired.is_none());
        self.retired = Some(ir);
    }

    /// Tag of the impulse response currently heard (the new one once a
    /// cross-fade has completed).
    pub fn active_tag(&self) -> u64 {
        self.sets[self.cur].as_ref().map(|i| i.tag).unwrap_or(0)
    }

    pub fn is_swapping(&self) -> bool {
        self.swap != Swap::Idle || self.pending.is_some()
    }

    /// Clear all signal state (keeps the impulse responses).
    pub fn reset(&mut self) {
        for r in self.ring.iter_mut() {
            r.fill(0.0);
        }
        for h in self.head_hist.iter_mut() {
            h.fill(0.0);
        }
        for st in self.stages.iter_mut() {
            // The spectra stay; they are ignored until overwritten.
            st.valid.fill(false);
            for s in st.sets.iter_mut() {
                s.clear();
            }
        }
        self.written = 0;
        self.q = 0;
        self.blocks = 0;
        // With no input history to preserve, even a response offered
        // before the first major boundary can be made active immediately.
        if let Some(ir) = self.pending.take() {
            debug_assert!(self.swap == Swap::Idle && self.retired.is_none());
            self.retired = self.sets[self.cur].replace(ir);
        } else if self.swap != Swap::Idle {
            self.finish_swap();
        }
    }

    /// Process any number of samples. All four slices must have equal length.
    /// Non-finite input samples are treated as silence.
    pub fn process(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        let mut i = 0;
        while i < n {
            let len = (BLOCK - self.q).min(n - i);
            self.run_segment(&in_l[i..i + len], &in_r[i..i + len], len);
            let q0 = self.q;
            let fading = match self.swap {
                Swap::Fading(pos) => Some(pos),
                _ => None,
            };
            for k in 0..len {
                let (mut l, mut r) = (self.out_cur[0][q0 + k], self.out_cur[1][q0 + k]);
                if let Some(pos) = fading {
                    let t = (pos + q0 + k) as f32 / self.fade_len as f32;
                    let g = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
                    l += g * (self.out_next[0][q0 + k] - l);
                    r += g * (self.out_next[1][q0 + k] - r);
                }
                out_l[i + k] = l;
                out_r[i + k] = r;
            }
            self.q += len;
            i += len;
            if self.q == BLOCK {
                self.q = 0;
                self.end_of_block();
            }
        }
    }

    /// Write `len` input samples and compute the output samples of the
    /// segment (head FIR + stage outputs) into `out_cur`/`out_next`.
    fn run_segment(&mut self, in_l: &[f32], in_r: &[f32], len: usize) {
        let q0 = self.q;
        for (ch, src) in [in_l, in_r].iter().enumerate() {
            for (k, &x) in src.iter().enumerate().take(len) {
                let v = sanitize(x);
                self.head_hist[ch][BLOCK + q0 + k] = v;
                self.ring[ch][(self.written + k) & self.ring_mask] = v;
            }
        }
        self.written += len;
        // The new response only needs outputs while it is being faded in.
        let dual = matches!(self.swap, Swap::Fading(_));
        for set_slot in 0..(1 + dual as usize) {
            let set = if set_slot == 0 {
                self.cur
            } else {
                1 - self.cur
            };
            let Some(ir) = self.sets[set].as_ref() else {
                continue;
            };
            let out = if set_slot == 0 {
                &mut self.out_cur
            } else {
                &mut self.out_next
            };
            for k in q0..q0 + len {
                let mut y = [0f32; 2];
                for (c, taps) in ir.head.iter().enumerate() {
                    let hist = &self.head_hist[c / 2][k + 1..k + 1 + BLOCK];
                    let mut acc = 0f32;
                    for (a, b) in taps.iter().zip(hist) {
                        acc += a * b;
                    }
                    y[c % 2] += acc;
                }
                for st in &self.stages {
                    if st.nparts == 0 {
                        continue;
                    }
                    let pos = (self.blocks % st.subs) * BLOCK + k;
                    y[0] += st.sets[set].z[0][pos];
                    y[1] += st.sets[set].z[1][pos];
                }
                out[0][k] = y[0];
                out[1][k] = y[1];
            }
        }
    }

    fn end_of_block(&mut self) {
        // Shift the head history.
        for h in self.head_hist.iter_mut() {
            h.copy_within(BLOCK..2 * BLOCK, 0);
        }
        self.blocks += 1;
        let major_boundary = self.blocks % (self.major / BLOCK) == 0;

        // Swap state machine (transitions only at boundaries of the largest stage).
        if let Swap::Fading(pos) = self.swap {
            let pos = pos + BLOCK;
            if pos >= self.fade_len {
                self.finish_swap();
            } else {
                self.swap = Swap::Fading(pos);
            }
        }
        if major_boundary {
            match self.swap {
                Swap::Idle => {
                    if self.retired.is_none() {
                        if let Some(ir) = self.pending.take() {
                            let next = 1 - self.cur;
                            for st in self.stages.iter_mut() {
                                st.sets[next].clear();
                            }
                            self.sets[next] = Some(ir);
                            self.swap = Swap::Warming;
                        }
                    }
                }
                Swap::Warming => self.swap = Swap::Fading(0),
                Swap::Fading(_) => {}
            }
        }
        let dual = self.swap != Swap::Idle;
        let blocks = self.blocks;
        let written = self.written;
        let mask = self.ring_mask;
        for st in self.stages.iter_mut() {
            if st.nparts == 0 {
                continue;
            }
            let sub = blocks % st.subs;
            if sub == 0 {
                // Stage boundary: new input spectrum, then outputs.
                let p = st.p;
                st.newest = (st.newest + 1) % st.nparts;
                for ch in 0..2 {
                    let start = written.wrapping_sub(2 * p);
                    for k in 0..2 * p {
                        st.tbuf[k] = self.ring[ch][(start.wrapping_add(k)) & mask];
                    }
                    let _ =
                        st.fwd
                            .process_with_scratch(&mut st.tbuf, &mut st.sbuf, &mut st.fscratch);
                    let off = (st.newest * 2 + ch) * st.bins;
                    for k in 0..st.bins {
                        st.fdl_re[off + k] = st.sbuf[k].re;
                        st.fdl_im[off + k] = st.sbuf[k].im;
                    }
                }
                st.valid[st.newest] = true;
                for slot in 0..(1 + dual as usize) {
                    let set = if slot == 0 { self.cur } else { 1 - self.cur };
                    if let Some(ir) = self.sets[set].as_ref() {
                        stage_output(st, ir, set);
                    }
                }
            }
            // Distributed accumulation for the next boundary.
            for slot in 0..(1 + dual as usize) {
                let set = if slot == 0 { self.cur } else { 1 - self.cur };
                if let Some(ir) = self.sets[set].as_ref() {
                    stage_accumulate(st, ir, set, sub);
                }
            }
        }
    }

    fn finish_swap(&mut self) {
        let old = self.cur;
        self.cur = 1 - old;
        self.retired = self.sets[old].take();
        self.swap = Swap::Idle;
    }
}

/// Multiply-accumulate `acc[o] += Σ_i X[slot,i] · H[j,i,o]`.
#[inline]
#[allow(clippy::too_many_arguments)]
fn mac(
    st_fdl_re: &[f32],
    st_fdl_im: &[f32],
    slot: usize,
    bins: usize,
    spec: &StageSpectra,
    j: usize,
    acc_re: &mut [Vec<f32>; 2],
    acc_im: &mut [Vec<f32>; 2],
) {
    for i in 0..2 {
        let xo = (slot * 2 + i) * bins;
        let xr = &st_fdl_re[xo..xo + bins];
        let xi = &st_fdl_im[xo..xo + bins];
        for o in 0..2 {
            let ho = (j * 4 + i * 2 + o) * bins;
            let hr = &spec.re[ho..ho + bins];
            let hi = &spec.im[ho..ho + bins];
            let ar = &mut acc_re[o][..bins];
            let ai = &mut acc_im[o][..bins];
            for k in 0..bins {
                ar[k] += xr[k] * hr[k] - xi[k] * hi[k];
                ai[k] += xr[k] * hi[k] + xi[k] * hr[k];
            }
        }
    }
}

fn stage_output(st: &mut Stage, ir: &PreparedIr, set: usize) {
    let si = st_index(&ir.plan, st.p);
    let spec = &ir.stages[si];
    let bins = st.bins;
    let s = &mut st.sets[set];
    if spec.active > 0 {
        mac(
            &st.fdl_re,
            &st.fdl_im,
            st.newest,
            bins,
            spec,
            0,
            &mut s.acc_re,
            &mut s.acc_im,
        );
    }
    for o in 0..2 {
        for k in 0..bins {
            st.sbuf[k] = Complex::new(s.acc_re[o][k], s.acc_im[o][k]);
        }
        st.sbuf[0].im = 0.0;
        st.sbuf[bins - 1].im = 0.0;
        let _ = st
            .inv
            .process_with_scratch(&mut st.sbuf, &mut st.tbuf, &mut st.iscratch);
        s.z[o].copy_from_slice(&st.tbuf[st.p..2 * st.p]);
        s.acc_re[o].fill(0.0);
        s.acc_im[o].fill(0.0);
    }
}

fn stage_accumulate(st: &mut Stage, ir: &PreparedIr, set: usize, sub: usize) {
    let si = st_index(&ir.plan, st.p);
    let spec = &ir.stages[si];
    let active = spec.active.min(st.nparts);
    if active <= 1 {
        return;
    }
    // Partitions 1..active are spread over the `subs` sub-blocks.
    let first = 1 + sub * st.slice;
    let last = (first + st.slice).min(active);
    let bins = st.bins;
    let s = &mut st.sets[set];
    for j in first..last {
        // For the next boundary t+1 the partition j multiplies X_{t+1-j}.
        let slot = (st.newest + st.nparts + 1 - j) % st.nparts;
        if !st.valid[slot] {
            continue;
        }
        mac(
            &st.fdl_re,
            &st.fdl_im,
            slot,
            bins,
            spec,
            j,
            &mut s.acc_re,
            &mut s.acc_im,
        );
    }
}

fn st_index(plan: &PartitionPlan, p: usize) -> usize {
    plan.stages
        .iter()
        .position(|s| s.0 == p)
        .expect("stage exists")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        }
        fn below(&mut self, n: usize) -> usize {
            ((self.next() * 0.5 + 0.5) * n as f32) as usize % n.max(1)
        }
    }

    fn random_ir(len: usize, rng: &mut Lcg) -> [[Vec<f32>; 2]; 2] {
        let mk = |rng: &mut Lcg| -> Vec<f32> {
            (0..len)
                .map(|i| rng.next() * (-(i as f32) / (len as f32 / 5.0)).exp())
                .collect()
        };
        [[mk(rng), mk(rng)], [mk(rng), mk(rng)]]
    }

    fn direct(ir: &[[Vec<f32>; 2]; 2], x: &[Vec<f32>; 2]) -> [Vec<f64>; 2] {
        let n = x[0].len();
        let mut y = [vec![0f64; n], vec![0f64; n]];
        for i in 0..2 {
            for o in 0..2 {
                let h = &ir[i][o];
                for t in 0..n {
                    let mut acc = 0f64;
                    for k in 0..h.len().min(t + 1) {
                        acc += h[k] as f64 * x[i][t - k] as f64;
                    }
                    y[o][t] += acc;
                }
            }
        }
        y
    }

    fn prepared(plan: &PartitionPlan, ir: &[[Vec<f32>; 2]; 2]) -> Box<PreparedIr> {
        Box::new(PreparedIr::new(
            plan,
            [[&ir[0][0], &ir[0][1]], [&ir[1][0], &ir[1][1]]],
        ))
    }

    fn run(conv: &mut Convolver, x: &[Vec<f32>; 2], rng: &mut Lcg) -> [Vec<f32>; 2] {
        let n = x[0].len();
        let mut y = [vec![0f32; n], vec![0f32; n]];
        let mut i = 0;
        while i < n {
            let len = (1 + rng.below(700)).min(n - i);
            let (yl, yr) = y.split_at_mut(1);
            conv.process(
                &x[0][i..i + len],
                &x[1][i..i + len],
                &mut yl[0][i..i + len],
                &mut yr[0][i..i + len],
            );
            i += len;
        }
        y
    }

    #[test]
    fn matches_direct_convolution_with_random_block_sizes() {
        let mut rng = Lcg(1);
        let len = 13_000;
        let plan = PartitionPlan::new(16_384);
        let ir = random_ir(len, &mut rng);
        let mut conv = Convolver::new(prepared(&plan, &ir), 2048);
        let n = 30_000;
        let x = [
            (0..n).map(|_| rng.next()).collect(),
            (0..n).map(|_| rng.next()).collect(),
        ];
        let y = run(&mut conv, &x, &mut rng);
        let r = direct(&ir, &x);
        let peak = r[0].iter().fold(0f64, |m, v| m.max(v.abs()));
        for o in 0..2 {
            for t in 0..n {
                assert!(
                    (y[o][t] as f64 - r[o][t]).abs() < 2e-5 * peak,
                    "o={o} t={t}: {} vs {}",
                    y[o][t],
                    r[o][t]
                );
            }
        }
    }

    #[test]
    fn zero_latency_impulse_response() {
        let mut rng = Lcg(2);
        let plan = PartitionPlan::new(10_000);
        let ir = random_ir(9_000, &mut rng);
        let mut conv = Convolver::new(prepared(&plan, &ir), 256);
        let n = 9_500;
        let mut x = [vec![0f32; n], vec![0f32; n]];
        x[0][0] = 1.0;
        let y = run(&mut conv, &x, &mut rng);
        for t in 0..9_000 {
            assert!((y[0][t] - ir[0][0][t]).abs() < 1e-5, "t={t}");
            assert!((y[1][t] - ir[0][1][t]).abs() < 1e-5, "t={t}");
        }
    }

    #[test]
    fn swap_crossfades_then_equals_new_response() {
        let mut rng = Lcg(3);
        let plan = PartitionPlan::new(12_000);
        let a = random_ir(11_000, &mut rng);
        let b = random_ir(7_000, &mut rng);
        let mut conv = Convolver::new(prepared(&plan, &a), 2048);
        let n = 36_000;
        let x = [
            (0..n).map(|_| rng.next()).collect::<Vec<f32>>(),
            (0..n).map(|_| rng.next()).collect(),
        ];
        let mut y = [vec![0f32; n], vec![0f32; n]];
        let mut swapped_at = None;
        let mut i = 0;
        while i < n {
            let len = (1 + rng.below(300)).min(n - i);
            if i >= 5_000 && swapped_at.is_none() {
                conv.offer(prepared(&plan, &b)).ok().unwrap();
                swapped_at = Some(i);
            }
            let (yl, yr) = y.split_at_mut(1);
            conv.process(
                &x[0][i..i + len],
                &x[1][i..i + len],
                &mut yl[0][i..i + len],
                &mut yr[0][i..i + len],
            );
            i += len;
        }
        assert!(
            conv.take_retired().is_some(),
            "old response must be handed back"
        );
        let ra = direct(&a, &x);
        let rb = direct(&b, &x);
        let peak = ra[0].iter().fold(0f64, |m, v| m.max(v.abs()));
        let s = swapped_at.unwrap();
        // Before the swap could possibly start: pure A.
        for t in 0..s {
            assert!((y[0][t] as f64 - ra[0][t]).abs() < 2e-5 * peak);
        }
        // Latest end of the cross-fade: two major periods + fade.
        let end = s + 2 * 4096 + 2048 + 64;
        for t in end..n {
            assert!((y[0][t] as f64 - rb[0][t]).abs() < 2e-5 * peak, "t={t}");
            assert!((y[1][t] as f64 - rb[1][t]).abs() < 2e-5 * peak, "t={t}");
        }
        // During the fade the output stays between the two (no glitches).
        for t in s..end {
            let lo = ra[0][t].min(rb[0][t]) - 1e-4 * peak;
            let hi = ra[0][t].max(rb[0][t]) + 1e-4 * peak;
            assert!((lo..=hi).contains(&(y[0][t] as f64)), "t={t}");
        }
    }

    #[test]
    fn decaying_signals_do_not_linger_in_the_subnormal_range() {
        // Input and impulse response decaying through the whole f32 range.
        // A recursive reverb would spend a long time in subnormal numbers
        // here; this feed-forward structure must produce (almost) none and
        // return to exact silence.
        let plan = PartitionPlan::new(8192);
        let ir: Vec<f32> = (0..6000)
            .map(|i| 0.5f32 * (-(i as f32) / 60.0).exp())
            .collect();
        let z = vec![0f32; 6000];
        let mut conv = Convolver::new(Box::new(PreparedIr::new(&plan, [[&ir, &z], [&z, &ir]])), 64);
        let n = 30_000;
        let x: Vec<f32> = (0..n)
            .map(|i| (i as f32 * 0.37).sin() * (-(i as f32) / 150.0).exp())
            .collect();
        let (mut l, mut r) = (vec![0f32; n], vec![0f32; n]);
        conv.process(&x, &x, &mut l, &mut r);
        assert!(l.iter().any(|v| *v != 0.0));
        let subnormal = l
            .iter()
            .chain(r.iter())
            .filter(|v| **v != 0.0 && !v.is_normal())
            .count();
        assert!(subnormal <= 2 * n / 1000, "{subnormal} subnormal samples");
        // Long after the input has fallen silent the output is exactly zero.
        assert!(l[20_000..].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn non_finite_input_is_silence() {
        let plan = PartitionPlan::new(4096);
        let mut ir = [
            [vec![0f32; 100], vec![0f32; 100]],
            [vec![0f32; 100], vec![0f32; 100]],
        ];
        ir[0][0][0] = 1.0;
        let mut conv = Convolver::new(prepared(&plan, &ir), 64);
        let x = [f32::NAN, f32::INFINITY, 1.0, -f32::INFINITY];
        let mut yl = [0f32; 4];
        let mut yr = [0f32; 4];
        conv.process(&x, &x, &mut yl, &mut yr);
        assert_eq!(yl, [0.0, 0.0, 1.0, 0.0]);
    }
}
