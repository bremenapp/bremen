# Usage: python3 -I apps/shell/sounds/make.py
#
# Writes the two notification sounds next to this file, from nothing but sine
# waves, so they are Bremen's own: bremen-turn.wav, two rising notes for a task
# that needs the user, and bremen-done.wav, one lower note for a finished task.
# scripts/build-macos.sh copies them into the app's Resources, where macOS
# notifications look for a named sound.
import math
import struct
import wave
from pathlib import Path

RATE = 44100
PEAK = 0.25  # about -12 dBFS: heard, never loud.


def render(notes, seconds: float) -> bytes:
    """Each note is (start, frequency, length, ring) in seconds and hertz: a
    soft bell with a 6 ms rise, then an exponential fall over `ring`."""
    samples = [0.0] * int(RATE * seconds)
    for start, frequency, length, ring in notes:
        first = int(RATE * start)
        for i in range(int(RATE * length)):
            t = i / RATE
            envelope = min(1.0, t / 0.006) * math.exp(-t / ring)
            tone = math.sin(2 * math.pi * frequency * t) + 0.18 * math.sin(4 * math.pi * frequency * t)
            if first + i < len(samples):
                samples[first + i] += envelope * tone
    loudest = max(abs(s) for s in samples) or 1.0
    # The last 20 ms fade to silence so the file never ends on a click.
    tail = int(RATE * 0.02)
    for i in range(tail):
        samples[-1 - i] *= i / tail
    return b"".join(struct.pack("<h", round(s / loudest * PEAK * 32767)) for s in samples)


def write(name: str, notes, seconds: float) -> None:
    with wave.open(str(Path(__file__).with_name(name)), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes(render(notes, seconds))


# G5 then C6: up, as a question rises.
write("bremen-turn.wav", [(0.0, 784.0, 0.32, 0.09), (0.12, 1046.5, 0.42, 0.12)], 0.56)
# D5 alone, settling.
write("bremen-done.wav", [(0.0, 587.3, 0.6, 0.18)], 0.62)
