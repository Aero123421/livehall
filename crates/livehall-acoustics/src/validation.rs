//! Physics validation suite: every check compares the model against a
//! standard, a closed-form result or textbook theory. Used by the unit tests
//! and by `livehall validate`.

use crate::air::{Atmosphere, ISO9613_FREQS, ISO9613_TABLE2};
use crate::bands::BandSet;
use crate::filterbank::ZeroPhaseBank;
use crate::fracdelay::SincTable;
use crate::geometry::{AudienceArea, CutSpec, MaterialSpec, Room, SurfaceSpec, Surfaces, Venue};
use crate::iir::{lr4_highpass, lr4_lowpass};
use crate::ism;
use crate::material::Material;
use crate::math::{Complex64, Vec3};
use crate::metrics;
use crate::modal::ModalRoom;
use crate::raytrace::{self, Balloon, OctaveMaterials, TraceParams};
use crate::receiver::{ReceiverKind, ReceiverModel};
use crate::rig::{
    elements_pressure, mean_arrival, subs_pressure, ArrayKind, Element, Profile, SubUnit,
};
use crate::rng::Rng;
use crate::sphere::{sphere_pressure, SphereTable};
use serde::Serialize;
use std::f64::consts::PI;

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub reference: &'static str,
    pub value: f64,
    pub expected: String,
    pub passed: bool,
}

fn check(
    name: &'static str,
    reference: &'static str,
    value: f64,
    expected: String,
    passed: bool,
) -> Check {
    Check {
        name,
        reference,
        value,
        expected,
        passed: passed && value.is_finite(),
    }
}

/// Run every check (takes a few seconds in release builds).
pub fn run() -> Vec<Check> {
    let mut v = vec![
        air(),
        crossover(),
        filterbank(),
        band_amplitudes(),
        fractional_delay(),
    ];
    v.extend(sphere());
    v.extend(line_array());
    v.push(cardioid());
    v.push(sub_alignment());
    v.push(floor_coupling());
    v.push(image_count());
    v.extend(ray_tracing());
    v.push(ray_population());
    v.push(decay_analysis());
    v.push(late_level());
    v.push(modal_vs_images());
    v.push(modal_damping());
    v.extend(convex_rooms());
    v.push(tower_timing());
    v.push(pinna());
    v.extend(rig_configurations());
    v.push(tuned_sub_level());
    v.push(below_the_subwoofers());
    v.push(modal_tail());
    v
}

fn air() -> Check {
    let mut worst = 0.0f64;
    let mut ok = true;
    for (t, rh, row) in ISO9613_TABLE2 {
        let a = Atmosphere {
            temperature_c: t,
            humidity_pct: rh,
            pressure_kpa: 101.325,
        };
        for (i, &f) in ISO9613_FREQS.iter().enumerate() {
            let got = a.absorption_db_per_m(f) * 1000.0;
            let want = row[i];
            // Agreement within the table's printed precision
            // (0.1 dB/km below 100 dB/km, 1 dB/km above).
            ok &= (got - want).abs() <= if want < 100.0 { 0.06 } else { 0.6 };
            if want >= 10.0 {
                worst = worst.max(((got - want) / want).abs() * 100.0);
            }
        }
    }
    check(
        "air absorption vs ISO 9613-2 Table 2 (48 values), max deviation %",
        "ISO 9613-1:1993",
        worst,
        "all 48 within printed precision; ≤ 0.5 % for values ≥ 10 dB/km".into(),
        ok && worst <= 0.5,
    )
}

fn crossover() -> Check {
    let fs = 48000.0;
    let (lp, hp) = (lr4_lowpass(fs, 90.0), lr4_highpass(fs, 90.0));
    let mut worst = 0.0f64;
    for k in 0..600 {
        let f = 10.0 * 1.012f64.powi(k);
        if f > 23000.0 {
            break;
        }
        worst = worst.max(((lp.response(f, fs) + hp.response(f, fs)).norm() - 1.0).abs());
    }
    check(
        "Linkwitz-Riley crossover sums to an all-pass",
        "LR4 theory",
        worst,
        "| |LP+HP| − 1 | < 1e-9".into(),
        worst < 1e-9,
    )
}

fn filterbank() -> Check {
    let fs = 48000.0;
    let bands = BandSet::third_octaves(fs);
    let bank = ZeroPhaseBank::new(fs, &bands.crossovers(), 2);
    let n = 24000;
    let mut sig = vec![vec![0.0; n]; bank.bands()];
    for b in sig.iter_mut() {
        b[n / 2] = 1.0;
    }
    let mut out = Vec::new();
    bank.synthesize(&mut sig, &vec![true; bank.bands()], &mut out);
    let err = out
        .iter()
        .enumerate()
        .map(|(i, v)| (v - if i == n / 2 { 1.0 } else { 0.0 }).abs())
        .fold(0.0, f64::max);
    check(
        "zero-phase third-octave filter bank reconstructs an impulse",
        "power-complementary Butterworth pairs",
        err,
        "max error < 1e-9".into(),
        err < 1e-9,
    )
}

/// Band amplitudes that are meant at the band centres, through the
/// sharpening and the actual synthesis of the bank.
fn band_amplitudes() -> Check {
    let fs = 48000.0;
    let bands = BandSet::third_octaves(fs);
    let bank = ZeroPhaseBank::new(fs, &bands.crossovers(), 2);
    let sharpen = bank.sharpening(&bands.centers, fs);
    let nb = bank.bands();
    let n = 1 << 15;
    let mut worst = 0.0f64;
    // Curves like those of a tuned line array and of long paths through
    // air: +3, +6 and −6 dB per octave.
    for slope in [3.0, 6.0, -6.0] {
        let wanted: Vec<f64> = bands
            .centers
            .iter()
            .map(|f| 10f64.powf(slope * (f / 1000.0).log2() / 20.0))
            .collect();
        let mut sig = vec![vec![0.0; n]; nb];
        for (b, x) in sig.iter_mut().enumerate() {
            x[n / 2] = (0..nb).map(|j| sharpen[b * nb + j] * wanted[j]).sum();
        }
        let mut out = Vec::new();
        bank.synthesize(&mut sig, &vec![true; nb], &mut out);
        for (b, &f) in bands.centers.iter().enumerate() {
            if !(200.0..=5000.0).contains(&f) {
                continue;
            }
            let w = 2.0 * PI * f / fs;
            let got = out
                .iter()
                .enumerate()
                .fold(Complex64::new(0.0, 0.0), |acc, (i, v)| {
                    acc + Complex64::from_polar(*v, -w * (i as f64 - (n / 2) as f64))
                })
                .norm();
            worst = worst.max((20.0 * (got / wanted[b]).log10()).abs());
        }
    }
    check(
        "band amplitudes of the early part arrive as set, on slopes of +3, +6 and −6 dB/octave",
        "response of the overlapping band filters (0.8, 1.4 and 2.5 dB off without sharpening)",
        worst,
        "within 0.35 dB at the band centres, 200 Hz – 5 kHz".into(),
        worst < 0.35,
    )
}

