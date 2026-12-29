//! Convolution of an `inputs × outputs` impulse-response matrix, built from
//! 2×2 [`Convolver`] cells that run in lock-step.
//!
//! A cell handles one pair of inputs and one pair of outputs; a 3×4 matrix
//! (left, right and subwoofer send in, first-order ambisonics out) takes four
//! cells. All cells replace their impulse responses in the same block, so a
//! change of the matrix is one click-free cross-fade on every channel. The
//! containers that carry the responses in and out are recycled: nothing is
//! allocated or freed on the audio thread.

use crate::conv::{Convolver, PartitionPlan, PreparedIr};

/// Most input and output channels of a matrix.
pub const MAX_CHANNELS: usize = 4;
const MAX_CELLS: usize = (MAX_CHANNELS / 2) * (MAX_CHANNELS / 2);
const CHUNK: usize = 256;

/// An `inputs × outputs` impulse-response matrix prepared for the
/// [`MatrixConvolver`] (built off the audio thread).
pub struct PreparedSet {
    /// Free-form identifier reported by [`MatrixConvolver::active_tag`].
    pub tag: u64,
    inputs: usize,
    outputs: usize,
    len: usize,
    cells: [Option<Box<PreparedIr>>; MAX_CELLS],
}

impl PreparedSet {
    /// `h[input][output]`: 1 … 4 inputs, each with the same 1 … 4 outputs.
    /// Responses longer than `plan.max_len` are truncated.
    pub fn new(
        plan: &PartitionPlan,
        h: &[Vec<Vec<f32>>],
        tag: u64,
    ) -> Result<Box<PreparedSet>, &'static str> {
        let inputs = h.len();
        let outputs = h.first().map_or(0, |row| row.len());
        if !(1..=MAX_CHANNELS).contains(&inputs) || !(1..=MAX_CHANNELS).contains(&outputs) {
            return Err("an impulse-response matrix has 1 to 4 inputs and 1 to 4 outputs");
        }
        if h.iter().any(|row| row.len() != outputs) {
            return Err("every input needs a response to every output");
        }
        let len = h
            .iter()
            .flatten()
            .map(|v| v.len())
            .max()
            .unwrap_or(0)
            .min(plan.max_len);
        let silence: Vec<f32> = Vec::new();
        let get = |i: usize, o: usize| -> &[f32] {
            if i < inputs && o < outputs {
                &h[i][o]
            } else {
                &silence
            }
        };
        let mut cells: [Option<Box<PreparedIr>>; MAX_CELLS] = Default::default();
        let out_pairs = outputs.div_ceil(2);
        for ip in 0..inputs.div_ceil(2) {
            for op in 0..out_pairs {
                let (i, o) = (2 * ip, 2 * op);
                let mut ir = PreparedIr::new(
                    plan,
                    [
                        [get(i, o), get(i, o + 1)],
                        [get(i + 1, o), get(i + 1, o + 1)],
                    ],
                );
                ir.tag = tag;
                cells[ip * out_pairs + op] = Some(Box::new(ir));
            }
        }
        Ok(Box::new(PreparedSet {
            tag,
            inputs,
            outputs,
            len,
            cells,
        }))
    }

    pub fn inputs(&self) -> usize {
        self.inputs
    }

    pub fn outputs(&self) -> usize {
        self.outputs
    }

    /// Length of the longest response in samples.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Zero-latency convolution of an `inputs × outputs` matrix with click-free
/// replacement of the matrix.
pub struct MatrixConvolver {
    inputs: usize,
    outputs: usize,
    out_pairs: usize,
    cells: Vec<Convolver>,
    /// Emptied container of the matrix being heard; it takes the responses
    /// back when they are replaced.
    active: Option<Box<PreparedSet>>,
    /// Emptied container of a matrix that is being faded in.
    incoming: Option<Box<PreparedSet>>,
    /// A replaced matrix, complete again, waiting to be freed elsewhere.
    retired: Option<Box<PreparedSet>>,
    len: usize,
    incoming_len: usize,
    silence: [f32; CHUNK],
    scratch: [[f32; CHUNK]; 2],
}

impl MatrixConvolver {
    /// `fade_len`: cross-fade length in samples when the matrix is replaced.
    pub fn new(mut first: Box<PreparedSet>, fade_len: usize) -> MatrixConvolver {
        let cells: Vec<Convolver> = first
            .cells
            .iter_mut()
            .filter_map(|c| c.take())
            .map(|ir| Convolver::new(ir, fade_len))
            .collect();
        MatrixConvolver {
            inputs: first.inputs,
            outputs: first.outputs,
            out_pairs: first.outputs.div_ceil(2),
            cells,
            len: first.len,
            incoming_len: 0,
            active: Some(first),
            incoming: None,
            retired: None,
            silence: [0.0; CHUNK],
            scratch: [[0.0; CHUNK]; 2],
        }
    }

    pub fn inputs(&self) -> usize {
        self.inputs
    }

    pub fn outputs(&self) -> usize {
        self.outputs
    }

