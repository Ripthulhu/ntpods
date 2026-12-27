import pathlib
import struct
import sys
import unittest
from contextlib import contextmanager
from types import SimpleNamespace
from unittest.mock import Mock, patch

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'dongle'))
import airpods_update_usb as usb
import audio_diagnostics
from test_settings_rpc import RpcDongle


PEER = bytes.fromhex('0123456789ab')
TOKEN = 0x89abcdef
real_probe = usb._connection_id


def report(peer=PEER, generation=41, ready=True, caps=0x400):
    b = bytearray(64)
    b[:7] = b'\x02' + usb.HEADER
    b[7] = 2 if ready else 0
    struct.pack_into('<I6s', b, 8, generation, peer)
    struct.pack_into('<H', b, 42, caps)
    return b


def status(tx=0, staged=0, size=0, head=0, length=0, count=0):
    return struct.pack('<BIIHIHB', 1, tx, staged, size, head, length, count)


class Clock:
    def __init__(self):
        self.now = 0

    def sleep(self, seconds):
        self.now += seconds


def cdc_reply(data=b'', error=0):
    return b'APU1' + struct.pack('<HB', len(data), error) + data


class CdcPort:
    def __init__(self, clock, *replies):
        self.clock = clock
        self.replies = iter(replies)
        self.incoming = bytearray(b'old console\r\n')
        self.writes = []
        self.closed = False

    def reset_input_buffer(self):
        self.incoming.clear()

    def write(self, data):
        assert not self.closed
        assert data[:4] == b'APU1' and struct.unpack_from('<H', data, 4)[0] == len(data) - 6 <= 512
        self.writes.append(data[6:])
        reply = next(self.replies)
        if isinstance(reply, int):
            return reply
        self.incoming.extend(reply)
        return len(data)

    def read(self, n):
        assert not self.closed
        self.clock.sleep(.0001 if self.incoming else .2)
        n = min(n, 5)  # Deliberately split reply magic, metadata and data.
        part = bytes(self.incoming[:n])
        del self.incoming[:n]
        return part

    def close(self):
        self.closed = True


