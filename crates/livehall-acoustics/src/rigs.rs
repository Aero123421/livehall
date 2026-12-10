//! Rig templates: loudspeaker configurations that are described once and
//! fitted to any venue.
//!
//! A [`RigTemplate`] says *what* a system consists of — which cabinets fly
//! as main hangs, whether there are side hangs, front fills, delay towers,
//! how the subwoofers are arranged — but not where anything hangs. Its
//! [`design`](RigTemplate::design) method works that out for a venue the way
//! a system designer starts a plot: hang positions from the stage and the
//! audience area, trim height from the roof and the throw distance, array
//! length from the throw distance, fills only where there is somebody to
//! cover. The result is an ordinary [`Rig`] that can be edited further.
//!
//! Templates are plain data. A [`RigPack`] is a template with a name in a
//! small JSON file; the built-in ones live in the `rigs/` directory of this
//! crate and a [`RigLibrary`] loads more from disk.

use crate::air::Atmosphere;
use crate::cabinet::{cabinet_as_name, cabinet_or_name, CabinetKind, CabinetModel};
use crate::error::{ensure, SceneError};
use crate::geometry::{Room, Venue};
use crate::rig::{
    place_rig, DelayTowerSpec, DownfillSpec, FlownSubSpec, FrontFillSpec, LineArraySpec, Profile,
    Rig, SideHangSpec, Splay, SubLayout, SystemTuning,
};
use crate::scene::Scene;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;

/// `format` value of a rig pack.
pub const RIG_FORMAT: &str = "livehall-rig";
/// Current version of the rig pack format.
pub const RIG_VERSION: u32 = 1;

fn two() -> usize {
    2
}

fn one() -> f64 {
    1.0
}

fn fill_cabinet() -> CabinetModel {
    CabinetModel::named("fill-8").expect("catalogue has fill-8")
}

fn default_fill_spacing() -> f64 {
    3.5
}

fn default_fill_gain() -> f64 {
    0.0
}

fn default_side_gain() -> f64 {
    -2.0
}

fn default_max_throw() -> f64 {
    50.0
}

fn default_haas() -> f64 {
    10.0
}

fn default_delay_gain() -> f64 {
    -1.5
}

/// Cabinets of another model at the bottom of each main hang.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DownfillTemplate {
    #[serde(
        deserialize_with = "cabinet_or_name",
        serialize_with = "cabinet_as_name"
    )]
    pub cabinet: CabinetModel,
    /// Number of cabinets; 0 = about a quarter of the hang.
    #[serde(default, skip_serializing_if = "crate::strict::zero_count")]
    pub cabinets: usize,
}

/// The main hangs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MainsTemplate {
    #[serde(
        deserialize_with = "cabinet_or_name",
        serialize_with = "cabinet_as_name"
    )]
    pub cabinet: CabinetModel,
    /// Cabinets per hang; 0 = chosen for the throw distance.
    #[serde(default, skip_serializing_if = "crate::strict::zero_count")]
    pub cabinets: usize,
    /// 2 = left/right, 1 = centre cluster, 3…9 = frontal system.
    #[serde(default = "two")]
    pub hangs: usize,
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub downfill: Option<DownfillTemplate>,
    /// Scales the automatic array length (1 = usual for the throw distance).
    #[serde(default = "one", skip_serializing_if = "crate::strict::one")]
    pub size: f64,
}

/// A pair of side hangs (or 270° hangs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SideTemplate {
    #[serde(
        deserialize_with = "cabinet_or_name",
        serialize_with = "cabinet_as_name"
    )]
    pub cabinet: CabinetModel,
    /// Cabinets per hang; 0 = in proportion to the main hangs.
    #[serde(default, skip_serializing_if = "crate::strict::zero_count")]
    pub cabinets: usize,
    /// Horizontal angle away from the centre line; by default 50° for side
    /// hangs and 110° for 270° hangs.
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub outward_deg: Option<f64>,
    #[serde(default = "default_side_gain")]
    pub gain_db: f64,
}

/// A row of front fills along the stage edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FillTemplate {
    #[serde(
        default = "fill_cabinet",
        deserialize_with = "cabinet_or_name",
        serialize_with = "cabinet_as_name"
    )]
    pub cabinet: CabinetModel,
    /// Distance between neighbouring fills, metres.
    #[serde(default = "default_fill_spacing")]
    pub spacing: f64,
    #[serde(default = "default_fill_gain")]
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "crate::strict::is_false")]
    pub stereo: bool,
}

/// Delay towers, added in rings wherever the audience is deeper than the
/// main system is meant to throw.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DelayTemplate {
    #[serde(
        deserialize_with = "cabinet_or_name",
        serialize_with = "cabinet_as_name"
    )]
    pub cabinet: CabinetModel,
    /// Cabinets per tower; 0 = eight.
    #[serde(default, skip_serializing_if = "crate::strict::zero_count")]
    pub cabinets: usize,
    /// Depth of audience one system covers, metres: a ring of towers is
    /// added for every further stretch of this length.
    #[serde(default = "default_max_throw")]
    pub max_throw: f64,
    #[serde(default = "default_haas")]
    pub haas_ms: f64,
    #[serde(default = "default_delay_gain")]
    pub gain_db: f64,
}

/// How the ground subwoofers are arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubArrangement {
    /// Left and right of the stage, below the main hangs.
    Stacks,
    /// A line across the front of the stage.
    Broadside,
    /// End-fire rows left and right of the stage.
    EndFire,
}

