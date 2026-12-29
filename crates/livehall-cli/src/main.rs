//! `livehall` command-line tool.

// A downstream command like head can close its pipe early. Other I/O
// failures must be visible to callers redirecting JSON or CSV output.
fn stdout_result(result: std::io::Result<()>) {
    if let Err(error) = result {
        if error.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("error writing stdout: {error}");
        std::process::exit(2);
    }
}
macro_rules! println {
    ($($arg:tt)*) => {{
        use std::io::Write;
        stdout_result(writeln!(std::io::stdout(), $($arg)*));
    }};
}
macro_rules! print {
    ($($arg:tt)*) => {{
        use std::io::Write;
        stdout_result(write!(std::io::stdout(), $($arg)*));
    }};
}

mod demo;
mod map;
mod wav;

use livehall::acoustics::bands::OCTAVE_LABELS;
use livehall::acoustics::material::LIBRARY;
use livehall::acoustics::scene::Quality;
use livehall::acoustics::simulate::{eyring_t_mid, info_json, receiver_by_name};
use livehall::acoustics::{metrics, presets, validation};
use livehall::acoustics::{RigLibrary, RigPack, VenueLibrary, VenuePack};
use livehall::render::limiter::Timing;
use livehall::render::{Convolver, Limiter, PartitionPlan, PreparedIr};
use livehall::{
    create, EngineConfig, InputLayout, OutputLayout, ReceiverKind, Scene, Simulator, Vec3,
};
use std::collections::HashMap;
use std::process::ExitCode;
use std::time::Instant;

const HELP: &str = "\
livehall — hear a live PA system in a venue (physically based)

USAGE
  livehall <command> [options]

COMMANDS
  render <in.wav> <out.wav>   Render audio through the venue (adds the reverb tail)
  ir <out.wav>                Export the impulse responses (float WAV, one channel per
                              input→output pair; stereo → receiver: LL LR RL RR)
  analyze                     ISO 3382 parameters (T20, T30, EDT, C80, D50, Ts) per octave
  map [--out map.svg]         Direct-sound coverage map of the PA over the audience
  bench                       Simulation and real-time rendering performance
  validate                    Physics and DSP validation suite (exit code 1 on failure)
  walk <in.wav> <out.wav>     Render while walking through the venue (real-time engine,
                              --from SEAT --to SEAT [--steps N], default front → back)
  demo-signal <out.wav>       Generate a test track (drums, bass, pad, arpeggio);
                              --loud: as loud as a commercial master
  scene                       Print the scene as JSON (edit it, then use --scene)
  presets | materials         List venues and seats / materials
  rigs | cabinets             List the PA rigs (--rig; with --preset: as fitted to that
                              venue) / the cabinet models they use
  rig show                    The placed and tuned rig as a table (arrays, angles, delays)
  rig polar [--freq HZ]       Horizontal pattern of the subwoofer array (CSV: degrees, dB)
  rig throw [--band HZ]       Level of a main hang from the first row to the last (CSV)
  rig check <pack.json>       Check a rig pack and fit it to every venue
  rig export <id>             Print a rig as a pack (a template for your own)
  venue check <pack.json>     Check a venue pack and print its acoustics
  venue export <id>           Print a venue as a pack (a template for your own)
  version                     Print the version (also: --version, -V)

SCENE OPTIONS
  --preset NAME       club | livehouse | jazz-club | cinema | hall | theater |
                      concert-hall | church | gym | warehouse | arena | octagon |
                      expo | dome | tent | amphitheatre | stadium | outdoor |
                      any pack in --venue-dir  (default arena; see: livehall presets)
  --scene FILE        scene JSON instead of a preset
  --seat NAME         front | foh | middle | back | side | stands  (default foh)
  --pos X,Y,Z         listener position in metres (x right, y away from stage, z up)
  --yaw DEG           head yaw, 0 = facing the stage, + = turned right
  --mode MODE         binaural (headphones) | stereo (ORTF) | xy | ab | blumlein | omni
  --quality Q         draft | standard | high                     (default standard)
  --mix D,R,L         dB for direct sound, early reflections, late reverb
                      Modal bass uses the mean dB. To sum separate stems use
                      --geometric-bass on every stem and the reference IR.
  --sub-db DB         subwoofer level relative to flat (usually +7, cinema +9)
  --occupancy 0..1    share of the audience that is there: 0 = the empty venue
                      (a sound check; how room acoustics are measured), 1 = full
  --temp C --humidity PCT --diffusion 0..1 --seed N
  --geometric-bass    disable the wave-based (room mode) low band of small rooms
  --no-towers         remove the delay towers (to hear what they do)

PA RIG
  --rig NAME|FILE     another PA in the same venue: point-source | column |
                      constant-curvature | compact-line | cardioid-stacks |
                      centre-cluster | lcr | touring | touring-arc |
                      touring-endfire | touring-large | arena-270 | arena-delays |
                      festival | distributed | frontal-5 | frontal-7 | frontal-9,
                      or a rig pack file (see: livehall rigs)
  --rig-dir DIR       more rig packs for --rig (also: env LIVEHALL_RIGS)
  --processing        array processing on the line arrays (even level front to back)
  --no-processing     … off, for rigs that come with it
  --no-fills          remove the front fills

VENUES AND CHANNELS
  --venue FILE        a venue pack (JSON) instead of a preset
  --venue-dir DIR     more venue packs for --preset (also: env LIVEHALL_VENUES)
  --in LAYOUT         render/ir: mono | stereo | stereo+sub (left, right, sub send)
                      Three-channel input requires explicit --in stereo+sub.
  --split             render/ir: write named mono files instead of one WAV,
                      e.g. room-left-to-right.wav for ir room.wav --split
  --out LAYOUT        render/ir: receiver (2 ch, see --mode) | mono | ambisonics
                      (first order, AmbiX: W Y Z X)

OTHER OPTIONS
  render:  --bits 16|24|32 (default 24)  --gain DB (level before the peak handling)
           A rendering over -1 dBFS is turned down as a whole (the default);
           --limiter limits its peaks instead (as the real-time engine does),
           --limit-top DB does both: the limiter takes the top DB dB off the
           peaks and the file is turned down as a whole by the rest (3 keeps
           most of the level; the limiter then works on the loudest hits only),
           --old-limiter limits as versions up to 0.4.1 did (to compare),
           --no-limiter leaves it as it is.
  walk:    --from SEAT --to SEAT --steps N, mono/stereo WAV only
  map:     --band HZ (default 1000)
  bench:   --seconds S (default 20)  --block N (default 128)
  analyze: --mono (mono signal on both hangs instead of uncorrelated L/R)  --json
  validate: --json
";

struct Args {
    pos: Vec<String>,
    opts: HashMap<String, String>,
    flags: Vec<String>,
}

const SWITCHES: [&str; 14] = [
    "split",
    "version",
    "limiter",
    "old-limiter",
    "no-limiter",
    "loud",
    "json",
    "help",
    "geometric-bass",
    "mono",
    "no-towers",
    "no-fills",
    "processing",
    "no-processing",
];

/// Options that take a value.
const OPTIONS: [&str; 31] = [
    "preset",
    "scene",
    "seat",
    "pos",
    "yaw",
    "mode",
    "quality",
    "mix",
    "sub-db",
    "temp",
    "humidity",
    "diffusion",
    "occupancy",
    "seed",
    "rig",
    "rig-dir",
    "venue",
    "venue-dir",
    "in",
    "out",
    "bits",
    "gain",
    "limit-top",
    "from",
    "to",
    "steps",
    "band",
    "freq",
    "seconds",
    "block",
    "rate",
];

