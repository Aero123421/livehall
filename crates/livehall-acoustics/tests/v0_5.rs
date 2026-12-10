//! What version 0.5 added: the occupancy of a venue, materials with an
//! empty counterpart, the rebuilt and the new venues against the surveys
//! they were designed to, the tuning that measures the rendered room.

use livehall_acoustics::geometry::{MaterialSpec, Room};
use livehall_acoustics::material::Material;
use livehall_acoustics::metrics;
use livehall_acoustics::simulate::{rendered_sub_level_db, tuned_rig};
use livehall_acoustics::{Quality, ReceiverKind, Scene, Simulator, VenueLibrary, VenuePack};

const FS: f64 = 48000.0;

fn scene(id: &str) -> Scene {
    VenueLibrary::builtin().scene(id).unwrap()
}

/// T30 per octave band (63 Hz … 8 kHz) at the venue's mixing position.
fn t30(s: &Scene) -> Vec<f64> {
    let mut s = s.clone();
    s.listener.receiver = ReceiverKind::Omni;
    s.listener.position = s.venue.foh;
    let ir = Simulator::new(FS).simulate(&s).unwrap();
    let to64 = |v: &Vec<f32>| v.iter().map(|x| *x as f64).collect::<Vec<f64>>();
    let (l, r) = (to64(&ir.h[0][0]), to64(&ir.h[1][0]));
    metrics::analyze_multi(&[&l, &r], FS)
        .iter()
        .filter(|b| (60.0..9000.0).contains(&b.center_hz))
        .map(|b| b.t30.expect("a decay of 35 dB"))
        .collect()
}

// ---------------------------------------------------------------------------
// occupancy
// ---------------------------------------------------------------------------

#[test]
fn an_empty_venue_is_the_venue_without_its_people() {
    let full = scene("club");
    assert_eq!(full.venue.occupancy, 1.0);
    // Written out, a full house is not mentioned (files of 0.4 and files
    // of 0.5 are the same for it), and a file without the key is full.
    let json = full.to_json();
    assert!(!json.contains("occupancy"));
    assert_eq!(Scene::from_json(&json).unwrap(), full);

    let mut empty = full.clone();
    empty.venue.occupancy = 0.0;
    assert!(empty.to_json().contains("\"occupancy\": 0.0"));
    assert_eq!(Scene::from_json(&empty.to_json()).unwrap(), empty);

    // A standing crowd leaves the floor it stood on: the empty club is the
    // club with that region taken out.
    let mut bare = full.clone();
    bare.venue
        .surfaces
        .floor
        .regions
        .retain(|r| r.material != MaterialSpec::named("crowd_standing"));
    assert_eq!(bare.venue.surfaces.floor.regions.len(), 1);
    let (a, b) = (
        Room::from_venue(&empty.venue).unwrap(),
        Room::from_venue(&bare.venue).unwrap(),
    );
    for f in [63.0, 500.0, 4000.0] {
        assert!((a.mean_absorption(f) - b.mean_absorption(f)).abs() < 1e-12);
    }
    // Half a house lies half way, in absorption area.
    let mut half = full.clone();
    half.venue.occupancy = 0.5;
    let (lo, mid, hi) = (
        a.mean_absorption(1000.0),
        Room::from_venue(&half.venue)
            .unwrap()
            .mean_absorption(1000.0),
        Room::from_venue(&full.venue)
            .unwrap()
            .mean_absorption(1000.0),
    );
    assert!(hi > lo + 0.05, "{lo} {hi}");
    assert!((mid - 0.5 * (lo + hi)).abs() < 1e-12);
    // Out of range is refused.
    for bad in [-0.1, 1.5, f64::NAN] {
        let mut s = full.clone();
        s.venue.occupancy = bad;
        assert!(s.validate().is_err(), "{bad}");
    }
}

