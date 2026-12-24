import collections
import hashlib
import plistlib
import io
import pathlib
import struct
import sys
import unittest
from concurrent.futures import Future
from contextlib import contextmanager
from unittest.mock import patch

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'dongle'))
import airpods_uarp as u
import airpods_catalog as c
import airpods_case as case
import airpods_update as update


OLD = (8, 1, 41, 0)
TARGET = (9, 1, 47, 0)
ZERO = (0, 0, 0, 0)


def image():
    size = 2000
    header = struct.pack('>11I', 3, 44, size, *TARGET, 0, 0, 44, 40)
    row = struct.pack('>2I16x4I', 40, 0x46544142, 0, 0, 84, size - 84)
    return io.BytesIO(header + row + bytes((i % 251 for i in range(size - 84))) + b'external trailer')


def frame(route, kind, body=b''):
    msg = struct.pack('>3H', kind, len(body), 41) + body
    if route:
        msg = struct.pack('>4H', 0x1b, len(msg) + 2, 39, route) + msg
    return bytes.fromhex('04 00 04 00 4f 00') + struct.pack('<H', len(msg)) + msg


class Fixture:
    def __init__(self):
        self.routes = {0: 'A3064', 9: 'A3063', 17: 'A3122'}
        self.state = {model: (OLD, ZERO) for model in self.routes.values()}
        self.protocol = {0: (0, 6, 0), 9: (0, 5), 17: (0, 6)}
        self.queue = collections.deque()
        self.tx = []
        self.handles = {}
        self.announced = False
        self.now = 0
        self.fail_apply = None
        self.on_offer = self.range_after_offer
        self.on_range = self.processed_after_range
        self.apply_disposition = 1

    def send(self, raw):
        assert raw[:6] == bytes.fromhex('04 00 04 00 4f 00')
        assert struct.unpack_from('<H', raw, 6)[0] == len(raw) - 8
        kind, length, seq = struct.unpack_from('>3H', raw, 8)
        assert length == len(raw) - 14 and seq
        route, body = 0, raw[14:]
        if kind == 0x1b:
            route, kind, length, seq = struct.unpack_from('>4H', body)
            body = body[8:]
            assert length == len(body) and seq
        self.tx.append((route, kind, body))
        if kind == 0:
            self.queue.append(frame(route, 0))
            if route == 0 and not self.announced:
                self.announced = True
                for child in reversed([n for n in self.routes if n]):
                    self.queue.append(frame(0, 0x17, struct.pack('>H', child)))
        elif kind == 1:
            assert body == b'\x00\x07'
            vals = self.protocol[route]
            self.queue.append(frame(route, 2, struct.pack('>' + 'H' * len(vals), *vals)))
        elif kind == 0xffff:
            assert body == u.MODEL_QUERY
            self.queue.append(frame(route, kind, u.MODEL_REPLY + self.routes[route].encode()))
        elif kind == 3:
            prop = int.from_bytes(body, 'big')
            value = self.state[self.routes[route]][prop - 5]
            self.queue.append(frame(route, 4, struct.pack('>H6I', 0, prop, 16, *value)))
        elif kind == 5:
            tag, flag, handle, *info = struct.unpack('>IHH5IH', body)
            assert (tag, flag) == (0, 1) and handle and info == [*TARGET, 2000, 1]
            self.handles[route] = handle
            self.on_offer(route, handle)
        elif kind == 7:
            self.on_range(route, body)
        elif kind == 0x0a:
            if self.fail_apply == route:
                raise RuntimeError('link closed after write')
            self.queue.append(frame(route, 0x0b, struct.pack('>HH', 0, self.apply_disposition)))

    def range_after_offer(self, route, handle):
        self.queue.append(frame(route, 6, struct.pack('>HIH', handle, 95, 1024)))

    def processed_after_range(self, route, body):
        handle = self.handles[route]
        self.queue.append(frame(route, 9, struct.pack('>HH', handle, 1)))

    def receive(self, timeout):
        if self.queue:
            return self.queue.popleft()
        self.now += timeout
        return None

    def writes(self, kind):
        return [(route, body) for route, typ, body in self.tx if typ == kind]

    def clock(self):
        return patch.object(u.time, 'monotonic', side_effect=lambda: self.now)


