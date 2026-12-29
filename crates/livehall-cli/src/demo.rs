//! A procedurally generated test track (drums, bass, pad, arpeggio) so the
//! engine can be heard without any audio files. Deterministic.

use std::f32::consts::TAU;

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

fn midi(n: f32) -> f32 {
    440.0 * 2f32.powf((n - 69.0) / 12.0)
}

/// `(left, right)` at `fs`, `seconds` long, peak-normalised to −3 dBFS.
pub fn track(fs: f32, seconds: f32) -> (Vec<f32>, Vec<f32>) {
    let n = (fs * seconds) as usize;
    let mut l = vec![0f32; n];
    let mut r = vec![0f32; n];
    let bpm = 124.0;
    let beat = 60.0 / bpm;
    let bar = 4.0 * beat;
    // Am – F – C – G
    let chords: [[f32; 3]; 4] = [
        [57.0, 60.0, 64.0],
        [53.0, 57.0, 60.0],
        [48.0, 52.0, 55.0],
        [55.0, 59.0, 62.0],
    ];
    let roots = [33.0, 29.0, 36.0, 31.0];
    let mut rng = Rng(0xC0FF_EE11);
    let mut hp_l = 0f32;
    let mut hp_prev = 0f32;
    let mut bass_lp = 0f32;
    let mut pad_lp = [0f32; 2];
    let mut snare_bp = [0f32; 2];
    for i in 0..n {
        let t = i as f32 / fs;
        let bar_idx = ((t / bar) as usize) % 4;
        let tb = t % beat; // time since beat
        let beat_no = ((t / beat) as usize) % 4;
        let t8 = t % (beat / 2.0);
        let eighth_no = (t / (beat / 2.0)) as usize;
        let t16 = t % (beat / 4.0);
        let sixteenth = (t / (beat / 4.0)) as usize;
        let mut sl = 0f32;
        let mut sr = 0f32;

        // Kick: pitch-swept sine.
        let f_k = 48.0 + 110.0 * (-tb / 0.03).exp();
        let ph_k = TAU * (48.0 * tb + 110.0 * 0.03 * (1.0 - (-tb / 0.03).exp()));
        let _ = f_k;
        let kick = ph_k.sin() * (-tb / 0.22).exp() * 0.9;
        sl += kick;
        sr += kick;

        // Snare on 2 and 4: tuned body + band-passed noise.
        if beat_no == 1 || beat_no == 3 {
            let noise = rng.next();
            // two-pole band-pass around 1.8 kHz
            let w = TAU * 1800.0 / fs;
            let q = 1.2;
            let a = w / q;
            let y = noise * a + snare_bp[0] * (2.0 - a - w * w) - snare_bp[1] * (1.0 - a);
            snare_bp[1] = snare_bp[0];
            snare_bp[0] = y.clamp(-4.0, 4.0);
            let body = (TAU * 190.0 * tb).sin() * (-tb / 0.06).exp();
            let s = (0.5 * y * (-tb / 0.13).exp() + 0.45 * body) * 0.8;
            sl += s;
            sr += s;
        } else {
            snare_bp = [0.0; 2];
        }

        // Closed hi-hat on the off-beat eighths (slightly right).
        if eighth_no % 2 == 1 {
            let x = rng.next();
            hp_l = 0.92 * (hp_l + x - hp_prev);
            hp_prev = x;
            let h = hp_l * (-t8 / 0.035).exp() * 0.22;
            sl += 0.7 * h;
            sr += h;
        }

        // Bass: filtered saw on eighths.
        let fb = midi(roots[bar_idx] + if eighth_no % 4 == 3 { 12.0 } else { 0.0 });
        let saw = 2.0 * ((fb * t) % 1.0) - 1.0;
        let env_b = (-t8 / 0.25).exp() * (1.0 - (-t8 / 0.004).exp());
        bass_lp += (saw - bass_lp) * (TAU * 420.0 / fs);
        let b = bass_lp * env_b * 0.55;
        sl += b;
        sr += b;

        // Pad: detuned saws, slow attack within each bar.
        let tbar = t % bar;
        let env_p = (1.0 - (-tbar / 0.35).exp()) * (0.6 + 0.4 * (-tbar / 1.5).exp());
        let mut pl = 0f32;
        let mut pr = 0f32;
        for &note in &chords[bar_idx] {
            let f = midi(note);
            pl += 2.0 * ((f * 0.997 * t) % 1.0) - 1.0;
            pr += 2.0 * ((f * 1.003 * t + 0.31) % 1.0) - 1.0;
        }
        let k = TAU * 1400.0 / fs;
        pad_lp[0] += (pl - pad_lp[0]) * k;
        pad_lp[1] += (pr - pad_lp[1]) * k;
        sl += pad_lp[0] * env_p * 0.09;
        sr += pad_lp[1] * env_p * 0.09;

        // Arpeggio on sixteenths (left).
        let note = chords[bar_idx][sixteenth % 3] + 24.0;
        let fa = midi(note);
        let env_a = (-t16 / 0.09).exp();
        let arp = ((TAU * fa * t).sin() + 0.3 * (TAU * 2.0 * fa * t).sin()) * env_a * 0.16;
        sl += arp;
        sr += 0.35 * arp;

        l[i] = sl;
        r[i] = sr;
    }
    // Fade in/out and normalise.
    let fade = (0.01 * fs) as usize;
    for i in 0..fade.min(n) {
        let g = i as f32 / fade as f32;
        l[i] *= g;
        r[i] *= g;
        l[n - 1 - i] *= g;
        r[n - 1 - i] *= g;
    }
    let peak = l
        .iter()
        .chain(r.iter())
        .fold(0f32, |m, v| m.max(v.abs()))
        .max(1e-9);
    let g = 10f32.powf(-3.0 / 20.0) / peak;
    l.iter_mut().for_each(|v| *v *= g);
    r.iter_mut().for_each(|v| *v *= g);
    (l, r)
}

/// Make the track as loud as a commercial master: driven into a soft
/// clipper until its peaks stand only 9 dB above its average level (the
/// plain track: 15 dB), then set to peak at −0.3 dBFS. The plain track is a
/// polite test signal; music as it is sold leaves a venue simulation far
/// less headroom, and this is the signal to try that with.
pub fn master(l: &mut [f32], r: &mut [f32]) {
    const CREST_DB: f32 = 9.0;
    let peak = |l: &[f32], r: &[f32]| {
        l.iter()
            .chain(r.iter())
            .fold(0f32, |m, v| m.max(v.abs()))
            .max(1e-9)
    };
    let scale = 1.0 / peak(l, r);
    let crest_db = |drive: f32| {
        let (mut p, mut sum) = (0f32, 0f64);
        for &v in l.iter().chain(r.iter()) {
            let y = (drive * v * scale).tanh();
            p = p.max(y.abs());
            sum += (y as f64) * (y as f64);
        }
        let rms = (sum / (2 * l.len()).max(1) as f64).sqrt() as f32;
        20.0 * (p / rms.max(1e-9)).log10()
    };
    // The harder the drive, the lower the crest factor: bisection.
    let (mut lo, mut hi) = (0.05f32, 50.0f32);
    for _ in 0..40 {
        let mid = (lo * hi).sqrt();
        if crest_db(mid) > CREST_DB {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let drive = (lo * hi).sqrt();
    for v in l.iter_mut().chain(r.iter_mut()) {
        *v = (drive * *v * scale).tanh();
    }
    let g = 10f32.powf(-0.3 / 20.0) / peak(l, r);
    l.iter_mut().chain(r.iter_mut()).for_each(|v| *v *= g);
}
