"""Optional signal projection onto a common clock, separate from packet decisions."""

import numpy as np


def project(stereo, left_us, right_us):
    """Sample the right output on the left clock assuming linear drift within each AU.

    The mapping extrapolates one final interval. Use a normalized, tapered
    sinc for fractional positions. Unavailable boundary samples are silent.
    """
    left = np.asarray(left_us, dtype=float)
    right = np.asarray(right_us, dtype=float)
    if (left.ndim != 1 or right.shape != left.shape or len(left) < 2 or
            not np.isfinite([left, right]).all() or
            np.any(np.diff(left) <= 0) or np.any(np.diff(right) <= 0) or
            stereo.shape != (len(left)*480, 2)):
        raise ValueError("Both clock tracks need a timestamp per 480-sample frame")
    if np.array_equal(left, right):
        return stereo.copy()
    left = np.append(left, 2*left[-1] - left[-2])
    right = np.append(right, 2*right[-1] - right[-2])
    # Window spans 16 taps on either side. Each exact sample retains unit gain.
    phases, radius = 1024, 16
    offsets = np.arange(1-radius, radius+1)
    d = offsets - np.arange(phases)[:,None]/phases
    kernel = np.sinc(d)*np.sinc(d/radius)
    kernel[0] = offsets == 0
    kernel /= kernel.sum(axis=1, keepdims=True)
    out = stereo.copy()
    # np.interp rounds the slope and the sample time. Allow for both
    # at the frame's scale even when the clock crosses zero.
    first = right[0] - 2*np.spacing(max(abs(right[0]), np.diff(left).max()))
    # Keep both interpolation tables in float64 to avoid full-track casts per block.
    sample = np.arange(len(left), dtype=float)*480
    for start in range(0, len(out), 16384):
        stop = min(start+16384, len(out))
        time = np.interp(np.arange(start,stop), sample, left)
        loc = np.interp(time, right, sample)
        index, fraction = np.divmod(np.rint(loc*phases).astype(np.int64), phases)
        # Only the end blocks need padding. A padded copy of the full
        # right channel would cost another 659 MiB per hour of float32.
        lo, hi = index[0] + 1 - radius, index[-1] + radius + 1
        source = stereo[max(0, lo):hi, 1]
        if lo < 0 or hi > len(stereo):
            source = np.pad(source, (max(0, -lo), max(0, hi-len(stereo))))
        windows = np.lib.stride_tricks.sliding_window_view(source, 2*radius)
        values = np.einsum("ij,ij->i", windows[index-index[0]], kernel[fraction])
        values[(time < first) | (time >= right[-1])] = 0
        out[start:stop,1] = values
    return out
