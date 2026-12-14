import pathlib
import struct
import sys
import unittest
from contextlib import contextmanager
from unittest.mock import patch

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'dongle'))
import audio_diagnostics as diagnostics
from audio_diagnostics import RequestRejected, rpc_request, typed_request


class RpcDongle:
    def __init__(self, reply=b''):
        self.status = bytearray(64)
        self.status[:7] = b'\x02' + diagnostics.HEADER
        struct.pack_into('<I', self.status, 8, 42)
        self.report = bytearray(64)
        self.report[:7] = b'\x03' + diagnostics.HEADER
        struct.pack_into('<I', self.report, 8, 42)
        self.payload = bytearray()
        self.reply = reply
        self.writes = []
        self.change_after_fragment = False

    def get(self, report):
        return (self.status if report == 2 else self.report)[:]

    def set(self, data):
        self.writes.append(bytes(data))
        self.report = bytearray(data)
        offset = struct.unpack_from('<H', data, 18)[0]
        if data[7] in (1, 2, 3, 7):
            assert offset == len(self.payload)
            self.operation = data[7]
            self.payload.extend(data[22:22 + data[20]])
            self.report[21] = 1
            struct.pack_into('<H', self.report, 18, len(self.payload))
            if self.change_after_fragment:
                struct.pack_into('<I', self.status, 8, 43)
            return
        assert data[7] in (4, 6)
        self.report[7] = self.operation
        self.report[21] = 3
        body = self.reply[offset:offset + 42]
        struct.pack_into('<HHB', self.report, 16, len(self.reply), offset, len(body))
        self.report[22:] = bytes(42)
        self.report[22:22 + len(body)] = body


class Clock:
    def __init__(self):
        self.now = 0.

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


def other_transaction(phase, sequence=41, offset=0):
    report = bytearray(64)
    report[:7] = b'\x03' + diagnostics.HEADER
    report[7] = 7
    struct.pack_into('<IIHHBB', report, 8, 42, sequence, 100, offset,
                     min(42, 100 - offset) if phase == 3 else 0, phase)
    return report


