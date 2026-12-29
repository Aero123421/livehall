//! Real-time guarantees of the engine: no allocation on the audio thread (also
//! across impulse-response swaps), finite output for any input, and scene
//! updates from another thread while audio runs.

use livehall::{create, presets, EngineConfig, Vec3};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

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

fn noise(n: usize, seed: &mut u64) -> Vec<f32> {
    (0..n)
        .map(|_| {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((*seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.5
        })
        .collect()
}

#[test]
fn audio_thread_never_allocates_and_follows_scene_changes() {
    let fs = 48000.0;
    let mut scene = presets::preset("club").unwrap();
    scene.quality = livehall::acoustics::Quality::Draft;
    let (ctl, mut proc_) = create(scene, EngineConfig::new(fs)).unwrap();
    let mut seed = 1u64;
    let input = noise(fs as usize * 12, &mut seed);
    let mut out_l = vec![0f32; 4096];
    let mut out_r = vec![0f32; 4096];

    // Control thread: move the listener around while audio is running.
    let moves = std::thread::scope(|sc| {
        let mover = sc.spawn(|| {
            let mut k = 0;
            for i in 0..6 {
                let y = 8.0 + 2.0 * i as f64;
                ctl.set_listener(Vec3::new(0.5 * i as f64 - 1.0, y, 1.6), 10.0 * i as f64)
                    .unwrap();
                k += 1;
                // Guarantee one intermediate response before the burst. On
                // slower builds the simulator can coalesce all six moves.
                if i == 0 {
                    let deadline = Instant::now() + Duration::from_secs(30);
                    while !ctl.is_current() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    assert!(ctl.is_current(), "first seat change was never heard");
                } else {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            k
        });

        // "Audio thread": random block sizes, allocation tracking on.
        let mut pos = 0;
        let mut blk = 7usize;
        let mut generations = [0u64; 16];
        let mut n_gen = 0;
        let deadline = Instant::now() + Duration::from_secs(60);
        TRACK.with(|t| t.set(true));
        loop {
            // Keep processing until the final change is audible, even
            // when simulation takes longer than rendering the test input.
            if pos + 4096 >= input.len() {
                if (mover.is_finished() && ctl.is_current()) || Instant::now() >= deadline {
                    break;
                }
                pos = 0;
            }
            blk = (blk * 1103515245 + 12345) % 1024 + 1;
            let (a, b) = (&input[pos..pos + blk], &input[pos..pos + blk]);
            ctl.set_master_gain_db(-3.0);
            proc_.process(a, b, &mut out_l[..blk], &mut out_r[..blk]);
            for v in out_l[..blk].iter().chain(out_r[..blk].iter()) {
                assert!(v.is_finite());
            }
            let g = proc_.active_generation();
            if (n_gen == 0 || generations[n_gen - 1] != g) && n_gen < generations.len() {
                generations[n_gen] = g;
                n_gen += 1;
            }
            pos += blk;
            // pace roughly like a real-time stream (10x faster)
            if pos % 48_000 < blk {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        TRACK.with(|t| t.set(false));
        // Several impulse-response swaps happened while allocations were tracked.
        assert!(
            n_gen >= 3,
            "only {n_gen} generations heard: {:?}",
            &generations[..n_gen]
        );
        mover.join().unwrap()
    });
    assert_eq!(moves, 6);
    assert_eq!(ALLOCS.load(Ordering::SeqCst), 0, "audio thread allocated");

    // The last scene must be heard while tracking is still active.
    assert!(
        ctl.is_current(),
        "processor never switched to the newest response"
    );
    assert!(ctl.last_error().is_none());
    assert_eq!(ctl.settings().param(livehall::ParamId::OutputGain), -3.);
    // Reset with an offered response, including its return via the mailbox.
    ctl.set_param(livehall::ParamId::Yaw, 62.).unwrap();
    assert!(ctl.wait_simulated(Duration::from_secs(60)));
    TRACK.with(|t| t.set(true));
    proc_.reset();
    ctl.request_reset();
    proc_.process(
        &input[..128],
        &input[..128],
        &mut out_l[..128],
        &mut out_r[..128],
    );
    TRACK.with(|t| t.set(false));
    assert!(ctl.is_current());
    assert_eq!(ALLOCS.load(Ordering::SeqCst), 0);
}

#[test]
fn hostile_input_and_invalid_scenes() {
    let fs = 44100.0;
    let mut scene = presets::preset("club").unwrap();
    scene.quality = livehall::acoustics::Quality::Draft;
    let (ctl, mut p) = create(scene, EngineConfig::new(fs)).unwrap();
    let mut x = vec![0f32; 1000];
    for (i, v) in x.iter_mut().enumerate() {
        *v = match i % 5 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => 1e30,
            3 => -1e-42,
            _ => 0.3,
        };
    }
    let mut l = vec![0f32; 1000];
    let mut r = vec![0f32; 1000];
    p.process(&x, &x, &mut l, &mut r);
    let ceiling = 10f32.powf(-1.0 / 20.0);
    assert!(l
        .iter()
        .chain(r.iter())
        .all(|v| v.is_finite() && v.abs() <= ceiling));
    // Invalid updates are rejected synchronously and do not disturb the engine.
    assert!(ctl.set_listener(Vec3::new(1e9, 0.0, 0.0), 0.0).is_err());
    assert!(ctl
        .set_listener(Vec3::new(f64::NAN, 5.0, 1.6), 0.0)
        .is_err());
    assert!(ctl.update(|s| s.rig.main.trim_height = 50.0).is_err());
    assert!(ctl.last_error().is_none());
    // Mismatched slice lengths are clamped, not a panic.
    p.process(&x[..10], &x[..20], &mut l[..30], &mut r[..15]);
    assert_eq!(p.latency_samples(), 64);
}

#[test]
fn offline_render_has_tail_and_is_deterministic() {
    let fs = 48000.0;
    let mut scene = presets::preset("hall").unwrap();
    scene.quality = livehall::acoustics::Quality::Draft;
    let mut x = vec![0f32; 4800];
    x[0] = 0.5;
    let (l1, r1, info) = livehall::render_offline(&scene, fs, &x, &x, false).unwrap();
    let (l2, _, _) = livehall::render_offline(&scene, fs, &x, &x, false).unwrap();
    assert_eq!(l1, l2, "bit-identical results");
    assert!(l1.len() >= x.len() + (info.ir_seconds * fs) as usize - 1);
    let e: f32 = l1.iter().chain(r1.iter()).map(|v| v * v).sum();
    assert!(e > 0.0 && e.is_finite());
}
