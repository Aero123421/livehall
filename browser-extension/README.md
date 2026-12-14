# livehall browser extension

[日本語](README.ja.md)

Plays the sound of a browser tab through a simulated live venue and its PA system: a video, a stream or a music player sounds as it would from a seat in a club, a hall, an arena or a dome. The simulation is the [livehall](../README.md) engine itself, compiled to WebAssembly; nothing is sent anywhere.

For Chrome and Edge (Manifest V3, Chrome 116 or newer).

## Get it

Only this folder is needed:

```bash
git clone --depth 1 --filter=blob:none --sparse https://github.com/Aero123421/livehall.git
cd livehall
git sparse-checkout set browser-extension
```

The clone is about 3 MB: the folder and the few files at the top of the repository. (With the whole repository already cloned, the folder is `browser-extension/`. To update later: `git pull`, then press the reload button of the extension in `chrome://extensions`.)

## Load it

1. Open `chrome://extensions` (Edge: `edge://extensions`).
2. Switch on **Developer mode**.
3. **Load unpacked** → select the folder `livehall/browser-extension`.
4. Pin the livehall button to the toolbar.

Nothing has to be built: the folder contains the WebAssembly module (`engine/livehall.wasm`).

## Use it

Open the tab that plays the sound, click the livehall button and press **Turn on for this tab**. The original sound plays during the first calculation. When switching venues, the previous venue keeps playing until the new one fades in. The toolbar button shows **ON** while a tab is processed. One tab at a time; switching another tab on moves it there. `Alt+Shift+L` switches the tab in front on and off without opening the popup.

| Control | What it does |
|---|---|
| Venue | The 18 venues of livehall, from a jazz club to a stadium |
| Seat | Front row, mixing desk (FOH), middle, back, side, stands |
| PA system | The venue's own rig, or one of 18 others fitted to the venue |
| Listening on | Headphones (binaural) or speakers (stereo), and four microphone set-ups |
| Subwoofers | The level of the subs relative to the tops: −9 … +9 dB relative to the rig's tuning (+7 dB normally, +9 dB for the cinema's own rig, +5 dB for `column` and `distributed`) |
| Volume | −24 … +12 dB after the venue |
| Match the loudness of the original | Off: the venue at its own level, which is a few dB below the original. On: as loud as the original for a programme with a pink spectrum |
| Compare: original sound | Plays the unprocessed sound, to compare |
| More | Audience (full, half, empty), head turned (−90° … +90°), simulation quality, reset |

For the **large-screen cinema**, choose the venue’s own rig to hear the stereo tab audio through left, centre and right screen speakers and eight subwoofers.

Under **Now** the popup shows:

- **Delay**: what the extension adds between the tab and the output, in milliseconds. It is the sum of what the browser reports for the capture, the audio buffer and the output device, plus the limiter's look-ahead (64 samples, 1.3 ms) and the 4 ms or so of the venue's response before the direct sound. The browser does not report everything, so the real delay can be somewhat larger; the picture of a video is not delayed to match.
- **Limiter**: how far the limiter is turning the sound down right now. Output is kept below −1 dBFS.
- **Output peak**, the **level of the venue**, the **length of the response**, and the time the sound takes from the PA to the seat (shown for interest; it is not added to the playback).

## How it works

```
tab audio ──► ┬─ original ─────────────────────────────┐
(tabCapture)  └─ convolution with 4 impulse responses ─┴─► limiter ─► output
                         ▲
        engine/livehall.wasm (in a worker): venue, seat, rig → impulse responses
```

- The background script saves and forwards settings even if you close the popup immediately. Only the latest selection takes effect. You can adjust volume through a transition. If the worker fails, the next calculation starts a new one.
- `engine/livehall.wasm` is `crates/livehall-wasm`: the acoustics crate behind a JSON request interface. A change of venue, seat, rig, listening mode, sub level, audience or head direction is a new simulation (1 to 3 seconds on the machines it was tried on); the last six results are kept, so going back is immediate.
- The convolution is the browser's own `ConvolverNode` with the four responses left→left, left→right, right→left, right→right. It adds no delay.
- The limiter (`engine/limiter-core.js`) is a look-ahead peak limiter on the audio thread.
- `engine/catalog.json` is the list of venues and rigs the popup shows, written by the engine (`cargo run --release -p livehall-wasm --example catalog`).

Permissions: `tabCapture` and `activeTab` (the sound of the tab you switch on), `offscreen` (the page that plays the audio), `storage` (your settings). No host permissions, no network requests.

## What has been tested, and what has not

Tested automatically (`.github/workflows/extension.yml`, whenever the engine or the extension changes):

- The WebAssembly module gives the same impulse responses as the native command-line tool: four venue, seat and rig combinations, equal to better than −100 dB relative to the peak (`test/engine.test.mjs`). In the engine, the code path without threads that the module uses gives byte-identical responses to the threaded one.
- In Chrome, the audio path rendered offline is the input convolved with the engine's responses, delayed by the limiter's 64 samples and nothing else (error below −130 dB); loud noise stays under the ceiling; "compare" passes the input unchanged (`test/browser/run.py`).
- In Chrome with the extension loaded: a tab playing a tone is captured, its sound arrives, a venue is computed and replaced by another, an impossible request is reported while the last venue keeps playing, switching off and closing the tab put everything away, and the popup's button switches on and off.
- When the popup closes immediately after a selection, reopening it shows the same venue that plays on the captured tab. The sub level follows the selected rig.
- The offline Chrome tests check that increasing volume during a crossfade causes no dip, a delayed result cannot override the latest choice, and selecting another venue recovers from a failed worker download. `test/audio.test.mjs` also covers changes made while tab capture starts.
- The limiter: no output sample above the ceiling for any input, no jump in gain (`test/limiter.test.mjs`).

Not tested:

- **Nobody has listened to it.** Everything above is measured, on a machine without a sound card.
- A click on the real toolbar button and the keyboard shortcut (the tests start the capture through a Chrome test switch instead), Edge, and real output devices, including Bluetooth, where the delay is larger.
- Pages with protected (DRM) video.
- Firefox and Safari are not supported: they lack the `tabCapture` and `offscreen` APIs this extension is built on.

Known limits:

- The sound is delayed against the picture by the **Delay** shown (about 50 ms in the test environment, whose output device is not a real one).
- The default level is the venue's own. With a loud master it still exceeds the ceiling at times and the limiter works: for the loud test track of livehall (`demo-signal --loud`, peaks at −0.3 dBFS), 0.3 to 1.5 % of the samples are over the ceiling before the limiter at the mixing desk of the club, hall and arena, and 4 to 24 % in the front row. With "match the loudness" on it is 7 to 15 % at the mixing desk. Turn **Volume** down if the limiter is busy.

## Develop

```bash
# from the repository root
node --test "browser-extension/test/*.test.mjs"          # module, settings, limiter
LIVEHALL_CLI=target/release/livehall node --test "browser-extension/test/*.test.mjs"   # … and against the native build
pip install playwright && python3 -m playwright install chromium
python3 browser-extension/test/browser/run.py --offline-only  # audio, worker recovery and popup with simulated extension APIs
python3 browser-extension/test/browser/run.py           # in Chromium, with the extension loaded
```

`engine/livehall.wasm` is built by the workflow from `crates/livehall-wasm` (`cargo build --release --target wasm32-unknown-unknown -p livehall-wasm`); when the engine changes, the workflow commits the new module to the branch. `engine/catalog.json` is checked by `cargo test -p livehall-wasm` and rewritten with `LIVEHALL_WRITE_CATALOG=1 cargo test -p livehall-wasm`.

MIT, like the rest of livehall.
