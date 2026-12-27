"""10 ms AAC-ELD scheduling. All times are relative microseconds."""

import csv
from dataclasses import dataclass
from pathlib import Path

import numpy as np


PERIOD = 10_000
CODED, CONCEAL, ZERO = 0, 1, 2


def fixed_game(count: int, report_ms: int, target_ms: int = 60, at: int = 54) -> tuple[np.ndarray, int]:
    """Approximate the driver's finite 11/9 ms phase adjustment, then nominal hold.

    The second result is the signed phase change in microseconds on completion.
    No controller transmission or initial physical buffer depth is implied.
    """
    if target_ms not in (30, 60):
        raise ValueError("Expected a fixed 30 or 60 ms single-AU ELD target")
    difference = report_ms - target_ms
    if report_ms <= 0 or at < 0 or (target_ms == 30 and report_ms > 530):
        raise ValueError("Invalid delay report or adjustment start")
    ticks = abs(difference)
    if ticks > 10:
        ticks -= 10
    # The driver admits at most 500 ms of phase correction. At 30 ms
    # the host also bounds the raw difference before the 10 ms allowance.
    if ticks > 500:
        raise ValueError("Delay report exceeds the finite clock budget")
    step = 1000 if difference > 0 else -1000
    index = np.arange(count, dtype=np.int64)
    return index * PERIOD + step * np.clip(index - at, 0, ticks), step * ticks


def fixed30(count: int, report_ms: int, at: int = 54) -> tuple[np.ndarray, int]:
    """Keep earlier receiver experiments reproducible."""
    return fixed_game(count, report_ms, 30, at)


def read_trace(path: Path) -> np.ndarray:
    """One timestamp per consecutive single-AU submission, with no inference of losses."""
    with path.open(encoding="utf-8-sig", newline="") as stream:
        rows = csv.reader(stream)
        if next(rows, []) != ["send_us"]:
            raise ValueError("Expected a single send_us column")
        try:
            times = np.array([int(t) for (t,) in rows], dtype=np.int64)
        except OverflowError as exc:
            raise ValueError("Timestamp exceeds the supported microsecond range") from exc
    if len(times) < 2 or times[0] != 0 or np.any(times[1:] < times[:-1]):
        raise ValueError("Use ascending relative microseconds beginning at 0")
    return times


@dataclass(frozen=True)
class Fault:
    kind: str
    ear: str
    start: int
    amount: int


@dataclass
class Timeline:
    arrival: np.ndarray
    deadline: np.ndarray
    lost: np.ndarray

    @property
    def miss(self):
        # A frame already in the queue at the deadline is playable.
        return self.lost | (self.arrival > self.deadline)

    def summary(self):
        missed = self.miss
        indices = np.flatnonzero(missed)
        margin = self.deadline[~self.lost] - self.arrival[~self.lost]
        return {
            "lost": int(self.lost.sum()),
            "late": int((missed & ~self.lost).sum()),
            "first_miss": int(indices[0]) if len(indices) else None,
            "last_miss": int(indices[-1]) if len(indices) else None,
            "min_margin_us": float(margin.min()) if margin.size else None,
        }


def schedule(send_us, ear, reserve_us, ppm=0.0, faults=(), advance_us=None):
    """FIFO delivery and one render demand per interval. Positive ppm plays faster.

    reserve_us is the first frame's assumed deadline relative to first submission.
    advance_us optionally adds cumulative measured or modeled local clock advance.
    """
    send = np.asarray(send_us, dtype=np.int64)
    n = len(send)
    if (ear not in ("left", "right") or send.ndim != 1 or n == 0 or send[0] != 0 or
            np.any(send[1:] < send[:-1]) or not 0 <= reserve_us <= 2_000_000 or
            not -10_000 <= ppm <= 10_000):
        raise ValueError("Invalid timeline, reserve or playout clock")
    arrival = send.copy()
    lost = np.zeros(n, dtype=bool)
    outages = []
    for fault in faults:
        if (fault.ear not in ("left", "right", "both") or fault.start < 0 or
                fault.kind not in ("hold", "loss", "outage") or fault.amount <= 0 or
                (fault.kind != "outage" and fault.start >= n)):
            raise ValueError(f"Invalid event {fault}")
        applies = fault.ear in (ear, "both")
        if fault.kind == "outage":
            end = int(fault.start) + int(fault.amount)
            if fault.amount > 60_000_000 or end > np.iinfo(np.int64).max:
                raise ValueError("Invalid outage duration or end time")
            if applies:
                outages.append((fault.start, end))
        elif fault.kind == "loss":
            end = fault.start + fault.amount
            if end > n:
                raise ValueError("Loss extends beyond the trace")
            if applies:
                lost[fault.start:end] = True
        else:
            if fault.amount > 60_000_000:
                raise ValueError("Hold exceeds 60 s")
            # A stalled submission blocks everything behind it until release.
            if applies:
                end = int(send[fault.start]) + int(fault.amount)
                if end > np.iinfo(np.int64).max:
                    raise ValueError("Hold ends beyond the supported microsecond range")
                arrival[fault.start] = max(arrival[fault.start], end)
    np.maximum.accumulate(arrival, out=arrival)
    # Apply the same wall-clock outages to both pacing variants. A hold
    # relative to a packet would move the fault when that packet moves.
    for start, end in sorted(outages):
        first, stop = np.searchsorted(arrival, [start, end])
        arrival[first:stop] = end
    # Rounding one interval before multiplication can turn a tie into a late frame.
    elapsed = np.arange(n, dtype=np.int64) * (PERIOD * 1_000_000)
    deadline = reserve_us + elapsed / (1_000_000 + ppm)
    if advance_us is not None:
        advance = np.asarray(advance_us, dtype=float)
        if advance.shape != deadline.shape:
            raise ValueError("One cumulative clock offset per packet required")
        deadline -= advance
        if not np.all(np.isfinite(deadline)) or np.any(np.diff(deadline) <= 0):
            raise ValueError("Clock correction must preserve ordered finite deadlines")
    if lost.any():
        # A queued AU 50 frames ahead enters a separate DSP discontinuity path.
        index = np.arange(n)
        next_valid = np.minimum.accumulate(np.where(lost, n, index)[::-1])[::-1]
        far = (next_valid < n) & (next_valid-index >= 50)
        if np.any(arrival[next_valid[far]] <= deadline[far]):
            raise ValueError("A queued position >=500 ms ahead requires a discontinuity model")
    return Timeline(arrival, deadline, lost)


def decisions(timeline: Timeline) -> np.ndarray:
    """Fast estimate of 9B47 decisions on a fixed, contiguous 480-sample grid.

    Only whole-frame misses are modeled. An isolated shortage can increase
    the score even when most earlier gaps were far apart. The ten-pass reset
    starts only once the score reaches ten.
    """
    actions = np.zeros(len(timeline.arrival), dtype=np.uint8)
    consecutive = stale = score = good = 0
    for i, miss in enumerate(timeline.miss):
        if miss:
            actions[i] = CONCEAL if consecutive < 2 and score < 10 else ZERO
            consecutive += 1
            stale += int(not timeline.lost[i])
            good = 0
        else:
            # At catch-up the DSP counts discarded stale AUs first. Only
            # when none arrived does it use the number of empty passes.
            if (stale or consecutive) == 1:
                score += 1
            consecutive = stale = 0
            if score >= 10:
                good += 1
                if good >= 10:
                    score = good = 0
    return actions
