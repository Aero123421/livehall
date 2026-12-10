//! Integration tests of the venue features: stands (cut planes), delay
//! towers and the wave-based low band.

use livehall_acoustics::metrics::{self, octave_filter};
use livehall_acoustics::presets::{preset, seat_position};
use livehall_acoustics::{Quality, ReceiverKind, Scene, Simulator, Vec3};

const FS: f64 = 48000.0;

fn scene(name: &str) -> Scene {
    let mut s = preset(name)
        .or_else(|| livehall_acoustics::VenueLibrary::builtin().scene(name))
        .unwrap();
    s.quality = Quality::Draft;
    s.listener.receiver = ReceiverKind::Omni;
    s
}

/// Response to a mono programme (both inputs) at output channel `ch`.
fn mono(ir: &livehall_acoustics::IrMatrix, ch: usize) -> Vec<f64> {
    ir.h[0][ch]
        .iter()
        .zip(&ir.h[1][ch])
        .map(|(a, b)| (*a + *b) as f64)
        .collect()
}

fn energy(x: &[f64]) -> f64 {
    x.iter().map(|v| v * v).sum()
}

fn band_db(x: &[f64], center: f64) -> f64 {
    // Pad so that the zero-phase filter has room on both sides.
    let pad = (0.3 * FS) as usize;
    let mut p = vec![0.0; x.len() + 2 * pad];
    p[pad..pad + x.len()].copy_from_slice(x);
    10.0 * energy(&octave_filter(&p, FS, center)).max(1e-300).log10()
}

#[test]
fn seats_on_the_stands_of_a_polyhedral_arena() {
    let mut s = scene("arena");
    s.listener.position = seat_position(&s, "stands").unwrap();
    let a = Simulator::new(FS).simulate(&s).unwrap();
    assert_eq!(a.info.cut_planes, 5);
    assert!(
        a.info.volume_m3 < 70.0 * 100.0 * 28.0 * 0.9,
        "the cuts remove volume"
    );
    assert!(a.info.wave_bass_hz.is_none(), "large rooms stay geometric");
    assert!(a.info.image_paths > 100);
    for row in &a.h {
        for h in row {
            assert!(h.iter().all(|v| v.is_finite()));
        }
    }
    // Bit-identical when repeated (general image-source and ray tracing).
    let b = Simulator::new(FS).simulate(&s).unwrap();
    assert_eq!(a.h[0][0], b.h[0][0]);
    assert_eq!(a.h[1][1], b.h[1][1]);
    // A position under the rake is outside the room.
    s.listener.position.z = 1.0;
    assert!(Simulator::new(FS).simulate(&s).is_err());
}

#[test]
fn delay_towers_bring_direct_sound_to_the_back_of_the_dome() {
    let mut with = scene("dome");
    with.mix.calibrate_at_foh = false;
    with.listener.position = seat_position(&with, "back").unwrap();
    let mut without = with.clone();
    without.rig.delays.clear();
    let a = Simulator::new(FS).simulate(&with).unwrap();
    let b = Simulator::new(FS).simulate(&without).unwrap();
    let towers = a.info.arrays.iter().filter(|x| x.kind == "delay").count();
    assert_eq!(towers, 4);
    assert!(b.info.arrays.iter().all(|x| x.kind != "delay"));
    // Every tower is delayed so that the stage arrives first.
    for t in a.info.arrays.iter().filter(|x| x.kind == "delay") {
        assert!(t.delay_ms > 100.0, "tower delay {:.0} ms", t.delay_ms);
    }
    let (ha, hb) = (mono(&a, 0), mono(&b, 0));
    let gain = 10.0 * (energy(&ha) / energy(&hb)).log10();
    assert!(gain > 1.5, "towers add only {gain:.1} dB at the back");
    // Definition (early-to-total energy) averaged over 500 Hz – 4 kHz: single
    // bands fluctuate with the interference between the left and right hangs.
    let d50 = |h: &[f64]| {
        let m = metrics::analyze(h, FS);
        let v: Vec<f64> = m
            .iter()
            .filter(|b| (500.0..=4000.0).contains(&b.center_hz))
            .map(|b| b.d50)
            .collect();
        v.iter().sum::<f64>() / v.len() as f64
    };
    let (da, db) = (d50(&ha), d50(&hb));
    assert!(
        da > db + 0.02,
        "towers must improve definition: {da:.3} vs {db:.3}"
    );
}

