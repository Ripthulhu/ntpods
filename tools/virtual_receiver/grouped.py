"""Replay the position and render effects of missing single and paired AAC-ELD packets."""

import numpy as np

from .timeline import Fault, schedule


def schedule_packets(send_us, widths, missing=(), reserve_us=150_000):
    """Map packet arrivals to the anchored 480-sample timeline used by decisions().

    Supply the whole sender schedule including omitted packets. Each RTP packet
    carries one or two consecutive AUs. Times are ordered, after any FIFO holds.
    Positions are relative AU indices at the decoder input, or -1 on loss.
    This checks timing only. It does not convert or synthesize codec payloads.
    """
    times = np.asarray(send_us)
    units = np.asarray(widths)
    if (times.ndim != 1 or times.dtype.kind not in "iu" or len(times) < 3 or
            times[0] != 0 or np.any(times[1:] < times[:-1]) or
            np.any(times > np.iinfo(np.int64).max) or units.shape != times.shape or
            units.dtype.kind not in "iu" or np.any((units != 1) & (units != 2))):
        raise ValueError("Expected ordered relative packet times and one or two AUs per packet")
    units = units.astype(np.int64, copy=False)
    lost = np.zeros(len(times), dtype=bool)
    for i in missing:
        if not isinstance(i, (int, np.integer)) or not 2 <= i < len(times) - 1:
            raise ValueError("Keep the first two packets and the closing packet intact")
        lost[i] = True

    # In the 9B47 fixture, a gap advances the enqueue position by at least
    # the previous width for every intervening packet. A lost single after
    # a pair can therefore add a slot beyond the actual number of missing AUs.
    received = np.flatnonzero(~lost)
    prev = received[:-1]
    original = np.cumsum(units) - units
    advance = np.maximum(np.diff(original[received]), np.diff(received) * units[prev])
    gaps = advance - units[prev]
    if np.any(gaps >= 50):
        raise ValueError("A gap of 500 ms or more requires a discontinuity model")
    positions = np.full(len(times), -1, dtype=np.int64)
    positions[0] = 0
    positions[received[1:]] = np.cumsum(advance)
    faults = [Fault("loss", "both", int(positions[prev[i]] + units[prev[i]]), int(gaps[i]))
              for i in np.flatnonzero(gaps)]
    # Placeholder slots are marked lost before rendering. Received pairs
    # always become available together, including when a pair arrives late.
    slots = np.repeat(times[received], np.append(advance, int(units[-1])))
    return schedule(slots, "left", reserve_us, faults=faults), positions
