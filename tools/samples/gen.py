#!/usr/bin/env python3
"""Renders SoundCraft's built-in sample library into samples/ and writes samples/index.json and
samples/LICENSES.md.

    python3 tools/samples/gen.py            # every sample
    python3 tools/samples/gen.py kick-sub   # only ids starting with these prefixes (index is still complete)

Needs numpy and ffmpeg (for FLAC). Every sound is synthesised here; nothing is recorded or
downloaded. Each sample's random generator is seeded from a CRC-32 of its id, so a sample renders the
same however the catalog changes around it (bit-identical output across numpy builds is not
promised). The audio is 48 kHz 16-bit FLAC, peak-normalised to -1 dBFS."""

import json
import subprocess
import sys
import zlib
from pathlib import Path

import numpy as np

import catalog
from synth import SR, finish, frames, place

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "samples"
PEAK = 10 ** (-1 / 20)
LICENCE = "CC0-1.0"
AUTHOR = "SoundCraft contributors"
SOURCE = "https://github.com/Truly-Free-Inc/soundcraft/tree/hub-sample-library/tools/samples"
MAX_BYTES = 1_000_000


def seed(id_):
    return zlib.crc32(id_.encode())


def render(entry):
    return entry["fn"](np.random.default_rng(seed(entry["id"])))


def beat(i, bpm=130):
    return int(round(i * 60.0 / bpm * SR))


def loop(by_id, n_bars, hits):
    """Hits ([(id, beat position, gain)]) mixed into exactly `n_bars` bars; tails that run past the
    end wrap round to the start, so the loop repeats seamlessly."""
    total = beat(n_bars * 4)
    buf = np.zeros((2, total + SR * 4))
    cache = {}
    for id_, pos, gain in hits:
        if id_ not in cache:
            x = render(by_id[id_])
            cache[id_] = x / np.max(np.abs(x))
        place(buf, cache[id_] * gain, beat(pos))
    out = buf[:, :total].copy()
    tail = buf[:, total:]
    out[:, : min(total, tail.shape[1])] += tail[:, :total]
    return out


def loops(by_id):
    q = [i for i in range(8)]
    e = [i / 2 for i in range(16)]
    s = [i / 4 for i in range(32)]
    big = [("kick-bigroom-01", b, 1.0) for b in q] + [("clap-02", b, 0.8) for b in (1, 3, 5, 7)]
    big += [("hat-open-03", b + 0.5, 0.45) for b in q] + [("hat-closed-01", b, 0.2) for b in s if b % 1]
    melodic = [("kick-punchy-01", b, 1.0) for b in q] + [("snare-08", b, 0.7) for b in (1, 3, 5, 7)]
    melodic += [("hat-closed-02", b, 0.35 if b % 1 else 0.2) for b in e] + [("ride-01", b, 0.25) for b in q]
    melodic += [("perc-shaker-01", b, 0.25) for b in s]
    tops = [("clap-05", b, 0.8) for b in (1, 3, 5, 7)] + [("hat-closed-05", b, 0.4) for b in e]
    tops += [("hat-open-01", b + 0.5, 0.35) for b in q] + [("perc-shaker-02", b, 0.3) for b in s if b % 0.5]
    tops += [("perc-rim-01", b, 0.4) for b in (2.75, 6.75, 7.5)]
    build = [("snare-04", b, 0.5 + 0.5 * b / 8) for b in [*range(4), *[4 + i / 2 for i in range(4)], *[6 + i / 4 for i in range(8)]]]
    perc = [("perc-conga-low", b, 0.7) for b in (0, 1.5, 3, 4, 5.5, 7)] + [("perc-conga-high", b, 0.6) for b in (0.75, 2.5, 4.75, 6.5)]
    perc += [("perc-rim-02", b, 0.5) for b in (1, 3, 5, 7)] + [("perc-tom-high", 7.5, 0.6), ("perc-tom-mid", 7.75, 0.6)]
    perc += [("perc-shaker-01", b, 0.3) for b in e]
    return [
        ("loop-bigroom-01", "Big Room Drum Loop 130 BPM", ["four-on-the-floor", "big-room", "full"], big),
        ("loop-melodic-01", "Melodic Drum Loop 130 BPM", ["four-on-the-floor", "melodic", "full"], melodic),
        ("loop-tops-01", "Top Loop 130 BPM", ["no-kick", "hats", "claps"], tops),
        ("loop-buildup-01", "Snare Build Loop 130 BPM", ["snare-roll", "build"], build),
        ("loop-percussion-01", "Percussion Loop 130 BPM", ["no-kick", "conga", "perc"], perc),
    ]


