"""Replay coded frames, concealment calls and silence through independent FDK states."""
from pathlib import Path
import struct
import subprocess

import numpy as np

from . import metrics
from .sender import ELD_HEADER
from .timeline import CODED, CONCEAL, ZERO


def codec_input(packets, actions):
    """Zero length requests FDK concealment. 0xffff skips the decoder entirely."""
    data = bytearray(ELD_HEADER)
    for packet, action in zip(packets, actions, strict=True):
        if action == CODED:
            frame = packet[16:]
            if not 1 <= len(frame) <= 321:
                raise ValueError("Invalid AAC-ELD payload")
            data.extend(struct.pack("<H", len(frame)))
            data.extend(frame)
        elif action == CONCEAL:
            data.extend(b"\0\0")
        elif action == ZERO:
            data.extend(b"\xff\xff")
        else:
            raise ValueError("Invalid playout decision")
    return data


def decode(decoder: Path, folder: Path, data, frames):
    src, dst = folder/"in.bin", folder/"out.f32"
    src.write_bytes(data)
    subprocess.run([decoder.resolve(strict=True), src, dst], check=True, timeout=180)
    if dst.stat().st_size != frames*480*2*4:
        raise ValueError("Wrong number of stereo samples returned")
    return np.fromfile(dst, dtype="<f4").reshape(-1, 2)


def playback(decoder, folder, packets, left, right):
    """Each modeled ear receives a whole stereo AU. Select a channel only after decode."""
    pcm = decode(decoder, folder, codec_input(packets, left), len(packets))
    if not np.array_equal(left, right):
        other = decode(decoder, folder, codec_input(packets, right), len(packets))
        pcm[:, 1] = other[:, 1]
    return pcm


def frame_stats(pcm):
    """10 ms levels, channel similarity and balance. Silent frames have no image."""
    frames = pcm.reshape(-1, 480, 2)
    energy = np.einsum("fsc,fsc->fc", frames, frames, dtype=np.float64)
    left, right = energy.T
    cross = np.einsum("fs,fs->f", frames[:,:,0], frames[:,:,1], dtype=np.float64)
    valid = (left > 0) & (right > 0)
    correlation = np.full(len(frames), np.nan)
    balance = np.full(len(frames), np.nan)
    correlation[valid] = cross[valid] / np.sqrt(left[valid] * right[valid])
    balance[valid] = 10*np.log10(left[valid]/right[valid])
    return correlation, balance, left == 0, right == 0


def compare(reference, trial, left, right):
    """Metrics compare aligned decoder outputs. Clocks affect deadlines, not PCM indices."""
    if len(left) != len(right) or len(left)*480 != len(trial):
        raise ValueError("Decision and sample counts disagree")
    result = metrics.measure(reference, trial)
    ref_c, ref_b, _, _ = frame_stats(reference)
    corr, bal, silent_l, silent_r = frame_stats(trial)
    dc = ref_c - corr
    db = bal - ref_b
    valid = np.isfinite(dc) & np.isfinite(db)
    worst = int(np.nanargmax(dc)) if valid.any() else None
    result["stereo"] = {
        "different_actions": int(np.count_nonzero(left != right)),
        "left_only_silent": int((silent_l & ~silent_r).sum()),
        "right_only_silent": int((silent_r & ~silent_l).sum()),
        "both_silent": int((silent_r & silent_l).sum()),
        "max_correlation_drop": float(dc[worst]) if worst is not None else None,
        "worst_frame": worst if worst is not None and dc[worst] > 0 else None,
        "peak_abs_balance_change_db": float(np.max(np.abs(db[valid]))) if valid.any() else None,
    }
    return result