#[test]
fn seats_stay_when_the_audience_leaves() {
    // Upholstered seats absorb nearly as much empty as occupied; a standing
    // crowd leaves concrete. The arena has both.
    let full = scene("arena");
    let mut empty = full.clone();
    empty.venue.occupancy = 0.0;
    let (f, e) = (
        Room::from_venue(&full.venue).unwrap(),
        Room::from_venue(&empty.venue).unwrap(),
    );
    let drop = |hz: f64| 1.0 - e.mean_absorption(hz) / f.mean_absorption(hz);
    // Some absorption goes with the people, most of it stays with the seats.
    assert!((0.05..0.5).contains(&drop(1000.0)), "{}", drop(1000.0));
    // In the bass people hardly count.
    assert!(drop(63.0) < 0.5 * drop(1000.0));
    // The library pairs: every material that stands for people has an empty
    // counterpart that absorbs no more than it does.
    use livehall_acoustics::material::{emptied, Emptied};
    for (occupied, empty) in [
        ("audience_seated", "seats_empty"),
        ("audience_upholstered", "seats_empty_upholstered"),
        ("audience_hard_seats", "seats_empty_plastic"),
    ] {
        assert_eq!(emptied(occupied), Some(Emptied::Material(empty)));
        let (o, e) = (
            Material::named(occupied).unwrap(),
            Material::named(empty).unwrap(),
        );
        for b in 0..8 {
            assert!(e.absorption[b] <= o.absorption[b], "{occupied} band {b}");
        }
    }
    assert_eq!(emptied("crowd_standing"), Some(Emptied::Bare));
    assert_eq!(emptied("audience_standing"), Some(Emptied::Bare));
    assert_eq!(emptied("plasterboard"), None);
}

#[test]
fn a_pack_can_say_what_its_own_audience_leaves_behind() {
    let club = VenueLibrary::builtin().get("club").unwrap().to_json();
    let make_with = |empty: Option<serde_json::Value>,
                     chairs_empty: Option<&str>|
     -> Result<VenuePack, String> {
        let mut pack: serde_json::Value = serde_json::from_str(&club).unwrap();
        pack["id"] = "own-crowd".into();
        pack["materials"] = serde_json::json!({
            "my_crowd": {
                "absorption": [0.1, 0.2, 0.4, 0.8, 0.9, 0.9, 0.9, 0.9],
                "scattering": [0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5]
            },
            "my_chairs": {
                "absorption": [0.02, 0.05, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1],
                "scattering": [0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5]
            }
        });
        if let Some(empty) = empty {
            pack["materials"]["my_crowd"]["empty"] = empty;
        }
        if let Some(empty) = chairs_empty {
            pack["materials"]["my_chairs"]["empty"] = empty.into();
        }
        pack["venue"]["surfaces"]["floor"]["regions"][1]["material"] = "my_crowd".into();
        VenuePack::from_json(&pack.to_string()).map_err(|e| e.to_string())
    };
    let make = |empty: serde_json::Value| make_with(Some(empty), None);
    let absorption = |pack: &VenuePack, occupancy: f64| {
        let mut s = pack.scene().unwrap();
        s.venue.occupancy = occupancy;
        Room::from_venue(&s.venue).unwrap().mean_absorption(1000.0)
    };
    // Another material of the pack, a built-in material, or the floor.
    let chairs = make("my_chairs".into()).unwrap();
    let seats = make("seats_empty".into()).unwrap();
    let bare = make("bare".into()).unwrap();
    for pack in [&chairs, &seats, &bare] {
        assert!(absorption(pack, 0.0) < absorption(pack, 1.0));
        // The pack survives being written and read again, the counterpart
        // with it.
        let again = VenuePack::from_json(&pack.to_json()).unwrap();
        assert_eq!(again.venue, pack.venue);
        assert_eq!(absorption(&again, 0.0), absorption(pack, 0.0));
    }
    // Cloth seats absorb more than bare chairs, and those more than a floor.
    assert!(absorption(&seats, 0.0) > absorption(&chairs, 0.0));
    assert!(absorption(&chairs, 0.0) > absorption(&bare, 0.0));
    // Full, the three are the same room.
    assert_eq!(absorption(&seats, 1.0), absorption(&bare, 1.0));
    // What is not a material is refused, and so is a chain.
    let err = make("unobtainium".into()).unwrap_err();
    assert!(err.contains("my_crowd") && err.contains("empty"), "{err}");
    assert!(make_with(Some("my_chairs".into()), Some("bare")).is_err());
    // Without the key a material of a pack stays what it is, whoever is in.
    let plain = make_with(None, None).unwrap();
    assert_eq!(absorption(&plain, 0.0), absorption(&plain, 1.0));
    assert_eq!(absorption(&plain, 1.0), absorption(&bare, 1.0));
}