class UarpTests(unittest.TestCase):
    def test_secondary_readback_reprobes_route_announced_only_once(self):
        f = Fixture()
        f.state['A3064'] = (TARGET, ZERO)
        with f.clock():
            inventory = u.UarpSession(f).discover()
            transfer = u.UarpSession(f, previous=inventory).install(image(), '9B47')
            self.assertEqual([(9, b'')], f.writes(10))
            f.tx.clear()
            f.state['A3063'] = (OLD, TARGET)

            def finish_boot(seconds):
                f.now += seconds
                f.state['A3063'] = (TARGET, ZERO)

            with patch.object(update, 'UpdateTransport') as transport, patch.object(update.time, 'sleep', finish_boot):
                transport.return_value.send.side_effect = f.send
                transport.return_value.receive.side_effect = f.receive
                current = update._secondary_readback(None, None, ['A3063'], '9B47', f.now + 12, c.PRO3, transfer)
            self.assertIsNotNone(current)
            self.assertEqual('9B47', current['A3063'].active)
            self.assertEqual([0, 9, 0, 9], [route for route, _ in f.writes(0)])
            self.assertFalse(f.writes(5) or f.writes(10))

    def test_hints_skip_live_and_withdrawn_routes_and_never_run_in_bulk(self):
        f = Fixture()
        f.announced = True
        f.queue.extend([frame(0, 0x17, struct.pack('>H', 9)), frame(0, 0x19, struct.pack('>H', 17))])
        with f.clock(), patch.object(f, 'route_hints', create=True, return_value=(9, 17)) as probe:
            self.assertNotIn(c.PRO3.case, u.UarpSession(f, case_only=True).discover())
            probe.assert_called_once()
            self.assertEqual([0, 9], [r for r, _ in f.writes(0)])
            probe.reset_mock()
            with self.assertRaises(RuntimeError):
                u.UarpSession(f).install(image(), '9B47')
            probe.assert_not_called()
            self.assertFalse(f.writes(5) or f.writes(10))

    def test_live_route_takes_precedence_over_a_stale_hint(self):
        f = Fixture()
        f.announced = True
        f.routes[17] = 'A3059'
        f.routes[19] = c.PRO3.case
        f.protocol[19] = (0, 6)
        f.state[c.PRO3.case] = TARGET, ZERO
        f.route_hints = lambda: (9, 17)
        send = f.send

        def announce(raw):
            send(raw)
            if f.tx[-1][:2] == (17, 0xffff):
                f.queue.append(frame(0, 0x17, struct.pack('>H', 19)))

        f.send = announce
        with f.clock():
            result = u.UarpSession(f, case_only=True).verify('9B47')
            self.assertEqual(19, result[c.PRO3.case].route)
            self.assertEqual('verified', result[c.PRO3.case].phase)
            self.assertEqual([(0, struct.pack('>HH', 0, 19))], f.writes(0x18))
            self.assertFalse(f.writes(5) or f.writes(10))

    def test_inventory_and_verify_distinguish_active_staged_and_case(self):
        for verify in (True, False):
            f = Fixture()
            f.state['A3063'] = (OLD, TARGET)
            f.state['A3064'] = (TARGET, ZERO)
            with f.clock():
                session = u.UarpSession(f)
                result = session.verify('9B47') if verify else session.discover()
                with self.assertRaisesRegex(RuntimeError, 'fresh'):
                    session.discover()
            self.assertEqual('9B47', result['A3064'].active)
            self.assertIsNone(result['A3064'].staged)
            self.assertEqual('9B47', result['A3063'].staged)
            self.assertEqual('8B41', result['A3063'].active)
            self.assertEqual('verified' if verify else 'discovered', result['A3064'].phase)
            self.assertEqual('not-active' if verify else 'discovered', result['A3063'].phase)
            self.assertFalse(f.writes(5) or f.writes(7) or f.writes(0x0a))

    def test_install_both_verified_earbuds_never_offers_case(self):
        f = Fixture()
        marked = []
        def before(model):
            self.assertNotIn((next(r for r, m in f.routes.items() if m == model), b''), f.writes(0x0a))
            marked.append(model)
        with f.clock():
            result = u.UarpSession(f).install(image(), '9B47', before_apply=before)
        self.assertEqual(u.BUDS, set(marked))
        self.assertEqual({0, 9}, set(f.handles))
        self.assertEqual(2, len(set(f.handles.values())))
        self.assertEqual({'accepted'}, {result[m].phase for m in marked})
        for route, body in f.writes(7):
            status, handle, offset, requested, count = struct.unpack_from('>HHIHH', body)
            self.assertEqual((0, f.handles[route], 95, 1024, 971), (status, handle, offset, requested, count))
            self.assertEqual(image().getvalue()[95:95+971], body[12:])
        self.assertEqual('8B41', result['A3064'].active)  # Apply acknowledgement is not fresh readback.

    def test_pending_apply_is_never_replayed_and_other_bud_can_finish(self):
        f = Fixture()
        f.state['A3064'] = (OLD, TARGET)
        with f.clock():
            result = u.UarpSession(f).install(image(), '9B47', attempted_models=['A3064'])
        self.assertEqual('awaiting-readback', result['A3064'].phase)
        self.assertEqual('accepted', result['A3063'].phase)
        self.assertEqual({9}, set(f.handles))
        self.assertEqual([(9, b'')], f.writes(0x0a))
        self.assertFalse(any(route == 0 for route, _ in f.writes(7)))

    def test_smaller_negotiated_mtu_caps_each_routed_range(self):
        f = Fixture()
        f.tx_max = 672
        with f.clock():
            u.UarpSession(f).install(image(), '9B47')
        for route, body in f.writes(7):
            self.assertEqual(672, len(body) + (22 if route else 14))

    def test_fresh_staged_target_can_apply_once_and_link_loss_is_uncertain(self):
        f = Fixture()
        f.state['A3064'] = (OLD, TARGET)
        f.fail_apply = 0
        marked = []
        with f.clock():
            result = u.UarpSession(f).install(image(), '9B47', before_apply=marked.append)
        self.assertEqual(['A3064'], marked)
        self.assertEqual('awaiting-readback', result['A3064'].phase)
        self.assertEqual('interrupted', result['A3063'].phase)
        self.assertFalse(f.writes(5))
        self.assertEqual([(0, b'')], f.writes(0x0a))

    def test_declined_unsupported_protocol_missing_ear_or_duplicate_identity(self):
        for change in ('v4', 'v7', 'v6 nonzero extension', 'v5 extension', 'missing', 'duplicate', 'root-case'):
            f = Fixture()
            if change == 'missing':
                del f.routes[9]
            elif change == 'duplicate':
                f.routes[9] = f.routes[0]
            elif change == 'root-case':
                f.routes[0] = 'A3122'
            else:
                f.protocol[9] = {'v4': (0,4), 'v7': (0,7), 'v6 nonzero extension': (0,6,1),
                                 'v5 extension': (0,5,0)}[change]
            with self.subTest(change=change), f.clock(), self.assertRaises(RuntimeError):
                u.UarpSession(f).install(image(), '9B47')
            self.assertFalse(f.writes(5) or f.writes(0x0a))
        f = Fixture()
        del f.routes[9]
        with f.clock():
            self.assertNotIn('A3063', u.UarpSession(f).discover(timeout=4))

    def test_other_staged_or_newer_active_no_changes(self):
        for staged, phase in (((8,2,1,0), 'deferred'), (ZERO, 'declined')):
            f = Fixture()
            f.state['A3064'] = (TARGET, ZERO)
            f.state['A3063'] = (OLD if staged != ZERO else (10,0,1,0), staged)
            with f.clock():
                result = u.UarpSession(f).install(image(), '9B47')
            self.assertFalse(f.writes(5) or f.writes(0x0a))
            self.assertEqual('up-to-date', result['A3064'].phase)
            self.assertEqual(phase, result['A3063'].phase)

    def test_conflict_blocks_both_offers_and_staged_apply_in_either_order(self):
        for route in (0, 9):
            for blocked in ((OLD, (8, 2, 1, 0)), ((10, 0, 1, 0), ZERO)):
                for ready in (ZERO, TARGET):
                    f = Fixture()
                    f.state[f.routes[route]] = blocked
                    f.state[f.routes[9-route]] = OLD, ready
                    with self.subTest(route=route, blocked=blocked, ready=ready), f.clock():
                        result = u.UarpSession(f).install(image(), '9B47')
                        self.assertFalse(f.writes(5) or f.writes(10))
                        self.assertEqual('deferred', result[f.routes[9-route]].phase)

    def test_ranges_do_not_disclose_trailer_or_serve_another_handle(self):
        f = Fixture()
        f.state['A3063'] = (TARGET, ZERO)
        def requests(route, handle):
            f.queue.append(frame(route, 9, struct.pack('>HH', handle, 1)))  # Can't Apply before any served range.
            for h, off, length in ((handle ^ 1, 0, 4), (handle, 2000, 1), (handle, 0, 0), (handle, 1996, 16)):
                f.queue.append(frame(route, 6, struct.pack('>HIH', h, off, length)))
        f.on_offer = requests
        f.on_range = lambda route, body: f.processed_after_range(route, body) if body[:2] == b'\0\0' else None
        with f.clock():
            result = u.UarpSession(f).install(image(), '9B47')
        self.assertEqual('accepted', result['A3064'].phase)
        self.assertEqual([0x11, 4, 5, 0], [int.from_bytes(b[:2], 'big') for _, b in f.writes(7)])
        self.assertEqual(image().getvalue()[1996:2000], f.writes(7)[-1][1][12:])
        self.assertEqual(1, len(f.writes(0x0a)))

    def test_wrong_catalog_build_or_stale_session_never_sends_offer(self):
        f = Fixture()
        with f.clock(), self.assertRaises(ValueError):
            u.UarpSession(f).install(image(), '9B48')
        self.assertFalse(f.tx)
        f.on_offer = lambda r, h: f.queue.append(frame(0, 0))
        with f.clock(), self.assertRaisesRegex(RuntimeError, 'restarted'):
            u.UarpSession(f).install(image(), '9B47')
        self.assertFalse(f.writes(7) or f.writes(0x0a))


