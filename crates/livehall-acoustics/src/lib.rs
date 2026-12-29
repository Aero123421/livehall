//! # livehall-acoustics
//!
//! Physically based simulation of a live-concert PA system in a venue, from
//! the line-array elements and subwoofers to the listener's ears.
//!
//! The crate turns a [`Scene`] (venue geometry and materials,
//! PA rig, listener, atmosphere) into a 2×2 matrix of impulse responses
//! (left/right programme → two ears or microphones) with
//! [`Simulator`]. Everything stochastic is seeded and
//! deterministic.
//!
//! The PA is described by a [`rig::Rig`]: cabinets from the [`cabinet`]
//! catalogue flown as main hangs, side hangs, fills and delay towers,
//! subwoofer arrays on the ground and in the air, and the system tuning.
//! [`rigs`] holds rig templates that are fitted to any venue.
#![forbid(unsafe_code)]
// Index loops mirror the equations in numerical code.
#![allow(clippy::needless_range_loop)]

pub mod air;
pub mod bands;
pub mod cabinet;
pub mod error;
pub mod filterbank;
pub mod fracdelay;
pub mod geometry;
pub mod iir;
pub mod ism;
pub mod late;
pub mod library;
pub mod material;
pub mod math;
pub mod metrics;
pub mod modal;
pub mod par;
pub mod presets;
pub mod processing;
pub mod raytrace;
pub mod receiver;
pub mod rig;
pub mod rigs;
pub mod rng;
pub mod scene;
pub mod simulate;
pub mod sphere;
mod strict;
pub mod validation;

pub use cabinet::{CabinetKind, CabinetModel};
pub use error::SceneError;
pub use library::{VenueLibrary, VenuePack};
pub use math::Vec3;
pub use receiver::{Mic, ReceiverKind};
pub use rigs::{RigLibrary, RigPack, RigTemplate};
pub use scene::{Listener, Mix, Quality, Scene};
pub use simulate::{InputLayout, IrMatrix, IrSet, OutputLayout, SimInfo, Simulator};
