# SPDX-License-Identifier: GPL-3.0-or-later
import struct
from dongle_protocol import LAYOUTS

LIMITS = LAYOUTS["mtic_status"]["constants"]


def validate_asset(raw, version, size, parts):
    """Validate all sections, preserving opaque descriptors and raw event bytes."""
    if (len(raw) != size or not 44 <= size <= LIMITS['max_bytes'] or
            not 1 <= parts <= LIMITS['max_parts'] or 44+40*parts > size):
        raise RuntimeError('Truncated MTIC asset')
    fields = struct.unpack_from('>11I', raw)
    if fields[:7] != (2, 44, size, *version) or fields[9:] != (44, parts*40):
        raise RuntimeError('MTIC header differs from the announcement')
    spans = []
    sections = []

    def section(start, length):
        end = start+length
        if end > size or (length and start < 44+40*parts):
            raise RuntimeError('MTIC section is out of bounds')
        if length:
            spans.append((start, end))

    section(*fields[7:9])
    for index in range(parts):
        row = struct.unpack_from('>I4s8I', raw, 44+40*index)
        if row[0] != 40 or row[1] != b'MTIC':
            raise RuntimeError('Invalid MTIC descriptor')
        if not row[7] or not row[9]:
            raise RuntimeError('Missing MTIC metadata or payload')
        section(*row[6:8])
        section(*row[8:10])
        sections.append(row[6:10])
    spans.sort()
    if any(a[1] > b[0] for a, b in zip(spans, spans[1:])):
        raise RuntimeError('Overlapping MTIC sections')


    return sections


# LibrePods MticReceiverReport and MticBatteryHealth, Pro 3 9B47 only.