#[test]
fn a_pack_may_use_the_name_of_a_built_in_material() {
    // The library grows. A pack written for an older version that calls its
    // own material by a name the library has since taken must load, and
    // must sound as its author wrote it.
    assert!(Material::named("carpet").is_some());
    let club = VenueLibrary::builtin().get("club").unwrap().to_json();
    let mut pack: serde_json::Value = serde_json::from_str(&club).unwrap();
    pack["id"] = "old-pack".into();
    pack["materials"] = serde_json::json!({
        "carpet": {
            "absorption": [0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5],
            "scattering": [0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1]
        }
    });
    pack["venue"]["surfaces"]["floor"]["material"] = "carpet".into();
    let pack = VenuePack::from_json(&pack.to_string()).unwrap();
    match &pack.venue.surfaces.floor.material {
        MaterialSpec::Custom(m) => assert_eq!(m.absorption, [0.5; 8]),
        other => panic!("{other:?}"),
    }
}

// ---------------------------------------------------------------------------
// venues
// ---------------------------------------------------------------------------

#[test]
fn the_venues_of_0_4_are_kept_as_packs() {
    for (file, id, crowd) in [
        (
            include_str!("../../../examples/venues-0.4/club-v04.json"),
            "club",
            "audience_standing",
        ),
        (
            include_str!("../../../examples/venues-0.4/livehouse-v04.json"),
            "livehouse",
            "audience_standing",
        ),
        (
            include_str!("../../../examples/venues-0.4/hall-v04.json"),
            "hall",
            "audience_standing",
        ),
        (
            include_str!("../../../examples/venues-0.4/arena-v04.json"),
            "arena",
            "audience_standing",
        ),
    ] {
        let old = VenuePack::from_json(file).unwrap();
        assert_eq!(old.id, format!("{id}-v04"));
        let now = VenueLibrary::builtin().get(id).unwrap().clone();
        // The same room and the same PA; only what the surfaces are made
        // of has changed.
        assert_eq!(
            (old.venue.width, old.venue.depth, old.venue.height),
            (now.venue.width, now.venue.depth, now.venue.height)
        );
        assert_eq!(old.venue.audience, now.venue.audience);
        assert_eq!(old.venue.foh, now.venue.foh);
        assert_eq!(old.venue.cuts.len(), now.venue.cuts.len());
        assert_eq!(old.rig, now.rig, "{id}");
        assert_ne!(old.venue.surfaces, now.venue.surfaces, "{id}");
        assert!(file.contains(crowd));
        // They simulate.
        let mut s = old.scene().unwrap();
        s.quality = Quality::Draft;
        assert!(Simulator::new(FS).simulate(&s).is_ok());
    }
}