def tlv(key, value):
    return struct.pack('>II', 0x88b29100 | key, len(value)) + value


def measurements(digests, wire):
    flags = b'\x01\x00' if wire else b'\0\x01'
    return b''.join(tlv(16, tlv(17, tag) + tlv(18, case.NAMES[tag].encode()) + tlv(19, digest)
                        + tlv(20, b'\0\2') + tlv(21, flags) + tlv(22, flags) + tlv(23, b'\0\1'))
                    for tag, digest in digests.items())


def case_image(family, digests=None):
    rows = (b'FTAB', *family.case_tags)
    start = 44 + 40 * len(rows)
    stock = b''
    if digests:
        stock = tlv(0, struct.pack('>I', 1)) + tlv(3, b'Rap') + measurements(digests, False)
    table = b''.join(struct.pack('>I4s16x4I', 40, tag, start, len(stock) if tag == family.signing else 0,
                                 1024 + i * 512, 512) for i, tag in enumerate(rows))
    size = 1024 + 512 * len(rows)
    head = struct.pack('>11I', 3, 44, size, *TARGET, 0, 0, 44, len(table))
    stream = io.BytesIO((head + table + stock).ljust(size, b'x'))
    stream.family = family
    return stream


NONCE = b'12345678'
HASH = hashlib.sha384(NONCE).digest()[:32]


