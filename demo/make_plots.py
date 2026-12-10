#!/usr/bin/env python3
"""Plots for the documentation (demo/plots). Run from the repository root:

    python3 demo/make_plots.py

Needs numpy, scipy, matplotlib and the release binary (cargo build --release).
"""
import json
import os
import re
import subprocess
import tempfile

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np
from scipy.io import wavfile
from scipy.signal import butter, sosfiltfilt

BIN = "./target/release/livehall"
OUT = "demo/plots"
INK, INK2, GRID, AXIS = "#191919", "#666666", "#e7e7e7", "#c2c2c2"
SERIES = ["#257de0", "#f47230", "#00b894", "#f2a600", "#ee7fac"]  # fixed order


def impulse_response(tmp, name, *args, report=None):
    """2x2 impulse response of an omnidirectional microphone: (fs, L->mic, R->mic).
    `report`, a list, receives what the binary printed about the simulation."""
    path = os.path.join(tmp, name + ".wav")
    run = subprocess.run([BIN, "ir", path, "--mode", "omni", *args], check=True, capture_output=True, text=True)
    if report is not None:
        report.append(run.stdout + run.stderr)
    fs, x = wavfile.read(path)
    x = x.astype(float)
    return fs, x[:, 0], x[:, 2]


def style(ax, xlabel, ylabel):
    ax.set_facecolor("white")
    for side in ("top", "right"):
        ax.spines[side].set_visible(False)
    for side in ("left", "bottom"):
        ax.spines[side].set_color(AXIS)
    ax.grid(True, color=GRID, linewidth=0.8)
    ax.set_axisbelow(True)
    ax.tick_params(colors=INK2, labelsize=9, length=0)
    ax.set_xlabel(xlabel, color=INK2, fontsize=10)
    ax.set_ylabel(ylabel, color=INK2, fontsize=10)


def title(fig, head, sub):
    fig.text(0.07, 0.95, head, color=INK, fontsize=12.5, fontweight="bold", va="top")
    fig.text(0.07, 0.885, sub, color=INK2, fontsize=9.5, va="top")


def bass(tmp):
    """Club, FOH: the wave-based low band against the purely geometric one."""
    fig, ax = plt.subplots(figsize=(8, 4.4), dpi=150)
    freqs = np.geomspace(25, 250, 400)
    curves = []
    said = []
    for label, args in [("wave-based (room modes)", []), ("geometric only", ["--geometric-bass"])]:
        fs, left, right = impulse_response(tmp, "club" + str(len(curves)), "--preset", "club", *args, report=said)
        h = left + right  # mono programme, as bass usually is
        n = 1 << 18
        spec = np.abs(np.fft.rfft(h, n)) ** 2
        f = np.fft.rfftfreq(n, 1 / fs)
        # 1/12-octave power smoothing
        level = [10 * np.log10(spec[(f >= c * 2 ** (-1 / 24)) & (f <= c * 2 ** (1 / 24))].mean()) for c in freqs]
        curves.append((label, np.array(level)))
    ref = np.mean([c[(freqs > 120) & (freqs < 250)].mean() for _, c in curves])
    for (label, level), color in zip(curves, SERIES):
        ax.plot(freqs, level - ref, color=color, linewidth=2, label=label)
    # Where the wave-based band ends and how many modes it holds, as the binary reports it.
    limit, modes = re.search(r"wave-based below (\d+) Hz \((\d+) room modes\)", said[0]).groups()
    ax.axvline(float(limit), color=AXIS, linewidth=1, linestyle=(0, (4, 3)))
    ax.text(float(limit) * 0.98, 13.2, f"wave-based below {limit} Hz", color=INK2, fontsize=8.5, ha="right", va="top")
    ax.set_xscale("log")
    ax.set_xlim(25, 250)
    ax.set_ylim(-12, 14)
    ax.set_xticks([31.5, 40, 50, 63, 80, 100, 125, 160, 200, 250])
    ax.set_xticklabels(["31.5", "40", "50", "63", "80", "100", "125", "160", "200", "250"])
    ax.minorticks_off()
    style(ax, "frequency [Hz]", "level re 120–250 Hz [dB], 1/12 octave")
    leg = ax.legend(loc="lower right", frameon=False, fontsize=9.5)
    for t in leg.get_texts():
        t.set_color(INK)
    title(fig, "Club, mixing position: the room modes are in the response",
          f"Same PA, same seat. Below {limit} Hz the sound field is solved as a sum of {modes} room modes instead of rays.")
    fig.subplots_adjust(left=0.09, right=0.97, top=0.8, bottom=0.13)
    fig.savefig(os.path.join(OUT, "club_bass.png"), facecolor="white")
    plt.close(fig)


