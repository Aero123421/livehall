//! Render a signal through a venue offline, in three channel formats.
//!
//! ```text
//! cargo run --release --example offline_render
//! ```

use livehall::{render_offline_layout, InputLayout, OutputLayout, VenueLibrary};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let fs = 48_000.0;
    let scene = VenueLibrary::builtin()
        .scene("church")
        .ok_or("no such venue")?;
    // One second of clicks, four per second, as the programme.
    let dry: Vec<f32> = (0..48_000)
        .map(|i| if i % 12_000 == 0 { 0.8 } else { 0.0 })
        .collect();
    for (name, inputs, outputs) in [
        ("mono → binaural", InputLayout::Mono, OutputLayout::Receiver),
        ("mono → mono", InputLayout::Mono, OutputLayout::Mono),
        (
            "mono → ambisonics",
            InputLayout::Mono,
            OutputLayout::Ambisonics,
        ),
    ] {
        let (out, info) = render_offline_layout(&scene, fs, inputs, outputs, &[&dry], true)?;
        let peak = out.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
        println!(
            "{name:<18} {} channel(s), {:.2} s (the church rings for {:.2} s), peak {:.2}",
            out.len(),
            out[0].len() as f64 / fs,
            info.ir_seconds,
            peak
        );
    }
    Ok(())
}