/// The ground subwoofers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubsTemplate {
    pub arrangement: SubArrangement,
    /// Gradient-cardioid pairs instead of single units (stacks and lines).
    #[serde(default, skip_serializing_if = "crate::strict::is_false")]
    pub cardioid: bool,
    /// Positions per side (stacks, end-fire) or along the line (broadside);
    /// 0 = chosen for the size of the system.
    #[serde(default, skip_serializing_if = "crate::strict::zero_count")]
    pub positions: usize,
    /// Arc delay of a broadside line, degrees (0 = none).
    #[serde(default)]
    pub arc_deg: f64,
    /// Units in each end-fire row.
    #[serde(default, skip_serializing_if = "crate::strict::zero_count")]
    pub rows: usize,
}

/// Flown subwoofers behind the main hangs, or one line on the centre.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlownTemplate {
    /// Units per line; 0 = chosen for the size of the system.
    #[serde(default, skip_serializing_if = "crate::strict::zero_count")]
    pub per_side: usize,
    #[serde(default, skip_serializing_if = "crate::strict::is_false")]
    pub cardioid: bool,
    /// One line on the centre line instead of one behind each outer hang.
    #[serde(default, skip_serializing_if = "crate::strict::is_false")]
    pub centre: bool,
    #[serde(default)]
    pub gain_db: f64,
}

/// A loudspeaker configuration without positions (see the module docs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RigTemplate {
    pub mains: MainsTemplate,
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub side: Option<SideTemplate>,
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub far_side: Option<SideTemplate>,
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub front_fills: Option<FillTemplate>,
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub delays: Option<DelayTemplate>,
    pub subs: SubsTemplate,
    #[serde(default, skip_serializing_if = "crate::strict::none")]
    pub flown_subs: Option<FlownTemplate>,
    #[serde(default)]
    pub tuning: SystemTuning,
}

/// The result of fitting a template to a venue.
#[derive(Clone, Debug, PartialEq)]
pub struct RigDesign {
    pub rig: Rig,
    /// What the design left out or reduced, and why (in English).
    pub notes: Vec<String>,
}

impl RigTemplate {
    /// Check the template's own parameters.
    pub fn validate(&self) -> Result<(), SceneError> {
        let m = &self.mains;
        m.cabinet.validate("mains")?;
        ensure!(m.cabinets <= 32, "mains: at most 32 cabinets per hang");
        ensure!((1..=9).contains(&m.hangs), "mains: 1…9 hangs");
        ensure!(
            m.size.is_finite() && (0.3..=2.0).contains(&m.size),
            "mains: size must be 0.3…2"
        );
        if let Some(d) = &m.downfill {
            d.cabinet.validate("down-fill")?;
            ensure!(d.cabinets <= 16, "down-fill: at most 16 cabinets");
        }
        // Constant-curvature cabinets and point sources hang at a fixed
        // angle to each other: a number of them that curls back on itself
        // fits no venue.
        if m.cabinet.kind != CabinetKind::Line && m.cabinets > 1 {
            let arc = (m.cabinets - 1) as f64 * m.cabinet.vertical_deg;
            ensure!(
                arc <= 120.0,
                "mains: {} cabinets at {:.0}° to each other make an arc of {arc:.0}° (at most 120°)",
                m.cabinets,
                m.cabinet.vertical_deg
            );
        }
        for (s, what) in [(&self.side, "side hangs"), (&self.far_side, "270° hangs")] {
            if let Some(s) = s {
                s.cabinet.validate(what)?;
                ensure!(s.cabinets <= 32, "{what}: at most 32 cabinets");
                ensure!(
                    s.gain_db.is_finite() && s.gain_db.abs() <= 24.0,
                    "{what}: gain must be within ±24 dB"
                );
                if let Some(a) = s.outward_deg {
                    // The same limits as for a placed rig.
                    let max = if what == "side hangs" { 85.0 } else { 150.0 };
                    ensure!(
                        a.is_finite() && (0.0..=max).contains(&a),
                        "{what}: outward angle must be 0…{max:.0}°"
                    );
                }
            }
        }
        if let Some(f) = &self.front_fills {
            f.cabinet.validate("front fills")?;
            ensure!(
                f.spacing.is_finite() && (1.0..=10.0).contains(&f.spacing),
                "front fills: spacing must be 1…10 m"
            );
            ensure!(
                f.gain_db.is_finite() && f.gain_db.abs() <= 24.0,
                "front fills: gain must be within ±24 dB"
            );
        }
        if let Some(d) = &self.delays {
            d.cabinet.validate("delay towers")?;
            ensure!(d.cabinets <= 32, "delay towers: at most 32 cabinets");
            ensure!(
                d.max_throw.is_finite() && (15.0..=200.0).contains(&d.max_throw),
                "delay towers: max_throw must be 15…200 m"
            );
            ensure!(
                d.haas_ms.is_finite() && (0.0..=50.0).contains(&d.haas_ms),
                "delay towers: Haas offset must be 0…50 ms"
            );
            ensure!(
                d.gain_db.is_finite() && d.gain_db.abs() <= 24.0,
                "delay towers: gain must be within ±24 dB"
            );
        }
        let s = &self.subs;
        let most = if s.arrangement == SubArrangement::EndFire {
            12
        } else {
            24
        };
        ensure!(
            s.positions <= most,
            "subs: at most {most} positions in this arrangement"
        );
        ensure!(
            s.arc_deg.is_finite() && (0.0..=160.0).contains(&s.arc_deg),
            "subs: arc must be 0…160°"
        );
        ensure!(
            s.rows == 0 || (2..=6).contains(&s.rows),
            "subs: 2…6 units per end-fire row"
        );
        if let Some(f) = &self.flown_subs {
            ensure!(f.per_side <= 16, "flown subs: at most 16 units per line");
            ensure!(
                f.gain_db.is_finite() && f.gain_db.abs() <= 24.0,
                "flown subs: gain must be within ±24 dB"
            );
        }
        // The tuning is checked through a rig that is valid apart from it.
        let probe = Rig {
            tuning: self.tuning.clone(),
            ..minimal_rig()
        };
        probe.validate()
    }