def decay(tmp):
    """Energy decay curves (Schroeder integration) at 500 Hz for all venues."""
    fig, ax = plt.subplots(figsize=(8, 4.6), dpi=150)
    for venue, color in zip(["club", "hall", "arena", "dome", "outdoor"], SERIES):
        fs, left, right = impulse_response(tmp, venue, "--preset", venue)
        sos = butter(4, [500 / np.sqrt(2), 500 * np.sqrt(2)], btype="band", fs=fs, output="sos")
        e = sosfiltfilt(sos, left) ** 2 + sosfiltfilt(sos, right) ** 2  # uncorrelated L / R
        t0 = int(np.argmax(e > 0.01 * e.max()))
        edc = np.cumsum(e[::-1])[::-1][t0:]
        edc = 10 * np.log10(edc / edc[0] + 1e-30)
        t = np.arange(len(edc)) / fs
        keep = edc > -62
        ax.plot(t[keep], edc[keep], color=color, linewidth=2, label=venue)
        # direct labels where there is room for them (the legend names all five)
        if venue in ("arena", "dome"):
            i = int(np.argmax(edc < -40))
            ax.annotate(venue, (t[i], -40), xytext=(6, 2), textcoords="offset points", color=INK, fontsize=9.5)
    ax.set_xlim(0, 4.5)
    ax.set_ylim(-62, 2)
    style(ax, "time after the direct sound [s]", "energy still to come [dB]")
    leg = ax.legend(loc="upper right", frameon=False, fontsize=9.5, ncol=5, handlelength=1.4, columnspacing=1.2)
    for t_ in leg.get_texts():
        t_.set_color(INK)
    title(fig, "How each venue rings out (500 Hz octave, mixing position)",
          "Backward-integrated impulse responses. The first drop is the direct sound of the PA; the slope after it is the room.")
    fig.subplots_adjust(left=0.09, right=0.97, top=0.8, bottom=0.13)
    fig.savefig(os.path.join(OUT, "decay_500Hz.png"), facecolor="white")
    plt.close(fig)


def csv(*args):
    """Two-column CSV printed by the binary (lines starting with # are comments)."""
    out = subprocess.run([BIN, *args], check=True, capture_output=True, text=True).stdout
    rows = [line.split(",") for line in out.splitlines() if line and not line.startswith("#")]
    return np.array(rows, dtype=float)


def sub_arrays(tmp):
    """Horizontal patterns of four subwoofer arrangements at 63 Hz (no room)."""
    import json

    def pack(name, subs):
        path = os.path.join(tmp, name + ".json")
        rig = {"mains": {"cabinet": "medium-line"}, "subs": subs}
        with open(path, "w") as f:
            json.dump({"format": "livehall-rig", "version": 1, "id": name, "title": name, "rig": rig}, f)
        return path

    line = {"arrangement": "broadside", "positions": 12}
    cases = [
        ("line across the stage", pack("line", line)),
        ("line of cardioid pairs", pack("cardioid", dict(line, cardioid=True))),
        ("cardioid line, 90° arc delay", pack("arc", dict(line, cardioid=True, arc_deg=90))),
        ("end-fire rows, left and right", pack("endfire", {"arrangement": "end_fire", "rows": 3})),
    ]
    fig, axes = plt.subplots(1, 4, figsize=(11, 3.9), dpi=150, subplot_kw={"projection": "polar"})
    fig.patch.set_facecolor("white")
    for ax, (name, path), color in zip(axes, cases, SERIES):
        d = csv("rig", "polar", "--preset", "arena", "--rig", path, "--freq", "63")
        theta = np.radians(np.append(d[:, 0], 360.0))
        level = np.clip(np.append(d[:, 1], d[0, 1]), -30, 0)
        ax.plot(theta, level, color=color, linewidth=2)
        ax.set_theta_zero_location("N")  # the audience is at the top
        ax.set_theta_direction(-1)
        ax.set_ylim(-30, 0)
        ax.set_yticks([-24, -18, -12, -6, 0])
        ax.set_yticklabels(["", "−18", "−12", "−6", "0 dB"], color=INK2, fontsize=7.5)
        ax.set_rlabel_position(135)
        ax.set_xticks(np.radians([0, 90, 180, 270]))
        ax.set_xticklabels(["audience", "", "stage", ""], color=INK2, fontsize=8.5)
        ax.grid(color=GRID, linewidth=0.8)
        ax.spines["polar"].set_color(AXIS)
        ax.set_title(name, color=INK, fontsize=10, pad=14)
    title(fig, "Where the bass goes: four subwoofer arrangements at 63 Hz",
          "Horizontal far-field patterns of the subwoofers alone, each relative to its own maximum. Twelve positions over 21 m in the arena.")
    fig.subplots_adjust(left=0.03, right=0.97, top=0.72, bottom=0.06, wspace=0.35)
    fig.savefig(os.path.join(OUT, "sub_arrays.png"), facecolor="white")
    plt.close(fig)


