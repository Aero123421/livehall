//! Loudspeaker configurations: cabinet models, hang layouts, fills,
//! subwoofer arrays, array processing and rig templates.

use livehall_acoustics::cabinet::{self, CabinetModel};
use livehall_acoustics::geometry::Room;
use livehall_acoustics::math::Complex64;
use livehall_acoustics::presets::preset;
use livehall_acoustics::processing::ArrayProcessing;
use livehall_acoustics::rig::{
    pressure_with, resolve_rig, subs_pressure, ArrayKind, DownfillSpec, FlownSubSpec,
    FrontFillSpec, ResolvedRig, SideHangSpec, Splay, SubLayout,
};
use livehall_acoustics::rigs::{RigLibrary, RigPack};
use livehall_acoustics::rng::Rng;
use livehall_acoustics::{Quality, Scene, Simulator, Vec3, VenueLibrary, VenuePack};

const FS: f64 = 48000.0;

fn resolved(s: &Scene) -> ResolvedRig {
    let room = Room::from_venue(&s.venue).expect("room");
    resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).expect("rig")
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

fn named(id: &str) -> CabinetModel {
    cabinet::named(id).expect("catalogue")
}

/// Level of the subwoofers 2 km away in the horizontal direction `deg`
/// (0 = towards the audience), dB re the level straight ahead.
fn sub_polar(rig: &ResolvedRig, f: f64, deg: f64) -> f64 {
    let centre = rig.subs.iter().fold(Vec3::ZERO, |a, u| a + u.pos) / rig.subs.len() as f64;
    let at = |deg: f64| {
        let a = deg.to_radians();
        let p = centre + Vec3::new(a.sin(), a.cos(), 0.0) * 2000.0;
        subs_pressure(&rig.subs, p, f, 343.0).norm()
    };
    db(at(deg) / at(0.0))
}

/// Third-octave band level of the whole system (mono programme) at `p`, dB.
fn system_level(rig: &ResolvedRig, s: &Scene, p: Vec3, f0: f64) -> f64 {
    let c = s.atmosphere.speed_of_sound();
    let n = 9;
    let e: f64 = (0..n)
        .map(|i| {
            let f = f0 * 2f64.powf((i as f64 / (n - 1) as f64 - 0.5) / 3.0);
            rig.tops_pressure(p, f, FS, c, &s.atmosphere).norm_sqr()
        })
        .sum();
    10.0 * (e / n as f64).log10()
}

fn energy(h: &[f32]) -> f64 {
    h.iter().map(|v| (*v as f64).powi(2)).sum()
}

fn front_fills() -> FrontFillSpec {
    FrontFillSpec {
        count: 6,
        cabinet: named("fill-8"),
        y: 16.2,
        span: 20.0,
        height: 1.3,
        tilt_deg: 0.0,
        gain_db: 0.0,
        stereo: false,
    }
}

// ---------------------------------------------------------------------------
// compatibility
// ---------------------------------------------------------------------------

#[test]
fn scenes_written_by_0_3_0_load_unchanged() {
    // Written by `livehall scene` of version 0.3.0.
    for (json, id, seat) in [
        (include_str!("data/scene-0.3.0-arena.json"), "arena", "foh"),
        (
            include_str!("data/scene-0.3.0-stadium.json"),
            "stadium",
            "back",
        ),
    ] {
        let old = Scene::from_json(json).expect("a 0.3.0 scene loads");
        // The stadium is the venue it was. The arena was rebuilt for 0.5
        // (materials only); the scene of 0.3.0 is the arena of the pack
        // that keeps the old one. One thing differs in both: the sub
        // level of the rig, +4 dB in the scenes, which say so, and +7 dB
        // in every built-in rig since 0.5.1.
        let mut now = if id == "arena" {
            VenuePack::from_json(include_str!("../../../examples/venues-0.4/arena-v04.json"))
                .unwrap()
                .scene()
                .unwrap()
        } else {
            VenueLibrary::builtin().scene(id).unwrap()
        };
        now.listener.position = livehall_acoustics::presets::seat_position(&now, seat).unwrap();
        assert_eq!(old.rig.tuning.sub_level_db, 4.0, "{id}");
        assert_eq!(now.rig.tuning.sub_level_db, 7.0, "{id}");
        assert_ne!(old, now, "{id}");
        now.rig.tuning.sub_level_db = 4.0;
        assert_eq!(old, now, "{id}");
        // The new parts of a rig are absent, the new cabinet fields at their
        // old behaviour.
        assert_eq!(old.rig.main.hangs, 2);
        assert!(old.rig.main.downfill.is_none() && old.rig.front_fills.is_none());
        assert!(old.rig.far_side.is_none() && old.rig.flown_subs.is_none());
        assert!(old.rig.tuning.processing.is_none());
        assert_eq!(old.rig.main.cabinet.lf_cardioid, 0.25);
        assert_eq!(old.rig.main.cabinet.lf_corner_hz, 0.0);
    }
}

#[test]
fn a_rig_without_the_new_parts_serialises_as_before() {
    // No new key appears in a rig that does not use the new parts, apart
    // from the cabinet model and the target curve, which have defaults.
    let s = preset("hall").unwrap();
    let json = serde_json::to_value(&s.rig).unwrap();
    let rig = json.as_object().unwrap();
    for key in ["far_side", "front_fills", "flown_subs"] {
        assert!(!rig.contains_key(key), "{key}");
    }
    let main = rig["main"].as_object().unwrap();
    assert!(!main.contains_key("hangs") && !main.contains_key("downfill"));
    assert!(!rig["tuning"]
        .as_object()
        .unwrap()
        .contains_key("processing"));
}

