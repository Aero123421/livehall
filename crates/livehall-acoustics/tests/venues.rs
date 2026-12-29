//! Venues as data: venue packs and the venue library.

use livehall_acoustics::presets::{seat_position, SEATS};
use livehall_acoustics::{Quality, ReceiverKind, Simulator, VenueLibrary, VenuePack};

/// A small valid pack with one material of its own.
fn sample(id: &str) -> serde_json::Value {
    let club = VenueLibrary::builtin().get("club").unwrap().to_json();
    let mut pack: serde_json::Value = serde_json::from_str(&club).unwrap();
    pack["id"] = id.into();
    pack["title"] = "A club with a carpet".into();
    pack["materials"] = serde_json::json!({
        "carpet": {
            "absorption": [0.02, 0.04, 0.08, 0.2, 0.35, 0.4, 0.4, 0.4],
            "scattering": [0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1],
            "description": "Needle-felt carpet on concrete"
        }
    });
    pack["venue"]["surfaces"]["floor"]["material"] = "carpet".into();
    pack
}

#[test]
fn every_built_in_venue_simulates_at_every_seat() {
    let lib = VenueLibrary::builtin();
    assert_eq!(
        lib.ids(),
        [
            "club",
            "hall",
            "arena",
            "dome",
            "outdoor",
            "livehouse",
            "theater",
            "church",
            "stadium",
            "jazz-club",
            "gym",
            "concert-hall",
            "warehouse",
            "octagon",
            "expo",
            "tent",
            "amphitheatre",
            "cinema"
        ]
    );
    // The venues that exist only as data (the five in code are covered by
    // the other test suites).
    for id in lib.ids().into_iter().skip(5) {
        let pack = lib.get(id).unwrap();
        assert!(!pack.title.is_empty() && !pack.description.is_empty());
        let mut scene = lib.scene(id).unwrap();
        scene.quality = Quality::Draft;
        scene.listener.receiver = ReceiverKind::Omni;
        let mut sim = Simulator::new(48000.0);
        for seat in SEATS {
            scene.listener.position = seat_position(&scene, seat).unwrap();
            let ir = sim
                .simulate(&scene)
                .unwrap_or_else(|e| panic!("{id} at {seat}: {e}"));
            assert!(ir.h[0][0].iter().all(|v| v.is_finite()));
            assert!(
                ir.h[0][0].iter().any(|v| *v != 0.0),
                "{id} at {seat} is silent"
            );
        }
    }
    // Each has the character it was made for.
    assert!(lib
        .get("livehouse")
        .unwrap()
        .materials
        .contains_key("vinyl_on_concrete"));
    assert_eq!(lib.get("church").unwrap().venue.cuts.len(), 2);
    assert_eq!(lib.get("stadium").unwrap().rig.delays.len(), 2);
}

#[test]
fn cinema_has_a_wide_screen_and_extended_bass() {
    let scene = VenueLibrary::builtin().scene("cinema").unwrap();
    let main = &scene.rig.main;
    assert_eq!(main.hangs, 3);
    assert_eq!(main.cabinets, 1);
    assert_eq!(main.cabinet.kind, livehall_acoustics::CabinetKind::Point);
    assert!(2.0 * main.x >= 18.0);
    assert_eq!(scene.rig.subs.units(), 8);
    assert_eq!(scene.rig.tuning.sub_low_cut_hz, 20.0);
    let target = scene.rig.tuning.sub_level_db;
    assert_eq!(target, 9.0);
    // The short 40–63 Hz measurement window is sensitive to the random
    // reverberation. Average 16 seeds to check the calibrated level at FOH.
    let bass = livehall_acoustics::simulate::rendered_sub_level_db(&scene, 48000.0, 16).unwrap();
    assert!((bass - target).abs() < 1.0, "cinema: {bass:+.2} dB");
}

