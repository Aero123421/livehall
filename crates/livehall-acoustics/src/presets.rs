//! Built-in venues with matching PA rigs and named seats.
//!
//! The venues are generic archetypes (a small club, a 2 000-capacity hall, an
//! arena with raked stands, a domed stadium and an open-air festival field);
//! they do not model any particular building.

use crate::air::Atmosphere;
use crate::geometry::{
    default_diffusion, AudienceArea, CutSpec, Room, SurfaceSpec, Surfaces, Venue,
};
use crate::math::Vec3;
use crate::receiver::ReceiverKind;
use crate::rig::{
    CabinetModel, DelayTowerSpec, LineArraySpec, Rig, SideHangSpec, Splay, SubLayout, SystemTuning,
};
use crate::scene::{Listener, Mix, Quality, Scene};

/// Names of the built-in presets.
pub const PRESETS: [&str; 5] = ["club", "hall", "arena", "dome", "outdoor"];

/// Short descriptions of the venues defined in code, for listings.
pub fn description(name: &str) -> Option<String> {
    Some(
        match name {
            "club" => "Small club, ~350 standing (14 x 22 x 6 m)",
            "hall" => "Live hall, ~2,000 standing (30 x 42 x 13 m)",
            "arena" => "Indoor arena with raked stands, ~15,000 (70 x 100 x 28 m)",
            "dome" => "Domed stadium with stands and a faceted roof, ~45,000 (180 x 180 x 40 m)",
            "outdoor" => "Open-air festival field with a covered stage",
            _ => return None,
        }
        .to_string(),
    )
}

fn auto() -> Splay {
    Splay::Auto {
        step_deg: 0.5,
        max_deg: 10.0,
    }
}

/// Build a preset scene (listener near FOH, binaural, standard quality).
pub fn preset(name: &str) -> Option<Scene> {
    let (venue, rig) = match name {
        "club" => club(),
        "hall" => hall(),
        "arena" => arena(),
        "dome" => dome(),
        "outdoor" => outdoor(),
        _ => return None,
    };
    let mut scene = Scene {
        listener: Listener {
            position: venue.foh,
            yaw_deg: 0.0,
            receiver: ReceiverKind::binaural(),
        },
        venue,
        rig,
        atmosphere: Atmosphere::default(),
        mix: Mix::default(),
        quality: Quality::Standard,
        seed: 0x11FE_4A11,
        wave_bass: true,
    };
    if name == "outdoor" {
        scene.atmosphere = Atmosphere {
            temperature_c: 26.0,
            humidity_pct: 60.0,
            pressure_kpa: 101.325,
        };
    }
    scene.listener.position = seat_position(&scene, "foh")?;
    Some(scene)
}

/// Named seats available in every preset.
pub const SEATS: [&str; 6] = ["front", "foh", "middle", "back", "side", "stands"];

/// Position of a named seat for the scene's venue.
pub fn seat_position(scene: &Scene, seat: &str) -> Option<Vec3> {
    let v = &scene.venue;
    let a = &v.audience;
    let ear = a.ear_height;
    let span = a.y[1] - a.y[0];
    Some(match seat {
        "front" => Vec3::new(0.8, a.y[0] + 1.5, ear),
        "foh" => Vec3::new(v.foh.x + 0.6, v.foh.y - 2.0, ear),
        "middle" => Vec3::new(0.5, a.y[0] + 0.4 * span, ear),
        "back" => Vec3::new(0.5, a.y[1] - 1.5, ear),
        "side" => Vec3::new(a.half_width * 0.8, a.y[0] + 0.45 * span, ear),
        "stands" => {
            let room = Room::from_venue(v).ok()?;
            let y = a.y[0] + 0.5 * span;
            // Two thirds up the house-right stand, if the venue has one.
            let wall = v.width / 2.0 - 1.5;
            let x = a.half_width + 0.66 * (wall - a.half_width);
            let fh = room.floor_height(x, y);
            if fh > 0.5 {
                Vec3::new(x, y, fh + ear)
            } else {
                // No stands: a raised position near the side of the room.
                let x = (v.width / 2.0 - (v.width * 0.06).clamp(2.0, 12.0)).min(a.half_width * 1.2);
                let z = (v.height * 0.25).clamp(ear, 12.0).min(v.height - 1.0);
                Vec3::new(x, y, z)
            }
        }
        _ => return None,
    })
}