// ---------------------------------------------------------------------------
// hang layouts
// ---------------------------------------------------------------------------

#[test]
fn a_centre_cluster_plays_the_mono_sum() {
    let mut s = preset("hall").unwrap();
    s.rig.main.hangs = 1;
    let r = resolved(&s);
    let mains: Vec<_> = r
        .arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::Main)
        .collect();
    assert_eq!(mains.len(), 1);
    assert_eq!(mains[0].label, "main C");
    assert_eq!(mains[0].mix, [0.5, 0.5]);
    assert_eq!(mains[0].feed_label(), "mono");
    assert!(mains[0].elements.iter().all(|e| e.pos.x == 0.0));
}

#[test]
fn a_frontal_system_spreads_the_hangs_and_pans_the_programme() {
    let mut s = preset("arena").unwrap();
    s.rig.main.hangs = 5;
    s.rig.main.toe_in_deg = 0.0;
    s.rig.main.cabinets = 8;
    let r = resolved(&s);
    let mains: Vec<_> = r
        .arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::Main)
        .collect();
    assert_eq!(mains.len(), 5);
    let x: Vec<f64> = mains.iter().map(|a| a.elements[0].pos.x).collect();
    assert_eq!(x, vec![-13.0, -6.5, 0.0, 6.5, 13.0]);
    // Outer hangs play one channel only, the centre both alike, and the
    // hangs mirror each other.
    assert_eq!(mains[0].mix[1], 0.0);
    assert_eq!(mains[4].mix[0], 0.0);
    assert_eq!(mains[2].mix[0], mains[2].mix[1]);
    assert_eq!(mains[1].mix, [mains[3].mix[1], mains[3].mix[0]]);
    assert_eq!(mains[2].feed_label(), "mono");
    assert_eq!(mains[1].feed_label(), "pan");
    // The side hangs are untouched.
    assert_eq!(
        r.arrays
            .iter()
            .filter(|a| a.kind == ArrayKind::Side)
            .count(),
        2
    );

    // Heard from the mixing position: the left channel arrives more from
    // the left, the right channel mirrors it, and the image is narrower
    // than with a left/right pair (the centre hang plays both channels).
    s.quality = Quality::Draft;
    let mut sim = Simulator::new(FS);
    let ild = |sim: &mut Simulator, scene: &Scene| {
        let ir = sim.simulate(scene).unwrap();
        let l = 10.0 * (energy(&ir.h[0][0]) / energy(&ir.h[0][1])).log10();
        let r = 10.0 * (energy(&ir.h[1][1]) / energy(&ir.h[1][0])).log10();
        (l, r)
    };
    let (l5, r5) = ild(&mut sim, &s);
    let mut pair = s.clone();
    pair.rig.main.hangs = 2;
    let (l2, _) = ild(&mut sim, &pair);
    assert!(l5 > 0.3, "left channel towards the left ear: {l5:.2} dB");
    assert!(
        (l5 - r5).abs() < 0.5,
        "mirror symmetry: {l5:.2} vs {r5:.2} dB"
    );
    assert!(l5 < l2 - 0.3, "narrower image: {l5:.2} vs {l2:.2} dB");
}

#[test]
fn a_mixed_hang_respects_the_rigging_of_each_cabinet() {
    let mut s = preset("arena").unwrap();
    s.rig.main.cabinet = named("large-line");
    s.rig.main.cabinets = 9;
    s.rig.main.downfill = Some(DownfillSpec {
        cabinets: 3,
        cabinet: named("large-line-wide"),
    });
    let r = resolved(&s);
    let hang = &r.arrays[0];
    assert_eq!(hang.cabinets, 12);
    assert_eq!(hang.elements.len(), 12);
    assert_eq!(hang.splays_deg.len(), 11);
    // Large-format cabinets open by at most 5°, the wide ones below by 10°.
    for (i, a) in hang.splays_deg.iter().enumerate() {
        let limit = if i < 8 { 5.0 } else { 10.0 };
        assert!(*a <= limit + 1e-9, "joint {i}: {a}°");
    }
    assert!(hang.splays_deg[8..].iter().any(|a| *a > 5.0));
    // The wide cabinets are wide: 60° off the hang's axis the bottom
    // cabinet has fallen by 6 dB (120°), a cabinet further up by far more (90°).
    let fall = |i: usize| {
        let e = &hang.elements[i];
        let dir = (e.fwd * 0.5 + e.right * 0.75f64.sqrt()).normalized();
        db(e.directivity(dir, 8000.0, 343.0) / e.directivity(e.fwd, 8000.0, 343.0))
    };
    assert!((fall(11) + 6.02).abs() < 0.1, "{}", fall(11));
    assert!(fall(0) < -9.0, "{}", fall(0));

    // The number of cabinets of a hang is limited in total.
    let mut bad = s.clone();
    bad.rig.main.cabinets = 30;
    assert!(bad.validate().is_err());
}