#[test]
fn wave_based_bass_agrees_with_geometric_acoustics_on_average() {
    let mut diffs = Vec::new();
    let mut deep = Vec::new();
    for seat in ["front", "foh", "back", "side"] {
        let mut s = scene("club");
        s.listener.position = seat_position(&s, seat).unwrap();
        let wave = Simulator::new(FS).simulate(&s).unwrap();
        assert!(wave.info.wave_bass_hz.unwrap() > 60.0 && wave.info.modes > 500);
        s.wave_bass = false;
        let geo = Simulator::new(FS).simulate(&s).unwrap();
        assert!(geo.info.wave_bass_hz.is_none());
        let (hw, hg) = (mono(&wave, 0), mono(&geo, 0));
        // The octave around 63 Hz is modal in one case, statistical in the
        // other: individual seats differ (that is the point), the average
        // over seats must not.
        let d = band_db(&hw, 62.5) - band_db(&hg, 62.5);
        assert!(d.abs() < 6.0, "{seat}: wave − geometric = {d:.1} dB");
        diffs.push(d);
        // An octave lower the wave-based band is on its own. Geometric
        // acoustics only keeps up there because it knows that subwoofers on
        // the floor radiate into a half-space and that a reverberant field
        // is stronger near the floor (without both it is 5 dB short).
        deep.push(band_db(&hw, 31.25) - band_db(&hg, 31.25));
        // Well above the transition both are the same computation.
        let hi = band_db(&hw, 1000.0) - band_db(&hg, 1000.0);
        assert!(hi.abs() < 0.2, "{seat}: 1 kHz differs by {hi:.2} dB");
    }
    let mean = diffs.iter().sum::<f64>() / diffs.len() as f64;
    assert!(mean.abs() < 2.5, "mean difference {mean:.1} dB ({diffs:?})");
    // Since 0.5 the level of the subwoofers is trimmed to a measurement of
    // the rendered room, separately for each of the two computations: at
    // 40–63 Hz they agree because both were set to the same level, and what
    // is left an octave lower is the difference in shape. The lowest modes
    // of a small room carry more than the statistical estimate knows
    // (3 dB on average here), and the high-pass on the late reverberation
    // (`rumble_filter`) takes another decibel from the latter. The limit was
    // 3 dB while the two shared one gain.
    let mean_deep = deep.iter().sum::<f64>() / deep.len() as f64;
    assert!(
        mean_deep.abs() < 5.0,
        "mean difference in the 31.5 Hz octave {mean_deep:.1} dB ({deep:?})"
    );
    // The seats differ from each other by more than the average differs.
    let spread = diffs.iter().fold(f64::MIN, |a, &b| a.max(b))
        - diffs.iter().fold(f64::MAX, |a, &b| a.min(b));
    assert!(spread > 0.5, "wave-based bass should depend on the seat");
}

#[test]
fn wave_based_bass_at_the_ears() {
    let mut s = scene("club");
    s.listener.receiver = ReceiverKind::binaural();
    s.listener.position = Vec3::new(2.0, 14.0, 1.6);
    let mut sim = Simulator::new(FS);
    let ir = sim.simulate(&s).unwrap();
    let (l, r) = (mono(&ir, 0), mono(&ir, 1));
    // At 63 Hz the head is acoustically small: both ears get nearly the same
    // signal.
    let pad = (0.3 * FS) as usize;
    let filt = |x: &[f64]| {
        let mut p = vec![0.0; x.len() + 2 * pad];
        p[pad..pad + x.len()].copy_from_slice(x);
        octave_filter(&p, FS, 62.5)
    };
    let (fl, fr) = (filt(&l), filt(&r));
    let corr =
        fl.iter().zip(&fr).map(|(a, b)| a * b).sum::<f64>() / (energy(&fl) * energy(&fr)).sqrt();
    assert!(corr > 0.97, "interaural correlation at 63 Hz: {corr:.3}");
    let ild = 10.0 * (energy(&fl) / energy(&fr)).log10();
    assert!(
        ild.abs() < 1.0,
        "interaural level difference at 63 Hz: {ild:.2} dB"
    );
    // Turning the head re-uses the cached modal field and barely changes
    // the bass level.
    s.listener.yaw_deg = 90.0;
    let turned = sim.simulate(&s).unwrap();
    assert!(turned.info.reused_geometry);
    let d = band_db(&mono(&turned, 0), 62.5) - band_db(&l, 62.5);
    assert!(
        d.abs() < 1.0,
        "bass changed by {d:.2} dB when turning the head"
    );
    // ORTF microphones work in the modal band as well.
    s.listener.receiver = ReceiverKind::ortf();
    let ortf = sim.simulate(&s).unwrap();
    let o = band_db(&mono(&ortf, 0), 62.5);
    assert!(o.is_finite() && o > band_db(&l, 62.5) - 15.0);
}

#[test]
fn wave_bass_only_where_it_applies() {
    // Where the Schroeder frequency of the room lies in the audible bass.
    // (The hall of 0.4 was among them; with the low-frequency absorption it
    // has since 0.5 its bass is statistical, like that of the larger rooms.)
    for (name, expect) in [
        ("club", true),
        ("livehouse", true),
        ("jazz-club", true),
        ("hall", false),
        ("arena", false),
        ("dome", false),
        ("outdoor", false),
    ] {
        let ir = Simulator::new(FS).simulate(&scene(name)).unwrap();
        assert_eq!(ir.info.wave_bass_hz.is_some(), expect, "{name}");
    }
    // Scenes written before the option existed still load (default: on).
    let mut json: serde_json::Value = serde_json::from_str(&scene("club").to_json()).unwrap();
    json.as_object_mut().unwrap().remove("wave_bass");
    let s = Scene::from_json(&json.to_string()).unwrap();
    assert!(s.wave_bass);
}
