//! A finished, loud piece of music through the engine (0.4.2).
//!
//! Up to 0.4.1 the engine had only met its own test track, whose peaks stand
//! 15 dB above its average level. A loud commercial master is 8 to 12 dB
//! louder than that at the same peak level; a venue adds level on top, and
//! near the stage of a big venue the output limiter, meant for the odd peak,
//! worked most of the time. The programme below is synthetic (a kick on
//! every beat, a bass line, chords and hi-hats, driven into a soft clipper)
//! and has the statistics of such a master: an average level about 9 dB
//! below its peaks, which are at −0.3 dBFS.

use livehall::acoustics::scene::Quality;
use livehall::render::limiter::Timing;
use livehall::{
    create, fit_to_ceiling, limit, limit_with, presets, render_offline, render_offline_layout,
    EngineConfig, InputLayout, OutputLayout, Scene,
};

const FS: f64 = 48000.0;
const CEILING_DB: f32 = -1.0;

fn db(v: f32) -> f32 {
    20.0 * v.max(1e-12).log10()
}

fn peak(ch: &[Vec<f32>]) -> f32 {
    ch.iter().flatten().fold(0f32, |m, v| m.max(v.abs()))
}

fn rms(ch: &[Vec<f32>]) -> f32 {
    let n = ch.iter().map(|c| c.len()).sum::<usize>().max(1);
    let sum: f64 = ch.iter().flatten().map(|&v| (v as f64) * (v as f64)).sum();
    (sum / n as f64).sqrt() as f32
}

/// `seconds` of a loud master, stereo, bass and kick in the middle.
fn master(seconds: f64) -> Vec<Vec<f32>> {
    let n = (seconds * FS) as usize;
    let fs = FS as f32;
    let two_pi = 2.0 * std::f32::consts::PI;
    let beat = (60.0 / 128.0 * fs) as usize;
    let mut seed = 0x2545_f491u32;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let (mut l, mut r) = (vec![0f32; n], vec![0f32; n]);
    let roots = [55.0f32, 55.0, 65.41, 49.0];
    let (mut low, mut hat_lp) = (0f32, 0f32);
    for i in 0..n {
        let t = i as f32 / fs;
        let in_beat = (i % beat) as f32 / fs;
        let root = roots[(i / (4 * beat)) % 4];
        // Kick: a sine that falls from 115 Hz to 55 Hz.
        let kick = (two_pi * (55.0 * in_beat + 60.0 * (1.0 - (-30.0 * in_beat).exp()) / 30.0))
            .sin()
            * (-9.0 * in_beat).exp();
        // Bass: a square wave through a low-pass.
        let square = if (root * t).fract() < 0.5 { 1.0 } else { -1.0 };
        low += 0.04 * (square - low);
        // Chords: three partials to each side.
        let chord = |k: f32| (two_pi * root * k * t).sin();
        let left = chord(2.0) + chord(3.0) + chord(5.04);
        let right = chord(2.52) + chord(4.0) + chord(6.0);
        // Hi-hat on the off-beat.
        let off = ((i + beat / 2) % beat) as f32 / fs;
        let white = noise();
        hat_lp += 0.5 * (white - hat_lp);
        let hat = (white - hat_lp) * (-60.0 * off).exp();
        l[i] = 0.9 * kick + 0.45 * low + 0.10 * left + 0.25 * hat;
        r[i] = 0.9 * kick + 0.45 * low + 0.10 * right + 0.2 * hat;
    }
    // Mastering: into a soft clipper, peaks to -0.3 dBFS.
    let p = l.iter().chain(r.iter()).fold(0f32, |m, v| m.max(v.abs()));
    for v in l.iter_mut().chain(r.iter_mut()) {
        *v = (1.1 * *v / p).tanh();
    }
    let p = l.iter().chain(r.iter()).fold(0f32, |m, v| m.max(v.abs()));
    let g = 10f32.powf(-0.3 / 20.0) / p;
    l.iter_mut().chain(r.iter_mut()).for_each(|v| *v *= g);
    vec![l, r]
}

fn scene(venue: &str, seat: &str) -> Scene {
    let mut s = presets::preset(venue).unwrap();
    s.quality = Quality::Draft;
    s.listener.position = presets::seat_position(&s, seat).unwrap();
    s
}

fn render(venue: &str, seat: &str, x: &[Vec<f32>], limiter: bool) -> Vec<Vec<f32>> {
    let refs: Vec<&[f32]> = x.iter().map(|c| &c[..]).collect();
    render_offline_layout(
        &scene(venue, seat),
        FS,
        InputLayout::Stereo,
        OutputLayout::Receiver,
        &refs,
        limiter,
    )
    .unwrap()
    .0
}

