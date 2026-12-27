"""Compare aligned 48 kHz stereo PCM from two offline decodes."""

import math

import numpy as np


_FRAME = 480
_BLOCK = 128 * _FRAME


class _Stereo:
    def __init__(self):
        self.gram = np.zeros((2, 2))
        self.mid = self.side = self.peak_step = 0.0
        self.previous = None

    def add(self, pcm):
        self.gram += pcm.T @ pcm
        left, right = pcm.T
        # Form the difference before squaring to retain small side signals.
        self.mid += np.square(left + right).sum() / 4
        self.side += np.square(left - right).sum() / 4
        step = np.abs(np.diff(pcm, axis=0)).max()
        if self.previous is not None:
            step = max(step, np.abs(pcm[0] - self.previous).max())
        self.peak_step = max(self.peak_step, float(step))
        self.previous = pcm[-1].copy()

    def summary(self, count):
        scale = math.sqrt(self.gram[0, 0] * self.gram[1, 1])
        correlation = float(self.gram[0, 1]) / scale if scale else None
        return {
            "lr_correlation": None if correlation is None else min(1.0, max(-1.0, correlation)),
            "mid_rms": math.sqrt(self.mid / count) if count else 0.0,
            "side_rms": math.sqrt(self.side / count) if count else 0.0,
            "peak_step": self.peak_step,
        }


def measure(reference: np.ndarray, trial: np.ndarray) -> dict:
    """Count 10 ms frames with any unequal sample, indexed from zero, inclusive.

    Side changes count frames where the left and right errors differ. Peak
    side error is the largest 10 ms RMS of (left error - right error)/2.
    Report the earliest such frame, or None if the side is unchanged.
    Other RMS levels and normalized zero-lag L/R correlation use the full
    interval. Steps are absolute differences between successive samples in
    either channel. These signal measurements do not establish audibility.
    """
    if (reference.shape != trial.shape or reference.ndim != 2 or
            reference.shape[1] != 2 or len(reference) % _FRAME):
        raise ValueError("Expected matching stereo arrays of whole 480-sample frames")

    clean, received, error = _Stereo(), _Stereo(), _Stereo()
    changed = side_changed = 0
    first = last = peak_side_frame = None
    peak_error = peak_side_power = 0.0
    count = len(reference)
    for start in range(0, count, _BLOCK):
        a = np.asarray(reference[start:start + _BLOCK], dtype=np.float64)
        b = np.asarray(trial[start:start + _BLOCK], dtype=np.float64)
        if not (np.isfinite(a).all() and np.isfinite(b).all()):
            raise ValueError("PCM samples must be finite")
        delta = b - a
        clean.add(a)
        received.add(b)
        error.add(delta)
        peak_error = max(peak_error, float(np.abs(delta).max()))
        indices = np.flatnonzero(delta.reshape(-1, _FRAME * 2).any(axis=1))
        if indices.size:
            changed += len(indices)
            if first is None:
                first = start // _FRAME + int(indices[0])
            last = start // _FRAME + int(indices[-1])
            side = (delta[:, 0] - delta[:, 1]).reshape(-1, _FRAME) / 2
            side_changed += int(side.any(axis=1).sum())
            power = np.square(side).mean(axis=1)
            peak = int(power.argmax())
            if power[peak] > peak_side_power:
                peak_side_power = power[peak]
                peak_side_frame = start // _FRAME + peak

    return {
        "frames": count // _FRAME,
        "changed_frames": changed,
        "changed_ms": changed * 10,
        "first_changed_frame": first,
        "last_changed_frame": last,
        "error_rms": math.sqrt((error.mid + error.side) / count) if count else 0.0,
        "side_error_rms": math.sqrt(error.side / count) if count else 0.0,
        "side_changed_frames": side_changed,
        "peak_side_error_rms": math.sqrt(peak_side_power),
        "peak_side_error_frame": peak_side_frame,
        "peak_error": peak_error,
        "peak_error_step": error.peak_step,
        "reference": clean.summary(count),
        "trial": received.summary(count),
    }
