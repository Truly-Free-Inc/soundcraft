"""Signal building blocks for the sample library: oscillators, envelopes, filters, a convolution
reverb and a little saturation. Pure numpy; every random choice comes from the generator passed in,
so a sample depends only on its own seed."""

import numpy as np

SR = 48_000


def frames(secs):
    return int(round(secs * SR))


def t_axis(secs):
    return np.arange(frames(secs)) / SR


def midi_hz(note):
    return 440.0 * 2.0 ** ((note - 69) / 12.0)


def exp_env(secs, tau, start=0.0):
    """1 at `start` seconds (0 before), decaying with time constant `tau` seconds."""
    t = t_axis(secs) - start
    return np.where(t < 0, 0.0, np.exp(-np.maximum(t, 0) / tau))


def attack_decay(secs, attack, tau):
    t = t_axis(secs)
    rise = np.clip(t / max(attack, 1e-6), 0, 1)
    return rise * np.exp(-np.maximum(t - attack, 0) / tau)


def fade_out(x, secs):
    n = min(frames(secs), len(x))
    if n > 0:
        x = x.copy()
        x[-n:] *= np.cos(np.linspace(0, np.pi / 2, n)) ** 2
    return x


def sweep_sine(freq, phase0=0.0):
    """A sine whose frequency follows the array `freq` (Hz per sample)."""
    return np.sin(phase0 + 2 * np.pi * np.cumsum(freq) / SR)


def pitch_drop(secs, f_start, f_end, tau):
    t = t_axis(secs)
    return f_end + (f_start - f_end) * np.exp(-t / tau)


def saw(freq, phase0=0.0):
    ph = (phase0 + np.cumsum(freq) / SR) % 1.0
    return 2.0 * ph - 1.0


def square(freq, phase0=0.0):
    ph = (phase0 + np.cumsum(freq) / SR) % 1.0
    return np.where(ph < 0.5, 1.0, -1.0)


def noise(rng, secs):
    return rng.standard_normal(frames(secs))


def _shape(n, lo, hi, slope):
    """A smooth band-pass magnitude over rfft bins: `slope` octaves per 12 dB-ish rolloff."""
    f = np.fft.rfftfreq(n, 1 / SR)
    f = np.maximum(f, 1e-3)
    g = np.ones_like(f)
    if lo:
        g *= 1.0 / np.sqrt(1.0 + (lo / f) ** (2 * slope))
    if hi:
        g *= 1.0 / np.sqrt(1.0 + (f / hi) ** (2 * slope))
    return g


def band(x, lo=None, hi=None, slope=2):
    """Static zero-phase filter in the frequency domain: high-pass at `lo`, low-pass at `hi`."""
    n = len(x)
    if n == 0:
        return x
    m = 1 << int(np.ceil(np.log2(n * 2)))
    spec = np.fft.rfft(x, m) * _shape(m, lo, hi, slope)
    return np.fft.irfft(spec, m)[:n]


def peak_band(x, centre, q=1.5, gain=1.0):
    """Adds a resonant bump at `centre` Hz on top of the signal."""
    lo, hi = centre / (1 + 1 / q), centre * (1 + 1 / q)
    return x + gain * band(x, lo, hi, slope=2)


def svf(x, cutoff, q=0.7, mode="lp"):
    """Time-varying state-variable filter (Chamberlin, 2x oversampled). `cutoff` is Hz per sample
    or a constant. Slow (a Python loop): used only for sweeps."""
    cutoff = np.broadcast_to(np.asarray(cutoff, dtype=float), x.shape)
    f = 2 * np.sin(np.pi * np.minimum(cutoff, SR * 0.2) / (2 * SR))
    damp = 1.0 / q
    low = bandp = 0.0
    out = np.empty_like(x)
    pick = {"lp": 0, "bp": 1, "hp": 2}[mode]
    for i in range(len(x)):
        fi = f[i]
        xi = x[i]
        for _ in range(2):
            low += fi * bandp
            high = xi - low - damp * bandp
            bandp += fi * high
        out[i] = (low, bandp, high)[pick]
    return out


def drive(x, amount):
    """tanh saturation, level-compensated so a quiet input keeps its level."""
    return np.tanh(x * amount) / np.tanh(amount)


def reverb_ir(rng, secs, tau, stereo=True, lo=200.0, hi=9_000.0, predelay=0.0):
    """An exponentially decaying noise impulse response, decorrelated left and right."""
    chans = []
    for _ in range(2 if stereo else 1):
        ir = noise(rng, secs) * exp_env(secs, tau)
        ir = band(ir, lo, hi)
        if predelay:
            ir = np.concatenate([np.zeros(frames(predelay)), ir])
        chans.append(ir / np.sqrt(np.sum(ir**2) + 1e-12))
    return chans


def convolve(x, ir):
    n = len(x) + len(ir) - 1
    m = 1 << int(np.ceil(np.log2(n)))
    return np.fft.irfft(np.fft.rfft(x, m) * np.fft.rfft(ir, m), m)[:n]


def with_reverb(dry, rng, wet, secs, tau, length=None, lo=200.0, hi=9_000.0, predelay=0.01):
    """Mono `dry` into a stereo pair: dry centred plus a decorrelated reverb tail. The result has
    `length` seconds (default: the dry length plus the tail)."""
    irs = reverb_ir(rng, secs, tau, True, lo, hi, predelay)
    n = frames(length) if length else len(dry) + max(len(i) for i in irs)
    out = []
    for ir in irs:
        w = convolve(dry, ir)
        ch = np.zeros(n)
        ch[: min(n, len(dry))] += dry[:n]
        ch[: min(n, len(w))] += wet * w[:n] * 0.25
        out.append(ch)
    return np.stack(out)


def widen(rng, x, amount=0.3, secs=0.012):
    """Mono to stereo with a short decorrelating noise filter per side."""
    out = []
    for _ in range(2):
        ir = noise(rng, secs) * exp_env(secs, secs / 4)
        ir /= np.sqrt(np.sum(ir**2))
        w = convolve(x, ir)[: len(x)]
        out.append(x + amount * w)
    return np.stack(out)


def mix(*parts):
    """Sum mono (n,) and stereo (2, n) parts of any length, padding with silence."""
    stereo = any(p.ndim == 2 for p in parts)
    n = max(p.shape[-1] for p in parts)
    out = np.zeros((2, n) if stereo else n)
    for p in parts:
        if stereo and p.ndim == 1:
            out[:, : len(p)] += p
        else:
            out[..., : p.shape[-1]] += p
    return out


def place(dst, src, at):
    """Adds `src` (mono or stereo) into `dst` from frame `at`, clipped to `dst`'s length."""
    n = min(src.shape[-1], dst.shape[-1] - at)
    if n > 0:
        if dst.ndim == 2 and src.ndim == 1:
            dst[:, at : at + n] += src[:n]
        else:
            dst[..., at : at + n] += src[..., :n]


def finish(x, tail=0.005, gate_db=-70.0):
    """Trims trailing near-silence and fades the very end."""
    level = np.max(np.abs(x), axis=0) if x.ndim == 2 else np.abs(x)
    peak = level.max() if level.size else 0.0
    if peak > 0:
        loud = np.nonzero(level > peak * 10 ** (gate_db / 20))[0]
        end = min(level.size, loud[-1] + frames(0.01)) if loud.size else level.size
        x = x[..., :end]
    if x.ndim == 2:
        return np.stack([fade_out(c, tail) for c in x])
    return fade_out(x, tail)
