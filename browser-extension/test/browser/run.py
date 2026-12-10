#!/usr/bin/env python3
"""The extension in a real Chrome.

1. The audio path (audio.js), rendered offline: what comes out is the input
   convolved with the engine's impulse responses, delayed by the limiter's
   look-ahead and by nothing else; loud input stays under the ceiling;
   "compare" plays the input unchanged.
2. The extension itself, loaded unpacked: a tab that plays a tone is
   captured, the venue is computed and switched, the popup switches a tab on
   and off, and everything is put away when the tab closes.

    pip install playwright        (no browser download needed)
    python3 browser-extension/test/browser/run.py

Uses the Chrome at $CHROME, else google-chrome / chromium on the PATH.
Capturing a tab normally needs a click on the extension; the test starts
Chrome with --allowlisted-extension-id so that it can ask without one.
"""
import http.server
import os
import shutil
import sys
import tempfile
import threading
import time
from functools import partial
from pathlib import Path

from playwright.sync_api import sync_playwright

EXT = Path(__file__).resolve().parents[2]
CHROME = os.environ.get("CHROME") or next(
    (p for p in map(shutil.which, ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"]) if p),
    None,
)
CEILING = 10 ** (-1 / 20)
failures = []


def check(ok, what):
    print(("ok    " if ok else "FAIL  ") + what, flush=True)
    if not ok:
        failures.append(what)


def serve():
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass

    handler = partial(Quiet, directory=str(EXT))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def offline(p, base):
    browser = p.chromium.launch(executable_path=CHROME, args=["--no-sandbox"])
    page = browser.new_page()
    page.on("pageerror", lambda e: print("page error:", e))
    page.goto(f"{base}/test/browser/offline.html")
    page.wait_for_function("window.ready === true")
    run = lambda settings, kind: page.evaluate("([s, k]) => window.run(s, k)", [settings, kind])

    for settings, kind in [
        ({"venue": "club"}, "impulse-left"),
        ({"venue": "club"}, "impulse-right"),
        ({"venue": "hall", "seat": "back", "mode": "stereo", "matchLevel": True, "trimDb": -3}, "impulse-left"),
    ]:
        r = run(settings, kind)
        name = f"{settings['venue']} {kind}"
        check(r["delay"] == r["lookahead"], f"{name}: delayed by the look-ahead only ({r['delay']} samples)")
        check(r["errorDb"] < -100, f"{name}: the engine's responses at the set level ({r['errorDb']:.0f} dB error)")
        check(r["before"] == 0, f"{name}: silence before the first arrival")
    r = run({"venue": "arena", "seat": "front", "matchLevel": True, "trimDb": 12}, "loud-noise")
    check(r["peak"] <= CEILING * (1 + 1e-6), f"loud noise stays under the ceiling (peak {r['peak']:.5f})")
    check(r["peak"] > 0.5 * CEILING, "… and is not simply turned down")
    r = run({"venue": "club"}, "compare")
    check(r["worst"] < 1e-7, f"compare plays the input unchanged (differs by {r['worst']:.1e})")
    browser.close()


def extension(p, base):
    profile = tempfile.mkdtemp(prefix="livehall-ext-")
    launch = lambda extra: p.chromium.launch_persistent_context(
        profile,
        executable_path=CHROME,
        headless=False,
        args=[
            "--headless=new",
            "--no-sandbox",
            f"--disable-extensions-except={EXT}",
            f"--load-extension={EXT}",
            "--autoplay-policy=no-user-gesture-required",
            *extra,
        ],
    )
    # The id of an unpacked extension follows from its path: read it, then
    # start again with that id allowed to capture without a click.
    ctx = launch([])
    worker = ctx.service_workers[0] if ctx.service_workers else ctx.wait_for_event("serviceworker")
    ext_id = worker.url.split("/")[2]
    ctx.close()
    ctx = launch([f"--allowlisted-extension-id={ext_id}"])
    worker = ctx.service_workers[0] if ctx.service_workers else ctx.wait_for_event("serviceworker")
    sw = lambda js, arg=None: worker.evaluate(js, arg)
    offscreen = lambda: sw("async () => (await chrome.runtime.getContexts({contextTypes: ['OFFSCREEN_DOCUMENT']})).length")
    badge = lambda: sw("async () => await chrome.action.getBadgeText({})")

    tone = ctx.new_page()
    tone.goto(f"{base}/test/browser/tone.html")
    tone.wait_for_function("window.toneState() === 'running'")
    tab = sw("async () => (await chrome.tabs.query({active: true}))[0].id")
    stream = sw("async (id) => await chrome.tabCapture.getMediaStreamId({targetTabId: id})", tab)

    panel = ctx.new_page()
    panel.goto(f"chrome-extension://{ext_id}/popup.html")
    send = lambda message: panel.evaluate("async (m) => await chrome.runtime.sendMessage(m)", message)
    status = lambda: send({"target": "background", "type": "status"})

    def wait(condition, seconds=90):
        end = time.time() + seconds
        while time.time() < end:
            s = status()
            if condition(s):
                return s
            time.sleep(0.25)
        return status()

    s = send({"target": "background", "type": "start", "tabId": tab, "streamId": stream, "settings": {"venue": "club"}})
    check(s.get("running") and not s.get("error"), f"the tab is captured and the audio runs ({s.get('error')})")
    check(s.get("sampleRate") == 48000, "at 48 kHz")
    s = wait(lambda s: s.get("venue") and not s.get("computing"))
    check(bool(s.get("venue")) and s["venue"]["label"] == "club @ foh", f"the venue is computed ({(s.get('computeMs') or 0) / 1000:.1f} s)")
    time.sleep(1)
    s = status()
    check(s["meter"]["peakIn"] > 0.01, f"the sound of the tab arrives (peak {s['meter']['peakIn']:.3f})")
    check(s["baseLatencyMs"] > 0 and s["lookaheadMs"] > 1, "the delays are reported")
    check(badge() == "ON", "the toolbar button shows ON")

    send({"target": "offscreen", "type": "settings", "settings": {"venue": "arena", "seat": "back", "rig": "lcr"}})
    s = wait(lambda s: (s.get("venue") or {}).get("label") == "arena + lcr @ back" and not s.get("computing"))
    check((s.get("venue") or {}).get("label") == "arena + lcr @ back", "another venue, seat and rig replace the first")
    s = send({"target": "offscreen", "type": "settings", "settings": {"venue": "moon"}})
    s = wait(lambda s: s.get("error"), 20)
    check("unknown venue" in (s.get("error") or ""), "a venue that does not exist is reported")
    check((s.get("venue") or {}).get("label") == "arena + lcr @ back", "… and the last venue keeps playing")
    s = send({"target": "offscreen", "type": "bypass", "on": True})
    check(s.get("bypass") is True, "compare switches to the original")

    s = send({"target": "background", "type": "stop"})
    check(not s.get("running") and offscreen() == 0 and badge() == "", "off: the audio page is closed, the badge cleared")

    # Closing a tab that is on puts everything away.
    stream = sw("async (id) => await chrome.tabCapture.getMediaStreamId({targetTabId: id})", tab)
    send({"target": "background", "type": "start", "tabId": tab, "streamId": stream, "settings": {"venue": "livehouse", "quality": "draft"}})
    check(offscreen() == 1, "on again")
    tone.close()
    end = time.time() + 10
    while time.time() < end and (offscreen() != 0 or badge() != ""):
        time.sleep(0.2)
    check(offscreen() == 0 and badge() == "", "closing the tab switches off")

    # The popup itself: its button switches the tab in front on and off.
    tone = ctx.new_page()
    tone.goto(f"{base}/test/browser/tone.html")
    panel.close()
    panel = ctx.new_page()
    panel.goto(f"chrome-extension://{ext_id}/popup.html")

    def until(js, seconds=30):
        # (The page's content security policy forbids wait_for_function.)
        end = time.time() + seconds
        while time.time() < end and not panel.evaluate(js):
            time.sleep(0.1)
        return panel.evaluate(js)

    until("document.querySelector('#venue').options.length > 0")
    check(panel.locator("#venue option").count() == 17, "the popup lists the 17 venues")
    check(panel.locator("#rig option").count() == 19, "… and the venue's own rig plus 18 others")
    panel.select_option("#venue", "jazz-club")
    panel.click("summary")
    panel.select_option("#quality", "draft")
    panel.click("#toggle")
    until("document.querySelector('#toggle').classList.contains('on')")
    s = wait(lambda s: s.get("venue") and not s.get("computing"))
    check((s.get("venue") or {}).get("label") == "jazz-club @ foh", "the popup's button switches on with the chosen venue")
    until("/[0-9]/.test(document.querySelector('#delay-total').textContent)")
    check("ms" in panel.inner_text("#delay-total"), f"the popup shows the delay ({panel.inner_text('#delay-total')})")
    panel.click("#toggle")
    until("!document.querySelector('#toggle').classList.contains('on')")
    check(offscreen() == 0, "… and off again")
    shots = os.environ.get("LIVEHALL_SHOTS")
    if shots:
        panel.set_viewport_size({"width": 340, "height": 1000})
        panel.screenshot(path=os.path.join(shots, "popup.png"), full_page=True)
    ctx.close()
    shutil.rmtree(profile, ignore_errors=True)


def main():
    if not CHROME:
        sys.exit("no Chrome found: set CHROME=/path/to/chrome")
    server = serve()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    with sync_playwright() as p:
        offline(p, base)
        extension(p, base)
    server.shutdown()
    if failures:
        sys.exit(f"{len(failures)} check(s) failed")
    print("all checks passed")


if __name__ == "__main__":
    main()
