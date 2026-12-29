//! Regression tests for the findings of the 0.4.0 review.
//!
//! Each test measures the property itself with code of its own (brute-force
//! searches, dense sampling, the simulated impulse responses) instead of
//! repeating the formulas of the tuning.

use livehall_acoustics::bands::BandSet;
use livehall_acoustics::cabinet::{self, CabinetModel};
use livehall_acoustics::geometry::{CutSpec, MaterialSpec, Room};
use livehall_acoustics::math::Complex64;
use livehall_acoustics::presets::preset;
use livehall_acoustics::processing::audience_points;
use livehall_acoustics::receiver::ReceiverKind;
use livehall_acoustics::rig::{
    pressure_with, resolve_rig, subs_pressure, ArrayKind, DelayTowerSpec, FrontFillSpec, Profile,
    ResolvedRig, SideHangSpec, Splay, SubLayout, SubUnit,
};
use livehall_acoustics::rigs::{RigLibrary, RigPack};
use livehall_acoustics::{Quality, Scene, Simulator, Vec3, VenueLibrary, VenuePack};
use std::f64::consts::PI;

const FS: f64 = 48000.0;

fn resolved(s: &Scene) -> ResolvedRig {
    let room = Room::from_venue(&s.venue).expect("room");
    resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere).expect("rig")
}

fn named(id: &str) -> CabinetModel {
    cabinet::named(id).expect("catalogue")
}

fn fitted(venue: &str, rig: &str) -> (Scene, Vec<String>) {
    let mut s = VenueLibrary::builtin().scene(venue).expect("venue");
    let notes = RigLibrary::builtin()
        .get(rig)
        .expect("rig")
        .apply(&mut s)
        .expect("the rig fits");
    (s, notes)
}

fn pack(rig: &str) -> RigPack {
    let json = format!(
        r#"{{"format": "livehall-rig", "version": 1, "id": "test", "title": "Test", "rig": {rig}}}"#
    );
    RigPack::from_json(&json).unwrap_or_else(|e| panic!("{}: {rig}", e.0))
}

fn designed(venue: &str, rig: &str) -> (Scene, Vec<String>) {
    let mut s = VenueLibrary::builtin().scene(venue).expect("venue");
    let notes = pack(rig).apply(&mut s).expect("the rig fits");
    (s, notes)
}

/// Energy of `a + b·e^{−jωd}` over `freqs` for the delay `d` of `b`, in dB
/// relative to (the best any delay within ±`window` gives, the sum of the
/// two energies).
fn summation(
    a: &dyn Fn(f64) -> Complex64,
    b: &dyn Fn(f64) -> Complex64,
    freqs: &[f64],
    window: f64,
) -> (f64, f64) {
    let pa: Vec<Complex64> = freqs.iter().map(|&f| a(f)).collect();
    let pb: Vec<Complex64> = freqs.iter().map(|&f| b(f)).collect();
    let sum = |d: f64| -> f64 {
        freqs
            .iter()
            .zip(pa.iter().zip(&pb))
            .map(|(&f, (x, y))| (x + y * Complex64::from_polar(1.0, -2.0 * PI * f * d)).norm_sqr())
            .sum()
    };
    let steps = (window / 0.00005).round() as i64;
    let best = (-steps..=steps)
        .map(|i| sum(i as f64 * 0.00005))
        .fold(0.0, f64::max);
    let apart: f64 = pa
        .iter()
        .zip(&pb)
        .map(|(x, y)| x.norm_sqr() + y.norm_sqr())
        .sum();
    (
        10.0 * (sum(0.0) / best).log10(),
        10.0 * (sum(0.0) / apart).log10(),
    )
}

// ---------------------------------------------------------------------------
// M1: two subwoofer systems, and subs with tops
// ---------------------------------------------------------------------------

#[test]
fn flown_and_ground_subs_add_up_at_the_mixing_position() {
    // A short arc-delayed line on the floor and cardioid subs in the roof:
    // in 0.4.0 their mean arrival times were matched, and in the hall the
    // two then arrived 166° apart at 63 Hz — together quieter than the
    // flown subs alone.
    for venue in ["hall", "theater", "arena", "dome", "stadium"] {
        let (s, _) = fitted(venue, "arena-270");
        let r = resolved(&s);
        let c = s.atmosphere.speed_of_sound();
        let (ground, flown): (Vec<SubUnit>, Vec<SubUnit>) =
            r.subs.iter().cloned().partition(|u| u.pos.z < 1.0);
        assert!(!ground.is_empty() && !flown.is_empty(), "{venue}");
        let fx = s.rig.tuning.crossover_hz;
        let band: Vec<f64> = (20..=(1.5 * fx) as usize).map(|f| f as f64).collect();
        let filter = |f: f64| r.sub_filter.response(f, FS);
        let (re_best, re_powers) = summation(
            &|f| subs_pressure(&ground, s.venue.foh, f, c) * filter(f),
            &|f| subs_pressure(&flown, s.venue.foh, f, c) * filter(f),
            &band,
            0.040,
        );
        assert!(
            re_best > -0.1,
            "{venue}: {re_best:.2} dB below the best delay"
        );
        assert!(
            re_powers > 0.3,
            "{venue}: the sum is {re_powers:+.2} dB re the two powers"
        );
    }
}

