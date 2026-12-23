"""Drum one-shots: kicks, claps, snares, hats, cymbals, percussion and snaps. Each function takes the
sample's own random generator and returns mono (n,) or stereo (2, n) float audio at synth.SR."""

import numpy as np

from synth import (
    attack_decay,
    band,
    drive,
    exp_env,
    frames,
    midi_hz,
    noise,
    peak_band,
    pitch_drop,
    square,
    sweep_sine,
    t_axis,
    widen,
    with_reverb,
)

# Inharmonic square-wave partials of an analogue-style metallic voice (Hz).
METAL = (205.3, 304.4, 369.6, 522.7, 540.0, 800.0)


def kick(rng, note, f_start, pitch_tau, decay, length, click=0.4, drive_amt=1.5, thump=0.3, room=0.0):
    """A pitched sine sweeping down to `note` (its MIDI root), with a click, a mid thump and
    saturation. `room` > 0 adds a short stereo room."""
    f_end = midi_hz(note)
    t = t_axis(length)
    freq = pitch_drop(length, f_start, f_end, pitch_tau)
    body = sweep_sine(freq) * attack_decay(length, 0.0015, decay)
    clk = band(noise(rng, length), 1_800, 12_000) * exp_env(length, 0.0025)
    clk += 0.6 * np.sin(2 * np.pi * 1_700 * t) * exp_env(length, 0.004)
    th = band(noise(rng, length), 90, 450) * exp_env(length, 0.018)
    x = body + click * clk / (np.max(np.abs(clk)) + 1e-9) + thump * th / (np.max(np.abs(th)) + 1e-9)
    x = drive(x, drive_amt)
    if room:
        return with_reverb(x, rng, room, 0.4, 0.08, length=length, lo=120, hi=6_000)
    return x


def clap(rng, bursts, spread, lo, hi, tail, room, room_tau, length):
    """Several hands: noise bursts a few milliseconds apart, the last with a longer tail."""
    x = np.zeros(frames(length))
    at = 0.0
    for i in range(bursts):
        last = i == bursts - 1
        tau = tail if last else rng.uniform(0.0025, 0.004)
        seg = exp_env(length, tau, start=at)
        x += seg * (1.0 if last else rng.uniform(0.6, 1.0))
        at += spread * rng.uniform(0.7, 1.3)
    x = band(noise(rng, length) * x, lo, hi)
    x = peak_band(x, (lo * hi) ** 0.5, q=2.0, gain=0.8)
    return with_reverb(x, rng, room, room_tau * 4, room_tau, length=length, lo=300, hi=10_000)


def snare(rng, tone_hz, tone_decay, noise_decay, noise_mix, lo, hi, room, length, drive_amt=1.3):
    t = t_axis(length)
    f = pitch_drop(length, tone_hz * 1.35, tone_hz, 0.012)
    body = sweep_sine(f) + 0.5 * sweep_sine(f * 1.6, 1.0)
    body *= exp_env(length, tone_decay)
    nz = band(noise(rng, length), lo, hi, slope=3) * attack_decay(length, 0.001, noise_decay)
    x = (1 - noise_mix) * body / np.max(np.abs(body)) + noise_mix * nz / np.max(np.abs(nz))
    x = drive(x, drive_amt) * (t >= 0)
    if room:
        return with_reverb(x, rng, room, 1.2, 0.25, length=length, lo=250, hi=8_000)
    return x


def metal(rng, length, scale, lo=6_500, hi=17_000):
    """The six-square metallic voice, a little detuned per sample, high-passed."""
    x = np.zeros(frames(length))
    for f in METAL:
        hz = f * scale * rng.uniform(0.985, 1.015)
        x += square(np.full(frames(length), hz), rng.uniform())
    return band(x, lo, hi)


def hat(rng, decay, length, scale=1.4, noise_mix=0.35, lo=7_000, stereo=False):
    m = metal(rng, length, scale, lo)
    nz = band(noise(rng, length), lo + 1_000, 18_000)
    x = (1 - noise_mix) * m / np.max(np.abs(m)) + noise_mix * nz / np.max(np.abs(nz))
    x *= attack_decay(length, 0.0005, decay)
    return widen(rng, x, 0.25) if stereo else x