    /// Fit the template to a venue.
    ///
    /// Numbers the template leaves open (0) are chosen for the venue.
    /// Numbers it gives are kept wherever the rig can be built with them;
    /// whatever has to be reduced or left out is listed in the notes.
    pub fn design(&self, venue: &Venue, atm: &Atmosphere) -> Result<RigDesign, SceneError> {
        self.validate()?;
        let room = Room::from_venue(venue)?;
        let a = &venue.audience;
        let stage = venue.stage_depth;
        let hw = a.half_width;
        let wall = 0.5 * venue.width;
        let mut notes: Vec<String> = Vec::new();
        let m = &self.mains;

        // ---- where the main hangs go -------------------------------------
        let y_main = (stage - (0.08 * stage).clamp(0.4, 1.5)).max(0.8);
        // Throw distance to the last row (floor and rear stands).
        let far = Profile::sample(&room, venue, 0.0, y_main, 0.0, 0.0).far;
        let x_outer = (0.85 * hw).min(8.0 + 0.06 * far).min(wall - 1.2).max(0.5);
        let x_main = if m.hangs == 1 { 0.0 } else { x_outer };
        let ceiling = room.ceiling_height(x_main, y_main);
        let headroom = (0.08 * ceiling).clamp(0.4, 2.5);
        // Length of the hang in elements of 0.35 m that suits the throw.
        let scale = 3.6 * (far / 5.0).max(1.2).log2();
        let length = 0.35 * scale * m.size;
        let flown_trim = (ceiling - headroom).min((4.0 + 0.15 * far).min(18.0));
        let (mut trim, wanted) = match m.cabinet.kind {
            CabinetKind::Point => {
                // On a pole or a stack in a small room, flown in a larger one.
                let n = if m.cabinets > 0 {
                    m.cabinets
                } else if far < 22.0 {
                    1
                } else {
                    2
                };
                let top = (1.5 + 0.12 * far).clamp(2.6, 6.0) + (n - 1) as f64 * m.cabinet.height;
                (top.min(ceiling - 0.4), n)
            }
            CabinetKind::Curved => {
                // As many cabinets as the vertical angle of the audience needs.
                let top = flown_trim.min(3.0 + 0.25 * far);
                let near = (a.y[0] - y_main).max(1.5);
                let angle = ((top - a.ear_height) / near).atan().to_degrees()
                    - ((top - a.ear_height) / far.max(near + 1.0))
                        .atan()
                        .to_degrees();
                let n = if m.cabinets > 0 {
                    m.cabinets
                } else {
                    ((angle.min(75.0) / m.cabinet.vertical_deg).ceil() as usize).clamp(1, 6)
                };
                (top, n)
            }
            CabinetKind::Line => {
                let n = if m.cabinets > 0 {
                    m.cabinets
                } else {
                    ((length / m.cabinet.height).round() as usize).clamp(2, 24)
                };
                if m.cabinet.max_splay_deg == 0.0 {
                    // A straight column stands on the floor or on a sub.
                    let top = 1.1 + n as f64 * m.cabinet.height;
                    (top.min(ceiling - 0.3), n)
                } else {
                    (flown_trim, n)
                }
            }
        };
        // The bottom of a hang stays above the heads: this much air below it.
        let clearance = match m.cabinet.kind {
            CabinetKind::Point => 1.3,
            _ if m.cabinet.max_splay_deg == 0.0 => 0.8,
            _ => 2.1,
        };
        // First estimate of what fits (a curved hang is a little shorter
        // than its cabinets end to end); the fit below measures the hang
        // as it is rigged.
        let mut cabinets = wanted;
        if m.cabinets == 0 {
            let fit = ((trim - clearance) / (0.92 * m.cabinet.height))
                .floor()
                .max(1.0) as usize;
            cabinets = cabinets.min(fit);
        }
        // The upper cabinets and the down-fill of a hang of `n` cabinets.
        let split = |n: usize| -> (usize, Option<DownfillSpec>) {
            match &m.downfill {
                Some(d) => {
                    let k = if d.cabinets > 0 {
                        d.cabinets
                    } else {
                        (n as f64 / 4.0).round().max(1.0) as usize
                    };
                    if n < 3 || k >= n {
                        (n, None)
                    } else {
                        (
                            n - k,
                            Some(DownfillSpec {
                                cabinets: k,
                                cabinet: d.cabinet.clone(),
                            }),
                        )
                    }
                }
                None => (n, None),
            }
        };
        let toe_in = if m.hangs == 2 {
            (10.0 - 1.5 * (far / 8.0).max(1.0).log2()).clamp(3.0, 10.0)
        } else {
            0.0
        };
        let main = |trim: f64, cabinets: usize| {
            let (upper, downfill) = split(cabinets);
            LineArraySpec {
                cabinets: upper,
                cabinet: m.cabinet.clone(),
                x: x_main,
                y: y_main,
                trim_height: (trim * 20.0).round() / 20.0,
                toe_in_deg: (toe_in * 2.0).round() / 2.0,
                splay: Splay::auto(),
                hangs: m.hangs,
                downfill,
            }
        };

        // ---- side hangs ----------------------------------------------------
        // A hang is only worth flying if somebody sits where it aims: this
        // many metres of audience along its axis.
        let covered = |x: f64, y: f64, outward_deg: f64, beside_stage: bool| {
            Profile::sample_with(
                &room,
                venue,
                x,
                y,
                outward_deg.to_radians(),
                0.0,
                beside_stage,
            )
            .covered
        };
        let x_side = x_outer + (0.3 * x_outer).max(2.5);
        let hang_cabinets = |t: &SideTemplate, share: f64| {
            if t.cabinets > 0 {
                t.cabinets
            } else {
                match t.cabinet.kind {
                    CabinetKind::Point => 1,
                    CabinetKind::Curved => 2,
                    CabinetKind::Line => {
                        ((share * length / t.cabinet.height).round() as usize).clamp(2, 20)
                    }
                }
            }
        };
        let mut side = match &self.side {
            None => None,
            Some(_) if m.hangs == 1 => {
                notes.push("side hangs left out: the system is a centre cluster".to_string());
                None
            }
            Some(_) if x_side > wall - 2.0 => {
                notes.push("side hangs left out: no room beside the main hangs".to_string());
                None
            }
            Some(t)
                if covered(x_side, y_main + 0.5, t.outward_deg.unwrap_or(50.0), false) < 6.0 =>
            {
                notes.push("side hangs left out: nobody sits beside the main coverage".to_string());
                None
            }
            Some(t) => Some(SideHangSpec {
                cabinets: hang_cabinets(t, 0.7),
                cabinet: t.cabinet.clone(),
                x: (x_side * 10.0).round() / 10.0,
                y: y_main + 0.5,
                trim_height: ((trim - 0.5) * 20.0).round() / 20.0,
                outward_deg: t.outward_deg.unwrap_or(50.0),
                splay: Splay::auto(),
                gain_db: t.gain_db,
            }),
        };
        let x_far = x_side + 1.5;
        let y_far = (y_main - (0.3 * stage).clamp(1.0, 4.0)).max(1.0);
        let mut far_side = match &self.far_side {
            None => None,
            Some(_) if m.hangs == 1 || x_far > wall - 2.0 => {
                notes.push("270° hangs left out: no room for them".to_string());
                None
            }
            Some(t) if covered(x_far, y_far, t.outward_deg.unwrap_or(110.0), true) < 4.0 => {
                notes.push("270° hangs left out: there are no seats beside the stage".to_string());
                None
            }
            Some(t) => Some(SideHangSpec {
                cabinets: hang_cabinets(t, 0.55),
                cabinet: t.cabinet.clone(),
                x: (x_far * 10.0).round() / 10.0,
                y: y_far,
                trim_height: ((trim - 1.0) * 20.0).round() / 20.0,
                outward_deg: t.outward_deg.unwrap_or(110.0),
                splay: Splay::auto(),
                gain_db: t.gain_db,
            }),
        };
        let side_wanted = side.as_ref().map(|h| h.cabinets);
        let far_wanted = far_side.as_ref().map(|h| h.cabinets);

        // ---- front fills ---------------------------------------------------
        let mut front_fills = self.front_fills.as_ref().and_then(|t| {
            let y = (stage + 0.15).min(a.y[0] - 0.4);
            let span = if m.hangs == 1 {
                hw.min(8.0)
            } else {
                (1.5 * x_outer).min(2.0 * hw - 1.0)
            };
            if y < 0.5 || a.y[0] - stage < 0.5 || span < 2.0 {
                notes.push("front fills left out: no room in front of the stage".to_string());
                return None;
            }
            let mut count = ((span / t.spacing).round() as usize + 1).clamp(2, 12);
            if t.stereo && count % 2 == 1 {
                count += 1;
            }
            Some(FrontFillSpec {
                count,
                cabinet: t.cabinet.clone(),
                y: (y * 10.0).round() / 10.0,
                span: (span * 10.0).round() / 10.0,
                height: 1.3_f64.min(room.ceiling_height(0.0, y) - 0.6),
                tilt_deg: 0.0,
                gain_db: t.gain_db,
                stereo: t.stereo,
            })
        });

        // ---- delay towers -----------------------------------------------------
        let mut delays: Vec<DelayTowerSpec> = Vec::new();
        if let Some(t) = &self.delays {
            let rings = ((far / t.max_throw).floor() as usize)
                .saturating_sub(1)
                .min(3);
            if rings == 0 {
                notes.push(format!(
                    "no delay towers: the audience is only {far:.0} m deep"
                ));
            }
            let mut on_seats = 0;
            for k in 1..=rings {
                let y = (y_main + far * k as f64 / (rings + 1) as f64).round();
                if y > venue.depth - 6.0 {
                    notes.push(format!(
                        "delay towers at {y:.0} m left out: too close to the rear wall"
                    ));
                    continue;
                }
                // One pair covers a field up to 70 m wide; a wider one gets
                // a second pair, each pair in the middle of its half of the
                // half-width and turned a little outwards.
                let positions = if hw > 35.0 {
                    vec![
                        ((0.25 * hw).clamp(6.0, 22.0), 5.0),
                        ((0.7 * hw).min(wall - 3.0), 15.0),
                    ]
                } else {
                    vec![((0.3 * hw).clamp(6.0, 22.0), 6.0)]
                };
                for (x, aim) in positions {
                    let x = x.round();
                    if room.floor_height(x, y) > 0.3 {
                        on_seats += 1;
                        continue;
                    }
                    let top = (0.75 * trim)
                        .clamp(5.0, 17.0)
                        .min(room.ceiling_height(x, y) - 1.0);
                    delays.push(DelayTowerSpec {
                        cabinets: if t.cabinets > 0 { t.cabinets } else { 8 },
                        cabinet: t.cabinet.clone(),
                        x,
                        y,
                        trim_height: (top * 10.0).round() / 10.0,
                        aim_deg: aim,
                        splay: Splay::auto(),
                        haas_ms: t.haas_ms,
                        gain_db: t.gain_db,
                    });
                }
            }
            if on_seats > 0 {
                notes.push(format!(
                    "{on_seats} delay tower position(s) left out: raked seating stands there"
                ));
            }
        }

        // ---- subwoofers ----------------------------------------------------------
        let s = &self.subs;
        let auto = (0.33 * scale).round().clamp(1.0, 8.0) as usize;
        // With flown subs the ground subs only fill in at the front.
        let auto = if self.flown_subs.is_some() {
            (auto / 2).max(1)
        } else {
            auto
        };
        // In front of the stage, but not in the audience where it begins
        // right at the stage edge.
        let y_sub = (stage + 0.6)
            .min(a.y[0] - 0.5)
            .max(if s.cardioid { 1.0 } else { 0.4 });
        let x_sub = if m.hangs == 1 {
            (0.5 * hw).min(4.0)
        } else {
            0.85 * x_outer
        };
        let stacks = |per_side: usize| {
            if s.cardioid {
                SubLayout::CardioidStacks {
                    x: (x_sub * 10.0).round() / 10.0,
                    y: y_sub,
                    per_side,
                    spacing: 0.75,
                    depth: 0.7,
                }
            } else {
                SubLayout::Stacks {
                    x: (x_sub * 10.0).round() / 10.0,
                    y: y_sub,
                    per_side,
                    spacing: 0.75,
                }
            }
        };
        let mut subs = match s.arrangement {
            SubArrangement::Stacks => stacks(if s.positions > 0 { s.positions } else { auto }),
            SubArrangement::Broadside => {
                let wanted = if s.positions > 0 {
                    s.positions
                } else {
                    let share = if self.flown_subs.is_some() { 0.5 } else { 1.0 };
                    ((0.75 * scale * share).round() as usize).clamp(2, 24)
                };
                // Across the stage front, inside the walls. A line whose
                // units are more than half a wavelength apart at the
                // crossover radiates side lobes instead of one beam, so few
                // units make a shorter line, not a sparser one; and they
                // cannot stand closer than they are wide.
                let width = (1.75 * x_outer.max(4.0)).min(2.0 * wall - 3.0).max(0.0);
                let half_wave = (0.5 * atm.speed_of_sound() / self.tuning.crossover_hz).max(1.2);
                let count = wanted.min((width / 0.6).floor() as usize + 1);
                if count < wanted {
                    notes.push(format!(
                        "sub line reduced from {wanted} to {count} positions: the room is narrow"
                    ));
                }
                let span = width.min((count - 1) as f64 * half_wave);
                let span = (span * 2.0).floor() / 2.0;
                if s.cardioid {
                    SubLayout::CardioidBroadside {
                        y: y_sub,
                        count,
                        span,
                        depth: 0.7,
                        arc_deg: s.arc_deg,
                    }
                } else {
                    SubLayout::Broadside {
                        y: y_sub,
                        count,
                        span,
                        arc_deg: s.arc_deg,
                    }
                }
            }
            SubArrangement::EndFire => {
                // The rows run back from the stage edge, a quarter
                // wavelength at 63 Hz between the units where there is
                // room; on a shallow stage fewer units, closer together,
                // and where not even two fit behind each other, stacks.
                let per_side = if s.positions > 0 {
                    s.positions
                } else {
                    auto.div_ceil(2)
                };
                let wanted = if s.rows > 0 { s.rows } else { 3 };
                let behind = y_sub - 0.4;
                let mut rows = wanted;
                while rows > 2 && behind / ((rows - 1) as f64) < 0.7 {
                    rows -= 1;
                }
                let depth = 1.35_f64.min(behind / (rows - 1) as f64);
                if depth < 0.7 {
                    notes.push(
                        "end-fire rows left out: the stage is not deep enough; plain stacks \
                         instead"
                            .to_string(),
                    );
                    stacks(per_side)
                } else {
                    if rows < wanted || depth < 1.2 {
                        notes.push(format!(
                            "end-fire rows shortened to {rows} units {depth:.1} m apart: the \
                             stage is not deep enough"
                        ));
                    }
                    SubLayout::EndFire {
                        x: (x_sub * 10.0).round() / 10.0,
                        y: y_sub,
                        per_side,
                        spacing: 1.2,
                        rows,
                        depth,
                    }
                }
            }
        };
        let mut flown_subs = self.flown_subs.as_ref().and_then(|t| {
            let unit = 0.55;
            let wanted = if t.per_side > 0 {
                t.per_side
            } else {
                (0.5 * scale).round().clamp(3.0, 9.0) as usize
            };
            // Behind the main hangs; the bottom stays 3 m above the floor.
            let y = y_main - 1.8;
            let behind = if t.cardioid { 0.9 } else { 0.0 };
            if y - behind < 0.2 {
                notes.push("flown subs left out: no room behind the main hangs".to_string());
                return None;
            }
            let fit = ((trim - 3.0) / unit).floor().max(0.0) as usize;
            let per_side = wanted.min(fit);
            // One flown sub is not a line: only if it was asked for.
            let least = if t.per_side > 0 { 1 } else { 2 };
            if per_side < least {
                notes.push("flown subs left out: the roof is too low for them".to_string());
                return None;
            }
            Some(FlownSubSpec {
                per_side,
                x: if t.centre || m.hangs == 1 {
                    0.0
                } else {
                    x_main
                },
                y,
                trim_height: (trim * 20.0).round() / 20.0,
                unit_height: unit,
                cardioid: t.cardioid,
                depth: 0.9,
                gain_db: t.gain_db,
            })
        });
        let flown_wanted = self.flown_subs.as_ref().map(|t| {
            if t.per_side > 0 {
                t.per_side
            } else {
                (0.5 * scale).round().clamp(3.0, 9.0) as usize
            }
        });

        // ---- make it fit ---------------------------------------------------------
        // The estimates above ignore sloped roofs and stands; whatever does
        // not fit is lowered, shortened or left out until the rig can be
        // placed and tuned.
        let note = |notes: &mut Vec<String>, text: String| {
            if !notes.contains(&text) {
                notes.push(text);
            }
        };
        let mut subs_moved = false;
        let mut last = None;
        for _ in 0..80 {
            let rig = Rig {
                main: main(trim, cabinets),
                side: side.clone(),
                far_side: far_side.clone(),
                front_fills: front_fills.clone(),
                delays: delays.clone(),
                subs: subs.clone(),
                flown_subs: flown_subs.clone(),
                tuning: self.tuning.clone(),
            };
            // Only the geometry of the hang and the errors are looked at:
            // the room need not be measured for every attempt.
            let error = match place_rig(&rig, venue, &room, 48000.0, atm) {
                Ok(resolved) => {
                    // The hang as it is rigged: is there air below it?
                    let hang = &resolved.arrays[0];
                    let heights: Vec<f64> = std::iter::repeat(m.cabinet.height)
                        .take(rig.main.cabinets)
                        .chain(
                            rig.main
                                .downfill
                                .iter()
                                .flat_map(|d| std::iter::repeat(d.cabinet.height).take(d.cabinets)),
                        )
                        .collect();
                    let mut tilt = hang.top_tilt_deg.to_radians();
                    let mut bottom = rig.main.trim_height - heights[0] * tilt.cos();
                    for (splay, h) in hang.splays_deg.iter().zip(&heights[1..]) {
                        tilt -= splay.to_radians();
                        bottom -= h * tilt.cos();
                    }
                    let air = bottom - room.floor_height(x_main, y_main);
                    if air < clearance - 0.01 && m.cabinets == 0 && cabinets > 1 {
                        cabinets -= 1;
                        continue;
                    }
                    // ---- what was reduced ----
                    if cabinets < wanted {
                        notes.push(format!(
                            "main hangs shortened from {wanted} to {cabinets} cabinets: the \
                             roof is low"
                        ));
                    }
                    if air < clearance - 0.01 {
                        notes.push(format!(
                            "the main hangs end {air:.1} m above the floor (usually at least \
                             {clearance:.1} m)"
                        ));
                    }
                    if m.downfill.is_some() && rig.main.downfill.is_none() {
                        notes
                            .push("down-fill cabinets left out: the hang is too short".to_string());
                    }
                    for (hang, wanted, what) in [
                        (&rig.side, side_wanted, "side hangs"),
                        (&rig.far_side, far_wanted, "270° hangs"),
                    ] {
                        if let (Some(h), Some(w)) = (hang, wanted) {
                            if h.cabinets < w {
                                notes.push(format!(
                                    "{what} shortened from {w} to {} cabinets: the roof is low",
                                    h.cabinets
                                ));
                            }
                        }
                    }
                    if let (Some(f), Some(w)) = (&rig.flown_subs, flown_wanted) {
                        if f.per_side < w {
                            notes.push(format!(
                                "flown subs reduced from {w} to {} per line: the roof is low",
                                f.per_side
                            ));
                        }
                    }
                    if subs_moved {
                        notes.push(format!(
                            "ground subs moved together to fit between the walls: {}",
                            rig.subs.describe()
                        ));
                    }
                    return Ok(RigDesign { rig, notes });
                }
                Err(e) => e,
            };
            let text = error.0.clone();
            last = Some(error);
            let lower = |h: &mut SideHangSpec| {
                if text.contains("reaches the floor") && h.cabinets > 1 {
                    h.cabinets -= 1;
                    true
                } else if h.trim_height > 4.0 {
                    h.trim_height = ((h.trim_height - 0.5) * 20.0).round() / 20.0;
                    true
                } else {
                    false
                }
            };
            if text.starts_with("line array") {
                if text.contains("reaches the floor") && cabinets > 1 {
                    cabinets -= 1;
                } else if trim > 2.6 {
                    trim -= 0.4;
                    if let Some(f) = flown_subs.as_mut() {
                        f.trim_height = (trim * 20.0).round() / 20.0;
                    }
                } else {
                    break;
                }
            } else if text.starts_with("side hang") {
                if !side.as_mut().map(lower).unwrap_or(false) {
                    side = None;
                    notes.push("side hangs left out: they do not fit under the roof".to_string());
                }
            } else if text.starts_with("270° hang") {
                if !far_side.as_mut().map(lower).unwrap_or(false) {
                    far_side = None;
                    notes.push("270° hangs left out: they do not fit under the roof".to_string());
                }
            } else if text.starts_with("front fill") {
                front_fills = None;
                notes.push("front fills left out: they do not fit".to_string());
            } else if let Some(rest) = text.strip_prefix("delay tower ") {
                // The message names the tower that cannot be placed or tuned.
                let number: usize = rest
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap_or(delays.len());
                if delays.is_empty() {
                    break;
                }
                let gone = delays.remove(number.clamp(1, delays.len()) - 1);
                note(
                    &mut notes,
                    format!(
                        "delay tower at ({:.0}, {:.0}) m left out: it does not fit there",
                        gone.x, gone.y
                    ),
                );
            } else if text.starts_with("subwoofer") {
                // The ground subs reach beyond the walls: closer together,
                // then fewer.
                let shrunk = match &mut subs {
                    SubLayout::Stacks { x, per_side, .. }
                    | SubLayout::CardioidStacks { x, per_side, .. }
                    | SubLayout::EndFire { x, per_side, .. } => {
                        *x = (*x * 9.0).round() / 10.0;
                        if *per_side > 1 && s.positions == 0 {
                            *per_side -= 1;
                        }
                        *x > 0.3
                    }
                    SubLayout::Broadside { span, count, .. }
                    | SubLayout::CardioidBroadside { span, count, .. } => {
                        *span = (*span * 8.5).round() / 10.0;
                        if *span < (*count - 1) as f64 * 0.6 && *count > 1 {
                            *count -= 1;
                        }
                        *span > 0.5 || *count == 1
                    }
                };
                subs_moved = true;
                if !shrunk {
                    break;
                }
            } else if text.starts_with("flown subs") {
                let f = flown_subs.as_mut().expect("the message is about them");
                if text.contains("reach the floor") && f.per_side > 1 {
                    f.per_side -= 1;
                } else if text.contains("outside the room") && f.trim_height > 4.0 {
                    // Under a roof that slopes down behind the hangs.
                    f.trim_height = ((f.trim_height - 0.4) * 20.0).round() / 20.0;
                    f.per_side = f
                        .per_side
                        .min(((f.trim_height - 3.0) / f.unit_height).floor().max(1.0) as usize);
                } else {
                    flown_subs = None;
                    notes.push("flown subs left out: they do not fit under the roof".to_string());
                }
            } else {
                break;
            }
        }
        Err(last.unwrap_or_else(|| SceneError::new("the rig could not be fitted to the venue")))
    }
}