fn club() -> (Venue, Rig) {
    let venue = Venue {
        name: "club".into(),
        width: 14.0,
        depth: 22.0,
        height: 6.0,
        stage_depth: 5.0,
        audience: AudienceArea {
            y: [6.5, 20.5],
            half_width: 6.0,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, 17.0, 1.6),
        diffusion: default_diffusion(),
        occupancy: 1.0,
        cuts: Vec::new(),
        surfaces: Surfaces {
            // A room treated the way rooms for amplified music are (the
            // surveys in docs/VENUES.md): what absorbs the bass is the
            // lining, not the people. Wooden floor on sleepers, the stage
            // deck, the crowd.
            floor: SurfaceSpec::plain("wood_floor")
                .with_region([-7.0, 7.0], [0.0, 5.0], "wood_stage")
                .with_region([-7.0, 7.0], [5.5, 22.0], "crowd_standing"),
            // Suspended plasterboard over the stage end, a metal panel
            // ceiling with a deep cavity over the audience.
            ceiling: SurfaceSpec::plain("plasterboard").with_region(
                [-7.0, 7.0],
                [9.0, 22.0],
                "metal_panel_ceiling",
            ),
            stage_wall: SurfaceSpec::plain("drape_velour"),
            // Mineral wool in front of a deep cavity on the rear wall,
            // plasterboard linings with absorber panels on the side walls.
            rear_wall: SurfaceSpec::plain("absorber_deep"),
            house_left: SurfaceSpec::plain("plasterboard").with_region(
                [5.0, 22.0],
                [1.0, 4.0],
                "acoustic_panel",
            ),
            house_right: SurfaceSpec::plain("plasterboard").with_region(
                [5.0, 22.0],
                [1.0, 4.0],
                "acoustic_panel",
            ),
        },
    };
    let rig = Rig {
        main: LineArraySpec {
            cabinets: 6,
            cabinet: CabinetModel {
                height: 0.25,
                coverage_deg: 110.0,
                cd_freq: 1200.0,
                ..CabinetModel::default()
            },
            x: 5.3,
            y: 4.6,
            trim_height: 5.2,
            toe_in_deg: 8.0,
            splay: auto(),
            hangs: 2,
            downfill: None,
        },
        side: None,
        delays: Vec::new(),
        far_side: None,
        front_fills: None,
        flown_subs: None,
        subs: SubLayout::Stacks {
            x: 4.6,
            y: 5.3,
            per_side: 2,
            spacing: 0.7,
        },
        tuning: SystemTuning {
            crossover_hz: 100.0,
            sub_level_db: 4.0,
            ..SystemTuning::default()
        },
    };
    (venue, rig)
}

fn hall() -> (Venue, Rig) {
    let venue = Venue {
        name: "hall".into(),
        width: 30.0,
        depth: 42.0,
        height: 13.0,
        stage_depth: 10.0,
        audience: AudienceArea {
            y: [12.0, 40.0],
            half_width: 13.5,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, 30.0, 1.6),
        diffusion: default_diffusion(),
        occupancy: 1.0,
        cuts: Vec::new(),
        surfaces: Surfaces {
            floor: SurfaceSpec::plain("wood_floor")
                .with_region([-15.0, 15.0], [0.0, 10.0], "wood_stage")
                .with_region([-15.0, 15.0], [11.0, 42.0], "crowd_standing"),
            // A metal panel ceiling with a deep cavity over the audience
            // and mineral wool in front of a cavity on the walls: absorbers
            // that still work at 125 Hz (see docs/VENUES.md).
            ceiling: SurfaceSpec::plain("metal_panel").with_region(
                [-15.0, 15.0],
                [11.0, 42.0],
                "metal_panel_ceiling",
            ),
            stage_wall: SurfaceSpec::plain("drape_velour"),
            rear_wall: SurfaceSpec::plain("plasterboard").with_region(
                [-15.0, 15.0],
                [2.5, 11.0],
                "absorber_deep",
            ),
            house_left: SurfaceSpec::plain("plasterboard").with_region(
                [11.0, 42.0],
                [2.5, 11.0],
                "absorber_deep",
            ),
            house_right: SurfaceSpec::plain("plasterboard").with_region(
                [11.0, 42.0],
                [2.5, 11.0],
                "absorber_deep",
            ),
        },
    };
    let rig = Rig {
        main: LineArraySpec {
            cabinets: 10,
            cabinet: CabinetModel::default(),
            x: 10.5,
            y: 9.4,
            trim_height: 10.5,
            toe_in_deg: 6.0,
            splay: auto(),
            hangs: 2,
            downfill: None,
        },
        side: None,
        delays: Vec::new(),
        far_side: None,
        front_fills: None,
        flown_subs: None,
        subs: SubLayout::CardioidStacks {
            x: 8.0,
            y: 10.6,
            per_side: 3,
            spacing: 0.75,
            depth: 0.7,
        },
        tuning: SystemTuning::default(),
    };
    (venue, rig)
}