fn fractional_delay() -> Check {
    let t = SincTable::global();
    let mut worst_db = 0.0f64;
    let mut worst_delay = 0.0f64;
    for &d in &[50.0, 50.125, 50.5, 50.8] {
        let mut buf = vec![0.0; 128];
        t.splat(&mut buf, d, 1.0);
        for k in 1..=40 {
            let fr = 0.425 * k as f64 / 40.0; // up to 0.85 Nyquist
            let w = 2.0 * PI * fr;
            let h: Complex64 = buf
                .iter()
                .enumerate()
                .map(|(i, v)| Complex64::from_polar(*v, -w * i as f64))
                .sum();
            worst_db = worst_db.max((20.0 * h.norm().log10()).abs());
            worst_delay =
                worst_delay.max(((h * Complex64::from_polar(1.0, w * d)).arg() / w).abs());
        }
    }
    check(
        "band-limited fractional delay: flatness to 0.85·Nyquist",
        "Kaiser-windowed sinc",
        worst_db,
        format!("< 0.05 dB (delay error {:.1e} samples)", worst_delay),
        worst_db < 0.05 && worst_delay < 2e-3,
    )
}

fn sphere() -> Vec<Check> {
    let (a, c) = (0.0875, 343.0);
    let t = SphereTable::global();
    let lf = (0..=18)
        .map(|k| {
            (20.0
                * sphere_pressure(0.01, (k as f64 * 10.0).to_radians().cos())
                    .norm()
                    .log10())
            .abs()
        })
        .fold(0.0, f64::max);
    let mut acc = 0.0;
    for i in 0..40 {
        acc += sphere_pressure(30.0 + i as f64 * 0.25, 1.0).norm_sqr();
    }
    let hf = 10.0 * (acc / 40.0).log10();
    let mut kuhn = 0.0f64;
    let mut wood = 0.0f64;
    for az in [15.0f64, 30.0, 45.0, 60.0, 75.0] {
        let th = az.to_radians();
        let mu = |f: f64| 2.0 * PI * f * a / c;
        let itd = |f: f64| t.delay(mu(f), 90.0 + az, a, c) - t.delay(mu(f), 90.0 - az, a, c);
        kuhn = kuhn.max((itd(150.0) / (3.0 * a / c * th.sin()) - 1.0).abs() * 100.0);
        wood = wood.max((itd(8000.0) / (a / c * (th + th.sin())) - 1.0).abs() * 100.0);
    }
    vec![
        check(
            "spherical head is transparent at low frequency",
            "Rayleigh limit",
            lf,
            "< 0.01 dB".into(),
            lf < 0.01,
        ),
        check(
            "spherical head: +6 dB pressure doubling facing the source (HF)",
            "rigid-sphere theory",
            hf,
            "6.0 ± 0.5 dB".into(),
            (hf - 6.02).abs() < 0.5,
        ),
        check(
            "interaural time difference at 150 Hz",
            "Kuhn 1977: 3(a/c)·sinθ",
            kuhn,
            "max deviation < 6 %".into(),
            kuhn < 6.0,
        ),
        check(
            "interaural time difference at 8 kHz",
            "Woodworth: (a/c)(θ+sinθ)",
            wood,
            "max deviation < 12 %".into(),
            wood < 12.0,
        ),
    ]
}

fn straight_array(n: usize) -> Vec<Element> {
    let h = 0.35;
    (0..n)
        .map(|i| Element {
            pos: Vec3::new(0.0, 0.0, -(i as f64 + 0.5) * h + n as f64 * h / 2.0),
            fwd: Vec3::new(0.0, 1.0, 0.0),
            up: Vec3::new(0.0, 0.0, 1.0),
            right: Vec3::new(1.0, 0.0, 0.0),
            h_eff: h * 0.85,
            n_cd: [4.0, 4.0],
            n_v: 0.0,
            lf_a: 0.25,
            cd_freq: 800.0,
            gain: 1.0,
            delay: 0.0,
            eq: 0,
        })
        .collect()
}

fn decay_slope(el: &[Element], f0: f64, r0: f64, r1: f64) -> f64 {
    let c = 343.0;
    let n = 25;
    let pts: Vec<(f64, f64)> = (0..n)
        .map(|i| {
            let r = r0 * (r1 / r0).powf(i as f64 / (n - 1) as f64);
            let mut e = 0.0;
            for k in 0..31 {
                let f = f0 * 2f64.powf((k as f64 / 30.0 - 0.5) / 3.0);
                e += elements_pressure(el, Vec3::new(0.0, r, 0.0), f, c).norm_sqr();
            }
            (r.log2(), 10.0 * (e / 31.0).log10())
        })
        .collect();
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / n as f64;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n as f64;
    let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    sxy / sxx
}

fn line_array() -> Vec<Check> {
    let el = straight_array(16);
    let near = decay_slope(&el, 8000.0, 4.0, 64.0);
    let far = decay_slope(&el, 8000.0, 3000.0, 12000.0);
    vec![
        check(
            "16-element line array, 8 kHz, 4–64 m: cylindrical spreading",
            "line-source theory (emergent, not prescribed)",
            near,
            "−3 ± 0.7 dB per distance doubling".into(),
            (-3.7..=-2.3).contains(&near),
        ),
        check(
            "same array beyond the Fresnel region (3–12 km)",
            "spherical spreading",
            far,
            "−6.02 ± 0.15 dB per doubling".into(),
            (far + 6.02).abs() < 0.15,
        ),
    ]
}

fn cardioid() -> Check {
    let c = 343.0;
    let subs = vec![
        SubUnit {
            pos: Vec3::new(0.0, 0.0, 0.45),
            gain: 1.0,
            delay: 0.0,
        },
        SubUnit {
            pos: Vec3::new(0.0, -0.7, 0.45),
            gain: -1.0,
            delay: 0.7 / c,
        },
    ];
    let worst = [31.5, 40.0, 50.0, 63.0, 80.0, 100.0]
        .iter()
        .map(|&f| {
            // Far enough that the 0.7 m spacing no longer changes 1/r.
            let front = subs_pressure(&subs, Vec3::new(0.0, 300.0, 0.45), f, c).norm();
            let back = subs_pressure(&subs, Vec3::new(0.0, -300.0, 0.45), f, c).norm();
            20.0 * (front / back.max(1e-30)).log10()
        })
        .fold(f64::INFINITY, f64::min);
    check(
        "gradient-cardioid subwoofer pair: front/back ratio 31–100 Hz",
        "end-fire gradient theory",
        worst.min(200.0),
        "≥ 45 dB at 300 m".into(),
        worst >= 45.0,
    )
}

fn sub_alignment() -> Check {
    // Automatic system tuning: at FOH the subs and the tops must arrive in
    // phase at the crossover frequency (Linkwitz-Riley outputs are in phase).
    let mut worst = 0.0f64;
    for name in crate::presets::PRESETS {
        let s = crate::presets::preset(name).expect("preset");
        let room = Room::from_venue(&s.venue).expect("room");
        let fs = 48000.0;
        let c = s.atmosphere.speed_of_sound();
        let rig = crate::rig::resolve_rig(&s.rig, &s.venue, &room, fs, &s.atmosphere).expect("rig");
        let f = s.rig.tuning.crossover_hz;
        let tops: Vec<Element> = rig
            .arrays
            .iter()
            .filter(|a| a.kind != ArrayKind::Delay)
            .flat_map(|a| a.elements.clone())
            .collect();
        let foh = s.venue.foh;
        let pt = elements_pressure(&tops, foh, f, c)
            * rig.top_filter.response(f, fs)
            * rig.eq_gain(rig.arrays[0].elements[0].eq, f);
        let ps = subs_pressure(&rig.subs, foh, f, c) * rig.sub_filter.response(f, fs);
        worst = worst.max((pt / ps).arg().to_degrees().abs());
    }
    check(
        "automatic tuning: subs and tops in phase at the crossover at FOH (5 venues)",
        "time alignment + Linkwitz-Riley",
        worst,
        "|Δφ| < 30°".into(),
        worst < 30.0,
    )
}

