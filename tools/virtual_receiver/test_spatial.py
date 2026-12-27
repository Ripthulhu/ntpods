"""Check speaker direction after binaural rendering, AAC-ELD and per-ear playout."""
import ctypes as ct
import math
import os
from pathlib import Path
import tempfile
import unittest

import numpy as np

from . import sender
from .__main__ import parse_args, timing
from .receiver import frame_stats, playback
from .timeline import CODED, Fault, decisions, schedule


BLOCK = 240
SAMPLES = 19200  # 400 ms per speaker or pose


def probes(mask):
    # Positive yaw turns the head right, moving a stationary center source left.
    for channel in range(mask.bit_count()):
        if channel == 3:
            yield channel, 90, 0  # Direct bass stays centered.
        elif channel != 2:
            yield channel, 0, 1 if channel % 2 == 0 else -1
    center = slice(None) if mask == 3 else 2
    for yaw, side in [(0, 0), (45, 1), (-45, -1), (None, 0)]:
        yield center, yaw, side


def render(dll, mask, noise):
    channels = mask.bit_count()
    source_type = np.ctypeslib.ndpointer(np.float32, shape=(BLOCK, channels), flags="C_CONTIGUOUS")
    output_type = np.ctypeslib.ndpointer(np.float32, shape=(BLOCK, 2), flags="C_CONTIGUOUS")
    dll.ntpods_spatial_render.argtypes = [ct.c_void_p, source_type, output_type, ct.POINTER(ct.c_float)]
    handle = dll.ntpods_spatial_create(channels, mask, 0)
    if not handle:
        raise RuntimeError(f"Could not create renderer for {mask:#x}")
    try:
        for channel, yaw, _ in probes(mask):
            source = np.zeros((SAMPLES, channels), np.float32)
            source.T[channel] = noise
            stereo = np.empty((SAMPLES, 2), np.float32)
            angle = math.radians(yaw or 0) / 2
            pose = None if yaw is None else (ct.c_float * 4)(0, math.sin(angle), 0, math.cos(angle))
            for i in range(0, SAMPLES, BLOCK):
                block = slice(i, i + BLOCK)
                if dll.ntpods_spatial_render(handle, source[block], stereo[block], pose) != 1:
                    raise RuntimeError(f"Render failed for {mask:#x}, channel {channel}, yaw {yaw}")
            yield stereo
    finally:
        dll.ntpods_spatial_destroy(handle)


class SpatialTests(unittest.TestCase):
    @unittest.skipUnless(all(os.getenv(k) for k in (
        "NTPODS_SPATIAL_TEST_DIR", "NTPODS_ELD_ENCODER", "NTPODS_LAB_DECODER")),
        "Requires spatial DLLs, encoder and offline lab decoder")
    def test_speaker_and_yaw_balance_after_decode(self):
        dll = ct.CDLL(str(Path(os.environ["NTPODS_SPATIAL_TEST_DIR"]).resolve() / "ntpods_spatial.dll"))
        self.assertEqual(dll.ntpods_spatial_version(), 1)
        dll.ntpods_spatial_create.argtypes = [ct.c_uint32] * 3
        dll.ntpods_spatial_create.restype = ct.c_void_p
        dll.ntpods_spatial_destroy.argtypes = [ct.c_void_p]
        dll.ntpods_spatial_destroy.restype = None

        masks = (3, 0x3f, 0x60f, 0x63f)
        cases = [(mask, *p) for mask in masks for p in probes(mask)]
        _, band = sender._pcm(1, "band")
        noise = np.frombuffer(band, "<f4").reshape(-1, 2)[:SAMPLES, 0]
        stereo = np.concatenate([s for mask in masks for s in render(dll, mask, noise)])
        seconds, remainder = divmod(len(stereo), 48000)
        self.assertEqual(remainder, 0)
        encoder = Path(os.environ["NTPODS_ELD_ENCODER"])
        decoder = Path(os.environ["NTPODS_LAB_DECODER"])
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            _, packets = sender._encode(encoder, folder, seconds, [sender.PCM_HEADER, stereo.tobytes()])
            for mode, missed in [("normal", []), ("game60", [160, 161, 162])]:
                args = parse_args(["--mode", mode, "--seconds", str(seconds),
                                   "--encoder", str(encoder), "--decoder", str(decoder)])[1]
                send, setup = timing(args)
                faults = [Fault("hold", "left", 160, 85000)]
                left, right = [decisions(schedule(send, ear, setup["initial_reserve_us"], faults=faults))
                               for ear in ("left", "right")]
                self.assertTrue((right == CODED).all())
                self.assertEqual(np.flatnonzero(left != CODED).tolist(), missed)
                output = playback(decoder, folder, packets[:-1], left, right)
                centered = {}
                for case, segment in zip(cases, output.reshape(-1, SAMPLES, 2), strict=True):
                    mask, channel, yaw, side = case
                    with self.subTest(mode=mode, mask=hex(mask), channel=channel, yaw=yaw):
                        # Skip the first 100 ms for filter tails, codec delay and the held packet.
                        correlation, balance, _, _ = frame_stats(segment[4800:])
                        self.assertTrue(np.isfinite(balance).all())
                        db = np.median(balance)
                        if side:
                            self.assertGreater(side * db, 2)
                        elif channel == 3:
                            np.testing.assert_array_equal(segment[4800:, 0], segment[4800:, 1])
                        else:
                            # The default HRTF has different filters for the two ears, even at center.
                            self.assertLess(abs(db), 2)
                            self.assertGreater(np.median(correlation), 0.8)
                            if yaw is None:
                                self.assertAlmostEqual(db, centered[mask], delta=0.25)
                            else:
                                centered[mask] = db
