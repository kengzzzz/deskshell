#!/usr/bin/env python3
"""Writes the event sounds as 48 kHz mono 16 bit WAV files: make.py OUT_DIR [NAME...]"""

import math
import struct
import sys
import wave
from pathlib import Path

RATE = 48_000
PEAK = 0.28
ATTACK = 0.006
RELEASE = 0.03

# Each note is start, length, frequency, how fast it dies away (0 holds it).
SOUNDS = {
    "alert-a": [(0.00, 0.30, 880, 4), (0.26, 0.50, 659, 5)],
    "alert-b": [(0.00, 0.16, 784, 3), (0.20, 0.16, 784, 3), (0.40, 0.42, 784, 6)],
    "alert-c": [(0.00, 0.22, 1047, 5), (0.18, 0.22, 831, 5), (0.36, 0.50, 698, 5)],
    "attention-a": [(0.00, 0.45, 1175, 9)],
    "attention-b": [(0.00, 0.18, 784, 8), (0.12, 0.40, 1047, 9)],
    "attention-c": [(0.00, 0.14, 988, 14), (0.15, 0.34, 988, 11)],
}


def note(samples, start, length, freq, decay):
    first, count = int(start * RATE), int(length * RATE)
    for i in range(count):
        t = i / RATE
        edge = min(1, t / ATTACK, (length - t) / RELEASE)
        edge = 0.5 - 0.5 * math.cos(math.pi * edge)
        tone = math.sin(math.tau * freq * t) + 0.18 * math.sin(2 * math.tau * freq * t)
        samples[first + i] += tone * edge * math.exp(-decay * t)


def write(path, notes):
    samples = [0.0] * int(max(start + length for start, length, *_ in notes) * RATE)
    for each in notes:
        note(samples, *each)
    scale = PEAK * 32767 / max(map(abs, samples))
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes(struct.pack(f"<{len(samples)}h", *(round(s * scale) for s in samples)))


out = Path(sys.argv[1])
for name in sys.argv[2:] or SOUNDS:
    write(out / f"{name}.wav", SOUNDS[name])
