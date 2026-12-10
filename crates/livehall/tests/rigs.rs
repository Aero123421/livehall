//! Switching the PA rig of a running engine, and states of earlier versions.

use livehall::acoustics::geometry::CutSpec;
use livehall::acoustics::rig::SubLayout;
use livehall::acoustics::Quality;
use livehall::{
    create, create_with, presets, EngineConfig, ParamId, RigLibrary, RigPack, Scene, Settings,
    Vec3, VenueLibrary, STATE_VERSION,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

const FS: f64 = 48000.0;

fn hall() -> Scene {
    let mut s = presets::preset("hall").unwrap();
    s.quality = Quality::Draft;
    s
}

fn noise(n: usize, seed: u64) -> Vec<f32> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((x >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.25
        })
        .collect()
}

#[test]
fn the_rig_is_switched_like_any_other_part_of_the_scene() {
    let rigs = RigLibrary::builtin();
    let (ctl, mut proc) = create(hall(), EngineConfig::new(FS)).unwrap();
    ctl.set_offline(true);
    assert!(ctl.wait_simulated(Duration::from_secs(60)));
    let own = ctl.scene();
    let generation = ctl.meters().generation;
    let x = noise(48000, 1);
    let render = |proc: &mut livehall::Processor| {
        proc.reset();
        let (mut l, mut r) = (vec![0.0f32; x.len()], vec![0.0f32; x.len()]);
        for (i, o) in x.chunks(256).zip(l.chunks_mut(256).zip(r.chunks_mut(256))) {
            proc.process(i, i, o.0, o.1);
        }
        l
    };
    let before = render(&mut proc);

    // Another PA in the same hall.
    let notes = ctl.set_rig(rigs.get("touring-large").unwrap()).unwrap();
    assert!(notes.iter().any(|n| n.contains("side hangs left out")));
    let scene = ctl.scene();
    assert_ne!(scene.rig, own.rig);
    assert_eq!(scene.venue, own.venue);
    assert_eq!(scene.listener, own.listener);
    assert_eq!(scene.rig.main.cabinet.name, "large-line");
    assert!(scene.rig.front_fills.is_some() && scene.rig.tuning.processing.is_some());
    let info = ctl.info().unwrap();
    assert!(info.arrays.iter().any(|a| a.label == "front fills"));
    assert!(info.arrays[0].circuits_db.len() >= 2);
    let after = render(&mut proc);
    assert!(ctl.meters().generation > generation);
    assert!(after.iter().all(|v| v.is_finite()));
    assert!(before.iter().zip(&after).any(|(a, b)| (a - b).abs() > 1e-4));

    // The state carries the rig as it was placed: it restores without the
    // rig library, and into an identical scene.
    let state = ctl.state_json();
    let restored = Settings::from_state_json(&state).unwrap();
    assert_eq!(restored.scene(), &scene);
    let (other, _proc) = create_with(restored, EngineConfig::new(FS)).unwrap();
    assert_eq!(other.scene(), scene);

    // A pack that cannot be read is no pack: nothing to set.
    let json = rigs.get("touring").unwrap().to_json().replace(
        "\"arrangement\": \"broadside\"",
        "\"arrangement\": \"sideways\"",
    );
    assert!(RigPack::from_json(&json).is_err());
    assert_eq!(ctl.scene(), scene);

    // A venue brings its own rig back.
    ctl.set_scene(hall()).unwrap();
    assert_eq!(ctl.scene().rig, own.rig);
}

#[test]
fn settings_take_a_rig_without_an_engine() {
    let rigs = RigLibrary::builtin();
    let mut settings = Settings::new(VenueLibrary::builtin().scene("arena").unwrap()).unwrap();
    settings.set_param(ParamId::ListenerY, 0.4).unwrap();
    let seat = settings.scene().listener.position;
    let notes = settings.set_rig(rigs.get("arena-270").unwrap()).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    let rig = &settings.scene().rig;
    assert!(rig.far_side.is_some() && rig.flown_subs.is_some());
    // The listener stays where the parameters put it.
    assert_eq!(settings.scene().listener.position, seat);
    assert_eq!(settings.param(ParamId::ListenerY), 0.4);
    // Parameters of the tuning keep working on the new rig.
    settings.set_param(ParamId::SubTuning, 6.0).unwrap();
    assert_eq!(settings.scene().rig.tuning.sub_level_db, 6.0);
    // Every built-in rig can be set, in every built-in venue.
    for venue in VenueLibrary::builtin().ids() {
        let mut s = Settings::new(VenueLibrary::builtin().scene(venue).unwrap()).unwrap();
        for pack in rigs.packs() {
            s.set_rig(pack)
                .unwrap_or_else(|e| panic!("{} in {venue}: {e}", pack.id));
        }
    }
}

