//! Regression tests for what the independent review of 0.3 found.

use livehall::acoustics::Quality;
use livehall::params::listener_from_params;
use livehall::{
    create, create_with, EngineConfig, InputLayout, OutputLayout, ParamId, Processor, Scene,
    Settings, VenueLibrary,
};
use std::time::Duration;

const FS: f64 = 48000.0;

fn scene(venue: &str) -> Scene {
    let mut s = VenueLibrary::builtin().scene(venue).unwrap();
    s.quality = Quality::Draft;
    s
}

fn config(limiter: bool) -> EngineConfig {
    let mut cfg = EngineConfig::new(FS);
    cfg.limiter = limiter;
    cfg
}

fn noise(n: usize, seed: u64) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.5
        })
        .collect()
}

fn run(p: &mut Processor, x: &[f32]) -> Vec<f32> {
    let mut l = vec![0f32; x.len()];
    let mut r = vec![0f32; x.len()];
    for (k, start) in (0..x.len()).step_by(480).enumerate() {
        let end = (start + 480).min(x.len());
        let _ = k;
        p.process(
            &x[start..end],
            &x[start..end],
            &mut l[start..end],
            &mut r[start..end],
        );
    }
    l
}

#[test]
fn slices_of_different_lengths_process_the_shortest_and_nothing_else() {
    let (_ca, mut a) = create(scene("club"), config(true)).unwrap();
    let (_cb, mut b) = create(scene("club"), config(true)).unwrap();
    let x = noise(2048, 1);
    let (mut al, mut ar) = (vec![0f32; 2048], vec![0f32; 2048]);
    let (mut bl, mut br) = (vec![0.5f32; 4096], vec![0.5f32; 4096]);
    let mut surplus = vec![0.5f32; 100];
    for start in (0..2048).step_by(256) {
        let e = start + 256;
        a.process(
            &x[start..e],
            &x[start..e],
            &mut al[start..e],
            &mut ar[start..e],
        );
        // Outputs twice as long as the inputs: only 256 frames are due.
        b.process(
            &x[start..e],
            &x[start..e],
            &mut bl[2 * start..2 * e],
            &mut br[2 * start..2 * e],
        );
    }
    for k in 0..8 {
        let (s, e) = (256 * k, 256 * (k + 1));
        assert_eq!(al[s..e], bl[2 * s..2 * s + 256], "block {k}");
        assert!(
            bl[2 * s + 256..2 * e].iter().all(|v| *v == 0.5),
            "block {k}: wrote past the frames"
        );
    }
    // A short surplus channel shortens the block for every channel.
    let before = a.tail_samples();
    a.process_multi(
        &[&x[..256], &x[..256]],
        &mut [&mut al[..256], &mut ar[..256], &mut surplus[..]],
    );
    assert!(surplus.iter().all(|v| *v == 0.0));
    assert_eq!(a.tail_samples(), before);
}

#[test]
fn unchanged_values_cost_nothing_and_values_read_back_exactly() {
    let (ctl, _p) = create(scene("dome"), config(true)).unwrap();
    assert!(ctl.is_current());
    // Writing every parameter its own value (hosts do this after loading a
    // state) queues no simulation at all.
    for p in livehall::PARAMS {
        ctl.set_param(p.id, ctl.param(p.id)).unwrap();
    }
    ctl.set_scene(ctl.scene()).unwrap();
    ctl.set_state_json(&ctl.state_json()).unwrap();
    assert!(
        ctl.wait_simulated(Duration::ZERO),
        "a simulation was queued"
    );
    // A real change does.
    ctl.set_param(ParamId::Yaw, 30.0).unwrap();
    assert!(ctl.wait_simulated(Duration::from_secs(60)));
    // Values come back exactly as set.
    for (id, v) in [
        (ParamId::DryWet, 30.0),
        (ParamId::OutputGain, -6.0),
        (ParamId::Yaw, 12.34),
    ] {
        ctl.set_param(id, v).unwrap();
        assert_eq!(ctl.param(id), v);
    }
    ctl.set_master_gain_db(-100.0);
    assert_eq!(
        ctl.param(ParamId::OutputGain),
        -60.0,
        "clamped to the parameter's range"
    );
    assert_eq!(ParamId::SubsLevel.format(-60.0), "off");
    assert_eq!(ParamId::SubsLevel.format(-59.0), "-59.0 dB");
}