def challenge(family, asset_id, digests, index, domain=1):
    meta = tlv(1, family.signing) + tlv(3, b'Rap') + tlv(6, struct.pack('>Q', 789))
    meta += tlv(7, NONCE) + tlv(8, HASH) + tlv(24, b'\0') + measurements(digests, True)
    fields = {4: 22, 5: 0x2024, 9: domain, 10: 1, 11: 1, 12: 0, 14: index, 15: 16}
    meta += b''.join(tlv(k, struct.pack('>I', v)) for k, v in fields.items())
    header = struct.pack('>21I', 2, 44, len(meta)+94, *ZERO, 84, 10, 44, 40,
                         40, 0x494D344D, *ZERO, 94, len(meta), 0, 0)
    return header + tlv(2, struct.pack('>H', asset_id)) + meta


def ticket(digests, nonce=HASH, board=22, chip=0x2024, domain=1, ecid=789):
    def der(tag, data):
        length = bytes([len(data)]) if len(data) < 128 else b'\x82' + struct.pack('>H', len(data))
        return bytes([tag]) + (b'\0' if tag == 255 else b'') + length + data

    def field(name, tag, data):
        return der(255, der(48, der(22, name) + der(tag, data)))

    props = field(b'BNCH', 4, nonce)
    for k, v in ((b'ECID', ecid), (b'BORD', board), (b'CHIP', chip), (b'SDOM', domain)):
        props += field(k, 2, struct.pack('>I', v))
    manifest = field(b'MANP', 49, props)
    for tag, digest in digests.items():
        manifest += field(tag, 49, field(b'DGST', 4, digest))
    return der(48, der(22, b'IM4M') + der(2, b'\0') + der(49, field(b'MANB', 49, manifest))
               + der(4, b'\x01') + der(48, b'\x01'))


def success(value):
    return b'STATUS=0&MESSAGE=SUCCESS&REQUEST_STRING=' + plistlib.dumps({'Rap,Ticket': value})


