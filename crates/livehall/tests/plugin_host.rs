//! The engine as a plug-in host would drive it: arbitrary block sizes,
//! multi-channel buses, parameter automation, bypass, state save/restore,
//! transport resets and reproducible offline bounces.

use livehall::acoustics::Quality;
use livehall::params::{listener_from_params, listener_to_params};
use livehall::{
    create, presets, Controller, EngineConfig, InputLayout, OutputLayout, ParamCost, ParamId,
    Processor, Scene, PARAMS,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if TRACK.with(|t| t.get()) {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if TRACK.with(|t| t.get()) {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if TRACK.with(|t| t.get()) {
            ALLOCS.fetch_add(1, Ordering::SeqCst);
        }
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static GLOBAL: Counting = Counting;

const FS: f64 = 48000.0;

fn club() -> Scene {
    let mut s = presets::preset("club").unwrap();
    s.quality = Quality::Draft;
    s
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.5
    }
}

fn engine(inputs: InputLayout, outputs: OutputLayout, limiter: bool) -> (Controller, Processor) {
    let mut cfg = EngineConfig::new(FS).with_layout(inputs, outputs);
    cfg.limiter = limiter;
    create(club(), cfg).unwrap()
}

/// Process `x` (one vector per input) in blocks of varying size.
fn run(p: &mut Processor, x: &[Vec<f32>], outputs: usize, rng: &mut Lcg) -> Vec<Vec<f32>> {
    let n = x[0].len();
    let mut y = vec![vec![0f32; n]; outputs];
    let mut pos = 0;
    while pos < n {
        let len = (1 + (rng.next().abs() * 4000.0) as usize).min(n - pos);
        let ins: Vec<&[f32]> = x.iter().map(|c| &c[pos..pos + len]).collect();
        let mut outs: Vec<&mut [f32]> = y.iter_mut().map(|c| &mut c[pos..pos + len]).collect();
        p.process_multi(&ins, &mut outs);
        pos += len;
    }
    y
}

#[test]
fn automated_multichannel_session_never_allocates_on_the_audio_thread() {
    // The largest layout: left, right and subwoofer send in, ambisonics out.
    let (ctl, mut p) = engine(InputLayout::StereoSub, OutputLayout::Ambisonics, true);
    assert_eq!((p.input_channels(), p.output_channels()), (3, 4));
    let mut rng = Lcg(5);
    let x: Vec<Vec<f32>> = (0..3)
        .map(|_| (0..FS as usize * 8).map(|_| rng.next()).collect())
        .collect();
    let mut y = vec![vec![0f32; 2048]; 4];
    let first = p.active_generation();
    std::thread::scope(|sc| {
        // The host's main thread: automation, a state round trip, a reset.
        let host = sc.spawn(|| {
            for k in 0..10 {
                let t = k as f64 / 9.0;
                ctl.set_param(ParamId::ListenerX, -0.8 + 1.6 * t).unwrap();
                ctl.set_param(ParamId::Yaw, -60.0 + 120.0 * t).unwrap();
                ctl.set_param(ParamId::ReverbLevel, -6.0 * t).unwrap();
                ctl.set_param(ParamId::OutputGain, -3.0 * t).unwrap();
                ctl.set_param(ParamId::DryWet, 100.0 - 50.0 * t).unwrap();
                ctl.set_param(ParamId::Bypass, (k == 4) as u8 as f64)
                    .unwrap();
                if k == 6 {
                    let state = ctl.state_json();
                    ctl.set_state_json(&state).unwrap();
                    ctl.request_reset();
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            assert!(ctl.wait_simulated(Duration::from_secs(60)));
        });
        // The audio thread.
        let mut pos = 0;
        let n = x[0].len();
        while pos < n {
            let len = (1 + (rng.next().abs() * 4000.0) as usize)
                .min(n - pos)
                .min(2048);
            let ins: [&[f32]; 3] = std::array::from_fn(|c| &x[c][pos..pos + len]);
            let mut it = y.iter_mut();
            let mut outs: [&mut [f32]; 4] = std::array::from_fn(|_| &mut it.next().unwrap()[..len]);
            TRACK.with(|t| t.set(true));
            p.process_multi(&ins, &mut outs);
            TRACK.with(|t| t.set(false));
            for o in outs.iter() {
                assert!(
                    o.iter().all(|v| v.is_finite() && v.abs() <= 0.8913),
                    "limiter ceiling −1 dBFS"
                );
            }
            pos += len;
            // Roughly real time, so that the simulations land in between.
            std::thread::sleep(Duration::from_micros(len as u64 * 12));
        }
        host.join().unwrap();
    });
    assert_eq!(
        ALLOCS.load(Ordering::SeqCst),
        0,
        "allocations on the audio thread"
    );
    assert!(p.active_generation() > first, "the automation was heard");
    let m = ctl.meters();
    assert!(
        m.peak.iter().all(|v| *v > 0.0),
        "all four channels carry signal: {:?}",
        m.peak
    );
    assert!(m.gain_reduction_db <= 0.0);
    assert_eq!(ctl.meters().peak, [0.0; 4], "meters restart after a read");
    assert!(ctl.last_error().is_none());
}

#[test]
fn bypass_is_the_input_delayed_by_the_reported_latency() {
    for limiter in [true, false] {
        let (ctl, mut p) = engine(InputLayout::Stereo, OutputLayout::Receiver, limiter);
        let latency = p.latency_samples();
        assert_eq!(latency, if limiter { 64 } else { 0 });
        assert_eq!(latency, ctl.latency_samples());
        ctl.set_param(ParamId::Bypass, 1.0).unwrap();
        let mut rng = Lcg(11);
        let x: Vec<Vec<f32>> = (0..2)
            .map(|_| (0..96000).map(|_| rng.next()).collect())
            .collect();
        let y = run(&mut p, &x, 2, &mut rng);
        // After the 20 ms smoothing has settled (1 s in): exact pass-through.
        for c in 0..2 {
            let err = (48000..96000).fold(0f32, |m, t| m.max((y[c][t] - x[c][t - latency]).abs()));
            assert!(err < 1e-5, "limiter {limiter}, channel {c}: {err}");
        }
        // Entering and leaving bypass is click-free: with a slow sine going
        // through, no sample-to-sample step is larger than the tone's own.
        p.reset();
        let tone: Vec<f32> = (0..96000).map(|t| 0.2 * (t as f32 * 0.02).sin()).collect();
        let mut z = vec![Vec::new(); 2];
        for (k, part) in tone.chunks(24000).enumerate() {
            ctl.set_param(ParamId::Bypass, (k % 2) as f64).unwrap();
            let y = run(&mut p, &[part.to_vec(), part.to_vec()], 2, &mut rng);
            for (zc, yc) in z.iter_mut().zip(y) {
                zc.extend(yc);
            }
        }
        let step = z[0]
            .windows(2)
            .fold(0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(step < 0.02, "largest sample-to-sample step {step}");
    }
}

#[test]
fn dry_wet_mixes_and_layouts_place_the_dry_signal() {
    // Mono in, mono out, half dry: the dry half is half the input.
    let (ctl, mut p) = engine(InputLayout::Mono, OutputLayout::Mono, false);
    ctl.set_param(ParamId::Bypass, 1.0).unwrap();
    let mut rng = Lcg(3);
    let x = vec![(0..72000).map(|_| rng.next()).collect::<Vec<f32>>()];
    let y = run(&mut p, &x, 1, &mut rng);
    let err = (48000..72000).fold(0f32, |m, t| m.max((y[0][t] - x[0][t]).abs()));
    assert!(err < 1e-5);
    // Surplus output channels are cleared, missing inputs are silence.
    let mut a = vec![1f32; 256];
    let mut b = vec![1f32; 256];
    p.process_multi(&[], &mut [&mut a, &mut b]);
    assert!(b.iter().all(|v| *v == 0.0));
    // Stereo in, ambisonics out: the bypassed programme sits in front (W, X).
    let (ctl, mut p) = engine(InputLayout::Stereo, OutputLayout::Ambisonics, false);
    ctl.set_param(ParamId::Bypass, 1.0).unwrap();
    let xs = vec![x[0].clone(), x[0].clone()];
    let y = run(&mut p, &xs, 4, &mut rng);
    for (c, want) in [(0, 1.0), (1, 0.0), (2, 0.0), (3, 1.0)] {
        let err = (48000..72000).fold(0f32, |m, t| m.max((y[c][t] - want * x[0][t]).abs()));
        assert!(err < 1e-5, "ambisonic channel {c}");
    }
}

#[test]
fn offline_bounce_is_reproducible_sample_for_sample() {
    let bounce = |automate: bool| -> Vec<Vec<f32>> {
        let (ctl, mut p) = engine(InputLayout::Stereo, OutputLayout::Receiver, true);
        ctl.set_offline(true);
        let mut rng = Lcg(21);
        let x: Vec<Vec<f32>> = (0..2)
            .map(|_| (0..48000).map(|_| rng.next()).collect())
            .collect();
        let mut y = vec![vec![0f32; 48000]; 2];
        for (k, start) in (0..48000).step_by(1024).enumerate() {
            let end = (start + 1024).min(48000);
            if automate && k % 8 == 3 {
                // Returns only when the new response is ready.
                ctl.set_param(ParamId::ListenerY, 0.2 + 0.01 * k as f64)
                    .unwrap();
                ctl.set_param(ParamId::Yaw, k as f64).unwrap();
                assert!(ctl.wait_simulated(Duration::ZERO));
            }
            let ins: Vec<&[f32]> = x.iter().map(|c| &c[start..end]).collect();
            let mut outs: Vec<&mut [f32]> = y.iter_mut().map(|c| &mut c[start..end]).collect();
            p.process_multi(&ins, &mut outs);
        }
        y
    };
    let (a, b, still) = (bounce(true), bounce(true), bounce(false));
    assert_eq!(a, b, "two bounces of the same automation differ");
    assert_ne!(a, still, "the automation changed nothing");
}

#[test]
fn state_round_trip_old_scenes_and_future_versions() {
    let (a, _pa) = engine(InputLayout::Stereo, OutputLayout::Receiver, true);
    a.set_param(ParamId::OutputGain, -4.5).unwrap();
    a.set_param(ParamId::DryWet, 80.0).unwrap();
    a.set_param(ParamId::ListenerX, 0.3).unwrap();
    a.set_param(ParamId::ListenerY, 0.7).unwrap();
    a.set_param(ParamId::SubsLevel, -60.0).unwrap();
    let state = a.state_json();
    let (b, _pb) = engine(InputLayout::Mono, OutputLayout::Mono, false);
    b.set_state_json(&state).unwrap();
    assert_eq!(b.scene(), a.scene());
    for p in PARAMS {
        assert!((a.param(p.id) - b.param(p.id)).abs() < 1e-4, "{}", p.key);
    }
    assert!((b.param(ParamId::OutputGain) + 4.5).abs() < 1e-3);
    assert!(
        a.scene().mix.subs_db <= -120.0,
        "the bottom of the range mutes the bus"
    );

    // A scene that leaves the bus levels out loads, alone or in a state.
    let mut bare: serde_json::Value = serde_json::from_str(&a.scene().to_json()).unwrap();
    let mix = bare["mix"].as_object_mut().unwrap();
    assert!(mix.remove("tops_db").is_some() && mix.remove("subs_db").is_some());
    b.set_state_json(&bare.to_string()).unwrap();
    assert_eq!(b.scene().mix.subs_db, 0.0);
    let wrapped = serde_json::json!({"format": "livehall-state", "version": livehall::STATE_VERSION, "scene": bare});
    b.set_state_json(&wrapped.to_string()).unwrap();
    assert_eq!(
        b.param(ParamId::DryWet),
        100.0,
        "missing fields take their defaults"
    );

    // States of another version, other formats and nonsense change nothing.
    let before = b.state_json();
    let mut future: serde_json::Value = serde_json::from_str(&state).unwrap();
    future["version"] = 999.into();
    for bad in [
        future.to_string(),
        r#"{"format": "something-else", "version": 1}"#.to_string(),
        "not json".to_string(),
        "{}".to_string(),
    ] {
        assert!(b.set_state_json(&bad).is_err(), "{bad}");
    }
    assert_eq!(b.state_json(), before);
}

#[test]
fn every_parameter_accepts_its_whole_range() {
    let (ctl, _p) = engine(InputLayout::Stereo, OutputLayout::Receiver, true);
    for (index, p) in PARAMS.iter().enumerate() {
        assert_eq!(p.id as usize, index, "ids are indices");
        assert_eq!(ParamId::from_index(index as u32), Some(p.id));
        assert_eq!(ParamId::from_key(p.key), Some(p.id));
        assert!(
            p.min < p.max && (p.min..=p.max).contains(&p.default),
            "{}",
            p.key
        );
        assert!(!p.id.format(p.default).is_empty());
        for v in [p.min, p.max, p.default, 0.5 * (p.min + p.max)] {
            ctl.set_param(p.id, v)
                .unwrap_or_else(|e| panic!("{} = {v}: {e}", p.key));
            let back = ctl.param(p.id);
            let tol = if p.cost == ParamCost::RealTime {
                1e-3
            } else {
                1e-9
            };
            // On/off parameters snap; the bottom of a bus level switches the
            // bus off and reads as the minimum.
            let want = if p.stepped { v.round() } else { v };
            assert!(
                (back - want).abs() <= tol * (1.0 + v.abs()),
                "{}: set {v}, read {back}",
                p.key
            );
            assert!((p.id.denormalize(p.id.normalize(v)) - want).abs() < 1e-9);
        }
        // Out-of-range values are clamped, non-finite ones refused.
        ctl.set_param(p.id, p.max + 1000.0).unwrap();
        assert_eq!(ctl.param(p.id), p.max);
        assert!(ctl.set_param(p.id, f64::NAN).is_err());
        ctl.set_param(p.id, p.default).unwrap();
    }
    assert_eq!(ParamId::from_index(PARAMS.len() as u32), None);
    assert!(ctl.wait_simulated(Duration::from_secs(120)));
    assert!(ctl.last_error().is_none(), "{:?}", ctl.last_error());
}

#[test]
fn position_parameters_always_give_a_seat_inside_the_venue() {
    let library = livehall::VenueLibrary::builtin();
    for name in library.ids() {
        let scene = library.scene(name).unwrap();
        for ix in -4..=4 {
            for iy in 0..=8 {
                for h in [0.8, 1.6, 2.2] {
                    let (x, y) = (ix as f64 / 4.0, iy as f64 / 8.0);
                    let p = listener_from_params(&scene, x, y, h)
                        .unwrap_or_else(|| panic!("{name}: no position for {x}, {y}, {h}"));
                    let mut s = scene.clone();
                    s.listener.position = p;
                    s.validate()
                        .unwrap_or_else(|e| panic!("{name} at {x}, {y}, {h}: {e}"));
                }
            }
        }
        // Where nothing had to be pulled inside, the mapping is invertible.
        let p = listener_from_params(&scene, 0.1, 0.3, 1.6).unwrap();
        let mut s = scene.clone();
        s.listener.position = p;
        let (x, y, h) = listener_to_params(&s);
        assert!(
            (x - 0.1).abs() < 1e-9 && (y - 0.3).abs() < 1e-9 && (h - 1.6).abs() < 1e-9,
            "{name}"
        );
    }
}

#[test]
fn tail_reset_and_64_bit_processing() {
    let (ctl, mut p) = engine(InputLayout::Stereo, OutputLayout::Receiver, false);
    let tail = p.tail_samples();
    assert_eq!(tail as u64, ctl.tail_samples());
    assert!(tail > 24000, "the club rings for more than half a second");
    let mut rng = Lcg(8);
    // An impulse, then silence: nothing is left after the reported tail.
    let mut x = vec![vec![0f32; tail + 9600]; 2];
    x[0][0] = 1.0;
    x[1][0] = 1.0;
    let y = run(&mut p, &x, 2, &mut rng);
    let peak = y[0].iter().fold(0f32, |m, v| m.max(v.abs()));
    let rest = y[0][tail..].iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(
        peak > 1e-3 && rest < 1e-6 * peak,
        "peak {peak}, after the tail {rest}"
    );
    // Reset in the middle of the tail: silence at once.
    let y = run(
        &mut p,
        &[x[0][..4800].to_vec(), x[1][..4800].to_vec()],
        2,
        &mut rng,
    );
    assert!(y[0][2400..].iter().any(|v| v.abs() > 1e-4));
    p.reset();
    let y = run(&mut p, &[vec![0f32; 4800], vec![0f32; 4800]], 2, &mut rng);
    assert!(y.iter().flatten().all(|v| *v == 0.0), "ringing after reset");
    // 64-bit buffers give the 32-bit result (from the same starting state).
    p.reset();
    let noise: Vec<f32> = (0..3000).map(|_| rng.next()).collect();
    let mut y32 = vec![vec![0f32; 3000]; 2];
    {
        let mut outs: Vec<&mut [f32]> = y32.iter_mut().map(|c| &mut c[..]).collect();
        p.process_multi(&[&noise, &noise], &mut outs);
    }
    p.reset();
    let noise64: Vec<f64> = noise.iter().map(|v| *v as f64).collect();
    let mut y64 = vec![vec![0f64; 3000]; 2];
    {
        let mut outs: Vec<&mut [f64]> = y64.iter_mut().map(|c| &mut c[..]).collect();
        p.process_multi_f64(&[&noise64, &noise64], &mut outs);
    }
    for c in 0..2 {
        assert!(y32[c].iter().zip(&y64[c]).all(|(a, b)| *a as f64 == *b));
    }
}
