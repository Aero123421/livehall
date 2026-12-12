//! End-to-end tests of the command-line tool.

use livehall::render::limiter::Timing;
use std::path::PathBuf;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_livehall"))
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("livehall-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

#[test]
fn the_version_is_printed_three_ways_and_before_the_help() {
    let expected = format!("livehall {}\n", env!("CARGO_PKG_VERSION"));
    for arg in ["--version", "-V", "version"] {
        let out = bin().arg(arg).output().unwrap();
        assert!(out.status.success(), "{arg}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{arg}");
    }
    // Without a command the command is "help": the version still comes first.
    let help = bin().output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("USAGE"));
    // A misspelt option is still an error.
    let out = bin().arg("--versio").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn validate_passes() {
    let out = bin().arg("validate").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(!text.contains("FAIL"));
}

#[test]
fn demo_render_ir_and_map() {
    let dry = tmp("dry.wav");
    let wet = tmp("wet.wav");
    let ir = tmp("ir.wav");
    let svg = tmp("map.svg");
    assert!(bin()
        .args(["demo-signal", dry.to_str().unwrap(), "--seconds", "2"])
        .status()
        .unwrap()
        .success());
    let st = bin()
        .args([
            "render",
            dry.to_str().unwrap(),
            wet.to_str().unwrap(),
            "--preset",
            "club",
            "--seat",
            "back",
            "--quality",
            "draft",
            "--bits",
            "16",
        ])
        .status()
        .unwrap();
    assert!(st.success());
    let r = hound::WavReader::open(&wet).unwrap();
    assert_eq!(r.spec().channels, 2);
    assert!(r.len() / 2 > 2 * 48000, "reverb tail appended");
    assert!(bin()
        .args([
            "ir",
            ir.to_str().unwrap(),
            "--preset",
            "hall",
            "--quality",
            "draft",
            "--mode",
            "stereo"
        ])
        .status()
        .unwrap()
        .success());
    let r = hound::WavReader::open(&ir).unwrap();
    assert_eq!(r.spec().channels, 4);
    assert!(bin()
        .args(["map", "--preset", "club", "--out", svg.to_str().unwrap()])
        .status()
        .unwrap()
        .success());
    let s = std::fs::read_to_string(&svg).unwrap();
    assert!(s.starts_with("<svg") && s.trim_end().ends_with("</svg>"));
}

#[test]
fn scene_json_round_trip_and_errors() {
    let out = bin()
        .args([
            "scene", "--preset", "dome", "--seat", "stands", "--mode", "omni",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let path = tmp("scene.json");
    std::fs::write(&path, &out.stdout).unwrap();
    let st = bin()
        .args([
            "analyze",
            "--scene",
            path.to_str().unwrap(),
            "--quality",
            "draft",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&st.stdout).unwrap();
    assert!(v["bands"].as_array().unwrap().len() >= 7);
    assert_eq!(v["excitation"], "stereo, uncorrelated");
    assert_eq!(v["simulation"]["arrays"].as_array().unwrap().len(), 8);
    // Switches: mono excitation, no delay towers.
    let st = bin()
        .args([
            "analyze",
            "--preset",
            "dome",
            "--quality",
            "draft",
            "--json",
            "--mono",
            "--no-towers",
        ])
        .output()
        .unwrap();
    assert!(st.status.success());
    let v: serde_json::Value = serde_json::from_slice(&st.stdout).unwrap();
    assert_eq!(v["excitation"], "mono");
    assert_eq!(v["simulation"]["arrays"].as_array().unwrap().len(), 4);
    // Bad input gives exit code 2 and a message, not a crash.
    for args in [
        vec!["render"],
        vec!["analyze", "--preset", "moon"],
        vec!["analyze", "--pos", "1,2"],
        vec!["analyze", "--pos", "0,9999,1.6"],
        vec!["frobnicate"],
    ] {
        let o = bin().args(&args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&o.stderr).contains("error"));
    }
}

#[test]
fn venue_packs_and_channel_layouts() {
    let dry = tmp("dry2.wav");
    assert!(bin()
        .args(["demo-signal", dry.to_str().unwrap(), "--seconds", "1"])
        .status()
        .unwrap()
        .success());
    // A built-in venue exported as a pack, renamed, used from a directory.
    let dir = tmp("packs");
    std::fs::create_dir_all(&dir).unwrap();
    let out = bin()
        .args(["venue", "export", "livehouse"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let mut pack: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    pack["id"] = "my_room".into();
    pack["title"] = "My room".into();
    let file = dir.join("my_room.json");
    std::fs::write(&file, pack.to_string()).unwrap();
    let check = bin()
        .args(["venue", "check", file.to_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&check.stdout);
    assert!(
        check.status.success() && text.contains("my_room") && text.contains("ok"),
        "{text}"
    );
    let listed = bin()
        .args(["presets", "--venue-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&listed.stdout).contains("my_room"));
    // Mono in, first-order ambisonics out, in the new venue.
    let amb = tmp("amb.wav");
    let st = bin()
        .args([
            "render",
            dry.to_str().unwrap(),
            amb.to_str().unwrap(),
            "--preset",
            "my_room",
            "--venue-dir",
            dir.to_str().unwrap(),
            "--in",
            "mono",
            "--out",
            "ambisonics",
            "--quality",
            "draft",
            "--bits",
            "16",
        ])
        .status()
        .unwrap();
    assert!(st.success());
    assert_eq!(hound::WavReader::open(&amb).unwrap().spec().channels, 4);
    // The impulse responses of left / right / sub send to a microphone pair.
    let ir = tmp("ir6.wav");
    assert!(bin()
        .args([
            "ir",
            ir.to_str().unwrap(),
            "--venue",
            file.to_str().unwrap(),
            "--in",
            "stereo+sub",
            "--mode",
            "xy",
            "--quality",
            "draft",
        ])
        .status()
        .unwrap()
        .success());
    assert_eq!(hound::WavReader::open(&ir).unwrap().spec().channels, 6);
    // Errors: a stereo file for a three-channel layout, a broken pack.
    let bad = dir.join("zz_bad.json");
    std::fs::write(&bad, "{\"format\": \"livehall-venue\"}").unwrap();
    for args in [
        vec![
            "render",
            dry.to_str().unwrap(),
            amb.to_str().unwrap(),
            "--in",
            "stereo+sub",
        ],
        vec![
            "render",
            dry.to_str().unwrap(),
            amb.to_str().unwrap(),
            "--out",
            "7.1",
        ],
        vec!["venue", "check", bad.to_str().unwrap()],
        vec!["venue", "export", "atlantis"],
        vec!["presets", "--venue-dir", dir.to_str().unwrap()],
    ] {
        let o = bin().args(&args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&o.stderr).contains("error"));
    }
}

#[test]
fn rigs_are_listed_shown_exported_checked_and_heard() {
    let text = |args: &[&str]| {
        let out = bin().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    // Listings.
    let rigs = text(&["rigs"]);
    for id in ["point-source", "touring", "arena-270", "frontal-5"] {
        assert!(rigs.contains(id), "{id}");
    }
    let fitted = text(&["rigs", "--preset", "club"]);
    assert!(fitted.contains("rigs fitted to club") && fitted.contains("(its own)"));
    assert!(fitted.contains("note: side hangs left out"));
    let cabinets = text(&["cabinets"]);
    assert!(cabinets.contains("large-line") && cabinets.contains("100° x 15°"));
    assert!(text(&["help"]).contains("--rig NAME|FILE"));

    // The placed rig of a venue, its own and another one.
    let own = text(&["rig", "show", "--preset", "arena"]);
    assert!(own.contains("main L") && own.contains("side R") && !own.contains("front fills"));
    let other = text(&["rig", "show", "--preset", "arena", "--rig", "arena-270"]);
    for part in [
        "arena + arena-270",
        "270 L",
        "front fills",
        "array processing, circuits",
        "flown subs",
        "large-line",
    ] {
        assert!(other.contains(part), "{part}\n{other}");
    }
    // Switches on top of a rig.
    let bare = text(&[
        "rig",
        "show",
        "--preset",
        "arena",
        "--rig",
        "arena-270",
        "--no-fills",
        "--no-processing",
    ]);
    assert!(!bare.contains("front fills") && !bare.contains("circuits"));
    assert!(text(&["rig", "show", "--preset", "hall", "--processing"]).contains("circuits"));

    // Export a rig, change it, check it against every venue, and use it.
    let pack = tmp("my-rig.json");
    let json = text(&["rig", "export", "touring"])
        .replace("\"id\": \"touring\"", "\"id\": \"my-rig\"")
        .replace("\"medium-line\"", "\"compact-line\"");
    std::fs::write(&pack, &json).unwrap();
    let check = text(&["rig", "check", pack.to_str().unwrap()]);
    assert!(check.starts_with("my-rig:") && check.trim_end().ends_with("ok"));
    for venue in ["club", "arena", "church", "stadium"] {
        assert!(check.contains(venue), "{venue}");
    }
    let scene = text(&["scene", "--preset", "club", "--rig", pack.to_str().unwrap()]);
    assert!(scene.contains("\"name\": \"compact-line\"") && scene.contains("\"front_fills\""));
    // … also from a directory of packs.
    let dir = pack.parent().unwrap().to_str().unwrap().to_string();
    assert!(text(&["rigs", "--rig-dir", &dir]).contains("my-rig"));
    let ir = tmp("rig-ir.wav");
    let out = bin()
        .args([
            "ir",
            ir.to_str().unwrap(),
            "--preset",
            "hall",
            "--rig",
            "my-rig",
            "--rig-dir",
            &dir,
            "--quality",
            "draft",
        ])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{log}");
    assert!(
        log.contains("hall + my-rig") && log.contains("front fills"),
        "{log}"
    );
    assert!(std::fs::metadata(&ir).unwrap().len() > 100_000);

    // Errors name the problem.
    let fail = |args: &[&str]| {
        let out = bin().args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    assert!(fail(&["scene", "--rig", "no-such-rig"]).contains("unknown rig 'no-such-rig'"));
    std::fs::write(&pack, json.replace("\"front_fills\"", "\"front_fils\"")).unwrap();
    let e = fail(&["rig", "check", pack.to_str().unwrap()]);
    assert!(
        e.contains("unknown key") && e.contains("rig.front_fils"),
        "{e}"
    );
    assert!(fail(&["rig"]).contains("usage"));
}

#[test]
fn a_broken_pack_in_a_rig_directory_is_reported() {
    let dir = std::env::temp_dir().join(format!("livehall-cli-rigdir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = bin().args(["rig", "export", "touring"]).output().unwrap();
    let good = String::from_utf8_lossy(&out.stdout).to_string();
    std::fs::write(
        dir.join("good.json"),
        good.replace("\"id\": \"touring\"", "\"id\": \"mine\""),
    )
    .unwrap();
    let list = |dir: &std::path::Path| {
        bin()
            .args(["rigs", "--rig-dir", dir.to_str().unwrap()])
            .output()
            .unwrap()
    };
    let out = list(&dir);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("mine"));
    // One comma too many: 0.4.0 listed the other rigs and said nothing.
    std::fs::write(
        dir.join("typo.json"),
        good.replace("\"version\": 1,", "\"version\": 1,,"),
    )
    .unwrap();
    let out = list(&dir);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("typo.json") && err.contains("JSON"), "{err}");
    // The check of a single pack says where the slip is.
    let out = bin()
        .args(["rig", "check", dir.join("typo.json").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("line"));
    // A key in the wrong place is an error too, not a rig without its fills.
    let misplaced = good
        .replace("\"id\": \"touring\"", "\"id\": \"misplaced\"")
        .replace("\"front_fills\"", "\"front_fils\"");
    assert_ne!(
        misplaced,
        good.replace("\"id\": \"touring\"", "\"id\": \"misplaced\"")
    );
    std::fs::write(dir.join("typo.json"), misplaced).unwrap();
    let out = bin()
        .args(["rig", "check", dir.join("typo.json").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("unknown key(s): rig.front_fils"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn output_into_a_closed_pipe_ends_quietly() {
    // `livehall rig throw | head -1`: the reader goes away after one line.
    use std::io::Read;
    use std::process::Stdio;
    for args in [
        vec!["rig", "throw", "--preset", "arena"],
        vec!["rig", "polar", "--preset", "arena"],
        vec!["materials"],
        vec!["help"],
    ] {
        let mut child = bin()
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Read a few bytes, then close our end while it is still writing.
        let mut out = child.stdout.take().unwrap();
        let mut first = [0u8; 16];
        out.read_exact(&mut first).unwrap();
        drop(out);
        let status = child.wait().unwrap();
        let mut err = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .unwrap();
        assert!(!err.contains("panicked"), "{args:?}: {err}");
        assert!(status.success(), "{args:?}: {status:?} {err}");
    }
}

/// All samples of a float WAV, interleaved.
fn samples(path: &std::path::Path) -> Vec<f32> {
    hound::WavReader::open(path)
        .unwrap()
        .samples::<f32>()
        .map(|s| s.unwrap())
        .collect()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0f32, |m, v| m.max(v.abs()))
}

#[test]
fn a_loud_file_is_turned_down_as_a_whole_and_the_gain_comes_first() {
    let ceiling = 10f32.powf(-1.0 / 20.0);
    let loud = tmp("loud.wav");
    let out = bin()
        .args([
            "demo-signal",
            loud.to_str().unwrap(),
            "--seconds",
            "4",
            "--loud",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("as loud as a commercial master"));
    let render = |name: &str, extra: &[&str]| {
        let path = tmp(name);
        let out = bin()
            .args(["render", loud.to_str().unwrap(), path.to_str().unwrap()])
            .args(["--preset", "arena", "--seat", "front", "--quality", "draft"])
            .args(["--bits", "32"])
            .args(extra)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "{err}");
        (samples(&path), err)
    };
    let (raw, err) = render("loud-raw.wav", &["--no-limiter"]);
    assert!(
        peak(&raw) > 1.2,
        "a loud master at the front of an arena: {}",
        peak(&raw)
    );
    assert!(err.contains("left as it is"), "{err}");

    // The default: one gain for the whole file, just enough, and a word
    // on what that does to a comparison of seats.
    let (fit, err) = render("loud-fit.wav", &[]);
    assert!(err.contains("turned down"), "{err}");
    assert!(err.contains("the same --gain"), "{err}");
    assert!(!err.contains("warning"), "{err}");
    assert!(
        peak(&fit) <= ceiling && peak(&fit) > 0.999 * ceiling,
        "{}",
        peak(&fit)
    );
    let g = ceiling / peak(&raw);
    assert_eq!(fit.len(), raw.len());
    for (a, b) in raw.iter().zip(&fit) {
        assert!((a * g - b).abs() < 1e-5, "{a} {b}");
    }

    // The gain is the level that goes into the peak handling: 12 dB down,
    // this rendering needs none.
    let (quieter, err) = render("loud-gain.wav", &["--gain", "-12"]);
    assert!(err.contains("nothing to do"), "{err}");
    let g = 10f32.powf(-12.0 / 20.0);
    for (a, b) in raw.iter().zip(&quieter) {
        assert!((a * g - b).abs() < 1e-5, "{a} {b}");
    }

    // The limiter on request: under the ceiling too, but not by one gain.
    // It is the limiter of the library, with its default timing.
    let (limited, err) = render("loud-limited.wav", &["--limiter"]);
    assert!(err.contains("the limiter worked"), "{err}");
    assert!(peak(&limited) <= ceiling);
    let ratio = |i: usize| limited[i] / raw[i];
    let loud_samples: Vec<usize> = (0..raw.len()).filter(|&i| raw[i].abs() > 0.5).collect();
    let (lo, hi) = loud_samples.iter().fold((f32::MAX, 0f32), |(lo, hi), &i| {
        (lo.min(ratio(i)), hi.max(ratio(i)))
    });
    assert!(hi / lo > 1.02, "limiter gains {lo} … {hi}");
    let by_library = |timing: Timing| {
        let mut ch: Vec<Vec<f32>> = (0..2)
            .map(|c| raw.iter().skip(c).step_by(2).copied().collect())
            .collect();
        livehall::limit_with(&mut ch, 48000.0, -1.0, timing);
        let interleaved: Vec<f32> = (0..ch[0].len())
            .flat_map(|i| [ch[0][i], ch[1][i]])
            .collect();
        interleaved
    };
    assert_eq!(limited, by_library(Timing::default()));

    // A 24-bit file cannot hold what --no-limiter leaves in it; say so.
    let path = tmp("loud-24.wav");
    let out = bin()
        .args(["render", loud.to_str().unwrap(), path.to_str().unwrap()])
        .args([
            "--preset",
            "arena",
            "--seat",
            "front",
            "--quality",
            "draft",
            "--no-limiter",
        ])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("are clipped in a 24-bit file"), "{err}");

    let out = bin()
        .args(["render", loud.to_str().unwrap(), path.to_str().unwrap()])
        .args(["--limiter", "--no-limiter"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("exclude each other"));

    // The limiter of 0.4.1 is still there to compare with: no hold, one
    // release.
    let (old, err) = render("loud-old-limiter.wav", &["--old-limiter"]);
    assert!(err.contains("limiter of 0.4.1"), "{err}");
    assert!(peak(&old) <= ceiling);
    assert_eq!(old, by_library(Timing::classic(0.08)));
    assert_ne!(old, limited);
}

#[test]
fn limit_top_shares_the_work_between_one_gain_and_the_limiter() {
    let ceiling = 10f32.powf(-1.0 / 20.0);
    let loud = tmp("top-loud.wav");
    assert!(bin()
        .args(["demo-signal", loud.to_str().unwrap()])
        .args(["--seconds", "4", "--loud"])
        .status()
        .unwrap()
        .success());
    let render = |name: &str, extra: &[&str]| {
        let path = tmp(name);
        let out = bin()
            .args(["render", loud.to_str().unwrap(), path.to_str().unwrap()])
            .args(["--preset", "arena", "--seat", "front", "--quality", "draft"])
            .args(["--bits", "32"])
            .args(extra)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "{err}");
        (samples(&path), err)
    };
    let rms = |x: &[f32]| (x.iter().map(|v| (v * v) as f64).sum::<f64>() / x.len() as f64).sqrt();
    let db = |x: f64| 20.0 * x.log10();
    let (raw, _) = render("top-raw.wav", &["--no-limiter"]);
    let over = db((peak(&raw) / ceiling) as f64);
    assert!(
        over > 4.0,
        "the test needs a rendering well over: {over:.1} dB"
    );

    // The limiter takes 3 dB, one gain the rest.
    let (top, err) = render("top-3.wav", &["--limit-top", "3"]);
    assert!(
        err.contains("turned down")
            && err.contains("the limiter took the last")
            && err.contains("by more than 1 dB for"),
        "{err}"
    );
    assert!(peak(&top) <= ceiling * 1.000001, "{}", peak(&top));
    // It is what one gets by hand: that gain, then the limiter.
    let gain = format!("{}", -(over - 3.0));
    let (by_hand, _) = render("top-hand.wav", &["--gain", &gain, "--limiter"]);
    assert_eq!(top.len(), by_hand.len());
    let worst = top
        .iter()
        .zip(&by_hand)
        .fold(0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(worst < 1e-3, "{worst}");
    // Louder than turning everything down, by most of the 3 dB (what is
    // missing is what the limiter took from the average).
    let (fit, _) = render("top-fit.wav", &[]);
    let gained = db(rms(&top) / rms(&fit));
    assert!((1.5..3.01).contains(&gained), "{gained:.2} dB");
    // And everything the plain limiter gives is not: with the whole 7 dB
    // left to it, it is louder still, at a price in the sound.
    let (limited, _) = render("top-limited.wav", &["--limiter"]);
    assert!(rms(&limited) > rms(&top));

    // Under the ceiling there is nothing to share out.
    let (quiet, err) = render("top-quiet.wav", &["--gain", "-14", "--limit-top", "3"]);
    assert!(err.contains("nothing to do"), "{err}");
    let (plain, _) = render("top-quiet-plain.wav", &["--gain", "-14", "--no-limiter"]);
    assert_eq!(quiet, plain);
    // A rendering less than 3 dB over is the limiter's alone.
    let gain = format!("{}", -(over - 2.0));
    let (near, err) = render("top-near.wav", &["--gain", &gain, "--limit-top", "3"]);
    assert!(err.contains("turned down 0.0 dB"), "{err}");
    let (near_limited, _) = render("top-near-limited.wav", &["--gain", &gain, "--limiter"]);
    assert_eq!(near, near_limited);

    // Values that mean nothing, and two answers to one question.
    for bad in [
        vec!["--limit-top", "0"],
        vec!["--limit-top", "13"],
        vec!["--limit-top", "nan"],
        vec!["--limit-top", "3", "--limiter"],
        vec!["--limit-top", "3", "--no-limiter"],
    ] {
        let out = bin()
            .args([
                "render",
                loud.to_str().unwrap(),
                tmp("top-bad.wav").to_str().unwrap(),
            ])
            .args(&bad)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{bad:?}");
    }
}

#[test]
fn the_empty_venue_from_the_command_line() {
    let analyze = |extra: &[&str]| -> serde_json::Value {
        let out = bin()
            .args([
                "analyze",
                "--preset",
                "club",
                "--quality",
                "draft",
                "--json",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let t_1k = |v: &serde_json::Value| {
        v["bands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["band"] == "1k")
            .unwrap()["t30"]
            .as_f64()
            .unwrap()
    };
    let (full, empty) = (analyze(&[]), analyze(&["--occupancy", "0"]));
    assert!(
        t_1k(&empty) > 1.2 * t_1k(&full),
        "{} {}",
        t_1k(&empty),
        t_1k(&full)
    );
    // The scene that is printed carries it, and loads again.
    let out = bin()
        .args(["scene", "--preset", "club", "--occupancy", "0.5"])
        .output()
        .unwrap();
    let scene: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(scene["venue"]["occupancy"], 0.5);
    for bad in ["1.5", "-1", "nan"] {
        let out = bin()
            .args(["analyze", "--preset", "club", "--occupancy", bad])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{bad}");
    }
    // Every venue and every rig the help names exists, and the other way
    // round.
    let help = String::from_utf8_lossy(&bin().arg("help").output().unwrap().stdout).to_string();
    let listed = |command: &str| -> Vec<String> {
        String::from_utf8_lossy(&bin().arg(command).output().unwrap().stdout)
            .lines()
            .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
            .filter_map(|l| l.split_whitespace().next().map(str::to_string))
            .collect()
    };
    let venues = listed("presets");
    assert_eq!(venues.len(), 17, "{venues:?}");
    let rigs = listed("rigs");
    assert_eq!(rigs.len(), 18, "{rigs:?}");
    for name in venues.iter().chain(&rigs) {
        assert!(
            help.contains(&format!(" {name} ")) || help.contains(&format!(" {name},")),
            "the help does not name {name}"
        );
    }
}

/// A 32-bit float WAV with the given interleaved samples.
fn write_wav(path: &std::path::Path, channels: u16, rate: u32, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for &v in samples {
        w.write_sample(v).unwrap();
    }
    w.finalize().unwrap();
}

#[test]
fn careless_input_is_reported_not_rendered_differently() {
    let run = |args: &[&str]| {
        let out = bin().args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!err.contains("panicked"), "{args:?}: {err}");
        (out.status.success(), err)
    };
    let tone: Vec<f32> = (0..2 * 24000)
        .map(|i| 0.2 * (i as f32 * 0.03).sin())
        .collect();
    let dry = tmp("careless.wav");
    write_wav(&dry, 2, 48000, &tone);
    let (dry, out) = (dry.to_str().unwrap(), tmp("careless-out.wav"));
    let out = out.to_str().unwrap();
    let quick = ["--preset", "club", "--quality", "draft"];
    let render = |extra: &[&str]| {
        let mut args = vec!["render", dry, out];
        args.extend_from_slice(&quick);
        args.extend_from_slice(extra);
        run(&args)
    };
    assert!(render(&[]).0);

    // A misspelt option is an error, not a different rendering.
    let (ok, err) = render(&["--limitter"]);
    assert!(!ok && err.contains("unknown option --limitter"), "{err}");
    let (ok, err) = render(&["--ceiling", "-3"]);
    assert!(!ok && err.contains("unknown option --ceiling"), "{err}");
    // Numbers that are none.
    for bad in [["--gain", "nan"], ["--gain", "inf"], ["--bits", "24.7"]] {
        let (ok, err) = render(&bad);
        assert!(!ok, "{bad:?}: {err}");
        assert!(err.contains(bad[0]), "{bad:?}: {err}");
    }
    // A sampling rate the engine does not work at.
    let slow = tmp("careless-4k.wav");
    write_wav(&slow, 2, 4000, &tone[..8000]);
    let (ok, err) = run(&["render", slow.to_str().unwrap(), out, "--quality", "draft"]);
    assert!(!ok && err.contains("sample rate must be"), "{err}");
    let (ok, err) = run(&["ir", out, "--rate", "4000", "--quality", "draft"]);
    assert!(!ok && err.contains("--rate must be"), "{err}");
    // `walk` is stereo to the receiver.
    let (ok, err) = run(&["walk", dry, out, "--in", "mono", "--quality", "draft"]);
    assert!(!ok && err.contains("options of render and ir"), "{err}");

    // One broken sample sets the level of the whole file: say so.
    let mut broken = tone.clone();
    broken[10_001] = 1.0e6;
    let spike = tmp("careless-spike.wav");
    write_wav(&spike, 2, 48000, &broken);
    let mut args = vec!["render", spike.to_str().unwrap(), out];
    args.extend_from_slice(&quick);
    let (ok, err) = run(&args);
    assert!(ok, "{err}");
    assert!(
        err.contains("warning") && err.contains("broken sample"),
        "{err}"
    );

    // A file that ends before its header says so: what is there is used.
    let cut = tmp("careless-cut.wav");
    let whole = std::fs::read(dry).unwrap();
    std::fs::write(&cut, &whole[..whole.len() - 30_001]).unwrap();
    let mut args = vec!["render", cut.to_str().unwrap(), out, "--bits", "32"];
    args.extend_from_slice(&quick);
    let (ok, err) = run(&args);
    assert!(ok, "{err}");
    assert!(err.contains("ends before its header says"), "{err}");
    // A file with nothing in it at all.
    std::fs::write(&cut, &whole[..44]).unwrap();
    let mut args = vec!["render", cut.to_str().unwrap(), out];
    args.extend_from_slice(&quick);
    let (ok, err) = run(&args);
    assert!(!ok && err.contains("careless-cut.wav"), "{err}");
}

#[test]
fn a_file_under_the_ceiling_is_written_as_it_is_rendered() {
    let dry = tmp("plain.wav");
    assert!(bin()
        .args(["demo-signal", dry.to_str().unwrap(), "--seconds", "2"])
        .status()
        .unwrap()
        .success());
    let render = |name: &str, extra: &[&str]| {
        let path = tmp(name);
        let out = bin()
            .args(["render", dry.to_str().unwrap(), path.to_str().unwrap()])
            .args(["--preset", "hall", "--quality", "draft"])
            .args(extra)
            .output()
            .unwrap();
        assert!(out.status.success());
        std::fs::read(&path).unwrap()
    };
    let plain = render("plain-fit.wav", &[]);
    assert_eq!(plain, render("plain-raw.wav", &["--no-limiter"]));
    assert_eq!(plain, render("plain-limited.wav", &["--limiter"]));
}

#[test]
fn a_walk_rings_out_and_keeps_its_levels() {
    let ceiling = 10f32.powf(-1.0 / 20.0);
    let loud = tmp("walk-in.wav");
    assert!(bin()
        .args([
            "demo-signal",
            loud.to_str().unwrap(),
            "--seconds",
            "4",
            "--loud"
        ])
        .status()
        .unwrap()
        .success());
    let walk = |name: &str, extra: &[&str]| {
        let path = tmp(name);
        let out = bin()
            .args(["walk", loud.to_str().unwrap(), path.to_str().unwrap()])
            .args([
                "--preset",
                "arena",
                "--quality",
                "draft",
                "--steps",
                "2",
                "--bits",
                "32",
            ])
            .args(extra)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(out.status.success(), "{err}");
        (samples(&path), err)
    };
    let (raw, _) = walk("walk-raw.wav", &["--no-limiter"]);
    let (fit, err) = walk("walk-fit.wav", &[]);
    assert!(err.contains("turned down"), "{err}");
    // The reverberation of the last seat is in the file.
    let input = 4 * 48000 * 2;
    assert!(raw.len() > input + 48000, "{} samples", raw.len());
    assert!(raw[input..].iter().any(|v| v.abs() > 1e-4));
    // From the front to the back with one gain: the level falls as it does
    // in the venue.
    assert!(peak(&fit) <= ceiling);
    let g = ceiling / peak(&raw);
    for (a, b) in raw.iter().zip(&fit) {
        assert!((a * g - b).abs() < 1e-5, "{a} {b}");
    }
    let level = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    let (first, last) = (level(&fit[..96000]), level(&fit[input - 96000..input]));
    assert!(first > 1.5 * last, "front {first}, back {last}");
}

#[test]
fn surround_is_never_silently_truncated_or_treated_as_a_sub_send() {
    let src = tmp("centre.wav");
    let dst = tmp("centre-out.wav");
    let render = |cmd: &str, extra: &[&str]| {
        bin()
            .arg(cmd)
            .arg(&src)
            .arg(&dst)
            .args(["--preset", "club", "--quality", "draft"])
            .args(extra)
            .output()
            .unwrap()
    };
    for n in [6, 3] {
        let mut x = vec![0.; n * 480];
        x[2] = 0.5;
        write_wav(&src, n as u16, 48000, &x);
        for cmd in ["render", "walk"] {
            let out = render(cmd, &[]);
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains("stereo+sub"));
        }
        let out = render("render", &["--in", "stereo+sub", "--bits", "32"]);
        assert_eq!(out.status.success(), n == 3);
        if n == 3 {
            assert!(peak(&samples(&dst)) > 0.);
            assert!(String::from_utf8_lossy(&out.stderr).contains("mask 0x7"));
        }
    }
}

#[test]
fn matrix_and_ambix_have_named_routes_and_no_speaker_mask() {
    let src = tmp("ordinary.wav");
    write_wav(&src, 2, 48000, &[0.5, 0., 0., 0.]);
    for (stem, cmd, args, labels) in [
        (
            "acn",
            "render",
            vec!["--out", "ambisonics", "--bits", "32"],
            vec!["W", "Y", "Z", "X"],
        ),
        (
            "matrix",
            "ir",
            vec!["--in", "stereo+sub"],
            vec![
                "left-to-left",
                "left-to-right",
                "right-to-left",
                "right-to-right",
                "sub-to-left",
                "sub-to-right",
            ],
        ),
    ] {
        let path = tmp(&format!("{stem}.wav"));
        let run = |split: bool| {
            let mut c = bin();
            c.arg(cmd);
            if cmd == "render" {
                c.arg(&src);
            }
            c.arg(&path)
                .args(["--preset", "club", "--quality", "draft"])
                .args(&args);
            if split {
                c.arg("--split");
            }
            assert!(c.status().unwrap().success());
        };
        run(false);
        let b = std::fs::read(&path).unwrap();
        assert_eq!(&b[40..44], &[0; 4]);
        assert_eq!(
            u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize + 8,
            b.len()
        );
        assert!(String::from_utf8_lossy(&b).contains(&labels.join(", ")));
        let all = samples(&path);
        run(true);
        for (i, name) in labels.iter().enumerate() {
            let part = samples(&tmp(&format!("{stem}-{name}.wav")));
            assert_eq!(part.len() * labels.len(), all.len());
            assert!(part.iter().eq(all.iter().skip(i).step_by(labels.len())));
        }
    }
}

#[test]
fn walk_keeps_yaw_and_refuses_unachievable_steps() {
    let src = tmp("motion.wav");
    let path = tmp("motion-out.wav");
    let walk = |yaw: &str, steps: &str| {
        bin()
            .arg("walk")
            .arg(&src)
            .arg(&path)
            .args([
                "--preset",
                "club",
                "--quality",
                "draft",
                "--from",
                "front",
                "--to",
                "front",
                "--yaw",
                yaw,
                "--steps",
                steps,
                "--bits",
                "32",
            ])
            .output()
            .unwrap()
    };
    write_wav(&src, 1, 48000, &[0.1; 480]);
    let short = bin()
        .arg("walk")
        .arg(&src)
        .arg(&path)
        .args(["--preset", "club", "--quality", "draft", "--steps", "8"])
        .output()
        .unwrap();
    assert!(!short.status.success());
    assert!(!String::from_utf8_lossy(&short.stderr).contains("walked"));
    let signal: Vec<f32> = (0..96000).map(|i| 0.1 * (i as f32 * 0.07).sin()).collect();
    write_wav(&src, 1, 48000, &signal);
    assert!(walk("0", "1").status.success());
    let a = samples(&path);
    assert!(walk("60", "1").status.success());
    let b = samples(&path);
    assert_ne!(&a[160000..180000], &b[160000..180000]);
}

#[test]
fn scene_examples_and_analysis_labels_agree() {
    assert!(!bin()
        .args(["scene", "club"])
        .output()
        .unwrap()
        .status
        .success());
    let json = bin()
        .args([
            "scene",
            "--preset",
            "club",
            "--seat",
            "front",
            "--quality",
            "draft",
        ])
        .output()
        .unwrap()
        .stdout;
    let path = tmp("saved-front.json");
    std::fs::write(&path, &json).unwrap();
    let label = |extra: &[&str]| {
        let out = bin()
            .args(["analyze", "--json", "--scene"])
            .arg(&path)
            .args(extra)
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["scene"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(label(&[]).contains("@ (0.8, 8, 1.6)"));
    assert!(label(&["--seat", "foh"]).ends_with("@ foh"));
    let help = bin().arg("help").output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("Modal bass uses the mean dB"));
}

#[test]
#[cfg(target_os = "linux")]
fn a_full_stdout_is_an_error() {
    use std::process::Stdio;
    for args in [["venue", "export", "club"], ["rig", "export", "touring"]] {
        let out = bin()
            .args(args)
            .stdout(Stdio::from(
                std::fs::File::options()
                    .write(true)
                    .open("/dev/full")
                    .unwrap(),
            ))
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("stdout"));
    }
}

#[test]
fn only_geometric_bass_allows_separate_mix_stems_to_sum_back_to_the_club_ir() {
    let help = bin().arg("help").output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("--geometric-bass on every stem"));
    let path = tmp("mix-stem.wav");
    for geometric in [false, true] {
        let ir = |mix: &str| {
            let mut cmd = bin();
            cmd.arg("ir").arg(&path).args([
                "--preset",
                "club",
                "--quality",
                "draft",
                "--in",
                "mono",
                "--out",
                "mono",
                "--mix",
                mix,
            ]);
            if geometric {
                cmd.arg("--geometric-bass");
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            samples(&path)
        };
        let whole = ir("0,0,0");
        let direct = ir("0,-60,-60");
        let reverb = ir("-60,0,0");
        assert_eq!(whole.len(), direct.len());
        assert_eq!(whole.len(), reverb.len());
        // Each part occurs once at unity and once at -60 dB.
        let error: f64 = (0..whole.len())
            .map(|i| {
                let sum = (direct[i] as f64 + reverb[i] as f64) / 1.001;
                (sum - whole[i] as f64).powi(2)
            })
            .sum();
        let power: f64 = whole.iter().map(|&x| (x as f64).powi(2)).sum();
        let residual = (error / power).sqrt();
        if geometric {
            assert!(residual < 1e-6, "{residual}");
        } else {
            assert!(residual > 0.01, "{residual}");
        }
    }
}