class UpdateUsbTest(unittest.TestCase):
    def setUp(self):
        self.clock = Clock()
        self.device = Mock(serial='PICO-55')
        self.device.get.return_value = report()
        with patch.object(usb, 'rpc_request', return_value=struct.pack('<BI', 1, 73)) as probe:
            self.target = usb.identify(self.device)
            probe.assert_called_once_with(self.device, b'\x1a\x00', 41)
        self.transport = usb.UpdateTransport(self.device, self.target)
        self.opened = struct.pack('<BIHHB', 1, TOKEN, 2048, 2048, 4)
        self.rpc = self.enter_patch(usb, 'rpc_request')
        self.probe = self.enter_patch(usb, '_connection_id', return_value=self.target.connection_id)
        self.enter_patch(usb.time, 'monotonic', side_effect=lambda: self.clock.now)
        self.enter_patch(usb.time, 'sleep', side_effect=self.clock.sleep)

    def enter_patch(self, obj, name, **kwargs):
        p = patch.object(obj, name, **kwargs)
        self.addCleanup(p.stop)
        return p.start()

    def actions(self):
        return [call.args[1] for call in self.rpc.call_args_list]

    def test_route_hints_are_optional_validated_and_token_bound(self):
        def hints(a, b):
            return struct.pack('<BHH', 1, a, b)

        self.rpc.side_effect = [self.opened, hints(0, 0), hints(0, 0x1234), hints(9, 17),
                                usb.RequestRejected(1), usb.Unsupported(), usb.RequestRejected(3),
                                b'', hints(1, 0) + b'x', bytes(5), hints(2, 2), hints(0xffff, 0), b'']
        t = self.transport.open()
        self.assertEqual(t.route_hints(), ())
        self.assertEqual(t.route_hints(), (0x1234,))
        self.assertEqual(t.route_hints(), (9, 17))
        self.assertEqual(t.route_hints(), ())
        self.assertEqual(t.route_hints(), ())
        with self.assertRaises(usb.RequestRejected):
            t.route_hints()
        for _ in range(5):
            with self.assertRaisesRegex(RuntimeError, 'route hints'):
                t.route_hints()
        t.close()
        self.assertEqual(self.actions()[1:-1], [struct.pack('<BBI', 26, 8, TOKEN)] * 11)
        with self.assertRaises(RuntimeError):
            t.route_hints()

    def test_bulk_pins_com_and_uses_hid_only_for_open_arm_close(self):
        tx, rx = bytes(range(251)) * 3, bytes(range(201)) * 3
        port = CdcPort(self.clock, b'console tail\r\n' + cdc_reply(status()), cdc_reply(), cdc_reply(),
                       cdc_reply(status(tx=1)), cdc_reply(status(tx=1, head=1, length=len(rx), count=1)),
                       cdc_reply(rx[:512]), cdc_reply(rx[512:]), cdc_reply())
        create = self.enter_patch(usb, '_open_cdc', return_value=port)
        self.rpc.side_effect = [self.opened, b'', b'']
        t = usb.UpdateTransport(self.device, self.target, bulk=True).open()
        create.assert_called_once_with(self.target.serial)
        self.assertEqual(port.writes[0], b'\x1a\x02' + struct.pack('<I', TOKEN))
        t.send(tx)
        self.assertEqual(t.receive(0), rx)
        t.close()
        self.assertTrue(port.closed)
        self.assertEqual([x[1] for x in self.actions()], [1, 7, 6])
        self.assertEqual([x[1] for x in port.writes], [2, 3, 3, 2, 2, 4, 4, 5])
        self.assertTrue(all(x[2:6] == struct.pack('<I', TOKEN) for x in port.writes))
        for fragment, start in zip(port.writes[1:3], (0, 498)):
            self.assertEqual(fragment[6:14], struct.pack('<IHH', 1, len(tx), start))
            self.assertEqual(fragment[14:], tx[start:start + 498])

    def test_bulk_faults_never_resync_replay_or_fall_back_to_hid(self):
        for reply, error in ((1, OSError), (b'APU', TimeoutError), (b'changed\n' + cdc_reply(), RuntimeError),
                             (b'APU1\x01\x02\0', RuntimeError), (cdc_reply(error=3), usb.RequestRejected)):
            with self.subTest(reply=reply):
                port = CdcPort(self.clock, cdc_reply(status()), reply)
                with patch.object(usb, '_open_cdc', return_value=port):
                    self.rpc.reset_mock()
                    self.rpc.side_effect = [self.opened, b'', b'']
                    t = usb.UpdateTransport(self.device, self.target, bulk=True).open()
                    with self.assertRaises(error):
                        t.send(b'x' * 40)
                    with self.assertRaises(RuntimeError):
                        t.send(b'x' * 40)
                    t.close()
                self.assertEqual([x[1] for x in self.actions()], [1, 7, 6])
                self.assertEqual([x[1] for x in port.writes], [2, 3])
                self.assertTrue(port.closed)

    def test_bulk_open_releases_hid_token_and_port_if_arm_or_first_status_fails(self):
        for arm, wire, expected in ((usb.Unsupported('old firmware'), b'', []),
                                    (b'', b'\0noise' + cdc_reply(status()), [2]),
                                    (b'', b'a' * 513 + cdc_reply(status()), [2])):
            with self.subTest(arm=arm, wire=wire[:10]):
                port = CdcPort(self.clock, wire)
                with patch.object(usb, '_open_cdc', return_value=port):
                    self.rpc.reset_mock()
                    self.rpc.side_effect = [self.opened, arm, b'']
                    t = usb.UpdateTransport(self.device, self.target, bulk=True)
                    with self.assertRaises(RuntimeError):
                        t.open()
                    t.close()
                self.assertEqual([x[1] for x in self.actions()], [1, 7, 6])
                self.assertTrue(port.closed)
                self.assertEqual([x[1] for x in port.writes], expected)

    def test_bulk_discovery_requires_unique_serial_and_supported_usb_ids(self):
        def candidate(path, vid, pid, serial):
            return SimpleNamespace(device=path, vid=vid, pid=pid, serial_number=serial)
        target = candidate('wanted', 0xcafe, 0x4015, 'PICO-55')
        distractors = [candidate('wrong-serial', 0xcafe, 0x4015, 'PICO-56'),
                       candidate('wrong-product', 0xcafe, 0x0015, 'PICO-55'),
                       candidate('wrong-vendor', 0x2e8a, 0x4015, 'PICO-55')]
        module, ports = Mock(), Mock()
        with patch.dict(sys.modules, {'serial': module, 'serial.tools': SimpleNamespace(list_ports=ports)}):
            for entries in (distractors, [target, *distractors, target]):
                ports.comports.return_value = entries
                with self.assertRaisesRegex(RuntimeError, 'exactly one'):
                    usb._open_cdc('PICO-55')
            module.Serial.assert_not_called()
            ports.comports.return_value = [*distractors, target]
            self.assertIs(usb._open_cdc('PICO-55'), module.Serial.return_value)
            self.assertEqual(module.Serial.call_args.args, ('wanted',))
            self.assertTrue(module.Serial.call_args.kwargs['exclusive'])
        with patch.dict(sys.modules, {'serial': None}):
            with self.assertRaisesRegex(RuntimeError, 'pip install pyserial'):
                usb._open_cdc('PICO-55')

    def test_fragmented_send_read_ack_and_close_share_generation_and_token(self):
        tx = bytes(range(251)) * 4
        rx = bytes(range(251)) * 3
        self.rpc.side_effect = [
            self.opened, b'', b'', b'', status(staged=1, size=len(tx)), status(tx=1),
            status(tx=1, head=1, length=len(rx), count=1), rx[:512], rx[512:630], rx[630:], b'',
            status(tx=1), b'',
        ]
        self.transport.open()
        self.transport.send(tx)
        self.assertEqual(self.transport.receive(0), rx)
        self.assertIsNone(self.transport.receive(0))
        self.transport.close()
        self.transport.close()
        prefix = struct.pack('<I', TOKEN)
        requests = self.actions()
        self.assertEqual(requests[0], b'\x1a\x01\x01' + PEER + struct.pack('<I', 41))
        for i, start in enumerate((0, 498, 996), 1):
            self.assertEqual(requests[i], b'\x1a\x03' + prefix + struct.pack('<IHH', 1, len(tx), start) +
                             tx[start:start + 498])
        self.assertEqual(requests[7:10], [b'\x1a\x04' + prefix + struct.pack('<IH', 1, offset)
                                         for offset in (0, 512, 630)])
        self.assertEqual(requests[-3:], [b'\x1a\x05' + prefix + struct.pack('<I', 1),
                                       b'\x1a\x02' + prefix, b'\x1a\x06' + prefix])
        self.assertTrue(all(call.args[2] == 41 for call in self.rpc.call_args_list))

    def test_no_retry_after_ambiguous_second_fragment_or_lost_ack(self):
        self.rpc.side_effect = [self.opened, b'', OSError('lost fragment receipt'), b'']
        self.transport.open()
        with self.assertRaises(OSError):
            self.transport.send(b'x' * 499)
        with self.assertRaises(RuntimeError):
            self.transport.send(b'x' * 499)
        self.transport.close()
        self.assertEqual([x[1] for x in self.actions()], [1, 3, 3, 6])

        self.rpc.reset_mock()
        self.rpc.side_effect = [self.opened, status(head=1, length=1, count=1), b'a', TimeoutError()]
        t = usb.UpdateTransport(self.device, self.target).open()
        with self.assertRaises(TimeoutError):
            t.receive(0)
        with self.assertRaises(RuntimeError):
            t.receive(0)
        self.assertEqual([x[1] for x in self.actions()], [1, 2, 4, 5])

    def test_loss_or_change_between_receive_pages_prevents_ack_and_cleanup_write(self):
        self.rpc.side_effect = [self.opened, status(head=1, length=600, count=1), bytes(512)]
        self.transport.open()
        self.device.get.side_effect = [report(), report(), report(generation=42), report(generation=42)]
        with self.assertRaisesRegex(RuntimeError, 'connection changed'):
            self.transport.receive(0)
        self.transport.close()
        self.assertEqual([x[1] for x in self.actions()], [1, 2, 4])

    def test_refuses_missing_capability_identity_empty_token_and_reopen(self):
        self.device.get.return_value = report(caps=0)
        with self.assertRaises(usb.Unsupported):
            self.transport.open()
        self.device.get.return_value = report(peer=bytes(6))
        with self.assertRaises(RuntimeError):
            usb.identify(self.device)
        self.device.get.return_value = report()
        self.device.serial = 'PICO-OTHER'
        with self.assertRaises(RuntimeError):
            usb.UpdateTransport(self.device, self.target).open()
        self.rpc.assert_not_called()
        self.device.serial = self.target.serial
        self.probe.return_value = 81
        with self.assertRaises(usb.ConnectionChanged):
            self.transport.open()
        self.rpc.assert_not_called()
        self.probe.return_value = self.target.connection_id
        self.rpc.return_value = struct.pack('<BIHHB', 1, 0, 100, 100, 1)
        self.transport = usb.UpdateTransport(self.device, self.target)
        with self.assertRaisesRegex(RuntimeError, 'limits'):
            self.transport.open()
        with self.assertRaises(RuntimeError):
            self.transport.open()
        self.assertEqual(len(self.actions()), 1)

    def test_invalid_limits_release_the_granted_token_once(self):
        self.rpc.side_effect = [struct.pack('<BIHHB', 1, TOKEN, 12, 100, 1), b'']
        with self.assertRaisesRegex(RuntimeError, 'limits'):
            self.transport.open()
        self.transport.close()
        self.assertEqual([1, 6], [data[1] for data in self.actions()])
        self.assertEqual(struct.pack('<BBI', 26, 6, TOKEN), self.actions()[-1])

    def test_rejects_unexpected_rx_tx_and_page_bounds(self):
        for invalid in (status(head=2, length=30, count=1), status(head=1, length=1, count=5),
                        status(head=1, length=2049, count=1), status(head=1), status(size=1),
                        status(staged=1, size=1), status(tx=2), b'x'):
            with self.subTest(invalid=invalid):
                self.rpc.side_effect = [self.opened, invalid]
                t = usb.UpdateTransport(self.device, self.target).open()
                with self.assertRaises(RuntimeError):
                    t.receive(0)
        for page in (b'', bytes(21)):
            self.rpc.side_effect = [self.opened, status(head=1, length=20, count=1), page]
            t = usb.UpdateTransport(self.device, self.target).open()
            with self.assertRaisesRegex(RuntimeError, 'receive page'):
                t.receive(0)

    def test_receiver_polls_and_tx_receipt_cannot_go_backwards(self):
        self.rpc.side_effect = [self.opened, b'', status(tx=1), status(tx=1), status(tx=1), status(tx=1), status()]
        self.transport.open()
        self.transport.send(b'x')
        self.assertIsNone(self.transport.receive(.1))
        self.assertGreaterEqual(self.clock.now, .1)
        with self.assertRaises(RuntimeError):
            self.transport.status()

    def test_reconnect_proves_aacp_epoch_even_if_drop_was_missed_before_wait(self):
        opener = self.enter_patch(usb, 'Hid', return_value=self.device)
        self.probe.return_value = 74
        self.device.get.side_effect = [report(generation=46)]
        board, fresh = usb.wait_reconnect(self.target, 2)
        self.assertIs(board, self.device)
        self.assertEqual(fresh, usb.Target('PICO-55', PEER, 46, 74))
        self.device.close.assert_not_called()
        opener.assert_called_once_with('PICO-55')
        self.device.get.side_effect = None
        self.device.get.return_value = report(generation=100)
        self.probe.return_value = 73
        with self.assertRaises(TimeoutError):
            usb.wait_reconnect(self.target, .2)
        self.device.close.assert_called_once()

    def test_zero_connection_id_cannot_prove_reconnect(self):
        self.enter_patch(usb, 'Hid', return_value=self.device)
        self.probe.side_effect = real_probe
        self.rpc.return_value = struct.pack('<BI', 1, 0)
        with self.assertRaisesRegex(RuntimeError, 'connection identifier'):
            usb.wait_reconnect(self.target, .2)
        self.device.close.assert_called_once()

    def test_usb_loss_does_not_prove_aacp_restart_or_allow_another_peer(self):
        self.enter_patch(usb, 'Hid', return_value=self.device)
        self.probe.return_value = 73
        self.device.get.side_effect = [report(ready=False), OSError('USB removed'), report(generation=43),
                                       report(peer=b'other!')]
        with self.assertRaisesRegex(RuntimeError, 'different AirPods'):
            usb.wait_reconnect(self.target, 2)
        self.assertEqual(self.device.close.call_count, 2)
        self.probe.assert_called_once_with(self.device, 43)

    def test_close_after_bulk_interruption_allows_retired_token_errors_only(self):
        for code in (1, 2, 5, 6):
            port = CdcPort(self.clock, cdc_reply(status()), cdc_reply(error=code))
            with self.subTest(code=code), patch.object(usb, '_open_cdc', return_value=port):
                self.rpc.side_effect = [self.opened, b'', usb.RequestRejected(code)]
                t = usb.UpdateTransport(self.device, self.target, bulk=True).open()
                with self.assertRaises(usb.RequestRejected):
                    t.receive(1)
                if code == 1:
                    with self.assertRaises(usb.RequestRejected):
                        t.close()
                else:
                    t.close()
                self.assertTrue(port.closed)

    def test_close_only_ignores_stale_or_disconnected_session(self):
        for code in (2, 3, 4, 5, 6):
            with self.subTest(code=code):
                self.rpc.side_effect = [self.opened, usb.RequestRejected(code)]
                t = usb.UpdateTransport(self.device, self.target).open()
                if code in (3, 4):
                    t.close()
                else:
                    with self.assertRaises(usb.RequestRejected):
                        t.close()
                t.close()  # No duplicate CLOSE even after a lost receipt.

    def test_long_frame_uses_existing_report_3_pagination_and_shared_arbiter(self):
        frame = bytes(range(251)) * 2
        replies = iter([struct.pack('<BI', 1, 73), struct.pack('<BI', 1, 73), self.opened, b'', b'',
                        status(tx=1, head=1, length=len(frame), count=1),
                        status(tx=1, head=1, length=len(frame), count=1), frame, b'', b''])

        class Board(RpcDongle):
            serial = 'PICO-55'
            locked = False

            @contextmanager
            def transaction(board):
                self.assertFalse(board.locked)
                board.locked = True
                try:
                    yield
                finally:
                    board.locked = False

            def set(board, data):
                self.assertTrue(board.locked)
                if data[7] == 7 and data[18:20] == b'\0\0':
                    board.payload.clear()
                if data[7] == 6:
                    board.reply = next(replies)
                super().set(data)

        device = Board()
        device.status = report(generation=42)
        self.rpc.side_effect = audio_diagnostics.rpc_request
        self.probe.side_effect = real_probe
        transport = usb.UpdateTransport(device, usb.identify(device)).open()
        transport.send(frame)
        self.assertEqual(transport.receive(0), frame)
        transport.close()
        self.assertGreater(sum(x[7] == 7 for x in device.writes), 13)
        self.assertGreater(sum(x[7] == 4 for x in device.writes), 10)
        self.assertFalse(device.locked)


if __name__ == '__main__':
    unittest.main()