#[test]
fn settings_live_without_an_engine() {
    // Parameters and state before any engine exists …
    let mut settings = Settings::new(scene("theater")).unwrap();
    settings.set_param(ParamId::ListenerY, 0.9).unwrap();
    settings.set_param(ParamId::OutputGain, -9.0).unwrap();
    settings.set_param(ParamId::Bypass, 1.0).unwrap();
    assert!(settings.set_param(ParamId::Yaw, f64::INFINITY).is_err());
    assert!(settings.update(|s| s.listener.position.z = 500.0).is_err());
    assert_eq!(
        settings.param(ParamId::ListenerY),
        0.9,
        "a refused change changes nothing"
    );
    let state = settings.state_json();
    assert!(
        Settings::from_state_json(&state).unwrap() == settings,
        "a state does not survive being written and read (every float must round-trip exactly)"
    );
    // … carry into an engine, out of it again, and into the next one at
    // another sample rate.
    let (ctl, mut p) = create_with(settings.clone(), config(false)).unwrap();
    assert!(ctl.settings() == settings);
    assert_eq!(ctl.param(ParamId::ListenerY), 0.9);
    // Bypassed from the first sample: the output is the input.
    let x = noise(480, 3);
    assert_eq!(run(&mut p, &x), x);
    ctl.set_param(ParamId::ListenerX, 0.5).unwrap();
    let carried = ctl.settings();
    drop((ctl, p));
    let mut cfg = EngineConfig::new(96_000.0).with_layout(InputLayout::Mono, OutputLayout::Mono);
    cfg.limiter = false;
    let (ctl, _p) = create_with(carried.clone(), cfg).unwrap();
    assert_eq!(ctl.settings(), carried);
    assert_eq!(
        (
            ctl.param(ParamId::ListenerX),
            ctl.param(ParamId::OutputGain)
        ),
        (0.5, -9.0)
    );
}

#[test]
fn dry_wet_is_a_linear_mix_of_processed_and_delayed_input() {
    let x = noise(24000, 5);
    let wet = {
        let (_c, mut p) = create(scene("club"), config(false)).unwrap();
        run(&mut p, &x)
    };
    let mut settings = Settings::new(scene("club")).unwrap();
    settings.set_param(ParamId::DryWet, 25.0).unwrap();
    let (_c, mut p) = create_with(settings, config(false)).unwrap();
    let mixed = run(&mut p, &x);
    let err = (0..x.len()).fold(0f32, |m, i| {
        m.max((mixed[i] - (0.25 * wet[i] + 0.75 * x[i])).abs())
    });
    assert!(err < 1e-5, "{err}");
    // An extra dry delay shifts only the dry part.
    let mut cfg = config(true);
    cfg.dry_delay_samples = 192;
    let mut settings = Settings::new(scene("club")).unwrap();
    settings.set_param(ParamId::Bypass, 1.0).unwrap();
    let (ctl, mut p) = create_with(settings, cfg).unwrap();
    assert_eq!(ctl.latency_samples(), 64);
    let y = run(&mut p, &x);
    let err = (256..x.len()).fold(0f32, |m, i| m.max((y[i] - x[i - 256]).abs()));
    assert!(err < 1e-6, "{err}");
}