fn parse(argv: Vec<String>) -> Result<Args, String> {
    let mut a = Args {
        pos: Vec::new(),
        opts: HashMap::new(),
        flags: Vec::new(),
    };
    let mut it = argv.into_iter().peekable();
    while let Some(x) = it.next() {
        if let Some(name) = x.strip_prefix("--") {
            if SWITCHES.contains(&name) {
                a.flags.push(name.to_string());
            } else if OPTIONS.contains(&name) {
                let v = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
                a.opts.insert(name.to_string(), v);
            } else {
                // A misspelt option must not turn into a different rendering.
                return Err(format!("unknown option --{name} (see: livehall help)"));
            }
        } else if x == "-h" {
            a.flags.push("help".into());
        } else if x == "-V" {
            a.flags.push("version".into());
        } else {
            a.pos.push(x);
        }
    }
    if matches!(a.pos.first().map(String::as_str), Some("scene")) && a.pos.len() > 1 {
        return Err("unexpected argument to scene. Use livehall scene --preset <venue>".into());
    }
    Ok(a)
}

impl Args {
    fn get(&self, k: &str) -> Option<&str> {
        self.opts.get(k).map(|s| s.as_str())
    }
    fn num(&self, k: &str) -> Result<Option<f64>, String> {
        self.get(k)
            .map(|v| {
                v.parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .ok_or_else(|| format!("--{k}: not a number: {v}"))
            })
            .transpose()
    }
    /// `--bits`: 16, 24 or 32 (24 if not given).
    fn bits(&self) -> Result<u16, String> {
        match self.num("bits")? {
            None => Ok(24),
            Some(b) if b == 16.0 || b == 24.0 || b == 32.0 => Ok(b as u16),
            Some(_) => Err("--bits must be 16, 24 or 32".into()),
        }
    }
    fn flag(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }
}

fn triple(s: &str) -> Result<[f64; 3], String> {
    let v: Vec<f64> = s
        .split(',')
        .map(|x| {
            x.trim()
                .parse::<f64>()
                .map_err(|_| format!("bad number in '{s}'"))
        })
        .collect::<Result<_, _>>()?;
    if v.len() != 3 {
        return Err(format!("expected three comma-separated numbers, got '{s}'"));
    }
    Ok([v[0], v[1], v[2]])
}

/// The venue library: built-in venues, then the packs in the directory named
/// by the environment variable `LIVEHALL_VENUES`, then those in `--venue-dir`.
fn library(a: &Args) -> Result<VenueLibrary, String> {
    let mut lib = VenueLibrary::builtin();
    let env = std::env::var("LIVEHALL_VENUES").ok();
    for dir in env.iter().map(|s| s.as_str()).chain(a.get("venue-dir")) {
        lib.load_dir(std::path::Path::new(dir)).map_err(|e| e.0)?;
    }
    Ok(lib)
}

/// The rig library: built-in rigs, then the packs in the directory named by
/// the environment variable `LIVEHALL_RIGS`, then those in `--rig-dir`.
fn rig_library(a: &Args) -> Result<RigLibrary, String> {
    let mut lib = RigLibrary::builtin();
    let env = std::env::var("LIVEHALL_RIGS").ok();
    for dir in env.iter().map(|s| s.as_str()).chain(a.get("rig-dir")) {
        lib.load_dir(std::path::Path::new(dir)).map_err(|e| e.0)?;
    }
    Ok(lib)
}

/// A rig by id, or from a rig pack file.
fn rig_pack(a: &Args, name: &str) -> Result<RigPack, String> {
    if name.ends_with(".json") {
        let text = std::fs::read_to_string(name).map_err(|e| format!("{name}: {e}"))?;
        return RigPack::from_json(&text).map_err(|e| format!("{name}: {}", e.0));
    }
    rig_library(a)?
        .get(name)
        .cloned()
        .ok_or_else(|| format!("unknown rig '{name}' (try: livehall rigs)"))
}

fn layouts(a: &Args) -> Result<(InputLayout, OutputLayout), String> {
    let inputs = match a.get("in") {
        Some(name) => InputLayout::parse(name)
            .ok_or_else(|| format!("unknown input layout '{name}' (mono, stereo, stereo+sub)"))?,
        None => InputLayout::Stereo,
    };
    let outputs = match a.get("out") {
        Some(name) => OutputLayout::parse(name).ok_or_else(|| {
            format!("unknown output layout '{name}' (receiver, mono, ambisonics)")
        })?,
        None => OutputLayout::Receiver,
    };
    Ok((inputs, outputs))
}

fn build_scene(a: &Args) -> Result<(Scene, String), String> {
    let (mut s, label) = if let Some(path) = a.get("scene") {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        (
            Scene::from_json(&text).map_err(|e| e.to_string())?,
            path.to_string(),
        )
    } else if let Some(path) = a.get("venue") {
        let mut lib = VenueLibrary::new();
        let id = lib.load_file(std::path::Path::new(path)).map_err(|e| e.0)?;
        (lib.scene(&id).ok_or("venue pack has no scene")?, id)
    } else {
        let p = a.get("preset").unwrap_or("arena");
        (
            library(a)?
                .scene(p)
                .ok_or_else(|| format!("unknown venue '{p}' (try: livehall presets)"))?,
            p.to_string(),
        )
    };
    let mut label = label;
    if let Some(name) = a.get("rig") {
        let pack = rig_pack(a, name)?;
        for note in pack
            .apply(&mut s)
            .map_err(|e| format!("rig '{}': {}", pack.id, e.0))?
        {
            eprintln!("rig '{}': {note}", pack.id);
        }
        label = format!("{label} + {}", pack.id);
    }
    let mut seat = if a.get("scene").is_some() {
        let p = s.listener.position;
        format!("({}, {}, {})", p.x, p.y, p.z)
    } else {
        "foh".to_string()
    };
    if let Some(name) = a.get("seat") {
        s.listener.position =
            presets::seat_position(&s, name).ok_or_else(|| format!("unknown seat '{name}'"))?;
        seat = name.to_string();
    }
    if let Some(p) = a.get("pos") {
        let [x, y, z] = triple(p)?;
        s.listener.position = Vec3::new(x, y, z);
        seat = format!("({x}, {y}, {z})");
    }
    if let Some(y) = a.num("yaw")? {
        s.listener.yaw_deg = y;
    }
    if let Some(m) = a.get("mode") {
        s.listener.receiver = receiver_by_name(m).ok_or_else(|| format!("unknown mode '{m}'"))?;
    }
    if let Some(q) = a.get("quality") {
        s.quality = match q {
            "draft" => Quality::Draft,
            "standard" => Quality::Standard,
            "high" => Quality::High,
            _ => return Err(format!("unknown quality '{q}'")),
        };
    }
    if let Some(m) = a.get("mix") {
        let [d, r, l] = triple(m)?;
        s.mix.direct_db = d;
        s.mix.reflections_db = r;
        s.mix.late_db = l;
    }
    if let Some(v) = a.num("sub-db")? {
        s.rig.tuning.sub_level_db = v;
    }
    if let Some(v) = a.num("temp")? {
        s.atmosphere.temperature_c = v;
    }
    if let Some(v) = a.num("humidity")? {
        s.atmosphere.humidity_pct = v;
    }
    if let Some(v) = a.num("occupancy")? {
        s.venue.occupancy = v;
    }
    if let Some(v) = a.num("diffusion")? {
        s.venue.diffusion = v;
    }
    if let Some(v) = a.num("seed")? {
        s.seed = v as u64;
    }
    if a.flag("geometric-bass") {
        s.wave_bass = false;
    }
    if a.flag("no-towers") {
        s.rig.delays.clear();
    }
    if a.flag("no-fills") {
        s.rig.front_fills = None;
    }
    if a.flag("processing") && s.rig.tuning.processing.is_none() {
        s.rig.tuning.processing = Some(Default::default());
    }
    if a.flag("no-processing") {
        s.rig.tuning.processing = None;
    }
    s.validate().map_err(|e| e.to_string())?;
    Ok((s, format!("{label} @ {seat}")))
}