/// A rake (stand) rising from `(start, 0)` to `(end, rise)` along the x axis
/// (`side = ±1`) — the plane through those two lines.
fn side_rake(side: f64, start: f64, end: f64, rise: f64, material: &str) -> CutSpec {
    CutSpec::new(
        if side < 0.0 {
            "house left stand"
        } else {
            "house right stand"
        },
        Vec3::new(side * start, 0.0, 0.0),
        Vec3::new(-side * rise, 0.0, end - start),
        material,
    )
}

fn rear_rake(start: f64, end: f64, rise: f64, material: &str) -> CutSpec {
    CutSpec::new(
        "rear stand",
        Vec3::new(0.0, start, 0.0),
        Vec3::new(0.0, -rise, end - start),
        material,
    )
}

fn arena() -> (Venue, Rig) {
    // Flat floor 40 m wide; stands rise at 34° on both sides and at the rear.
    // The roof slopes down towards the side walls.
    let upper = |len_u: [f64; 2]| {
        SurfaceSpec::plain("metal_panel").with_region(len_u, [10.0, 19.0], "audience_upholstered")
    };
    let venue = Venue {
        name: "arena".into(),
        width: 70.0,
        depth: 100.0,
        height: 28.0,
        stage_depth: 16.0,
        audience: AudienceArea {
            y: [19.0, 85.0],
            half_width: 20.0,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, 55.0, 1.6),
        diffusion: default_diffusion(),
        occupancy: 1.0,
        cuts: vec![
            // Upholstered seats on the stands; over them the roof slopes
            // carry a metal panel ceiling with a deep cavity. Seats and
            // ceiling are what absorbs at 125 Hz here (see docs/VENUES.md).
            side_rake(-1.0, 20.0, 35.0, 10.0, "audience_upholstered"),
            side_rake(1.0, 20.0, 35.0, 10.0, "audience_upholstered"),
            rear_rake(85.0, 100.0, 10.0, "audience_upholstered"),
            CutSpec::new(
                "roof slope left",
                Vec3::new(-35.0, 0.0, 19.0),
                Vec3::new(9.0, 0.0, -20.0),
                "metal_panel_ceiling",
            ),
            CutSpec::new(
                "roof slope right",
                Vec3::new(35.0, 0.0, 19.0),
                Vec3::new(-9.0, 0.0, -20.0),
                "metal_panel_ceiling",
            ),
        ],
        surfaces: Surfaces {
            floor: SurfaceSpec::plain("asphalt").with_region(
                [-20.0, 20.0],
                [18.0, 85.0],
                "crowd_standing",
            ),
            // The flat middle of the roof: plain sheet metal.
            ceiling: SurfaceSpec::plain("metal_panel"),
            stage_wall: SurfaceSpec::plain("concrete_painted").with_region(
                [-20.0, 20.0],
                [0.0, 20.0],
                "drape_velour",
            ),
            // Upper tier, approximated as an absorbing band on the walls.
            rear_wall: upper([-35.0, 35.0]),
            house_left: upper([16.0, 100.0]),
            house_right: upper([16.0, 100.0]),
        },
    };
    let rig = Rig {
        main: LineArraySpec {
            cabinets: 14,
            cabinet: CabinetModel::default(),
            x: 13.0,
            y: 14.6,
            trim_height: 16.5,
            toe_in_deg: 5.0,
            splay: auto(),
            hangs: 2,
            downfill: None,
        },
        side: Some(SideHangSpec {
            cabinets: 10,
            cabinet: CabinetModel::default(),
            x: 17.5,
            y: 15.5,
            trim_height: 16.0,
            outward_deg: 50.0,
            splay: auto(),
            gain_db: -2.0,
        }),
        delays: Vec::new(),
        far_side: None,
        front_fills: None,
        flown_subs: None,
        subs: SubLayout::CardioidBroadside {
            y: 16.6,
            count: 12,
            span: 22.0,
            depth: 0.7,
            arc_deg: 0.0,
        },
        tuning: SystemTuning::default(),
    };
    (venue, rig)
}