#[test]
fn constant_curvature_cabinets_hang_at_their_fixed_angle() {
    let mut s = preset("hall").unwrap();
    s.rig.main.cabinet = named("curved-15");
    s.rig.main.cabinets = 4;
    s.rig.main.trim_height = 9.0;
    let r = resolved(&s);
    let hang = &r.arrays[0];
    assert_eq!(hang.cabinets, 4);
    assert!(hang.splays_deg.iter().all(|a| (a - 15.0).abs() < 1e-9));
    // Each cabinet is an arc of five flat segments of 3°.
    assert_eq!(hang.elements.len(), 20);
    let tilt = |i: usize| hang.elements[i].fwd.z.asin().to_degrees();
    assert!((tilt(0) - tilt(1) - 3.0).abs() < 1e-6);
    assert!((tilt(0) - tilt(19) - 57.0).abs() < 1e-6);
    // Together the segments of a cabinet are as loud as one element.
    let sum: f64 = hang.elements[..5].iter().map(|e| e.gain).sum();
    assert!((sum - 1.0).abs() < 1e-12);
}

#[test]
fn an_asymmetric_waveguide_is_wide_on_the_outside_of_each_hang() {
    let mut s = preset("hall").unwrap();
    s.rig.main.cabinet = named("medium-line-asym");
    s.rig.main.toe_in_deg = 0.0;
    let r = resolved(&s);
    let level = |a: usize, deg: f64| {
        let e = &r.arrays[a].elements[0];
        let x = deg.to_radians();
        let dir = e.fwd * x.cos() + e.right * x.sin();
        db(e.directivity(dir, 8000.0, 343.0) / e.directivity(e.fwd, 8000.0, 343.0))
    };
    // Left hang (array 0): outside is house left (−x); right hang mirrors.
    assert!((level(0, -55.0) + 6.02).abs() < 0.1);
    assert!((level(0, 35.0) + 6.02).abs() < 0.1);
    assert!((level(1, 55.0) + 6.02).abs() < 0.1);
    assert!((level(1, -35.0) + 6.02).abs() < 0.1);
}

#[test]
fn hangs_for_the_seats_beside_the_stage() {
    let mut s = preset("arena").unwrap();
    s.rig.far_side = Some(SideHangSpec {
        cabinets: 8,
        cabinet: named("medium-line"),
        x: 19.0,
        y: 11.0,
        trim_height: 15.0,
        outward_deg: 110.0,
        splay: Splay::auto(),
        gain_db: -3.0,
    });
    let r = resolved(&s);
    let far: Vec<_> = r
        .arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::FarSide)
        .collect();
    assert_eq!(far.len(), 2);
    assert_eq!(far[0].label, "270 L");
    // Aimed outwards and back towards the stage wall.
    assert!(far[0].elements[0].fwd.x < -0.8 && far[0].elements[0].fwd.y < 0.0);
    assert!(far[1].elements[0].fwd.x > 0.8);
    // A seat in the stands beside the stage gets much more sound.
    let seat = Vec3::new(-30.0, 8.0, 8.0);
    let with = system_level(&r, &s, seat, 2000.0);
    let without = system_level(&resolved(&preset("arena").unwrap()), &s, seat, 2000.0);
    assert!(with > without + 6.0, "{with:.1} vs {without:.1} dB");
    // Beyond 150° the angle is refused.
    s.rig.far_side.as_mut().unwrap().outward_deg = 170.0;
    assert!(s.validate().is_err());
}

// ---------------------------------------------------------------------------
// fills
// ---------------------------------------------------------------------------

#[test]
fn front_fills_are_aligned_and_fill_the_first_rows() {
    let mut s = preset("arena").unwrap();
    s.rig.front_fills = Some(front_fills());
    let r = resolved(&s);
    let fills: Vec<_> = r
        .arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::FrontFill)
        .collect();
    assert_eq!(fills.len(), 1);
    assert_eq!(fills[0].mix, [0.5, 0.5]);
    assert_eq!(fills[0].elements.len(), 6);
    // The fills wait for the main hangs, which are much further away.
    assert!(
        (20.0..80.0).contains(&fills[0].delay_ms),
        "{} ms",
        fills[0].delay_ms
    );
    // Level of the fills alone and of the rest of the system at a point.
    let c = s.atmosphere.speed_of_sound();
    let part = |p: Vec3, fills: bool| {
        let n = 9;
        let e: f64 = (0..n)
            .map(|i| {
                let f = 4000.0 * 2f64.powf((i as f64 / (n - 1) as f64 - 0.5) / 3.0);
                let g = r.eq_gains(f);
                r.arrays
                    .iter()
                    .filter(|a| (a.kind == ArrayKind::FrontFill) == fills)
                    .fold(Complex64::new(0.0, 0.0), |acc, a| {
                        acc + pressure_with(&a.elements, p, f, c, Some(&s.atmosphere), &g)
                            * (a.mix[0] + a.mix[1])
                    })
                    .norm_sqr()
            })
            .sum();
        10.0 * (e / n as f64).log10()
    };
    // First row: the fills carry the sound; a few rows back the hangs have
    // taken over; at the mixing position the fills no longer matter.
    let first_row = Vec3::new(2.0, 18.5, 1.6);
    assert!(
        part(first_row, true) > part(first_row, false) + 6.0,
        "first row: fills {:.1} dB, hangs {:.1} dB",
        part(first_row, true),
        part(first_row, false)
    );
    let row_8 = Vec3::new(0.0, 24.0, 1.6);
    assert!(part(row_8, true) < part(row_8, false) - 3.0);
    let foh = s.venue.foh;
    assert!(part(foh, true) < part(foh, false) - 12.0);
    // With fills the hangs need not bend down to the first rows.
    let plain = resolved(&preset("arena").unwrap());
    let bend = |r: &ResolvedRig| r.arrays[0].splays_deg.iter().sum::<f64>();
    assert!(bend(&r) < bend(&plain) - 5.0);
    // The cabinet's own low corner is part of its EQ curve: an 8 in
    // cabinet has little to give at 80 Hz.
    let e = &fills[0].elements[0];
    let band = r.eq_centers.iter().position(|f| *f >= 80.0).unwrap();
    let own = r.eqs[e.eq][band] - fills[0].eq_db[band];
    let expected = db(named("fill-8").band_magnitude(r.eq_centers[band]));
    assert!((own - expected).abs() < 0.3, "{own:.2} vs {expected:.2} dB");

    // Stereo fills: two halves, left and right.
    s.rig.front_fills.as_mut().unwrap().stereo = true;
    let r = resolved(&s);
    let fills: Vec<_> = r
        .arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::FrontFill)
        .collect();
    assert_eq!(fills.len(), 2);
    assert_eq!((fills[0].mix, fills[1].mix), ([1.0, 0.0], [0.0, 1.0]));
    assert!(fills[0].elements.iter().all(|e| e.pos.x < 0.0));
    s.rig.front_fills.as_mut().unwrap().count = 5;
    assert!(s.validate().is_err(), "stereo fills need an even count");
}

