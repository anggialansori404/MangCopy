#!/usr/bin/env python3
"""Generate src-tauri/assets/completion.wav — MangCopy completion chime.

Two-tone sine chime (E6 -> A6) with exponential decay envelope,
22050 Hz mono 16-bit PCM, ~0.6 s. Bundled via include_bytes! and
played with PlaySoundW(SND_MEMORY) so the completion sound works
even when the Windows sound scheme has no Default Beep sound
(MessageBeep is silent then — the v0.9.0 "test sound" bug).

Regenerate: python3 scripts/generate_completion_sound.py
"""
import math
import struct
import wave
from pathlib import Path

SAMPLE_RATE = 22050
# (frequency Hz, start s, duration s, amplitude)
TONES = [(1318.51, 0.0, 0.35, 0.55), (1760.0, 0.14, 0.46, 0.5)]
TOTAL = 0.6

frames = []
for i in range(int(SAMPLE_RATE * TOTAL)):
    t = i / SAMPLE_RATE
    sample = 0.0
    for freq, start, dur, amp in TONES:
        if start <= t < start + dur:
            local = t - start
            envelope = math.exp(-4.5 * local) * min(1.0, local / 0.008)
            sample += amp * envelope * math.sin(2 * math.pi * freq * local)
    sample = max(-1.0, min(1.0, sample))
    frames.append(struct.pack("<h", int(sample * 32767)))

out = Path(__file__).resolve().parent.parent / "src-tauri" / "assets" / "completion.wav"
out.parent.mkdir(parents=True, exist_ok=True)
with wave.open(str(out), "wb") as wav:
    wav.setnchannels(1)
    wav.setsampwidth(2)
    wav.setframerate(SAMPLE_RATE)
    wav.writeframes(b"".join(frames))
print(f"wrote {out} ({out.stat().st_size} bytes)")