fn open_box(floor: Material) -> Room {
    let open = SurfaceSpec::plain("open");
    Room::from_venue(&Venue {
        name: "field".into(),
        width: 400.0,
        depth: 400.0,
        height: 100.0,
        stage_depth: 1.0,
        audience: AudienceArea {
            y: [2.0, 390.0],
            half_width: 100.0,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, 100.0, 1.6),
        diffusion: 0.0,
        occupancy: 1.0,
        cuts: Vec::new(),
        surfaces: Surfaces {
            floor: SurfaceSpec {
                material: MaterialSpec::Custom(floor),
                regions: vec![],
            },
            ceiling: open.clone(),
            stage_wall: open.clone(),
            rear_wall: open.clone(),
            house_left: open.clone(),
            house_right: open,
        },
    })
    .expect("valid")
}

fn floor_coupling() -> Check {
    // A subwoofer 0.45 m above a rigid floor, listener 40 m away: the floor
    // image adds coherently at low frequency (+6 dB).
    let room = open_box(Material::new([0.0; 8], [0.0; 8]));
    let src = Vec3::new(0.0, 10.0, 0.45);
    let rx = Vec3::new(0.0, 50.0, 1.6);
    let mut paths = Vec::new();
    ism::trace(&room, &[src], rx, 1, 1e9, &mut paths);
    let f = 31.5;
    let k = 2.0 * PI * f / 343.0;
    let sum: Complex64 = paths
        .iter()
        .map(|p| Complex64::from_polar(1.0 / p.dist, -k * p.dist))
        .sum();
    let direct = paths
        .iter()
        .find(|p| p.order == 0)
        .map(|p| 1.0 / p.dist)
        .unwrap_or(1.0);
    let gain = 20.0 * (sum.norm() / direct).log10();
    check(
        "ground-stacked sub: rigid-floor coupling at 31.5 Hz",
        "image source (half-space)",
        gain,
        "+6.0 ± 0.3 dB (exactly 2 paths)".into(),
        (gain - 6.0).abs() < 0.3 && paths.len() == 2,
    )
}

fn image_count() -> Check {
    let l = ism::image_indices(4);
    let counts: Vec<usize> = (0..=4)
        .map(|o| {
            l.iter()
                .filter(|i| (i[0].abs() + i[1].abs() + i[2].abs()) as usize == o)
                .count()
        })
        .collect();
    let ok = counts == vec![1, 6, 18, 38, 66];
    check(
        "image sources per order in a rectangular room",
        "Allen & Berkley: 4n²+2",
        counts[4] as f64,
        "1, 6, 18, 38, 66".into(),
        ok,
    )
}

fn uniform_room(alpha: f64) -> Room {
    box_room(alpha, alpha, 1.0)
}

/// A 14 × 22 × 6 m room with absorption `floor` on the floor and `other`
/// everywhere else.
fn box_room(floor: f64, other: f64, scattering: f64) -> Room {
    let surface = |alpha: f64| SurfaceSpec {
        material: MaterialSpec::Custom(Material::new([alpha; 8], [scattering; 8])),
        regions: vec![],
    };
    let spec = surface(other);
    Room::from_venue(&Venue {
        name: "uniform".into(),
        width: 14.0,
        depth: 22.0,
        height: 6.0,
        stage_depth: 1.0,
        audience: AudienceArea {
            y: [2.0, 21.0],
            half_width: 6.0,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, 11.0, 1.6),
        diffusion: 0.0,
        occupancy: 1.0,
        cuts: Vec::new(),
        surfaces: Surfaces {
            floor: surface(floor),
            ceiling: spec.clone(),
            stage_wall: spec.clone(),
            rear_wall: spec.clone(),
            house_left: spec.clone(),
            house_right: spec,
        },
    })
    .expect("valid")
}

/// In a room whose absorption sits on one surface, the late energy belongs
/// to the rays that happened to miss that surface. Without population control
/// a few thousand rays lose the decay 30 dB down; with it they must follow a
/// reference traced with 64 times as many rays all the way.
fn ray_population() -> Check {
    let room = box_room(0.85, 0.04, 0.3);
    let bands = BandSet::octaves(48000.0);
    let mats = OctaveMaterials::new(&room, &bands);
    let balloon = Balloon::omni(&vec![1.0; bands.len()]);
    let run = |n_rays: usize, seed: u64| {
        let hist = raytrace::trace(
            &room,
            &mats,
            Vec3::new(-2.0, 5.0, 3.0),
            &balloon,
            Vec3::new(1.5, 13.0, 1.6),
            &TraceParams {
                n_rays,
                max_time: 6.0,
                bin_dt: 0.001,
                c: 343.0,
                seed,
                active_bands: bands.len(),
            },
        );
        let e = hist.band(5);
        (0..e.len() / 200)
            .map(|w| {
                10.0 * e[w * 200..(w + 1) * 200]
                    .iter()
                    .sum::<f64>()
                    .max(1e-300)
                    .log10()
            })
            .collect::<Vec<f64>>()
    };
    let reference = run(128_000, 11);
    let few = run(2000, 12);
    let worst = reference
        .iter()
        .zip(&few)
        .filter(|(r, _)| **r > reference[0] - 60.0)
        .map(|(r, f)| (r - f).abs())
        .fold(0.0, f64::max);
    check(
        "ray tracing, absorption on one surface: 2 000 rays vs 128 000, levels down to −60 dB",
        "reference run with 64× the rays",
        worst,
        "every 0.2 s window within 1.5 dB".into(),
        worst < 1.5,
    )
}

fn ray_tracing() -> Vec<Check> {
    let alpha = 0.2;
    let room = uniform_room(alpha);
    let bands = BandSet::octaves(48000.0);
    let mats = OctaveMaterials::new(&room, &bands);
    let balloon = Balloon::omni(&vec![1.0; bands.len()]);
    let hist = raytrace::trace(
        &room,
        &mats,
        Vec3::new(-2.0, 5.0, 3.0),
        &balloon,
        // Room centre: the classical diffuse-field result assumes a uniform
        // field; nearer the walls the reverberant level of a finite room
        // varies by about ±1 dB.
        Vec3::new(0.0, 11.0, 3.0),
        &TraceParams {
            n_rays: 20000,
            max_time: 4.0,
            bin_dt: 0.001,
            c: 343.0,
            seed: 1,
            active_bands: bands.len(),
        },
    );
    let e = hist.band(5);
    let total: f64 = e.iter().sum();
    let s = room.surface_area();
    let v = room.volume();
    let theory = 16.0 * PI * (1.0 - alpha) / (s * alpha);
    let level = 10.0 * (total / theory).log10();
    let mut edc = vec![0.0; e.len()];
    let mut acc = 0.0;
    for i in (0..e.len()).rev() {
        acc += e[i];
        edc[i] = acc;
    }
    let db: Vec<f64> = edc
        .iter()
        .map(|x| 10.0 * (x / edc[0]).max(1e-300).log10())
        .collect();
    let t30 = metrics::decay_time(&db, 1000.0, -5.0, -35.0).unwrap_or(f64::NAN);
    let eyring = 24.0 * 10f64.ln() * v / (343.0 * -s * (1.0f64 - alpha).ln());
    let ratio = (t30 / eyring - 1.0) * 100.0;
    vec![
        check(
            "ray tracing: steady-state reverberant level, diffuse room",
            "diffuse-field theory 4W(1−α)/(Sα)",
            level,
            "within ±0.5 dB (room centre)".into(),
            level.abs() < 0.5,
        ),
        check(
            "ray tracing: decay time vs Eyring, diffuse room (α = 0.2)",
            "Eyring 1930",
            ratio,
            "within ±8 %".into(),
            ratio.abs() < 8.0,
        ),
    ]
}