#[test]
fn packs_bring_their_own_materials() {
    let pack = VenuePack::from_json(&sample("carpet_club").to_string()).unwrap();
    assert_eq!(pack.id, "carpet_club");
    // The floor now carries the pack's coefficients.
    use livehall_acoustics::geometry::MaterialSpec;
    match &pack.venue.surfaces.floor.material {
        MaterialSpec::Custom(m) => assert_eq!(m.absorption[4], 0.35),
        other => panic!("the custom material was not filled in: {other:?}"),
    }
    let json = pack.to_json();
    // Written and read again, the pack is the same venue.
    let again = VenuePack::from_json(&json).unwrap();
    assert_eq!(again.venue, pack.venue);
    assert_eq!(again.rig, pack.rig);
    // The scene built from it differs from the stock club only in that floor.
    let scene = pack.scene().unwrap();
    let stock = VenueLibrary::builtin().scene("club").unwrap();
    assert_ne!(scene.venue, stock.venue);
}

#[test]
fn broken_packs_are_refused_with_a_reason() {
    let expect = |edit: &dyn Fn(&mut serde_json::Value), needle: &str| {
        let mut pack = sample("broken");
        edit(&mut pack);
        let err = VenuePack::from_json(&pack.to_string())
            .expect_err(needle)
            .to_string();
        assert!(err.contains(needle), "expected '{needle}' in: {err}");
    };
    expect(&|p| p["format"] = "something".into(), "format");
    expect(&|p| p["version"] = 99.into(), "version 99");
    expect(&|p| p["id"] = "Has Spaces".into(), "id");
    expect(&|p| p["title"] = "".into(), "title");
    expect(
        &|p| p["venue"]["surfaces"]["floor"]["material"] = "unobtainium".into(),
        "unobtainium",
    );
    expect(
        &|p| p["materials"]["carpet"]["absorption"][0] = 1.5.into(),
        "carpet",
    );
    // Misspelt fields are not silently ignored (a church without its roof
    // would still "work").
    expect(
        &|p| {
            let cuts = p["venue"].as_object_mut().unwrap().remove("cuts");
            p["venue"]["cutz"] = cuts.unwrap_or(serde_json::json!([{"point": [0, 0, 0]}]));
        },
        "venue.cutz",
    );
    expect(
        &|p| p["rig"]["main"]["trim_hight"] = 5.0.into(),
        "rig.main.trim_hight",
    );
    expect(
        &|p| p["atmosfere"] = serde_json::json!({"temperature_c": 5.0}),
        "atmosfere",
    );
    // The layout rules of docs/VENUES.md are enforced.
    expect(
        &|p| p["venue"]["audience"]["half_width"] = 500.0.into(),
        "wider than the room",
    );
    expect(
        &|p| p["venue"]["foh"] = serde_json::json!([0.0, 2.0, 1.6]),
        "in front of the PA",
    );
    expect(
        &|p| p["venue"]["audience"]["y"] = serde_json::json!([1.0, 20.0]),
        "stage edge",
    );
    expect(
        &|p| {
            p["venue"]["cuts"] = serde_json::json!([{
                "name": "rake", "point": [0.0, 12.0, 0.0], "normal": [0.0, -2.0, 10.0],
                "material": "audience_seated"
            }]);
        },
        "flat floor",
    );
    // A line array hung outside the room: found when loading, not when playing.
    expect(&|p| p["rig"]["main"]["trim_height"] = 40.0.into(), "broken");
    expect(&|p| p["venue"]["width"] = (-3.0).into(), "broken");
    assert!(VenuePack::from_json("not json").is_err());
}

#[test]
fn a_directory_of_packs_extends_the_library() {
    let dir = std::env::temp_dir().join(format!("livehall-venues-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a_first.json"), sample("first").to_string()).unwrap();
    // Same id as a built-in venue: replaces it.
    std::fs::write(dir.join("b_club.json"), sample("club").to_string()).unwrap();
    std::fs::write(dir.join("notes.txt"), "not a pack").unwrap();
    let mut lib = VenueLibrary::builtin();
    let n = lib.ids().len();
    assert_eq!(lib.load_dir(&dir).unwrap(), ["first", "club"]);
    assert_eq!(lib.ids().len(), n + 1);
    assert_eq!(lib.get("club").unwrap().title, "A club with a carpet");
    assert!(lib.scene("first").is_some());
    // A broken file stops the loading and is named.
    std::fs::write(dir.join("c_bad.json"), "{}").unwrap();
    let err = VenueLibrary::builtin()
        .load_dir(&dir)
        .unwrap_err()
        .to_string();
    assert!(err.contains("c_bad.json"), "{err}");
    assert!(VenueLibrary::new().load_dir(&dir.join("missing")).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