    pub fn plan(&self) -> &PartitionPlan {
        self.cells[0].plan()
    }

    /// True if a new matrix can be accepted now.
    pub fn can_accept(&self) -> bool {
        self.incoming.is_none()
            && self.retired.is_none()
            && self.active.is_some()
            && self.cells.iter().all(|c| c.can_accept())
    }

    /// Queue a replacement. Returns it back if busy, or if its shape or
    /// partitioning differs.
    pub fn offer(&mut self, mut set: Box<PreparedSet>) -> Result<(), Box<PreparedSet>> {
        let fits = set.inputs == self.inputs
            && set.outputs == self.outputs
            && self
                .cells
                .iter()
                .zip(&set.cells)
                .all(|(cell, ir)| ir.as_ref().is_some_and(|ir| ir.plan() == cell.plan()));
        if !self.can_accept() || !fits {
            return Err(set);
        }
        for (cell, slot) in self.cells.iter_mut().zip(set.cells.iter_mut()) {
            if let Some(ir) = slot.take() {
                // Cannot fail: checked above.
                if let Err(back) = cell.offer(ir) {
                    *slot = Some(back);
                }
            }
        }
        self.incoming_len = set.len;
        self.incoming = Some(set);
        Ok(())
    }

    /// A replaced matrix (to be freed elsewhere).
    pub fn take_retired(&mut self) -> Option<Box<PreparedSet>> {
        self.retired.take()
    }

    /// Return a retired matrix that could not be handed off yet.
    pub fn put_back_retired(&mut self, set: Box<PreparedSet>) {
        debug_assert!(self.retired.is_none());
        self.retired = Some(set);
    }

    /// Tag of the matrix currently heard (the new one once a cross-fade has
    /// completed).
    pub fn active_tag(&self) -> u64 {
        self.cells[0].active_tag()
    }

    pub fn is_swapping(&self) -> bool {
        self.cells.iter().any(|c| c.is_swapping())
    }

    /// Length in samples of the longest response in use (during a
    /// cross-fade: of the longer of the two matrices).
    pub fn tail_len(&self) -> usize {
        self.len.max(if self.incoming.is_some() {
            self.incoming_len
        } else {
            0
        })
    }

    /// Clear all signal state (keeps the impulse responses).
    pub fn reset(&mut self) {
        for c in self.cells.iter_mut() {
            c.reset();
        }
        self.collect_retired();
    }

    /// Move responses that the cells have finished with back into their
    /// container.
    fn collect_retired(&mut self) {
        let Some(shell) = self.active.as_mut() else {
            return;
        };
        let mut all_back = true;
        for (cell, slot) in self.cells.iter_mut().zip(shell.cells.iter_mut()) {
            if slot.is_none() {
                *slot = cell.take_retired();
            }
            all_back &= slot.is_some();
        }
        if all_back && self.incoming.is_some() && self.retired.is_none() {
            self.retired = self.active.take();
            self.active = self.incoming.take();
            self.len = self.incoming_len;
        }
    }