def array_processing():
    """Level of one arena hang from the first row to the last, with and without processing."""
    fig, axes = plt.subplots(1, 2, figsize=(10, 4.2), dpi=150, sharey=True)
    fig.patch.set_facecolor("white")
    for ax, band in zip(axes, (2000, 8000)):
        plain = csv("rig", "throw", "--preset", "arena", "--band", str(band))
        processed = csv("rig", "throw", "--preset", "arena", "--band", str(band), "--processing")
        # Everything relative to the unprocessed level in the last row.
        ref = plain[-1, 1]
        r = plain[:, 0]
        target = -2.0 * np.log2(r / r[-1])
        target += np.mean(processed[:, 1] - ref) - np.mean(target)
        ax.plot(r, target, color=AXIS, linewidth=1.2, linestyle=(0, (4, 3)), label="target: −2 dB per doubling")
        ax.plot(r, plain[:, 1] - ref, color=SERIES[0], linewidth=2, label="splay angles only")
        ax.plot(processed[:, 0], processed[:, 1] - ref, color=SERIES[1], linewidth=2, label="with array processing")
        ax.set_xscale("log")
        ax.set_xticks([15, 20, 30, 40, 60, 80])
        ax.set_xticklabels(["15", "20", "30", "40", "60", "80"])
        ax.set_xlim(r[0] * 0.97, r[-1] * 1.03)
        style(ax, "distance from the hang [m]", "level [dB re last row, unprocessed]" if band == 2000 else "")
        ax.set_title(f"{band // 1000} kHz third octave", color=INK, fontsize=10, loc="left")
    leg = axes[1].legend(loc="upper right", frameon=False, fontsize=9)
    for t_ in leg.get_texts():
        t_.set_color(INK)
    title(fig, "Array processing: the same level drop in every row",
          "Direct sound of one main hang of the arena (14 cabinets, circuits of two) along its axis, first row to last.")
    fig.subplots_adjust(left=0.08, right=0.98, top=0.78, bottom=0.14, wspace=0.06)
    fig.savefig(os.path.join(OUT, "array_processing.png"), facecolor="white")
    plt.close(fig)


def t30_empty(source):
    """T30 per octave band (63 Hz ... 8 kHz) of the empty venue at the mixing position, mean of five seeds."""
    acc = np.zeros(8)
    for seed in range(1, 6):
        out = subprocess.run([BIN, "analyze", *source, "--occupancy", "0", "--json", "--seed", str(seed)],
                             check=True, capture_output=True, text=True).stdout
        bands = {b["band"]: b["t30"] for b in json.loads(out)["bands"]}
        acc += np.array([bands[k] for k in ("63", "125", "250", "500", "1k", "2k", "4k", "8k")]) / 5
    return acc


# Published measurements of empty venues (see docs/VENUES.md for the references).
# Bass ratio of twenty Danish rock venues, 655-6500 m3: the ratio column of Table I of Adelman-Larsen, Thompson,
# Gade, JASA 127 (2010), which its caption defines as T30(63 and 125 Hz) / T30(0.5-2 kHz).
DANISH = [1.0, 0.7, 1.2, 1.8, 1.0, 0.9, 1.3, 1.3, 1.2, 0.8, 1.4, 0.9, 1.2, 0.9, 1.1, 2.0, 1.1, 0.8, 1.1, 1.4]
# T30(125 Hz) / T30(500 Hz-1 kHz) of twenty European arenas, 48,000-600,000 m3 (Adelman-Larsen,
# Proc. IOA 37 Pt. 3, 2015, Table 1).
ARENAS = [0.91, 1.05, 1.67, 1.10, 0.95, 0.99, 1.34, 1.69, 1.19, 1.38, 1.03, 1.07, 1.15, 1.73, 1.11, 1.23, 1.11,
          1.64, 1.07, 1.28]