fn describe(scene: &Scene, label: &str, info: &livehall::SimInfo) {
    let p = scene.listener.position;
    eprintln!(
        "{label}: {} receiver at ({:.1}, {:.1}, {:.1}) m, yaw {:.0}°",
        scene.listener.receiver.label(),
        p.x,
        p.y,
        p.z,
        scene.listener.yaw_deg
    );
    eprintln!(
        "  room {:.0} m³ | direct sound after {:.1} ms | IR {:.2} s | {} image paths, {} rays | simulated in {:.0} ms",
        info.volume_m3,
        info.direct_arrival_s * 1000.0,
        info.ir_seconds,
        info.image_paths,
        info.rays,
        info.timing.total_ms
    );
    eprintln!(
        "  line array: top tilt {:.1}°, splays {:?} | subs {:+.1} dB, delayed {:.2} ms",
        info.top_tilt_deg,
        info.splays_deg
            .iter()
            .map(|x| (x * 10.0).round() / 10.0)
            .collect::<Vec<_>>(),
        info.sub_gain_db,
        info.sub_delay_ms
    );
    if info.cut_planes > 0 {
        eprintln!(
            "  geometry: convex polyhedron (box + {} planes: stands / roof facets), surface {:.0} m²",
            info.cut_planes, info.surface_m2
        );
    }
    if let Some(f) = info.wave_bass_hz {
        eprintln!(
            "  bass: wave-based below {f:.0} Hz ({} room modes), geometric above",
            info.modes
        );
    }
    eprintln!("  rig: {}", scene.rig.summary());
    for a in info
        .arrays
        .iter()
        .filter(|a| a.kind == "delay" || a.kind == "front_fill")
    {
        eprintln!(
            "  {} ({}) at ({:.0}, {:.0}) m: {} cabinets, delay {:.1} ms, {:+.1} dB",
            a.label, a.feed, a.x, a.y, a.cabinets, a.delay_ms, a.gain_db
        );
    }
}

fn cmd_render(a: &Args) -> Result<(), String> {
    let [input, output] = [a.pos.get(1), a.pos.get(2)];
    let (Some(input), Some(output)) = (input, output) else {
        return Err("usage: livehall render <in.wav> <out.wav> [options]".into());
    };
    let (scene, label) = build_scene(a)?;
    let (inputs, outputs) = layouts(a)?;
    let (mut x, fs) = wav::read_channels(input, inputs)?;
    // Fit the file to the layout: a mono file feeds both sides, a stereo
    // file is summed for a mono layout; a subwoofer send must be in the file.
    match (inputs, x.len()) {
        (InputLayout::Mono, 1) => {}
        (InputLayout::Mono, _) => {
            let sum: Vec<f32> = x[0].iter().zip(&x[1]).map(|(l, r)| 0.5 * (l + r)).collect();
            x = vec![sum];
        }
        (InputLayout::Stereo, 1) => x.push(x[0].clone()),
        _ => {}
    }
    debug_assert_eq!(x.len(), inputs.channels());
    let gain_db = a.num("gain")?.unwrap_or(0.0) as f32;
    let gain = 10f32.powf(gain_db / 20.0);
    let peaks = Peaks::from_args(a)?;
    let bits = a.bits()?;
    let t = Instant::now();
    let refs: Vec<&[f32]> = x.iter().map(|c| &c[..]).collect();
    let (mut y, info) = livehall::render_offline_layout(&scene, fs, inputs, outputs, &refs, false)
        .map_err(|e| e.to_string())?;
    // The gain comes first: it is the level that goes into the peak
    // handling, not a volume control behind it.
    if gain != 1.0 {
        y.iter_mut().flatten().for_each(|v| *v *= gain);
    }
    describe(&scene, &label, &info);
    eprintln!("{}", peaks.apply(&mut y, fs, bits, gain_db));
    let chans: Vec<&[f32]> = y.iter().map(|c| &c[..]).collect();
    wav::write(
        output,
        &chans,
        fs,
        bits,
        wav::Content::Audio(outputs),
        a.flag("split"),
    )?;
    let output = if a.flag("split") {
        format!("{} mono files based on {output}", chans.len())
    } else {
        output.clone()
    };
    let peak = y.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
    eprintln!(
        "  wrote {output}: {} in → {} out ({}), {:.2} s at {} Hz, peak {:.1} dBFS ({:.1} s total)",
        inputs.labels().join("/"),
        outputs.labels().join("/"),
        y.len(),
        y[0].len() as f64 / fs,
        fs,
        20.0 * peak.max(1e-9).log10(),
        t.elapsed().as_secs_f64()
    );
    Ok(())
}

/// A whole-file reduction beyond this is reported as suspicious, dB.
const FIT_WARNING_DB: f32 = 20.0;

/// What `render` does with a rendering that comes out above the ceiling.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Peaks {
    /// Turn the whole file down just far enough (the default).
    Fit,
    /// The real-time engine's limiter (`--limiter`).
    Limit,
    /// The limiter as it was up to 0.4.1 (`--old-limiter`), to compare.
    OldLimit,
    /// The limiter for the top few dB, the whole file down by the rest
    /// (`--limit-top DB`).
    LimitTop(f32),
    /// Nothing (`--no-limiter`).
    Keep,
}

impl Peaks {
    fn from_args(a: &Args) -> Result<Peaks, String> {
        let mut chosen: Vec<Peaks> = [
            ("limiter", Peaks::Limit),
            ("old-limiter", Peaks::OldLimit),
            ("no-limiter", Peaks::Keep),
        ]
        .iter()
        .filter(|(flag, _)| a.flag(flag))
        .map(|&(_, p)| p)
        .collect();
        if let Some(db) = a.num("limit-top")? {
            if !(db > 0.0 && db <= 12.0) {
                return Err("--limit-top takes the dB the limiter may take off the peaks: more than 0, at most 12".into());
            }
            chosen.push(Peaks::LimitTop(db as f32));
        }
        match chosen[..] {
            [] => Ok(Peaks::Fit),
            [one] => Ok(one),
            _ => Err(
                "--limiter, --limit-top, --old-limiter and --no-limiter exclude each other".into(),
            ),
        }
    }

    /// Apply the peak handling and say in one line what was done.
    fn apply(self, y: &mut [Vec<f32>], fs: f64, bits: u16, gain_db: f32) -> String {
        let ceiling = livehall::OFFLINE_CEILING_DB;
        let peak_db = |y: &[Vec<f32>]| {
            let p = y.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
            20.0 * p.max(1e-9).log10()
        };
        let before = peak_db(y);
        match self {
            Peaks::Fit => {
                let g = livehall::fit_to_ceiling(y, ceiling);
                if g < 0.0 {
                    let mut line = format!(
                        "  level: the rendering peaks at {before:+.1} dBFS; turned down {:.1} dB as a whole to keep it under {ceiling:.0} dBFS (nothing else is changed).\n         Every file gets its own amount: to compare seats or songs at their true levels, give all of them the same --gain ({:.0} or lower here). --limiter limits the peaks instead.",
                        -g,
                        (gain_db+g).floor()
                    );
                    if g < -FIT_WARNING_DB {
                        line.push_str(&format!(
                            "\n  warning: {:.0} dB is far more than a piece of music needs, and a single sample sets this level. Look for a broken sample in the input, or set the level yourself with --gain (and --limiter).",
                            -g
                        ));
                    }
                    line
                } else {
                    format!("  level: peaks at {before:+.1} dBFS, under the ceiling of {ceiling:.0} dBFS; nothing to do")
                }
            }
            Peaks::Limit | Peaks::OldLimit => {
                let (timing, name) = if self == Peaks::OldLimit {
                    (Timing::classic(0.08), "limiter of 0.4.1")
                } else {
                    (Timing::default(), "limiter")
                };
                let r = livehall::limit_with(y, fs, ceiling, timing);
                if r.max_reduction_db < -0.05 {
                    format!(
                        "  {name}: the rendering peaks at {before:+.1} dBFS; the limiter worked by up to {:.1} dB: by more than 1 dB for {:.0} % of the time, by more than 0.1 dB for {:.0} %",
                        -r.max_reduction_db,
                        100.0 * r.deep,
                        100.0 * r.active
                    )
                } else {
                    format!("  {name}: peaks at {before:+.1} dBFS, under the ceiling of {ceiling:.0} dBFS; the limiter did not work")
                }
            }
            Peaks::LimitTop(top) => {
                let over = before - ceiling;
                if over <= 0.0 {
                    return format!("  level: peaks at {before:+.1} dBFS, under the ceiling of {ceiling:.0} dBFS; nothing to do");
                }
                // Down as a whole until only `top` dB stand over the ceiling …
                let down = (over - top).max(0.0);
                if down > 0.0 {
                    let g = 10f32.powf(-down / 20.0);
                    y.iter_mut().flatten().for_each(|v| *v *= g);
                }
                // … and those are the limiter's.
                let r = livehall::limit_with(y, fs, ceiling, Timing::default());
                format!(
                    "  level: the rendering peaks at {before:+.1} dBFS; turned down {down:.1} dB as a whole, and the limiter took the last {:.1} dB off the peaks (its gain was down by more than 1 dB for {:.0} % of the time, by more than 0.1 dB for {:.0} %).\n         Every file gets its own amount: to compare seats or songs at their true levels, give all of them the same --gain.",
                    -r.max_reduction_db,
                    100.0 * r.deep,
                    100.0 * r.active
                )
            }
            Peaks::Keep => {
                let over = y.iter().flatten().filter(|v| v.abs() > 1.0).count();
                if over > 0 && bits != 32 {
                    format!(
                        "  level: peaks at {before:+.1} dBFS and nothing was done about it (--no-limiter): {over} samples over full scale are clipped in a {bits}-bit file"
                    )
                } else {
                    format!("  level: peaks at {before:+.1} dBFS; left as it is (--no-limiter)")
                }
            }
        }
    }
}