#[test]
fn extreme_input_and_configurations_are_contained() {
    // Enormous but finite input: finite output, and the next block is clean.
    for limiter in [true, false] {
        let (_c, mut p) = create(scene("club"), config(limiter)).unwrap();
        let huge = vec![3.0e38f32; 256];
        let (mut l, mut r) = (vec![0f32; 256], vec![0f32; 256]);
        p.process(&huge, &huge, &mut l, &mut r);
        assert!(
            l.iter().chain(&r).all(|v| v.is_finite()),
            "limiter {limiter}"
        );
        if limiter {
            assert!(l.iter().chain(&r).all(|v| v.abs() <= 0.8913));
        }
        let x = noise(48000, 9);
        assert!(run(&mut p, &x).iter().all(|v| v.is_finite()));
    }
    // Configurations that would misbehave on the audio thread are refused.
    for edit in [
        (|c: &mut EngineConfig| c.limiter_ceiling_db = f32::NAN) as fn(&mut EngineConfig),
        |c| c.limiter_ceiling_db = 6.0,
        |c| c.crossfade_ms = f64::NAN,
        |c| c.limiter_lookahead = 0,
        |c| c.sample_rate = 0.0,
    ] {
        let mut cfg = config(true);
        edit(&mut cfg);
        assert!(create(scene("club"), cfg).is_err());
    }
    // Infinite bus levels would not survive a save: refused.
    let mut s = scene("club");
    s.mix.subs_db = f64::NEG_INFINITY;
    assert!(s.validate().is_err());
    assert!(Scene::from_json(&scene("club").to_json()).is_ok());
}

#[test]
fn a_response_longer_than_the_convolver_is_faded_out_and_reported_as_cut() {
    let mut cfg = config(false);
    cfg.max_ir_seconds = 0.5;
    let (ctl, mut p) = create(scene("church"), cfg).unwrap();
    let cut = (0.5 * FS) as usize;
    assert_eq!(p.tail_samples(), cut);
    assert_eq!(ctl.tail_samples() as usize, cut);
    let mut x = vec![0f32; cut + 4800];
    x[0] = 1.0;
    let y = run(&mut p, &x);
    let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(
        y[cut..].iter().all(|v| v.abs() < 1e-6 * peak),
        "nothing after the reported tail"
    );
    // No step at the cut: the last millisecond is far below the level 50 ms earlier.
    let level = |from: usize| y[from..from + 48].iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(
        level(cut - 48) < 0.05 * level(cut - 2400),
        "{} vs {}",
        level(cut - 48),
        level(cut - 2400)
    );
}

