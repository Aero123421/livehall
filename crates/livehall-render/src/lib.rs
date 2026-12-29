//! # livehall-render
//!
//! Real-time building blocks for auralisation:
//!
//! * [`Convolver`] — zero-latency, non-uniformly partitioned convolution of a
//!   2×2 impulse-response matrix, with click-free replacement of the matrix
//!   and no allocation on the audio thread.
//! * [`MatrixConvolver`] — the same for any matrix of up to 4×4 channels
//!   (mono, stereo or stereo + subwoofer send in; mono, stereo or ambisonics
//!   out), built from 2×2 cells that swap in lock-step.
//! * [`Limiter`] — channel-linked look-ahead peak limiter with a guaranteed
//!   ceiling.
//! * [`Mailbox`] — lock-free single-producer/single-consumer hand-over of
//!   heap objects (new impulse responses in, old ones out).

// Index loops mirror the equations in numerical code.
#![allow(clippy::needless_range_loop)]

pub mod conv;
pub mod limiter;
pub mod mailbox;
pub mod matrix;

pub use conv::{Convolver, PartitionPlan, PreparedIr, BLOCK};
pub use limiter::Limiter;
pub use mailbox::Mailbox;
pub use matrix::{MatrixConvolver, PreparedSet, MAX_CHANNELS};