#[test]
fn side_hangs_of_other_cabinets_are_matched_to_the_main_hangs() {
    let s = preset("arena").unwrap();
    let r = resolved(&s);
    let side = r.arrays.iter().find(|a| a.kind == ArrayKind::Side).unwrap();
    // Same cabinets: the side hangs share the system EQ, as before.
    assert_eq!(side.eq_db, r.arrays[0].eq_db);

    let mut other = s.clone();
    other.rig.side.as_mut().unwrap().cabinet = named("compact-line");
    let r = resolved(&other);
    let side = r.arrays.iter().find(|a| a.kind == ArrayKind::Side).unwrap();
    let main = &r.arrays[0];
    assert_ne!(side.eq_db, main.eq_db);
    // The correction is a matter of a few dB, not a second system EQ.
    let worst = side
        .eq_db
        .iter()
        .zip(&main.eq_db)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!((0.3..=9.5).contains(&worst), "{worst:.1} dB");
}

// ---------------------------------------------------------------------------
// subwoofers
// ---------------------------------------------------------------------------

#[test]
fn end_fire_rows_radiate_forwards() {
    let mut s = preset("arena").unwrap();
    let rows = |x: f64, rows: usize| SubLayout::EndFire {
        x,
        y: 16.6,
        per_side: 2,
        spacing: 1.2,
        rows,
        depth: 1.3,
    };
    s.rig.subs = rows(11.0, 3);
    assert_eq!(s.rig.subs.units(), 12);
    let r = resolved(&s);
    assert_eq!(r.subs.len(), 12);
    // Behind the array the level is far lower over the whole sub range.
    for f in [45.0, 63.0, 80.0] {
        let rear = sub_polar(&r, f, 180.0);
        assert!(rear < -8.0, "{f} Hz: {rear:.1} dB");
    }
    // One group on the centre line if x = 0.
    s.rig.subs = rows(0.0, 3);
    assert_eq!(s.rig.subs.units(), 6);
    assert_eq!(resolved(&s).subs.len(), 6);
    // A single unit is not a row.
    s.rig.subs = rows(0.0, 1);
    assert!(s.validate().is_err());
}

#[test]
fn an_arc_delay_widens_the_sub_line() {
    let mut s = preset("arena").unwrap();
    let mut at_40 = Vec::new();
    for arc in [0.0, 90.0] {
        s.rig.subs = SubLayout::CardioidBroadside {
            y: 16.6,
            count: 12,
            span: 22.0,
            depth: 0.7,
            arc_deg: arc,
        };
        at_40.push(sub_polar(&resolved(&s), 63.0, 40.0));
    }
    assert!(at_40[0] < -15.0, "straight: {:.1} dB", at_40[0]);
    assert!(at_40[1] > -6.0, "arc: {:.1} dB", at_40[1]);
    // The arc is an option of the line: without it the JSON is as before.
    s.rig.subs = SubLayout::Broadside {
        y: 16.6,
        count: 12,
        span: 22.0,
        arc_deg: 0.0,
    };
    assert!(!serde_json::to_string(&s.rig.subs)
        .unwrap()
        .contains("arc_deg"));
}

#[test]
fn flown_subs_join_the_ground_subs() {
    let mut s = preset("arena").unwrap();
    let ground = resolved(&s).subs.len();
    s.rig.flown_subs = Some(FlownSubSpec {
        per_side: 6,
        x: 13.0,
        y: 12.8,
        trim_height: 16.5,
        unit_height: 0.55,
        cardioid: true,
        depth: 0.9,
        gain_db: 0.0,
    });
    assert_eq!(s.rig.sub_cabinets(), 24 + 12);
    let r = resolved(&s);
    // Six cardioid units (two sources each) per side.
    assert_eq!(r.subs.len(), ground + 24);
    let flown: Vec<_> = r.subs.iter().filter(|u| u.pos.z > 5.0).collect();
    assert_eq!(flown.len(), 24);
    assert!(flown.iter().all(|u| u.pos.z < 16.5 && u.pos.z > 13.0));
    // One of the two systems waits for the other.
    assert!(r.flown_sub_delay_ms.abs() > 1.0);
    // On the centre line there is one line only.
    s.rig.flown_subs.as_mut().unwrap().x = 0.0;
    assert_eq!(s.rig.sub_cabinets(), 24 + 6);
    // A line that does not fit under the roof is refused with a reason.
    s.rig.flown_subs.as_mut().unwrap().trim_height = 3.0;
    let room = Room::from_venue(&s.venue).unwrap();
    let e = resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).unwrap_err();
    assert!(e.0.contains("flown subs reach the floor"), "{}", e.0);
}