/// Offline rendering through the *real-time* engine while the listener walks
/// from one seat to another: every step is simulated on the background
/// thread and cross-faded in by the audio-side processor, exactly as in a
/// live application. Only the peaks are handled as for `render`: the engine
/// runs without its limiter and the finished walk is fitted as a whole, so
/// that the level still falls as the listener walks away from the stage.
fn cmd_walk(a: &Args) -> Result<(), String> {
    let [input, output] = [a.pos.get(1), a.pos.get(2)];
    let (Some(input), Some(output)) = (input, output) else {
        return Err(
            "usage: livehall walk <in.wav> <out.wav> [--from SEAT] [--to SEAT] [--steps N]".into(),
        );
    };
    let (mut scene, label) = build_scene(a)?;
    let from = a.get("from").unwrap_or("front");
    let to = a.get("to").unwrap_or("back");
    let p0 =
        presets::seat_position(&scene, from).ok_or_else(|| format!("unknown seat '{from}'"))?;
    let p1 = presets::seat_position(&scene, to).ok_or_else(|| format!("unknown seat '{to}'"))?;
    let steps = a.num("steps")?.unwrap_or(8.0).clamp(1.0, 200.0) as usize;
    let gain_db = a.num("gain")?.unwrap_or(0.0) as f32;
    let gain = 10f32.powf(gain_db / 20.0);
    let peaks = Peaks::from_args(a)?;
    let bits = a.bits()?;
    if a.get("in").is_some() || a.get("out").is_some() {
        return Err(
            "walk renders stereo to the receiver; --in and --out are options of render and ir"
                .into(),
        );
    }
    let (channels, fs) = wav::read_channels(input, InputLayout::Stereo)?;
    let l = &channels[0];
    let r = channels.get(1).unwrap_or(l);
    let yaw = scene.listener.yaw_deg;
    let n = l.len();
    let seg = n / (steps + 1);
    let too_short =
        || format!("input too short to apply {steps} steps. Use fewer --steps or a longer file.");
    if seg == 0 {
        return Err(too_short());
    }
    scene.listener.position = p0;
    let (ctl, mut proc_) =
        create(scene, EngineConfig::new(fs).without_limiter()).map_err(|e| e.to_string())?;
    let mut ol = vec![0f32; n];
    let mut or = vec![0f32; n];
    let block = 256;
    let t = Instant::now();
    let mut next_step = 1;
    let mut i = 0;
    while i < n {
        if next_step <= steps && i >= next_step * seg {
            let f = next_step as f64 / steps as f64;
            let p = p0 + (p1 - p0) * f;
            // Simulation and audible application are distinct. A short
            // segment can end before the previous crossfade completed.
            if !ctl.is_current() {
                return Err(too_short());
            }
            ctl.set_listener(p, yaw).map_err(|e| e.to_string())?;
            // Offline: wait for the background simulation so that the result
            // does not depend on how fast this machine is.
            if !ctl.wait_simulated(std::time::Duration::from_secs(60)) {
                return Err("timed out computing walk step".into());
            }
            if let Some(error) = ctl.last_error() {
                return Err(error);
            }
            eprintln!("  step {next_step}/{steps}: listener at y = {:.1} m", p.y);
            next_step += 1;
        }
        let boundary = if next_step <= steps {
            next_step * seg
        } else {
            n
        };
        let e = (i + block).min(boundary);
        proc_.process(&l[i..e], &r[i..e], &mut ol[i..e], &mut or[i..e]);
        i = e;
    }
    if next_step != steps + 1 || !ctl.is_current() {
        return Err(too_short());
    }
    // Let the last seat ring out: the reverberation after the last note
    // belongs to the walk (up to 0.4.1 the file ended with the input).
    let tail = proc_.tail_samples();
    let silence = vec![0f32; block];
    let (mut tl, mut tr) = (vec![0f32; block], vec![0f32; block]);
    let mut done = 0;
    while done < tail {
        let m = block.min(tail - done);
        proc_.process(&silence[..m], &silence[..m], &mut tl[..m], &mut tr[..m]);
        ol.extend_from_slice(&tl[..m]);
        or.extend_from_slice(&tr[..m]);
        done += m;
    }
    let mut y = vec![ol, or];
    if gain != 1.0 {
        y.iter_mut().flatten().for_each(|v| *v *= gain);
    }
    eprintln!("{}", peaks.apply(&mut y, fs, bits, gain_db));
    wav::write(
        output,
        &[&y[0], &y[1]],
        fs,
        bits,
        wav::Content::Audio(OutputLayout::Receiver),
        false,
    )?;
    eprintln!(
        "{label}: walked {from} → {to} in {steps} steps; wrote {output} ({:.1} s)",
        t.elapsed().as_secs_f64()
    );
    Ok(())
}

fn cmd_ir(a: &Args) -> Result<(), String> {
    let output = a
        .pos
        .get(1)
        .ok_or("usage: livehall ir <out.wav> [options]")?;
    let (scene, label) = build_scene(a)?;
    let fs = a.num("rate")?.unwrap_or(48000.0);
    if !(8000.0..=384_000.0).contains(&fs) {
        return Err("--rate must be 8000 … 384000 Hz".into());
    }
    let (inputs, outputs) = layouts(a)?;
    let mut sim = Simulator::new(fs);
    let ir = sim
        .simulate_layout(&scene, inputs, outputs)
        .map_err(|e| e.to_string())?;
    describe(&scene, &label, &ir.info);
    let chans: Vec<&[f32]> = ir.h.iter().flatten().map(|c| &c[..]).collect();
    wav::write(
        output,
        &chans,
        fs,
        32,
        wav::Content::Ir(inputs, outputs),
        a.flag("split"),
    )?;
    let output = if a.flag("split") {
        format!("{} mono files based on {output}", chans.len())
    } else {
        output.clone()
    };
    let names: Vec<String> = inputs
        .labels()
        .iter()
        .flat_map(|i| outputs.labels().iter().map(move |o| format!("{i}→{o}")))
        .collect();
    eprintln!(
        "  wrote {output}: {} channels ({}), 32-bit float",
        chans.len(),
        names.join(", ")
    );
    Ok(())
}

