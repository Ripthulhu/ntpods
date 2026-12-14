# SPDX-License-Identifier: GPL-3.0-or-later
"""Apple signing checks use simulated HTTPS replies and UARP packets only."""
from pathlib import Path
import ssl
import sys
import tempfile
from threading import Event
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, call, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'dongle'))
import airpods_case as case
import airpods_catalog as catalog
import airpods_uarp as uarp
import airpods_update as update
from test_airpods_uarp import CaseFixture, OLD, TARGET, ZERO, case_image, success, ticket


@patch('builtins.print', new=lambda *a, **k: None)
class CaseSigningTest(unittest.TestCase):
    def setUp(self):
        self.open = self.enterContext(patch.object(case.http.client, 'HTTPSConnection'))
        self.conn = self.open.return_value
        self.reply = self.conn.getresponse.return_value.__enter__.return_value
        self.reply.length = 0

    def test_preflight_sends_no_case_data(self):
        for status in (200, 204, 401, 405):
            with self.subTest(status=status):
                self.reply.status = status
                case.preflight()
                ctx = self.open.call_args.kwargs['context']
                self.open.assert_called_with('gs.apple.com', timeout=12, context=ctx)
                self.assertTrue(ctx.check_hostname)
                self.assertEqual(ssl.CERT_REQUIRED, ctx.verify_mode)
                self.assertEqual(1, len(ctx.get_ca_certs(binary_form=True)))
                self.conn.request.assert_called_with('HEAD', '/TSS/controller?action=2',
                                                     body=None, headers={'Accept-Encoding': 'identity'})
                self.reply.read1.assert_not_called()
        self.assertEqual(self.conn.close.call_count, 4)

    def test_unexpected_signing_root_stops_before_any_connection(self):
        with patch.object(case.ssl, 'PEM_cert_to_DER_cert', return_value=b'unexpected'), self.assertRaises(ssl.SSLError):
            case.preflight()
        self.open.assert_not_called()

    def test_signed_case_stops_before_download_when_preflight_fails(self):
        self.reply.status = 403
        progress = Mock()
        target = SimpleNamespace(peer=b'abcdef', serial='01A2B3C4', connection_id=11)
        with tempfile.TemporaryDirectory() as root, patch.dict(update.os.environ, LOCALAPPDATA=root), \
                patch.object(catalog, 'verified_firmware') as download, patch.object(update, '_session') as connect:
            with self.assertRaisesRegex(RuntimeError, '403'):
                update.install_checked(None, target, {}, catalog.PRO3, SimpleNamespace(build='9B47'),
                                       case_only=True, progress=progress)
            progress.assert_called_once_with('Preflight')
            download.assert_not_called()
            connect.assert_not_called()

    def simulated_case(self, active=OLD, staged=ZERO):
        fixture = CaseFixture(catalog.PRO3, None)
        fixture.state[catalog.PRO3.case] = active, staged
        fixture.open, fixture.close = Mock(), Mock()
        return fixture

    def test_signed_case_progress_and_reconnected_active_version(self):
        target = SimpleNamespace(peer=b'abcdef', serial='01A2B3C4', connection_id=11)
        transfer, verified = self.simulated_case(), self.simulated_case(active=TARGET)
        image = case_image(catalog.PRO3, transfer.digests)
        self.reply.status = 200
        self.reply.isclosed.return_value = False
        self.reply.read1.side_effect = [success(ticket(transfer.digests)), b'']
        progress = []
        with tempfile.TemporaryDirectory() as root, patch.dict(update.os.environ, LOCALAPPDATA=root), \
                patch.object(catalog, 'verified_firmware', return_value=image), \
                patch.object(update, 'UpdateTransport', side_effect=[transfer, verified]), \
                patch.object(update, 'wait_reconnect', return_value=(Mock(), Mock(connection_id=12))):
            self.assertTrue(update.install_checked(None, target, {}, catalog.PRO3, SimpleNamespace(build='9B47'),
                                                   case_only=True, progress=progress.append))
        self.assertEqual(['HEAD', 'POST'], [req.args[0] for req in self.conn.request.call_args_list])
        self.assertEqual(['Preflight', 'Download', 'Transfer', 'CaseData', 'Sign', 'CaseData', 'Apply', 'CloseCase'], progress)
        self.assertEqual([(17, b'')], transfer.writes(10))
        self.assertFalse(verified.writes(10))

    def test_staged_case_retry_records_second_link_before_apply_and_cannot_repeat(self):
        family, asset = catalog.PRO3, SimpleNamespace(build='9B47')
        target = SimpleNamespace(peer=b'abcdef', serial='01A2B3C4', connection_id=11)
        case_info = uarp.Component(family.case, 17, 6, '8B41', asset.build, 'discovered')
        first, retry = self.simulated_case(staged=TARGET), self.simulated_case(staged=TARGET)
        self.reply.status = 200
        with tempfile.TemporaryDirectory() as root, patch.dict(update.os.environ, LOCALAPPDATA=root), \
                patch.object(catalog, 'verified_firmware', side_effect=lambda _: case_image(family, first.digests)), \
                patch.object(update, 'UpdateTransport', side_effect=[first, retry]), \
                patch.object(update, 'wait_reconnect', side_effect=TimeoutError()):
            journal = update._journal(target, asset.build)
            for connection, is_retry, transport in ((11, False, first), (12, True, retry), (13, True, None)):
                target.connection_id = connection

                def progress(stage):
                    if stage == 'Apply':
                        marker = (journal / 'retry' if is_retry else journal) / family.case
                        self.assertEqual(b'case:' + connection.to_bytes(4, 'little'), marker.read_bytes())
                        self.assertFalse(transport.writes(10))

                self.assertFalse(update.install_checked(None, target, {family.case: case_info}, family, asset,
                                                        case_only=True, retry=is_retry, progress=progress))
                if transport:
                    self.assertEqual([(17, b'')], transport.writes(10))
            self.assertEqual(b'case:' + (11).to_bytes(4, 'little'), (journal / family.case).read_bytes())
            self.assertEqual(b'case:' + (12).to_bytes(4, 'little'), (journal / 'retry' / family.case).read_bytes())
            self.assertEqual(2, self.conn.request.call_count)

    def test_network_errors_retry_same_request_with_bounded_delays(self):
        retired = Mock()
        retired.is_set.return_value = retired.wait.return_value = False
        self.conn.request.side_effect = [TimeoutError(), ConnectionResetError(), None]
        self.reply.status = 200
        self.reply.isclosed.return_value = False
        self.reply.read1.side_effect = [b'data', b'']
        self.assertEqual(case._post(b'<plist/>', retired), b'data')
        self.assertEqual([call(1), call(2)], retired.wait.call_args_list)
        self.assertEqual([self.conn.request.call_args] * 3, self.conn.request.call_args_list)
        self.assertEqual(3, self.conn.close.call_count)

    def test_transient_http_errors_are_limited_to_three_attempts(self):
        for status in (408, 429, 500, 502, 503, 504):
            with self.subTest(status=status), patch.object(case, 'Event') as event:
                event.return_value.is_set.return_value = event.return_value.wait.return_value = False
                self.reply.status = status
                self.open.reset_mock()
                with self.assertRaisesRegex(ConnectionError, str(status)):
                    case.preflight()
                self.assertEqual(3, self.open.call_count)
                self.assertEqual([call(1), call(2)], event.return_value.wait.call_args_list)

    def test_tls_rejection_and_invalid_ticket_are_final(self):
        self.conn.request.side_effect = ssl.SSLError()
        with self.assertRaises(ssl.SSLError):
            case.preflight()
        self.conn.request.assert_called_once()
        self.conn.request.side_effect = None
        self.reply.status = 200
        self.reply.isclosed.return_value = False
        self.reply.read1.side_effect = [b'STATUS=94&MESSAGE=REJECTED', b'']
        with self.assertRaisesRegex(RuntimeError, 'did not issue'):
            case.personalize(b'challenge', {})
        self.assertEqual(2, self.conn.request.call_count)

    def test_link_loss_retires_pending_challenge_and_prevents_retries(self):
        fixture = CaseFixture(catalog.PRO3, None)
        session = uarp.UarpSession(fixture, case_only=True)
        started = Event()
        receive = fixture.receive

        def offline(*args, **kwargs):
            started.set()
            raise TimeoutError()

        def unplug(timeout):
            if session._signing:
                self.assertTrue(started.wait(2))
                raise ConnectionError()
            return receive(timeout)

        self.conn.request.side_effect = offline
        fixture.receive = unplug
        with self.assertRaisesRegex(RuntimeError, 'transport stopped'):
            session.install(case_image(catalog.PRO3, fixture.digests), '9B47')
        with self.assertRaisesRegex(RuntimeError, 'challenge retired'):
            session._signing[1].result(timeout=2)
        self.conn.request.assert_called_once()
        self.assertFalse(fixture.writes(10))