/// The smallest valid rig (used to validate a template's tuning).
fn minimal_rig() -> Rig {
    Rig {
        main: LineArraySpec {
            cabinets: 1,
            cabinet: CabinetModel::default(),
            x: 1.0,
            y: 1.0,
            trim_height: 3.0,
            toe_in_deg: 0.0,
            splay: Splay::auto(),
            hangs: 2,
            downfill: None,
        },
        side: None,
        far_side: None,
        front_fills: None,
        delays: Vec::new(),
        subs: SubLayout::Stacks {
            x: 1.0,
            y: 1.0,
            per_side: 1,
            spacing: 0.7,
        },
        flown_subs: None,
        tuning: SystemTuning::default(),
    }
}

/// A named rig template: the content of a rig pack file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RigPack {
    pub format: String,
    pub version: u32,
    /// Short identifier (letters, digits, `-`, `_`).
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "crate::strict::empty_str")]
    pub description: String,
    pub rig: RigTemplate,
}

impl RigPack {
    /// Parse and check a rig pack.
    pub fn from_json(json: &str) -> Result<RigPack, SceneError> {
        let bad = |m: String| SceneError::new(format!("rig pack: {m}"));
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| bad(format!("JSON: {e}")))?;
        let format = value.get("format").and_then(|v| v.as_str()).unwrap_or("");
        ensure!(
            format == RIG_FORMAT,
            "rig pack: \"format\" must be \"{RIG_FORMAT}\""
        );
        let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        ensure!(
            version == RIG_VERSION as u64,
            "rig pack: version {version} is not supported (this build reads version {RIG_VERSION})"
        );
        let pack: RigPack =
            serde_json::from_value(value.clone()).map_err(|e| bad(e.to_string()))?;
        ensure!(
            !pack.id.is_empty()
                && pack.id.len() <= 40
                && pack
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "rig pack: id must be 1…40 letters, digits, '-' or '_'"
        );
        ensure!(!pack.title.trim().is_empty(), "rig pack: title is empty");
        // A misspelt or misplaced key would silently fall back to its default.
        let written = crate::strict::full_value(&pack).map_err(|e| bad(e.to_string()))?;
        let mut unknown = Vec::new();
        crate::strict::unknown_keys(&value, &written, "", &mut unknown);
        ensure!(
            unknown.is_empty(),
            "rig pack: unknown key(s): {}",
            unknown.join(", ")
        );
        pack.rig
            .validate()
            .map_err(|e| bad(format!("'{}': {}", pack.id, e.0)))?;
        Ok(pack)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("rig pack serialises")
    }

    /// Fit the rig to the scene's venue and put it into the scene. Returns
    /// the notes of the design.
    pub fn apply(&self, scene: &mut Scene) -> Result<Vec<String>, SceneError> {
        let design = self.rig.design(&scene.venue, &scene.atmosphere)?;
        scene.rig = design.rig;
        scene.validate()?;
        Ok(design.notes)
    }
}

