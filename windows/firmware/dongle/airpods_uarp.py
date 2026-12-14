# SPDX-License-Identifier: GPL-3.0-or-later
"""Earbud and charging-case UARP v5/v6 update session adapted from the LibrePods updater.

The transport owns one bonded pair and control-link epoch. send() writes a whole
AACP frame or raises. receive(timeout) returns one frame, None on timeout, or
raises on disconnect. The caller opens a fresh transport for verification.
"""
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from threading import Event
import math
import secrets
import struct
import time

import airpods_case
from airpods_catalog import FAMILIES, MAX_PACKAGE, PRO3, family_for_model, release_order


BUDS = frozenset(PRO3.buds)
CASE = PRO3.case
IMAGE_TAGS = frozenset(tag for family in FAMILIES for tag in family.case_tags)
HEADER = bytes.fromhex('04 00 04 00 4f 00')
MODEL_QUERY = bytes.fromhex('bc 09 63 00 20 00 00 00 01')
MODEL_REPLY = bytes.fromhex('bc 09 63 00 21 00 00 00 00 00 00 00 01 00 00 00 05')
EMPTY = (0, 0, 0, 0)
SERVING = ('offered', 'transferring')
TERMINAL = ('up-to-date', 'accepted', 'deferred', 'declined', 'awaiting-readback')
RECONNECT_HINT = ('Keep both earbuds nearby and the case open. Run the CLI disconnect command, '
                  'then connect to refresh the AirPods controls. Run update-firmware --verify-build BUILD '
                  'with the expected build. Add --case-only for the case.')


@dataclass(frozen=True)
class Component:
    model: str
    route: int
    protocol: int
    active: str | None
    staged: str | None
    phase: str
    case_notice: bytes | None = None


def _build(version):
    if version is None:
        return None
    major, branch, revision, suffix = version
    if not (1 <= major <= 99 and branch < 26 and revision <= 99999 and suffix == 0):
        return None
    return f'{major}{chr(65 + branch)}{revision}'


@dataclass
class _Peer:
    route: int
    sequence: int = 0
    synced: bool = False
    hinted: bool = False
    protocol: int = 0
    supported: bool = False
    model: str = ''
    active: tuple | None = None
    staged: tuple | None = None
    phase: str = 'discovering'
    asset_id: int = 0
    served: bool = False
    offer_acknowledged: bool = False
    recheck_at: float | None = None
    paused: bool = False
    firmware_processed: bool = False
    inbound: '_Inbound | None' = None
    case_notice: bytes | None = None
    ticket_id: int = 0
    ticket: bytes | None = None
    ticket_served: bool = False
    ticket_processed: bool = False

    def message(self, kind, body):
        self.sequence = self.sequence % 65535 + 1
        return struct.pack('>HHH', kind, len(body), self.sequence) + body


class _Image:
    """Slice the validated SuperBinary, excluding the ZIP distributor trailer."""
    def __init__(self, stream, catalog_build):
        release_order(catalog_build)
        stream.seek(0)
        header = stream.read(44)
        if len(header) != 44:
            raise ValueError('Incomplete verified firmware header')
        version, head, size, major, branch, revision, suffix, meta, meta_size, table, rows = struct.unpack('>11I', header)
        self.version = (major, branch, revision, suffix)
        if (version != 3 or head != 44 or _build(self.version) != catalog_build or
                not 44 <= size <= MAX_PACKAGE or stream.seek(0, 2) < size or
                meta + meta_size > size or table != 44 or not 40 <= rows <= 40 * 65535 or
                rows % 40 or table + rows > size):
            raise ValueError('Verified image does not match the selected catalog release')
        self.stream, self.size, self.count = stream, size, rows // 40
        self.family = getattr(stream, 'family', PRO3)
        table_data = self.read(table, rows)
        self.images = []
        for width, tag, meta, meta_size, start, length in struct.iter_unpack('>I4s16x4I', table_data):
            if width != 40 or meta + meta_size > size or start + length > size:
                raise ValueError('Malformed image descriptor')
            if length and (tag in IMAGE_TAGS or tag == b'FTAB'):
                if start < table + rows:
                    raise ValueError('Image overlaps its descriptor table')
                self.images.append((tag, start, start + length))
        if not any(tag == b'FTAB' for tag, _, _ in self.images):
            raise ValueError('Missing earbud payload')

    def check_case_layout(self):
        # Both Pro 2 archives can include the alternate STM image.
        found = [tag for tag, _, _ in self.images if tag in IMAGE_TAGS]
        if self.family.signing == b'R1FW':
            found = [tag for tag in found if tag not in {b'STFC', b'STFW'} or tag in self.family.case_tags]
        if sorted(found) != sorted(self.family.case_tags):
            raise RuntimeError('No complete matching case firmware in the verified package')

    def contains_payload(self, model, offset, length):
        tags = self.family.case_tags if model == self.family.case else (b'FTAB',)
        return any(tag in tags and offset < end and start < offset + length for tag, start, end in self.images)

    def offer(self, asset_id):
        return struct.pack('>IHH5IH', 0, 1, asset_id, *self.version, self.size, self.count)

    def read(self, offset, length):
        self.stream.seek(offset)
        chunk = self.stream.read(length)
        if len(chunk) != length:
            raise OSError('Verified firmware is no longer readable')
        return chunk


