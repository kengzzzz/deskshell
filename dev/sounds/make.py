#!/usr/bin/env python3
"""Writes the event sounds as 48 kHz mono 16 bit WAV files: make.py OUT_DIR [NAME...]"""

import math
import random
import struct
import sys
import wave
from pathlib import Path

RATE = 48_000
PEAK = 0.7
ATTACK = 0.002
RELEASE = 0.12
ROOM = 0.16

# Each partial is its multiple of the note, its level and how fast it dies away.
GLASS = [(1, 1, 5), (2.01, 0.35, 7), (2.76, 0.45, 9), (5.40, 0.22, 16), (8.93, 0.10, 30)]
HARD_GLASS = [(1, 1, 5), (2.01, 0.7, 7), (2.76, 0.9, 9), (4.10, 0.6, 12), (5.40, 0.5, 16)]
PIANO = [(1, 1, 4.5), (2, 0.55, 6), (3, 0.28, 8), (4, 0.20, 10), (7, 0.08, 20), (14, 0.05, 40)]

# Each sound is its length and its notes: start, frequency, level, instrument.
SOUNDS = {
    # The UPS needs the user now: hard glass, three fast strikes, twice.
    "alert": (0.98, [(start, 1661, 1.0, HARD_GLASS) for start in (0.00, 0.10, 0.20, 0.45, 0.55, 0.65)]),
    # A key waits for a touch: one glass ping.
    "attention": (0.95, [(0.00, 1661, 1.0, GLASS), (0.00, 830, 0.35, PIANO)]),
}


def strike(samples, start, freq, level, partials):
    first = int(start * RATE)
    for multiple, part, decay in partials:
        step = math.tau * freq * multiple / RATE
        if freq * multiple > 16_000:
            continue
        for i in range(len(samples) - first):
            t = i / RATE
            fade = math.exp(-decay * t)
            if fade < 0.0005:
                break
            samples[first + i] += level * part * fade * math.sin(step * i) * min(1, t / ATTACK)


def room(samples):
    """A few short echoes, so the sound does not stop dry."""
    rng = random.Random(7)
    wet = samples[:]
    for ms in (11, 17, 23, 31, 43, 59, 79, 101):
        delay, gain = ms * RATE // 1000, ROOM * math.exp(-ms / 60) * rng.choice((1, -1)) * 2
        for i in range(delay, len(samples)):
            wet[i] += samples[i - delay] * gain
    return wet


def write(path, length, notes):
    samples = [0.0] * int(length * RATE)
    for each in notes:
        strike(samples, *each)
    samples = room(samples)
    top = max(map(abs, samples))
    # Rounds off the first hit, so the rest can be louder at the same peak.
    samples = [math.tanh(1.6 * s / top) for s in samples]
    scale = PEAK * 32767 / max(map(abs, samples))
    last = len(samples) - 1
    for i, s in enumerate(samples):
        edge = min(1, i / (ATTACK * RATE), (last - i) / (RELEASE * RATE))
        samples[i] = round(s * scale * (0.5 - 0.5 * math.cos(math.pi * edge)))
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes(struct.pack(f"<{len(samples)}h", *samples))


out = Path(sys.argv[1])
for name in sys.argv[2:] or SOUNDS:
    write(out / f"{name}.wav", *SOUNDS[name])