def bass_reverberation():
    """Where the venues stand among measured ones: low-frequency reverberation re the mid band, empty."""
    old = "examples/venues-0.4/"

    def small(t):
        return (t[0] + t[1]) / 2 / t[3:6].mean()

    def large(t):
        return t[1] / ((t[3] + t[4]) / 2)

    fig, axes = plt.subplots(1, 2, figsize=(11, 4.3), dpi=150)
    fig.patch.set_facecolor("white")
    panels = [
        (axes[0], "clubs and halls: T30(63–125 Hz) ÷ T30(0.5–2 kHz)", small,
         ("measured:\n20 rock venues,\nDenmark", DANISH),
         [("livehouse", ["--venue", old + "livehouse-v04.json"], ["--preset", "livehouse"]),
          ("club", ["--venue", old + "club-v04.json"], ["--preset", "club"]),
          ("hall", ["--venue", old + "hall-v04.json"], ["--preset", "hall"])], (0.5, 3.3)),
        (axes[1], "arenas: T30(125 Hz) ÷ T30(500 Hz–1 kHz)", large,
         ("measured:\n20 arenas,\nEurope", ARENAS),
         [("arena", ["--venue", old + "arena-v04.json"], ["--preset", "arena"])], (0.5, 3.2)),
    ]
    for ax, head, ratio, (survey, values), venues, xlim in panels:
        rows = [survey, "venues of\nlivehall 0.4", "venues of\nlivehall 0.5"]
        y = {name: len(rows) - 1 - i for i, name in enumerate(rows)}
        # The measured venues as a dot plot: a dot moves up a level where it would cover another.
        apart = 0.022 * (xlim[1] - xlim[0])
        levels = []
        for v in sorted(values):
            k = next((i for i, last in enumerate(levels) if v - last >= apart), len(levels))
            if k == len(levels):
                levels.append(v)
            levels[k] = v
            ax.plot(v, y[survey] + 0.12 * k, "o", color=INK2, markersize=5, markeredgecolor="white", markeredgewidth=0.8)
        median = float(np.median(values))
        ax.plot([median] * 2, [y[survey] - 0.3, y[survey] - 0.1], color=INK, linewidth=1.5)
        ax.text(median, y[survey] - 0.36, f"median {median:.2f}", color=INK2, fontsize=8, ha="center", va="top")
        for row, which, color in ((rows[1], 1, SERIES[0]), (rows[2], 2, SERIES[1])):
            points = sorted((ratio(t30_empty(v[which])), v[0]) for v in venues)
            for i, (v, label) in enumerate(points):
                ax.plot(v, y[row], "o", color=color, markersize=8, markeredgecolor="white", markeredgewidth=1)
                # The lowest value is named on its left, the highest on its right, one between them above.
                if len(points) == 1 or 0 < i < len(points) - 1:
                    where = dict(xytext=(0, 9), ha="center", va="bottom")
                elif i == 0:
                    where = dict(xytext=(-9, 0), ha="right", va="center")
                else:
                    where = dict(xytext=(9, 0), ha="left", va="center")
                ax.annotate(f"{label} {v:.2f}", (v, y[row]), textcoords="offset points", color=INK, fontsize=8.5, **where)
        ax.set_yticks([y[r] for r in rows])
        ax.set_yticklabels(rows, color=INK, fontsize=9)
        ax.set_ylim(-0.6, len(rows) - 0.25)
        ax.set_xlim(*xlim)
        style(ax, "ratio of the reverberation times", "")
        ax.grid(False, axis="y")
        ax.set_title(head, color=INK, fontsize=10, loc="left")
    title(fig, "Bass reverberation of the empty venues, against measured halls",
          "Each grey dot is one real venue, measured without an audience. The engine's venues are empty too; 0.5 rebuilt these four from tabulated constructions.")
    fig.subplots_adjust(left=0.11, right=0.985, top=0.76, bottom=0.14, wspace=0.34)
    fig.savefig(os.path.join(OUT, "bass_reverberation.png"), facecolor="white")
    plt.close(fig)


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        bass(tmp)
        decay(tmp)
        sub_arrays(tmp)
    array_processing()
    bass_reverberation()
    print("wrote", ", ".join(OUT + "/" + n for n in
                             ("club_bass.png", "decay_500Hz.png", "sub_arrays.png", "array_processing.png",
                              "bass_reverberation.png")))