fn decay_analysis() -> Check {
    let fs = 48000.0;
    let t60 = 1.7;
    let n = (3.0 * fs) as usize;
    let runs = 6;
    let mut mean = 0.0;
    for seed in 0..runs {
        let mut r = Rng::new(100 + seed);
        let mut ir: Vec<f64> = (0..n)
            .map(|i| r.gaussian() * 10f64.powf(-3.0 * i as f64 / fs / t60))
            .collect();
        ir[0] = 30.0;
        let m = metrics::analyze(&ir, fs);
        mean += m
            .iter()
            .find(|b| b.center_hz == 1000.0)
            .and_then(|b| b.t30)
            .unwrap_or(f64::NAN)
            / runs as f64;
    }
    let dev = (mean / t60 - 1.0) * 100.0;
    check(
        "ISO 3382 analyser recovers T30 of a synthetic 1.7 s decay (1 kHz)",
        "ISO 3382-1 / 3382-2 uncertainty",
        dev,
        "within ±3 %".into(),
        dev.abs() < 3.0,
    )
}

fn late_level() -> Check {
    use crate::late::{synthesize, LateInput};
    use crate::receiver::{ReceiverKind, ReceiverModel};
    let fs = 48000.0;
    let oct = BandSet::octaves(fs);
    // ESD level 1e-3 per 1 ms bin in the 1 kHz octave only.
    let mut env = vec![vec![0.0; 2000]; oct.len()];
    env[5].fill(1e-3);
    let envelopes = vec![env];
    let diffuse =
        ReceiverModel::new(ReceiverKind::Omni, &BandSet::third_octaves(fs), 343.0).diffuse();
    let no_air = |_f: f64| 0.0;
    let out = synthesize(&LateInput {
        fs,
        len: 96000,
        t0: 0.0,
        band_centers: &oct.centers,
        envelopes: &envelopes,
        bin_dt: 0.001,
        mix: &[[1.0, 1.0]],
        air_m: &no_air,
        weight: None,
        c: 343.0,
        diffuse: &diffuse,
        seed: 3,
    });
    let seg = &out[0][0][20000..76000];
    let var = seg.iter().map(|v| v * v).sum::<f64>() / seg.len() as f64;
    // In-band energy per sample: level / bin samples · bandwidth / (fs/2).
    let bw = oct.upper[5] - oct.lower[5];
    let err = 10.0 * (var / (1e-3 / 48.0 * bw / (fs / 2.0))).log10();
    check(
        "late-reverberation synthesis reproduces the target energy",
        "STFT overlap-add energy balance",
        err,
        "within ±0.5 dB".into(),
        err.abs() < 0.5,
    )
}

fn modal_vs_images() -> Check {
    // In a rigid rectangular room the image-source sum and the modal sum are
    // both exact solutions of the wave equation. Evaluate both at complex
    // frequencies p = σ + jω (σ makes the image sum converge) and compare.
    let (size, c) = (Vec3::new(7.0, 5.0, 3.5), 343.0);
    let origin = Vec3::new(-3.5, 0.0, 0.0);
    let (src, rcv) = (Vec3::new(-2.1, 1.3, 0.9), Vec3::new(1.7, 3.6, 1.5));
    let sigma = 60.0;
    let modal = ModalRoom::uniform(origin, size, c, 900.0, 0.0);
    let r_max = c * 22.0 / sigma;
    let image = |u: f64, l: f64, i: i32| {
        if i % 2 == 0 {
            i as f64 * l + u
        } else {
            (i + 1) as f64 * l - u
        }
    };
    let n = |l: f64| (r_max / l).ceil() as i32 + 1;
    let (us, ur) = (src - origin, rcv - origin);
    let mut dists = Vec::new();
    for ix in -n(size.x)..=n(size.x) {
        let dx = image(us.x, size.x, ix) - ur.x;
        for iy in -n(size.y)..=n(size.y) {
            let dy = image(us.y, size.y, iy) - ur.y;
            for iz in -n(size.z)..=n(size.z) {
                let dz = image(us.z, size.z, iz) - ur.z;
                let r = (dx * dx + dy * dy + dz * dz).sqrt();
                if r <= r_max {
                    dists.push(r);
                }
            }
        }
    }
    let (mut err2, mut ref2) = (0.0, 0.0);
    for k in 0..40 {
        let p = Complex64::new(sigma, 2.0 * PI * (25.0 + 3.0 * k as f64));
        let g_img: Complex64 = dists.iter().map(|&r| (-p * (r / c)).exp() / r).sum();
        let g_mod = modal.transfer(src, rcv, p);
        err2 += (g_mod - g_img).norm_sqr();
        ref2 += g_img.norm_sqr();
    }
    let rel = 100.0 * (err2 / ref2).sqrt();
    check(
        "room modes vs image sources in a rigid box (25–142 Hz), rms difference %",
        "two exact solutions of the wave equation",
        rel,
        "< 3 % (modal sum truncated at 900 Hz)".into(),
        rel < 3.0,
    )
}

fn modal_damping() -> Check {
    // Uniformly absorbing box: oblique modes must decay with the Sabine time
    // for the absorption that corresponds to the wall admittance.
    let alpha = 0.06;
    let room = uniform_box(9.0, 12.0, 5.0, alpha);
    let atm = Atmosphere::default();
    let mr = ModalRoom::new(&room, &atm, 150.0);
    let a_eff = 8.0 * crate::modal::admittance_from_alpha(alpha);
    let sabine =
        24.0 * 10f64.ln() * room.volume() / (atm.speed_of_sound() * a_eff * room.surface_area());
    let worst = mr
        .modes
        .iter()
        .filter(|m| m.k.iter().all(|&k| k > 0.0))
        .map(|m| (ModalRoom::t60(m) / sabine - 1.0).abs() * 100.0)
        .fold(0.0, f64::max);
    check(
        "decay of oblique room modes vs Sabine (uniform walls), max deviation %",
        "Morse & Bolt perturbation theory",
        worst,
        "< 2 %".into(),
        worst < 2.0,
    )
}

fn uniform_box(w: f64, d: f64, h: f64, alpha: f64) -> Room {
    Room::from_venue(&uniform_venue(w, d, h, alpha)).expect("valid")
}