#[test]
fn the_rebuilt_venues_lie_inside_what_was_measured_in_real_ones() {
    // Empty, as venues are measured. Reverberation time at 63 and 125 Hz
    // against that of the mid bands, for which two surveys give ranges
    // (docs/VENUES.md): 20 Danish rock venues, bass ratio
    // T(63, 125 Hz) / T(0.5 – 2 kHz), as the caption of that table defines
    // it, from 0.7 to 2.0 (median 1.1); 20 European arenas,
    // T(125 Hz) / T(500 Hz, 1 kHz) from 0.91 to 1.73, T(63 Hz) against the
    // same from 0.74 to 3.03, and T(125 Hz – 2 kHz) from 1.17 s to 4.98 s.
    // The venues of 0.4 fail this test: the arena by a wide margin
    // (2.8 where the largest measured value is 1.73).
    let empty = |id: &str| {
        let mut s = scene(id);
        s.venue.occupancy = 0.0;
        // Geometric acoustics throughout: the comparison is about the
        // rooms, and one seed of the wave-based band moves T30 at 63 Hz
        // by a tenth.
        s.wave_bass = false;
        t30(&s)
    };
    for id in ["club", "livehouse", "hall"] {
        let t = empty(id);
        let bass_ratio = (t[0] + t[1]) / 2.0 / ((t[3] + t[4] + t[5]) / 3.0);
        assert!(
            (0.7..=1.6).contains(&bass_ratio),
            "{id}: bass ratio {bass_ratio:.2} ({t:.2?})"
        );
    }
    let t = empty("arena");
    let mid = (t[3] + t[4]) / 2.0;
    let (br63, br125) = (t[0] / mid, t[1] / mid);
    let t_125_2k = t[1..6].iter().sum::<f64>() / 5.0;
    assert!(
        (0.91..=1.73).contains(&br125),
        "arena: {br125:.2} ({t:.2?})"
    );
    assert!((0.74..=3.03).contains(&br63), "arena: {br63:.2}");
    assert!((1.17..=4.98).contains(&t_125_2k), "arena: {t_125_2k:.2} s");
    // The tent against the one tent in the same survey (1.80 s, 0.82 and
    // 1.07): a room that lets the bass out.
    let t = empty("tent");
    let mid = (t[3] + t[4]) / 2.0;
    assert!(
        t[0] / mid < 1.0 && (0.85..=1.25).contains(&(t[1] / mid)),
        "{t:.2?}"
    );
}

#[test]
fn people_shorten_the_mids_more_than_the_bass() {
    // What the surveys say about every hall for amplified music: flat when
    // empty, bass-heavy when full.
    for id in ["club", "hall", "arena", "gym", "warehouse"] {
        let mut s = scene(id);
        s.wave_bass = false;
        let full = t30(&s);
        s.venue.occupancy = 0.0;
        let empty = t30(&s);
        let shorter = |b: usize| 1.0 - full[b] / empty[b];
        assert!(shorter(4) > 0.15, "{id}: 1 kHz {:.2}", shorter(4));
        assert!(
            shorter(4) > shorter(0) + 0.1,
            "{id}: 63 Hz {:.2}, 1 kHz {:.2}",
            shorter(0),
            shorter(4)
        );
    }
}

// ---------------------------------------------------------------------------
// tuning
// ---------------------------------------------------------------------------

#[test]
fn the_subwoofers_are_as_loud_as_the_tuning_says_in_the_room_that_is_rendered() {
    // Whatever the room and the rig: measured in the rendering, the level
    // of the subwoofers is the one that was asked for.
    for (venue, rig, level) in [
        ("arena", None, 4.0),
        ("dome", None, 4.0),
        ("gym", None, 4.0),
        ("hall", Some("touring-endfire"), 0.0),
        ("expo", Some("arena-delays"), 7.5),
        ("livehouse", None, 4.0),
    ] {
        let mut s = scene(venue);
        if let Some(rig) = rig {
            let pack = livehall_acoustics::rigs::RigLibrary::builtin()
                .get(rig)
                .unwrap()
                .clone();
            pack.apply(&mut s).unwrap();
        }
        s.rig.tuning.sub_level_db = level;
        // Four renderings: the reverberation of one is noise, and in the
        // bass of a reverberant room that alone is good for ±0.7 dB.
        let got = rendered_sub_level_db(&s, FS, 4).unwrap();
        assert!(
            (got - level).abs() < 1.0,
            "{venue} + {rig:?}: {got:+.2} dB instead of {level:+.1}"
        );
    }
}

