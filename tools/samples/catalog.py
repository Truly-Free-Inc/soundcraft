"""What the library holds: one entry per sample with its id, display name, category, tags, MIDI
root note (tonal samples only) and the call that renders it. Ids are stable: a sample's seed is
derived from its id, so adding or reordering entries changes no other file."""

from functools import partial as p

import drums as d
import fx as f

# (variant, root note, start Hz, pitch tau, decay, length, click, drive, thump, room)
KICKS = [
    ("bigroom", 31, 380, 0.030, 0.30, 0.90, 0.5, 5.0, 0.35, 0.12),
    ("bigroom", 29, 420, 0.035, 0.34, 1.00, 0.6, 6.0, 0.30, 0.15),
    ("bigroom", 33, 360, 0.028, 0.28, 0.85, 0.4, 4.0, 0.40, 0.10),
    ("bigroom", 30, 400, 0.032, 0.32, 0.95, 0.7, 7.0, 0.30, 0.18),
    ("bigroom", 32, 350, 0.026, 0.26, 0.80, 0.5, 3.5, 0.45, 0.08),
    ("bigroom", 28, 440, 0.040, 0.38, 1.10, 0.6, 5.5, 0.25, 0.20),
    ("punchy", 36, 260, 0.014, 0.12, 0.45, 0.8, 1.8, 0.50, 0.0),
    ("punchy", 35, 280, 0.012, 0.10, 0.40, 0.9, 2.2, 0.45, 0.0),
    ("punchy", 37, 240, 0.016, 0.14, 0.50, 0.6, 1.5, 0.60, 0.0),
    ("punchy", 34, 300, 0.010, 0.09, 0.35, 1.0, 2.5, 0.40, 0.0),
    ("punchy", 38, 250, 0.015, 0.11, 0.42, 0.7, 2.0, 0.55, 0.0),
    ("sub", 29, 160, 0.045, 0.55, 1.40, 0.2, 1.1, 0.10, 0.0),
    ("sub", 31, 150, 0.040, 0.50, 1.30, 0.25, 1.2, 0.10, 0.0),
    ("sub", 27, 170, 0.050, 0.65, 1.60, 0.15, 1.1, 0.05, 0.0),
    ("sub", 33, 140, 0.035, 0.45, 1.20, 0.3, 1.3, 0.15, 0.0),
]

KICK_NAMES = {"bigroom": "Big Room Kick", "punchy": "Punchy Kick", "sub": "Sub Kick"}
KICK_TAGS = {"bigroom": ["big-room", "distorted", "long"], "punchy": ["punchy", "tight", "short"], "sub": ["sub", "clean", "808-style"]}