fn uniform_venue(w: f64, d: f64, h: f64, alpha: f64) -> Venue {
    let spec = SurfaceSpec {
        material: MaterialSpec::Custom(Material::new([alpha; 8], [0.0; 8])),
        regions: vec![],
    };
    Venue {
        name: "uniform".into(),
        width: w,
        depth: d,
        height: h,
        stage_depth: 1.0,
        audience: AudienceArea {
            y: [2.0, d - 1.0],
            half_width: w / 2.0 - 1.0,
            ear_height: 1.6,
        },
        foh: Vec3::new(0.0, d / 2.0, 1.6),
        diffusion: 0.0,
        occupancy: 1.0,
        cuts: Vec::new(),
        surfaces: Surfaces {
            floor: spec.clone(),
            ceiling: spec.clone(),
            stage_wall: spec.clone(),
            rear_wall: spec.clone(),
            house_left: spec.clone(),
            house_right: spec,
        },
    }
}

fn convex_rooms() -> Vec<Check> {
    // (1) The same room as a box and as a taller box with a cut-plane
    // ceiling: the general image-source algorithm must reproduce the lattice
    // algorithm path for path.
    let va = uniform_venue(17.0, 29.0, 11.0, 0.1);
    let mut vb = va.clone();
    vb.height = 15.0;
    vb.cuts.push(CutSpec {
        name: "ceiling".into(),
        point: Vec3::new(0.0, 0.0, 11.0),
        normal: Vec3::new(0.0, 0.0, -1.0),
        material: va.surfaces.ceiling.material.clone(),
    });
    let (ra, rb) = (
        Room::from_venue(&va).expect("valid"),
        Room::from_venue(&vb).expect("valid"),
    );
    let sources = [Vec3::new(-3.0, 3.0, 8.0), Vec3::new(5.0, 6.0, 0.5)];
    let rx = Vec3::new(2.5, 18.0, 1.6);
    let (mut pa, mut pb) = (Vec::new(), Vec::new());
    ism::trace(&ra, &sources, rx, 4, 1e9, &mut pa);
    ism::trace(&rb, &sources, rx, 4, 1e9, &mut pb);
    let sorted = |p: &[ism::ImagePath]| {
        let mut d: Vec<f64> = p.iter().map(|x| x.dist).collect();
        d.sort_by(|a, b| a.partial_cmp(b).unwrap());
        d
    };
    let (da, db) = (sorted(&pa), sorted(&pb));
    let worst = if da.len() == db.len() {
        da.iter()
            .zip(&db)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max)
    } else {
        f64::INFINITY
    };
    // (2) Volume and surface of a raked room against the closed form.
    let mut vr = uniform_venue(20.0, 30.0, 10.0, 0.1);
    vr.cuts.push(CutSpec {
        name: "rake".into(),
        point: Vec3::new(0.0, 20.0, 0.0),
        normal: Vec3::new(0.0, -5.0, 10.0),
        material: vr.surfaces.floor.material.clone(),
    });
    let rr = Room::from_venue(&vr).expect("valid");
    let area = 400.0 + 600.0 + 200.0 + 100.0 + 550.0 + 20.0 * 125f64.sqrt();
    let geo = (rr.volume() - 5500.0).abs() + (rr.surface_area() - area).abs();
    vec![
        check(
            "convex-room image sources = lattice image sources (box, order ≤ 4)",
            "Borish 1984 vs Allen & Berkley 1979",
            worst.min(1e9),
            format!("{} paths, max length difference < 1e-9 m", da.len()),
            worst < 1e-9 && da.len() == 2 * 129,
        ),
        check(
            "raked room: volume and surface area of the polyhedron",
            "closed form (prism)",
            geo,
            "error < 1e-6".into(),
            geo < 1e-6,
        ),
    ]
}

fn tower_timing() -> Check {
    // Delay towers: in the middle of each tower's zone the main hang of the
    // same channel must arrive first, by the Haas margin (10 ms).
    let mut worst = 0.0f64;
    let mut count = 0;
    for name in ["dome", "outdoor"] {
        let s = crate::presets::preset(name).expect("preset");
        let room = Room::from_venue(&s.venue).expect("room");
        let c = s.atmosphere.speed_of_sound();
        let rig =
            crate::rig::resolve_rig(&s.rig, &s.venue, &room, 48000.0, &s.atmosphere).expect("rig");
        for spec in &s.rig.delays {
            for (sx, mix) in [(-1.0, [1.0, 0.0]), (1.0, [0.0, 1.0])] {
                let (x0, az) = (sx * spec.x, sx * spec.aim_deg.to_radians());
                let prof = Profile::sample(
                    &room,
                    &s.venue,
                    x0,
                    spec.y,
                    az,
                    (0.5 * spec.trim_height).max(4.0),
                );
                let sm = prof.near + 0.5 * (prof.far - prof.near);
                let p = Vec3::new(x0 + sm * az.sin(), spec.y + sm * az.cos(), prof.z_at(sm));
                let tower = rig
                    .arrays
                    .iter()
                    .find(|a| {
                        a.kind == ArrayKind::Delay
                            && a.mix == mix
                            && (a.elements[0].pos.y - spec.y).abs() < 1.0
                            && (a.elements[0].pos.x - x0).abs() < 1.0
                    })
                    .expect("tower placed");
                let main = rig
                    .arrays
                    .iter()
                    .find(|a| a.kind == ArrayKind::Main && a.mix == mix)
                    .expect("main hang");
                let lead = mean_arrival(tower.elements.iter(), p, c)
                    - mean_arrival(main.elements.iter(), p, c);
                worst = worst.max((lead * 1000.0 - spec.haas_ms).abs());
                count += 1;
            }
        }
    }
    check(
        "delay towers: main system leads by the Haas margin in each zone (ms error)",
        "precedence effect, automatic alignment",
        worst,
        format!("< 0.05 ms ({count} towers)"),
        worst < 0.05 && count >= 6,
    )
}

fn pinna() -> Check {
    // Head + pinna model: diffuse-field equalised (unit power averaged over
    // all directions) in every band.
    let bands = BandSet::third_octaves(48000.0);
    let df = ReceiverModel::new(ReceiverKind::binaural(), &bands, 343.0).diffuse();
    let worst = df
        .power
        .iter()
        .flat_map(|p| p.iter())
        .map(|p| (10.0 * p.log10()).abs())
        .fold(0.0, f64::max);
    check(
        "binaural receiver (sphere + pinna) is diffuse-field equalised, max dB",
        "diffuse-field equalisation",
        worst,
        "< 0.15 dB in all 30 bands".into(),
        worst < 0.15,
    )
}

/// Far-field level of a group of subwoofers in the horizontal direction
/// `deg` (0 = towards the audience), dB re the level straight ahead.
fn sub_polar(subs: &[SubUnit], f: f64, deg: f64, c: f64) -> f64 {
    let centre = subs.iter().fold(Vec3::ZERO, |a, u| a + u.pos) / subs.len() as f64;
    let at = |deg: f64| {
        let a = deg.to_radians();
        let p = centre + Vec3::new(a.sin(), a.cos(), 0.0) * 5000.0;
        subs_pressure(subs, p, f, c).norm()
    };
    20.0 * (at(deg) / at(0.0)).log10()
}