// ---------------------------------------------------------------------------
// tuning
// ---------------------------------------------------------------------------

#[test]
fn array_processing_evens_out_the_level_from_front_to_back() {
    let base = preset("arena").unwrap();
    let mut s = base.clone();
    s.rig.tuning.processing = Some(ArrayProcessing::default());
    let (plain, processed) = (resolved(&base), resolved(&s));
    assert!(plain.arrays.iter().all(|a| a.circuits_db.is_empty()));
    let hang = &processed.arrays[0];
    // Fourteen cabinets in circuits of two.
    assert_eq!(hang.circuits_db.len(), 7);
    // The circuits that throw furthest are turned up, the lowest ones down.
    assert!(
        hang.circuits_db[0] > hang.circuits_db[6] + 3.0,
        "{:?}",
        hang.circuits_db
    );
    // Level of the left hang along its axis, last row re first row.
    let c = s.atmosphere.speed_of_sound();
    let level = |r: &ResolvedRig, y: f64, f0: f64| {
        let n = 9;
        let e: f64 = (0..n)
            .map(|i| {
                let f = f0 * 2f64.powf((i as f64 / (n - 1) as f64 - 0.5) / 3.0);
                pressure_with(
                    &r.arrays[0].elements,
                    Vec3::new(-13.0, y, 1.6),
                    f,
                    c,
                    Some(&s.atmosphere),
                    &r.eq_gains(f),
                )
                .norm_sqr()
            })
            .sum();
        10.0 * (e / n as f64).log10()
    };
    for f in [4000.0, 8000.0] {
        let drop_plain = level(&plain, 22.0, f) - level(&plain, 84.0, f);
        let drop_processed = level(&processed, 22.0, f) - level(&processed, 84.0, f);
        assert!(
            drop_processed < drop_plain - 2.0,
            "{f} Hz: {drop_processed:.1} dB with, {drop_plain:.1} dB without"
        );
    }
    // Below 200 Hz the processing leaves the array alone.
    let band = processed
        .eq_centers
        .iter()
        .position(|f| *f >= 125.0)
        .unwrap();
    for e in &hang.elements {
        assert!((processed.eqs[e.eq][band] - hang.eq_db[band]).abs() < 1e-9);
    }
    // Without air compensation the far circuits get less treble.
    let mut dry = s.clone();
    dry.rig.tuning.processing.as_mut().unwrap().air_compensation = false;
    let natural = resolved(&dry);
    let top = |r: &ResolvedRig| {
        let e = &r.arrays[0].elements[0];
        let b = r.eq_centers.iter().position(|f| *f >= 8000.0).unwrap();
        r.eqs[e.eq][b] - r.arrays[0].eq_db[b]
    };
    assert!(top(&natural) < top(&processed) - 0.5);
    // Settings out of range are refused.
    dry.rig
        .tuning
        .processing
        .as_mut()
        .unwrap()
        .cabinets_per_circuit = 0;
    assert!(dry.validate().is_err());
}

#[test]
fn the_target_curve_shapes_the_system_eq() {
    let base = preset("hall").unwrap();
    let mut flat = base.clone();
    flat.rig.tuning.hf_slope_db_oct = 0.0;
    let (a, b) = (resolved(&base), resolved(&flat));
    let band = a.eq_centers.iter().position(|f| *f >= 8000.0).unwrap();
    // Two octaves above the knee the default curve is 2 dB down.
    let diff = b.arrays[0].eq_db[band] - a.arrays[0].eq_db[band];
    assert!((1.4..=2.4).contains(&diff), "{diff:.2} dB");
    flat.rig.tuning.hf_knee_hz = 100.0;
    assert!(flat.validate().is_err());
}

// ---------------------------------------------------------------------------
// rig templates
// ---------------------------------------------------------------------------

#[test]
fn every_built_in_rig_fits_every_built_in_venue() {
    let venues = VenueLibrary::builtin();
    let rigs = RigLibrary::builtin();
    assert_eq!(rigs.packs().len(), 18);
    for id in venues.ids() {
        let scene = venues.scene(id).unwrap();
        for pack in rigs.packs() {
            let mut s = scene.clone();
            let notes = pack
                .apply(&mut s)
                .unwrap_or_else(|e| panic!("{} in {id}: {}", pack.id, e.0));
            // The designed rig is an ordinary rig: it validates, resolves
            // and survives a JSON round trip.
            let _ = resolved(&s);
            assert_eq!(Scene::from_json(&s.to_json()).unwrap(), s);
            // Every hang stays within reasonable bounds.
            let m = &s.rig.main;
            assert!(
                m.cabinets >= 1 && m.trim_height > 2.0,
                "{} in {id}",
                pack.id
            );
            assert!(m.trim_height <= s.venue.height, "{} in {id}", pack.id);
            for n in &notes {
                assert!(n.len() > 10);
            }
        }
    }
}