def entries():
    out = []

    def add(id_, name, category, tags, fn, root=None, bpm=None, n_bars=None):
        out.append({"id": id_, "name": name, "category": category, "tags": tags, "fn": fn, "rootNote": root, "bpm": bpm, "bars": n_bars})

    counts = {}
    for v, root, f0, ptau, dec, length, click, drv, thump, room in KICKS:
        counts[v] = counts.get(v, 0) + 1
        n = counts[v]
        fn = p(d.kick, note=root, f_start=f0, pitch_tau=ptau, decay=dec, length=length, click=click, drive_amt=drv, thump=thump, room=room)
        add(f"kick-{v}-{n:02}", f"{KICK_NAMES[v]} {n:02}", "kick", KICK_TAGS[v], fn, root)

    claps = [
        (3, 0.010, 900, 2_600, 0.09, 0.35, 0.18, 0.7, ["tight"]),
        (4, 0.011, 1_000, 3_000, 0.12, 0.55, 0.30, 1.0, ["roomy", "big-room"]),
        (4, 0.009, 1_200, 4_000, 0.08, 0.25, 0.15, 0.6, ["bright", "short"]),
        (5, 0.012, 800, 2_400, 0.15, 0.70, 0.45, 1.4, ["wide", "reverb"]),
        (3, 0.008, 1_100, 3_500, 0.06, 0.20, 0.12, 0.5, ["dry", "snappy"]),
        (4, 0.013, 700, 2_200, 0.10, 0.45, 0.25, 0.9, ["dark", "house"]),
        (5, 0.010, 1_300, 5_000, 0.11, 0.60, 0.35, 1.2, ["layered", "bright"]),
        (4, 0.010, 950, 2_800, 0.20, 0.80, 0.60, 1.8, ["long", "hall"]),
        (3, 0.012, 1_000, 3_200, 0.07, 0.30, 0.20, 0.7, ["melodic", "soft"]),
        (6, 0.009, 1_100, 4_200, 0.13, 0.50, 0.28, 1.0, ["stacked", "big-room"]),
    ]
    for i, (b, sp, lo, hi, tail, room, rtau, length, tags) in enumerate(claps, 1):
        add(f"clap-{i:02}", f"Clap {i:02}", "clap", tags, p(d.clap, bursts=b, spread=sp, lo=lo, hi=hi, tail=tail, room=room, room_tau=rtau, length=length))

    snares = [
        (190, 0.08, 0.14, 0.50, 1_500, 6_000, 0.0, 0.40, ["tight"]),
        (220, 0.07, 0.20, 0.60, 2_000, 7_000, 0.3, 0.80, ["roomy", "bright"]),
        (170, 0.10, 0.18, 0.40, 1_200, 5_000, 0.0, 0.50, ["fat", "body"]),
        (240, 0.05, 0.12, 0.65, 2_500, 8_000, 0.0, 0.35, ["crisp", "short"]),
        (200, 0.09, 0.25, 0.55, 1_500, 6_000, 0.5, 1.10, ["reverb", "big-room"]),
        (160, 0.12, 0.16, 0.38, 1_000, 4_500, 0.0, 0.55, ["deep"]),
        (260, 0.06, 0.15, 0.70, 3_000, 9_000, 0.2, 0.60, ["noisy", "trap"]),
        (210, 0.08, 0.22, 0.52, 1_800, 6_500, 0.4, 0.90, ["melodic", "room"]),
        (180, 0.11, 0.30, 0.48, 1_400, 6_000, 0.6, 1.30, ["long", "hall"]),
        (230, 0.07, 0.10, 0.60, 2_200, 7_500, 0.0, 0.30, ["rim-heavy", "dry"]),
    ]
    for i, (hz, td, nd, nm, lo, hi, room, length, tags) in enumerate(snares, 1):
        fn = p(d.snare, tone_hz=hz, tone_decay=td, noise_decay=nd, noise_mix=nm, lo=lo, hi=hi, room=room, length=length)
        add(f"snare-{i:02}", f"Snare {i:02}", "snare", tags, fn)

    closed = [(0.020, 1.4, 0.3), (0.030, 1.5, 0.4), (0.015, 1.6, 0.25), (0.040, 1.3, 0.5),
              (0.025, 1.7, 0.35), (0.018, 1.45, 0.6), (0.035, 1.55, 0.2), (0.050, 1.35, 0.45)]
    for i, (dec, sc, nm) in enumerate(closed, 1):
        add(f"hat-closed-{i:02}", f"Closed Hat {i:02}", "hat", ["closed"], p(d.hat, decay=dec, length=max(0.15, dec * 6), scale=sc, noise_mix=nm))
    opened = [(0.25, 1.4, 0.4), (0.35, 1.5, 0.3), (0.18, 1.6, 0.5), (0.45, 1.35, 0.35), (0.30, 1.7, 0.45), (0.55, 1.45, 0.25)]
    for i, (dec, sc, nm) in enumerate(opened, 1):
        add(f"hat-open-{i:02}", f"Open Hat {i:02}", "hat", ["open"], p(d.hat, decay=dec, length=dec * 4, scale=sc, noise_mix=nm, stereo=True))

    for i, (dec, nm, bell, length) in enumerate([(0.9, 0.35, 0.0, 3.0), (1.2, 0.45, 0.0, 3.5), (0.7, 0.3, 0.0, 2.5), (1.5, 0.5, 0.0, 4.0), (1.0, 0.4, 0.0, 3.0)], 1):
        add(f"crash-{i:02}", f"Crash {i:02}", "cymbal", ["crash"], p(d.cymbal, length=length, partials=60, f_lo=3_000, f_hi=15_000, decay=dec, noise_mix=nm, bell=bell))
    for i, (dec, bell, length) in enumerate([(0.8, 0.25, 2.5), (1.0, 0.35, 3.0), (0.6, 0.15, 2.0), (1.2, 0.3, 3.0)], 1):
        fn = p(d.cymbal, length=length, partials=30, f_lo=2_500, f_hi=9_000, decay=dec, noise_mix=0.2, bell=bell, attack_noise=0.25)
        add(f"ride-{i:02}", f"Ride {i:02}", "cymbal", ["ride", "bell"], fn)

    perc = [
        ("tom-low", "Low Tom", ["tom"], p(d.tom, note=43, decay=0.30, length=0.8), 43),
        ("tom-mid", "Mid Tom", ["tom"], p(d.tom, note=48, decay=0.25, length=0.7), 48),
        ("tom-high", "High Tom", ["tom"], p(d.tom, note=53, decay=0.20, length=0.6), 53),
        ("rim-01", "Rim 01", ["rim", "short"], p(d.rim, length=0.15), None),
        ("rim-02", "Rim 02", ["rim", "short"], p(d.rim, length=0.2), None),
        ("cowbell", "Cowbell", ["metallic"], p(d.cowbell, length=0.5), None),
        ("shaker-01", "Shaker 01", ["shaker", "short"], p(d.shaker, length=0.2, attack=0.012, decay=0.035), None),
        ("shaker-02", "Shaker 02", ["shaker", "soft"], p(d.shaker, length=0.3, attack=0.03, decay=0.05, lo=3_500), None),
        ("woodblock", "Woodblock", ["wood"], p(d.block, f=1_050, length=0.25), None),
        ("clave", "Clave", ["wood", "short"], p(d.block, f=2_400, length=0.2, decay=0.025), None),
        ("conga-low", "Low Conga", ["conga"], p(d.conga, note=55, length=0.5), 55),
        ("conga-high", "High Conga", ["conga"], p(d.conga, note=62, length=0.4, decay=0.12), 62),
        ("tambourine", "Tambourine", ["metallic", "jingle"], p(d.tambourine, length=0.45), None),
    ]
    for key, name, tags, fn, root in perc:
        add(f"perc-{key}", name, "perc", tags, fn, root)

    for i, (centre, room, length) in enumerate([(2_200, 0.4, 0.5), (2_800, 0.6, 0.7), (1_800, 0.3, 0.4), (3_200, 0.8, 0.9)], 1):
        add(f"snap-{i:02}", f"Snap {i:02}", "snap", ["finger-snap-style"], p(d.snap, length=length, centre=centre, room=room))

    risers = [
        ("noise-2bar", "Noise Riser 2 Bars", ["noise", "white-noise"], p(f.noise_riser, n_bars=2), 2),
        ("noise-4bar", "Noise Riser 4 Bars", ["noise", "white-noise", "long"], p(f.noise_riser, n_bars=4, q=3.0), 4),
        ("noise-1bar", "Noise Riser 1 Bar", ["noise", "short"], p(f.noise_riser, n_bars=1, f0=800, stereo=True), 1),
        ("synth-2bar", "Synth Riser 2 Bars", ["synth", "saw", "pitch"], p(f.synth_riser, n_bars=2), 2),
        ("synth-4bar", "Synth Riser 4 Bars", ["synth", "saw", "pitch", "long"], p(f.synth_riser, n_bars=4, stereo=False, octaves=3.0), 4),
        ("synth-1bar", "Synth Riser 1 Bar", ["synth", "short"], p(f.synth_riser, n_bars=1, note_hz=220.0), 1),
        ("resonant-2bar", "Resonant Riser 2 Bars", ["noise", "resonant"], p(f.noise_riser, n_bars=2, q=8.0, curve=1.2, stereo=True), 2),
    ]
    for key, name, tags, fn, nb in risers:
        add(f"riser-{key}", name, "riser", tags, fn, bpm=f.BPM, n_bars=nb)

    downs = [
        ("noise-1bar", "Downlifter 1 Bar", ["noise"], p(f.downlifter, n_bars=1), 1),
        ("noise-2bar", "Downlifter 2 Bars", ["noise", "long"], p(f.downlifter, n_bars=2), 2),
        ("tonal-1bar", "Tonal Downlifter 1 Bar", ["tonal", "pitch"], p(f.downlifter, n_bars=1, tone=0.5), 1),
        ("tonal-2bar", "Tonal Downlifter 2 Bars", ["tonal", "pitch", "long"], p(f.downlifter, n_bars=2, tone=0.4, f0=8_000), 2),
        ("short", "Downlifter Half Bar", ["noise", "short"], p(f.downlifter, n_bars=0.5, f0=12_000, f1=300), 0.5),
    ]
    for key, name, tags, fn, nb in downs:
        add(f"downlifter-{key}", name, "downlifter", tags, fn, bpm=f.BPM, n_bars=nb)

    impacts = [
        ("boom-01", "Impact Boom 01", ["sub", "boom"], p(f.impact, length=2.5)),
        ("boom-02", "Impact Boom 02", ["sub", "boom", "long"], p(f.impact, length=3.5, f_start=160, decay=1.2, room=0.8)),
        ("hit-01", "Impact Hit 01", ["noise", "short"], p(f.impact, length=1.5, noise_mix=1.0, decay=0.4, room=0.5)),
        ("hit-02", "Impact Hit 02", ["noise", "bright"], p(f.impact, length=2.0, f_start=200, noise_mix=0.9, room=0.7)),
        ("deep-01", "Impact Deep", ["sub", "dark"], p(f.impact, length=3.0, f_start=110, f_end=27, noise_mix=0.25, room=0.4)),
        ("cinematic", "Impact Cinematic", ["boom", "reverb"], p(f.impact, length=4.0, f_start=150, decay=1.5, noise_mix=0.7, room=1.2)),
    ]
    for key, name, tags, fn in impacts:
        add(f"impact-{key}", name, "impact", tags, fn)

    sweeps = [
        ("up-1bar", "White Noise Sweep Up 1 Bar", ["up", "white-noise"], p(f.noise_sweep, n_bars=1), 1),
        ("up-2bar", "White Noise Sweep Up 2 Bars", ["up", "white-noise"], p(f.noise_sweep, n_bars=2), 2),
        ("up-4bar", "White Noise Sweep Up 4 Bars", ["up", "white-noise", "long"], p(f.noise_sweep, n_bars=4), 4),
        ("down-1bar", "White Noise Sweep Down 1 Bar", ["down", "white-noise"], p(f.noise_sweep, n_bars=1, up=False), 1),
        ("down-2bar", "White Noise Sweep Down 2 Bars", ["down", "white-noise"], p(f.noise_sweep, n_bars=2, up=False), 2),
        ("up-resonant", "Resonant Sweep Up 2 Bars", ["up", "resonant"], p(f.noise_sweep, n_bars=2, q=4.0), 2),
    ]
    for key, name, tags, fn, nb in sweeps:
        add(f"sweep-{key}", name, "sweep", tags, fn, bpm=f.BPM, n_bars=nb)

    fxs = [
        ("zap-01", "Laser Zap 01", ["zap", "short"], p(f.zap, length=0.3, f0=3_000, f1=120, tau=0.04)),
        ("zap-02", "Laser Zap 02", ["zap", "short"], p(f.zap, length=0.25, f0=5_000, f1=300, tau=0.02)),
        ("zap-03", "Laser Zap 03", ["zap"], p(f.zap, length=0.6, f0=2_000, f1=60, tau=0.1)),
        ("reverse-crash", "Reverse Crash", ["reverse", "cymbal"], p(f.reverse_cymbal, length=f.bars(1))),
        ("reverse-crash-long", "Reverse Crash 2 Bars", ["reverse", "cymbal", "long"], p(f.reverse_cymbal, length=f.bars(2))),
        ("noise-hit", "Noise Hit", ["noise", "reverb"], p(f.noise_hit, length=2.0)),
        ("tape-stop", "Tape Stop", ["slowdown"], p(f.tape_stop, length=1.2)),
        ("sub-drop", "Sub Drop", ["sub", "drop"], p(f.sub_drop, length=2.5)),
    ]
    for key, name, tags, fn in fxs:
        add(f"fx-{key}", name, "fx", tags, fn)
    return out
