//! Input and output layouts: mono / stereo / stereo + subwoofer send in,
//! two-channel receiver / mono / first-order ambisonics out, bus levels.

use livehall_acoustics::metrics::octave_filter;
use livehall_acoustics::presets::preset;
use livehall_acoustics::{
    InputLayout, IrSet, OutputLayout, Quality, ReceiverKind, Scene, Simulator,
};

const FS: f64 = 48000.0;

fn scene(name: &str) -> Scene {
    let mut s = preset(name).unwrap();
    s.quality = Quality::Draft;
    s
}

fn run(s: &Scene, i: InputLayout, o: OutputLayout) -> IrSet {
    Simulator::new(FS).simulate_layout(s, i, o).unwrap()
}

fn max_diff(a: &[f32], b: impl Iterator<Item = f32>) -> f32 {
    let peak = a.iter().fold(0f32, |m, v| m.max(v.abs()));
    a.iter().zip(b).fold(0f32, |m, (x, y)| m.max((x - y).abs())) / peak
}

fn dot(a: &[f32], b: &[f32], from: usize, to: usize) -> f64 {
    a[from..to]
        .iter()
        .zip(&b[from..to])
        .map(|(x, y)| *x as f64 * *y as f64)
        .sum()
}

fn band_db(x: &[f32], center: f64) -> f64 {
    let pad = (0.3 * FS) as usize;
    let mut p = vec![0.0; x.len() + 2 * pad];
    for (d, v) in p[pad..].iter_mut().zip(x) {
        *d = *v as f64;
    }
    let e: f64 = octave_filter(&p, FS, center).iter().map(|v| v * v).sum();
    10.0 * e.max(1e-300).log10()
}

#[test]
fn layouts_have_the_advertised_shape() {
    let s = scene("hall");
    for i in [
        InputLayout::Mono,
        InputLayout::Stereo,
        InputLayout::StereoSub,
    ] {
        for o in [
            OutputLayout::Receiver,
            OutputLayout::Mono,
            OutputLayout::Ambisonics,
        ] {
            let ir = run(&s, i, o);
            assert_eq!(ir.h.len(), i.channels());
            assert_eq!(
                (ir.info.inputs, ir.info.outputs),
                (i.channels(), o.channels())
            );
            assert_eq!(i.labels().len(), i.channels());
            assert_eq!(o.labels().len(), o.channels());
            let n = ir.len();
            assert!(n > 1000);
            for row in &ir.h {
                assert_eq!(row.len(), o.channels());
                for h in row {
                    assert_eq!(h.len(), n);
                    assert!(h.iter().all(|v| v.is_finite()));
                    assert!(h.iter().any(|v| *v != 0.0));
                }
            }
        }
    }
    assert_eq!(
        InputLayout::parse("stereo+sub"),
        Some(InputLayout::StereoSub)
    );
    assert_eq!(OutputLayout::parse("ambix"), Some(OutputLayout::Ambisonics));
    assert_eq!(OutputLayout::parse("7.1"), None);
}

#[test]
fn mono_and_subwoofer_send_are_consistent_with_stereo() {
    // The club has a wave-based low band: this also covers the room modes.
    let s = scene("club");
    let stereo = run(&s, InputLayout::Stereo, OutputLayout::Receiver);
    let mono = run(&s, InputLayout::Mono, OutputLayout::Receiver);
    let lrs = run(&s, InputLayout::StereoSub, OutputLayout::Receiver);
    for o in 0..2 {
        // Mono in = the same signal on both sides.
        let both = stereo.h[0][o]
            .iter()
            .zip(&stereo.h[1][o])
            .map(|(a, b)| a + b);
        assert!(max_diff(&mono.h[0][o], both) < 1e-5);
        // Stereo = line arrays + half of the subwoofer send on each side.
        for i in 0..2 {
            let rebuilt = lrs.h[i][o]
                .iter()
                .zip(&lrs.h[2][o])
                .map(|(t, sub)| t + 0.5 * sub);
            assert!(
                max_diff(&stereo.h[i][o], rebuilt) < 1e-4,
                "input {i}, output {o}"
            );
        }
        // The send carries the bass, the left/right inputs do not.
        let (sub, top) = (band_db(&lrs.h[2][o], 62.5), band_db(&lrs.h[0][o], 62.5));
        assert!(sub > top + 6.0, "63 Hz: sub {sub:.1} dB, tops {top:.1} dB");
        let (sub, top) = (band_db(&lrs.h[2][o], 1000.0), band_db(&lrs.h[0][o], 1000.0));
        assert!(sub < top - 30.0, "1 kHz: sub {sub:.1} dB, tops {top:.1} dB");
    }
}

#[test]
fn bus_levels_trim_and_mute() {
    let mut s = scene("hall");
    s.listener.receiver = ReceiverKind::Omni;
    let base = run(&s, InputLayout::Stereo, OutputLayout::Mono);
    s.mix.tops_db = -6.0;
    let trimmed = run(&s, InputLayout::Stereo, OutputLayout::Mono);
    let d = band_db(&trimmed.h[0][0], 2000.0) - band_db(&base.h[0][0], 2000.0);
    assert!(
        (d + 6.0).abs() < 0.05,
        "tops −6 dB changed 2 kHz by {d:.2} dB"
    );
    s.mix.tops_db = 0.0;
    s.mix.subs_db = -120.0;
    let no_subs = run(&s, InputLayout::Stereo, OutputLayout::Mono);
    let d = band_db(&no_subs.h[0][0], 50.0) - band_db(&base.h[0][0], 50.0);
    assert!(d < -6.0, "muting the subs changed 50 Hz by only {d:.1} dB");
    s.mix.subs_db = 30.0;
    assert!(s.validate().is_err());
}