#[test]
fn a_state_written_by_0_3_0_restores_completely() {
    // Written by `Settings::state_json` of version 0.3.0: the dome with the
    // output gain at −3 dB, the listener at the back of the floor, turned by
    // 20°, and the subwoofer bus at −2 dB.
    let json = include_str!("data/state-0.3.0-dome.json");
    assert!(json.contains("\"written_by\": \"0.3.0\""));
    let settings = Settings::from_state_json(json).unwrap();
    assert_eq!(settings.param(ParamId::OutputGain), -3.0);
    assert_eq!(settings.param(ParamId::ListenerY), 1.0);
    assert_eq!(settings.param(ParamId::Yaw), 20.0);
    assert_eq!(settings.param(ParamId::SubsLevel), -2.0);
    // The scene is the dome of today with those parameters applied, and
    // with the one thing the state carries that has changed since: the
    // sub level of the tuning, +4 dB when it was written and +7 dB in the
    // rigs of 0.5.1. A saved state keeps the level it was saved with.
    let mut now = Settings::new(VenueLibrary::builtin().scene("dome").unwrap()).unwrap();
    now.set_param(ParamId::OutputGain, -3.0).unwrap();
    now.set_param(ParamId::ListenerY, 1.0).unwrap();
    now.set_param(ParamId::Yaw, 20.0).unwrap();
    now.set_param(ParamId::SubsLevel, -2.0).unwrap();
    assert_eq!(settings.param(ParamId::SubTuning), 4.0);
    assert_eq!(now.param(ParamId::SubTuning), 7.0);
    assert_ne!(settings.scene(), now.scene());
    now.set_param(ParamId::SubTuning, 4.0).unwrap();
    assert_eq!(settings.scene(), now.scene());
    // Written again it loads again, into the same settings.
    let again = Settings::from_state_json(&settings.state_json()).unwrap();
    assert_eq!(again.scene(), settings.scene());
    assert_eq!(again.param(ParamId::ListenerY), 1.0);
}

#[test]
fn a_rig_that_does_not_fit_leaves_everything_as_it_was() {
    // An arena whose floor rises towards the stage right in front of it:
    // there is no place for a sub line across the stage front. Its own
    // subs stand further out.
    let mut odd = presets::preset("arena").unwrap();
    odd.quality = Quality::Draft;
    odd.venue.cuts.push(CutSpec::new(
        "front wedge",
        Vec3::new(0.0, 17.0, 0.0),
        Vec3::new(0.0, 1.0, 1.0),
        "audience_seated",
    ));
    odd.rig.subs = SubLayout::Stacks {
        x: 10.0,
        y: 17.4,
        per_side: 4,
        spacing: 0.75,
    };
    let pack = RigLibrary::builtin().get("touring").unwrap().clone();
    // The design itself fails, with the reason …
    let e = pack
        .rig
        .design(&odd.venue, &odd.atmosphere)
        .expect_err("no room for the subs");
    assert!(
        e.0.contains("subwoofer") && e.0.contains("outside the room"),
        "{}",
        e.0
    );
    // … settings refuse it and stay as they are …
    let mut settings = Settings::new(odd.clone()).unwrap();
    settings.set_param(ParamId::SubTuning, 2.0).unwrap();
    let before = settings.clone();
    let e = settings.set_rig(&pack).unwrap_err();
    assert!(e.to_string().contains("outside the room"), "{e}");
    assert_eq!(settings, before);
    // … and so does a running engine: the same scene, the same state, and
    // no new simulation.
    let (ctl, _proc) = create_with(before.clone(), EngineConfig::new(FS)).unwrap();
    ctl.set_offline(true);
    assert!(ctl.wait_simulated(Duration::from_secs(120)));
    let (scene, state) = (ctl.scene(), ctl.state_json());
    assert!(ctl.set_rig(&pack).is_err());
    assert_eq!(ctl.scene(), scene);
    assert_eq!(ctl.state_json(), state);
    assert_eq!(ctl.param(ParamId::SubTuning), 2.0);
    assert!(ctl.last_error().is_none());
}

