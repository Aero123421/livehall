//! Robustness: random scenes never panic and always produce finite output;
//! identical scenes give bit-identical impulse responses on any thread.

use livehall_acoustics::geometry::CutSpec;
use livehall_acoustics::presets;
use livehall_acoustics::rig::{DelayTowerSpec, Splay, SubLayout};
use livehall_acoustics::rng::Rng;
use livehall_acoustics::{Quality, ReceiverKind, Scene, Simulator, Vec3};

fn random_scene(r: &mut Rng) -> Scene {
    let name = presets::PRESETS[(r.uniform() * presets::PRESETS.len() as f64) as usize % 5];
    let mut s = presets::preset(name).unwrap();
    s.quality = Quality::Draft;
    let v = &mut s.venue;
    // Perturb the room, keeping it plausible (may still be invalid: that is
    // part of the test – invalid scenes must be rejected, not crash).
    let k = 0.7 + 0.6 * r.uniform();
    v.width *= k;
    v.depth *= 0.8 + 0.4 * r.uniform();
    v.height *= 0.8 + 0.5 * r.uniform();
    v.diffusion = r.uniform();
    s.atmosphere.temperature_c = -10.0 + 45.0 * r.uniform();
    s.atmosphere.humidity_pct = 5.0 + 90.0 * r.uniform();
    s.listener.position = Vec3::new(
        (r.uniform() - 0.5) * v.width * 1.1,
        r.uniform() * v.depth * 1.05,
        0.2 + r.uniform() * (v.height * 0.6),
    );
    s.listener.yaw_deg = 720.0 * (r.uniform() - 0.5);
    s.listener.receiver = match (r.uniform() * 3.0) as usize {
        0 => ReceiverKind::binaural(),
        1 => ReceiverKind::ortf(),
        _ => ReceiverKind::Omni,
    };
    s.rig.main.cabinets = 1 + (r.uniform() * 20.0) as usize;
    s.rig.main.toe_in_deg = 20.0 * (r.uniform() - 0.5);
    if r.uniform() < 0.3 {
        s.rig.main.splay = Splay::Manual {
            top_tilt_deg: -10.0 * r.uniform(),
            splays_deg: (1..s.rig.main.cabinets)
                .map(|_| 8.0 * r.uniform())
                .collect(),
        };
    }
    if r.uniform() < 0.3 {
        s.rig.subs = SubLayout::Broadside {
            y: v.stage_depth + 0.6,
            count: 1 + (r.uniform() * 12.0) as usize,
            span: v.width * 0.5 * r.uniform(),
            arc_deg: 0.0,
        };
    }
    // Random extra geometry and rigging: a rear rake, a roof facet, a delay
    // tower (pair or centre), geometric bass.
    if r.uniform() < 0.3 {
        v.cuts.push(CutSpec::new(
            "random rake",
            Vec3::new(0.0, v.depth * (0.55 + 0.4 * r.uniform()), 0.0),
            Vec3::new(0.0, -(2.0 + 8.0 * r.uniform()), 10.0 + 10.0 * r.uniform()),
            "audience_seated",
        ));
    }
    if r.uniform() < 0.3 {
        v.cuts.push(CutSpec::new(
            "random roof",
            Vec3::new(v.width / 2.0, 0.0, v.height * (0.5 + 0.4 * r.uniform())),
            Vec3::new(-(1.0 + 10.0 * r.uniform()), 0.0, -20.0),
            "plasterboard",
        ));
    }
    if r.uniform() < 0.35 {
        s.rig.delays.push(DelayTowerSpec {
            cabinets: 2 + (r.uniform() * 10.0) as usize,
            cabinet: Default::default(),
            x: if r.uniform() < 0.3 {
                0.0
            } else {
                v.width * 0.3 * r.uniform()
            },
            y: v.depth * (0.3 + 0.5 * r.uniform()),
            trim_height: v.height * (0.3 + 0.6 * r.uniform()),
            aim_deg: 60.0 * (r.uniform() - 0.3),
            splay: Splay::Auto {
                step_deg: 0.5,
                max_deg: 10.0,
            },
            haas_ms: 20.0 * r.uniform(),
            gain_db: 6.0 * (r.uniform() - 0.5),
        });
    }
    s.wave_bass = r.uniform() < 0.8;
    s.mix.direct_db = -10.0 * r.uniform();
    s.mix.late_db = 6.0 * (r.uniform() - 0.5);
    s.mix.keep_propagation_delay = r.uniform() < 0.2;
    s.seed = r.next_u64();
    s
}