/// The loud master of the tests, with what makes it one checked: peaks at
/// −0.3 dBFS and an average level 7.5 to 11 dB below full scale.
fn loud_master(seconds: f64) -> Vec<Vec<f32>> {
    let x = master(seconds);
    let (p, r) = (db(peak(&x)), db(rms(&x)));
    assert!((p + 0.3).abs() < 0.01, "peak {p} dBFS");
    assert!((-11.0..=-7.5).contains(&r), "average level {r} dBFS");
    x
}

/// The gain a limiter applied, sample by sample, from the rendering before
/// and after (the channels are linked: one gain for both). `None` where the
/// rendering is too quiet to tell.
fn applied_gain(raw: &[Vec<f32>], limited: &[Vec<f32>]) -> Vec<Option<f32>> {
    (0..raw[0].len())
        .map(|i| {
            let c = if raw[0][i].abs() >= raw[1][i].abs() {
                0
            } else {
                1
            };
            (raw[c][i].abs() > 1e-3).then(|| limited[c][i] / raw[c][i])
        })
        .collect()
}

fn highest_db(gain: &[Option<f32>], from: f64, to: f64) -> f32 {
    let (a, b) = ((from * FS) as usize, (to * FS) as usize);
    db(gain[a..b.min(gain.len())]
        .iter()
        .flatten()
        .fold(0f32, |m, &v| m.max(v)))
}

#[test]
fn fitting_changes_the_level_and_nothing_else() {
    let x = loud_master(8.0);
    let raw = render("arena", "front", &x, false);
    // The reason for all of this: near the stage of a big venue the
    // rendering of a loud master peaks several dB over full scale.
    assert!(
        db(peak(&raw)) > 2.0,
        "arena, front: {} dBFS",
        db(peak(&raw))
    );
    let mut fitted = raw.clone();
    let gain_db = fit_to_ceiling(&mut fitted, CEILING_DB);
    assert!(gain_db < -2.0, "gain {gain_db} dB");
    assert!(peak(&fitted) <= 10f32.powf(CEILING_DB / 20.0));
    assert!((db(peak(&fitted)) - CEILING_DB).abs() < 1e-3);
    let g = 10f32.powf(gain_db / 20.0);
    for (a, b) in raw.iter().flatten().zip(fitted.iter().flatten()) {
        assert!((a * g - b).abs() <= 1e-6 * a.abs().max(1.0), "{a} {b}");
    }
    // The gain it reports is the level it took away.
    assert!((db(rms(&fitted)) - db(rms(&raw)) - gain_db).abs() < 1e-3);
    // A rendering under the ceiling is not touched, and never turned up.
    let quiet: Vec<Vec<f32>> = raw
        .iter()
        .map(|c| c.iter().map(|v| 0.1 * v).collect())
        .collect();
    let mut same = quiet.clone();
    assert_eq!(fit_to_ceiling(&mut same, CEILING_DB), 0.0);
    assert_eq!(same, quiet);
    // Samples that are not numbers do not decide the level.
    let mut odd = vec![vec![0.5f32, f32::NAN, -2.0, f32::INFINITY]];
    let g = fit_to_ceiling(&mut odd, -6.0);
    assert!((g - (-6.0 - db(2.0))).abs() < 1e-3, "{g}");
    assert_eq!(odd[0][1], 0.0);
    assert_eq!(odd[0][3], 0.0);
    assert!(odd[0].iter().all(|v| v.abs() <= 10f32.powf(-6.0 / 20.0)));
}