/// Loudspeaker configurations: cabinet models, subwoofer arrays, frontal
/// systems, array processing and the tuning of fills.
fn rig_configurations() -> Vec<Check> {
    use crate::cabinet::named;
    use crate::rig::{
        pan_mix, place_array, pressure_with, resolve_rig, sub_units, FlownSubSpec, FrontFillSpec,
        SubLayout,
    };
    let c = 343.0;
    let mut v = Vec::new();

    // ---- end-fire array ------------------------------------------------------
    // Four units a distance d apart, each delayed by its distance to the
    // rearmost one: towards the rear the contributions are 2kd apart in
    // phase, |sin(4kd) / (4 sin(kd))|. That is zero at the frequency whose
    // quarter wavelength is d, and −11.35 dB at three quarters of it.
    let d = 1.3;
    let subs = sub_units(
        &SubLayout::EndFire {
            x: 0.0,
            y: 10.0,
            per_side: 1,
            spacing: 0.0,
            rows: 4,
            depth: d,
        },
        c,
    );
    let f_quarter = c / (4.0 * d);
    v.push(check(
        "end-fire sub array of four: rear rejection at the quarter-wave frequency",
        "array factor |sin(4kd) / (4 sin kd)|",
        sub_polar(&subs, f_quarter, 180.0, c),
        "< -40 dB".into(),
        sub_polar(&subs, f_quarter, 180.0, c) < -40.0,
    ));
    let kd = 2.0 * PI * 0.75 * f_quarter * d / c;
    let theory = 20.0 * ((4.0 * kd).sin() / (4.0 * kd.sin())).abs().log10();
    let rear = sub_polar(&subs, 0.75 * f_quarter, 180.0, c);
    v.push(check(
        "end-fire sub array of four: rear level at 0.75 x the quarter-wave frequency",
        "array factor |sin(4kd) / (4 sin kd)|",
        rear,
        format!("{theory:.2} ± 0.1 dB"),
        (rear - theory).abs() < 0.1,
    ));

    // ---- arc delay -----------------------------------------------------------
    // A 24 m line of 16 subs radiates a narrow beam at 63 Hz. Delayed as if
    // it were bent into a 90° arc it covers that angle: at the edge of the
    // arc (45° off the axis) the level has fallen by less than 6 dB, where
    // the straight line is more than 15 dB down already at 30°.
    let line = |arc_deg: f64| {
        sub_units(
            &SubLayout::Broadside {
                y: 10.0,
                count: 16,
                span: 24.0,
                arc_deg,
            },
            c,
        )
    };
    let straight = sub_polar(&line(0.0), 63.0, 30.0, c);
    let edge = sub_polar(&line(90.0), 63.0, 45.0, c);
    let inside = sub_polar(&line(90.0), 63.0, 30.0, c);
    v.push(check(
        "sub line with a 90° arc delay: level at the edge of the arc (45°, 63 Hz)",
        "virtual arc source: coverage ≈ opening angle of the arc",
        edge,
        format!("> −6 dB ({inside:+.1} dB at 30°; straight line {straight:.0} dB at 30°)"),
        edge > -6.0 && inside.abs() < 3.0 && straight < -15.0,
    ));

    // ---- cabinet patterns -------------------------------------------------------
    let room = uniform_box(200.0, 200.0, 100.0, 0.5);
    let place = |name: &str, n: usize, outer: f64| {
        let cab = named(name).expect("catalogue");
        let cabs: Vec<&crate::cabinet::CabinetModel> = vec![&cab; n];
        let tilts: Vec<f64> = (0..n)
            .map(|i| -(i as f64) * cab.vertical_deg.to_radians())
            .collect();
        place_array(
            &cabs,
            Vec3::new(0.0, 50.0, 60.0),
            0.0,
            &tilts,
            outer,
            &room,
            "test",
        )
        .expect("placed")
        .0
    };
    // Asymmetric waveguide: 90° coverage shifted by 10° (35° inwards, 55° outwards).
    let asym = place("medium-line-asym", 1, 1.0);
    let horizontal = |e: &Element, deg: f64| {
        let a = deg.to_radians();
        let dir = Vec3::new(a.sin(), a.cos(), 0.0);
        20.0 * (e.directivity(dir, 8000.0, c) / e.directivity(Vec3::new(0.0, 1.0, 0.0), 8000.0, c))
            .abs()
            .log10()
    };
    let worst = (horizontal(&asym[0], 55.0) + 6.02)
        .abs()
        .max((horizontal(&asym[0], -35.0) + 6.02).abs());
    v.push(check(
        "asymmetric waveguide: −6 dB at 35° inwards and 55° outwards (8 kHz)",
        "definition of the coverage angle",
        worst,
        "< 0.1 dB".into(),
        worst < 0.1,
    ));
    // Point source: 50° vertical horn.
    let point = place("point-12", 1, 0.0);
    let vertical = |els: &[Element], deg: f64, f: f64| {
        // Far-field level of the group in the vertical plane.
        let a = deg.to_radians();
        let dir = Vec3::new(0.0, a.cos(), a.sin());
        let centre = els.iter().fold(Vec3::ZERO, |s, e| s + e.pos) / els.len() as f64;
        let k = 2.0 * PI * f / c;
        els.iter()
            .fold(Complex64::new(0.0, 0.0), |acc, e| {
                acc + Complex64::from_polar(
                    e.gain * e.directivity(dir, f, c),
                    k * dir.dot(e.pos - centre),
                )
            })
            .norm()
    };
    let on = vertical(&point, 0.0, 8000.0);
    let edge = 20.0 * (vertical(&point, 25.0, 8000.0) / on).log10();
    v.push(check(
        "point source with a 50° horn: level 25° above the axis (8 kHz)",
        "definition of the coverage angle",
        edge,
        "-6.02 ± 0.1 dB".into(),
        (edge + 6.02).abs() < 0.1,
    ));
    // Four constant-curvature elements of 15° form one 60° arc: the level
    // stays within ±3 dB inside the arc and has fallen by more than 12 dB
    // fifteen degrees outside of it.
    let arc = place("curved-15", 4, 0.0);
    // The arc is centred on −22.5° (the cabinets hang 0°, −15°, −30°, −45°).
    let band = |deg: f64| {
        let n = 9;
        let e: f64 = (0..n)
            .map(|i| {
                let f = 4000.0 * 2f64.powf((i as f64 / (n - 1) as f64 - 0.5) / 3.0);
                vertical(&arc, deg, f).powi(2)
            })
            .sum::<f64>()
            / n as f64;
        10.0 * e.log10()
    };
    let inside: Vec<f64> = (0..=10)
        .map(|i| band(-22.5 - 25.0 + 5.0 * i as f64))
        .collect();
    let ripple = inside.iter().cloned().fold(f64::MIN, f64::max)
        - inside.iter().cloned().fold(f64::MAX, f64::min);
    let outside = band(-22.5 + 45.0).max(band(-22.5 - 45.0)) - band(-22.5);
    v.push(check(
        "constant-curvature array, 4 x 15°: level variation inside the 50° core of the arc (4 kHz)",
        "arc source: constant level over its opening angle",
        ripple,
        format!("< 6 dB, and {outside:.1} dB (< −12) 15° outside the arc"),
        ripple < 6.0 && outside < -12.0,
    ));

    // ---- frontal systems ------------------------------------------------------------
    // Each programme channel radiates the same power from 3, 5, 7 or 9
    // hangs as from one hang of a pair, and the hangs mirror each other.
    let mut worst = 0.0f64;
    for n in [3usize, 5, 7, 9] {
        let power: f64 = (0..n).map(|i| pan_mix(n, i)[0].powi(2)).sum();
        worst = worst.max((power - 1.0).abs());
        for i in 0..n {
            let (a, b) = (pan_mix(n, i), pan_mix(n, n - 1 - i));
            worst = worst.max((a[0] - b[1]).abs()).max((a[1] - b[0]).abs());
        }
    }
    v.push(check(
        "frontal systems of 3 to 9 hangs: power per channel and left/right symmetry",
        "constant-power panning",
        worst,
        "< 1e-12".into(),
        worst < 1e-12,
    ));

    // ---- array processing -------------------------------------------------------------
    // In the arena the level of a main hang along its axis should follow
    // the target (−2 dB per doubling of distance) more closely with the
    // processing than without, also at 8 kHz where the air takes its toll.
    let deviation = |processing: bool, f0: f64| -> f64 {
        let mut s = crate::presets::preset("arena").expect("preset");
        s.rig.tuning.processing = processing.then(Default::default);
        let room = Room::from_venue(&s.venue).expect("room");
        let c = s.atmosphere.speed_of_sound();
        let rig = resolve_rig(&s.rig, &s.venue, &room, 48000.0, &s.atmosphere).expect("rig");
        let arr = &rig.arrays[0];
        let origin = arr.centroid();
        let m = &s.rig.main;
        let az = m.toe_in_deg.to_radians();
        let prof = Profile::sample(&room, &s.venue, -m.x, m.y, az, 0.0);
        let pts = crate::processing::audience_points(&prof, -m.x, m.y, az, 15);
        let err: Vec<f64> = pts
            .iter()
            .map(|p| {
                let n = 9;
                let e: f64 = (0..n)
                    .map(|i| {
                        let f = f0 * 2f64.powf((i as f64 / (n - 1) as f64 - 0.5) / 3.0);
                        pressure_with(
                            &arr.elements,
                            *p,
                            f,
                            c,
                            Some(&s.atmosphere),
                            &rig.eq_gains(f),
                        )
                        .norm_sqr()
                    })
                    .sum::<f64>()
                    / n as f64;
                10.0 * e.log10() + 2.0 * (*p - origin).norm().log2()
            })
            .collect();
        let mean = err.iter().sum::<f64>() / err.len() as f64;
        (err.iter().map(|e| (e - mean).powi(2)).sum::<f64>() / err.len() as f64).sqrt()
    };
    let (before, after) = (
        0.5 * (deviation(false, 4000.0) + deviation(false, 8000.0)),
        0.5 * (deviation(true, 4000.0) + deviation(true, 8000.0)),
    );
    v.push(check(
        "array processing: deviation from the target level along the arena (4 and 8 kHz)",
        "target: −2 dB per doubling of distance",
        after,
        format!(
            "< {:.1} dB (two thirds of the {before:.1} dB without processing)",
            before / 1.5
        ),
        after < before / 1.5,
    ));

    // ---- fills and flown subs ------------------------------------------------------------
    let mut s = crate::presets::preset("arena").expect("preset");
    s.rig.front_fills = Some(FrontFillSpec {
        count: 6,
        cabinet: named("fill-8").expect("catalogue"),
        y: 16.2,
        span: 20.0,
        height: 1.3,
        tilt_deg: 0.0,
        gain_db: 0.0,
        stereo: false,
    });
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
    let room = Room::from_venue(&s.venue).expect("room");
    let c = s.atmosphere.speed_of_sound();
    let rig = resolve_rig(&s.rig, &s.venue, &room, 48000.0, &s.atmosphere).expect("rig");
    let rig = &rig;
    let fills = rig
        .arrays
        .iter()
        .find(|a| a.kind == ArrayKind::FrontFill)
        .expect("front fills");
    // In front of the fill nearest the centre, 4 m into the audience.
    let x_ref = fills
        .elements
        .iter()
        .map(|e| e.pos.x)
        .fold(f64::INFINITY, |a, x| if x.abs() < a.abs() { x } else { a });
    let p = Vec3::new(x_ref, 16.2 + 4.0, s.venue.audience.ear_height);
    let mains = rig
        .arrays
        .iter()
        .filter(|a| a.kind == ArrayKind::Main)
        .flat_map(|a| a.elements.iter());
    let lead = (mean_arrival(fills.elements.iter(), p, c) - mean_arrival(mains, p, c)) * 1000.0;
    v.push(check(
        "front fills: arrival relative to the main hangs in their zone",
        "time alignment of fill systems",
        lead,
        "0 ± 0.1 ms".into(),
        lead.abs() < 0.1,
    ));
    // The fills are as loud along their row as the main system is at the
    // mixing position, the way a system is levelled on site: the same
    // signal in both channels, the powers of the hangs added. The level
    // 4 m in front of the row is averaged from half-way to one neighbour
    // to half-way to the other; it is sampled far more densely than the
    // tuning does (201 positions, 1/48 octave).
    let ear = s.venue.audience.ear_height;
    let foh = Vec3::new(s.venue.foh.x, s.venue.foh.y, ear);
    let freqs: Vec<f64> = (0..=96)
        .map(|i| 500.0 * 2f64.powf(i as f64 / 48.0))
        .collect();
    let spacing = 20.0 / 5.0;
    let (mut p_fill, mut p_main) = (0.0, 0.0);
    for &f in &freqs {
        let g = rig.eq_gains(f);
        for i in 0..=200 {
            let x = x_ref + spacing * (i as f64 / 200.0 - 0.5);
            let q = Vec3::new(x, 16.2 + 4.0, ear);
            p_fill += pressure_with(&fills.elements, q, f, c, Some(&s.atmosphere), &g).norm_sqr()
                / 201.0
                * (fills.mix[0] + fills.mix[1]).powi(2);
        }
        for a in rig.arrays.iter().filter(|a| a.kind == ArrayKind::Main) {
            p_main += pressure_with(&a.elements, foh, f, c, Some(&s.atmosphere), &g).norm_sqr()
                * (a.mix[0] + a.mix[1]).powi(2);
        }
    }
    let fill_level = 10.0 * (p_fill / p_main).log10();
    v.push(check(
        "front fills: level along the row re the main hangs at FOH (mono programme)",
        "level of fill systems (same signal in both channels, powers of the hangs added)",
        fill_level,
        "0 ± 0.3 dB".into(),
        fill_level.abs() < 0.3,
    ));

    // ---- two subwoofer systems, and subs with tops ---------------------------------
    // A ground line with arc delay and flown cardioid subs do not arrive at
    // FOH as two clean impulses, so arrival times say little. What counts is
    // their sum: over the sub band (weighted with the sub filter) it must be
    // as large as any delay between the two systems can make it. The delay
    // is searched here by brute force.
    s.rig.subs = SubLayout::CardioidBroadside {
        y: 16.6,
        count: 12,
        span: 22.0,
        depth: 0.7,
        arc_deg: 60.0,
    };
    let rig = resolve_rig(&s.rig, &s.venue, &room, 48000.0, &s.atmosphere).expect("rig");
    let (ground, flown): (Vec<SubUnit>, Vec<SubUnit>) =
        rig.subs.iter().cloned().partition(|u| u.pos.z < 1.0);
    let fx = s.rig.tuning.crossover_hz;
    let band: Vec<f64> = (20..=(1.5 * fx) as usize).map(|f| f as f64).collect();
    let best_of = |a: &dyn Fn(f64) -> Complex64, b: &dyn Fn(f64) -> Complex64, freqs: &[f64]| {
        let pa: Vec<Complex64> = freqs.iter().map(|&f| a(f)).collect();
        let pb: Vec<Complex64> = freqs.iter().map(|&f| b(f)).collect();
        let sum = |d: f64| -> f64 {
            freqs
                .iter()
                .zip(pa.iter().zip(&pb))
                .map(|(&f, (x, y))| {
                    (x + y * Complex64::from_polar(1.0, -2.0 * PI * f * d)).norm_sqr()
                })
                .sum()
        };
        let best = (-800..=800)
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
    };
    let sub_filter = |f: f64| rig.sub_filter.response(f, 48000.0);
    let (re_best, re_power) = best_of(
        &|f| subs_pressure(&ground, s.venue.foh, f, c) * sub_filter(f),
        &|f| subs_pressure(&flown, s.venue.foh, f, c) * sub_filter(f),
        &band,
    );
    v.push(check(
        "flown and ground subs (arc-delayed line): their sum at FOH re the best any delay gives",
        "alignment of two subwoofer systems on their sum over the sub band",
        re_best,
        format!("> -0.1 dB (and above the sum of their powers: {re_power:+.2} dB)"),
        re_best > -0.1 && re_power > 0.0 && !flown.is_empty() && !ground.is_empty(),
    ));
    // The same for the subs against the hangs over the crossover region.
    let region: Vec<f64> = ((0.6 * fx) as usize..=(1.6 * fx) as usize)
        .map(|f| f as f64)
        .collect();
    let tops = |f: f64| {
        let g = rig.eq_gains(f);
        rig.arrays
            .iter()
            .filter(|a| a.kind == ArrayKind::Main || a.kind == ArrayKind::Side)
            .fold(Complex64::new(0.0, 0.0), |acc, a| {
                acc + pressure_with(&a.elements, s.venue.foh, f, c, None, &g)
                    * (a.mix[0] + a.mix[1])
            })
            * rig.top_filter.response(f, 48000.0)
    };
    let (re_best, re_power) = best_of(
        &tops,
        &|f| subs_pressure(&rig.subs, s.venue.foh, f, c) * sub_filter(f),
        &region,
    );
    v.push(check(
        "subs (flown + arc-delayed line) and hangs: their sum at FOH re the best any delay gives",
        "alignment of subs and tops on their sum over the crossover region",
        re_best,
        format!("> -0.2 dB (and above the sum of their powers: {re_power:+.2} dB)"),
        re_best > -0.2 && re_power > 0.0,
    ));
    v
}