def cymbal(rng, length, partials, f_lo, f_hi, decay, noise_mix, bell=0.0, attack_noise=0.5):
    """Many inharmonic sine partials with their own decays, different on each side, over
    high-passed noise: crashes and rides."""
    out = []
    for _ in range(2):
        t = t_axis(length)
        x = np.zeros_like(t)
        for f in np.exp(rng.uniform(np.log(f_lo), np.log(f_hi), partials)):
            d = decay * rng.uniform(0.3, 1.0)
            x += rng.uniform(0.3, 1.0) * np.sin(2 * np.pi * f * t + rng.uniform(0, 6.3)) * exp_env(length, d)
        x /= np.max(np.abs(x))
        nz = band(noise(rng, length), 4_000, 16_000) * exp_env(length, decay * 0.6)
        x = (1 - noise_mix) * x + noise_mix * nz / np.max(np.abs(nz))
        x += attack_noise * band(noise(rng, length), 2_000, 14_000) * exp_env(length, 0.012)
        if bell:
            for f in (f_lo * 0.62, f_lo * 0.95, f_lo * 1.43):
                x += bell * np.sin(2 * np.pi * f * t) * exp_env(length, decay * 0.5)
        out.append(band(x, 300, 18_000) * attack_decay(length, 0.0008, decay * 3))
    return np.stack(out)


def tom(rng, note, decay, length, bend=1.6):
    f = pitch_drop(length, midi_hz(note) * bend, midi_hz(note), 0.03)
    x = sweep_sine(f) * attack_decay(length, 0.001, decay)
    x += 0.25 * band(noise(rng, length), 200, 3_000) * exp_env(length, 0.01)
    return drive(x, 1.4)


def rim(rng, length):
    t = t_axis(length)
    x = band(noise(rng, length), 1_000, 6_000) * exp_env(length, 0.0015)
    x += 0.7 * np.sin(2 * np.pi * 1_720 * t) * exp_env(length, 0.012)
    x += 0.5 * np.sin(2 * np.pi * 480 * t) * exp_env(length, 0.02)
    return x


def cowbell(rng, length, scale=1.0):
    n = frames(length)
    x = square(np.full(n, 540 * scale), rng.uniform()) + square(np.full(n, 800 * scale), rng.uniform())
    x = band(x, 450, 4_000)
    return x * (0.6 * exp_env(length, 0.02) + 0.4 * exp_env(length, 0.18))


def shaker(rng, length, attack, decay, lo=5_000):
    return band(noise(rng, length), lo, 16_000) * attack_decay(length, attack, decay)


def block(rng, f, length, decay=0.03):
    t = t_axis(length)
    x = np.sin(2 * np.pi * f * t) + 0.4 * np.sin(2 * np.pi * f * 2.76 * t)
    x *= exp_env(length, decay)
    return x + 0.2 * band(noise(rng, length), 1_500, 8_000) * exp_env(length, 0.002)


def conga(rng, note, length, decay=0.16):
    f = pitch_drop(length, midi_hz(note) * 1.25, midi_hz(note), 0.008)
    x = sweep_sine(f) * attack_decay(length, 0.0008, decay)
    return x + 0.3 * band(noise(rng, length), 800, 5_000) * exp_env(length, 0.004)


def tambourine(rng, length):
    x = np.zeros(frames(length))
    for start in (0.0, 0.012, 0.03):
        x += metal(rng, length, 2.2, 6_000) * exp_env(length, 0.05, start=start) * rng.uniform(0.5, 1.0)
    return widen(rng, x, 0.3)


def snap(rng, length, centre, room):
    x = band(noise(rng, length), centre * 0.6, centre * 1.6) * exp_env(length, 0.004)
    x += 0.4 * band(noise(rng, length), 3_000, 12_000) * exp_env(length, 0.001)
    return with_reverb(x, rng, room, 0.5, 0.09, length=length, lo=600, hi=10_000)