const BUILTIN: &[&str] = &[
    include_str!("../rigs/point-source.json"),
    include_str!("../rigs/column.json"),
    include_str!("../rigs/constant-curvature.json"),
    include_str!("../rigs/compact-line.json"),
    include_str!("../rigs/lcr.json"),
    include_str!("../rigs/touring.json"),
    include_str!("../rigs/touring-endfire.json"),
    include_str!("../rigs/touring-large.json"),
    include_str!("../rigs/arena-270.json"),
    include_str!("../rigs/festival.json"),
    include_str!("../rigs/frontal-5.json"),
    include_str!("../rigs/frontal-7.json"),
    include_str!("../rigs/frontal-9.json"),
    include_str!("../rigs/centre-cluster.json"),
    include_str!("../rigs/cardioid-stacks.json"),
    include_str!("../rigs/touring-arc.json"),
    include_str!("../rigs/arena-delays.json"),
    include_str!("../rigs/distributed.json"),
];

/// A collection of rig packs.
#[derive(Clone, Debug, Default)]
pub struct RigLibrary {
    packs: Vec<RigPack>,
}

impl RigLibrary {
    /// An empty library.
    pub fn new() -> RigLibrary {
        RigLibrary::default()
    }

    /// The rigs that ship with the crate.
    pub fn builtin() -> RigLibrary {
        static CACHE: OnceLock<RigLibrary> = OnceLock::new();
        CACHE
            .get_or_init(|| {
                let mut lib = RigLibrary::new();
                for json in BUILTIN {
                    lib.add_json(json).expect("built-in rig pack is valid");
                }
                lib
            })
            .clone()
    }