/// The level of the subwoofers as a measurement of the finished rendering
/// shows it, against the level the tuning asks for.
fn tuned_sub_level() -> Check {
    let mut worst = 0.0f64;
    for name in ["club", "hall", "arena", "outdoor"] {
        let scene = crate::presets::preset(name).expect("preset");
        let got = crate::simulate::rendered_sub_level_db(&scene, 48000.0, 4).expect("rendering");
        let err = got - scene.rig.tuning.sub_level_db;
        if err.abs() > worst.abs() {
            worst = err;
        }
    }
    check(
        "subwoofer level measured in the rendered room (club, hall, arena, open air; 4 renderings each)",
        "the tuning's target: +4 dB re 250 Hz – 2 kHz inside the analyser's windows",
        worst,
        "within ±1 dB of the target".into(),
        worst.abs() < 1.0,
    )
}

/// Below the low cut of the subwoofers the response has to fall as their
/// filter does, reverberation included.
fn below_the_subwoofers() -> Check {
    use crate::simulate::{InputLayout, OutputLayout, Simulator};
    let fs = 48000.0;
    let mut scene = crate::presets::preset("arena").expect("preset");
    scene.listener.receiver = ReceiverKind::Omni;
    let ir = Simulator::new(fs)
        .simulate_layout(&scene, InputLayout::Mono, OutputLayout::Mono)
        .expect("simulation");
    let h: Vec<f64> = ir.h[0][0].iter().map(|v| *v as f64).collect();
    // Energy in a band by a plain DFT on a 0.25 Hz grid.
    let band = |lo: f64, hi: f64| -> f64 {
        let mut e = 0.0;
        let mut f = lo;
        while f < hi {
            let w = 2.0 * PI * f / fs;
            e += h
                .iter()
                .enumerate()
                .fold(Complex64::new(0.0, 0.0), |acc, (i, v)| {
                    acc + Complex64::from_polar(*v, -w * i as f64)
                })
                .norm_sqr();
            f += 0.25;
        }
        e
    };
    let got = 10.0 * (band(5.0, 20.0) / band(40.0, 80.0)).log10();
    // The same ratio for the filter of the subwoofers alone (fourth-order
    // high-pass at the low cut, flat above).
    let cut = scene.rig.tuning.sub_low_cut_hz;
    let hp = |f: f64| (f / cut).powi(8) / (1.0 + (f / cut).powi(8));
    let sum = |lo: f64, hi: f64| -> f64 {
        let mut e = 0.0;
        let mut f = lo;
        while f < hi {
            e += hp(f);
            f += 0.25;
        }
        e
    };
    let filter = 10.0 * (sum(5.0, 20.0) / sum(40.0, 80.0)).log10();
    check(
        "arena: energy at 5–20 Hz re 40–80 Hz, against that of the subwoofers' own low cut",
        "fourth-order high-pass at 30 Hz (up to 0.4.2 the reverberation spilled down to 0 Hz: +13 dB)",
        got - filter,
        "within ±4 dB".into(),
        (got - filter).abs() < 4.0,
    )
}