def _unpack_message(data):
    if len(data) >= 6:
        kind, size, _sequence = struct.unpack_from('>HHH', data)
        if size == len(data) - 6:
            return kind, data[6:]
    return None


class _LinkChanged(RuntimeError):
    pass


class _Inbound:
    """A bounded IM4M challenge or a queued case MTIC that blocks discovery."""
    def __init__(self, body):
        self.body = body
        self.tag, kind, self.handle, *version, size, parts = struct.unpack('>4sHH5IH', body)
        self.parts = parts
        self.version = tuple(version)
        if self.handle not in range(1, 65535):
            raise RuntimeError('Invalid case asset handle')
        if self.tag == b'IM4M':
            valid = kind == 2 and parts == 1 and not any(version) and 95 <= size <= 8192
        else:
            valid = (self.tag == b'MTIC' and kind == 10 and 1 <= parts <= 64
                     and 44 + 40 * parts <= size <= 131072)
        if not valid:
            raise RuntimeError('Unexpected charging case asset')
        self.data = bytearray(size)
        self.sections = self._sections()
        self.pending = None
        self.complete = False
        self.accepted = False
        self.offset, self.end = next(self.sections)

    def _sections(self):
        if self.tag == b'IM4M':
            yield 0, len(self.data)
            return
        from airpods_mtic import validate_asset
        # The case can wait for completion of its diagnostic before reporting
        # versions. Follow the descriptor order. Never save the diagnostic.
        yield 0, 44
        header = struct.unpack_from('>11I', self.data)
        first = 44 + 40 * self.parts
        if header[:7] != (2, 44, len(self.data), *self.version) or header[9:] != (44, first - 44):
            raise RuntimeError('Unexpected MTIC header')
        def span(start, length):
            if start < first or start + length > len(self.data) or not length:
                raise RuntimeError('Invalid case diagnostic range')
            return start, start + length
        if header[8]:
            yield span(*header[7:9])
        for pos in range(44, first, 40):
            yield pos, pos + 40
            row = struct.unpack_from('>I4s8I', self.data, pos)
            if row[:2] != (40, b'MTIC'):
                raise RuntimeError('Invalid case diagnostic descriptor')
            yield span(*row[6:8])
            yield span(*row[8:10])
        validate_asset(self.data, self.version, len(self.data), self.parts)

    def next_request(self):
        if self.complete or self.pending:
            return None
        self.pending = struct.pack('>HIH', self.handle, self.offset, min(self.end - self.offset, 192))
        return self.pending

    def receive(self, body):
        if len(body) < 12 or body[2:10] != self.pending:
            return False
        count = int.from_bytes(body[10:12], 'big')
        if (body[:2] != bytes(2) or len(body) != 12 + count or
                not 1 <= count <= int.from_bytes(body[8:10], 'big')):
            raise RuntimeError('Invalid case asset range')
        self.data[self.offset:self.offset + count] = body[12:]
        self.pending = None
        self.offset += count
        if self.offset == self.end:
            section = next(self.sections, None)
            if section is None:
                self.complete = True
            else:
                self.offset, self.end = section
        return True


