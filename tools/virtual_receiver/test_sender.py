import os
from pathlib import Path
import struct
import tempfile
import unittest

import numpy as np

if __package__:
    from . import sender
else:
    import sender


class SenderTests(unittest.TestCase):
    def test_centered_stereo_repeats(self):
        header, first, second = sender._pcm(2)
        self.assertEqual(header, b"NPF32001" + struct.pack("<IHH", 48000, 2, 480))
        self.assertEqual(first, list(sender._pcm(1))[1])
        self.assertNotEqual(first, second)
        left, right = np.frombuffer(first, "<f4").reshape(48000, 2).T
        ratio = np.std(left - right) / np.std(left + right)
        self.assertAlmostEqual(ratio, 0.075, places=2)

    def test_short_primer_preserves_timing_and_later_input(self):
        _, start, rest = sender._pcm(2, "band", prime=True)
        _, original, tail = sender._pcm(2, "band")
        self.assertEqual(start, bytes(960*8)+original[960*8:])
        self.assertEqual(rest, tail)

    def test_rejects_bad_durations_before_build(self):
        for seconds in (0, -1, 0.5, True):
            with self.subTest(seconds=seconds), self.assertRaises(ValueError):
                sender.generate(Path(), Path(), seconds)

    def test_identical_channels_and_band_limits(self):
        for signal in ("mono", "band"):
            _, a, b = sender._pcm(2,signal)
            left,right = np.frombuffer(a+b,"<f4").reshape(-1,2).T
            np.testing.assert_array_equal(left,right)
            self.assertGreater(np.std(left),.01)
            if signal == "band":
                power = np.abs(np.fft.rfft(left[48000:]*np.hanning(48000)))**2
                self.assertGreater(power[200:3600].sum()/power.sum(),0.999)

    def test_frame_and_packet_validation(self):
        encoded = sender.ELD_HEADER + b"\x01\x00x" * 101
        wire = b"".join(struct.pack(">HHIIHHc", 0x8060, i, 480 * i, 0x11223344,
                                    0xb001 + i, 0x1001, b"x") for i in range(101))
        self.assertEqual(len(sender._packets(encoded, wire, 1)), 101)
        with self.assertRaisesRegex(ValueError, "including drain"):
            sender._packets(encoded[:-3], wire[:-17], 1)
        for damaged in (encoded[:-1], encoded[:-2], encoded[:-3] + b"\x00\x00",
                        encoded[:-3] + struct.pack("<H", 322) + bytes(322)):
            with self.assertRaisesRegex(ValueError, "length"):
                sender._packets(damaged, wire, 1)
        for damaged in (wire[:-1], wire[:-1] + b"y", b"\x00" + wire[1:], wire + b"x"):
            with self.assertRaises(ValueError):
                sender._packets(encoded, damaged, 1)

    @unittest.skipUnless(os.getenv("NTPODS_ELD_ENCODER"), "Set NTPODS_ELD_ENCODER for integration")
    def test_packaged_encoder_and_production_writer(self):
        encoder = Path(os.environ["NTPODS_ELD_ENCODER"])
        with tempfile.TemporaryDirectory() as name:
            encoded, packets = sender.generate(encoder, Path(name), 1)
            self.assertEqual(list(Path(name).iterdir()), [])
        self.assertEqual(len(packets), 101)
        self.assertEqual(packets[0][:14].hex(), "806000000000000011223344b001")
        self.assertEqual(packets[-1][4:8], struct.pack(">I", 48000))
        recovered = b"".join(struct.pack("<H", len(p) - 16) + p[16:] for p in packets)
        self.assertEqual(encoded, sender.ELD_HEADER + recovered)


if __name__ == "__main__":
    unittest.main()
