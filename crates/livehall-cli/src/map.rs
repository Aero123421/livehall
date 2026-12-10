//! Direct-sound coverage map of the PA over the audience (floor and stands),
//! as SVG — the kind of plot used when designing a line-array system.

use livehall::acoustics::geometry::Room;
use livehall::acoustics::math::Vec3;
use livehall::acoustics::rig::ArrayKind;
use livehall::Scene;
use std::fmt::Write;

pub struct Coverage {
    pub svg: String,
    pub mean_db: f64,
    pub std_db: f64,
    pub min_db: f64,
    pub max_db: f64,
    /// Share of the audience area within ±3 dB of the median level.
    pub within_3db: f64,
}

fn colour(t: f64) -> (u8, u8, u8) {
    // viridis-like control points
    const P: [(f64, f64, f64); 6] = [
        (68.0, 1.0, 84.0),
        (65.0, 68.0, 135.0),
        (42.0, 120.0, 142.0),
        (34.0, 168.0, 132.0),
        (122.0, 209.0, 81.0),
        (253.0, 231.0, 37.0),
    ];
    let t = t.clamp(0.0, 1.0) * (P.len() - 1) as f64;
    let i = (t as usize).min(P.len() - 2);
    let f = t - i as f64;
    let a = P[i];
    let b = P[i + 1];
    (
        (a.0 + (b.0 - a.0) * f) as u8,
        (a.1 + (b.1 - a.1) * f) as u8,
        (a.2 + (b.2 - a.2) * f) as u8,
    )
}