fn dome() -> (Venue, Rig) {
    // Field level 120 m wide; stands rise to 20 m on three sides; the roof
    // is a shallow faceted dome (26 m at the walls, 40 m in the middle).
    let facet =
        |name: &str, point: Vec3, normal: Vec3| CutSpec::new(name, point, normal, "membrane_roof");
    let venue = Venue {
        name: "dome".into(),
        width: 180.0,
        depth: 180.0,
        height: 40.0,
        stage_depth: 25.0,
        audience: AudienceArea {
            y: [28.0, 150.0],
            half_width: 60.0,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, 85.0, 1.6),
        diffusion: default_diffusion(),
        occupancy: 1.0,
        cuts: vec![
            side_rake(-1.0, 60.0, 90.0, 20.0, "audience_seated"),
            side_rake(1.0, 60.0, 90.0, 20.0, "audience_seated"),
            rear_rake(150.0, 180.0, 20.0, "audience_seated"),
            facet(
                "roof facet left",
                Vec3::new(-90.0, 0.0, 26.0),
                Vec3::new(14.0, 0.0, -60.0),
            ),
            facet(
                "roof facet right",
                Vec3::new(90.0, 0.0, 26.0),
                Vec3::new(-14.0, 0.0, -60.0),
            ),
            facet(
                "roof facet rear",
                Vec3::new(0.0, 180.0, 26.0),
                Vec3::new(0.0, -14.0, -60.0),
            ),
            facet(
                "roof facet front",
                Vec3::new(0.0, 0.0, 26.0),
                Vec3::new(0.0, 14.0, -60.0),
            ),
        ],
        surfaces: Surfaces {
            floor: SurfaceSpec::plain("asphalt").with_region(
                [-60.0, 60.0],
                [28.0, 150.0],
                "audience_seated",
            ),
            ceiling: SurfaceSpec::plain("membrane_roof"),
            stage_wall: SurfaceSpec::plain("concrete_painted").with_region(
                [-30.0, 30.0],
                [0.0, 30.0],
                "drape_velour",
            ),
            rear_wall: SurfaceSpec::plain("concrete_painted"),
            house_left: SurfaceSpec::plain("concrete_painted"),
            house_right: SurfaceSpec::plain("concrete_painted"),
        },
    };
    let tower = |x: f64, y: f64, aim: f64| DelayTowerSpec {
        cabinets: 8,
        cabinet: CabinetModel::default(),
        x,
        y,
        trim_height: 17.0,
        aim_deg: aim,
        splay: auto(),
        haas_ms: 10.0,
        gain_db: -1.5,
    };
    let rig = Rig {
        main: LineArraySpec {
            cabinets: 16,
            cabinet: CabinetModel::default(),
            x: 17.0,
            y: 23.5,
            trim_height: 22.0,
            toe_in_deg: 4.0,
            splay: auto(),
            hangs: 2,
            downfill: None,
        },
        side: Some(SideHangSpec {
            cabinets: 12,
            cabinet: CabinetModel::default(),
            x: 27.0,
            y: 25.0,
            trim_height: 20.0,
            outward_deg: 45.0,
            splay: auto(),
            gain_db: -2.0,
        }),
        delays: vec![tower(22.0, 92.0, 8.0), tower(50.0, 98.0, 40.0)],
        far_side: None,
        front_fills: None,
        flown_subs: None,
        subs: SubLayout::CardioidBroadside {
            y: 25.6,
            count: 16,
            span: 30.0,
            depth: 0.7,
            arc_deg: 0.0,
        },
        tuning: SystemTuning::default(),
    };
    (venue, rig)
}