    /// Process any number of samples. `inputs` and `outputs` must have the
    /// channel counts of the matrix; missing channels are treated as silence
    /// respectively dropped, and the shortest slice sets the length.
    /// Non-finite input samples are treated as silence.
    pub fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        let n = inputs
            .iter()
            .map(|x| x.len())
            .chain(outputs.iter().map(|y| y.len()))
            .min()
            .unwrap_or(0);
        let in_pairs = self.inputs.div_ceil(2);
        let mut start = 0;
        while start < n {
            let len = CHUNK.min(n - start);
            for op in 0..self.out_pairs {
                let (o0, o1) = (2 * op, 2 * op + 1);
                for ip in 0..in_pairs {
                    let cell = &mut self.cells[ip * self.out_pairs + op];
                    let x0 = inputs
                        .get(2 * ip)
                        .map_or(&self.silence[..len], |x| &x[start..start + len]);
                    let x1 = inputs
                        .get(2 * ip + 1)
                        .map_or(&self.silence[..len], |x| &x[start..start + len]);
                    let [s0, s1] = &mut self.scratch;
                    cell.process(x0, x1, &mut s0[..len], &mut s1[..len]);
                    for (o, s) in [(o0, &*s0), (o1, &*s1)] {
                        if let Some(y) = outputs.get_mut(o) {
                            let y = &mut y[start..start + len];
                            if ip == 0 {
                                y.copy_from_slice(&s[..len]);
                            } else {
                                for (d, v) in y.iter_mut().zip(&s[..len]) {
                                    *d += v;
                                }
                            }
                        }
                    }
                }
            }
            start += len;
        }
        self.collect_retired();
    }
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
    }

    fn matrix(inputs: usize, outputs: usize, len: usize, rng: &mut Lcg) -> Vec<Vec<Vec<f32>>> {
        (0..inputs)
            .map(|_| {
                (0..outputs)
                    .map(|_| {
                        (0..len)
                            .map(|k| rng.next() * (-(k as f32) / 900.0).exp())
                            .collect()
                    })
                    .collect()
            })
            .collect()
    }

    fn direct(h: &[Vec<Vec<f32>>], x: &[Vec<f32>], o: usize) -> Vec<f64> {
        let n = x[0].len();
        let mut y = vec![0.0f64; n];
        for (i, xi) in x.iter().enumerate() {
            for (t, yt) in y.iter_mut().enumerate() {
                let taps = &h[i][o];
                for k in 0..taps.len().min(t + 1) {
                    *yt += taps[k] as f64 * xi[t - k] as f64;
                }
            }
        }
        y
    }

    fn run(conv: &mut MatrixConvolver, x: &[Vec<f32>], rng: &mut Lcg) -> Vec<Vec<f32>> {
        let n = x[0].len();
        let mut y = vec![vec![0f32; n]; conv.outputs()];
        let mut pos = 0;
        while pos < n {
            let len = (1 + (rng.next().abs() * 700.0) as usize).min(n - pos);
            let ins: Vec<&[f32]> = x.iter().map(|c| &c[pos..pos + len]).collect();
            let mut outs: Vec<&mut [f32]> = y.iter_mut().map(|c| &mut c[pos..pos + len]).collect();
            conv.process(&ins, &mut outs);
            pos += len;
        }
        y
    }

    #[test]
    fn every_shape_equals_direct_convolution() {
        let mut rng = Lcg(7);
        let plan = PartitionPlan::new(6000);
        for (inputs, outputs) in [(1, 1), (1, 2), (2, 2), (3, 2), (2, 4), (3, 4), (4, 3)] {
            let h = matrix(inputs, outputs, 5200, &mut rng);
            let mut conv = MatrixConvolver::new(PreparedSet::new(&plan, &h, 1).unwrap(), 256);
            assert_eq!((conv.inputs(), conv.outputs()), (inputs, outputs));
            assert_eq!(conv.tail_len(), 5200);
            let x: Vec<Vec<f32>> = (0..inputs)
                .map(|_| (0..9000).map(|_| rng.next()).collect())
                .collect();
            let y = run(&mut conv, &x, &mut rng);
            for o in 0..outputs {
                let want = direct(&h, &x, o);
                let peak = want.iter().fold(0f64, |m, v| m.max(v.abs()));
                let err = y[o]
                    .iter()
                    .zip(&want)
                    .fold(0f64, |m, (a, b)| m.max((*a as f64 - b).abs()));
                assert!(
                    err < 1e-4 * peak,
                    "{inputs}×{outputs}, output {o}: {err} of {peak}"
                );
            }
        }
    }

    #[test]
    fn replacing_the_matrix_recycles_the_containers() {
        let mut rng = Lcg(3);
        let plan = PartitionPlan::new(3000);
        let first = matrix(3, 4, 2000, &mut rng);
        let second = matrix(3, 4, 2600, &mut rng);
        let mut conv = MatrixConvolver::new(PreparedSet::new(&plan, &first, 1).unwrap(), 128);
        let x: Vec<Vec<f32>> = (0..3)
            .map(|_| (0..20000).map(|_| rng.next()).collect())
            .collect();
        let ins: Vec<&[f32]> = x.iter().map(|c| &c[..]).collect();
        let mut y = vec![vec![0f32; 20000]; 4];
        let mut outs: Vec<&mut [f32]> = y.iter_mut().map(|c| &mut c[..]).collect();
        // Wrong shapes and plans are refused and handed back intact.
        let wrong = PreparedSet::new(&plan, &matrix(2, 4, 100, &mut rng), 9).unwrap();
        assert!(conv.offer(wrong).is_err());
        let wrong = PreparedSet::new(&PartitionPlan::new(9000), &second, 9).unwrap();
        assert!(conv.offer(wrong).is_err());
        assert!(conv
            .offer(PreparedSet::new(&plan, &second, 2).unwrap())
            .is_ok());
        assert!(!conv.can_accept());
        assert_eq!(conv.tail_len(), 2600);
        conv.process(&ins, &mut outs);
        assert_eq!(conv.active_tag(), 2);
        assert_eq!(conv.tail_len(), 2600);
        // The first matrix comes back complete (all four cells).
        let old = conv.take_retired().expect("retired matrix");
        assert_eq!(old.tag, 1);
        assert!(old.cells.iter().all(|c| c.is_some()));
        assert!(conv.can_accept());
        // After the fade the output is that of the second matrix.
        let want = direct(&second, &x, 3);
        let peak = want.iter().fold(0f64, |m, v| m.max(v.abs()));
        let err = (12000..20000).fold(0f64, |m, t| m.max((y[3][t] as f64 - want[t]).abs()));
        assert!(err < 1e-4 * peak, "{err} of {peak}");
        // Shapes outside 1…4 are rejected.
        assert!(PreparedSet::new(&plan, &matrix(5, 2, 10, &mut rng), 0).is_err());
        assert!(PreparedSet::new(&plan, &[], 0).is_err());
    }
}