/// The wave-based low band must not leave anything at the end of a
/// response that nearly fills its buffer.
fn modal_tail() -> Check {
    use crate::simulate::{InputLayout, OutputLayout, Simulator};
    let fs = 48000.0;
    // The hall, empty: its response is 2.3 s long, 0.44 s short of a
    // power of two — the case in which versions up to 0.4.2 let the
    // pre-echo of the band limit come back amplified at the end.
    let mut scene = crate::presets::preset("hall").expect("preset");
    scene.venue.occupancy = 0.0;
    scene.listener.receiver = ReceiverKind::Omni;
    let ir = Simulator::new(fs)
        .simulate_layout(&scene, InputLayout::Mono, OutputLayout::Mono)
        .expect("simulation");
    let mut h: Vec<f64> = ir.h[0][0].iter().map(|v| *v as f64).collect();
    // 20–120 Hz, then the energy of the last 0.3 s against the 0.3 s
    // before them: a decay falls, the artefact rose by 20 dB.
    crate::iir::butter_highpass(fs, 20.0, 4).process(&mut h);
    crate::iir::butter_lowpass(fs, 120.0, 4).process(&mut h);
    let n = h.len();
    let step = (0.3 * fs) as usize;
    let energy = |from: usize, to: usize| h[from..to].iter().map(|v| v * v).sum::<f64>();
    let rise = 10.0 * (energy(n - step, n) / energy(n - 2 * step, n - step)).log10();
    check(
        "wave-based low band: no energy returns at the end of a response that fills its buffer",
        "a decay only falls (the last 0.3 s against the 0.3 s before; +20 dB up to 0.4.2)",
        rise,
        "below 0 dB".into(),
        rise < 0.0 && ir.info.wave_bass_hz.is_some(),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn all_checks_pass() {
        let checks = super::run();
        let failed: Vec<_> = checks.iter().filter(|c| !c.passed).collect();
        for c in &checks {
            eprintln!(
                "{:>5} {:<62} {:>10.4}  ({})",
                if c.passed { "PASS" } else { "FAIL" },
                c.name,
                c.value,
                c.expected
            );
        }
        assert!(failed.is_empty(), "failed: {failed:#?}");
    }
}