fn cmd_analyze(a: &Args) -> Result<(), String> {
    let (mut scene, label) = build_scene(a)?;
    scene.listener.receiver = ReceiverKind::Omni;
    let fs = 48000.0;
    let mut sim = Simulator::new(fs);
    let ir = sim.simulate(&scene).map_err(|e| e.to_string())?;
    // Default: left and right PA channel driven with uncorrelated signals (the
    // energies of the two responses add), so that the result does not depend
    // on where the microphone sits in the interference pattern between the
    // hangs. `--mono` analyses the response to a mono signal instead.
    let left: Vec<f64> = ir.h[0][0].iter().map(|x| *x as f64).collect();
    let right: Vec<f64> = ir.h[1][0].iter().map(|x| *x as f64).collect();
    let mono = a.flag("mono");
    let m = if mono {
        let h: Vec<f64> = left.iter().zip(&right).map(|(x, y)| x + y).collect();
        metrics::analyze(&h, fs)
    } else {
        metrics::analyze_multi(&[&left, &right], fs)
    };
    let eyring = eyring_t_mid(&scene).map_err(|e| e.to_string())?;
    if a.flag("json") {
        let out = serde_json::json!({
            "scene": label,
            "excitation": if mono { "mono" } else { "stereo, uncorrelated" },
            "bands": m,
            "t_mid_s": metrics::t_mid(&m),
            "eyring_t_mid_s": eyring,
            "simulation": serde_json::from_str::<serde_json::Value>(&info_json(&ir.info)).unwrap_or_default(),
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return Ok(());
    }
    describe(&scene, &label, &ir.info);
    println!(
        "  excitation: {}",
        if mono {
            "mono signal on both PA channels (coherent sum)"
        } else {
            "uncorrelated left / right PA channels (energy sum); --mono for a mono signal"
        }
    );
    println!("\n  band    EDT     T20     T30     C80     D50    Ts      level");
    println!("  [Hz]    [s]     [s]     [s]     [dB]    [-]    [ms]    [dB]");
    let f = |v: Option<f64>| {
        v.map(|x| format!("{x:6.2}"))
            .unwrap_or_else(|| "    — ".into())
    };
    for b in &m {
        println!(
            "  {:>5}  {}  {}  {}  {:6.1}  {:5.2}  {:6.1}  {:6.1}",
            b.band,
            f(b.edt),
            f(b.t20),
            f(b.t30),
            b.c80,
            b.d50,
            b.ts_ms,
            b.level_db
        );
    }
    println!(
        "\n  T30 (500 Hz–1 kHz): {}   Eyring prediction: {:.2} s",
        metrics::t_mid(&m)
            .map(|t| format!("{t:.2} s"))
            .unwrap_or_else(|| "—".into()),
        eyring
    );
    println!("  (the ray tracer includes non-diffuse effects that Eyring's formula ignores,");
    println!("   e.g. absorption concentrated on the audience floor lengthens the decay)");
    let _ = OCTAVE_LABELS;
    Ok(())
}

fn cmd_map(a: &Args) -> Result<(), String> {
    let (scene, _) = build_scene(a)?;
    let band = a.num("band")?.unwrap_or(1000.0);
    let out = a.get("out").unwrap_or("coverage.svg");
    // The venue, and the rig if it is not the venue's own.
    let name = match a.get("rig") {
        Some(rig) => format!("{} with the {} rig", scene.venue.name, rig_pack(a, rig)?.id),
        None => scene.venue.name.clone(),
    };
    let c = map::coverage(&scene, &name, band)?;
    std::fs::write(out, &c.svg).map_err(|e| format!("{out}: {e}"))?;
    println!(
        "{}: {:.0} Hz octave over the audience: mean {:+.1} dB re FOH, std {:.1} dB, range {:+.1} … {:+.1} dB, {:.0} % within ±3 dB of the median → {out}",
        name,
        band,
        c.mean_db,
        c.std_db,
        c.min_db,
        c.max_db,
        c.within_3db * 100.0
    );
    Ok(())
}

fn cmd_bench(a: &Args) -> Result<(), String> {
    let (scene, label) = build_scene(a)?;
    let fs = 48000.0;
    println!(
        "{label} ({} quality)",
        serde_json::to_string(&scene.quality).unwrap_or_default()
    );
    let mut sim = Simulator::new(fs);
    let t = Instant::now();
    let ir = sim.simulate(&scene).map_err(|e| e.to_string())?;
    let first = t.elapsed().as_secs_f64() * 1000.0;
    let mut moved = scene.clone();
    moved.listener.position.y += 3.0;
    moved.listener.position.x += 1.0;
    let t = Instant::now();
    sim.simulate(&moved).map_err(|e| e.to_string())?;
    let mv = t.elapsed().as_secs_f64() * 1000.0;
    let mut turned = moved.clone();
    turned.listener.yaw_deg += 30.0;
    let t = Instant::now();
    sim.simulate(&turned).map_err(|e| e.to_string())?;
    let turn = t.elapsed().as_secs_f64() * 1000.0;
    println!(
        "simulation (background thread, {} cores):",
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    );
    println!("  new venue (incl. FOH calibration) {first:7.0} ms");
    println!("  listener moved                    {mv:7.0} ms");
    println!("  head turned                       {turn:7.0} ms");

    let seconds = a.num("seconds")?.unwrap_or(20.0);
    let block = a.num("block")?.unwrap_or(128.0) as usize;
    let block = block.clamp(1, 8192);
    let (_ctl, mut p) = create(scene.clone(), EngineConfig::new(fs)).map_err(|e| e.to_string())?;
    let n = (seconds * fs) as usize;
    let mut seed = 1u32;
    let input: Vec<f32> = (0..fs as usize)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.3
        })
        .collect();
    let mut ol = vec![0f32; block];
    let mut or = vec![0f32; block];
    // Warm-up: touch every buffer once (first-use page faults are not
    // representative of steady-state real-time behaviour).
    let mut done = 0;
    while done < fs as usize {
        let s = done % (input.len() - block);
        p.process(&input[s..s + block], &input[s..s + block], &mut ol, &mut or);
        done += block;
    }
    let mut times = Vec::with_capacity(n / block + 1);
    let t = Instant::now();
    let mut done = 0;
    while done < n {
        let s = done % (input.len() - block);
        let tb = Instant::now();
        p.process(&input[s..s + block], &input[s..s + block], &mut ol, &mut or);
        times.push(tb.elapsed().as_secs_f64());
        done += block;
    }
    let el = t.elapsed().as_secs_f64();
    let budget = block as f64 / fs;
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pct = |q: f64| times[((times.len() as f64 - 1.0) * q) as usize] * 1000.0;
    println!(
        "real-time rendering ({:.2} s IR, block {block} = {:.3} ms budget, one core):",
        ir.info.ir_seconds,
        budget * 1000.0
    );
    println!(
        "  {:.0}x real time = {:.2} % of one core on average",
        seconds / el,
        100.0 * el / seconds
    );
    println!(
        "  block time median {:.3} ms, p99 {:.3} ms, p99.9 {:.3} ms, max {:.3} ms ({:.0} % of budget)",
        pct(0.5),
        pct(0.99),
        pct(0.999),
        pct(1.0),
        100.0 * pct(1.0) / 1000.0 / budget
    );
    Ok(())
}