#[test]
fn reset_is_a_fresh_start() {
    let x = noise(30000, 13);
    let fresh = {
        let (_c, mut p) = create(scene("hall"), config(true)).unwrap();
        run(&mut p, &x)
    };
    let (ctl, mut p) = create(scene("hall"), config(true)).unwrap();
    run(&mut p, &noise(20000, 14));
    p.reset();
    let again = run(&mut p, &x);
    let err = fresh
        .iter()
        .zip(&again)
        .fold(0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(err < 1e-6, "after reset: {err}");
    // The same through the request flag, from another thread's point of view.
    run(&mut p, &noise(20000, 15));
    ctl.request_reset();
    let again = run(&mut p, &x);
    let err = fresh
        .iter()
        .zip(&again)
        .fold(0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(err < 1e-6, "after a requested reset: {err}");
}

#[test]
fn position_parameters_fit_low_rooms() {
    // A live house with a 2.4 m ceiling: the ears cannot be at 2.2 m.
    let mut s = scene("livehouse");
    s.venue.height = 2.4;
    for ix in -2..=2 {
        for iy in 0..=4 {
            for h in [0.8, 1.6, 2.2] {
                let p = listener_from_params(&s, ix as f64 / 2.0, iy as f64 / 4.0, h)
                    .unwrap_or_else(|| panic!("no position for {ix}, {iy}, {h}"));
                assert!(p.z <= 2.4 - 0.3 && p.z >= 0.3, "{p:?}");
            }
        }
    }
}

#[test]
fn replaying_automation_preserves_explicit_coordinates() {
    for y in [10., 70.] {
        let mut s = scene("arena");
        s.listener.position = livehall::Vec3::new(3., y, 1.6);
        let original = Settings::new(s).unwrap();
        let mut restored = Settings::from_state_json(&original.state_json()).unwrap();
        for p in livehall::PARAMS {
            restored.set_param(p.id, original.param(p.id)).unwrap();
        }
        assert_eq!(restored, original);
        restored.set_param(ParamId::ListenerY, 0.5).unwrap();
        assert_ne!(
            restored.scene().listener.position,
            original.scene().listener.position
        );
    }
}

#[test]
fn gain_does_not_wait_for_or_get_overwritten_by_a_scene_edit() {
    let (ctl, _) = create(scene("club"), config(true)).unwrap();
    let (held, ready) = std::sync::mpsc::channel();
    let (release, unlock) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            ctl.update(move |s| {
                held.send(()).unwrap();
                unlock
                    .recv_timeout(Duration::from_secs(5))
                    .expect("gain took the scene lock");
                s.listener.yaw_deg = 45.;
            })
            .unwrap();
        });
        ready.recv().unwrap();
        ctl.set_master_gain_db(-4.);
        release.send(()).unwrap();
        thread.join().unwrap();
    });
    let json = ctl.state_json();
    assert_eq!(
        Settings::from_state_json(&json)
            .unwrap()
            .param(ParamId::OutputGain),
        -4.
    );
    ctl.set_master_gain_db(-12.);
    ctl.set_state_json(&json).unwrap();
    assert_eq!(ctl.param(ParamId::OutputGain), -4.);
}

#[test]
fn short_loops_start_on_the_latest_ready_seat_and_parameters() {
    let (ctl, mut p) = create(scene("club"), config(true)).unwrap();
    ctl.set_offline(true);
    let mut x = vec![0.; 3072];
    x[0] = 0.5;
    let old = run(&mut p, &x);
    ctl.set_param(ParamId::ListenerY, 0.).unwrap();
    assert!(ctl.wait_simulated(Duration::ZERO));
    ctl.request_reset();
    let first = run(&mut p, &x);
    assert!(ctl.is_current());
    assert_ne!(first, old);
    for _ in 0..40 {
        p.reset();
        assert_eq!(first, run(&mut p, &x));
    }
    ctl.set_param(ParamId::Bypass, 1.).unwrap();
    for _ in 0..3 {
        ctl.request_reset();
        assert_eq!(run(&mut p, &x)[64], 0.5);
    }
    ctl.set_param(ParamId::Bypass, 0.).unwrap();
    ctl.set_master_gain_db(-6.);
    p.reset();
    let quieter = run(&mut p, &x);
    assert!(quieter
        .iter()
        .zip(first)
        .all(|(a, b)| (a - b * 10f32.powf(-0.3)).abs() < 1e-6));
}

#[test]
fn reported_tail_covers_delayed_dry_after_update() {
    let mut cfg = config(true);
    cfg.max_ir_seconds = 0.5;
    cfg.dry_delay_samples = 28800;
    let (ctl, mut p) = create(scene("club"), cfg).unwrap();
    ctl.set_offline(true);
    let latency = p.latency_samples();
    assert_eq!(latency, 64);
    for wet in [100., 50., 0.] {
        ctl.set_param(ParamId::DryWet, wet).unwrap();
        ctl.set_param(ParamId::Yaw, wet).unwrap();
        p.reset();
        let tail = p.tail_samples();
        assert_eq!(tail, ctl.tail_samples() as usize);
        assert!(tail > 28800 + latency);
        let mut x = vec![0.; tail + 1000];
        x[0] = 0.5;
        let y = run(&mut p, &x);
        assert_eq!(y[28800 + latency], 0.5 * (1. - wet as f32 / 100.));
        assert!(y[tail..].iter().all(|x| x.abs() < 1e-6));
    }
}