    pub fn packs(&self) -> &[RigPack] {
        &self.packs
    }

    pub fn ids(&self) -> Vec<String> {
        self.packs.iter().map(|p| p.id.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<&RigPack> {
        self.packs.iter().find(|p| p.id == id)
    }

    /// Add a pack; one with the same id is replaced.
    pub fn add(&mut self, pack: RigPack) {
        match self.packs.iter_mut().find(|p| p.id == pack.id) {
            Some(slot) => *slot = pack,
            None => self.packs.push(pack),
        }
    }

    pub fn add_json(&mut self, json: &str) -> Result<String, SceneError> {
        let pack = RigPack::from_json(json)?;
        let id = pack.id.clone();
        self.add(pack);
        Ok(id)
    }

    pub fn load_file(&mut self, path: &Path) -> Result<String, SceneError> {
        let json = std::fs::read_to_string(path)
            .map_err(|e| SceneError::new(format!("{}: {e}", path.display())))?;
        self.add_json(&json)
            .map_err(|e| SceneError::new(format!("{}: {}", path.display(), e.0)))
    }

    /// Load every `*.json` rig pack in a directory (in file-name order);
    /// returns the ids that were loaded. Files of other formats (venue
    /// packs, scenes), which may lie in the same directory, are skipped. A
    /// file that is not JSON at all stops the loading with an error that
    /// names it: it cannot say what it was meant to be, and a rig pack with
    /// a slip of the pen must not be passed over in silence.
    pub fn load_dir(&mut self, dir: &Path) -> Result<Vec<String>, SceneError> {
        let entries = std::fs::read_dir(dir)
            .map_err(|e| SceneError::new(format!("{}: {e}", dir.display())))?;
        let mut paths: Vec<_> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
            .collect();
        paths.sort();
        let mut ids = Vec::new();
        for path in paths {
            let json = std::fs::read_to_string(&path)
                .map_err(|e| SceneError::new(format!("{}: {e}", path.display())))?;
            let value: serde_json::Value = serde_json::from_str(&json)
                .map_err(|e| SceneError::new(format!("{}: JSON: {e}", path.display())))?;
            if value.get("format").and_then(|f| f.as_str()) != Some(RIG_FORMAT) {
                continue;
            }
            let id = self
                .add_json(&json)
                .map_err(|e| SceneError::new(format!("{}: {}", path.display(), e.0)))?;
            ids.push(id);
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key a pack can have, written out — also those that are left
    /// out at their default — is read back as the same pack. A key that the
    /// strict check did not know in its place would fail here.
    #[test]
    fn a_pack_written_in_full_is_read_back_as_the_same_pack() {
        let mut optional = 0;
        for pack in RigLibrary::builtin().packs() {
            let full = crate::strict::full_value(pack).unwrap();
            let short = serde_json::to_value(pack).unwrap();
            let count = |v: &serde_json::Value| v.to_string().matches("\":").count();
            optional += count(&full) - count(&short);
            let back = RigPack::from_json(&full.to_string())
                .unwrap_or_else(|e| panic!("{}: {}", pack.id, e.0));
            assert_eq!(&back, pack);
        }
        // The built-in packs leave a lot unsaid.
        assert!(optional > 100, "{optional}");
        // A pack that says everything about every part.
        let all = r#"{"format": "livehall-rig", "version": 1, "id": "all", "title": "All",
          "description": "",
          "rig": {
            "mains": {"cabinet": "large-line", "cabinets": 0, "hangs": 2, "size": 1.0,
                      "downfill": {"cabinet": "large-line-wide", "cabinets": 0}},
            "side": {"cabinet": "medium-line", "cabinets": 0, "outward_deg": null, "gain_db": -2.0},
            "far_side": null,
            "front_fills": {"cabinet": "fill-8", "spacing": 3.5, "gain_db": 0.0, "stereo": false},
            "delays": {"cabinet": "medium-line", "cabinets": 0, "max_throw": 50.0,
                       "haas_ms": 10.0, "gain_db": -1.5},
            "subs": {"arrangement": "broadside", "cardioid": false, "positions": 0,
                     "arc_deg": 0.0, "rows": 0},
            "flown_subs": {"per_side": 0, "cardioid": false, "centre": false, "gain_db": 0.0},
            "tuning": {"crossover_hz": 90.0, "sub_level_db": 4.0, "sub_low_cut_hz": 30.0,
                       "align_at_foh": true, "sub_delay_offset_ms": 0.0, "hf_knee_hz": 2000.0,
                       "hf_slope_db_oct": 1.0,
                       "processing": {"cabinets_per_circuit": 2, "level_drop_db": 2.0,
                                      "air_compensation": true, "max_boost_db": 6.0,
                                      "max_cut_db": 12.0}}
          }}"#;
        let pack = RigPack::from_json(all).unwrap_or_else(|e| panic!("{}", e.0));
        assert!(pack.rig.side.is_some() && pack.rig.far_side.is_none());
        assert_eq!(pack.rig.tuning.processing, Some(Default::default()));
    }

    #[test]
    fn a_directory_with_a_broken_pack_says_so() {
        let dir = std::env::temp_dir().join(format!("livehall-rigdir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = RigLibrary::builtin().get("touring").unwrap().to_json();
        std::fs::write(dir.join("a-good.json"), &good).unwrap();
        let venue = crate::VenueLibrary::builtin()
            .get("church")
            .unwrap()
            .to_json();
        std::fs::write(dir.join("b-venue.json"), venue).unwrap();
        let mut lib = RigLibrary::new();
        assert_eq!(lib.load_dir(&dir).unwrap(), vec!["touring".to_string()]);
        // A slip of the pen in a pack: 0.4.0 skipped the file without a word.
        std::fs::write(dir.join("c-broken.json"), &good[..good.len() / 2]).unwrap();
        let e = RigLibrary::new().load_dir(&dir).unwrap_err().0;
        assert!(e.contains("c-broken.json") && e.contains("JSON"), "{e}");
        // A rig pack that is JSON but wrong is named as well …
        let wrong = good.replace("\"mains\"", "\"main\"");
        std::fs::write(dir.join("c-broken.json"), wrong).unwrap();
        let e = RigLibrary::new().load_dir(&dir).unwrap_err().0;
        assert!(e.contains("c-broken.json") && e.contains("mains"), "{e}");
        // … and JSON of another kind is none of this library's business.
        std::fs::write(dir.join("c-broken.json"), r#"{"some": "thing"}"#).unwrap();
        assert_eq!(RigLibrary::new().load_dir(&dir).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