#[test]
fn ambisonics_encodes_directions_and_a_diffuse_tail() {
    let mut s = scene("arena");
    let amb = run(&s, InputLayout::Stereo, OutputLayout::Ambisonics);
    let omni = run(&s, InputLayout::Stereo, OutputLayout::Mono);
    // W is the omnidirectional pressure.
    for i in 0..2 {
        assert!(max_diff(&amb.h[i][0], omni.h[i][0].iter().copied()) < 1e-5);
    }
    // Direct sound: the first 10 ms after the onset.
    let w = &amb.h[0][0];
    let peak = w.iter().fold(0f32, |m, v| m.max(v.abs()));
    let t0 = w.iter().position(|v| v.abs() > 0.1 * peak).unwrap();
    let (a, b) = (t0.saturating_sub(48), t0 + 480);
    let dir = |ir: &IrSet, i: usize, ch: usize| {
        dot(&ir.h[i][ch], &ir.h[i][0], a, b) / dot(&ir.h[i][0], &ir.h[i][0], a, b)
    };
    // Facing the stage: the left hang is on the left (Y > 0), the right hang
    // on the right, both in front (X > 0) and above (Z > 0).
    assert!(
        dir(&amb, 0, 1) > 0.05 && dir(&amb, 1, 1) < -0.05,
        "Y: {} {}",
        dir(&amb, 0, 1),
        dir(&amb, 1, 1)
    );
    assert!(dir(&amb, 0, 3) > 0.7 && dir(&amb, 1, 3) > 0.7, "X");
    assert!(dir(&amb, 0, 2) > 0.02 && dir(&amb, 1, 2) > 0.02, "Z");
    // Turn the head 90° to the right: the stage is now on the left.
    s.listener.yaw_deg = 90.0;
    let turned = run(&s, InputLayout::Stereo, OutputLayout::Ambisonics);
    assert!(
        dir(&turned, 0, 1) > 0.7 && dir(&turned, 1, 1) > 0.7,
        "Y after turning"
    );
    assert!(
        dir(&turned, 0, 3).abs() < 0.35,
        "X after turning: {}",
        dir(&turned, 0, 3)
    );
    // The late field is diffuse: the components are uncorrelated and the
    // first-order ones carry a third of the power of W. Measured in the
    // 1 kHz octave from 0.7 s to 1.3 s after the direct sound (bandwidth ×
    // duration ≈ 400, so chance correlations stay below ~0.1).
    let pad = (0.3 * FS) as usize;
    let band: Vec<Vec<f64>> = (0..4)
        .map(|c| {
            let mut x = vec![0.0; amb.len() + 2 * pad];
            for (d, v) in x[pad..].iter_mut().zip(&amb.h[0][c]) {
                *d = *v as f64;
            }
            octave_filter(&x, FS, 1000.0)
        })
        .collect();
    let (a, b) = (
        pad + t0 + (0.7 * FS) as usize,
        pad + t0 + (1.3 * FS) as usize,
    );
    let p = |c: usize, d: usize| -> f64 {
        band[c][a..b]
            .iter()
            .zip(&band[d][a..b])
            .map(|(x, y)| x * y)
            .sum()
    };
    for c in 1..4 {
        let ratio = 10.0 * (p(c, c) / p(0, 0)).log10();
        assert!(
            (ratio + 4.77).abs() < 1.5,
            "component {c}: {ratio:.2} dB re W"
        );
        for d in 0..c {
            let rho = p(c, d) / (p(c, c) * p(d, d)).sqrt();
            assert!(rho.abs() < 0.15, "correlation of {c} and {d}: {rho:.3}");
        }
    }
}

#[test]
fn microphone_pairs_render() {
    let mut s = scene("hall");
    for kind in [
        ReceiverKind::xy(),
        ReceiverKind::ab(),
        ReceiverKind::blumlein(),
    ] {
        s.listener.receiver = kind;
        let ir = run(&s, InputLayout::Stereo, OutputLayout::Receiver);
        // The left hang is louder in the left microphone (XY and Blumlein
        // by level; AB only by time, so just require sound there).
        let e = |i: usize, o: usize| dot(&ir.h[i][o], &ir.h[i][o], 0, ir.len());
        assert!(e(0, 0) > 0.0 && e(1, 1) > 0.0);
        if kind != ReceiverKind::ab() {
            assert!(e(0, 0) > e(0, 1) && e(1, 1) > e(1, 0));
        }
        // Round trip through JSON.
        let back = Scene::from_json(&s.to_json()).unwrap();
        assert_eq!(back.listener.receiver, kind);
    }
}

#[test]
fn centre_and_sub_recombine_even_in_the_late_tail() {
    let rigs = livehall_acoustics::RigLibrary::builtin();
    for id in ["centre-cluster", "lcr"] {
        let mut s = scene("hall");
        rigs.get(id).unwrap().apply(&mut s).unwrap();
        let mut sim = Simulator::new(FS);
        let mut render = |inputs| {
            sim.simulate_layout(&s, inputs, OutputLayout::Mono)
                .unwrap()
                .h
        };
        let mono = render(InputLayout::Mono);
        let stereo = render(InputLayout::Stereo);
        let sep = render(InputLayout::StereoSub);
        let window = 9600..24000;
        let reference = &mono[0][0][window.clone()];
        let rebuilt = window
            .clone()
            .map(|j| sep[0][0][j] + sep[1][0][j] + sep[2][0][j]);
        assert!(max_diff(reference, rebuilt) < 1e-5, "{id}: tail");
        for i in 0..2 {
            assert!(
                max_diff(
                    &stereo[i][0],
                    (0..mono[0][0].len()).map(|j| sep[i][0][j] + 0.5 * sep[2][0][j])
                ) < 1e-5,
                "{id}: channel {i}"
            );
        }
    }
}