class CaseFixture(Fixture):
    def __init__(self, family, source):
        super().__init__()
        self.pending_job = None
        self.family = family
        self.routes = {0: family.buds[0], 9: family.buds[1], 17: family.case}
        self.state = {model: (OLD, ZERO) for model in self.routes.values()}
        self.source = source
        self.challenge = None
        self.ticket_offset = None
        self.digests = {tag: hashlib.sha384(tag).digest() for tag in case.NAMES
                        if tag != b'icnf' or family == c.PRO3}

    @contextmanager
    def clock(self):
        # A real worker can still be waiting for CPU when the fake clock reaches the idle timeout.
        def submit(fn, *args):
            assert self.pending_job is None
            job = Future()
            self.pending_job = job, fn, args
            return job

        with super().clock(), patch.object(u, 'ThreadPoolExecutor') as pool:
            pool.return_value.submit.side_effect = submit
            yield

    def receive(self, timeout):
        packet = super().receive(timeout)
        if packet is None and self.pending_job:
            job, fn, args = self.pending_job
            self.pending_job = None
            try:
                job.set_result(fn(*args))
            except Exception as error:
                job.set_exception(error)
        return packet

    def send(self, raw):
        routed = struct.unpack_from('>H', raw, 8)[0] == 0x1b
        kind = struct.unpack_from('>H', raw, 16 if routed else 8)[0]
        if kind == 5:
            assert routed and int.from_bytes(raw[14:16], 'big') == 17
            body = raw[22:]
            self.tx.append((17, kind, body))
            tag, flag, handle, *info = struct.unpack('>4sHH5IH', body)
            if tag == b'IM4M':
                assert flag == 2 and info[-2] > len(self.challenge)
                offset = len(self.challenge) if self.ticket_offset is None else self.ticket_offset
                self.queue.append(frame(17, 6, struct.pack('>HIH', handle, offset, 512)))
            else:
                assert flag == 1 and info[:4] == list(TARGET)
                self.handles[17] = handle
                self.range_after_offer(17, handle)
            return
        if routed and kind == 6:
            handle, offset, requested = struct.unpack_from('>HIH', raw, 22)
            assert handle == 77 and requested <= 192
            data = self.challenge[offset:offset+min(127, requested)]
            self.queue.append(frame(17, 7, b'\0\0' + raw[22:] + struct.pack('>H', len(data)) + data))
            return
        super().send(raw)

    def range_after_offer(self, route, handle):
        assert route == 17
        self.queue.append(frame(route, 6, struct.pack('>HIH', handle, 1536, 1024)))
        if self.family.signing:
            index = self.family.case_tags.index(self.family.signing) + 1
            self.challenge = challenge(self.family, handle, self.digests, index)
            self.queue.append(frame(route, 5, struct.pack('>4sHH16xIH', b'IM4M', 2, 77, len(self.challenge), 1)))

    def processed_after_range(self, route, body):
        assert len(body) == 12+206
        handle = int.from_bytes(body[2:4], 'big')
        self.queue.append(frame(route, 9, struct.pack('>HH', handle, 1)))