#[test]
fn random_scenes_never_panic() {
    let mut r = Rng::new(2024);
    let mut ok = 0;
    let mut rejected = 0;
    let mut sim = Simulator::new(44100.0);
    for _ in 0..36 {
        let s = random_scene(&mut r);
        match sim.simulate(&s) {
            Ok(ir) => {
                ok += 1;
                assert!(!ir.is_empty());
                for row in &ir.h {
                    for h in row {
                        assert!(
                            h.iter().all(|v| v.is_finite()),
                            "non-finite IR for {}",
                            s.venue.name
                        );
                    }
                }
                let e: f64 = ir.h[0][0].iter().map(|v| (*v as f64).powi(2)).sum();
                assert!(e > 0.0, "silent IR");
            }
            Err(_) => rejected += 1,
        }
    }
    eprintln!("random scenes: {ok} simulated, {rejected} rejected as invalid");
    assert!(
        ok >= 10,
        "too few valid random scenes ({ok} ok, {rejected} rejected)"
    );
}

#[test]
fn identical_scenes_are_bit_identical_across_threads() {
    let mut s = presets::preset("hall").unwrap();
    s.quality = Quality::Draft;
    let a = Simulator::new(48000.0).simulate(&s).unwrap();
    let s2 = s.clone();
    let b = std::thread::spawn(move || Simulator::new(48000.0).simulate(&s2).unwrap())
        .join()
        .unwrap();
    for i in 0..2 {
        for o in 0..2 {
            assert_eq!(a.h[i][o], b.h[i][o]);
        }
    }
    // A different seed changes the late reverberation (only).
    let mut s3 = s.clone();
    s3.seed ^= 1;
    let c = Simulator::new(48000.0).simulate(&s3).unwrap();
    assert_ne!(a.h[0][0], c.h[0][0]);
}

#[test]
fn caches_give_the_same_result_as_fresh_simulation() {
    let mut s = presets::preset("club").unwrap();
    s.quality = Quality::Draft;
    let mut sim = Simulator::new(48000.0);
    let _ = sim.simulate(&s).unwrap();
    s.listener.position.y += 2.0;
    let _ = sim.simulate(&s).unwrap();
    s.listener.yaw_deg = 40.0;
    let cached = sim.simulate(&s).unwrap();
    assert!(cached.info.reused_rig && cached.info.reused_geometry);
    let fresh = Simulator::new(48000.0).simulate(&s).unwrap();
    assert_eq!(cached.h[1][1], fresh.h[1][1]);
}

#[test]
fn walking_back_gets_quieter_and_more_reverberant() {
    // From the middle of an arena floor to the back: the direct sound falls
    // with distance while the reverberant field stays similar, so the level
    // drops and clarity (C80) decreases. (The front row is a special case:
    // below the hangs, near the subs and the stage wall.)
    let mut s = presets::preset("arena").unwrap();
    s.quality = Quality::Draft;
    s.listener.receiver = ReceiverKind::Omni;
    let mut sim = Simulator::new(48000.0);
    let mut out = Vec::new();
    for seat in ["front", "middle", "back"] {
        s.listener.position = presets::seat_position(&s, seat).unwrap();
        let ir = sim.simulate(&s).unwrap();
        let h: Vec<f64> = ir.h[0][0]
            .iter()
            .zip(&ir.h[1][0])
            .map(|(a, b)| (*a + *b) as f64)
            .collect();
        let m = livehall_acoustics::metrics::analyze(&h, 48000.0);
        let c80 = m.iter().find(|b| b.center_hz == 1000.0).unwrap().c80;
        let energy: f64 = h.iter().map(|v| v * v).sum();
        eprintln!(
            "{seat}: C80(1k) {c80:.1} dB, level {:.1} dB",
            10.0 * energy.log10()
        );
        out.push((c80, energy));
    }
    assert!(
        out[0].1 > out[1].1 && out[1].1 > out[2].1,
        "level must fall front → back"
    );
    assert!(
        out[2].0 < out[1].0,
        "the back is less clear than the middle"
    );
}
