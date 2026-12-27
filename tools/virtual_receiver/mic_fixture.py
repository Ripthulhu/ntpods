"""Generate a synthetic mono reference and 1,600 AAC-ELD microphone access units."""

import argparse
from pathlib import Path
import struct
import subprocess
import wave

import numpy as np


# The microphone model presents 480 samples in 7.5 ms despite the 48 kHz ASC.
RATE = 64_000
ELD_HEADER = b"NPELD001" + struct.pack("<HH", 480, 4) + bytes.fromhex("f8e63000")


def stimulus() -> np.ndarray:
    t = np.arange(RATE) / RATE
    phase = 2 * np.pi * t
    fade = np.ones(RATE)
    ramp = np.sin(np.linspace(0, np.pi / 2, RATE // 100)) ** 2
    fade[:len(ramp)], fade[-len(ramp):] = ramp, ramp[::-1]

    def at_peak(signal, db):
        return signal * fade * (10 ** (db / 20) / np.max(np.abs(signal)))

    tone = np.sin(997 * phase)
    levels = [at_peak(tone, db) for db in (-12, -54, -1)]
    bands = sum(np.sin(f * phase) for f in (160, 500, 1300, 2600, 3400, 7000))

    # Modulate pitch around 135 Hz and emphasize different sets of harmonics.
    pitch = 135 * phase + 7 * np.sin(2 * phase)
    vowels = []
    for formants in ((730, 1100, 2450), (500, 1800, 2500), (300, 2250, 3000)):
        voice = np.sin(pitch)
        for harmonic in range(2, 26):
            weight = sum(np.exp(-0.5 * ((135 * harmonic - f) / 100) ** 2) for f in formants)
            voice += weight * np.sin(harmonic * pitch)
        vowels.append(at_peak(voice * (0.6 - 0.4 * np.cos(3 * phase)), -9))

    speech = np.concatenate(vowels)
    sweep = np.sin((100 + 3950 * t) * phase)
    signal = np.concatenate([*levels, at_peak(bands, -6), speech, speech / 100,
                             at_peak(sweep, -12), np.zeros(RATE)])
    return np.rint(signal * 32768).astype("<i2")


def generate(encoder: Path, folder: Path) -> None:
    pcm = stimulus().tobytes()
    encoded = subprocess.run([encoder.resolve(strict=True)], input=pcm,
                             stdout=subprocess.PIPE, check=True, timeout=60).stdout
    if not encoded.startswith(ELD_HEADER):
        raise ValueError("Expected 480-sample mono AAC-ELD")
    folder.mkdir(parents=True, exist_ok=False)
    with wave.open(str(folder / "mic.wav"), "wb") as wav:
        wav.setparams((1, 2, RATE, 0, "NONE", "not compressed"))
        wav.writeframes(pcm)
    (folder / "mic.eld").write_bytes(encoded)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", type=Path, required=True, help="fdk_mic_encode.exe")
    parser.add_argument("--out", type=Path, required=True, help="New directory for mic.wav and mic.eld")
    args = parser.parse_args()
    generate(args.encoder, args.out)
