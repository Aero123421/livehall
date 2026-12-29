<div align="center">

# livehall

**Physics-based live-venue PA acoustic simulator and zero-latency real-time convolution engine in Rust.**

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.77%2B-orange.svg?logo=rust)](Cargo.toml)
[![CI](https://github.com/Aero123421/livehall/actions/workflows/ci.yml/badge.svg)](https://github.com/Aero123421/livehall/actions/workflows/ci.yml)

**English** | [日本語](README.ja.md)

</div>

---

## What is livehall?

**livehall** simulates how a concert PA system sounds inside a venue modelled from its geometry and surface materials—from an intimate 80-seat jazz club to a 60,000-capacity stadium—and renders audio through it in real time or offline.

Instead of tuning generic reverb knobs, you place line arrays, subwoofers, front fills, and delay towers inside a 3D venue with per-surface acoustic materials and audience occupancy. `livehall` computes the full acoustic impulse response on a background worker thread and streams it to an **allocation-free, lock-free** audio processor whose convolution adds **no latency**.

### Key Highlights

- **Hybrid Physical Acoustics (`f64`, `#![forbid(unsafe_code)]`)**
  - **Direct & Early Reflections**: Exact image-source method (Allen & Berkley lattice for shoebox rooms; Borish's general convex-polyhedron algorithm for sloped stands and pitched roofs) with per-reflection material absorption and ISO 9613-1 air absorption.
  - **Low-Frequency Wave Modes**: Analytical modal summation (Morse & Bolt) for small closed rooms below the Schroeder transition, seamlessly bridged with geometric acoustics.
  - **Late Reverberation**: Importance-sampled diffuse-rain ray tracing with population control, synthesized as deterministic STFT noise matching the receiver's diffuse-field coherence.
- **Realistic Concert PA Modeling**
  - **12 cabinet models** (line-array elements, constant-curvature elements, point sources, a fill speaker and a column element; subwoofers are modelled separately, as arrays of monopole sources) and **18 built-in PA rigs** (touring line arrays, frontal 3–9 hangs, 270° hangs, cardioid/endfire/arc-delayed sub arrays, front fills, delay towers, distributed columns).
  - Automatic splay calculation along venue audience cross-sections, time/phase alignment, optional array processing, and FOH-calibrated EQ & sub levels.
- **18 Built-in Venues + Custom JSON Packs**
  - From `jazz-club`, `livehouse`, and `club` to `cinema`, `concert-hall`, `church`, `warehouse`, `arena`, `dome`, `stadium`, and `outdoor`, with adjustable `--occupancy` (`0.0` empty to `1.0` full).
- **Zero-Latency Convolution, Real-Time Safe**
  - Non-uniform partitioned convolution (direct FIR + UPOLS) running at about **1–3% of one CPU core** on a 2-vCPU cloud VM (48 kHz, 128-sample blocks), with click-free IR crossfading as you walk through the venue or turn your head.
  - The convolution itself adds no latency. The output limiter, which is on by default, adds its look-ahead (64 samples, 1.3 ms at 48 kHz; this is what `latency_samples()` reports). `EngineConfig::new(fs).without_limiter()` gives zero latency.
- **Flexible I/O & Language Bindings**
  - **Inputs**: `mono`, `stereo`, `stereo+sub` (3ch).
  - **Outputs**: `binaural` (rigid-sphere head + structural pinna model, diffuse-field equalized), virtual stereo microphones (`ortf`, `xy`, `ab`, `blumlein`, `omni`), `mono`, and **first-order Ambisonics** (4ch).
  - Available as a **Rust library**, **CLI tool**, and **C99 ABI** (`liblivehall_c`, with C and Python `ctypes` examples).

---

## Visual Overview

<table>
  <tr>
    <td align="center"><b>Direct-Sound Coverage — Arena (4 kHz)</b></td>
    <td align="center"><b>Direct-Sound Coverage — Dome (1 kHz, blue = delay towers)</b></td>
  </tr>
  <tr>
    <td><img src="demo/maps/arena_4000Hz.png" alt="Arena 4 kHz coverage map" width="100%"/></td>
    <td><img src="demo/maps/dome_1000Hz.png" alt="Dome 1 kHz coverage map" width="100%"/></td>
  </tr>
  <tr>
    <td align="center"><b>Club Low-End: Modal Wave Solution vs. Geometric Acoustics</b></td>
    <td align="center"><b>Energy Decay Curves across Venues (500 Hz)</b></td>
  </tr>
  <tr>
    <td><img src="demo/plots/club_bass.png" alt="Club modal vs geometric bass" width="100%"/></td>
    <td><img src="demo/plots/decay_500Hz.png" alt="Venue decay curves at 500 Hz" width="100%"/></td>
  </tr>
</table>

---

## Installation & Quick Start

> The `cinema` preset requires **v0.6.1 or later**. The new WAV layouts and `--split` option require **v0.6.0 or later**. The installers default to the latest published release. On macOS and Linux, `install.sh` verifies the checksum and runs the downloaded CLI with `--help` before replacing an existing installation.

### One-Line CLI Install (macOS / Linux / Windows)

No Rust toolchain required — downloads the pre-built binary from [GitHub Releases](https://github.com/Aero123421/livehall/releases) and verifies its SHA-256 checksum:

**macOS / Linux:**
```bash
curl -fsSL https://raw.githubusercontent.com/Aero123421/livehall/main/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/Aero123421/livehall/main/install.ps1 | iex
```

*(Optional env vars: `LIVEHALL_VERSION=v0.6.1`, `LIVEHALL_INSTALL_DIR=/path/to/bin`)*

### Pre-built Binaries (CLI & C/C++ Library)

Manual downloads for all platforms are also on [GitHub Releases](https://github.com/Aero123421/livehall/releases):

- **CLI (`livehall`)**: macOS (Apple Silicon / Intel), Linux (x86_64 / ARM64), Windows (x86_64)
- **C / C++ Library (`liblivehall_c`)**: shared & static libraries + `include/livehall.h` for macOS, Linux, and Windows

The Linux binaries need **glibc 2.28 or newer** (RHEL / AlmaLinux 8, Debian 10, Ubuntu 20.04 and later). Since v0.5.1 they are built inside the `manylinux_2_28` image, and a release is published only after its archives have started and rendered on a plain AlmaLinux 8. The x86_64 Linux binary of v0.5.0 asks for glibc 2.43 and does not start on, for example, Debian 13 or Ubuntu 24.04 ([issue #1](https://github.com/Aero123421/livehall/issues/1)): use v0.5.1 or later. On older systems, or with musl libc, build from source.

### From Source (Rust 1.77+)

```bash
# Install CLI directly with Cargo
cargo install --git https://github.com/Aero123421/livehall livehall-cli

# Or clone and build locally
git clone https://github.com/Aero123421/livehall.git
cd livehall
cargo build --release
```

Or add as a Rust library dependency in `Cargo.toml`:

```toml
[dependencies]
livehall = { git = "https://github.com/Aero123421/livehall", tag = "v0.6.1" }
```

### CLI Quick Start

Run the CLI (`livehall` or `./target/release/livehall`):

```bash
B=./target/release/livehall

# Generate a synthetic test track (--loud for commercial-loudness levels)
$B demo-signal dry.wav

# Render audio inside a venue at a specific seat
$B render dry.wav out.wav --preset arena --seat stands

# Large-screen cinema with three screen speakers and eight subs
$B render dry.wav cinema.wav --preset cinema --seat middle

# Render your own track; use --limit-top to split headroom between gain & limiter
$B render song.wav out.wav --preset arena --seat front --limit-top 3

# Compare an empty venue vs. a full crowd (--occupancy 0.0 to 1.0)
$B render dry.wav out.wav --preset warehouse --occupancy 0

# Less or more bass from the PA: the club's subs are tuned 7 dB above the tops (--sub-db 4 is the level of v0.5.0)
$B render dry.wav out.wav --preset club --sub-db 4

# Walk smoothly from the front row to the back of a dome
$B walk dry.wav walk.wav --preset dome --from front --to back

# Measure ISO 3382 room acoustic metrics (T20, T30, EDT, C80, D50, Ts)
$B analyze --preset hall

# Plot a direct-sound coverage map (SVG)
$B map --preset dome --band 4000 --out map.svg

# Export a 4-channel 2x2 impulse response
$B ir ir.wav --preset club

# Run the built-in physics & DSP verification suite and benchmark
$B validate
$B bench --preset arena
```

Explore built-in venues, materials, PA rigs, and custom JSON packs:

```bash
$B presets ; $B materials
$B rigs ; $B cabinets
$B render dry.wav out.wav --preset arena --rig arena-270
$B render mono.wav amb.wav --preset church --in mono --out ambisonics
$B scene --preset arena > my_scene.json
```

Run `livehall help` for the complete list of flags (`--pos`, `--yaw`, `--mode`, `--quality`, `--mix`, `--sub-db`, `--temp`, `--humidity`, `--processing`, `--no-towers`, etc.).

### WAV layouts and separate IR paths

`render` and `walk` accept ordinary mono and stereo WAV files. Downmix surround material first. Use `render --in stereo+sub` only for three channels carrying left, right and a separate sub send. This explicitly routes channel three to the subs even on a 3.0 file marked with a centre channel. Conflicting channel masks prompt a warning. A walk preserves `--yaw` throughout. Reduce `--steps` if the file is too short to finish each transition.

```bash
$B render sends.wav mix.wav --in stereo+sub
$B render dry.wav stage.wav --out ambisonics --bits 32 --split
$B ir room.wav --preset club --split
```

AmbiX uses ACN order (W, Y, Z, X) and SN3D normalization. An IR matrix lists all outputs for each input in turn. Both formats use a zero speaker mask and put the channel order in a WAV INFO comment. Some readers still infer 3.1 or 5.1 from the channel count. Use `--split` with those readers to produce named mono files such as `stage-X.wav` and `room-left-to-right.wav` in place of the combined WAV.

**Separating direct sound, early reflections and late reverb** with `--mix D,R,L` has a limit in small rooms. Modal bass uses the mean of the three dB values, so those components cannot be separated independently at low frequencies. To sum stems back together, use `--geometric-bass` for every stem and the reference IR. Allow for any residual gain from finite mute levels.

```bash
$B ir direct.wav --preset club --mix 0,-60,-60 --geometric-bass
$B ir reflections.wav --preset club --mix -60,0,0 --geometric-bass
$B ir reference.wav --preset club --mix 0,0,0 --geometric-bass
```

Here each component appears at unity in one file and at −60 dB in the other. Divide the sample-by-sample sum of `direct.wav` and `reflections.wav` by 1.001 to compare it with `reference.wav`.

---

## Listen to the Demos

Pre-rendered headphone demos are included in [`demo/audio/`](demo/audio/) (generated from the synthetic test track `00_dry.wav`). You can regenerate all 37 demos at any time with `sh demo/make_demo.sh`.

| File | Description |
|---|---|
| `01_club_foh.wav` / `02_club_foh_geometric_bass.wav` | Club FOH: modal wave bass (< 70 Hz) vs. geometric-only bass |
| `03_hall_foh.wav` / `04_arena_foh.wav` / `06_dome_foh.wav` / `09_outdoor_foh.wav` | FOH perspective across major venue types |
| `07_dome_rear_floor_with_delay_towers.wav` / `08_…without_delay_towers.wav` | Dome rear floor (`x=18 m, y=128 m`) with vs. without delay towers (+2–6 dB level, +0.6–2.3 dB C80) |
| `10_arena_walk_front_to_back.wav` | Real-time walk from the front row to the back of the arena |
| `11_hall_foh_speakers_ortf.wav` | Hall FOH captured with a virtual ORTF stereo microphone pair (for speaker playback) |
| `12_club_front_head_turned_left.wav` | Club front row with listener head turned 60° left |
| `17_hall_back_point_source_rig.wav` / `18_hall_back_touring_rig.wav` | Hall back row: point-source PA vs. touring line array |
| `19_arena_beside_stage_own_rig.wav` / `20_arena_beside_stage_arena_270_rig.wav` | Arena side stands: standard rig vs. 270° out-fill hangs |
| `27_warehouse_foh.wav` / `32_warehouse_foh_empty.wav` | Full warehouse vs. empty (`--occupancy 0`; mid-band T30 jumps from 1.75 s to 6.06 s) |
| `15_church_foh.wav` / `35_church_foh_distributed_rig.wav` | Church standard PA vs. distributed column array |
| [`14_theater_foh.wav`](demo/audio/14_theater_foh.wav) / [`37_cinema_foh.wav`](demo/audio/37_cinema_foh.wav) | The same track in a proscenium theatre and a large-screen cinema |

---

## Browser Extension (Chrome / Edge)

`browser-extension/` is a ready-to-load extension that plays the sound of a browser tab (a video, a stream, a music player) through a venue: pick one of the 18 venues, a seat, one of 18 PA systems and headphones or speakers, and read the added delay in milliseconds. The simulation is the engine itself, compiled to WebAssembly.

```bash
# Get only the extension folder
git clone --depth 1 --filter=blob:none --sparse https://github.com/Aero123421/livehall.git
cd livehall
git sparse-checkout set browser-extension
```

Then open `chrome://extensions`, switch on **Developer mode**, choose **Load unpacked** and select `livehall/browser-extension`. Details, what has been tested and what has not: [`browser-extension/README.md`](browser-extension/README.md).

---

## Library Usage

### Rust

```rust
use livehall::{create, presets, EngineConfig, Vec3};

let scene = presets::preset("arena").unwrap();
let (controller, mut processor) = create(scene, EngineConfig::new(48_000.0))?;

// Audio thread: arbitrary block sizes, zero allocations, zero locks
processor.process(&in_l, &in_r, &mut out_l, &mut out_r);

// Any control thread: walk, turn, or modify the venue (recomputed & crossfaded asynchronously)
controller.set_listener(Vec3::new(3.0, 70.0, 1.6), 30.0)?;
controller.update(|s| s.mix.late_db = -3.0)?;
controller.update(|s| s.venue.occupancy = 0.0)?;
controller.set_master_gain_db(-3.0); // Real-time safe, smoothed from the next block
```

For multi-channel layouts, plugin parameters, and state serialization:

```rust
use livehall::{create, EngineConfig, InputLayout, OutputLayout, ParamId, VenueLibrary};

let scene = VenueLibrary::builtin().scene("church").unwrap();
let cfg = EngineConfig::new(48_000.0)
    .with_layout(InputLayout::StereoSub, OutputLayout::Ambisonics);
let (controller, mut processor) = create(scene, cfg)?;

processor.process_multi(&[&l, &r, &sub], &mut [&mut w, &mut y, &mut z, &mut x]);

controller.set_param(ParamId::ListenerY, 0.8)?;
controller.set_param(ParamId::Bypass, 1.0)?;
let state = controller.state_json();
let (latency, tail) = (controller.latency_samples(), controller.tail_samples());
```

For offline rendering, use `livehall::render_offline(&scene, fs, &l, &r, true)`. See [`docs/PLUGIN.md`](docs/PLUGIN.md) and `cargo run --release --example plugin_skeleton` for DAW/plugin integration guidance.

### C / C++ (and Python)

Build the C ABI library with `cargo build --release -p livehall-ffi` (produces `liblivehall_c.{so,dylib,a}` with [`crates/livehall-ffi/include/livehall.h`](crates/livehall-ffi/include/livehall.h)):

```c
#include "livehall.h"

lh_engine *e = lh_create(48000.0, "dome", err, sizeof err);
lh_process(e, in_l, in_r, out_l, out_r, frames); /* audio thread */
lh_set_seat(e, "stands");                        /* control thread */
lh_destroy(e);
```

Working examples are provided in [`examples/c/`](examples/c/) (`walk.c`, `multichannel.c`, `rigs.c`) and [`examples/python/livehall_ctypes.py`](examples/python/livehall_ctypes.py).

---

## Architecture

```text
Control Thread (Controller)      Physics Worker Thread                      Audio Thread (Processor)
───────────────────────────      ───────────────────────────────────        ──────────────────────────────
set_scene / set_listener  ──▶  1. Rig & Venue Stage (on venue/rig change)   process() / lh_process()
(validates immediately)           • Array splay along audience profile      • Zero-latency non-uniform
                                  • In-venue EQ, sub phase & level cal        partitioned convolution
                                  • Delay-tower timing & levels             • Warmup + click-free IR
                                  • Power balloons, room modes                crossfade
                               2. Geometry Stage (on listener move)         • Lookahead limiter
                                  • Per-element image-source method         • Zero allocations, zero locks
                                  • Population-controlled ray tracing
                                  • Low-end modal transfer function
                               3. Synthesis Stage (on head yaw / mix)
                                  • Band-limited fractional-delay early IR
                                  • STFT diffuse-coherence late reverb
                               ──▶ Lock-free mailbox hands off new IR ──▶
```

### Workspace Crates

| Crate | Purpose |
|---|---|
| `livehall-acoustics` | Physical acoustic models, PA rig designer, and IR synthesis (`f64`, no `unsafe`) |
| `livehall-render` | Zero-latency partitioned convolution (up to 4×4), IR crossfader, multi-channel lookahead limiter, lock-free mailbox (`f32`) |
| `livehall` | High-level real-time engine (`Controller` + `Processor`), parameter system, and JSON state persistence |
| `livehall-ffi` | C99 ABI (`include/livehall.h`) for C, C++, Python, and other host languages |
| `livehall-cli` | `livehall` command-line interface |
| `livehall-wasm` | The simulation as a WebAssembly module with a JSON request interface (runs the browser extension) |

---

## Built-in Venues

Simulated at FOH with an omnidirectional mic, uncorrelated stereo and Standard quality. Values are the mean of `analyze --seat foh` with seeds 1–5 and occupancy 0 or 1.

| Venue | Capacity / Geometry | Volume | T30 (500 Hz–1 kHz) Empty → Full | T30 (125 Hz, Full) | C80 (1 kHz, Full) |
|---|---|---:|---:|---:|---:|
| `jazz-club` | ~80 seated · 9×15×3.2 m | 432 m³ | 0.39 → 0.36 s | 0.61 s | 19.4 dB |
| `livehouse` | ~150 · 8×14×3.6 m | 403 m³ | 0.46 → 0.36 s | 0.46 s | 21.3 dB |
| `club` | ~350 · 14×22×6 m | 1,848 m³ | 0.74 → 0.57 s | 0.80 s | 18.5 dB |
| `cinema` | ~500 · 26×36×13 m, large screen, raked rear | 11,596 m³ | 0.66 → 0.65 s | 1.01 s | 11.0 dB |
| `theater` | ~1,200 · 26×36×16 m, raked rear | 14,430 m³ | 1.40 → 1.31 s | 1.96 s | 7.7 dB |
| `hall` | ~2,000 · 30×42×13 m | 16,380 m³ | 1.42 → 1.10 s | 1.59 s | 14.7 dB |
| `concert-hall` | ~1,700 · 22×46×18 m | 18,216 m³ | 2.18 → 2.01 s | 2.27 s | 9.0 dB |
| `church` | ~400 · 16×44×18 m, timber gable roof | 10,560 m³ | 6.87 → 2.86 s | 3.93 s | −0.5 dB |
| `gym` | ~1,000 · 30×42×12 m | 15,120 m³ | 1.77 → 1.32 s | 2.30 s | 10.8 dB |
| `warehouse` | ~2,000 · 24×60×9 m | 12,960 m³ | 6.06 → 1.75 s | 2.42 s | 10.0 dB |
| `tent` | ~8,000 · 50×80 m, 14 m ridge | 42,000 m³ | 2.00 → 1.72 s | 1.76 s | 10.7 dB |
| `octagon` | ~12,000 · 80 m span, 3 stands + pyramid roof | 110,098 m³ | 2.04 → 1.41 s | 2.66 s | 11.3 dB |
| `arena` | ~15,000 · 70×100×28 m, 3 stands + 2-plane roof | 159,250 m³ | 2.34 → 1.64 s | 2.89 s | 14.6 dB |
| `expo` | ~12,000 · 70×130×18 m | 163,800 m³ | 4.00 → 2.89 s | 4.40 s | 5.3 dB |
| `dome` | ~45,000 · 180×180×40 m, 3 stands + 4-plane roof | 910,800 m³ | 3.84 → 3.69 s | 4.35 s | 9.0 dB |
| `amphitheatre` | ~3,000 · timber stage shell, benches on a flat floor + concrete rake | Open | 0.94 → 0.88 s* | 0.88 s | 15.9 dB |
| `stadium` | ~60,000 · 150×200 m, 3 stands | Open | 2.45 → 2.57 s* | 2.22 s | 15.0 dB |
| `outdoor` | Roofed stage + open lawn | Open | 0.82 → 0.82 s* | 1.10 s | 22.3 dB |

*\*For open-air venues, T30 reflects weak distant-surface decay rather than diffuse reverberation (1 kHz EDT: 0.04 s outdoor, 0.07 s amphitheatre, 0.13 s stadium).*

---

## Performance & Verification

Measured on a 2-vCPU cloud VM at **48 kHz, 128-sample blocks** (2.667 ms budget per block):

| Venue | IR Length | New Venue (incl. FOH cal) | Listener Move | Head Turn | Audio CPU (1 core) | Block Time (p50 / p99 / p99.9) |
|---|---:|---:|---:|---:|---:|---:|
| `club` | 1.1 s | 1.22 s | 0.16 s | 0.07 s | 1.28% | 0.022 / 0.157 / 0.240 ms |
| `hall` | 2.1 s | 0.79 s | 0.18 s | 0.08 s | 1.55% | 0.024 / 0.176 / 0.274 ms |
| `arena` | 3.6 s | 1.09 s | 0.24 s | 0.12 s | 1.74% | 0.025 / 0.170 / 0.248 ms |
| `dome` | 6.8 s | 1.44 s | 0.32 s | 0.16 s | 2.29% | 0.064 / 0.186 / 0.264 ms |
| `outdoor` | 1.6 s | 0.99 s | 0.14 s | 0.10 s | 1.57% | 0.030 / 0.188 / 0.249 ms |

Each value is the smaller of two runs. The VM is shared with other workloads, so the same measurement moves by tens of percent from one session to the next: the audio CPU of these venues has read between 1.3% and 2.5% of one core. Physics recomputation runs asynchronously on a worker thread and never stalls audio callbacks.

`livehall validate` runs **46 analytical & physical checks** (ISO 9613-2 air absorption, line-array −3.10 dB/doubling cylindrical decay, cardioid & endfire sub rejection, modal vs. image-source agreement, diffuse-field binaural EQ, partitioned vs. direct convolution, lookahead limiter accuracy), complemented by **workspace tests** (`cargo test --workspace`) including zero-allocation audio-thread assertions.

---

## Limitations

- **Convex polyhedra only**: Under-balcony shadows, pillars, and concave curved domes are not modeled (every seat has line-of-sight to every source).
- **Parametric directivity**: Speaker models are analytical class representatives rather than manufacturer GLL/CLF measurements; array processing adjusts per-circuit level and EQ rather than per-box FIR beam steering.
- **No DAW plugin binary**: `livehall` provides the real-time engine API, C ABI, and a plugin skeleton—not a compiled VST3/AU/CLAP binary. The engine has not been run inside a real DAW or with a real audio device; CI builds and tests it on Linux, macOS and Windows.
- **Diffuse late reverb**: Early reflections are fully directional, while late reverberation is synthesized as a diffuse field (no directional flutter echoes). Stage monitors, audience noise, and speaker nonlinearity/distortion are not modeled.
- **Modal bass scope**: Analytical modal summation applies to closed shoebox rooms (e.g., `club`, `livehouse`, `jazz-club`); venues with sloped stands use geometric acoustics.
- **Memory & offline rendering**: Real-time instances use ~55–240 MB at 48 kHz depending on `max_ir_seconds`; `livehall render` loads the full input audio into memory.
- **Generic venues, not measured buildings**: Material values are generic or come from published absorption tables (the 16 materials added in v0.5); no venue reproduces a specific real building. For v0.5, the empty-room reverberation of `club`, `livehouse`, `hall` and `arena` was compared with published surveys of real venues, to see where in the measured range it falls ([`docs/VENUES.md`](docs/VENUES.md)).
- **Checked by measurement, not by listening tests**: The validation suite compares against analytical solutions, standards and a second solution method. The rendering of real music was evaluated with measurements (level, spectral balance, bass decay, limiter action). The one listening comparison so far is the author's own; it set the default subwoofer level of v0.5.1. v0.5.0 and v0.5.1 were not independently reviewed before release (v0.3.0–v0.4.2 were).

---

## Documentation

Detailed technical documentation (currently in Japanese):

- [`docs/PHYSICS.md`](docs/PHYSICS.md) — Acoustic equations, image-source/ray-tracing/modal models, and DSP details
- [`docs/VENUES.md`](docs/VENUES.md) — Venue catalog, surface materials, and custom venue pack specification
- [`docs/RIGS.md`](docs/RIGS.md) — PA rig presets, cabinet catalog, and custom rig pack specification
- [`docs/PLUGIN.md`](docs/PLUGIN.md) — Integrating `livehall` into a DAW audio plugin
- [`docs/MUSIC.md`](docs/MUSIC.md) — Loudness, limiter design, and commercial-music measurement methodology
- [`CHANGELOG.md`](CHANGELOG.md) — Version history and release notes

---

## License

Licensed under the [MIT License](LICENSE).

Dependencies: `rustfft` / `realfft` (MIT/Apache-2.0), `hound` (Apache-2.0), `serde` / `serde_json` (MIT/Apache-2.0).