#[test]
fn the_limiter_on_a_loud_rendering() {
    let x = loud_master(12.0);
    let raw = render("arena", "front", &x, false);
    let ceiling = 10f32.powf(CEILING_DB / 20.0);
    let needed = db(peak(&raw)) - CEILING_DB;
    assert!(needed > 3.0, "the limiter has {needed} dB to do");
    let mut limited = raw.clone();
    let report = limit(&mut limited, FS, CEILING_DB);
    assert!(peak(&limited) <= ceiling);
    assert_eq!(limited[0].len(), raw[0].len());
    // It takes away what the highest peak needs, and no more.
    assert!(
        (-report.max_reduction_db - needed).abs() < 0.1,
        "reduction {} dB, needed {needed} dB",
        report.max_reduction_db
    );
    assert!(report.active > 0.5, "active {}", report.active);
    // The deep part of it (more than 1 dB) is a part of the time it works.
    assert!(
        report.deep > 0.0 && report.deep <= report.active,
        "deep {} of {}",
        report.deep,
        report.active
    );

    // The same rendering through the limiter with the hold alone (no slow
    // stage) and through the limiter of 0.4.1 (neither).
    let with = |timing: Timing| {
        let mut y = raw.clone();
        limit_with(&mut y, FS, CEILING_DB, timing);
        applied_gain(&raw, &y)
    };
    let new = applied_gain(&raw, &limited);
    let hold_only = with(Timing {
        sustain_s: f32::INFINITY,
        ..Timing::default()
    });
    let classic = with(Timing::classic(0.08));

    // The hold: the gain of a sample is never above what any sample of the
    // 25 ms before it needed. Without it (0.4.1) the gain comes back
    // between the half-waves of the bass.
    let hold = (0.025 * FS) as usize;
    let need: Vec<f32> = (0..raw[0].len())
        .map(|i| ceiling / raw[0][i].abs().max(raw[1][i].abs()).max(ceiling))
        .collect();
    let breaks = |gain: &[Option<f32>]| {
        (hold..gain.len())
            .step_by(7)
            .filter(|&i| {
                let lowest = need[i - hold..=i].iter().fold(1f32, |m, &v| m.min(v));
                gain[i].is_some_and(|g| g > lowest * (1.0 + 1e-4))
            })
            .count()
    };
    assert_eq!(breaks(&new), 0);
    assert_eq!(breaks(&hold_only), 0);
    assert!(breaks(&classic) > 100, "{}", breaks(&classic));

    // The slow stage: it only ever adds reduction to what the hold alone
    // does, and it keeps a part of it between the kicks, so the level comes
    // back less far.
    for (a, b) in new.iter().zip(&hold_only) {
        if let (Some(a), Some(b)) = (a, b) {
            assert!(*a <= b * (1.0 + 1e-4), "{a} {b}");
        }
    }
    let (kept, let_go) = (
        highest_db(&new, 6.0, 11.5),
        highest_db(&hold_only, 6.0, 11.5),
    );
    println!("highest gain between the kicks: {kept:.2} dB, with the hold alone {let_go:.2} dB");
    assert!(kept < let_go - 1.0, "{kept} dB, hold alone {let_go} dB");
}

#[test]
fn the_engine_limits_as_the_offline_limiter_does() {
    // `limit` over a finished rendering is what the real-time engine does
    // to its output, whatever the block size.
    let x = loud_master(3.0);
    let s = scene("hall", "front");
    let raw = render("hall", "front", &x, false);
    assert!(db(peak(&raw)) > CEILING_DB + 1.0);
    let mut offline = raw.clone();
    limit(&mut offline, FS, CEILING_DB);
    let n = raw[0].len();
    for block in [1usize, 64, 250, 1000] {
        let (_ctl, mut engine) = create(s.clone(), EngineConfig::new(FS)).unwrap();
        let latency = engine.latency_samples();
        let total = n + latency;
        let (mut l, mut r) = (vec![0f32; total], vec![0f32; total]);
        let input = |c: usize, from: usize, to: usize| -> Vec<f32> {
            (from..to)
                .map(|k| x[c].get(k).copied().unwrap_or(0.0))
                .collect()
        };
        let mut i = 0;
        while i < total {
            let e = (i + block).min(total);
            engine.process(&input(0, i, e), &input(1, i, e), &mut l[i..e], &mut r[i..e]);
            i = e;
        }
        assert_eq!(&l[latency..], &offline[0][..], "block {block}");
        assert_eq!(&r[latency..], &offline[1][..], "block {block}");
    }
    // And `render_offline` with its limiter on is that same `limit`.
    let (l, r, _) = render_offline(&s, FS, &x[0], &x[1], true).unwrap();
    assert_eq!(l, offline[0]);
    assert_eq!(r, offline[1]);
}

#[test]
fn a_rendering_under_the_ceiling_passes_the_limiter_bit_for_bit() {
    let x: Vec<Vec<f32>> = master(3.0)
        .iter()
        .map(|c| c.iter().map(|v| 0.05 * v).collect())
        .collect();
    let raw = render("club", "foh", &x, false);
    assert!(db(peak(&raw)) < CEILING_DB - 6.0);
    let mut limited = raw.clone();
    let report = limit(&mut limited, FS, CEILING_DB);
    assert_eq!(limited, raw);
    assert_eq!(report.max_reduction_db, 0.0);
    assert_eq!(report.active, 0.0);
    assert_eq!(report.deep, 0.0);
    assert_eq!(render("club", "foh", &x, true), raw);
}