fn render_checks() -> Vec<validation::Check> {
    // Partitioned convolution vs direct convolution with random block sizes.
    let mut s = 12345u64;
    let mut rnd = move || {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((s >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    };
    let len = 9000;
    let ir: Vec<Vec<f32>> = (0..4)
        .map(|_| {
            (0..len)
                .map(|i| rnd() * (-(i as f32) / 2000.0).exp())
                .collect()
        })
        .collect();
    let plan = PartitionPlan::new(16384);
    let prepared = Box::new(PreparedIr::new(&plan, [[&ir[0], &ir[1]], [&ir[2], &ir[3]]]));
    let mut conv = Convolver::new(prepared, 256);
    let n = 20000;
    let x: Vec<f32> = (0..n).map(|_| rnd()).collect();
    let mut y = vec![0f32; n];
    let mut y2 = vec![0f32; n];
    let mut i = 0;
    let mut b = 1usize;
    while i < n {
        b = (b * 7 + 13) % 999 + 1;
        let e = (i + b).min(n);
        conv.process(&x[i..e], &x[i..e], &mut y[i..e], &mut y2[i..e]);
        i = e;
    }
    let mut err = 0f64;
    let mut peak = 0f64;
    for t in 0..n {
        let mut acc = 0f64;
        for k in 0..len.min(t + 1) {
            acc += (ir[0][k] as f64 + ir[2][k] as f64) * x[t - k] as f64;
        }
        peak = peak.max(acc.abs());
        err = err.max((acc - y[t] as f64).abs());
    }
    let rel = err / peak;
    // Limiter ceiling. The output is clamped to the ceiling, so its peak
    // alone would prove nothing: what is checked is the gain, which must be
    // low enough for every sample by itself.
    let mut lim = Limiter::with_timing(1, 64, 0.5, Timing::default(), 48000.0);
    let bursts: Vec<f32> = (0..50000)
        .map(|k| rnd() * if k % 7000 < 300 { 20.0 } else { 0.4 })
        .collect();
    let mut cell = [0f32];
    let mut lpeak = 0f64;
    for i in 0..bursts.len() + 64 {
        cell[0] = bursts.get(i).copied().unwrap_or(0.0);
        lim.process_multi(&mut [&mut cell[..]]);
        let g = lim.take_gain_reduction();
        if i >= 64 {
            lpeak = lpeak.max((bursts[i - 64].abs() * g) as f64 / 0.5);
        }
    }
    // What the limiter does to the sound while it works: the gain it applies
    // to a bass note and to a kick drum on every beat.
    let ceiling = 10f32.powf(-1.0 / 20.0);
    let gains = |x: &[f32], timing: Timing| -> Vec<f32> {
        let mut lim = Limiter::with_timing(1, 64, ceiling, timing, 48000.0);
        let mut cell = [0f32];
        (0..x.len())
            .map(|i| {
                cell[0] = x[i];
                lim.process_multi(&mut [&mut cell[..]]);
                lim.take_gain_reduction()
            })
            .collect()
    };
    let range_db = |g: &[f32]| {
        let (lo, hi) = g
            .iter()
            .fold((f32::MAX, 0f32), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        (20.0 * (hi / lo.max(1e-9)).log10()) as f64
    };
    let two_pi = 2.0 * std::f32::consts::PI;
    let bass: Vec<f32> = (0..96000)
        .map(|i| 2.0 * ceiling * (two_pi * 50.0 * i as f32 / 48000.0).sin())
        .collect();
    let bass_ripple = range_db(&gains(&bass, Timing::default())[48000..]);
    // A quiet tone with kick drums (decaying 55 Hz bursts, 7 dB over the
    // ceiling) from `from` to `to` seconds, one every `period` seconds.
    let tone = |seconds: usize| -> Vec<f32> {
        (0..seconds * 48000)
            .map(|i| 0.05 * (two_pi * 1000.0 * i as f32 / 48000.0).sin())
            .collect()
    };
    let add_kicks = |x: &mut [f32], from: f32, to: f32, period: f32| {
        let end = ((to * 48000.0) as usize).min(x.len());
        let mut start = (from * 48000.0) as usize;
        while start < end {
            for i in 0..12000.min(x.len() - start) {
                let t = i as f32 / 48000.0;
                x[start + i] += 2.2 * ceiling * (two_pi * 55.0 * t).sin() * (-12.0 * t).exp();
            }
            start += (period * 48000.0) as usize;
        }
    };
    let mut beat = tone(20);
    add_kicks(&mut beat, 0.0, 20.0, 0.469);
    let beat_swing = range_db(&gains(&beat, Timing::default())[12 * 48000..]);
    let beat_swing_classic = range_db(&gains(&beat, Timing::classic(0.08))[12 * 48000..]);
    // The same sparse kicks, once from idle and once after ten seconds of a
    // kick on every beat: five slow time constants later the gain is the same.
    let mut from_idle = tone(40);
    let mut after_loud = from_idle.clone();
    add_kicks(&mut from_idle, 0.0, 40.0, 2.0);
    add_kicks(&mut after_loud, 0.0, 10.0, 0.469);
    add_kicks(&mut after_loud, 10.0, 40.0, 2.0);
    let (ga, gb) = (
        gains(&from_idle, Timing::default()),
        gains(&after_loud, Timing::default()),
    );
    let history = ga[25 * 48000..]
        .iter()
        .zip(&gb[25 * 48000..])
        .fold(0f64, |m, (a, b)| {
            m.max((20.0 * (a / b.max(1e-9)).log10()).abs() as f64)
        });
    vec![
        validation::Check {
            name: "limiter: a 50 Hz note 6 dB over the ceiling, ripple of the gain",
            reference: "a constant gain: the note is turned down, not reshaped (0.4.1: 0.37 dB)",
            value: bass_ripple,
            expected: "< 0.01 dB".into(),
            passed: bass_ripple < 0.01,
        },
        validation::Check {
            name: "limiter: a kick drum on every beat, swing of the level between the beats",
            reference: "a part of the reduction is kept between the kicks (one release, as up to 0.4.1, lets go completely)",
            value: beat_swing,
            expected: format!(
                "at least 1 dB less than with one release ({beat_swing_classic:.2} dB)"
            ),
            passed: beat_swing < beat_swing_classic - 1.0,
        },
        validation::Check {
            name: "limiter: a kick every 2 s, from idle and after a loud passage: difference of the gain 15 s later",
            reference: "the gain depends on the programme, not on what the limiter did before",
            value: history,
            expected: "< 0.05 dB".into(),
            passed: history < 0.05,
        },
        validation::Check {
            name: "zero-latency partitioned convolution = direct convolution",
            reference: "linear convolution (random IR, random block sizes)",
            value: rel,
            expected: "max error < 1e-5 of peak".into(),
            passed: rel < 1e-5,
        },
        validation::Check {
            name: "look-ahead limiter: highest sample × its gain, re the ceiling (before the output clamp)",
            reference: "+26 dB bursts into a −6 dBFS ceiling",
            value: lpeak,
            expected: "≤ 1 + 1e-6".into(),
            passed: lpeak <= 1.0 + 1e-6,
        },
    ]
}

fn cmd_validate(a: &Args) -> Result<bool, String> {
    let t = Instant::now();
    let mut checks = validation::run();
    checks.extend(render_checks());
    let ok = checks.iter().all(|c| c.passed);
    if a.flag("json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&checks).unwrap_or_default()
        );
    } else {
        for c in &checks {
            println!(
                "{}  {:<66} {:>11.4}   {}",
                if c.passed { "PASS" } else { "FAIL" },
                c.name,
                c.value,
                c.expected
            );
        }
        println!(
            "\n{} of {} checks passed ({:.1} s)",
            checks.iter().filter(|c| c.passed).count(),
            checks.len(),
            t.elapsed().as_secs_f64()
        );
    }
    Ok(ok)
}

fn cmd_demo(a: &Args) -> Result<(), String> {
    let out = a
        .pos
        .get(1)
        .ok_or("usage: livehall demo-signal <out.wav> [--seconds S] [--loud]")?;
    let secs = a.num("seconds")?.unwrap_or(16.0).clamp(1.0, 600.0);
    let (mut l, mut r) = demo::track(48000.0, secs as f32);
    let loud = a.flag("loud");
    if loud {
        demo::master(&mut l, &mut r);
    }
    wav::write(
        out,
        &[&l, &r],
        48000.0,
        24,
        wav::Content::Audio(OutputLayout::Receiver),
        false,
    )?;
    eprintln!(
        "wrote {out}: {secs:.0} s, 48 kHz, 24-bit{}",
        if loud {
            ", as loud as a commercial master (peaks 9 dB above the average level, -0.3 dBFS)"
        } else {
            ""
        }
    );
    Ok(())
}

fn rig_summary(s: &Scene) -> String {
    s.rig.summary()
}

fn cmd_presets(a: &Args) -> Result<(), String> {
    println!("venues:");
    for pack in library(a)?.packs() {
        let s = pack.scene().map_err(|e| e.to_string())?;
        let t = eyring_t_mid(&s).unwrap_or(f64::NAN);
        println!(
            "  {:<12} {}  ({})  Eyring T_mid ≈ {:.1} s",
            pack.id,
            pack.title,
            rig_summary(&s),
            t
        );
    }
    println!("seats: {}", presets::SEATS.join(", "));
    println!("more venues: put venue packs (*.json) in a directory and pass --venue-dir DIR,");
    println!("or set LIVEHALL_VENUES; `livehall venue export club` prints a pack to start from.");
    Ok(())
}

/// `venue check FILE` / `venue export ID`.
fn cmd_venue(a: &Args) -> Result<(), String> {
    let usage = "usage: livehall venue check <pack.json> | livehall venue export <id> [--out FILE]";
    match (a.pos.get(1).map(|s| s.as_str()), a.pos.get(2)) {
        (Some("check"), Some(path)) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let pack = VenuePack::from_json(&text).map_err(|e| format!("{path}: {}", e.0))?;
            let mut scene = pack.scene().map_err(|e| e.to_string())?;
            scene.listener.receiver = ReceiverKind::Omni;
            println!("{}: {}", pack.id, pack.title);
            println!("  rig: {}", rig_summary(&scene));
            if !pack.materials.is_empty() {
                let names: Vec<&str> = pack.materials.keys().map(|k| k.as_str()).collect();
                println!("  own materials: {}", names.join(", "));
            }
            // A full simulation at the mixing position and at every named seat.
            let mut sim = Simulator::new(48000.0);
            let ir = sim.simulate(&scene).map_err(|e| e.to_string())?;
            let left: Vec<f64> = ir.h[0][0].iter().map(|x| *x as f64).collect();
            let right: Vec<f64> = ir.h[1][0].iter().map(|x| *x as f64).collect();
            let m = metrics::analyze_multi(&[&left, &right], 48000.0);
            println!(
                "  room: {:.0} m³, {:.0} m² of surface, {} cut planes",
                ir.info.volume_m3, ir.info.surface_m2, ir.info.cut_planes
            );
            println!(
                "  T30 (500 Hz–1 kHz) at the mixing position: {}   Eyring: {:.2} s",
                metrics::t_mid(&m)
                    .map(|t| format!("{t:.2} s"))
                    .unwrap_or_else(|| "—".into()),
                eyring_t_mid(&scene).map_err(|e| e.to_string())?
            );
            match ir.info.wave_bass_hz {
                Some(f) => println!(
                    "  bass: wave-based below {f:.0} Hz ({} modes)",
                    ir.info.modes
                ),
                None => println!("  bass: geometric"),
            }
            let mut seats = Vec::new();
            for seat in presets::SEATS {
                let mut s = scene.clone();
                s.quality = Quality::Draft;
                s.listener.position = presets::seat_position(&s, seat).ok_or("seat")?;
                match sim.simulate(&s) {
                    Ok(_) => seats.push(seat.to_string()),
                    Err(e) => seats.push(format!("{seat} ✗ ({e})")),
                }
            }
            println!("  seats: {}", seats.join(", "));
            println!("  ok");
            Ok(())
        }
        (Some("export"), Some(id)) => {
            let lib = library(a)?;
            let pack = lib
                .get(id)
                .ok_or_else(|| format!("unknown venue '{id}' (try: livehall presets)"))?;
            match a.get("out") {
                Some(path) => {
                    std::fs::write(path, pack.to_json() + "\n").map_err(|e| format!("{path}: {e}"))
                }
                None => {
                    println!("{}", pack.to_json());
                    Ok(())
                }
            }
        }
        _ => Err(usage.into()),
    }
}

fn cmd_rigs(a: &Args) -> Result<(), String> {
    // With a venue: what each rig turns out to be there.
    if a.get("preset").is_some() || a.get("venue").is_some() || a.get("scene").is_some() {
        let (scene, _) = build_scene(a)?;
        println!("rigs fitted to {}:", scene.venue.name);
        println!("  {:<19} {}", "(its own)", scene.rig.summary());
        for pack in rig_library(a)?.packs() {
            let mut fitted = scene.clone();
            match pack.apply(&mut fitted) {
                Ok(notes) => {
                    println!("  {:<19} {}", pack.id, fitted.rig.summary());
                    for n in notes {
                        println!("  {:<19}   note: {n}", "");
                    }
                }
                Err(e) => println!("  {:<19} does not fit: {}", pack.id, e.0),
            }
        }
        return Ok(());
    }
    println!("rigs (use with --rig NAME; each is fitted to the venue):");
    for pack in rig_library(a)?.packs() {
        println!("  {:<19} {}", pack.id, pack.title);
    }
    println!("without --rig a venue plays through the rig that comes with it;");
    println!("`livehall rigs --preset arena` shows what each rig becomes in a venue.");
    println!("more rigs: put rig packs (*.json) in a directory and pass --rig-dir DIR, or set");
    println!("LIVEHALL_RIGS; `livehall rig export touring` prints a pack to start from,");
    println!("`livehall cabinets` lists the cabinet models a rig can use.");
    Ok(())
}

fn cmd_cabinets() {
    use livehall::acoustics::cabinet::{catalogue, CabinetKind};
    println!("cabinet models (generic classes, not products):");
    for e in catalogue() {
        let m = &e.model;
        let shape = match m.kind {
            CabinetKind::Line => format!("{:.0}° horizontal", m.coverage_deg),
            _ => format!("{:.0}° x {:.0}°", m.coverage_deg, m.vertical_deg),
        };
        println!(
            "  {:<20} {:.2} m, {shape}, from {:.0} Hz, splay up to {:.0}°",
            e.id, m.height, m.lf_corner_hz, m.max_splay_deg
        );
        println!("  {:<20} {}", "", e.description);
    }
}

/// The placed and tuned rig of a scene as a table.
fn print_rig(scene: &Scene) -> Result<(), String> {
    // As it plays: with the subwoofers trimmed to the measurement of the
    // rendered room.
    let rig =
        livehall::acoustics::simulate::tuned_rig(scene, 48000.0).map_err(|e| e.to_string())?;
    println!("  {}", scene.rig.summary());
    println!(
        "  {:<15} {:<20} {:>3}  {:>20}  {:>6}  {:>8}  {:>7}  {:<5}  splay angles (°)",
        "array", "cabinet", "n", "top at (x, y, z) m", "tilt", "delay", "gain", "feed"
    );
    for arr in &rig.arrays {
        let top = arr.elements[0].pos;
        let splays: Vec<String> = arr.splays_deg.iter().map(|v| format!("{v:.1}")).collect();
        println!(
            "  {:<15} {:<20} {:>3}  {:>20}  {:>5.1}°  {:>5.1} ms  {:>+5.1} dB  {:<5}  {}",
            arr.label,
            if arr.cabinet.is_empty() {
                "(custom)"
            } else {
                &arr.cabinet
            },
            arr.cabinets,
            format!("({:.1}, {:.1}, {:.1})", top.x, top.y, top.z),
            arr.top_tilt_deg,
            arr.delay_ms,
            arr.gain_db,
            arr.feed_label(),
            splays.join(" ")
        );
        if !arr.circuits_db.is_empty() {
            let c: Vec<String> = arr.circuits_db.iter().map(|v| format!("{v:+.1}")).collect();
            println!(
                "  {:<15} array processing, circuits from the top (1–4 kHz): {} dB",
                "",
                c.join(" ")
            );
        }
    }
    println!(
        "  subwoofers: {} sources, {:+.1} dB re the tops' reference ({:+.1} dB of it from the measurement in the room), delayed {:.1} ms (tops {:.1} ms){}",
        rig.subs.len(),
        rig.sub_gain_db,
        rig.sub_trim_db,
        rig.sub_delay_ms,
        rig.top_delay_ms,
        if scene.rig.flown_subs.is_some() {
            format!(
                "; flown subs {:+.1} ms re the ground subs",
                rig.flown_sub_delay_ms
            )
        } else {
            String::new()
        }
    );
    Ok(())
}

fn cmd_rig(a: &Args) -> Result<(), String> {
    let usage = "usage: livehall rig show | livehall rig polar [--freq HZ] | livehall rig throw \
                 [--band HZ] | livehall rig check <pack.json> | livehall rig export <id> [--out FILE]";
    match (a.pos.get(1).map(|s| s.as_str()), a.pos.get(2)) {
        (Some("show"), None) => {
            let (scene, label) = build_scene(a)?;
            println!("{label}");
            print_rig(&scene)
        }
        (Some("throw"), None) => {
            // Level of one main hang along its axis, from the first row to
            // the last (direct sound, with EQ and air absorption).
            use livehall::acoustics::geometry::Room;
            use livehall::acoustics::processing::audience_points;
            use livehall::acoustics::rig::{pressure_with, resolve_rig, Profile};
            let (scene, label) = build_scene(a)?;
            let f0 = a.num("band")?.unwrap_or(4000.0);
            if !(100.0..=16000.0).contains(&f0) {
                return Err("--band must be 100…16000 Hz".into());
            }
            let room = Room::from_venue(&scene.venue).map_err(|e| e.to_string())?;
            let rig = resolve_rig(&scene.rig, &scene.venue, &room, 48000.0, &scene.atmosphere)
                .map_err(|e| e.to_string())?;
            let c = scene.atmosphere.speed_of_sound();
            let m = &scene.rig.main;
            let hang = &rig.arrays[0];
            let x0 = hang.elements[0].pos.x;
            let az = if m.x > 0.0 {
                // Each hang is toed in towards the centre line.
                -(x0 / m.x) * m.toe_in_deg.to_radians()
            } else {
                0.0
            };
            let prof = Profile::sample(&room, &scene.venue, x0, m.y, az, 0.0);
            let origin = hang.centroid();
            println!(
                "# {label}: {} alone, third octave at {f0:.0} Hz, along its axis",
                hang.label
            );
            println!("# distance from the hang (m), level (dB)");
            for p in audience_points(&prof, x0, m.y, az, 40) {
                let n = 9;
                let e: f64 = (0..n)
                    .map(|i| {
                        let f = f0 * 2f64.powf((i as f64 / (n - 1) as f64 - 0.5) / 3.0);
                        pressure_with(
                            &hang.elements,
                            p,
                            f,
                            c,
                            Some(&scene.atmosphere),
                            &rig.eq_gains(f),
                        )
                        .norm_sqr()
                    })
                    .sum::<f64>()
                    / n as f64;
                println!(
                    "{:.2},{:.2}",
                    (p - origin).norm(),
                    10.0 * e.max(1e-30).log10()
                );
            }
            Ok(())
        }
        (Some("polar"), None) => {
            // Horizontal far-field pattern of the subwoofers (no room).
            use livehall::acoustics::geometry::Room;
            use livehall::acoustics::rig::{resolve_rig, subs_pressure};
            let (scene, label) = build_scene(a)?;
            let f = a.num("freq")?.unwrap_or(63.0);
            if !(20.0..=200.0).contains(&f) {
                return Err("--freq must be 20…200 Hz".into());
            }
            let room = Room::from_venue(&scene.venue).map_err(|e| e.to_string())?;
            let rig = resolve_rig(&scene.rig, &scene.venue, &room, 48000.0, &scene.atmosphere)
                .map_err(|e| e.to_string())?;
            let c = scene.atmosphere.speed_of_sound();
            let n = rig.subs.len() as f64;
            let centre = rig.subs.iter().fold(Vec3::ZERO, |a, u| a + u.pos) / n;
            let level: Vec<f64> = (0..360)
                .step_by(2)
                .map(|deg| {
                    let x = (deg as f64).to_radians();
                    let p = centre + Vec3::new(x.sin(), x.cos(), 0.0) * 5000.0;
                    subs_pressure(&rig.subs, p, f, c).norm()
                })
                .collect();
            let max = level.iter().cloned().fold(0.0, f64::max).max(1e-30);
            println!("# {label}: subwoofers at {f:.0} Hz, horizontal far field, dB re maximum");
            println!("# degrees (0 = towards the audience, 90 = house right), dB");
            for (i, v) in level.iter().enumerate() {
                println!("{},{:.2}", 2 * i, 20.0 * (v / max).max(1e-6).log10());
            }
            Ok(())
        }
        (Some("check"), Some(path)) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let pack = RigPack::from_json(&text).map_err(|e| format!("{path}: {}", e.0))?;
            println!("{}: {}", pack.id, pack.title);
            // How the rig turns out in every venue of the library.
            let lib = library(a)?;
            let (mut fits, mut venues) = (0, 0);
            for id in lib.ids() {
                let mut scene = lib.scene(id).ok_or("venue has no scene")?;
                venues += 1;
                match pack.apply(&mut scene) {
                    Ok(notes) => {
                        fits += 1;
                        println!("  {id:<12} {}", scene.rig.summary());
                        for n in notes {
                            println!("  {:<12}   note: {n}", "");
                        }
                    }
                    Err(e) => println!("  {id:<12} does not fit: {}", e.0),
                }
            }
            println!("{}", check_verdict(path, fits, venues)?);
            Ok(())
        }
        (Some("export"), Some(id)) => {
            let json = rig_pack(a, id)?.to_json();
            match a.get("out") {
                Some(path) => {
                    std::fs::write(path, json + "\n").map_err(|e| format!("{path}: {e}"))?;
                    eprintln!("wrote {path}");
                }
                None => println!("{json}"),
            }
            Ok(())
        }
        _ => Err(usage.to_string()),
    }
}