fn outdoor() -> (Venue, Rig) {
    let venue = Venue {
        name: "outdoor".into(),
        width: 200.0,
        depth: 200.0,
        height: 16.0,
        stage_depth: 14.0,
        audience: AudienceArea {
            y: [17.0, 120.0],
            half_width: 45.0,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, 60.0, 1.6),
        diffusion: default_diffusion(),
        occupancy: 1.0,
        cuts: Vec::new(),
        surfaces: Surfaces {
            floor: SurfaceSpec::plain("grass").with_region(
                [-16.0, 16.0],
                [0.0, 14.0],
                "wood_stage",
            ),
            // Open sky everywhere except the stage roof.
            ceiling: SurfaceSpec::plain("open").with_region(
                [-16.0, 16.0],
                [0.0, 14.0],
                "membrane_roof",
            ),
            stage_wall: SurfaceSpec::plain("open").with_region(
                [-16.0, 16.0],
                [0.0, 16.0],
                "plywood",
            ),
            rear_wall: SurfaceSpec::plain("open"),
            house_left: SurfaceSpec::plain("open"),
            house_right: SurfaceSpec::plain("open"),
        },
    };
    let rig = Rig {
        main: LineArraySpec {
            cabinets: 16,
            cabinet: CabinetModel::default(),
            x: 13.5,
            y: 13.0,
            trim_height: 14.8,
            toe_in_deg: 4.0,
            splay: auto(),
            hangs: 2,
            downfill: None,
        },
        side: Some(SideHangSpec {
            cabinets: 10,
            cabinet: CabinetModel::default(),
            x: 18.5,
            y: 13.0,
            trim_height: 14.0,
            outward_deg: 40.0,
            splay: auto(),
            gain_db: -2.0,
        }),
        delays: vec![DelayTowerSpec {
            cabinets: 10,
            cabinet: CabinetModel::default(),
            x: 16.0,
            y: 72.0,
            trim_height: 12.0,
            aim_deg: 6.0,
            splay: auto(),
            haas_ms: 10.0,
            gain_db: -1.0,
        }],
        far_side: None,
        front_fills: None,
        flown_subs: None,
        subs: SubLayout::CardioidBroadside {
            y: 15.0,
            count: 16,
            span: 24.0,
            depth: 0.7,
            arc_deg: 0.0,
        },
        tuning: SystemTuning::default(),
    };
    (venue, rig)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_and_seats_are_valid() {
        for p in PRESETS {
            let mut s = preset(p).unwrap();
            s.validate().unwrap_or_else(|e| panic!("{p}: {e}"));
            assert!(description(p).is_some());
            for seat in SEATS {
                s.listener.position = seat_position(&s, seat).unwrap();
                s.validate().unwrap_or_else(|e| panic!("{p}/{seat}: {e}"));
            }
            // JSON round trip.
            let back = crate::scene::Scene::from_json(&s.to_json()).unwrap();
            assert_eq!(back, s);
        }
        assert!(preset("nope").is_none());
    }

    #[test]
    fn stands_seat_sits_on_the_rake() {
        for p in ["arena", "dome"] {
            let s = preset(p).unwrap();
            let room = Room::from_venue(&s.venue).unwrap();
            assert!(!room.is_box());
            let seat = seat_position(&s, "stands").unwrap();
            let fh = room.floor_height(seat.x, seat.y);
            assert!(
                fh > 3.0,
                "{p}: seat should be well up the stand ({fh:.1} m)"
            );
            assert!((seat.z - fh - s.venue.audience.ear_height).abs() < 1e-9);
        }
        // Rectangular presets stay rectangular.
        for p in ["club", "hall", "outdoor"] {
            let s = preset(p).unwrap();
            assert!(Room::from_venue(&s.venue).unwrap().is_box());
        }
    }
}
