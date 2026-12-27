import json
import math
import unittest

import numpy as np

if __package__:
    from .metrics import _BLOCK, measure
else:
    from metrics import _BLOCK, measure


class StereoMetricsTests(unittest.TestCase):
    def test_silence_and_empty_input(self):
        for samples in (0, 480):
            silence = np.zeros((samples, 2), np.float32)
            result = measure(silence, silence)
            json.dumps(result, allow_nan=False)
            self.assertEqual(result["changed_ms"], 0)
            self.assertIsNone(result["first_changed_frame"])
            self.assertIsNone(result["last_changed_frame"])
            self.assertIsNone(result["trial"]["lr_correlation"])
            self.assertEqual(result["error_rms"], 0)
            self.assertEqual(result["peak_error_step"], 0)
            self.assertEqual(result["side_changed_frames"], 0)
            self.assertEqual(result["peak_side_error_rms"], 0)
            self.assertIsNone(result["peak_side_error_frame"])

    def test_side_replaces_center(self):
        center = np.full((480, 2), 0.25, np.float32)
        side = center.copy()
        side[:, 1] *= -1
        result = measure(center, side)
        self.assertEqual(result["reference"], {
            "lr_correlation": 1.0, "mid_rms": 0.25, "side_rms": 0.0, "peak_step": 0.0,
        })
        self.assertEqual(result["trial"], {
            "lr_correlation": -1.0, "mid_rms": 0.0, "side_rms": 0.25, "peak_step": 0.0,
        })
        self.assertEqual(result["side_error_rms"], 0.25)
        self.assertEqual(result["peak_side_error_rms"], 0.25)
        self.assertEqual(result["peak_side_error_frame"], 0)
        self.assertAlmostEqual(result["error_rms"], math.sqrt(0.125))
        self.assertEqual(result["peak_error"], 0.5)
        self.assertEqual(result["peak_error_step"], 0.0)

    def test_identical_stereo_keeps_small_side_signal(self):
        pcm = np.full((480, 2), 0.5, np.float32)
        pcm[0, 0] = np.nextafter(np.float32(0.5), np.float32(1.0))
        result = measure(pcm, pcm.copy())
        self.assertEqual(result["reference"], result["trial"])
        self.assertEqual(result["reference"]["side_rms"], 2**-25 / math.sqrt(480))
        self.assertEqual(result["changed_frames"], 0)
        self.assertEqual(result["peak_error"], 0)
        self.assertEqual(result["side_error_rms"], 0)
        self.assertEqual(result["side_changed_frames"], 0)

    def test_shared_and_one_sided_dropouts(self):
        center = np.full((_BLOCK + 2 * 480, 2), 0.25, np.float32)
        shared = center.copy()
        shared[:480] = 0
        result = measure(center, shared)
        self.assertEqual(result["changed_frames"], 1)
        self.assertEqual(result["side_changed_frames"], 0)
        self.assertEqual(result["peak_side_error_rms"], 0)
        self.assertIsNone(result["peak_side_error_frame"])

        trial = shared.copy()
        trial[480:960, 0] *= 0.5
        trial[_BLOCK:_BLOCK + 480, 1] = 0
        trial[-480:, 0] = 0
        result = measure(center, trial)
        self.assertEqual(result["changed_frames"], 4)
        self.assertEqual(result["side_changed_frames"], 3)
        self.assertEqual(result["peak_side_error_rms"], 0.125)
        self.assertEqual(result["peak_side_error_frame"], _BLOCK // 480)

    def test_equal_level_channel_shift_changes_side(self):
        center = np.zeros((3 * 480, 2), np.float32)
        center[500] = 0.5
        trial = center.copy()
        trial[:, 1] = np.roll(trial[:, 1], 1)
        result = measure(center, trial)
        self.assertEqual(result["side_changed_frames"], 1)
        self.assertEqual(result["peak_side_error_frame"], 1)
        self.assertAlmostEqual(result["peak_side_error_rms"], math.sqrt(2 * 0.25**2 / 480))

    def test_disjoint_frames_and_single_channel(self):
        silence = np.zeros((4 * 480, 2), np.float32)
        trial = silence.copy()
        trial[480:482, 1] = 0.5
        trial[-1, 1] = -0.5
        result = measure(silence, trial)
        self.assertEqual(result["frames"], 4)
        self.assertEqual(result["changed_frames"], 2)
        self.assertEqual(result["changed_ms"], 20)
        self.assertEqual(result["first_changed_frame"], 1)
        self.assertEqual(result["last_changed_frame"], 3)
        self.assertIsNone(result["trial"]["lr_correlation"])
        self.assertAlmostEqual(result["error_rms"], math.sqrt(0.75 / trial.size))
        self.assertEqual(result["peak_error_step"], 0.5)

    def test_step_crosses_block_boundary(self):
        reference = np.full((_BLOCK + 480, 2), 0.25, np.float32)
        reference[_BLOCK:] *= -1
        result = measure(reference, -reference)
        json.dumps(result, allow_nan=False)
        self.assertEqual(result["first_changed_frame"], 0)
        self.assertEqual(result["last_changed_frame"], _BLOCK // 480)
        self.assertEqual(result["reference"]["peak_step"], 0.5)
        self.assertEqual(result["trial"]["peak_step"], 0.5)
        self.assertEqual(result["peak_error_step"], 1.0)
        self.assertEqual(result["side_error_rms"], 0.0)

    def test_invalid_inputs(self):
        valid = np.zeros((480, 2), np.float32)
        for invalid in (valid[:-1], valid[:, :1], valid.ravel()):
            with self.assertRaises(ValueError):
                measure(invalid, invalid)
        with self.assertRaises(ValueError):
            measure(valid, valid[:0])
        for value in (np.nan, np.inf, -np.inf):
            with self.assertRaises(ValueError):
                measure(valid, np.full_like(valid, value))


if __name__ == "__main__":
    unittest.main()
