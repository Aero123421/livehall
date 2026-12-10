//! Automatable parameters: what a plug-in wrapper exposes to its host.
//!
//! Every parameter has a stable numeric id (never renumbered, new ones are
//! appended), a stable string key, a range in plain units and a cost that
//! tells how quickly a change is heard:
//!
//! | cost | what happens | typical time |
//! |---|---|---|
//! | [`ParamCost::RealTime`] | applied on the audio thread, smoothed | at once |
//! | [`ParamCost::Synthesis`] | the response is re-synthesised | 0.1 s |
//! | [`ParamCost::Geometry`] | reflections and rays are traced again | 0.2–0.4 s |
//! | [`ParamCost::Venue`] | the PA is re-tuned for the room | about 1 s |
//!
//! Changes that are not real-time are computed in the background and
//! cross-faded in; the audio never stops.

use crate::acoustics::geometry::Room;
use crate::{Scene, Vec3};

/// How expensive a parameter change is (see the module documentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamCost {
    RealTime,
    Synthesis,
    Geometry,
    Venue,
}

/// Identifier of a parameter. The numeric values are part of the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ParamId {
    /// Output gain, dB.
    OutputGain = 0,
    /// Share of the processed signal, % (the rest is the delay-compensated
    /// input).
    DryWet = 1,
    /// 1 = bypass (delay-compensated input only).
    Bypass = 2,
    /// Listener position across the room: −1 = house left, +1 = house right.
    ListenerX = 3,
    /// Listener position along the room: 0 = front row, 1 = rear wall.
    ListenerY = 4,
    /// Height of the ears above the floor or the stand, m.
    EarHeight = 5,
    /// Head yaw, degrees: 0 = facing the stage, positive = turned right.
    Yaw = 6,
    /// Level of the direct sound, dB.
    DirectLevel = 7,
    /// Level of the early reflections, dB.
    ReflectionsLevel = 8,
    /// Level of the late reverberation, dB.
    ReverbLevel = 9,
    /// Level of the line arrays, dB.
    TopsLevel = 10,
    /// Level of the subwoofers, dB.
    SubsLevel = 11,
    /// Target level of the subwoofers in the system tuning, dB.
    SubTuning = 12,
    /// Air temperature, °C.
    Temperature = 13,
    /// Relative humidity, %.
    Humidity = 14,
    /// Equivalent scattering of everything the venue model leaves out, 0…1.
    Diffusion = 15,
}

/// Description of a parameter.
#[derive(Clone, Copy, Debug)]
pub struct ParamInfo {
    pub id: ParamId,
    /// Stable string identifier.
    pub key: &'static str,
    /// Display name.
    pub name: &'static str,
    pub unit: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// True for on/off parameters.
    pub stepped: bool,
    pub cost: ParamCost,
}

const fn info(
    id: ParamId,
    key: &'static str,
    name: &'static str,
    unit: &'static str,
    range: (f64, f64, f64),
    cost: ParamCost,
) -> ParamInfo {
    ParamInfo {
        id,
        key,
        name,
        unit,
        min: range.0,
        max: range.1,
        default: range.2,
        stepped: false,
        cost,
    }
}

/// All parameters, indexed by their numeric id.
pub const PARAMS: [ParamInfo; 16] = {
    use ParamCost::*;
    use ParamId::*;
    let mut p = [
        info(
            OutputGain,
            "output_gain",
            "Output gain",
            "dB",
            (-60.0, 12.0, 0.0),
            RealTime,
        ),
        info(
            DryWet,
            "dry_wet",
            "Dry/wet",
            "%",
            (0.0, 100.0, 100.0),
            RealTime,
        ),
        info(Bypass, "bypass", "Bypass", "", (0.0, 1.0, 0.0), RealTime),
        info(
            ListenerX,
            "listener_x",
            "Position left–right",
            "",
            (-1.0, 1.0, 0.0),
            Geometry,
        ),
        info(
            ListenerY,
            "listener_y",
            "Position front–back",
            "",
            (0.0, 1.0, 0.4),
            Geometry,
        ),
        info(
            EarHeight,
            "ear_height",
            "Ear height",
            "m",
            (0.8, 2.2, 1.6),
            Geometry,
        ),
        info(Yaw, "yaw", "Head yaw", "°", (-180.0, 180.0, 0.0), Synthesis),
        info(
            DirectLevel,
            "direct_level",
            "Direct sound",
            "dB",
            (-60.0, 12.0, 0.0),
            Synthesis,
        ),
        info(
            ReflectionsLevel,
            "reflections_level",
            "Early reflections",
            "dB",
            (-60.0, 12.0, 0.0),
            Synthesis,
        ),
        info(
            ReverbLevel,
            "reverb_level",
            "Reverberation",
            "dB",
            (-60.0, 12.0, 0.0),
            Synthesis,
        ),
        info(
            TopsLevel,
            "tops_level",
            "Line arrays",
            "dB",
            (-60.0, 12.0, 0.0),
            Synthesis,
        ),
        info(
            SubsLevel,
            "subs_level",
            "Subwoofers",
            "dB",
            (-60.0, 12.0, 0.0),
            Synthesis,
        ),
        info(
            SubTuning,
            "sub_tuning",
            "Sub tuning target",
            "dB",
            (-12.0, 12.0, 7.0),
            Venue,
        ),
        info(
            Temperature,
            "temperature",
            "Temperature",
            "°C",
            (-10.0, 45.0, 20.0),
            Venue,
        ),
        info(
            Humidity,
            "humidity",
            "Humidity",
            "%",
            (10.0, 100.0, 50.0),
            Venue,
        ),
        info(
            Diffusion,
            "diffusion",
            "Diffusion",
            "",
            (0.0, 1.0, 0.5),
            Venue,
        ),
    ];
    p[Bypass as usize].stepped = true;
    p
};

