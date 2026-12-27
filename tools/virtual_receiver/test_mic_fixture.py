import os
from pathlib import Path
import subprocess
import tempfile
import unittest
import wave

import numpy as np

from .mic import read_units
from .mic_fixture import RATE, generate, stimulus


class MicFixtureTests(unittest.TestCase):
    def test_pitch_levels_bands_and_silence(self):
        pcm = stimulus()
        np.testing.assert_array_equal(pcm, stimulus())
        self.assertEqual(pcm.dtype, np.dtype("<i2"))
        seconds = pcm.reshape(12, 64000) / 32768
        peaks = np.max(np.abs(seconds), axis=1)
        np.testing.assert_allclose(20 * np.log10(peaks[:-1]),
                                   [-12, -54, -1, -6, -9, -9, -9, -49, -49, -49, -12], atol=0.1)
        self.assertEqual(peaks[-1], 0)
        spectra = np.abs(np.fft.rfft(seconds, axis=1))
        np.testing.assert_array_equal(spectra[:3].argmax(axis=1), [997] * 3)
        np.testing.assert_array_equal(np.sort(spectra[3].argsort()[-6:]),
                                      [160, 500, 1300, 2600, 3400, 7000])
        for vowel, center in zip(spectra[4:7], (730, 500, 300)):
            self.assertGreater(np.linalg.norm(vowel[center-115:center+115]), 0.35 * np.linalg.norm(vowel))
        np.testing.assert_allclose(seconds[4:7] / 100, seconds[7:10], atol=1 / 32768)
        sweep = seconds[10].reshape(10, -1)
        frequency = np.abs(np.fft.rfft(sweep * np.hanning(sweep.shape[1]), n=RATE)).argmax(axis=1)
        np.testing.assert_allclose(frequency, 495 + 790 * np.arange(10), atol=2)

    @unittest.skipUnless(os.getenv("NTPODS_LAB_MIC_ENCODER") and os.getenv("NTPODS_LAB_DECODER"),
                         "Requires mono encoder and lab decoder")
    def test_mono_round_trip_and_truncated_pcm(self):
        encoder = Path(os.environ["NTPODS_LAB_MIC_ENCODER"])
        decoder = Path(os.environ["NTPODS_LAB_DECODER"])
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "fixture"
            generate(encoder, folder)
            source, decoded = folder / "mic.eld", folder / "mic.f32"
            self.assertEqual(len(read_units(source)), 1600)
            with wave.open(str(folder / "mic.wav")) as wav:
                self.assertEqual(wav.getparams()[:4], (1, 2, 64000, 768000))
                reference = np.frombuffer(wav.readframes(wav.getnframes()), "<i2") / 32768
            subprocess.run([decoder, source, decoded], check=True, timeout=60)
            output = np.fromfile(decoded, "<f4")
            self.assertEqual(output.size, reference.size)
            self.assertLess(np.max(np.abs(output)), 1.0)
            # Align FDK's 240-sample delay, then compare each level independently.
            ref = reference[:11*RATE].reshape(11, RATE)
            trial = output[240:240+11*RATE].reshape(11, RATE)
            error = np.linalg.norm(trial - ref, axis=1) / np.linalg.norm(ref, axis=1)
            self.assertLess(np.max(error), 0.03)
            self.assertLess(np.max(np.abs(output[-RATE//2:])), 1 / 32768)
            for length in (0, 961):
                bad = subprocess.run([encoder], input=bytes(length), capture_output=True, timeout=10)
                self.assertNotEqual(bad.returncode, 0)
