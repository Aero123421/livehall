//! The request interface of the WebAssembly module, run natively.

use livehall_acoustics::{presets, Simulator, VenueLibrary};
use livehall_wasm::{handle, pink_level_db};
use serde_json::Value;

fn json(text: &str) -> Value {
    serde_json::from_str(text).expect("a JSON reply")
}

#[test]
fn the_catalogue_lists_every_venue_and_what_each_rig_becomes_there() {
    let cat = json(&handle(r#"{"cmd":"catalog"}"#).unwrap().text);
    assert_eq!(cat["version"], env!("CARGO_PKG_VERSION"));
    let venues = cat["venues"].as_array().unwrap();
    let rigs = cat["rigs"].as_array().unwrap();
    assert_eq!(venues.len(), VenueLibrary::builtin().packs().len());
    assert_eq!(
        rigs.len(),
        livehall_acoustics::RigLibrary::builtin().packs().len()
    );
    assert_eq!(cat["seats"].as_array().unwrap().len(), presets::SEATS.len());
    for v in venues {
        let fits = v["rigs"].as_object().unwrap();
        assert_eq!(fits.len(), rigs.len(), "{}", v["id"]);
        for (id, fit) in fits {
            if fit["ok"] == true {
                assert!(!fit["summary"].as_str().unwrap().is_empty(), "{id}");
            } else {
                assert!(!fit["error"].as_str().unwrap().is_empty(), "{id}");
            }
        }
        assert!(v["t_mid_s"].as_f64().unwrap() > 0.05, "{}", v["id"]);
    }
}

/// The file the extension ships is what this version of the engine says.
/// `LIVEHALL_WRITE_CATALOG=1 cargo test -p livehall-wasm` rewrites it.
#[test]
fn the_catalogue_of_the_extension_is_up_to_date() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../browser-extension/engine/catalog.json"
    );
    let now = handle(r#"{"cmd":"catalog"}"#).unwrap().text + "\n";
    if std::env::var_os("LIVEHALL_WRITE_CATALOG").is_some() {
        std::fs::write(path, &now).unwrap();
    }
    let shipped = std::fs::read_to_string(path).expect("browser-extension/engine/catalog.json");
    assert!(
        json(&shipped) == json(&now),
        "browser-extension/engine/catalog.json is out of date; run \
         LIVEHALL_WRITE_CATALOG=1 cargo test -p livehall-wasm"
    );
}

#[test]
fn an_impulse_response_is_the_simulation_of_that_scene() {
    let reply = handle(
        r#"{"cmd":"ir","venue":"livehouse","seat":"back","mode":"stereo","quality":"draft"}"#,
    )
    .unwrap();
    let mut scene = VenueLibrary::builtin().scene("livehouse").unwrap();
    scene.listener.position = presets::seat_position(&scene, "back").unwrap();
    scene.listener.receiver = livehall_acoustics::ReceiverKind::ortf();
    scene.quality = livehall_acoustics::Quality::Draft;
    let ir = Simulator::new(48_000.0).simulate(&scene).unwrap();
    assert_eq!(reply.channels, 4);
    assert_eq!(reply.frames, ir.len());
    assert_eq!(reply.audio.len(), 4 * ir.len());
    let n = ir.len();
    assert_eq!(&reply.audio[..n], &ir.h[0][0][..], "left to left");
    assert_eq!(&reply.audio[n..2 * n], &ir.h[0][1][..], "left to right");
    assert_eq!(&reply.audio[2 * n..3 * n], &ir.h[1][0][..], "right to left");
    assert_eq!(&reply.audio[3 * n..], &ir.h[1][1][..], "right to right");
    let info = json(&reply.text);
    assert_eq!(info["label"], "livehouse @ back");
    assert_eq!(info["frames"], n);
    assert!(info["level_db"].as_f64().unwrap().is_finite());
    assert!(info["info"]["direct_arrival_s"].as_f64().unwrap() > 0.0);
}

#[test]
fn a_rig_and_the_adjustments_change_the_scene_as_asked() {
    let base = json(
        &handle(r#"{"cmd":"ir","venue":"club","quality":"draft"}"#)
            .unwrap()
            .text,
    );
    let more = json(
        &handle(
            r#"{"cmd":"ir","venue":"club","quality":"draft","rig":"point-source",
                "sub_offset_db":3,"occupancy":0.2,"yaw_deg":30}"#,
        )
        .unwrap()
        .text,
    );
    assert_eq!(more["label"], "club + point-source @ foh");
    assert_eq!(more["occupancy"], 0.2);
    let cat = json(&handle(r#"{"cmd":"catalog"}"#).unwrap().text);
    let club = cat["venues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "club")
        .unwrap();
    assert_eq!(base["sub_level_db"], club["sub_level_db"]);
    assert!(more["sub_level_db"].as_f64().is_some());
}

#[test]
fn what_cannot_be_done_is_said() {
    for (request, part) in [
        ("{", "request"),
        (r#"{"cmd":"nothing"}"#, "unknown command"),
        (r#"{"cmd":"ir"}"#, "venue"),
        (r#"{"cmd":"ir","venue":"moon"}"#, "unknown venue"),
        (r#"{"cmd":"ir","venue":"club","rig":"none"}"#, "unknown rig"),
        (
            r#"{"cmd":"ir","venue":"club","seat":"roof"}"#,
            "unknown seat",
        ),
        (
            r#"{"cmd":"ir","venue":"club","mode":"5.1"}"#,
            "unknown mode",
        ),
        (
            r#"{"cmd":"ir","venue":"club","quality":"best"}"#,
            "unknown quality",
        ),
        (r#"{"cmd":"ir","venue":"club","rate":100}"#, "rate"),
        (
            r#"{"cmd":"ir","venue":"club","occupancy":"full"}"#,
            "occupancy",
        ),
    ] {
        let error = handle(request).expect_err(request);
        assert!(error.contains(part), "{request}: {error}");
    }
}

#[test]
fn the_pink_level_of_a_wire_is_zero_and_follows_the_gain() {
    let n = 4800;
    let mut wire = vec![0.0f32; 4 * n];
    wire[0] = 1.0; // left to left
    wire[3 * n] = 1.0; // right to right
    assert!(pink_level_db(&wire, n, 48_000.0).abs() < 1e-6);
    let half: Vec<f32> = wire.iter().map(|x| 0.5 * x).collect();
    assert!((pink_level_db(&half, n, 48_000.0) + 6.0206).abs() < 1e-3);
    // A delay changes nothing.
    let mut late = vec![0.0f32; 4 * n];
    late[1000] = 1.0;
    late[3 * n + 17] = 1.0;
    assert!(pink_level_db(&late, n, 48_000.0).abs() < 1e-3);
}

#[test]
fn the_exports_carry_a_request_and_its_reply() {
    let request = br#"{"cmd":"ir","venue":"jazz-club","quality":"draft"}"#;
    unsafe {
        let ptr = livehall_wasm::lh_alloc(request.len());
        std::ptr::copy_nonoverlapping(request.as_ptr(), ptr, request.len());
        assert_eq!(livehall_wasm::lh_call(ptr, request.len()), 0);
        livehall_wasm::lh_free(ptr, request.len());
        let text =
            std::slice::from_raw_parts(livehall_wasm::lh_text_ptr(), livehall_wasm::lh_text_len());
        let info = json(std::str::from_utf8(text).unwrap());
        let frames = livehall_wasm::lh_audio_frames();
        assert_eq!(info["frames"], frames);
        assert_eq!(livehall_wasm::lh_audio_channels(), 4);
        let audio = std::slice::from_raw_parts(livehall_wasm::lh_audio_ptr(), 4 * frames);
        assert!(audio.iter().any(|x| *x != 0.0));

        let bad = br#"{"cmd":"ir","venue":"moon"}"#;
        let ptr = livehall_wasm::lh_alloc(bad.len());
        std::ptr::copy_nonoverlapping(bad.as_ptr(), ptr, bad.len());
        assert_eq!(livehall_wasm::lh_call(ptr, bad.len()), 1);
        livehall_wasm::lh_free(ptr, bad.len());
        let text =
            std::slice::from_raw_parts(livehall_wasm::lh_text_ptr(), livehall_wasm::lh_text_len());
        assert!(json(std::str::from_utf8(text).unwrap())["error"]
            .as_str()
            .unwrap()
            .contains("unknown venue"));
        assert_eq!(livehall_wasm::lh_audio_frames(), 0);
    }
}