@patch('builtins.print', new=lambda *a, **k: None)
class FamilyTests(unittest.TestCase):
    def test_all_seven_families_install_only_earbuds_on_plain_install(self):
        for family in c.FAMILIES:
            f = Fixture()
            f.routes = {0: family.buds[0], 9: family.buds[1], 17: family.case}
            f.state = {m: (OLD, ZERO) for m in f.routes.values()}
            stream = image()
            stream.family = family
            with self.subTest(model=family.name), f.clock():
                self.assertEqual(set(f.routes.values()), set(u.UarpSession(f).install(stream, '9B47')))
                self.assertEqual({0, 9}, set(f.handles))
                self.assertEqual({0, 9}, {r for r, _ in f.writes(10)})

    def test_case_only_signed_and_packaged(self):
        for family in c.FAMILIES:
            f = CaseFixture(family, None)
            f.source = case_image(family, f.digests)
            with self.subTest(model=family.name), f.clock(), patch.object(case, '_post', return_value=success(ticket(f.digests))) as post:
                result = u.UarpSession(f, case_only=True).install(f.source, '9B47')
                self.assertEqual('accepted', result[family.case].phase)
                self.assertEqual([(17, b'')], f.writes(10))
                self.assertEqual(1 if family.signing else 0, post.call_count)
                if family.signing:
                    self.assertEqual(HASH, plistlib.loads(post.call_args.args[0])['Rap,Nonce'])
                    self.assertEqual(2, len(f.writes(5)))
                    self.assertEqual(2, len(f.writes(15)))

    def test_signing_contacts_only_apple_and_rejects_redirects_and_oversize(self):
        for status, data in ((200, b'OK'), (302, b'redirect'), (200, bytes(case.MAX_REPLY + 1))):
            with self.subTest(status=status), patch.object(case.http.client, 'HTTPSConnection') as connect:
                conn = connect.return_value
                response = conn.getresponse.return_value.__enter__.return_value
                response.status = status
                response.read1.side_effect = io.BytesIO(data).read1
                response.isclosed.return_value = False
                if data == b'OK':
                    self.assertEqual(data, case._post(b'<plist/>'))
                else:
                    with self.assertRaises(RuntimeError):
                        case._post(b'<plist/>')
                context = connect.call_args.kwargs['context']
                self.assertTrue(context.check_hostname)
                connect.assert_called_once_with('gs.apple.com', timeout=12, context=context)
                self.assertEqual(('POST', '/TSS/controller?action=2'), conn.request.call_args.args)
                conn.close.assert_called_once()

    def test_invalid_signed_case_ticket_prevents_apply(self):
        f = CaseFixture(c.PRO3, None)
        f.source = case_image(c.PRO3, f.digests)
        with f.clock(), patch.object(case, '_post', return_value=success(ticket(f.digests, nonce=bytes(32)))):
            with self.assertRaises(RuntimeError):
                u.UarpSession(f, case_only=True).install(f.source, '9B47')
        self.assertFalse(f.writes(10))

    def test_reprobe_matches_live_identity_and_rejects_replaced_case(self):
        family = c.FAMILIES[3]
        f = CaseFixture(family, case_image(family))
        with f.clock():
            inventory = u.UarpSession(f, case_only=True).discover()
            f.tx.clear()
            session = u.UarpSession(f, case_only=True, previous=inventory)
            self.assertEqual('accepted', session.install(f.source, '9B47')[family.case].phase)
            self.assertEqual([0, 17], [r for r, _ in f.writes(0)])
            f.tx.clear()
            f.routes[17] = c.PRO3.case
            with self.assertRaises(RuntimeError):
                u.UarpSession(f, case_only=True, previous=inventory).install(f.source, '9B47')
            self.assertFalse(f.writes(5) or f.writes(10))

    def test_stalled_case_is_reidentified_once_before_any_payload(self):
        family = c.FAMILIES[3]
        f = CaseFixture(family, case_image(family))
        send_range = f.range_after_offer
        def reannounce(route, handle):
            if len(f.writes(5)) == 1:
                f.queue.extend([frame(0, 0x17, struct.pack('>H', route))] * 2)
            else:
                send_range(route, handle)
        f.range_after_offer = reannounce
        with f.clock():
            result = u.UarpSession(f, case_only=True).install(f.source, '9B47')
        self.assertEqual('accepted', result[family.case].phase)
        self.assertEqual(5, f.now)
        self.assertEqual(2, sum(r == 17 for r, _ in f.writes(0)))
        self.assertEqual(2, len({body[6:8] for _, body in f.writes(5)}))
        self.assertEqual([(17, b'')], f.writes(10))

    def test_case_reprobe_bounded_and_cancelled_by_progress_or_identity_change(self):
        family = c.FAMILIES[3]
        for reason in ('silent', 'replaced', 'ack', 'paused', 'data', 'changed-version'):
            f = CaseFixture(family, case_image(family))
            def stall(route, handle):
                f.queue.append(frame(0, 0x17, struct.pack('>H', route)))
                if reason == 'replaced':
                    f.routes[route] = c.PRO3.case
                elif reason == 'changed-version':
                    f.state[family.case] = OLD, TARGET
                elif reason == 'ack':
                    f.queue.append(frame(route, 0x0d, f.writes(5)[-1][1]))
                elif reason == 'paused':
                    f.queue.append(frame(route, 8, b'\0\1'))
                elif reason == 'data':
                    f.queue.append(frame(route, 6, struct.pack('>HIH', handle, 1536, 1024)))
            f.on_range = lambda *_: None
            f.range_after_offer = stall
            with self.subTest(reason=reason), f.clock():
                failure = u._LinkChanged if reason in ('replaced', 'changed-version') else TimeoutError
                with self.assertRaises(failure):
                    u.UarpSession(f, case_only=True).install(f.source, '9B47')
                self.assertEqual(3 if reason == 'silent' else 1, len(f.writes(5)))
                self.assertFalse(f.writes(10))

    def test_repeated_case_announcement_while_ticket_is_pending(self):
        for handle in (77, 78):
            f = CaseFixture(c.PRO3, None)
            f.source = case_image(c.PRO3, f.digests)
            send = f.send

            def repeat_offer(raw):
                send(raw)
                route, kind, body = f.tx[-1]
                if kind == 5 and body[:4] == b'IM4M':
                    notice = struct.pack('>4sHH16xIH', b'IM4M', 2, handle, len(f.challenge), 1)
                    f.queue.appendleft(frame(route, 5, notice))

            f.send = repeat_offer
            with self.subTest(handle=handle), f.clock(), patch.object(
                    case, '_post', return_value=success(ticket(f.digests))) as post:
                session = u.UarpSession(f, case_only=True)
                if handle == 77:
                    result = session.install(f.source, '9B47')
                    self.assertEqual('accepted', result[c.PRO3.case].phase)
                    self.assertEqual(.1, f.now)
                    self.assertEqual(2, len(f.writes(13)))
                    self.assertEqual(2, len(f.writes(9)))
                    self.assertEqual([(17, b'')], f.writes(10))
                else:
                    with self.assertRaises(RuntimeError):
                        session.install(f.source, '9B47')
                    self.assertFalse(f.writes(10))
                post.assert_called_once()

    def test_case_must_read_more_than_its_own_challenge_before_apply(self):
        f = CaseFixture(c.PRO3, None)
        f.ticket_offset = 0
        with f.clock(), patch.object(case, '_post', return_value=success(ticket(f.digests))):
            with self.assertRaises(TimeoutError):
                u.UarpSession(f, case_only=True).install(case_image(c.PRO3, f.digests), '9B47')
        self.assertFalse(f.writes(10))

    def test_pending_case_diagnostic_only_read_on_explicit_case_install(self):
        body = struct.pack('>4sHH5IH', b'MTIC', 10, 44, *ZERO, 86, 1)
        header = struct.pack('>11I', 2, 44, 86, *ZERO, 0, 0, 44, 40)
        row = struct.pack('>I4s8I', 40, b'MTIC', *ZERO, 84, 1, 85, 1)
        data = header + row + b'ab'
        f = Fixture()
        session = u.UarpSession(f, case_only=True)
        with f.clock():
            session.discover()
            session._feed(frame(17, 5, body))
            self.assertFalse(f.writes(6))
            session.image = u._Image(case_image(c.PRO3), '9B47')
            session._feed(frame(17, 5, body))
            for start, count in [(0,44), (44,40), (84,1), (85,1)]:
                route, req = f.writes(6)[-1]
                self.assertEqual((17, (44, start, count)), (route, struct.unpack('>HIH', req)))
                reply = b'\0\0' + req + struct.pack('>H', count) + data[start:start+count]
                session._feed(frame(17, 7, reply))
            self.assertEqual([(17, struct.pack('>HH', 44, 1))], f.writes(9))
            session._feed(frame(17, 15, f.writes(9)[-1][1]))
            self.assertIsNone(session.peers[17].inbound)
            self.assertFalse(f.writes(5) or f.writes(10))

    def test_case_diagnostic_announced_once_survives_only_matching_discovery(self):
        notice = struct.pack('>4sHH5IH', b'MTIC', 10, 44, *ZERO, 86, 1)
        header = struct.pack('>11I', 2, 44, 86, *ZERO, 0, 0, 44, 40)
        data = header + struct.pack('>I4s8I', 40, b'MTIC', *ZERO, 84, 1, 85, 1) + b'ab'
        for change in (None, 'case', 'primary', 'withdraw'):
            f = Fixture()
            f.state[c.PRO3.case] = TARGET, ZERO
            send = f.send
            discovery = True

            def respond(raw):
                send(raw)
                route, kind, body = f.tx[-1]
                if route != 17:
                    return
                if kind == 0xffff and discovery:
                    f.queue.append(frame(17, 5, notice))
                    if change == 'withdraw':
                        f.queue.append(frame(17, 12, struct.pack('>H', 44)))
                elif kind == 3 and not f.writes(9):
                    f.queue.pop()  # Case withholds both versions until the diagnostic completes.
                elif kind == 6:
                    handle, offset, length = struct.unpack('>HIH', body)
                    self.assertEqual(handle, 44)
                    f.queue.append(frame(17, 7, bytes(2) + body + struct.pack('>H', length)
                                         + data[offset:offset+length]))
                elif kind == 9:
                    f.queue.append(frame(17, 15, body))

            f.send = respond
            with self.subTest(change=change), f.clock():
                inventory = u.UarpSession(f, case_only=True).discover()
                self.assertIsNone(inventory[c.PRO3.case].active)
                self.assertFalse(f.writes(13) or f.writes(6))
                f.tx.clear()
                discovery = False
                if change == 'case':
                    f.routes[17] = 'A3059'
                    f.state['A3059'] = TARGET, ZERO
                elif change == 'primary':
                    f.routes[0], f.routes[9] = f.routes[9], f.routes[0]
                    f.announced = False
                session = u.UarpSession(f, case_only=True, previous=inventory)
                if change:
                    with self.assertRaises(RuntimeError):
                        session.install(case_image(c.PRO3), '9B47')
                    self.assertFalse(f.writes(13) or f.writes(6))
                else:
                    result = session.install(case_image(c.PRO3), '9B47')
                    self.assertEqual('up-to-date', result[c.PRO3.case].phase)
                    self.assertEqual([(17, notice)], f.writes(13))
                    self.assertEqual([(17, struct.pack('>HH', 44, 1))], f.writes(9))
                    self.assertEqual([0, 17], [r for r, _ in f.writes(0xffff)])
                self.assertFalse(f.writes(5) or f.writes(10))

    def test_case_withdraws_only_its_matching_in_progress_diagnostic(self):
        f = Fixture()
        notice = struct.pack('>4sHH5IH', b'MTIC', 10, 44, *ZERO, 86, 1)
        send = f.send
        f.state[c.PRO3.case] = TARGET, ZERO

        def respond(raw):
            send(raw)
            route, kind, body = f.tx[-1]
            if route == 17 and kind == 0xffff:
                f.queue.append(frame(17, 5, notice))
            elif route == 17 and kind == 3 and not f.writes(16):
                f.queue.pop()
            elif route == 17 and kind == 6:
                for source, handle in ((9, 44), (17, 45), (17, 44), (17, 44)):
                    f.queue.append(frame(source, 12, struct.pack('>H', handle)))

        f.send = respond
        with f.clock():
            result = u.UarpSession(f, case_only=True).install(case_image(c.PRO3), '9B47')
            self.assertEqual(0, f.now)
            self.assertEqual('up-to-date', result[c.PRO3.case].phase)
            self.assertEqual([(17, struct.pack('>H', 44))], f.writes(16))
            self.assertFalse(f.writes(9) or f.writes(10))

    def test_challenge_and_reply_bound_to_same_case_and_package(self):
        for family in (c.PRO3, c.FAMILIES[1], c.FAMILIES[2]):
            f = CaseFixture(family, None)
            image = u._Image(case_image(family, f.digests), '9B47')
            index = family.case_tags.index(family.signing) + 1
            valid = challenge(family, 12, f.digests, index)
            req = case.request(valid, 12, image)
            for bad in (challenge(family, 11, f.digests, index), challenge(family, 12, f.digests, 0),
                        challenge(family, 12, f.digests, index, domain=0), valid.replace(HASH, bytes(32)),
                        valid.replace(f.digests[b'rkos'], bytes(48)), valid[:-1]):
                with self.assertRaises(ValueError):
                    case.request(bad, 12, image)
            for mismatch in ('nonce', 'domain', 'board', 'chip', 'ecid', 'digest'):
                bad = (ticket(f.digests | {b'rkos': bytes(48)}) if mismatch == 'digest'
                       else ticket(f.digests, **{mismatch: bytes(32) if mismatch == 'nonce' else 0}))
                with self.assertRaises(ValueError):
                    case._check_ticket(bad, req)

    def test_cross_family_and_incomplete_layout_never_offer(self):
        for problem in ('missing row', 'other case', 'other endpoint', 'other archive', 'unsupported'):
            family = c.FAMILIES[3]
            f = CaseFixture(family, case_image(family))
            if problem == 'missing row':
                f.source = image()
                f.source.family = family
            elif problem == 'other case':
                f.routes[17] = 'A3059'
            elif problem == 'other endpoint':
                f.routes[0] = 'A3064'
            elif problem == 'other archive':
                f.source = case_image(c.FAMILIES[4])
            else:
                f.protocol[17] = (0, 7)
            with self.subTest(problem=problem), f.clock(), self.assertRaises(RuntimeError):
                u.UarpSession(f, family=family, case_only=True).install(f.source, '9B47')
            self.assertFalse(f.writes(5) or f.writes(10))


if __name__ == '__main__':
    unittest.main()
