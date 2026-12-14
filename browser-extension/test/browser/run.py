#!/usr/bin/env python3
"""The extension in a real Chrome.

1. The audio path (audio.js), rendered offline: what comes out is the input
   convolved with the engine's impulse responses, delayed by the limiter's
   look-ahead and by nothing else; loud input stays under the ceiling;
   "compare" plays the input unchanged.
2. The extension itself, loaded unpacked: a tab that plays a tone is
   captured, the venue is computed and switched, the popup switches a tab on
   and off, and everything is put away when the tab closes.

    pip install playwright
    python3 -m playwright install chromium
    python3 browser-extension/test/browser/run.py  # --offline-only skips tab capture

Runs in the Chromium that Playwright installs, or in the browser at $CHROME
(a Chromium or Chrome for Testing: the branded Google Chrome no longer loads
an unpacked extension from the command line). Capturing a tab normally needs
a click on the extension; the test starts the browser with
--allowlisted-extension-id so that it can ask without one.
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
CHROME = os.environ.get("CHROME") or None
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
        ({"venue": "cinema", "seat": "middle"}, "impulse-left"),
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
    minimum, final = page.evaluate("window.fadeTest()")
    check(minimum > 0.0499 and abs(final - 0.0561) < 0.0002,
          f"trim during a venue fade has no dip (min {minimum:.5f}, final {final:.5f})")
    page.route("**/engine/worker.js", lambda route: route.fulfill(status=503, body="unavailable"), times=1)
    recovery = page.evaluate("window.workerRecovery()")
    check(recovery["failed"] and recovery["recovered"], "the next venue starts a new worker after a script load error")
    check(recovery["rejected"] and recovery["cleared"], "a bad venue leaves the worker usable and a valid choice clears its error")
    check(recovery["latest"], "a late worker result cannot override a return to the playing venue")

    # Exercise the actual popup DOM and catalog without tab capture. Only
    # the Chrome extension APIs are stand-ins in this part of the test.
    panel = browser.new_page()
    panel.on("pageerror", lambda e: print("popup error:", e, flush=True))
    panel.add_init_script("""
        window.sent = [];
        window.playing = {running: true, tabId: 1, computing: true,
            baseLatencyMs: 3, lookaheadMs: 5, outputLatencyMs: 4};
        // Headless Shell can omit the chrome namespace entirely.
        window.chrome ??= {};
        Object.assign(window.chrome, {
            i18n: {getMessage: (key, args) => [key, ...(args || [])].join(' '), getUILanguage: () => 'en'},
            storage: {local: {get: async () => ({settings: {venue: 'club'}})}},
            tabs: {query: async () => [{id: 1}]},
            runtime: {
                getURL: path => new URL(path, location.href).href,
                sendMessage: async msg => {
                    if (msg.type === 'status') return window.playing;
                    window.sent.push(structuredClone(msg));
                    return {saved: true};
                },
            },
        });
    """)
    panel.goto(f"{base}/popup.html")
    panel.wait_for_function("document.querySelector('#status').textContent.includes('status_computing')")
    initial = panel.inner_text("#status")
    panel.evaluate("""window.playing.venue = {label: 'club @ foh', levelDb: 0, wetGainDb: 0,
        seconds: 2, directArrivalMs: 40, trimmedMs: 32}""")
    panel.wait_for_function("document.querySelector('#status').textContent.includes('status_switching club @ foh')")
    check("status_computing" in initial and "status_switching club @ foh" in panel.inner_text("#status"),
          "the popup distinguishes first calculation from switching away from a playing venue")
    for rig, expected in [("column", "+5"), ("distributed", "+5"), ("", "+7")]:
        panel.select_option("#rig", rig)
        check(panel.inner_text("#sub-value").startswith(expected + " "), f"{rig or 'default'} sub level {expected}")
    sent = panel.evaluate("""() => {
        const v = document.querySelector('#venue');
        v.value = 'cinema';
        v.dispatchEvent(new Event('change'));
        return window.sent.at(-1);
    }""")
    check(sent["target"] == "background" and sent["type"] == "settings" and sent["settings"]["venue"] == "cinema",
          "the popup hands off its selection before the change event returns")
    check(panel.inner_text("#sub-value").startswith("+9 "), "the cinema uses its own +9 dB sub level")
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

    # No timer in the popup may be needed for delivery.
    panel.evaluate("""() => {
        const v = document.querySelector('#venue');
        v.value = 'livehouse';
        v.dispatchEvent(new Event('change'));
    }""")
    panel.close()
    # Read the stored selection once delivery has completed.
    end = time.time() + 5
    while time.time() < end and sw("async () => (await chrome.storage.local.get('settings')).settings?.venue") != "livehouse":
        time.sleep(0.05)
    panel = ctx.new_page()
    panel.goto(f"chrome-extension://{ext_id}/popup.html")
    panel.locator('#venue option[value="livehouse"]').wait_for(state="attached")
    s = wait(lambda s: (s.get("venue") or {}).get("label") == "livehouse @ foh" and not s.get("computing"))
    check((s.get("venue") or {}).get("label") == "livehouse @ foh" and panel.input_value("#venue") == "livehouse",
          "closing the popup immediately keeps the selected and playing venue in sync")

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
    check(panel.locator("#venue option").count() == 18, "the popup lists the 18 venues")
    check(panel.locator("#rig option").count() == 19, "… and the venue's own rig plus 18 others")
    panel.select_option("#venue", "club")
    for rig, expected in [("column", "+5"), ("distributed", "+5"), ("", "+7")]:
        panel.select_option("#rig", rig)
        check(panel.inner_text("#sub-value").startswith(expected + " "), f"{rig or 'default'} sub level {expected}")
    panel.select_option("#venue", "cinema")
    panel.click("summary")
    panel.select_option("#quality", "draft")
    panel.click("#toggle")
    until("document.querySelector('#toggle').classList.contains('on')")
    s = wait(lambda s: s.get("venue") and not s.get("computing"))
    check((s.get("venue") or {}).get("label") == "cinema @ foh", "the popup switches on with the cinema screen speakers")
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
    server = serve()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    with sync_playwright() as p:
        offline(p, base)
        if "--offline-only" not in sys.argv:
            extension(p, base)
    server.shutdown()
    if failures:
        sys.exit(f"{len(failures)} check(s) failed")
    print("all checks passed")


if __name__ == "__main__":
    main()