/// Coverage at ear height in the octave band around `band_hz`, relative to
/// FOH. The audience is the floor area plus all raked seating.
pub fn coverage(scene: &Scene, name: &str, band_hz: f64) -> Result<Coverage, String> {
    let fs = 48000.0;
    let v = &scene.venue;
    let room = Room::from_venue(v).map_err(|e| e.to_string())?;
    let atm = scene.atmosphere;
    let c = atm.speed_of_sound();
    let rig = livehall::acoustics::simulate::tuned_rig(scene, fs).map_err(|e| e.to_string())?;
    let freqs: Vec<f64> = (0..9)
        .map(|k| band_hz * 2f64.powf((k as f64 / 8.0) - 0.5))
        .collect();
    let level = |p: Vec3| -> f64 {
        let e: f64 = freqs
            .iter()
            .map(|&f| rig.direct_pressure(p, f, fs, c, &atm).norm_sqr())
            .sum();
        10.0 * (e / freqs.len() as f64).max(1e-30).log10()
    };
    let a = &v.audience;
    let ear = a.ear_height;
    let reference = level(Vec3::new(v.foh.x, v.foh.y, ear));
    // Grid over the whole plan; a cell belongs to the audience if it lies in
    // the floor area or on a stand.
    let cell = (v.width.max(v.depth) / 90.0).max(0.25);
    let (nx, ny) = (
        (v.width / cell).ceil() as usize,
        (v.depth / cell).ceil() as usize,
    );
    let mut cells: Vec<(f64, f64, f64)> = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            let x = -v.width / 2.0 + (i as f64 + 0.5) * cell;
            let y = (j as f64 + 0.5) * cell;
            let fh = room.floor_height(x, y);
            let on_floor = x.abs() <= a.half_width && y >= a.y[0] && y <= a.y[1];
            let p = Vec3::new(x, y, fh + ear);
            let on_stand = fh > 0.05 && y >= v.stage_depth;
            if (on_floor || on_stand) && room.contains(p, 0.2) {
                cells.push((x, y, level(p) - reference));
            }
        }
    }
    if cells.is_empty() {
        return Err("the venue has no audience area".into());
    }
    let n = cells.len() as f64;
    let mean = cells.iter().map(|c| c.2).sum::<f64>() / n;
    let std = (cells.iter().map(|c| (c.2 - mean).powi(2)).sum::<f64>() / n).sqrt();
    let min = cells.iter().map(|c| c.2).fold(f64::INFINITY, f64::min);
    let max = cells.iter().map(|c| c.2).fold(f64::NEG_INFINITY, f64::max);
    let mut sorted: Vec<f64> = cells.iter().map(|c| c.2).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = sorted[sorted.len() / 2];
    let within = cells.iter().filter(|c| (c.2 - median).abs() <= 3.0).count() as f64 / n;

    // ---- SVG ------------------------------------------------------------
    let (lo, hi) = (-12.0, 6.0);
    let scale = 560.0 / v.width.max(v.depth * 0.75);
    let (mx, my) = (40.0, 60.0);
    let px = |x: f64| mx + (x + v.width / 2.0) * scale;
    let py = |y: f64| my + y * scale;
    let title = format!("{name} — direct sound, {band_hz:.0} Hz octave, relative to FOH");
    let summary = format!(
        "audience mean {:+.1} dB, std {:.1} dB, range {:+.1} … {:+.1} dB, {:.0} % within ±3 dB of the median",
        mean,
        std,
        min,
        max,
        within * 100.0
    );
    // A long, narrow venue makes a narrow picture: wide enough for its two
    // lines of text all the same (about 0.56 em per character).
    let text_width = |text: &str, size: f64| mx + 0.56 * size * text.chars().count() as f64 + 20.0;
    let w = (v.width * scale + 2.0 * mx + 90.0)
        .max(text_width(&title, 15.0))
        .max(text_width(&summary, 12.0));
    let h = v.depth * scale + my + 60.0;
    let mut s = String::new();
    let _ = write!(
        s,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" font-family="sans-serif" font-size="12">
<rect width="100%" height="100%" fill="#111"/>
<text x="{mx}" y="24" fill="#eee" font-size="15">{}</text>
<text x="{mx}" y="42" fill="#aaa">{summary}</text>
"##,
        // The name is the title of a venue pack: anybody's text.
        title
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    );
    let _ = write!(
        s,
        r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="none" stroke="#666"/>
<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="#333"/>
<text x="{:.1}" y="{:.1}" fill="#aaa" text-anchor="middle">STAGE</text>
"##,
        px(-v.width / 2.0),
        py(0.0),
        v.width * scale,
        v.depth * scale,
        px(-v.width / 2.0),
        py(0.0),
        v.width * scale,
        v.stage_depth * scale,
        px(0.0),
        py(v.stage_depth / 2.0) + 4.0
    );
    let cw = cell * scale;
    for (x, y, g) in &cells {
        let (r, gg, b) = colour((g - lo) / (hi - lo));
        let _ = writeln!(
            s,
            r##"<rect x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}" fill="rgb({r},{gg},{b})"/>"##,
            px(x - cell / 2.0),
            py(y - cell / 2.0),
            cw + 0.3,
            cw + 0.3
        );
    }
    // Outline of the flat floor (where the stands begin).
    let _ = writeln!(
        s,
        r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="none" stroke="#fff" stroke-opacity="0.35" stroke-dasharray="4 3"/>"##,
        px(-a.half_width),
        py(a.y[0]),
        2.0 * a.half_width * scale,
        (a.y[1] - a.y[0]) * scale
    );
    for arr in &rig.arrays {
        let fill = if arr.kind == ArrayKind::Delay {
            "#4cf"
        } else {
            "#f44"
        };
        if arr.kind == ArrayKind::FrontFill {
            // Every loudspeaker of the row.
            for e in &arr.elements {
                let _ = writeln!(
                    s,
                    r##"<circle cx="{:.1}" cy="{:.1}" r="2.5" fill="#f9c" stroke="#000" stroke-width="0.5"/>"##,
                    px(e.pos.x),
                    py(e.pos.y)
                );
            }
            continue;
        }
        let p = arr.elements[0].pos;
        let _ = writeln!(
            s,
            r##"<circle cx="{:.1}" cy="{:.1}" r="5" fill="{fill}" stroke="#000"/>"##,
            px(p.x),
            py(p.y)
        );
    }
    for u in &rig.subs {
        let _ = writeln!(
            s,
            r##"<rect x="{:.1}" y="{:.1}" width="4" height="4" fill="#fa0"/>"##,
            px(u.pos.x) - 2.0,
            py(u.pos.y) - 2.0
        );
    }
    let _ = writeln!(
        s,
        r##"<path d="M{:.1} {:.1} l8 8 m0 -8 l-8 8" stroke="#fff" stroke-width="2"/><text x="{:.1}" y="{:.1}" fill="#fff">FOH</text>"##,
        px(v.foh.x) - 4.0,
        py(v.foh.y) - 4.0,
        px(v.foh.x) + 8.0,
        py(v.foh.y) + 4.0
    );
    // legend
    let lx = px(v.width / 2.0) + 20.0;
    for k in 0..=18 {
        let t = k as f64 / 18.0;
        let (r, g, b) = colour(t);
        let _ = writeln!(
            s,
            r##"<rect x="{lx:.1}" y="{:.1}" width="16" height="12" fill="rgb({r},{g},{b})"/>"##,
            my + (18 - k) as f64 * 12.0
        );
    }
    let _ = write!(
        s,
        r##"<text x="{:.1}" y="{:.1}" fill="#ccc">{:+.0} dB</text><text x="{:.1}" y="{:.1}" fill="#ccc">{:+.0} dB</text>
<circle cx="{:.1}" cy="{:.1}" r="5" fill="#f44"/><text x="{:.1}" y="{:.1}" fill="#ccc">hang</text>
<circle cx="{:.1}" cy="{:.1}" r="5" fill="#4cf"/><text x="{:.1}" y="{:.1}" fill="#ccc">delay</text>
<circle cx="{:.1}" cy="{:.1}" r="2.5" fill="#f9c"/><text x="{:.1}" y="{:.1}" fill="#ccc">front fill</text>
<rect x="{:.1}" y="{:.1}" width="4" height="4" fill="#fa0"/><text x="{:.1}" y="{:.1}" fill="#ccc">sub</text>
</svg>
"##,
        lx + 20.0,
        my + 10.0,
        hi,
        lx + 20.0,
        my + 18.0 * 12.0 + 10.0,
        lo,
        lx + 8.0,
        my + 262.0,
        lx + 20.0,
        my + 266.0,
        lx + 8.0,
        my + 282.0,
        lx + 20.0,
        my + 286.0,
        lx + 8.0,
        my + 302.0,
        lx + 20.0,
        my + 306.0,
        lx + 6.0,
        my + 320.0,
        lx + 20.0,
        my + 326.0
    );
    Ok(Coverage {
        svg: s,
        mean_db: mean,
        std_db: std,
        min_db: min,
        max_db: max,
        within_3db: within,
    })
}