def write_flac(path, x):
    x = np.atleast_2d(x)
    pcm = np.clip(np.round(x.T * 32767), -32768, 32767).astype("<i2")
    path.parent.mkdir(parents=True, exist_ok=True)
    cmd = ["ffmpeg", "-v", "error", "-y", "-f", "s16le", "-ar", str(SR), "-ac", str(x.shape[0]), "-i", "-",
           "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact", "-compression_level", "12", str(path)]
    subprocess.run(cmd, input=pcm.tobytes(), check=True)


def probe(path):
    """Frames and channels of a FLAC file, read back from the file itself."""
    cmd = ["ffprobe", "-v", "error", "-select_streams", "a:0", "-count_packets", "-show_entries",
           "stream=channels,duration_ts", "-of", "json", str(path)]
    s = json.loads(subprocess.run(cmd, check=True, capture_output=True).stdout)["streams"][0]
    return {"frames": int(s["duration_ts"]), "channels": int(s["channels"])}


def normalise(x):
    peak = np.max(np.abs(x))
    if peak <= 0:
        raise ValueError("silent sample")
    return x * (PEAK / peak)


def main(prefixes):
    entries = catalog.entries()
    by_id = {e["id"]: e for e in entries}
    for id_, name, tags, hits in loops(by_id):
        entries.append({"id": id_, "name": name, "category": "loop", "tags": tags, "fn": None, "hits": hits, "rootNote": None, "bpm": 130, "bars": 2})
    ids = [e["id"] for e in entries]
    assert len(ids) == len(set(ids)), "duplicate ids"
    index = []
    for e in entries:
        path = OUT / e["category"] / f"{e['id']}.flac"
        if not prefixes or any(e["id"].startswith(p) for p in prefixes):
            if e["category"] == "loop":
                x = loop(by_id, 2, e["hits"])
            elif e["bars"]:
                x = finish(render(e), tail=0.02, gate_db=-200.0)  # keep the full bar length
            else:
                x = finish(render(e), tail=0.02)
            x = normalise(x)
            write_flac(path, x)
            size = path.stat().st_size
            print(f"{e['id']:<32} {x.shape[-1] / SR:6.2f} s {x.ndim} ch {size / 1024:7.1f} KiB")
            if size > MAX_BYTES:
                raise SystemExit(f"{path} is {size} bytes, over the {MAX_BYTES}-byte cap")
        meta = probe(path)
        index.append({
            "id": e["id"],
            "name": e["name"],
            "category": e["category"],
            "file": f"{e['category']}/{e['id']}.flac",
            "durationSec": round(meta["frames"] / SR, 4),
            "channels": meta["channels"],
            "sampleRate": SR,
            "tags": e["tags"],
            "rootNote": e["rootNote"],
            "bpm": e["bpm"],
            "bars": e["bars"],
            "licence": LICENCE,
            "author": AUTHOR,
            "source": SOURCE,
            "seed": seed(e["id"]),
        })
    lines = ",\n".join("    " + json.dumps(i, separators=(", ", ": ")) for i in index)
    (OUT / "index.json").write_text(
        '{\n  "version": 1,\n  "generator": "tools/samples/gen.py",\n  "samples": [\n' + lines + "\n  ]\n}\n"
    )
    write_licences(index)


def write_licences(index):
    rows = "\n".join(f"| `{i['file']}` | {i['author']} | generated by `tools/samples/gen.py`, seed {i['seed']} ({SOURCE}) | {i['licence']} |" for i in index)
    (OUT / "LICENSES.md").write_text(f"""# Sample library licences

Every file in this folder was synthesised by `tools/samples/gen.py` (numpy, rendered to FLAC with
ffmpeg). No recording, sample pack or third-party sound was used. The SoundCraft contributors
dedicate these sounds to the public domain under CC0 1.0 Universal
(https://creativecommons.org/publicdomain/zero/1.0/): use them in any track, commercial or not,
with no credit required. The generator script itself is under the repository's licence
(MIT OR Apache-2.0).

`index.json` carries the same facts per file (`licence`, `author`, `source`, `seed`).

| File | Author | Source | Licence |
|---|---|---|---|
{rows}
""")


if __name__ == "__main__":
    main(sys.argv[1:])