#[test]
fn subs_and_hangs_add_up_through_the_crossover() {
    // Sub arrays whose units do not arrive together (arc delay, flown and
    // ground subs) and frontal systems (whose hangs interfere at the mixing
    // position) have no single phase at the crossover frequency. They are
    // aligned on the sum over the region where both play.
    for (venue, rig) in [
        ("club", "touring-large"),
        ("hall", "frontal-5"),
        ("hall", "festival"),
        ("arena", "lcr"),
        ("arena", "arena-270"),
        ("dome", "festival"),
        ("outdoor", "frontal-7"),
    ] {
        let (s, _) = fitted(venue, rig);
        let r = resolved(&s);
        let c = s.atmosphere.speed_of_sound();
        let fx = s.rig.tuning.crossover_hz;
        let region: Vec<f64> = ((0.6 * fx) as usize..=(1.6 * fx) as usize)
            .map(|f| f as f64)
            .collect();
        let tops = |f: f64| {
            let g = r.eq_gains(f);
            r.arrays
                .iter()
                .filter(|a| {
                    matches!(
                        a.kind,
                        ArrayKind::Main | ArrayKind::Side | ArrayKind::FarSide
                    )
                })
                .fold(Complex64::new(0.0, 0.0), |acc, a| {
                    acc + pressure_with(&a.elements, s.venue.foh, f, c, None, &g)
                        * (a.mix[0] + a.mix[1])
                })
                * r.top_filter.response(f, FS)
        };
        let (re_best, re_powers) = summation(
            &tops,
            &|f| subs_pressure(&r.subs, s.venue.foh, f, c) * r.sub_filter.response(f, FS),
            &region,
            1.0 / fx,
        );
        assert!(re_best > -0.3, "{venue} + {rig}: {re_best:.2} dB");
        assert!(re_powers > 0.5, "{venue} + {rig}: {re_powers:+.2} dB");
    }
}

#[test]
fn the_venues_own_rigs_are_aligned_on_the_sum_too() {
    // Up to 0.4 left/right hangs over plain stacks or a plain line were
    // matched in phase at the crossover frequency alone, as in 0.3. Where
    // the sub array is wide for its distance, that picked a delay up to
    // 1.2 dB short of the best sum. Since 0.5 there is one rule for every
    // system: the largest sum over the region where subs and tops both
    // play.
    for venue in ["club", "hall", "arena", "stadium", "gym", "expo"] {
        let s = VenueLibrary::builtin().scene(venue).unwrap();
        let r = resolved(&s);
        let c = s.atmosphere.speed_of_sound();
        let fx = s.rig.tuning.crossover_hz;
        let region: Vec<f64> = ((0.6 * fx) as usize..=(1.6 * fx) as usize)
            .map(|f| f as f64)
            .collect();
        let tops = |f: f64| {
            let g = r.eq_gains(f);
            r.arrays
                .iter()
                .filter(|a| {
                    matches!(
                        a.kind,
                        ArrayKind::Main | ArrayKind::Side | ArrayKind::FarSide
                    )
                })
                .fold(Complex64::new(0.0, 0.0), |acc, a| {
                    acc + pressure_with(&a.elements, s.venue.foh, f, c, None, &g)
                        * (a.mix[0] + a.mix[1])
                })
                * r.top_filter.response(f, FS)
        };
        let (re_best, re_powers) = summation(
            &tops,
            &|f| subs_pressure(&r.subs, s.venue.foh, f, c) * r.sub_filter.response(f, FS),
            &region,
            1.0 / fx,
        );
        assert!(
            re_best > -0.3,
            "{venue}: {re_best:.2} dB below the best delay"
        );
        assert!(re_powers > 0.5, "{venue}: {re_powers:+.2} dB re the powers");
    }
}

// ---------------------------------------------------------------------------
// M3, m1: level of the fills, left/right symmetry
// ---------------------------------------------------------------------------

/// Level of each group of front fills along its row (4 m in front, from
/// half-way to one neighbour to half-way to the other) against the main
/// hangs at the mixing position, for the same signal in both channels, the
/// powers of the hangs added. Sampled more densely than the tuning does.
fn fill_levels(s: &Scene, r: &ResolvedRig) -> Vec<f64> {
    let room = Room::from_venue(&s.venue).unwrap();
    let c = s.atmosphere.speed_of_sound();
    let ear = s.venue.audience.ear_height;
    let foh = Vec3::new(s.venue.foh.x, s.venue.foh.y, ear);
    let freqs: Vec<f64> = (0..=96)
        .map(|i| 500.0 * 2f64.powf(i as f64 / 48.0))
        .collect();
    let mains: f64 = freqs
        .iter()
        .map(|&f| {
            let g = r.eq_gains(f);
            r.arrays
                .iter()
                .filter(|a| a.kind == ArrayKind::Main)
                .map(|a| {
                    pressure_with(&a.elements, foh, f, c, Some(&s.atmosphere), &g).norm_sqr()
                        * (a.mix[0] + a.mix[1]).powi(2)
                })
                .sum::<f64>()
        })
        .sum();
    r.arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::FrontFill)
        .map(|a| {
            let xs: Vec<f64> = a.elements.iter().map(|e| e.pos.x).collect();
            let k = xs.len();
            let middle = if k % 2 == 1 || xs[k / 2].abs() <= xs[k / 2 - 1].abs() {
                xs[k / 2]
            } else {
                xs[k / 2 - 1]
            };
            let spacing = if k > 1 { xs[1] - xs[0] } else { 0.0 };
            let y = a.elements[0].pos.y + 4.0;
            let n = 101;
            let own: f64 = freqs
                .iter()
                .map(|&f| {
                    let g = r.eq_gains(f);
                    (0..n)
                        .map(|i| {
                            let x = (middle + spacing * (i as f64 / (n - 1) as f64 - 0.5))
                                .clamp(xs[0], xs[k - 1]);
                            let p = Vec3::new(x, y, room.floor_height(x, y) + ear);
                            pressure_with(&a.elements, p, f, c, Some(&s.atmosphere), &g).norm_sqr()
                        })
                        .sum::<f64>()
                        / n as f64
                })
                .sum();
            10.0 * (own * (a.mix[0] + a.mix[1]).powi(2) / mains).log10()
        })
        .collect()
}

