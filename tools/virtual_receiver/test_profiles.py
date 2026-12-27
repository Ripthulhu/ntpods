"""Verify the synthetic source and external RTP paths use the same receiver."""
import contextlib
import io
import os
from pathlib import Path
import struct
import tempfile
import unittest

import numpy as np

from .__main__ import parse_args, run, timing
from .sender import _pcm, generate, read_packets
from .timeline import fixed_game


def options(*args):
    return parse_args(["--decoder", "decode.exe", *args])[1]


def framed(packets):
    return b"".join(struct.pack("<H", len(packet)) + packet for packet in packets)


class ProfileTests(unittest.TestCase):
    def test_existing_trace_or_audio_is_never_replaced_or_reused(self):
        for filename in ("timeline.csv", "summary.json", "clean.f32", "trial.f32", "projected.f32"):
            with self.subTest(filename=filename), tempfile.TemporaryDirectory() as name:
                folder = Path(name)
                existing = folder / filename
                existing.write_bytes(b"send_us\n0\n10000\n")
                args = options("--encoder", "worker", "--trace", str(existing), "--out", name)
                with self.assertRaisesRegex(ValueError, "fresh output"):
                    run(args, folder)
                self.assertEqual(list(folder.iterdir()), [existing])
                self.assertEqual(existing.read_bytes(), b"send_us\n0\n10000\n")

    @unittest.skipUnless(os.getenv("NTPODS_ELD_ENCODER") and os.getenv("NTPODS_LAB_DECODER"),
                         "Requires encoder and offline lab decoder")
    def test_short_trace_cannot_count_primer_beyond_the_run(self):
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            trace = folder / "send.csv"
            trace.write_text("send_us\n0\n10000\n20000\n")
            args = options("--encoder", os.environ["NTPODS_ELD_ENCODER"], "--mode", "normal",
                           "--prime", "--trace", str(trace))
            args.decoder = Path(os.environ["NTPODS_LAB_DECODER"])
            self.assertEqual(run(args, folder)["silent_primer_aus"], 3)

    def test_game60_is_default_and_only_corrects_once(self):
        send, info = timing(options("--encoder", "worker", "--report-ms", "140"))
        self.assertEqual(info["target_ms"], 60)
        self.assertEqual(info["initial_reserve_us"], 130_000)
        self.assertEqual(info["applied_shift_us"], 70_000)
        self.assertEqual((send[-1], send[-1]-send[-2]), (12_060_000, 10_000))
        for report, delta in [(60, 0), (50, -10), (49, -1), (70, 10), (71, 1), (570, 500)]:
            with self.subTest(report=report):
                self.assertEqual(fixed_game(650, report)[1], delta*1000)
        for report in (0, 571):
            with self.assertRaises(ValueError):
                fixed_game(650, report)
        with self.assertRaises(ValueError):
            fixed_game(100, 100, 15)

    def test_normal_uses_nominal_clock_and_longer_primer(self):
        send, info = timing(options("--encoder", "worker", "--mode", "normal"))
        self.assertIsNone(info["target_ms"])
        self.assertEqual(info["initial_reserve_us"], 150_000)
        self.assertIsNone(info["input_report_ms"])
        np.testing.assert_array_equal(send, np.arange(1200)*10_000)
        _, pcm = _pcm(1, prime=True, normal=True)
        self.assertEqual(pcm[:4800*8], bytes(4800*8))
        self.assertEqual(pcm[4800*8:], list(_pcm(1))[1][4800*8:])

    def test_trace_or_external_input_never_gets_an_extra_clock_change(self):
        send, setup = timing(options("--packets", "frames"), 1200)
        self.assertEqual(send[-1], 11_990_000)
        self.assertEqual(setup["initial_reserve_us"], 60_000)
        with tempfile.TemporaryDirectory() as name:
            trace = Path(name)/"host.csv"
            trace.write_text("send_us\n0\n11000\n22000\n")
            args = options("--packets", "frames", "--trace", str(trace), "--reserve-ms", "62")
            send, setup = timing(args, 3)
            self.assertEqual(send.tolist(), [0, 11000, 22000])
            self.assertEqual(setup["initial_reserve_us"], 62_000)
            self.assertEqual(setup["scheduled_shift_us"], 0)
            with self.assertRaises(ValueError):
                timing(args, 4)
        for extra in (["--report-ms", "140"], ["--seconds", "12"], ["--signal", "band"],
                      ["--prime"], ["--encoder", "worker"]):
            with self.subTest(extra=extra), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                options("--packets", "frames", *extra)

    def test_external_packets_validate_offsets_wrap_and_payload_boundaries(self):
        # Start near all three wraps with independent wire and AU sequence numbers.
        packets = [struct.pack(">HHIIHHc", 0x8060, (65534+i)&65535, (0xffffff00+480*i)&0xffffffff,
                               42, 0xb000 | ((4095+i)&4095), 0x1001, b"x") for i in range(3)]
        valid = framed(packets)
        with tempfile.TemporaryDirectory() as name:
            path = Path(name)/"source.frames"
            path.write_bytes(valid)
            self.assertEqual(read_packets(path), packets)
            for damaged in (b"", valid[:19], valid[:-1], valid+b"x", b"\x00\x00", b"\x52\x01"):
                path.write_bytes(damaged)
                with self.assertRaises(ValueError):
                    read_packets(path)
            for offset in range(16):
                malformed = bytearray(valid)
                malformed[19+2+offset] ^= 1
                path.write_bytes(malformed)
                with self.subTest(offset=offset), self.assertRaises(ValueError):
                    read_packets(path)

    @unittest.skipUnless(os.getenv("NTPODS_ELD_ENCODER") and os.getenv("NTPODS_LAB_DECODER"),
                         "Requires encoder and offline lab decoder")
    def test_same_packets_and_same_hold_different_reserve(self):
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            _, packets = generate(Path(os.environ["NTPODS_ELD_ENCODER"]), folder, 1, "band")
            fixture = folder/"source.frames"
            fixture.write_bytes(framed(packets[:-1]))
            for mode, delay, late in [("normal",85000,0), ("game60",55000,0),
                                       ("game60",85000,3), ("game30",55000,3)]:
                args = options("--packets", str(fixture), "--mode", mode, "--hold", f"left:25:{delay}")
                args.decoder = Path(os.environ["NTPODS_LAB_DECODER"])
                result = run(args, folder)
                self.assertEqual(result["ears"]["left"]["late"], late)
                self.assertEqual(result["ears"]["right"]["late"], 0)
                self.assertEqual(result["aligned_pcm"]["stereo"]["different_actions"], late)
                self.assertEqual(result["aligned_pcm"]["changed_frames"] > 0, bool(late))