class SettingsRpcTest(unittest.TestCase):
    def test_fragmented_raw_write_commits_once_and_pages_reply(self):
        for operation in (1, 2):
            data = bytes(range(256)) * 2
            dongle = RpcDongle(bytes(range(123)))
            self.assertEqual(rpc_request(dongle, data, 42, operation), dongle.reply)
            self.assertEqual(dongle.payload, data)
            self.assertEqual(sum(p[7] == 6 for p in dongle.writes), 1)
            self.assertEqual([struct.unpack_from('<H', p, 18)[0] for p in dongle.writes if p[7] == operation],
                             list(range(0, 512, 42)))

    def test_session_change_aborts_without_commit_or_retry(self):
        dongle = RpcDongle()
        dongle.change_after_fragment = True
        with self.assertRaisesRegex(RuntimeError, 'session changed'):
            rpc_request(dongle, bytes(104), 42, 1)
        self.assertEqual(len(dongle.writes), 1)
        self.assertFalse(any(p[7] == 6 for p in dongle.writes))

    def test_invalid_operation_or_size_never_sends(self):
        dongle = RpcDongle()
        for data, operation in ((b'', 1), (bytes(513), 1), (b'1', 5), (b'1', 6)):
            with self.assertRaises(ValueError):
                rpc_request(dongle, data, operation=operation)
        with self.assertRaises(ValueError):
            typed_request(dongle, bytes(43))
        self.assertFalse(dongle.writes)

    def test_waits_for_legacy_reader_to_finish_last_page_before_one_game_write(self):
        dongle, clock = RpcDongle(b'ok'), Clock()
        observed = []
        real_get = dongle.get
        def get(report):
            if report == 3 and not dongle.writes:
                # The last 16 bytes are still owed to this reader at offset 42.
                index = min(len(observed), 4)
                state = [(1, 0), (2, 0), (3, 0), (3, 42), (3, 84)][index]
                observed.append(state)
                return other_transaction(state[0], offset=state[1])
            return real_get(report)
        with patch.object(dongle, 'get', get), patch.object(diagnostics, 'time', clock):
            self.assertEqual(typed_request(dongle, b'\x04\x00', 42), b'ok')
        self.assertIn((3, 84), observed)
        self.assertEqual([frame[7] for frame in dongle.writes], [7, 6])
        self.assertEqual(struct.unpack_from('<I', dongle.writes[0], 12)[0], 42)

    def test_active_or_progressing_foreign_transaction_times_out_without_writing(self):
        for phase in (1, 2, 3):
            with self.subTest(phase=phase):
                dongle, clock = RpcDongle(), Clock()
                def get(report):
                    if report == 2:
                        return dongle.status[:]
                    return other_transaction(phase, sequence=41 + int(clock.now * 4))
                with patch.object(dongle, 'get', get), patch.object(diagnostics, 'time', clock):
                    with self.assertRaises(RequestRejected) as caught:
                        typed_request(dongle, b'\x04\x00', 42)
                self.assertEqual(caught.exception.code, 2)
                self.assertGreaterEqual(clock.now, 1.99)
                self.assertLess(clock.now, 2.1)
                self.assertFalse(dongle.writes)

    def test_abandoned_complete_page_can_be_claimed_after_quiet_deadline(self):
        dongle, clock = RpcDongle(b'ok'), Clock()
        dongle.report = other_transaction(3, offset=42)
        with patch.object(diagnostics, 'time', clock):
            self.assertEqual(typed_request(dongle, b'\x04\x00', 42), b'ok')
        self.assertGreaterEqual(clock.now, 1.99)
        self.assertLess(clock.now, 2.1)
        self.assertEqual([frame[7] for frame in dongle.writes], [7, 6])

    def test_reconnect_while_waiting_for_host_lock_sends_nothing(self):
        dongle = RpcDongle()
        reads = []
        real_get = dongle.get
        def get(report):
            reads.append(report)
            return real_get(report)
        @contextmanager
        def transaction():
            self.assertIn(2, reads)
            struct.pack_into('<I', dongle.status, 8, 43)
            struct.pack_into('<I', dongle.report, 8, 43)
            yield
        with patch.object(dongle, 'get', get), patch.object(dongle, 'transaction', transaction, create=True):
            with self.assertRaisesRegex(RuntimeError, 'session changed'):
                typed_request(dongle, b'\x04\x00')
        self.assertFalse(dongle.writes)

    def test_host_lock_covers_all_request_and_response_pages(self):
        dongle = RpcDongle(bytes(120))
        locked = False
        real_get, real_set = dongle.get, dongle.set
        @contextmanager
        def transaction():
            nonlocal locked
            self.assertFalse(locked)
            locked = True
            try:
                yield
            finally:
                locked = False
        def get(report):
            if report == 3:
                self.assertTrue(locked)
            return real_get(report)
        def send(frame):
            self.assertTrue(locked)
            real_set(frame)
        with patch.object(dongle, 'transaction', transaction, create=True), patch.object(dongle, 'get', get), \
                patch.object(dongle, 'set', send):
            self.assertEqual(typed_request(dongle, b'\x0b', 42), dongle.reply)
        self.assertFalse(locked)
        self.assertEqual([frame[7] for frame in dongle.writes], [7, 6, 4, 4])

    def test_mismatched_fragment_receipt_cannot_commit(self):
        for wrong in ('operation', 'length'):
            with self.subTest(wrong=wrong):
                dongle, clock = RpcDongle(), Clock()
                real_get = dongle.get
                def get(report):
                    data = real_get(report)
                    if report == 3 and data[21] == 1:
                        if wrong == 'operation':
                            data[7] = 2
                        else:
                            struct.pack_into('<H', data, 16, 200)
                    return data
                with patch.object(dongle, 'get', get), patch.object(diagnostics, 'time', clock):
                    with self.assertRaises((TimeoutError, RuntimeError)):
                        typed_request(dongle, b'\x04\x00', 42)
                self.assertEqual([frame[7] for frame in dongle.writes], [7])

    def test_lost_commit_receipt_never_replays_game_write(self):
        dongle, clock = RpcDongle(), Clock()
        real_get = dongle.get
        def get(report):
            data = real_get(report)
            if report == 3 and data[21] == 3:
                data[21] = 2
            return data
        with patch.object(dongle, 'get', get), patch.object(diagnostics, 'time', clock):
            with self.assertRaises(TimeoutError):
                typed_request(dongle, b'\x04\x00', 42)
        self.assertEqual([frame[7] for frame in dongle.writes], [7, 6])


if __name__ == '__main__':
    unittest.main()