class UarpSession:
    def __init__(self, transport, *, family=None, case_only=False, previous=None):
        self.transport = transport
        self.family = family
        self.case_only = case_only
        # The case may announce reachability only once during a control
        # connection. A hint schedules a probe, never authorizes a transfer.
        self._previous = previous or {}
        self._signing = None
        self._worker = None
        self.progress = lambda stage: None
        self.peers = {0: _Peer(0)}
        self._withdrawn = set()
        self.started = False
        self.image = None
        self.attempted = set()
        self.before_apply = None
        self._last_progress = 0
        self._case_recoveries = 0

    def _send(self, peer, kind, body=b''):
        message = peer.message(kind, body)
        if peer.route:
            message = self.peers[0].message(0x1b, struct.pack('>H', peer.route) + message)
        try:
            sent = self.transport.send(HEADER + struct.pack('<H', len(message)) + message)
        except (OSError, RuntimeError) as error:
            raise _LinkChanged('Dongle update transport stopped during send') from error
        if sent is False:
            raise _LinkChanged('Dongle rejected the updater frame')

    def _receive(self, timeout):
        try:
            return self.transport.receive(timeout)
        except (OSError, RuntimeError) as error:
            raise _LinkChanged('Dongle update transport stopped during receive') from error

    def _read_missing(self, peer):
        if not peer.synced:
            self._send(peer, 0)
        elif not peer.protocol:
            self._send(peer, 1, struct.pack('>H', 7))
        elif not peer.model:
            self._send(peer, 0xffff, MODEL_QUERY)
        elif self.family and peer.model in (*self.family.buds, self.family.case):
            for prop, value in ((5, peer.active), (6, peer.staged)):
                if value is None:
                    self._send(peer, 3, struct.pack('>I', prop))

    def _reachability(self, kind, body):
        if len(body) != 2:
            return
        route, = struct.unpack('>H', body)
        if not 1 <= route <= 65534:
            return
        known = self.peers.get(route)
        if kind == 0x19:
            self._send(self.peers[0], 0x1a, struct.pack('>HH', 0, route))
            if known and self.image and known.model in self._models():
                raise _LinkChanged('AirPods update route ended')
            self._previous = {name: p for name, p in self._previous.items() if p.route != route}
            self.peers.pop(route, None)
            self._withdrawn.add(route)
            return
        if known:
            known.hinted = False
            if known.recheck_at is None and self._can_reprobe(known):
                known.recheck_at = time.monotonic() + 5
        elif len(self.peers) >= 3:
            # A stale hint must never occupy a live announcement's slot.
            stale = min((p for p in self.peers.values() if p.hinted),
                        key=lambda p: (p.model in self._models(), bool(p.model)), default=None)
            if stale:
                del self.peers[stale.route]
        full = known is None and len(self.peers) >= 3
        self._send(self.peers[0], 0x18, struct.pack('>HH', 0x0b if full else 0, route))
        if not full and known is None:
            self.peers[route] = _Peer(route)
            self._read_missing(self.peers[route])

    def _can_reprobe(self, peer):
        # A reannouncement is just a hint. Do not disturb payload, ticket or
        # Apply work, even if the case repeats its reachability notification.
        return (self.case_only and self.image and self._case_recoveries < 2 and
                peer.model == self.family.case and peer.phase == 'offered' and
                not peer.paused and not peer.inbound and not peer.ticket_id and
                not self._signing and not self.attempted and self.peers.get(peer.route) is peer)

    def _reprobe_case(self, old, deadline):
        self._case_recoveries += 1
        child = _Peer(old.route)
        self.peers[old.route] = child
        self._read_missing(child)
        while child.phase == 'discovering' and self.peers.get(old.route) is child:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('Charging case did not return')
            packet = self._receive(remaining)
            if packet is not None:
                self._feed(packet)
                if child.model and child.model != old.model:
                    raise _LinkChanged('Charging case identity changed')
        if (self.peers.get(old.route) is not child or child.phase != 'discovered' or
                not child.supported or child.paused or child.inbound or child.model != old.model or
                child.active != old.active or child.staged != old.staged):
            raise _LinkChanged('Charging case changed during discovery')
        self._offer(child, old.asset_id % 65534 + 1)
        return child

    def _identify(self, peer, kind, body):
        if kind == 0 and not body:
            if peer.protocol:
                raise _LinkChanged('AirPods updater session restarted')
            peer.synced = True
            self._read_missing(peer)
        elif kind == 2 and peer.synced and not peer.protocol and len(body) in (4, 6):
            status, version = struct.unpack_from('>HH', body)
            if status or not version:
                peer.phase = 'declined'
                return
            peer.protocol = version
            peer.supported = (version == 5 and len(body) == 4 or
                              version == 6 and body[4:] in (b'', b'\x00\x00'))
            self._read_missing(peer)
        elif kind == 0xffff and peer.protocol and not peer.model and body.startswith(MODEL_REPLY):
            raw = body[len(MODEL_REPLY):]
            if len(raw) != 5 or raw[:1] != b'A' or not raw[1:].isdigit():
                return
            peer.model = raw.decode('ascii')
            if peer.route == 0:
                family = family_for_model(peer.model)
                if peer.model not in family.buds or self.family and family != self.family:
                    raise RuntimeError('Primary AirPod does not match the selected firmware family')
                if not self.family:
                    self.family = family
                    for other in self.peers.values():
                        if other.route and other.model:
                            self._read_missing(other)
                primary = self._previous.get(peer.model)
                if primary and primary.route == 0:
                    for name, hint in self._previous.items():
                        if name not in self._models() or not 1 <= hint.route <= 65534:
                            continue
                        if hint.route not in self.peers and len(self.peers) < 3:
                            self.peers[hint.route] = _Peer(hint.route, hinted=not self.image)
                            self._read_missing(self.peers[hint.route])
                        # The case may offer a blocking diagnostic just once. The bulk
                        # session rechecks both model IDs before acknowledging it.
                        child = self.peers.get(hint.route)
                        if (self.image and self.case_only and name == PRO3.case and hint.case_notice
                                and child and not child.inbound):
                            self._incoming(child, hint.case_notice)
                self._previous = {}
            elif self.family and peer.model != self.family.case:
                peer.inbound = None
            if any(other is not peer and other.model == peer.model for other in self.peers.values()):
                raise _LinkChanged('Ambiguous AirPods component identity')
            self._read_missing(peer)
        elif kind == 4 and len(body) == 26 and self.family and peer.model in (*self.family.buds, self.family.case) and peer.phase == 'discovering':
            status, prop, size, *version = struct.unpack('>H6I', body)
            if status == 0 and size == 16 and prop in (5, 6):
                if prop == 5:
                    peer.active = tuple(version)
                else:
                    peer.staged = tuple(version)
                if peer.active is not None and peer.staged is not None:
                    peer.phase = 'discovered'

    def _apply(self, peer):
        if peer.model in self.attempted:
            peer.phase = 'awaiting-readback'
            return
        # Record intent before writing: an exception cannot prove the buds missed Apply.
        if self.case_only and peer.phase == 'discovered':
            print('The case already staged this build. Close the lid and leave it powered.', flush=True)
        if self.before_apply:
            self.before_apply(peer.model)
        self.attempted.add(peer.model)
        peer.phase = 'applying'
        self.progress('Apply')
        self._send(peer, 0x0a)

    def _models(self):
        return (self.family.case,) if self.case_only else self.family.buds

    def _read_case_asset(self, peer):
        item = peer.inbound
        if not item or peer.paused or not peer.supported or peer.model != self.family.case:
            return
        root = self.peers[0]
        if root.model not in self.family.buds or not root.supported:
            return
        if not item.accepted:
            item.accepted = True
            self._send(peer, 0x0d, item.body)
        request = item.next_request()
        if request:
            self._send(peer, 6, request)

    def _incoming(self, peer, body):
        if len(body) != 30 or not peer.route:
            return
        if body[:4] == b'MTIC':
            if self.family != PRO3 or peer.model not in ('', self.family.case):
                return
        elif body[:4] == b'IM4M':
            if peer.model != self.family.case or peer.phase not in SERVING:
                return
            if not self.family.signing:
                raise RuntimeError('Unexpected personalization request from case')
        else:
            return
        if peer.inbound:
            if peer.inbound.body != body:
                raise RuntimeError('Case changed the announced asset during transfer')
            if peer.inbound.accepted:
                self._send(peer, 0x0d, body)
                if peer.inbound.complete:
                    self._send(peer, 9, struct.pack('>HH', peer.inbound.handle, 1))
            return
        if body[:4] == b'IM4M' and peer.ticket_id:
            raise RuntimeError('Unexpected personalization request from case')
        peer.inbound = _Inbound(body)
        self._read_case_asset(peer)

    def _withdraw_diagnostic(self, peer, handle):
        prior = self._previous.get(PRO3.case)
        if prior and prior.route == peer.route and prior.case_notice and prior.case_notice[6:8] == handle:
            self._previous = {name: p for name, p in self._previous.items() if name != PRO3.case}
        if peer.case_notice and peer.case_notice[6:8] == handle:
            peer.case_notice = None
        item = peer.inbound
        if item and item.tag == b'MTIC' and item.body[6:8] == handle:
            peer.inbound = None
            if item.accepted:
                self._send(peer, 0x10, handle)
                self._read_missing(peer)

    def _case_reply(self, peer, body):
        item = peer.inbound
        if not item or not item.accepted or not item.receive(body):
            return
        self._last_progress = time.monotonic()
        if not item.complete:
            self._read_case_asset(peer)
            return
        if item.tag == b'IM4M':
            challenge = bytes(item.data)
            try:
                request = airpods_case.request(challenge, peer.asset_id, self.image)
            except ValueError as error:
                raise RuntimeError('Invalid case personalization challenge') from error
        self._send(peer, 9, struct.pack('>HH', item.handle, 1))
        if item.tag == b'IM4M':
            # Signing may take longer than the Pico's 5 s lease. The main thread
            # continues receiving UARP and discards results on route loss.
            self.progress('Sign')
            self._worker = ThreadPoolExecutor(max_workers=1)
            self._retire_signing = Event()
            self._signing = peer, self._worker.submit(
                airpods_case.personalize, challenge, request, self._retire_signing)

    def _publish_ticket(self):
        peer, job = self._signing
        if not job.done() or peer.paused:
            return
        self._signing = None
        if self.peers.get(peer.route) is not peer or peer.phase not in SERVING:
            raise _LinkChanged('Personalization route expired')
        peer.ticket = job.result()
        self.progress('CaseData' if peer.served else 'Transfer')
        peer.ticket_id = peer.asset_id % 65534 + 1
        self._send(peer, 5, struct.pack('>4sHH16xIH', b'IM4M', 2, peer.ticket_id, len(peer.ticket), 1))

    def _range(self, peer, body):
        handle, offset, requested = struct.unpack('>HIH', body)
        firmware = handle == peer.asset_id
        ticket = peer.ticket if handle == peer.ticket_id else None
        size = self.image.size if firmware else len(ticket) if ticket else 0
        status, data = 0, b''
        if not size:
            status = 0x11
        elif offset >= size:
            status = 4
        elif not requested:
            status = 5
        else:
            headers = 34 if peer.route else 26
            maximum = min(206 if self.case_only else 971,
                          getattr(self.transport, 'tx_max', 1005) - headers)
            if maximum < 1:
                raise RuntimeError('Negotiated dongle MTU cannot carry firmware data')
            count = min(requested, size - offset, maximum)
            data = self.image.read(offset, count) if firmware else ticket[offset:offset+count]
        self._send(peer, 7, struct.pack('>H', status) + body + struct.pack('>H', len(data)) + data)
        if data:
            if firmware:
                if not peer.served and self.image.contains_payload(peer.model, offset, len(data)):
                    peer.served = True
                    if self.case_only:
                        self.progress('CaseData')
            elif offset + len(data) > len(peer.inbound.data):
                # Reading just the echoed challenge does not fetch the ticket.
                peer.ticket_served = True
            peer.phase = 'transferring'
            self._last_progress = time.monotonic()

    def _processed(self, peer, body):
        handle, flags = struct.unpack('>HH', body)
        if not handle or handle not in (peer.asset_id, peer.ticket_id):
            return
        self._send(peer, 0x0f, body)
        if peer.phase not in SERVING:
            return
        if flags != 1:
            peer.phase = 'declined'
            return
        if handle == peer.asset_id and peer.served:
            peer.firmware_processed = True
        if handle == peer.ticket_id and peer.ticket_served:
            peer.ticket_processed = True
            peer.ticket = None
            peer.inbound = None
        if peer.firmware_processed and (not self.case_only or not self.family.signing or peer.ticket_processed):
            self._apply(peer)

    def _transfer(self, peer, kind, body):
        if (kind == 0x0d and peer.phase == 'offered' and not peer.offer_acknowledged and
                body == self.image.offer(peer.asset_id)):
            peer.offer_acknowledged = True
            peer.recheck_at = None
        elif kind == 6 and len(body) == 8 and peer.phase in SERVING:
            self._range(peer, body)
        elif kind == 8 and body in (b'\x00\x01', b'\x00\x02'):
            peer.paused = body[1] == 1
            peer.recheck_at = None
            self._send(peer, 0x0e, body)
            self._read_case_asset(peer)
        elif kind == 9 and len(body) == 4:
            self._processed(peer, body)
        elif kind == 0x0b and len(body) == 4 and peer.phase == 'applying':
            status, disposition = struct.unpack('>HH', body)
            if status == 0 and disposition == 1:
                peer.phase = 'accepted'
            elif status == 0 and disposition in (3, 6):
                peer.phase = 'deferred'
            else:
                peer.phase = 'declined'

    def _feed(self, packet):
        if not 14 <= len(packet) <= 4096 or packet[:6] != HEADER or int.from_bytes(packet[6:8], 'little') != len(packet) - 8:
            return
        message = _unpack_message(packet[8:])
        if message is None:
            return
        kind, body = message
        root = self.peers[0]
        if kind in (0x17, 0x19):
            self._reachability(kind, body)
            return
        peer = root
        if kind == 0x1b:
            if len(body) < 8:
                return
            route, = struct.unpack_from('>H', body)
            message = _unpack_message(body[2:])
            if message is None:
                return
            peer = self.peers.get(route)
            if root.protocol < 5:
                self._send(root, 0x1c, struct.pack('>HH', 0 if peer and route else 0x0c, route))
            if peer is None or not route:
                return
            kind, body = message
        if kind in (0, 2, 4, 0xffff):
            self._identify(peer, kind, body)
            if self.case_only and self.image and kind == 0xffff:
                for other in self.peers.values():
                    self._read_case_asset(other)
            return
        if self.case_only and peer.route and kind == 0x0c and len(body) == 2:
            self._withdraw_diagnostic(peer, body)
            return
        if not self.image:
            # Read-only discovery retains just the announcement, never its payload.
            if self.case_only and peer.route and kind == 5 and len(body) == 30 and body[:4] == b'MTIC':
                peer.case_notice = body
            return
        if self.case_only and kind == 5:
            self._incoming(peer, body)
        elif peer.model in self._models() and peer.supported:
            if kind == 7 and self.case_only:
                self._case_reply(peer, body)
            elif kind == 0x0f and peer.inbound and peer.inbound.tag == b'MTIC' and peer.inbound.complete:
                if body == struct.pack('>HH', peer.inbound.handle, 1):
                    peer.inbound = None
                    self._read_missing(peer)
            else:
                self._transfer(peer, kind, body)

    def _results(self):
        return {p.model: Component(p.model, p.route, p.protocol, _build(p.active), _build(p.staged), p.phase,
                                   p.case_notice if p.model == PRO3.case else None)
                for p in self.peers.values() if self.family and p.model in (*self.family.buds, self.family.case)}

    def _discover(self, timeout):
        if not math.isfinite(timeout) or timeout <= 0:
            raise ValueError('Discovery timeout must be positive and finite')
        if self.started:
            raise RuntimeError('Open a fresh dongle update session for this operation')
        self.started = True
        self._read_missing(self.peers[0])
        deadline = time.monotonic() + timeout
        retry_at = time.monotonic() + 2
        retries = 0
        probe = None if self.image else getattr(self.transport, 'route_hints', None)
        while (remaining := deadline - time.monotonic()) > 0:
            root = self.peers[0]
            if self.family and root.phase == 'discovered':
                ready = {p.model for p in self.peers.values() if p.phase == 'discovered'
                         and not (self.case_only and p.inbound)}
                if ready.issuperset(self._models()):
                    break
            if retries < 2 and time.monotonic() >= retry_at:
                for peer in self.peers.values():
                    if peer.phase == 'discovering':
                        self._read_missing(peer)
                retries += 1
                retry_at = time.monotonic() + 2
            if retries and probe and self.family and root.model:
                if len(self.peers) < 3 and set(self._models()).difference(p.model for p in self.peers.values()):
                    for route in probe():
                        if route not in self.peers and route not in self._withdrawn and len(self.peers) < 3:
                            self.peers[route] = _Peer(route, hinted=True)
                            self._read_missing(self.peers[route])
                probe = None
            wait = min(remaining, max(.01, retry_at - time.monotonic())) if retries < 2 else remaining
            packet = self._receive(wait)
            if packet is not None:
                self._feed(packet)
        return self._results()

    def discover(self, timeout=15):
        return self._discover(timeout)

    def verify(self, catalog_build, timeout=15):
        release_order(catalog_build)
        self._discover(timeout)
        for peer in self.peers.values():
            if self.family and peer.model in self._models():
                peer.phase = 'verified' if _build(peer.active) == catalog_build else 'not-active'
        return self._results()

    def _offer(self, peer, asset_id):
        peer.asset_id = asset_id
        peer.phase = 'offered'
        self._send(peer, 5, self.image.offer(asset_id))

    def install(self, verified_stream, catalog_build, *, before_apply=None, attempted_models=(),
                discovery_timeout=15, timeout_s=3600, idle_timeout=120):
        if not all(math.isfinite(t) and t > 0 for t in (timeout_s, idle_timeout)):
            raise ValueError('Update timeouts must be positive and finite')
        deadline = time.monotonic() + timeout_s
        image = _Image(verified_stream, catalog_build)
        if image.family not in FAMILIES or self.family and self.family != image.family:
            raise RuntimeError('Verified image belongs to a different firmware family')
        if self.case_only:
            image.check_case_layout()
        self.family = image.family
        self.image = image
        self._discover(min(discovery_timeout, deadline - time.monotonic()))
        selected = [p for p in self.peers.values() if p.model in self._models()]
        if ({p.model for p in selected} != set(self._models()) or
                any(not p.supported or p.phase != 'discovered' or _build(p.active) is None or
                    (p.inbound and p.model == self.family.case) for p in [self.peers[0], *selected])):
            raise RuntimeError('Missing a matching primary and target with supported protocol and fresh versions. '
                               + RECONNECT_HINT)
        # Check the whole selection before offering or applying either earbud.
        blocked = any(p.active > image.version or p.staged not in (EMPTY, image.version) for p in selected)
        self.before_apply = before_apply
        self.attempted = set(attempted_models)
        first_id = secrets.randbelow(65534) + 1
        try:
            for index, peer in enumerate(selected):
                if time.monotonic() >= deadline:
                    raise TimeoutError('AirPods update time limit reached')
                if peer.active == image.version:
                    peer.phase = 'up-to-date'
                elif peer.model in self.attempted:
                    peer.phase = 'awaiting-readback'
                elif peer.active > image.version:
                    peer.phase = 'declined'
                elif blocked:
                    peer.phase = 'deferred'
                elif peer.staged == image.version:
                    self._apply(peer)
                else:
                    self._offer(peer, (first_id - 1 + index) % 65534 + 1)
            self._last_progress = time.monotonic()
            while any(p.phase not in TERMINAL for p in selected):
                remaining = min(deadline, self._last_progress + idle_timeout) - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError('Timed out waiting for AirPods firmware update progress')
                if self.case_only and selected[0].recheck_at is not None:
                    child = selected[0]
                    wait = child.recheck_at - time.monotonic()
                    if not self._can_reprobe(child):
                        child.recheck_at = None
                    elif wait <= 0:
                        selected[0] = self._reprobe_case(child, min(deadline, self._last_progress + idle_timeout,
                                                                   time.monotonic() + 15))
                        continue
                    else:
                        remaining = min(remaining, wait)
                packet = self._receive(min(.1, remaining) if self._signing else remaining)
                if packet is not None:
                    self._feed(packet)
                if self._signing:
                    self._publish_ticket()
        except (TimeoutError, _LinkChanged):
            if not self.attempted:
                raise
            for peer in selected:
                if peer.phase == 'applying':
                    peer.phase = 'awaiting-readback'
                elif peer.phase not in TERMINAL:
                    peer.phase = 'interrupted'
        finally:
            if self._worker:
                self._retire_signing.set()
                self._worker.shutdown(wait=False, cancel_futures=True)
        return self._results()