#[test]
fn front_fills_are_as_loud_as_the_main_system_whatever_its_layout() {
    // In 0.4.0 the level referred to one main hang plus 3 dB whatever the
    // system: 3 dB too much under a centre cluster, too little under a
    // frontal system, and it was taken at one point of the comb between
    // neighbouring fills.
    let fills = |extra: &str| {
        format!(
            r#"{{"mains": {{"cabinet": "medium-line"{extra}}},
                "front_fills": {{}}, "subs": {{"arrangement": "stacks"}}}}"#
        )
    };
    for (venue, rig) in [
        ("hall", fills(r#", "hangs": 1"#)),
        ("hall", fills("")),
        ("hall", fills(r#", "hangs": 3"#)),
        ("hall", fills(r#", "hangs": 5, "size": 0.7"#)),
        ("arena", fills(r#", "hangs": 7, "size": 0.7"#)),
        ("club", fills("")),
        ("stadium", fills("")),
    ] {
        let (s, _) = designed(venue, &rig);
        let levels = fill_levels(&s, &resolved(&s));
        assert_eq!(levels.len(), 1, "{venue}");
        assert!(
            levels[0].abs() < 0.3,
            "{venue}, {} hangs: {:+.2} dB",
            s.rig.main.hangs,
            levels[0]
        );
    }
    // Left and right halves fed separately: each as loud as the system.
    let (s, _) = designed(
        "hall",
        r#"{"mains": {"cabinet": "medium-line"}, "front_fills": {"stereo": true},
            "subs": {"arrangement": "stacks"}}"#,
    );
    let r = resolved(&s);
    let levels = fill_levels(&s, &r);
    assert_eq!(levels.len(), 2);
    assert!(
        levels.iter().all(|l| l.abs() < 0.3),
        "stereo fills: {levels:?}"
    );
    // The trim is on top of that.
    let mut louder = s.clone();
    louder.rig.front_fills.as_mut().unwrap().gain_db = 2.5;
    let trimmed = fill_levels(&louder, &resolved(&louder));
    assert!(
        (trimmed[0] - levels[0] - 2.5).abs() < 0.02,
        "{trimmed:?} vs {levels:?}"
    );
}

/// Energy of an impulse response between 500 Hz and 2 kHz, equal weight
/// per octave.
fn mid_energy(h: &[f32]) -> f64 {
    // A plain DFT at 1/24-octave points is enough here.
    (0..=48)
        .map(|i| {
            let f = 500.0 * 2f64.powf(i as f64 / 24.0);
            let w = 2.0 * PI * f / FS;
            h.iter()
                .enumerate()
                .fold(Complex64::new(0.0, 0.0), |acc, (n, v)| {
                    acc + Complex64::from_polar(*v as f64, -w * n as f64)
                })
                .norm_sqr()
        })
        .sum()
}

#[test]
fn front_fills_match_the_main_system_in_the_rendered_sound() {
    // The same through the simulated impulse responses, direct sound only:
    // a mono programme in front of the fills and around the mixing
    // position (not only on the centre line, where the hangs of a
    // left/right pair arrive in phase and are 3 dB louder than anywhere
    // else). Under a centre cluster 0.4.0 was 3 dB too loud, under five
    // hangs 3 dB too quiet.
    for hangs in [1, 5] {
        let (mut s, _) = designed(
            "hall",
            &format!(
                r#"{{"mains": {{"cabinet": "medium-line", "hangs": {hangs}, "size": 0.7}},
                    "front_fills": {{}}, "subs": {{"arrangement": "stacks"}}}}"#
            ),
        );
        let r = resolved(&s);
        // Freeze the hangs, so that taking the fills away changes nothing else.
        let main = r.arrays.iter().find(|a| a.kind == ArrayKind::Main).unwrap();
        s.rig.main.splay = Splay::Manual {
            top_tilt_deg: main.top_tilt_deg,
            splays_deg: main.splays_deg.clone(),
        };
        let fills = r
            .arrays
            .iter()
            .find(|a| a.kind == ArrayKind::FrontFill)
            .unwrap();
        let xs: Vec<f64> = fills.elements.iter().map(|e| e.pos.x).collect();
        let (middle, spacing) = (xs[xs.len() / 2], xs[1] - xs[0]);
        let y_fill = fills.elements[0].pos.y;
        s.quality = Quality::Draft;
        s.mix.calibrate_at_foh = false;
        s.mix.master_db = 0.0;
        s.mix.reflections_db = -60.0;
        s.mix.late_db = -60.0;
        s.mix.subs_db = -200.0;
        // The responses with and without the fills are subtracted: they
        // must not be trimmed to their own first arrival.
        s.mix.keep_propagation_delay = true;
        s.listener.receiver = ReceiverKind::Omni;
        s.wave_bass = false;
        let ear = s.venue.audience.ear_height;
        let mut sim = Simulator::new(FS);
        let mut mono = |scene: &Scene, p: Vec3| -> Vec<f32> {
            let mut at = scene.clone();
            at.listener.position = p;
            let ir = sim.simulate(&at).expect("simulation");
            // The direct sound is over long before this.
            let n = ir.h[0][0].len().min(9600);
            (0..n).map(|i| ir.h[0][0][i] + ir.h[1][0][i]).collect()
        };
        let mut without = s.clone();
        without.rig.front_fills = None;
        // Neighbouring fills interfere: the row needs more positions than
        // the main system, whose hangs are far away.
        let (mut fill, mut mains) = (0.0, 0.0);
        for i in 0..15 {
            let t = (i as f64 + 0.5) / 15.0 - 0.5;
            let p = Vec3::new(middle + spacing * t, y_fill + 4.0, ear);
            let (with, plain) = (mono(&s, p), mono(&without, p));
            let only: Vec<f32> = with.iter().zip(&plain).map(|(a, b)| a - b).collect();
            fill += mid_energy(&only) / 15.0;
        }
        for i in 0..7 {
            let t = (i as f64 + 0.5) / 7.0 - 0.5;
            let q = Vec3::new(s.venue.foh.x + 6.0 * t, s.venue.foh.y, ear);
            mains += mid_energy(&mono(&without, q)) / 7.0;
        }
        let level = 10.0 * (fill / mains).log10();
        // The rendering realises the steep EQ of a line array through a
        // third-octave filter bank and comes out a little below the
        // tuning's curve; hence the tolerance to the upper side.
        assert!(
            (-1.0..2.0).contains(&level),
            "{hangs} hang(s): {level:+.2} dB"
        );
    }
}

#[test]
fn left_and_right_systems_are_mirror_images_also_with_many_hangs() {
    // With three or more hangs the reference hang was found from the left
    // for both sides (the right tower referred to the centre hang), and the
    // reference fill of an even group was the outer one on the left and the
    // inner one on the right.
    let mut s = preset("outdoor").unwrap();
    s.rig.main.hangs = 5;
    s.rig.main.toe_in_deg = 0.0;
    s.rig.side = Some(SideHangSpec {
        cabinets: 8,
        cabinet: named("compact-line"),
        x: s.rig.main.x + 5.0,
        y: s.rig.main.y + 0.5,
        trim_height: s.rig.main.trim_height - 0.5,
        outward_deg: 45.0,
        splay: Splay::auto(),
        gain_db: -2.0,
    });
    s.rig.front_fills = Some(FrontFillSpec {
        count: 8,
        cabinet: named("fill-8"),
        y: s.venue.stage_depth + 0.2,
        span: 21.0,
        height: 1.3,
        tilt_deg: 0.0,
        gain_db: 0.0,
        stereo: true,
    });
    s.rig.delays = vec![DelayTowerSpec {
        cabinets: 8,
        cabinet: named("medium-line"),
        x: 14.0,
        y: 60.0,
        trim_height: 10.0,
        aim_deg: 6.0,
        splay: Splay::auto(),
        haas_ms: 10.0,
        gain_db: -1.5,
    }];
    s.validate().unwrap();
    let r = resolved(&s);
    let pair = |l: &str, rr: &str| {
        let find = |label: &str| {
            r.arrays
                .iter()
                .find(|a| a.label == label)
                .unwrap_or_else(|| panic!("no array '{label}'"))
        };
        let (a, b) = (find(l), find(rr));
        assert!(
            (a.gain_db - b.gain_db).abs() < 1e-9,
            "{l}: {} dB, {rr}: {} dB",
            a.gain_db,
            b.gain_db
        );
        assert!(
            (a.delay_ms - b.delay_ms).abs() < 1e-9,
            "{l}: {} ms, {rr}: {} ms",
            a.delay_ms,
            b.delay_ms
        );
        for (x, y) in a.eq_db.iter().zip(&b.eq_db) {
            assert!((x - y).abs() < 1e-9, "{l} / {rr}: EQ {x} vs {y}");
        }
        assert_eq!(a.splays_deg, b.splays_deg);
    };
    pair("front fills L", "front fills R");
    pair("delay 1 L", "delay 1 R");
    pair("side L", "side R");
    pair("main 1/5", "main 5/5");
    pair("main 2/5", "main 4/5");
    // A pair of towers shares the level of the main system: each half.
    let c = s.atmosphere.speed_of_sound();
    let ear = s.venue.audience.ear_height;
    let foh = Vec3::new(s.venue.foh.x, s.venue.foh.y, ear);
    let room = Room::from_venue(&s.venue).unwrap();
    let tower = r.arrays.iter().find(|a| a.label == "delay 1 L").unwrap();
    let spec = &s.rig.delays[0];
    let az = -spec.aim_deg.to_radians();
    let prof = Profile::sample(
        &room,
        &s.venue,
        -spec.x,
        spec.y,
        az,
        (0.5 * spec.trim_height).max(4.0),
    );
    let zone = prof.point(-spec.x, spec.y, az, 0.5);
    let (mut own, mut mains) = (0.0, 0.0);
    for i in 0..=96 {
        let f = 500.0 * 2f64.powf(i as f64 / 48.0);
        let g = r.eq_gains(f);
        own += pressure_with(&tower.elements, zone, f, c, Some(&s.atmosphere), &g).norm_sqr();
        mains += r
            .arrays
            .iter()
            .filter(|a| a.kind == ArrayKind::Main)
            .map(|a| {
                pressure_with(&a.elements, foh, f, c, Some(&s.atmosphere), &g).norm_sqr()
                    * (a.mix[0] + a.mix[1]).powi(2)
            })
            .sum::<f64>();
    }
    let level = 10.0 * (own / mains).log10() - spec.gain_db;
    assert!(
        (level + 3.01).abs() < 0.3,
        "one tower of a pair: {level:+.2} dB re the main system"
    );
}

// ---------------------------------------------------------------------------
// M2: hand-written packs are checked key by key
// ---------------------------------------------------------------------------

#[test]
fn a_key_in_the_wrong_place_is_not_a_setting() {
    let refuse = |rig: &str, what: &str| {
        let json = format!(
            r#"{{"format": "livehall-rig", "version": 1, "id": "t", "title": "T", "rig": {rig}}}"#
        );
        let e = RigPack::from_json(&json).expect_err(rig).0;
        assert!(e.contains(what), "{rig}\n→ {e}");
    };
    let mains = r#""mains": {"cabinet": "medium-line"}"#;
    let subs = r#""subs": {"arrangement": "stacks"}"#;
    // Keys that exist — elsewhere. 0.4.0 knew them by name only.
    refuse(
        &format!(r#"{{{mains}, "hangs": 5, {subs}}}"#),
        "unknown key(s): rig.hangs",
    );
    refuse(
        &format!(r#"{{{mains}, "processing": {{}}, {subs}}}"#),
        "rig.processing",
    );
    refuse(
        &format!(r#"{{{mains}, "downfill": {{"cabinet": "large-line-wide"}}, {subs}}}"#),
        "rig.downfill",
    );
    refuse(
        &format!(
            r#"{{{mains}, "subs": {{"arrangement": "stacks", "per_side": 6, "centre": true}}}}"#
        ),
        "rig.subs.centre, rig.subs.per_side",
    );
    // A misspelt key with an empty value: `{}` switches a part of the rig
    // on, so this pack would have lost its fills, its flown subs and its
    // processing without a word.
    refuse(
        &format!(r#"{{{mains}, "front_fils": {{}}, {subs}}}"#),
        "rig.front_fils",
    );
    refuse(
        &format!(r#"{{{mains}, {subs}, "flown_sub": {{}}}}"#),
        "rig.flown_sub",
    );
    refuse(
        &format!(r#"{{{mains}, {subs}, "tuning": {{"procesing": {{}}}}}}"#),
        "rig.tuning.procesing",
    );
    refuse(
        &format!(r#"{{{mains}, {subs}, "delays": null, "delay": []}}"#),
        "rig.delay",
    );
    // Inside a cabinet given with overrides, and a misspelt catalogue id.
    refuse(
        &format!(
            r#"{{"mains": {{"cabinet": {{"name": "medium-line", "coverge_deg": 60}}}}, {subs}}}"#
        ),
        "unknown key 'coverge_deg'",
    );
    refuse(
        &format!(r#"{{"mains": {{"cabinet": {{"name": "medum-line"}}}}, {subs}}}"#),
        "unknown cabinet 'medum-line'",
    );
    refuse(
        &format!(
            r#"{{"mains": {{"cabinet": {{"name": "medum-line", "coverage_deg": 60}}}}, {subs}}}"#
        ),
        "needs at least height and coverage_deg",
    );
    // A cabinet of one's own under a name of one's own is fine.
    let own = pack(&format!(
        r#"{{"mains": {{"cabinet": {{"name": "my-box", "height": 0.3, "coverage_deg": 80}}}}, {subs}}}"#
    ));
    assert_eq!(own.rig.mains.cabinet.name, "my-box");
    assert_eq!(own.rig.mains.cabinet.coverage_deg, 80.0);
    // Limits of the placed rig hold for the template too.
    refuse(
        &format!(
            r#"{{{mains}, "side": {{"cabinet": "medium-line", "outward_deg": 100}}, {subs}}}"#
        ),
        "side hangs: outward angle must be 0…85°",
    );
    refuse(
        &format!(r#"{{{mains}, "subs": {{"arrangement": "end_fire", "positions": 13}}}}"#),
        "at most 12 positions",
    );
}

#[test]
fn venue_packs_are_checked_as_strictly_as_in_0_3() {
    let good = VenueLibrary::builtin().get("stadium").unwrap().to_json();
    assert!(VenuePack::from_json(&good).is_ok());
    let mut value: serde_json::Value = serde_json::from_str(&good).unwrap();
    let cuts = value["venue"]["cuts"].take();
    assert!(cuts.as_array().map(|c| !c.is_empty()).unwrap_or(false));
    // The stands, one level too high: 0.4.0 accepted this and built the
    // stadium without them.
    value["venue"].as_object_mut().unwrap().remove("cuts");
    value["cuts"] = cuts.clone();
    let e = VenuePack::from_json(&value.to_string()).unwrap_err().0;
    assert!(e.contains("unknown field(s): cuts"), "{e}");
    // A part of the rig inside the venue.
    value.as_object_mut().unwrap().remove("cuts");
    value["venue"]["cuts"] = cuts;
    value["venue"]["front_fills"] = serde_json::json!({});
    let e = VenuePack::from_json(&value.to_string()).unwrap_err().0;
    assert!(e.contains("venue.front_fills"), "{e}");
    // Empty values of known keys, in their place, are what they always were.
    value["venue"]
        .as_object_mut()
        .unwrap()
        .remove("front_fills");
    value["rig"]["delays"] = serde_json::json!([]);
    value["rig"]["side"] = serde_json::Value::Null;
    value["description"] = "".into();
    assert!(VenuePack::from_json(&value.to_string()).is_ok());
}

// ---------------------------------------------------------------------------
// M5, m3, m4: what a template does in a venue
// ---------------------------------------------------------------------------

#[test]
fn side_hangs_are_flown_only_where_somebody_sits_where_they_aim() {
    // A hall with one stand, at the rear: 0.4.0 found "seats beside the
    // audience" anywhere along the depth and hung side hangs that aimed at
    // the side walls, tilted down by 30°.
    let mut s = preset("hall").unwrap();
    s.venue.cuts.push(CutSpec {
        name: "rear stand".into(),
        point: Vec3::new(0.0, 36.0, 0.0),
        normal: Vec3::new(0.0, -1.0, 1.5),
        material: MaterialSpec::Named("audience_seated".into()),
    });
    s.validate().unwrap();
    for rig in ["touring-large", "arena-270", "festival", "frontal-5"] {
        let design = RigLibrary::builtin()
            .get(rig)
            .unwrap()
            .rig
            .design(&s.venue, &s.atmosphere)
            .unwrap();
        assert!(design.rig.side.is_none(), "{rig}");
        assert!(
            design
                .notes
                .iter()
                .any(|n| n == "side hangs left out: nobody sits beside the main coverage"),
            "{rig}: {:?}",
            design.notes
        );
    }
    // Where there are stands along the sides, or a floor much wider than
    // the main hangs cover, they are flown.
    for venue in ["arena", "dome", "stadium", "outdoor"] {
        let (s, _) = fitted(venue, "touring-large");
        let side = s.rig.side.as_ref().unwrap_or_else(|| panic!("{venue}"));
        let room = Room::from_venue(&s.venue).unwrap();
        let prof = Profile::sample(
            &room,
            &s.venue,
            side.x,
            side.y,
            side.outward_deg.to_radians(),
            0.0,
        );
        assert!(prof.covered >= 6.0, "{venue}: {} m", prof.covered);
    }
    // Too close to the wall is a different reason.
    let (_, notes) = fitted("club", "touring-large");
    assert!(notes
        .iter()
        .any(|n| n == "side hangs left out: no room beside the main hangs"));
}

#[test]
fn numbers_of_a_template_are_kept_or_the_notes_say_what_became_of_them() {
    let mains = r#""mains": {"cabinet": "medium-line"}"#;
    // One flown sub per side, asked for: 0.4.0 always dropped it "because
    // the roof is too low".
    let (s, notes) = designed(
        "arena",
        &format!(
            r#"{{{mains}, "subs": {{"arrangement": "broadside"}}, "flown_subs": {{"per_side": 1}}}}"#
        ),
    );
    assert_eq!(s.rig.flown_subs.as_ref().unwrap().per_side, 1);
    assert!(notes.is_empty(), "{notes:?}");
    // More than fit under the roof: as many as fit, and a note.
    let (s, notes) = designed(
        "theater",
        &format!(
            r#"{{{mains}, "subs": {{"arrangement": "broadside"}}, "flown_subs": {{"per_side": 12}}}}"#
        ),
    );
    let got = s.rig.flown_subs.as_ref().unwrap().per_side;
    assert!((1..12).contains(&got));
    assert!(
        notes
            .iter()
            .any(|n| n.contains(&format!("flown subs reduced from 12 to {got} per line"))),
        "{notes:?}"
    );
    // Ten stacks a side in a club: all ten, moved together, and a note
    // (0.4.0 took stacks away without one, and with flown subs in the rig
    // it took the flown subs away instead).
    for flown in ["", r#", "flown_subs": {}"#] {
        let (s, notes) = designed(
            "club",
            &format!(r#"{{{mains}, "subs": {{"arrangement": "stacks", "positions": 10}}{flown}}}"#),
        );
        assert!(
            matches!(s.rig.subs, SubLayout::Stacks { per_side: 10, .. }),
            "{:?}",
            s.rig.subs
        );
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("ground subs moved together")),
            "{notes:?}"
        );
        resolved(&s);
    }
    // End-fire rows on a stage too shallow for three units: fewer, or
    // stacks — never units behind the rear wall.
    let mut shallow = preset("club").unwrap();
    shallow.venue.stage_depth = 1.2;
    shallow.venue.audience.y[0] = 2.2;
    shallow.listener.position.y = shallow.listener.position.y.max(4.0);
    shallow.validate().unwrap();
    let design = RigLibrary::builtin()
        .get("touring-endfire")
        .unwrap()
        .rig
        .design(&shallow.venue, &shallow.atmosphere)
        .unwrap();
    match design.rig.subs {
        SubLayout::EndFire { y, rows, depth, .. } => {
            assert!(rows < 3 && y - (rows - 1) as f64 * depth >= 0.39);
            assert!(design
                .notes
                .iter()
                .any(|n| n.contains("end-fire rows shortened")));
        }
        SubLayout::Stacks { .. } => {
            assert!(design
                .notes
                .iter()
                .any(|n| n.contains("plain stacks instead")));
        }
        ref other => panic!("{other:?}"),
    }
}

#[test]
fn a_sub_line_is_dense_enough_to_radiate_one_beam() {
    // Four units over 17 m (0.4.0 in the hall, 5.7 m apart) are four
    // sources, not a line: at FOH they cancelled around 50 Hz. The units of
    // a line stand at most half a wavelength of the crossover apart.
    for venue in ["club", "hall", "arena", "stadium"] {
        for rig in ["touring", "touring-large", "arena-270", "festival"] {
            let (s, _) = fitted(venue, rig);
            let (count, span) = match s.rig.subs {
                SubLayout::Broadside { count, span, .. }
                | SubLayout::CardioidBroadside { count, span, .. } => (count, span),
                ref other => panic!("{other:?}"),
            };
            let half_wave = 0.5 * s.atmosphere.speed_of_sound() / s.rig.tuning.crossover_hz;
            let spacing = span / (count - 1).max(1) as f64;
            assert!(
                spacing <= half_wave + 1e-9,
                "{venue} + {rig}: {count} units, {spacing:.2} m apart"
            );
        }
    }
}

#[test]
fn a_flown_hang_leaves_the_documented_air_below_it() {
    // 2.1 m below a flown hang of line elements — measured on the hang as it
    // is rigged, not estimated from its length.
    let venues = VenueLibrary::builtin();
    for venue in venues.ids() {
        for p in RigLibrary::builtin().packs() {
            let m = &p.rig.mains;
            if m.cabinet.kind != cabinet::CabinetKind::Line || m.cabinet.max_splay_deg == 0.0 {
                continue;
            }
            let mut s = venues.scene(venue).unwrap();
            let notes = p.apply(&mut s).unwrap();
            let room = Room::from_venue(&s.venue).unwrap();
            let r = resolved(&s);
            let hang = &r.arrays[0];
            let heights: Vec<f64> = std::iter::repeat(s.rig.main.cabinet.height)
                .take(s.rig.main.cabinets)
                .chain(
                    s.rig
                        .main
                        .downfill
                        .iter()
                        .flat_map(|d| std::iter::repeat(d.cabinet.height).take(d.cabinets)),
                )
                .collect();
            let mut tilt = hang.top_tilt_deg.to_radians();
            let mut bottom = s.rig.main.trim_height - heights[0] * tilt.cos();
            for (splay, h) in hang.splays_deg.iter().zip(&heights[1..]) {
                tilt -= splay.to_radians();
                bottom -= h * tilt.cos();
            }
            let air = bottom - room.floor_height(s.rig.main.x, s.rig.main.y);
            let noted = notes.iter().any(|n| n.contains("above the floor"));
            assert!(
                air >= 2.09 || noted,
                "{venue} + {}: {air:.2} m, notes {notes:?}",
                p.id
            );
        }
    }
    // Roofs at every height between 4 and 7 m: 0.4.0 estimated the hang as
    // 8 % shorter than its cabinets end to end, and under some roofs the
    // real hang then came lower than 2.1 m.
    let template =
        &pack(r#"{"mains": {"cabinet": "medium-line"}, "subs": {"arrangement": "stacks"}}"#).rig;
    let mut lowest = f64::INFINITY;
    for step in 0..=60 {
        let mut s = preset("club").unwrap();
        s.venue.height = 4.0 + 0.05 * step as f64;
        s.listener.position.z = 1.6;
        s.validate().unwrap();
        let design = template.design(&s.venue, &s.atmosphere).unwrap();
        s.rig = design.rig;
        let r = resolved(&s);
        let hang = &r.arrays[0];
        let h = s.rig.main.cabinet.height;
        let mut tilt = hang.top_tilt_deg.to_radians();
        let mut bottom = s.rig.main.trim_height - h * tilt.cos();
        for splay in &hang.splays_deg {
            tilt -= splay.to_radians();
            bottom -= h * tilt.cos();
        }
        lowest = lowest.min(bottom);
        assert!(
            bottom >= 2.09 || s.rig.main.cabinets == 1,
            "roof at {:.2} m: {} cabinets end {bottom:.2} m above the floor",
            s.venue.height,
            s.rig.main.cabinets
        );
    }
    assert!(
        lowest < 2.4,
        "the scan never came near the limit: {lowest:.2} m"
    );
}

#[test]
fn the_tower_that_does_not_fit_is_the_one_that_is_named() {
    let mut s = VenueLibrary::builtin().scene("stadium").unwrap();
    let ok = s.rig.delays[0].clone();
    // The second entry stands in the stands, under the roof of the stand.
    s.rig.delays.push(DelayTowerSpec {
        x: 0.5 * s.venue.width - 1.0,
        trim_height: 60.0,
        ..ok.clone()
    });
    let room = Room::from_venue(&s.venue).unwrap();
    let e = resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere)
        .unwrap_err()
        .0;
    let number = s.rig.delays.len();
    assert!(
        e.starts_with(&format!("delay tower {number}")),
        "{e} (tower {number})"
    );
    // A tower on the stage is refused, with its number.
    s.rig.delays.pop();
    s.rig.delays[0].y = s.venue.stage_depth - 2.0;
    let e = resolve_rig(&s.rig, &s.venue, &room, FS, &s.atmosphere)
        .unwrap_err()
        .0;
    assert!(e.contains("delay tower 1 stands on the stage"), "{e}");
}

// ---------------------------------------------------------------------------
// m11: geometry that cannot be meant
// ---------------------------------------------------------------------------

#[test]
fn a_rig_that_cannot_be_meant_is_refused() {
    let base = preset("arena").unwrap();
    let refuse = |edit: &dyn Fn(&mut Scene), what: &str| {
        let mut s = base.clone();
        edit(&mut s);
        let e = s.validate().expect_err(what).0;
        assert!(e.contains(what), "{e}");
    };
    // Negative: the hang labelled "left" would hang on the right.
    refuse(&|s| s.rig.main.x = -13.0, "cannot be negative");
    refuse(&|s| s.rig.main.x = 0.0, "2 hangs need x > 0");
    refuse(
        &|s| s.rig.side.as_mut().unwrap().x = -17.5,
        "side hang: x is the distance",
    );
    // Twelve 20° cabinets are an arc of 220°: the lower ones would fire
    // back at the stage and up into the roof.
    refuse(
        &|s| {
            s.rig.main.cabinet = named("curved-20");
            s.rig.main.cabinets = 12;
        },
        "add up to 220° (at most 120°)",
    );
    refuse(
        &|s| {
            s.rig.main.splay = Splay::Manual {
                top_tilt_deg: 0.0,
                splays_deg: vec![10.0; 13],
            }
        },
        "add up to 130°",
    );
    // What is usual stays possible: one hang on the centre line, six
    // constant-curvature cabinets, a manual J.
    let mut s = base.clone();
    s.rig.main.hangs = 1;
    s.rig.main.x = 0.0;
    s.validate().unwrap();
    let mut s = base.clone();
    s.rig.main.cabinet = named("curved-15");
    s.rig.main.cabinets = 6;
    s.validate().unwrap();
}

// ---------------------------------------------------------------------------
// m2: array processing
// ---------------------------------------------------------------------------

#[test]
fn array_processing_never_leaves_a_band_further_from_the_target() {
    // Below about 2 kHz, where every circuit reaches every seat, the
    // iteration of 0.4.0 had not settled when it stopped, and at 250 Hz the
    // level could end up less even than without processing.
    for (venue, rig) in [
        ("arena", "touring-large"),
        ("hall", "touring-large"),
        ("stadium", "festival"),
    ] {
        let (s, _) = fitted(venue, rig);
        let room = Room::from_venue(&s.venue).unwrap();
        let c = s.atmosphere.speed_of_sound();
        let third = BandSet::third_octaves(FS);
        let drop = s.rig.tuning.processing.as_ref().unwrap().level_drop_db;
        let deviation = |s: &Scene| -> Vec<f64> {
            let r = resolved(s);
            let hang = &r.arrays[0];
            let az = hang.elements[0].fwd.x.atan2(hang.elements[0].fwd.y);
            let (x0, y0) = (-s.rig.main.x, s.rig.main.y);
            let near = s
                .rig
                .front_fills
                .as_ref()
                .map(|ff| (ff.y + 5.0 - y0).max(0.0))
                .unwrap_or(0.0);
            let prof = Profile::sample(&room, &s.venue, x0, y0, az, near);
            let points = audience_points(&prof, x0, y0, az, 40);
            let origin = hang.centroid();
            let far = (points[points.len() - 1] - origin).norm();
            (0..third.len())
                .map(|b| {
                    let freqs = third.sample_points(b, 5);
                    let dev: Vec<f64> = points
                        .iter()
                        .map(|p| {
                            let e: f64 = freqs
                                .iter()
                                .map(|&f| {
                                    pressure_with(
                                        &hang.elements,
                                        *p,
                                        f,
                                        c,
                                        Some(&s.atmosphere),
                                        &r.eq_gains(f),
                                    )
                                    .norm_sqr()
                                })
                                .sum();
                            10.0 * e.log10() + drop * ((*p - origin).norm() / far).log2()
                        })
                        .collect();
                    let mean = dev.iter().sum::<f64>() / dev.len() as f64;
                    (dev.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / dev.len() as f64).sqrt()
                })
                .collect()
        };
        let on = deviation(&s);
        let mut plain = s.clone();
        plain.rig.tuning.processing = None;
        let off = deviation(&plain);
        let mut better = 0;
        for b in 0..third.len() {
            let f = third.centers[b];
            if !(200.0..=10000.0).contains(&f) {
                continue;
            }
            assert!(
                on[b] <= off[b] + 0.1,
                "{venue} + {rig}, {f:.0} Hz: {:.2} dB with, {:.2} dB without",
                on[b],
                off[b]
            );
            if on[b] < off[b] - 0.3 {
                better += 1;
            }
        }
        assert!(
            better >= 6,
            "{venue} + {rig}: better in {better} bands only"
        );
    }
}

// ---------------------------------------------------------------------------
// Q4: what makes a side hang "another cabinet"
// ---------------------------------------------------------------------------

#[test]
fn only_acoustic_differences_call_for_tonal_matching() {
    let mut s = preset("arena").unwrap();
    let plain = resolved(&s);
    // The same cabinet under another name and with other rigging: the same
    // sound, so the same EQ as the main hangs — and the same tuning as
    // before, to the last bit.
    let side = s.rig.side.as_mut().unwrap();
    side.cabinet.name = "rental-stock".into();
    side.cabinet.max_splay_deg = 12.0;
    let r = resolved(&s);
    let find =
        |r: &ResolvedRig, label: &str| r.arrays.iter().position(|a| a.label == label).unwrap();
    let (m, sd) = (find(&r, "main L"), find(&r, "side L"));
    assert_eq!(r.arrays[sd].eq_db, r.arrays[m].eq_db);
    assert_eq!(r.arrays[sd].eq_db, plain.arrays[sd].eq_db);
    // A cabinet that sounds different is matched.
    s.rig.side.as_mut().unwrap().cabinet = named("compact-line");
    let r = resolved(&s);
    assert_ne!(r.arrays[sd].eq_db, r.arrays[m].eq_db);
}