/// Last line of `rig check`: a rig that fits no venue at all is not "ok",
/// however well-formed its pack is.
fn check_verdict(path: &str, fits: usize, venues: usize) -> Result<String, String> {
    if fits == 0 {
        Err(format!(
            "{path}: the pack is well-formed, but the rig fits none of the {venues} venues"
        ))
    } else if fits == venues {
        Ok("ok".to_string())
    } else {
        Ok(format!("ok: fits {fits} of {venues} venues"))
    }
}

fn cmd_materials() {
    for (n, d, m) in LIBRARY {
        println!(
            "  {:<22} α(125/500/2k) = {:.2}/{:.2}/{:.2}   {}",
            n, m.absorption[1], m.absorption[3], m.absorption[5], d
        );
    }
}

fn main() -> ExitCode {
    let a = match parse(std::env::args().skip(1).collect()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let cmd = a.pos.first().map(|s| s.as_str()).unwrap_or("help");
    // Before the help: without a command the command is "help".
    if a.flag("version") || cmd == "version" {
        println!("livehall {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if a.flag("help") || cmd == "help" {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if a.flag("split") && !matches!(cmd, "ir" | "render") {
        eprintln!("error: --split is for ir or render");
        return ExitCode::from(2);
    }
    let r = match cmd {
        "render" => cmd_render(&a),
        "walk" => cmd_walk(&a),
        "ir" => cmd_ir(&a),
        "analyze" | "analyse" => cmd_analyze(&a),
        "map" => cmd_map(&a),
        "bench" => cmd_bench(&a),
        "validate" => match cmd_validate(&a) {
            Ok(true) => Ok(()),
            Ok(false) => return ExitCode::from(1),
            Err(e) => Err(e),
        },
        "demo-signal" => cmd_demo(&a),
        "scene" => build_scene(&a).map(|(s, _)| println!("{}", s.to_json())),
        "venue" => cmd_venue(&a),
        "presets" | "venues" => cmd_presets(&a),
        "rigs" => cmd_rigs(&a),
        "rig" => cmd_rig(&a),
        "cabinets" => {
            cmd_cabinets();
            Ok(())
        }
        "materials" => {
            cmd_materials();
            Ok(())
        }
        other => Err(format!("unknown command '{other}' (try: livehall help)")),
    };
    stdout_result(std::io::Write::flush(&mut std::io::stdout()));
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gain_hint_is_absolute_and_accounts_for_the_gain_already_applied() {
        for gain in [-12., 0., 24.] {
            let report = super::Peaks::Fit.apply(&mut [vec![2.]], 48000., 32, gain);
            assert!(
                report.contains(&format!("--gain ({:.0} or lower", gain - 8.)),
                "{report}"
            );
        }
    }

    #[test]
    fn a_rig_that_fits_no_venue_is_not_ok() {
        use super::check_verdict;
        assert_eq!(check_verdict("p.json", 9, 9).unwrap(), "ok");
        assert_eq!(
            check_verdict("p.json", 7, 9).unwrap(),
            "ok: fits 7 of 9 venues"
        );
        let e = check_verdict("p.json", 0, 9).unwrap_err();
        assert!(e.contains("p.json") && e.contains("fits none of the 9 venues"));
    }
}
