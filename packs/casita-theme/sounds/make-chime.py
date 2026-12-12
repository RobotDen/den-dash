#!/usr/bin/env python3
"""Make casita's timer chime: three ascending notes (C5, E5, G5), each a marimba-like bar.

A struck bar sounds its fundamental plus overtones near 4x and 10x that die away much faster, so
each note here is those three decaying sine partials with a soft attack. Standard library only, and
deterministic: running it again writes the same bytes. Usage: python3 make-chime.py chime.wav
"""
import math
import struct
import sys
import wave

RATE = 22050
NOTES = [(523.25, 0.00), (659.25, 0.28), (783.99, 0.56)]  # (Hz, start s)
LENGTH = 1.6  # seconds
# (overtone ratio, level, decay per second)
PARTIALS = [(1.0, 1.0, 4.0), (3.93, 0.35, 14.0), (9.98, 0.12, 28.0)]
PEAK = 0.5  # of full scale: -6 dBFS, so the cue is warm, not loud


def sample(t):
    v = 0.0
    for freq, start in NOTES:
        dt = t - start
        if dt < 0:
            continue
        attack = min(1.0, dt / 0.004)
        for ratio, level, decay in PARTIALS:
            v += attack * level * math.exp(-decay * dt) * math.sin(2 * math.pi * freq * ratio * dt)
    return v


def main(path):
    n = int(RATE * LENGTH)
    raw = [sample(i / RATE) for i in range(n)]
    top = max(abs(x) for x in raw)
    # A gentle fade over the last 50 ms so the file ends at silence.
    fade = int(RATE * 0.05)
    frames = bytearray()
    for i, x in enumerate(raw):
        if i >= n - fade:
            x *= (n - i) / fade
        frames += struct.pack("<h", int(round(x / top * PEAK * 32767)))
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(bytes(frames))


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "chime.wav")
