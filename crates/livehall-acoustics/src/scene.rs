//! Scene description (venue + PA rig + listener + atmosphere + mix), with
//! validation and JSON (de)serialisation.

use crate::air::Atmosphere;
use crate::error::{ensure, SceneError};
use crate::geometry::{Room, Venue};
use crate::math::Vec3;
use crate::receiver::ReceiverKind;
use crate::rig::Rig;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listener {
    /// Ear position (centre of the head), metres.
    pub position: Vec3,
    /// Head yaw in degrees: 0 faces the stage, positive turns to the right.
    #[serde(default)]
    pub yaw_deg: f64,
    #[serde(default)]
    pub receiver: ReceiverKind,
}

/// Level adjustments of the rendered response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mix {
    /// Gain of the direct sound, dB (0 = physical).
    pub direct_db: f64,
    /// Gain of the specular early reflections, dB.
    pub reflections_db: f64,
    /// Gain of the late reverberation, dB.
    pub late_db: f64,
    /// Output gain, dB. The default −6 dB leaves headroom for the low-
    /// frequency build-up of a live system (sub level, room gain).
    pub master_db: f64,
    /// Normalise so that the system is as loud at FOH as the dry input
    /// (pink-noise weighted). Moving away from FOH then changes the level
    /// physically. If false, absolute units (1/r at 1 m) are used.
    pub calibrate_at_foh: bool,
    /// Keep the acoustic propagation delay instead of trimming it.
    pub keep_propagation_delay: bool,
    /// Level of everything that plays through the line arrays (mains, side
    /// hangs, delay towers) relative to the tuned system, dB; −120 or less
    /// mutes them.
    #[serde(default)]
    pub tops_db: f64,
    /// Level of the subwoofers relative to the tuned system, dB; −120 or
    /// less mutes them.
    #[serde(default)]
    pub subs_db: f64,
}

impl Mix {
    /// Linear gain of a bus level in dB (−120 dB or less is silence).
    pub fn bus_gain(db: f64) -> f64 {
        if db <= -120.0 {
            0.0
        } else {
            10f64.powf(db / 20.0)
        }
    }
}

impl Default for Mix {
    fn default() -> Self {
        Mix {
            direct_db: 0.0,
            reflections_db: 0.0,
            late_db: 0.0,
            master_db: -6.0,
            calibrate_at_foh: true,
            keep_propagation_delay: false,
            tops_db: 0.0,
            subs_db: 0.0,
        }
    }
}

/// Accuracy / speed trade-off of the simulation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Draft,
    #[default]
    Standard,
    High,
}

/// Numerical settings implied by a [`Quality`].
#[derive(Clone, Copy, Debug)]
pub struct QualitySettings {
    /// Image-source order for the line-array elements.
    pub ism_order: usize,
    /// Image-source order for the subwoofers (low bands only, cheap).
    pub sub_ism_order: usize,
    /// Rays per source cluster.
    pub rays: usize,
    /// Scale of the early (image-source) time window.
    pub early_scale: f64,
    /// Upper bound of the impulse-response length, s.
    pub max_ir_seconds: f64,
}

impl Quality {
    pub fn settings(self) -> QualitySettings {
        match self {
            Quality::Draft => QualitySettings {
                ism_order: 2,
                sub_ism_order: 4,
                rays: 1500,
                early_scale: 0.7,
                max_ir_seconds: 5.0,
            },
            Quality::Standard => QualitySettings {
                ism_order: 3,
                sub_ism_order: 6,
                rays: 4000,
                early_scale: 1.0,
                max_ir_seconds: 8.0,
            },
            Quality::High => QualitySettings {
                ism_order: 4,
                sub_ism_order: 8,
                rays: 20000,
                early_scale: 1.3,
                max_ir_seconds: 10.0,
            },
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_seed() -> u64 {
    0x11FE_4A11
}

/// Everything needed to compute the impulse responses at one listening position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub venue: Venue,
    pub rig: Rig,
    pub listener: Listener,
    #[serde(default)]
    pub atmosphere: Atmosphere,
    #[serde(default)]
    pub mix: Mix,
    #[serde(default)]
    pub quality: Quality,
    /// Seed of all random processes (ray directions, reverberation noise).
    #[serde(default = "default_seed")]
    pub seed: u64,
    /// Compute the lowest bands of small rectangular rooms from the room
    /// modes (wave-based) instead of geometric acoustics. Applied
    /// automatically where it matters (below about 1.6× the Schroeder
    /// frequency, if that is above 31 Hz).
    #[serde(default = "default_true")]
    pub wave_bass: bool,
}

impl Scene {
    /// Check every parameter; the simulation only ever sees valid scenes.
    pub fn validate(&self) -> Result<(), SceneError> {
        let room = Room::from_venue(&self.venue)?;
        let v = &self.venue;
        ensure!(
            self.atmosphere.is_valid(),
            "atmosphere out of range (−30…50 °C, 1…100 %RH, 50…120 kPa)"
        );
        ensure!(
            v.audience.y.iter().all(|y| y.is_finite())
                && v.audience.y[0] < v.audience.y[1]
                && v.audience.y[0] >= 0.0
                && v.audience.y[1] <= v.depth,
            "audience y range must lie inside the room"
        );
        ensure!(
            v.audience.half_width.is_finite() && v.audience.half_width > 0.0,
            "audience half_width must be positive"
        );
        ensure!(
            v.audience.ear_height.is_finite() && (0.5..=3.0).contains(&v.audience.ear_height),
            "ear height must be 0.5…3 m"
        );
        ensure!(
            room.contains(v.foh, 0.2),
            "FOH position must be inside the room"
        );
        ensure!(
            room.contains(self.listener.position, 0.3),
            "listener must be inside the room, at least 0.3 m from every surface"
        );
        ensure!(self.listener.yaw_deg.is_finite(), "yaw must be finite");
        ensure!(
            self.listener.receiver.is_valid(),
            "receiver parameters out of range"
        );
        let m = &self.mix;
        for (n, x) in [
            ("direct_db", m.direct_db),
            ("reflections_db", m.reflections_db),
            ("late_db", m.late_db),
            ("master_db", m.master_db),
        ] {
            ensure!(
                x.is_finite() && (-60.0..=24.0).contains(&x),
                "mix.{n} must be within −60…+24 dB"
            );
        }
        for (n, x) in [("tops_db", m.tops_db), ("subs_db", m.subs_db)] {
            ensure!(
                x.is_finite() && x <= 24.0,
                "mix.{n} must be finite and at most +24 dB (−120 dB or less mutes the bus)"
            );
        }
        self.rig.validate()?;
        Ok(())
    }

    pub fn from_json(s: &str) -> Result<Scene, SceneError> {
        let scene: Scene =
            serde_json::from_str(s).map_err(|e| SceneError::new(format!("JSON: {e}")))?;
        scene.validate()?;
        Ok(scene)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("scene serialises")
    }
}
