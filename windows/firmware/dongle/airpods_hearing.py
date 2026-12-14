# SPDX-License-Identifier: GPL-3.0-or-later
"""Read and compare LibrePods hearing backups without modifying the earbuds."""
import hashlib
import math
import os
import zlib
import struct
import uuid

from airpods_att import PRO3_MODELS
from airpods_catalog import public_build
from airpods_export import save_new
from dongle_protocol import CACHED_REPORTS
from audio_diagnostics import Unsupported


FITTING = uuid.UUID('a4120005-95c5-4d6f-9098-0f0b41457e0a')
TRANSPARENCY = uuid.UUID('d5621cc1-f7ab-45db-9403-9eaf744d5390')
PME_HEADER = bytes.fromhex('040004005300840002')


def floats(data):
    if len(data) % 4:
        raise RuntimeError('Unsupported float record length')
    values = struct.unpack('<' + 'f' * (len(data) // 4), data)
    if not all(math.isfinite(value) for value in values):
        raise RuntimeError('Non-finite hearing record')
    return values


def validate_record(data, hearing=False):
    if hearing:
        if len(data) != 104 or data[:2] not in (b'\x02\0', b'\x02\x02') or data[2:4] not in (b'\x60\0', b'\x64\0'):
            raise RuntimeError('Unsupported hearing fitting')
        values = (0.0,) + floats(data[4:])
        if any(not 0 <= values[i] <= 90 for i in (*range(1, 9), *range(13, 21))):
            raise RuntimeError('Invalid hearing fitting curves')
        amp_range = (-1.5, 1.5)
    else:
        if len(data) not in (100, 104):
            raise RuntimeError('Unsupported Custom Transparency record')
        values = floats(data)
        if values[0] not in (0, 1):
            raise RuntimeError('Invalid Custom Transparency state')
        amp_range = (-1, 2)
    if (any(not amp_range[0] <= values[i] <= amp_range[1] for i in (9, 21)) or
            any(not -1 <= values[i] <= 1 for i in (10, 22)) or
            any(values[i] not in (0, 1) for i in (11, 23)) or
            any(not 0 <= values[i] <= 1 for i in (12, 24)) or
            len(values) == 26 and not 0 <= values[25] <= 1):
        raise RuntimeError('Invalid hearing adjustments')
    return values


def modes(records):
    hearing, gate, pme = (record[2] for record in records)
    if (len(hearing) != 11 or hearing[:7] != bytes.fromhex('0400040009002c') or
            hearing[7] not in (1, 2) or hearing[8] not in (0, 1, 2) or any(hearing[9:]) or
            len(gate) != 11 or gate[:7] != bytes.fromhex('04000400090033') or
            gate[7] not in (1, 2) or any(gate[8:]) or
            len(pme) != 140 or pme[:9] != PME_HEADER or pme[9] not in (0, 1, 2) or
            any(flag not in (1, 2) for flag in pme[10:12])):
        raise RuntimeError('Read complete hearing-mode reports before changing settings')
    floats(pme[12:])
    if hearing[7] == 2 and hearing[8] == 1 or hearing[7] == 1 and hearing[8] == 0:
        raise RuntimeError('Hearing Aid state is unknown')
    return hearing[8] == 1, gate[7] == 1, pme[10] == 1, pme[11] == 1


def _source(snapshot):
    status = snapshot()
    if status['primary'] not in (1, 2) or not status['control_session']:
        raise RuntimeError('Waiting for primary earbud identification')
    return status['control_session'], status['generation'], status['primary']


def _backup_record(att, snapshot, read_gain):
    """LibrePods HearingBackup v1 and HearingBackupStore CRC. No writes or profile synthesis."""
    def capture():
        records = [att.cached(slot) for slot in (2, 3, 4)]
        if any(record is None for record in records):
            raise RuntimeError('Wait for the current hearing and media settings to arrive')
        active, shared, _, _ = modes(records)
        if records[0][2][7] != 1 or (active and not shared):
            raise RuntimeError('An enrolled, consistent hearing profile is required')
        support = att.cached(CACHED_REPORTS['hearing_support'])
        if support is not None:
            raw = support[2]
            if not 8 <= len(raw) <= 11 or raw[:7] != bytes.fromhex('0400040009003d'):
                raise RuntimeError('Invalid hearing support report')
        gain = read_gain()
        if gain is not None and gain[2] not in (1, 2):
            raise RuntimeError('Invalid gain-swipe report')
        reports = b''.join(record[2] for record in records)
        reports += bytes((gain[2] if gain else 0, int(support is not None)))
        reports += support[2][7:].ljust(4, b'\0') if support else bytes(4)
        revisions = tuple(record[1] if record else None for record in (*records, support, gain))
        return reports, revisions

    with att.workflow():
        before = _source(snapshot)
        fields = att.model_fields()
        if fields[1] not in PRO3_MODELS or public_build(fields[4], fields[10]) != '9B47':
            raise Unsupported('Hearing backups require AirPods Pro 3 running 9B47')
        identifiers = [att.peer.hex(':').upper(), fields[3], fields[8], fields[9]]
        if fields[8] == fields[9] or any(not part.strip() or '|' in part for part in identifiers):
            raise RuntimeError('Wait for complete and distinct earbud identifiers')
        key = hashlib.sha256('|'.join(identifiers).encode('utf-8')).digest()
        reports, revisions = capture()
        fit, transparency = att.discover(FITTING), att.discover(TRANSPARENCY)
        fitting, custom = att.read(fit), att.read(transparency)
        values = validate_record(fitting, True)
        validate_record(custom)
        if fitting[1] != 2 or values[11] != values[23] or len(custom) != 104:
            raise RuntimeError('Unsupported profile or inconsistent Conversation Boost settings')
        if (fitting != att.read(fit) or custom != att.read(transparency) or
                (reports, revisions) != capture() or fields != att.model_fields() or before != _source(snapshot)):
            raise RuntimeError('The pair, active bud or hearing settings changed during backup')
        payload = b'\x01' + key + fitting + custom + reports
        return payload + struct.pack('>I', zlib.crc32(payload))


def hearing_backup(att, snapshot, read_gain, path, *, compare=False):
    """Export a new file or compare the live profile without displaying personal values."""
    if not compare and os.path.lexists(path):
        raise RuntimeError('Choose a new file. Existing backups are never overwritten.')
    if compare:
        with open(path, 'rb') as source:
            saved = source.read(414)
        if (len(saved) != 413 or saved[0] != 1 or
                saved[-4:] != struct.pack('>I', zlib.crc32(saved[:-4]))):
            raise RuntimeError('Invalid hearing backup format or checksum')
    live = _backup_record(att, snapshot, read_gain)
    if compare:
        if live[1:33] != saved[1:33]:
            raise RuntimeError('Backup belongs to a different AirPods pair')
        # The buds can return either accepted fitting payload length for identical data.
        if saved[35] not in (0x60, 0x64):
            raise RuntimeError('Invalid fitting header in backup')
        return saved[:35] == live[:35] and saved[36:-4] == live[36:-4]
    save_new(path, live)
    return True