#[test]
fn a_rig_is_only_installed_in_the_venue_it_was_designed_for() {
    // One thread switches the venue back and forth, another picks a rig.
    // 0.4.0 designed the rig for the venue of the moment and installed it a
    // little later, whatever the venue was by then: the arena could end up
    // with the hangs of the hall.
    let venue = |name: &str| {
        let mut s = presets::preset(name).unwrap();
        s.quality = Quality::Draft;
        s
    };
    let pack = RigLibrary::builtin().get("touring").unwrap().clone();
    let (hall, arena) = (venue("hall"), venue("arena"));
    let design = |s: &Scene| pack.rig.design(&s.venue, &s.atmosphere).unwrap().rig;
    let (hall_fit, arena_fit) = (design(&hall), design(&arena));
    assert_ne!(hall_fit, arena_fit);
    let (ctl, _proc) = create(hall.clone(), EngineConfig::new(FS)).unwrap();
    let stop = AtomicBool::new(false);
    let (mismatches, sets) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|sc| {
        sc.spawn(|| {
            for i in 0..40 {
                let s = if i % 2 == 0 { &arena } else { &hall };
                ctl.set_scene(s.clone()).unwrap();
                std::thread::sleep(Duration::from_millis(9));
            }
            stop.store(true, Ordering::Release);
        });
        sc.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                if ctl.set_rig(&pack).is_ok() {
                    sets.fetch_add(1, Ordering::Relaxed);
                }
                let now = ctl.scene();
                let fits = if now.venue == hall.venue {
                    now.rig == hall.rig || now.rig == hall_fit
                } else {
                    now.rig == arena.rig || now.rig == arena_fit
                };
                if !fits {
                    mismatches.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    });
    assert!(
        sets.load(Ordering::Relaxed) >= 3,
        "the rig was hardly ever set"
    );
    assert_eq!(
        mismatches.load(Ordering::Relaxed),
        0,
        "a venue played through a rig designed for the other one"
    );
    // Left alone, the rig goes into the venue that is there.
    ctl.set_scene(arena.clone()).unwrap();
    ctl.set_rig(&pack).unwrap();
    assert_eq!(ctl.scene().rig, arena_fit);
}

#[test]
fn states_carry_a_version_that_older_releases_refuse() {
    // 0.3.0 reads format 1 and would take a frontal system of 0.4 for a
    // left/right pair; 0.4 reads format 2 and would take a half-empty venue
    // of 0.5 for a full one. With the next number each of them says
    // "written by a newer version" instead.
    assert_eq!(STATE_VERSION, 3);
    let mut scene = hall();
    scene.venue.occupancy = 0.5;
    let mut settings = Settings::new(scene).unwrap();
    settings
        .set_rig(RigLibrary::builtin().get("frontal-5").unwrap())
        .unwrap();
    let state = settings.state_json();
    let value: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert_eq!(value["version"], 3);
    assert_eq!(value["scene"]["rig"]["main"]["hangs"], 5);
    assert_eq!(value["scene"]["venue"]["occupancy"], 0.5);
    // What the two older formats hold is read as before.
    for older in [1, 2] {
        let old = state.replacen("\"version\": 3", &format!("\"version\": {older}"), 1);
        assert_ne!(old, state);
        let back = Settings::from_state_json(&old).unwrap();
        assert_eq!(back.scene().venue.occupancy, 0.5);
    }
    // This release refuses what is newer than itself in the same way.
    let newer = state.replacen("\"version\": 3", "\"version\": 4", 1);
    assert_ne!(newer, state);
    let e = Settings::from_state_json(&newer).unwrap_err();
    assert!(e.to_string().contains("newer version"), "{e}");
}
