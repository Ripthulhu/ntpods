import unittest

import numpy as np

from .clock import project


class ClockTests(unittest.TestCase):
    def test_exact_delays_preserve_the_first_available_sample(self):
        pcm = np.ones((3 * 480, 2), dtype=np.float32)
        for origin, delay in ((0, 5), (0, 17), (-10000, 284), (60000, 480), (0, 485)):
            with self.subTest(origin=origin, delay=delay):
                time = origin + np.arange(3) * 10000.
                result = project(pcm, time, time + delay * 10000 / 480)
                np.testing.assert_array_equal(result[:delay, 1], 0)
                np.testing.assert_array_equal(result[delay:, 1], 1)

    def test_fractional_drift_across_blocks_and_final_frame(self):
        # A faster right clock advances by one sample every two frames.
        left = np.arange(73) * 10000.
        right = left * (960 / 961)
        samples = np.arange(len(left) * 480)
        phase = 2 * np.pi * 1000 / 48000
        pcm = np.column_stack((samples, np.sin(samples * phase))).astype(np.float32)
        result = project(pcm, left, right)
        expected = samples * (961 / 960)
        interior = (expected >= 16) & (expected < len(pcm) - 16)
        np.testing.assert_array_equal(result[:, 0], pcm[:, 0])
        np.testing.assert_allclose(result[interior, 1], np.sin(expected[interior] * phase),
                                   atol=0.0003)
        np.testing.assert_array_equal(result[expected >= len(pcm), 1], 0)

    def test_non_overlapping_clocks(self):
        time = np.arange(40) * 10000.
        pcm = np.ones((len(time) * 480, 2), dtype=np.float32)
        for offset in (-400000, 400000):
            result = project(pcm, time, time + offset)
            np.testing.assert_array_equal(result[:, 0], 1)
            np.testing.assert_array_equal(result[:, 1], 0)