#[test]
fn a_rig_is_fitted_to_the_venue() {
    let rigs = RigLibrary::builtin();
    let lib = VenueLibrary::builtin();
    let design = |rig: &str, venue: &str| {
        let s = lib.scene(venue).unwrap();
        rigs.get(rig)
            .unwrap()
            .rig
            .design(&s.venue, &s.atmosphere)
            .unwrap()
    };
    // The same template is a few cabinets in a club and a long hang in a stadium.
    let (club, arena, stadium) = (
        design("touring", "club"),
        design("touring", "arena"),
        design("touring", "stadium"),
    );
    assert!(club.rig.main.cabinets < arena.rig.main.cabinets);
    assert!(arena.rig.main.cabinets <= stadium.rig.main.cabinets);
    assert!(club.rig.main.trim_height < arena.rig.main.trim_height);
    assert!(club.rig.sub_cabinets() < arena.rig.sub_cabinets());
    assert!(club.rig.main.toe_in_deg > arena.rig.main.toe_in_deg);

    // The arena system in an arena: everything is there, nothing to note.
    let full = design("arena-270", "arena");
    assert!(full.notes.is_empty(), "{:?}", full.notes);
    let rig = &full.rig;
    assert!(rig.side.is_some() && rig.far_side.is_some());
    assert!(rig.front_fills.is_some() && rig.flown_subs.is_some());
    assert!(rig.main.downfill.is_some() && rig.tuning.processing.is_some());
    // … and in a club: no side seats, no seats beside the stage, and the
    // design says so.
    let small = design("arena-270", "club");
    assert!(small.rig.side.is_none() && small.rig.far_side.is_none());
    assert!(small
        .notes
        .iter()
        .any(|n| n.contains("side hangs left out")));
    assert!(small
        .notes
        .iter()
        .any(|n| n.contains("270° hangs left out")));
    // Under a 3.6 m ceiling nothing can be flown above heads for long.
    let low = design("frontal-5", "livehouse");
    assert!(low.rig.flown_subs.is_none());
    assert!(low.notes.iter().any(|n| n.contains("flown subs left out")));

    // Delay towers come with the depth of the audience.
    let arena = design("festival", "arena");
    assert!(arena.rig.delays.is_empty());
    assert!(arena.notes.iter().any(|n| n.contains("no delay towers")));
    let field = design("festival", "outdoor");
    assert!(!field.rig.delays.is_empty());
    assert!(design("festival", "stadium").rig.delays.len() > field.rig.delays.len());
}

#[test]
fn rig_packs_are_checked_strictly() {
    let good = RigLibrary::builtin()
        .get("touring-large")
        .unwrap()
        .to_json();
    let pack = RigPack::from_json(&good).unwrap();
    assert_eq!(pack.id, "touring-large");
    // Every built-in pack survives a round trip.
    for p in RigLibrary::builtin().packs() {
        assert_eq!(&RigPack::from_json(&p.to_json()).unwrap(), p);
    }
    let broken = |from: &str, to: &str| {
        assert!(good.contains(from), "{from}");
        RigPack::from_json(&good.replace(from, to)).unwrap_err().0
    };
    assert!(broken("\"livehall-rig\"", "\"livehall-venue\"").contains("format"));
    assert!(broken("\"version\": 1", "\"version\": 7").contains("version 7"));
    assert!(broken("\"touring-large\"", "\"touring large\"").contains("id must be"));
    // A misspelt key is an error, not a silently ignored setting.
    let e = broken("\"front_fills\"", "\"front_fils\"");
    assert!(
        e.contains("unknown key") && e.contains("rig.front_fils"),
        "{e}"
    );
    let e = broken("\"arc_deg\"", "\"arc_degrees\"");
    assert!(e.contains("rig.subs.arc_degrees"), "{e}");
    // Values out of range are refused.
    assert!(broken("\"arc_deg\": 60.0", "\"arc_deg\": 300.0").contains("arc"));
    // An unknown cabinet names the catalogue.
    let by_name = r#"{"format":"livehall-rig","version":1,"id":"x","title":"X",
        "rig":{"mains":{"cabinet":"no-such-box"},"subs":{"arrangement":"stacks"}}}"#;
    let e = RigPack::from_json(by_name).unwrap_err().0;
    assert!(
        e.contains("unknown cabinet 'no-such-box'") && e.contains("compact-line"),
        "{e}"
    );
    assert!(RigPack::from_json("not json")
        .unwrap_err()
        .0
        .contains("JSON"));
}

