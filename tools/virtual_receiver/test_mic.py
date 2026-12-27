import hashlib
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest

import numpy as np

from .mic import CASES, packets, read_units, run
from .mic_fixture import ELD_HEADER, generate


class MicrophoneTests(unittest.TestCase):
    def test_only_complete_mono_units_fit_the_wire(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / "mic.eld"
            for data in (b"", ELD_HEADER, ELD_HEADER[:-2] + b"\x50\0\2\0au",
                         ELD_HEADER + b"\x01", ELD_HEADER + b"\0\0", ELD_HEADER + b"\1\0x",
                         ELD_HEADER + b"\0\1" + bytes(256), ELD_HEADER + b"\2\0x"):
                path.write_bytes(data)
                with self.assertRaises(ValueError):
                    read_units(path)
            path.write_bytes(ELD_HEADER + b"\2\0au\xff\0" + bytes(255))
            self.assertEqual(read_units(path), [b"au", bytes(255)])

    def test_wire_includes_partial_final_group_and_preserves_existing_output(self):
        with tempfile.TemporaryDirectory() as name:
            path, out = Path(name) / "mic.eld", Path(name) / "trial"
            path.write_bytes(ELD_HEADER + b"\x02\x00au" * 5)
            with self.assertRaises(ValueError):
                run(path, out, "loss")
            self.assertFalse(out.exists())
            summary = run(path, out)
            header = bytes.fromhex("04 00 04 00 58 00 01 00") + bytes(14)
            first = b"".join(struct.pack("<IB", i, 2) + b"au" for i in range(4))
            expected = (struct.pack("<QH", 0, 50) + header + first +
                        struct.pack("<QH", 30000, 29) + header + b"\4\0\0\0\2au")
            self.assertEqual(summary["frames_sha256"], hashlib.sha256(expected).hexdigest())
            self.assertEqual(json.loads((out / "summary.json").read_text()), summary)
            with self.assertRaises(FileExistsError):
                run(path, out, "single")
            self.assertEqual((out / "mic.frames").read_bytes(), expected)

    def test_delivery_faults_do_not_retime_or_renumber_later_units(self):
        units = [bytes([i, i]) for i in range(32)]
        clean = list(packets(units, "clean"))
        self.assertEqual([t for t, _ in clean], list(range(0, 240000, 30000)))
        self.assertEqual([t for t, _ in packets(units, "single")], list(range(0, 240000, 7500)))
        self.assertEqual(list(packets(units, "loss")), clean[:4] + clean[5:])
        self.assertEqual(list(packets(units, "duplicate")),
                         clean[:5] + [(125000, clean[4][1])] + clean[5:])
        self.assertEqual(list(packets(units, "hold")),
                         clean[:4] + [(205000, data) for _, data in clean[4:7]] + clean[7:])
        self.assertEqual(list(packets(units, "gap")),
                         clean[:4] + [(t + 2000000, data) for t, data in clean[4:]])
        for case, damaged in (("malformed", clean[4][1][:-1]),
                              ("short", clean[4][1][:-3] + b"\x01\xff"),
                              ("corrupt", clean[4][1][:-3] + b"\x02\xff\xff")):
            self.assertEqual(list(packets(units, case)), clean[:4] + [(120000, damaged)] + clean[5:])

    @unittest.skipUnless(os.getenv("NTPODS_LAB_MIC_ENCODER") and os.getenv("NTPODS_LAB_MIC_DECODER"),
                         "Requires mono encoder and Windows microphone decoder")
    def test_windows_audio_recovers_after_each_fault(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            generate(Path(os.environ["NTPODS_LAB_MIC_ENCODER"]), root / "input")
            decoder = Path(os.environ["NTPODS_LAB_MIC_DECODER"])
            audio = {}
            for case in CASES:
                with self.subTest(case=case):
                    stats = run(root / "input/mic.eld", root / case, case, decoder)["decoder"]
                    self.assertEqual(stats["malformed"], int(case in ("malformed", "short")))
                    self.assertEqual(stats["decode_errors"], int(case == "corrupt"))
                    self.assertEqual(stats["resets"], int(case in ("gap", "malformed", "short", "corrupt")))
                    omitted = case in ("loss", "malformed", "short", "corrupt")
                    aus = 1596 if omitted else 1604 if case == "duplicate" else 1600
                    self.assertEqual(stats["decoded_aus"], aus)
                    self.assertEqual(stats["sample_rate"], 48000)
                    self.assertAlmostEqual(stats["samples"], aus * 360, delta=64)
                    audio[case] = np.fromfile(root / case / "mic.s16", "<i2")

            clean = audio["clean"]
            self.assertEqual(np.abs(np.fft.rfft(clean[:48000])).argmax(), 997)
            # Use the middle half-second of each 997 Hz probe. A limiter that
            # flattens peaks still passes a frequency or clipping check alone.
            phase = np.arange(24000) * (2 * np.pi * 997 / 48000)
            basis = np.column_stack((np.sin(phase), np.cos(phase)))
            for second in (0, 1, 2):
                start = second * 48000 + 12000
                tone = clean[start:start + len(phase)] / 32768.0
                fitted = basis @ np.linalg.lstsq(basis, tone, rcond=None)[0]
                self.assertLess(np.linalg.norm(tone - fitted), 0.01 * np.linalg.norm(fitted))
                if second == 1:  # The -54 dBFS input keeps the quiet speech boost.
                    self.assertAlmostEqual(np.max(abs(fitted)), 3 * 10 ** (-54 / 20), delta=0.0002)
            self.assertLess(int(clean.max()), 32767)
            self.assertGreater(int(clean.min()), -32768)
            self.assertGreater(np.std(clean[-94000:-50000]), 1000)  # Final sweep
            self.assertLess(np.std(clean[-24000:]), 1)  # Silence
            np.testing.assert_array_equal(audio["hold"], clean)
            np.testing.assert_array_equal(audio["single"], clean)
            np.testing.assert_array_equal(audio["malformed"], audio["corrupt"])
            np.testing.assert_array_equal(audio["short"], audio["malformed"])
            for case, pcm in audio.items():
                # Align by end to account for omitted/repeated SDUs and resampler restarts.
                np.testing.assert_array_equal(pcm[:5*48000], clean[:5*48000], err_msg=case)
                np.testing.assert_array_equal(pcm[-5*48000:], clean[-5*48000:], err_msg=case)