impl ParamId {
    /// The parameter with numeric id `index`.
    pub fn from_index(index: u32) -> Option<ParamId> {
        PARAMS.get(index as usize).map(|p| p.id)
    }

    /// The parameter with string key `key`.
    pub fn from_key(key: &str) -> Option<ParamId> {
        PARAMS.iter().find(|p| p.key == key).map(|p| p.id)
    }

    pub fn info(self) -> &'static ParamInfo {
        &PARAMS[self as usize]
    }

    /// Plain value for a normalised value 0…1 (linear mapping).
    pub fn denormalize(self, normalized: f64) -> f64 {
        let i = self.info();
        let v = i.min + normalized.clamp(0.0, 1.0) * (i.max - i.min);
        if i.stepped {
            v.round()
        } else {
            v
        }
    }

    /// Normalised value 0…1 for a plain value.
    pub fn normalize(self, plain: f64) -> f64 {
        let i = self.info();
        ((plain - i.min) / (i.max - i.min)).clamp(0.0, 1.0)
    }

    /// Text for a plain value, e.g. `-3.0 dB`.
    pub fn format(self, plain: f64) -> String {
        let i = self.info();
        match self {
            ParamId::Bypass => if plain >= 0.5 { "on" } else { "off" }.to_string(),
            // The bottom of a bus level switches the bus off.
            ParamId::TopsLevel | ParamId::SubsLevel if plain <= i.min => "off".to_string(),
            ParamId::ListenerX | ParamId::ListenerY | ParamId::Diffusion => format!("{plain:.2}"),
            ParamId::EarHeight => format!("{plain:.2} m"),
            ParamId::Yaw | ParamId::DryWet | ParamId::Humidity => {
                format!("{plain:.0} {}", i.unit)
            }
            _ => format!("{plain:.1} {}", i.unit),
        }
    }
}

/// Distance kept from the walls by the position parameters, m.
const WALL_MARGIN: f64 = 0.6;

fn spans(scene: &Scene) -> (f64, f64, f64) {
    let v = &scene.venue;
    let half = (v.width / 2.0 - WALL_MARGIN).max(0.1);
    let y0 = v.audience.y[0];
    let y1 = (v.depth - WALL_MARGIN).max(y0 + 0.1);
    (half, y0, y1)
}

/// The position parameters `(x, y, ear height)` of the scene's listener.
pub fn listener_to_params(scene: &Scene) -> (f64, f64, f64) {
    let (half, y0, y1) = spans(scene);
    let p = scene.listener.position;
    let floor = Room::from_venue(&scene.venue)
        .map(|r| r.floor_height(p.x, p.y))
        .unwrap_or(0.0);
    (
        (p.x / half).clamp(-1.0, 1.0),
        ((p.y - y0) / (y1 - y0)).clamp(0.0, 1.0),
        p.z - floor,
    )
}

/// The listener position for position parameters `x` (−1…1), `y` (0…1) and
/// an ear height in metres. The point follows the floor and the stands; the
/// height is reduced where the ceiling is too low for it, and if the point
/// would still leave the room (inside a wall, under a roof slope) it is
/// pulled towards the mixing position until it is inside. In any venue whose
/// mixing position has 0.7 m of headroom, every combination of parameter
/// values therefore gives a valid position.
pub fn listener_from_params(scene: &Scene, x: f64, y: f64, ear_height: f64) -> Option<Vec3> {
    let room = Room::from_venue(&scene.venue).ok()?;
    let (half, y0, y1) = spans(scene);
    // Ears at the requested height, but never closer than 0.35 m to the
    // ceiling above (low rooms, seats high up under a roof slope).
    let on_floor = |px: f64, py: f64| {
        let floor = room.floor_height(px, py);
        let headroom = room.ceiling_height(px, py) - floor - 0.35;
        Vec3::new(px, py, floor + ear_height.min(headroom).max(0.35))
    };
    let target = (
        x.clamp(-1.0, 1.0) * half,
        y0 + y.clamp(0.0, 1.0) * (y1 - y0),
    );
    let foh = scene.venue.foh;
    let at = |t: f64| {
        on_floor(
            foh.x + (target.0 - foh.x) * t,
            foh.y + (target.1 - foh.y) * t,
        )
    };
    if room.contains(at(1.0), 0.3) {
        return Some(at(1.0));
    }
    if !room.contains(at(0.0), 0.3) {
        return None;
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if room.contains(at(mid), 0.3) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(at(lo))
}