#[test]
fn a_directory_holds_rig_packs_and_venue_packs_side_by_side() {
    let dir = std::env::temp_dir().join(format!("livehall-rigs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mine = r#"{
      "format": "livehall-rig", "version": 1, "id": "my-rig", "title": "My rig",
      "rig": {
        "mains": {"cabinet": {"name": "compact-line", "coverage_deg": 90}, "cabinets": 6},
        "front_fills": {"spacing": 2.5},
        "subs": {"arrangement": "end_fire", "rows": 2}
      }
    }"#;
    std::fs::write(dir.join("my-rig.json"), mine).unwrap();
    let venue = VenueLibrary::builtin().get("church").unwrap().to_json();
    std::fs::write(dir.join("church-copy.json"), venue).unwrap();
    std::fs::write(dir.join("notes.txt"), "not a pack").unwrap();

    let mut rigs = RigLibrary::builtin();
    assert_eq!(rigs.load_dir(&dir).unwrap(), vec!["my-rig".to_string()]);
    let mut venues = VenueLibrary::new();
    assert_eq!(venues.load_dir(&dir).unwrap(), vec!["church".to_string()]);

    // The loaded rig, fitted to the loaded venue.
    let mut s = venues.scene("church").unwrap();
    rigs.get("my-rig").unwrap().apply(&mut s).unwrap();
    assert_eq!(s.rig.main.cabinets, 6);
    assert_eq!(s.rig.main.cabinet.coverage_deg, 90.0);
    assert_eq!(s.rig.main.cabinet.height, named("compact-line").height);
    assert!(matches!(s.rig.subs, SubLayout::EndFire { rows: 2, .. }));
    // A pack with the same id replaces the earlier one.
    let n = rigs.packs().len();
    rigs.add_json(&mine.replace("My rig", "My other rig"))
        .unwrap();
    assert_eq!(rigs.packs().len(), n);
    assert_eq!(rigs.get("my-rig").unwrap().title, "My other rig");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rigs_change_what_is_heard() {
    // The same hall through three systems, heard in the first rows and in
    // the last ones.
    let rigs = RigLibrary::builtin();
    let mut sim = Simulator::new(FS);
    let mut front_to_back = Vec::new();
    for id in ["constant-curvature", "touring", "frontal-5"] {
        let mut s = preset("hall").unwrap();
        s.quality = Quality::Draft;
        rigs.get(id).unwrap().apply(&mut s).unwrap();
        let mut level = Vec::new();
        for seat in ["front", "back"] {
            s.listener.position = livehall_acoustics::presets::seat_position(&s, seat).unwrap();
            let ir = sim.simulate(&s).unwrap();
            assert_eq!(
                ir.info.arrays.iter().filter(|a| a.kind == "main").count(),
                s.rig.main.hangs
            );
            assert_eq!(ir.info.subwoofers, s.rig.sub_cabinets());
            assert!(ir.info.arrays.iter().any(|a| a.label == "front fills"));
            let mut total = 0.0;
            for row in &ir.h {
                for h in row {
                    assert!(h.iter().all(|v| v.is_finite()));
                    total += energy(h);
                }
            }
            level.push(10.0 * total.log10());
        }
        front_to_back.push(level[0] - level[1]);
    }
    // Every system is louder at the front, but the short arc of a few
    // constant-curvature cabinets loses much more level over the depth of
    // the hall than a line array whose angles follow the throw distance.
    assert!(
        front_to_back.iter().all(|d| (0.0..12.0).contains(d)),
        "{front_to_back:?}"
    );
    assert!(
        front_to_back[0] > front_to_back[1] + 2.0,
        "{front_to_back:?}"
    );
}

#[test]
fn random_rigs_never_panic() {
    let venues = VenueLibrary::builtin();
    let rigs = RigLibrary::builtin();
    let ids = venues.ids();
    let mut r = Rng::new(404);
    let mut sim = Simulator::new(44100.0);
    let (mut ok, mut rejected) = (0, 0);
    for _ in 0..30 {
        let mut s = venues
            .scene(ids[(r.uniform() * ids.len() as f64) as usize % ids.len()])
            .unwrap();
        s.quality = Quality::Draft;
        let pack = &rigs.packs()[(r.uniform() * 12.0) as usize % 12];
        if pack.apply(&mut s).is_err() {
            rejected += 1;
            continue;
        }
        // Then push the rig around, possibly out of the room.
        let stage = s.venue.stage_depth;
        let rig = &mut s.rig;
        rig.main.hangs = 1 + (r.uniform() * 7.0) as usize;
        rig.main.cabinets = 1 + (r.uniform() * 14.0) as usize;
        rig.main.trim_height *= 0.6 + 0.6 * r.uniform();
        rig.main.x *= 0.5 + r.uniform();
        if r.uniform() < 0.4 {
            let models = ["large-line-wide", "curved-20", "point-12"];
            rig.main.downfill = Some(DownfillSpec {
                cabinets: 1 + (r.uniform() * 4.0) as usize,
                cabinet: named(models[(r.uniform() * 3.0) as usize % 3]),
            });
        }
        if r.uniform() < 0.4 {
            rig.front_fills = Some(FrontFillSpec {
                count: 1 + (r.uniform() * 9.0) as usize,
                span: 30.0 * r.uniform(),
                y: stage * (0.5 + r.uniform()),
                height: 0.3 + 3.0 * r.uniform(),
                tilt_deg: 40.0 * (r.uniform() - 0.5),
                stereo: r.uniform() < 0.3,
                ..front_fills()
            });
        }
        if r.uniform() < 0.4 {
            rig.flown_subs = Some(FlownSubSpec {
                per_side: 1 + (r.uniform() * 9.0) as usize,
                x: if r.uniform() < 0.3 { 0.0 } else { rig.main.x },
                y: rig.main.y - 3.0 * r.uniform(),
                trim_height: rig.main.trim_height * (0.5 + r.uniform()),
                unit_height: 0.55,
                cardioid: r.uniform() < 0.5,
                depth: 0.9,
                gain_db: 6.0 * (r.uniform() - 0.5),
            });
        }
        if r.uniform() < 0.3 {
            rig.subs = SubLayout::EndFire {
                x: if r.uniform() < 0.3 { 0.0 } else { rig.main.x },
                y: stage + 0.6,
                per_side: 1 + (r.uniform() * 3.0) as usize,
                spacing: 1.5 * r.uniform(),
                rows: 2 + (r.uniform() * 4.0) as usize,
                depth: 0.5 + 2.0 * r.uniform(),
            };
        }
        if r.uniform() < 0.5 {
            rig.tuning.processing = Some(ArrayProcessing {
                cabinets_per_circuit: 1 + (r.uniform() * 4.0) as usize,
                level_drop_db: 6.0 * r.uniform(),
                air_compensation: r.uniform() < 0.5,
                ..ArrayProcessing::default()
            });
        }
        match sim.simulate(&s) {
            Ok(ir) => {
                ok += 1;
                for row in &ir.h {
                    for h in row {
                        assert!(h.iter().all(|v| v.is_finite()), "{}", s.rig.summary());
                    }
                }
                assert!(energy(&ir.h[0][0]) > 0.0);
            }
            Err(e) => {
                rejected += 1;
                assert!(!e.0.is_empty());
            }
        }
    }
    // Both outcomes occur: the test exercises the simulation and the checks.
    assert!(ok >= 5, "only {ok} of 30 scenes were valid");
    assert!(rejected >= 3, "only {rejected} of 30 scenes were rejected");
}

#[test]
fn default_values_may_be_written_out_in_packs() {
    // A rig pack that spells out every default.
    let pack = r#"{
      "format": "livehall-rig", "version": 1, "id": "explicit", "title": "Explicit",
      "description": "",
      "rig": {
        "mains": {"cabinet": "medium-line", "cabinets": 0, "hangs": 2, "size": 1.0,
                  "downfill": null},
        "side": null,
        "front_fills": {"cabinet": "fill-8", "spacing": 3.5, "gain_db": 0, "stereo": false},
        "subs": {"arrangement": "broadside", "cardioid": false, "positions": 0,
                 "arc_deg": 0, "rows": 0},
        "flown_subs": {"per_side": 0, "cardioid": false, "centre": false, "gain_db": 0},
        "tuning": {"processing": null}
      }
    }"#;
    let explicit = RigPack::from_json(pack).unwrap();
    assert_eq!(explicit.rig.mains.hangs, 2);
    // … while a misspelt key next to them is still caught.
    let e = RigPack::from_json(&pack.replace("\"centre\"", "\"center\""))
        .unwrap_err()
        .0;
    assert!(e.contains("rig.flown_subs.center"), "{e}");

    // A venue pack whose rig uses the new parts, with defaults written out
    // and cabinets given by name.
    let theater = VenueLibrary::builtin().get("theater").unwrap().to_json();
    let mut value: serde_json::Value = serde_json::from_str(&theater).unwrap();
    let rig = &mut value["rig"];
    rig["main"]["hangs"] = 2.into();
    rig["main"]["cabinet"] = "compact-line".into();
    rig["main"]["downfill"] = serde_json::json!({"cabinets": 2, "cabinet": "medium-line"});
    rig["front_fills"] = serde_json::json!({
        "count": 4, "y": 8.3, "span": 12.0, "height": 1.2, "stereo": false
    });
    rig["subs"] = serde_json::json!({
        "layout": "broadside", "y": 8.8, "count": 6, "span": 10.0, "arc_deg": 0
    });
    rig["tuning"]["processing"] = serde_json::json!({"cabinets_per_circuit": 2});
    let pack = VenuePack::from_json(&value.to_string()).unwrap();
    let scene = pack.scene().unwrap();
    assert_eq!(scene.rig.main.cabinet, named("compact-line"));
    assert_eq!(
        scene.rig.front_fills.as_ref().unwrap().cabinet,
        named("fill-8")
    );
    let r = resolved(&scene);
    assert!(r.arrays.iter().any(|a| a.kind == ArrayKind::FrontFill));
    assert!(!r.arrays[0].circuits_db.is_empty());
    // A wrong key inside the new parts is caught in venue packs too.
    value["rig"]["front_fills"]["hight"] = 1.2.into();
    let e = VenuePack::from_json(&value.to_string()).unwrap_err().0;
    assert!(e.contains("rig.front_fills.hight"), "{e}");
}

#[test]
fn designs_cope_with_rooms_of_any_proportion() {
    // Every built-in rig in stretched and squeezed versions of the venues:
    // a design either succeeds with a rig that can be placed and tuned, or
    // fails with a reason. Most succeed.
    let venues = VenueLibrary::builtin();
    let rigs = RigLibrary::builtin();
    let mut r = Rng::new(77);
    let (mut ok, mut failed) = (0, 0);
    for id in ["club", "hall", "livehouse", "church", "outdoor"] {
        for _ in 0..6 {
            let mut s = venues.scene(id).unwrap();
            let v = &mut s.venue;
            let (kx, ky, kz) = (
                0.45 + 1.1 * r.uniform(),
                0.6 + 0.9 * r.uniform(),
                0.6 + 0.8 * r.uniform(),
            );
            v.width *= kx;
            v.audience.half_width = (v.audience.half_width * kx).min(v.width / 2.0 - 0.3);
            v.depth *= ky;
            v.audience.y[1] = (v.audience.y[1] * ky).min(v.depth - 0.5);
            v.foh.x = 0.0;
            v.foh.y = 0.5 * (v.audience.y[0] + v.audience.y[1]);
            v.height *= kz;
            v.foh.z = v.audience.ear_height;
            s.listener.position = v.foh;
            if s.validate().is_err() {
                continue;
            }
            for pack in rigs.packs() {
                let mut fitted = s.clone();
                match pack.apply(&mut fitted) {
                    Ok(_) => {
                        ok += 1;
                        let _ = resolved(&fitted);
                    }
                    Err(e) => {
                        failed += 1;
                        assert!(!e.0.is_empty());
                    }
                }
            }
        }
    }
    assert!(ok + failed >= 100, "{ok} + {failed}");
    assert!(
        ok as f64 >= 0.9 * (ok + failed) as f64,
        "{ok} designs succeeded, {failed} failed"
    );
}
