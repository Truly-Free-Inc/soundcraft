"""Transition effects: risers, downlifters, impacts, white-noise sweeps and other vocal-free FX.
Lengths are in bars of 4/4 at the library tempo, so they land on the grid."""

import numpy as np

from drums import cymbal
from synth import (
    attack_decay,
    band,
    drive,
    exp_env,
    frames,
    noise,
    pitch_drop,
    saw,
    sweep_sine,
    svf,
    t_axis,
    widen,
    with_reverb,
)

BPM = 130


def bars(n):
    return n * 4 * 60.0 / BPM


def ramp(length, f0, f1, curve=1.0):
    """Exponential frequency glide from f0 to f1 Hz over `length` seconds; curve > 1 holds back."""
    u = np.linspace(0, 1, frames(length)) ** curve
    return f0 * (f1 / f0) ** u


def noise_riser(rng, n_bars, f0=300.0, f1=12_000.0, q=2.0, curve=1.6, stereo=False):
    length = bars(n_bars)
    x = svf(noise(rng, length), ramp(length, f0, f1, curve), q=q, mode="bp")
    x *= np.linspace(0, 1, len(x)) ** 2.0
    return widen(rng, x, 0.35) if stereo else x


def synth_riser(rng, n_bars, note_hz=110.0, octaves=2.0, voices=5, stereo=True):
    """Detuned saws gliding up `octaves`, through a low-pass that opens as they rise."""
    length = bars(n_bars)
    glide = ramp(length, note_hz, note_hz * 2**octaves, 1.4)
    x = np.zeros(frames(length))
    for _ in range(voices):
        x += saw(glide * rng.uniform(0.992, 1.008), rng.uniform())
    x = svf(x / voices, ramp(length, 400, 9_000, 1.2), q=1.2, mode="lp")
    x *= np.linspace(0, 1, len(x)) ** 1.5
    return widen(rng, x, 0.3) if stereo else x


def downlifter(rng, n_bars, f0=10_000.0, f1=150.0, tone=0.0):
    length = bars(n_bars)
    x = svf(noise(rng, length), ramp(length, f0, f1, 0.6), q=1.5, mode="bp")
    if tone:
        x += tone * sweep_sine(ramp(length, 900, 60, 0.5))
    x *= np.linspace(1, 0, len(x)) ** 1.8 * attack_decay(length, 0.004, 100)
    return x


def impact(rng, length, f_start=140.0, f_end=32.0, tau=0.35, decay=0.9, noise_mix=0.5, room=0.6):
    """A sub drop under a noise burst, into a large room: the downbeat hit after a build."""
    sub = sweep_sine(pitch_drop(length, f_start, f_end, tau)) * attack_decay(length, 0.002, decay)
    burst = band(noise(rng, length), 60, 5_000) * exp_env(length, 0.06)
    x = drive(sub + noise_mix * burst / np.max(np.abs(burst)), 2.0)
    return with_reverb(x, rng, room, length, length / 4, length=length, lo=40, hi=4_000, predelay=0.02)


def noise_sweep(rng, n_bars, up=True, q=0.9):
    length = bars(n_bars)
    f = ramp(length, 200, 16_000, 1.3) if up else ramp(length, 16_000, 200, 0.7)
    x = svf(noise(rng, length), f, q=q, mode="lp")
    env = np.linspace(0.15, 1, len(x)) ** 1.5 if up else np.linspace(1, 0, len(x)) ** 1.3
    return x * env


def zap(rng, length, f0, f1, tau):
    x = sweep_sine(pitch_drop(length, f0, f1, tau)) * exp_env(length, length / 4)
    return drive(x + 0.3 * saw(pitch_drop(length, f0, f1, tau)) * exp_env(length, length / 5), 1.5)


def reverse_cymbal(rng, length):
    c = cymbal(rng, length, 50, 3_000, 15_000, length / 2.5, 0.4)
    return c[:, ::-1] * np.linspace(0.0, 1.0, c.shape[1]) ** 0.5


def noise_hit(rng, length, room=0.8):
    x = band(noise(rng, length), 400, 12_000) * attack_decay(length, 0.001, 0.08)
    return with_reverb(x, rng, room, length, length / 5, length=length)


def tape_stop(rng, length, hz=220.0):
    """A saw chord slowing to a stop."""
    t = t_axis(length)
    slow = np.clip(1 - t / length, 0, 1) ** 1.5
    x = sum(saw(hz * r * slow, rng.uniform()) for r in (1.0, 1.5, 2.0))
    x = band(x, 40, 6_000)
    return widen(rng, x * np.clip(slow * 1.5, 0, 1), 0.3)


def sub_drop(rng, length, f_start=90.0, f_end=28.0):
    del rng
    return sweep_sine(pitch_drop(length, f_start, f_end, length / 3)) * attack_decay(length, 0.003, length / 2.5)