#[test]
fn the_trim_belongs_to_the_rig_not_to_the_rendering() {
    let s = scene("arena");
    let rig = tuned_rig(&s, FS).unwrap();
    // The measurement moved the level from where the design had put it …
    assert!(rig.sub_trim_db.abs() > 0.05 && rig.sub_trim_db.abs() < 12.0);
    let designed = {
        let room = Room::from_venue(&s.venue).unwrap();
        livehall_acoustics::rig::resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).unwrap()
    };
    assert_eq!(designed.sub_trim_db, 0.0);
    assert!((rig.sub_gain_db - designed.sub_gain_db - rig.sub_trim_db).abs() < 1e-9);
    for (a, b) in rig.subs.iter().zip(&designed.subs) {
        let step = 20.0 * (a.gain / b.gain).abs().log10();
        assert!((step - rig.sub_trim_db).abs() < 1e-9);
    }
    // … and is the same whatever the seed of the scene, the seat, the
    // receiver or the mix: none of them retunes the system.
    let mut other = s.clone();
    other.seed = 99;
    other.listener.position = livehall_acoustics::presets::seat_position(&s, "back").unwrap();
    other.listener.receiver = ReceiverKind::Omni;
    other.mix.late_db = -6.0;
    assert_eq!(tuned_rig(&other, FS).unwrap().sub_gain_db, rig.sub_gain_db);
    // What it does depend on is the room: with the audience gone the
    // reverberation is louder, and the system is tuned again.
    let mut empty = s.clone();
    empty.venue.occupancy = 0.0;
    assert_ne!(tuned_rig(&empty, FS).unwrap().sub_gain_db, rig.sub_gain_db);
    // A step of the target is a step of the result.
    let mut louder = s.clone();
    louder.rig.tuning.sub_level_db += 3.0;
    let up = tuned_rig(&louder, FS).unwrap().sub_gain_db - rig.sub_gain_db;
    assert!((up - 3.0).abs() < 0.3, "{up:.2} dB");
}

#[test]
fn a_rig_is_placed_and_checked_without_measuring_the_room() {
    // Validating a scene and fitting a rig must not trace the room: only
    // the tuning needs it. The quick way places every hang exactly where
    // the full one does …
    use livehall_acoustics::rig::{place_rig, resolve_rig};
    for id in ["club", "arena", "expo", "church"] {
        let s = scene(id);
        let room = Room::from_venue(&s.venue).unwrap();
        let quick = place_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).unwrap();
        let full = resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).unwrap();
        assert_eq!(quick.arrays.len(), full.arrays.len(), "{id}");
        for (a, b) in quick.arrays.iter().zip(&full.arrays) {
            assert_eq!(a.label, b.label);
            assert_eq!(a.top_tilt_deg, b.top_tilt_deg, "{id} {}", a.label);
            assert_eq!(a.splays_deg, b.splays_deg, "{id} {}", a.label);
            assert_eq!(a.elements.len(), b.elements.len());
            for (e, f) in a.elements.iter().zip(&b.elements) {
                assert_eq!((e.pos, e.fwd), (f.pos, f.fwd), "{id} {}", a.label);
            }
        }
        assert_eq!(quick.subs.len(), full.subs.len());
        for (u, v) in quick.subs.iter().zip(&full.subs) {
            assert_eq!(u.pos, v.pos, "{id}");
        }
        // … and the room is what the two differ by: the level of the
        // subwoofers of a system measured in the open is another one.
        assert_ne!(quick.sub_gain_db, full.sub_gain_db, "{id}");
    }
    // What the full way rejects, the quick way rejects with the same words.
    let mut s = scene("hall");
    s.rig.main.trim_height = 40.0;
    let room = Room::from_venue(&s.venue).unwrap();
    let quick = place_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).unwrap_err();
    let full = resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).unwrap_err();
    assert_eq!(quick.0, full.0);
    assert!(quick.0.contains("outside the room"), "{}", quick.0);
    assert!(livehall_acoustics::simulate::preflight(&s, FS).is_err());
    // Every venue that ships passes the check a host runs before it
    // accepts a scene.
    let library = VenueLibrary::builtin();
    for id in library.ids() {
        livehall_acoustics::simulate::preflight(&library.scene(id).unwrap(), FS)
            .unwrap_or_else(|e| panic!("{id}: {}", e.0));
    }
}
