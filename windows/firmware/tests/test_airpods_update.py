from contextlib import ExitStack, contextmanager, redirect_stdout
from io import BytesIO, StringIO
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'dongle'))
import airpods_update as update
import airpods_update_usb as usb
from airpods_update_usb import RequestRejected, UpdateTransport
from test_airpods_uarp import CaseFixture, Fixture, OLD, TARGET, ZERO, case_image, image


def components(left='8B34', right='8B34', *, staged=None):
    return {model: SimpleNamespace(active=build, staged=staged, route=route)
            for route, (model, build) in enumerate(zip(update.BUDS, (left, right)))}


class WindowsUpdateTest(unittest.TestCase):
    def setUp(self):
        self.device = Mock()
        self.target = SimpleNamespace(serial='01A2B3C4', peer=b'abcdef', generation=2, connection_id=11)
        contexts = ExitStack()
        self.addCleanup(contexts.close)
        directory = contexts.enter_context(TemporaryDirectory())
        contexts.enter_context(patch.dict(update.os.environ, LOCALAPPDATA=directory))
        contexts.enter_context(patch.object(update, 'identify', return_value=self.target))
        contexts.enter_context(patch.object(update.airpods_catalog, 'fetch_catalog'))
        contexts.enter_context(patch.object(update.airpods_catalog, 'latest_asset', return_value=SimpleNamespace(build='9B47')))
        self.output = contexts.enter_context(redirect_stdout(StringIO()))

    def test_only_fresh_active_versions_confirm_success(self):
        session = Mock()
        session.verify.return_value = components('9B47', '8B34', staged='9B47')
        with patch.object(update, 'UarpSession', return_value=session), patch.object(update, 'UpdateTransport'):
            self.assertFalse(update.verify(self.device, '9B47'))
            session.verify.return_value = components('9B47', '9B47')
            self.assertTrue(update.verify(self.device, '9B47'))
        self.assertIn('A3064 active 8B34, staged 9B47', self.output.getvalue())
        session.install.assert_not_called()

    def test_fresh_complete_pair_activates_during_download_without_apply(self):
        radio = Fixture()
        radio.state['A3064'] = TARGET, ZERO
        radio.state['A3063'] = OLD, TARGET
        radio.open = radio.close = lambda: None

        @contextmanager
        def download(asset):
            radio.state['A3063'] = TARGET, ZERO
            yield image()

        with radio.clock(), patch.object(update, 'UpdateTransport', return_value=radio), \
                patch.object(update.airpods_catalog, 'verified_firmware', download):
            self.assertTrue(update.install(self.device))
            self.assertFalse(radio.writes(5) or radio.writes(10))
            self.assertFalse(update._journal(self.target, '9B47').exists())

    def test_independent_checks_reprobe_hinted_routes_and_require_fresh_versions(self):
        for case_only, route, other in ((False, 9, 'A3048'), (True, 17, 'A3059')):
            radio = Fixture()
            radio.state = {model: (TARGET, ZERO) for model in radio.state}
            hinted = []

            class ReadOnly(UpdateTransport):
                def open(self):
                    self.token = 123

                def send(self, raw):
                    radio.send(raw)

                def receive(self, timeout):
                    return radio.receive(timeout)

            def rpc(device, data, generation):
                if data[1] == 6:
                    return b''
                self.assertEqual(data, struct.pack('<BBI', 26, 8, 123))
                hinted.append(radio.now)
                return struct.pack('<BHH', 1, 17, 9)

            with self.subTest(case_only=case_only), radio.clock(), patch.object(update, 'UpdateTransport', ReadOnly), \
                    patch.object(usb, '_report', return_value=(self.target.peer, self.target.generation, True)), \
                    patch.object(usb, 'rpc_request', side_effect=rpc):
                self.assertTrue(update.verify(self.device, '9B47', case_only=case_only))
                self.assertFalse(hinted)
                radio.tx.clear()
                self.assertTrue(update.verify(self.device, '9B47', case_only=case_only))
                self.assertEqual([2], hinted)
                self.assertEqual([0, 17, 9], [r for r, _ in radio.writes(0xffff)])
                radio.state[radio.routes[route]] = OLD, TARGET
                self.assertFalse(update.verify(self.device, '9B47', case_only=case_only))
                radio.routes[route] = other
                radio.state[other] = TARGET, ZERO
                self.assertFalse(update.verify(self.device, '9B47', case_only=case_only))
                self.assertEqual(3, len(hinted))
                self.assertFalse(radio.writes(5) or radio.writes(10))

    def test_second_check_explains_how_to_refresh_missing_one_shot_routes(self):
        for case_only in (False, True):
            radio = Fixture()
            radio.state = {model: (TARGET, ZERO) for model in radio.state}
            radio.open = radio.close = lambda: None
            self.output.seek(0)
            self.output.truncate()
            with self.subTest(case_only=case_only), radio.clock(), \
                    patch.object(update, 'UpdateTransport', return_value=radio):
                self.assertTrue(update.verify(self.device, '9B47', case_only=case_only))
                self.assertNotIn('disconnect', self.output.getvalue())
                self.assertFalse(update.verify(self.device, '9B47', case_only=case_only))
                self.assertIn('disconnect', self.output.getvalue())
                self.assertIn('then connect', self.output.getvalue())
                self.assertFalse(radio.writes(5) or radio.writes(10))

    def test_faulted_close_after_apply_still_verifies_without_resending(self):
        old = Fixture()
        old.state['A3063'] = TARGET, ZERO
        old.state['A3064'] = OLD, TARGET
        new = Fixture()
        new.state = {model: (TARGET, ZERO) for model in new.state}
        fresh_handle, fresh_target = Mock(), Mock()
        closed = []

        class FaultAfterApply(UpdateTransport):
            def open(self):
                self.token = 1
                self.tx_max = 1005
                self.radio = old if self.target is old_target else new

            def _rpc(self, action, body=b''):
                if action == 6:
                    closed.append(self.radio)
                    if self.radio is old and self.radio.writes(10):
                        raise RequestRejected(5)
                else:
                    assert action == 3
                    self.radio.send(body[8:])
                    raise RequestRejected(5)

            def send(self, raw):
                if raw[8:10] == bytes((0, 10)):
                    return super().send(raw)
                self.radio.send(raw)

            def receive(self, timeout):
                return self.radio.receive(timeout)

        old_target = self.target
        with patch.object(update, 'UpdateTransport', FaultAfterApply), \
                patch.object(update.airpods_catalog, 'verified_firmware', return_value=image()), \
                patch.object(update, 'wait_reconnect', return_value=(fresh_handle, fresh_target)) as wait:
            self.assertTrue(update.install(self.device))
        wait.assert_called_once()
        self.assertEqual([old, old, new], closed)
        self.assertEqual([(0, b'')], old.writes(10))
        self.assertFalse(new.writes(5) or new.writes(10))
        self.assertTrue((update._journal(old_target, '9B47') / 'A3064').exists())

    def test_installs_remaining_bud_after_verified_reconnect(self):
        calls = []
        connections = [SimpleNamespace(serial=self.target.serial, peer=self.target.peer, generation=i) for i in (3, 4)]
        handles = [Mock(), Mock()]

        @contextmanager
        def image(asset):
            self.assertEqual('9B47', asset.build)
            yield BytesIO(b'verified')

        def apply(model):
            def operation(stream, build, *, before_apply, attempted_models, timeout_s):
                self.assertEqual((b'verified', '9B47'), (stream.read(), build))
                self.assertGreater(timeout_s, 0)
                calls.append((model, attempted_models))
                before_apply(model)
                return components()
            return operation

        discovery, first, verify_first, second, old_link, verify_second = (Mock() for _ in range(6))
        discovery.discover.return_value = components()
        first.install.side_effect = apply('A3063')
        second.install.side_effect = apply('A3064')
        verify_first.verify.return_value = components('9B47', '8B34')
        old_link.verify.side_effect = OSError('primary also disconnected')
        verify_second.verify.return_value = components('9B47', '9B47')
        with patch.object(update.airpods_catalog, 'verified_firmware', image), \
             patch.object(update, 'UarpSession', side_effect=(discovery, first, verify_first, second, old_link, verify_second)), \
             patch.object(update, 'UpdateTransport') as transport, \
             patch.object(update, 'wait_reconnect', side_effect=zip(handles, connections)) as reconnect:
            self.assertTrue(update.install(self.device))
        self.assertEqual([('A3063', frozenset()), ('A3064', frozenset({'A3063'}))], calls)
        self.assertEqual([self.target, connections[0]], [call.args[0] for call in reconnect.call_args_list])
        self.assertEqual([self.device, self.device, handles[0], handles[0], handles[0], handles[1]],
                         [call.args[0] for call in transport.call_args_list])
        self.assertEqual([False, True, False, True, False, False],
                         [call.kwargs['bulk'] for call in transport.call_args_list])
        for handle in handles:
            handle.close.assert_called_once()

    def test_secondary_apply_with_lost_receipt_can_verify_without_reconnecting_primary(self):
        session = Mock()
        before = components('9B47', '8B34', staged='9B47')
        session.discover.return_value = before
        # A lost Apply receipt leaves the attempt journaled, with the old active version.
        def ambiguous_apply(stream, build, *, before_apply, **kwargs):
            before_apply('A3064')
            return before
        session.install.side_effect = ambiguous_apply
        session.verify.side_effect = ({'A3063': before['A3063']}, before, components('9B47', '9B47'))
        with patch.object(update.airpods_catalog, 'verified_firmware'), \
             patch.object(update, 'UarpSession', return_value=session), \
             patch.object(update, 'UpdateTransport') as transport, \
             patch.object(update.time, 'sleep'), patch.object(update, 'wait_reconnect') as reconnect:
            self.assertTrue(update.install(self.device))
        reconnect.assert_not_called()
        session.install.assert_called_once()
        self.assertEqual(session.verify.call_count, 3)
        self.assertEqual([False, True, False, False, False], [c.kwargs['bulk'] for c in transport.call_args_list])
        self.assertTrue(all(c.args == (self.device, self.target) for c in transport.call_args_list))

    def test_secondary_staged_only_expires_without_reapplying(self):
        session = Mock()
        before = components('9B47', '8B34', staged='9B47')
        session.discover.return_value = session.verify.return_value = before
        def apply(stream, build, *, before_apply, **kwargs):
            before_apply('A3064')
            return before
        session.install.side_effect = apply
        now = 0
        def wait(seconds):
            nonlocal now
            now += seconds
        with patch.object(update.airpods_catalog, 'verified_firmware'), \
             patch.object(update, 'UarpSession', return_value=session), patch.object(update, 'UpdateTransport'), \
             patch.object(update.time, 'monotonic', side_effect=lambda: now), \
             patch.object(update.time, 'sleep', side_effect=wait), \
             patch.object(update, 'wait_reconnect') as reconnect:
            self.assertFalse(update.install(self.device))
        session.install.assert_called_once()
        reconnect.assert_not_called()
        self.assertEqual(now, 300)

    def test_apply_intents_survive_retries_and_staged_version_is_not_active(self):
        session = Mock()
        session.discover.return_value = components('9B47', '8B34', staged='9B47')
        journal = update._journal(self.target, '9B47')
        update._mark_apply(journal, 'A3064')
        with patch.object(update, 'UarpSession', return_value=session), patch.object(update, 'UpdateTransport'), \
             patch.object(update.airpods_catalog, 'verified_firmware') as download:
            self.assertFalse(update.install(self.device))
            session.discover.return_value = components('9B47', '8B34')
            self.assertFalse(update.install(self.device))
            with self.assertRaises(RuntimeError):
                update._mark_apply(journal, 'A3064')
        download.assert_not_called()
        session.install.assert_not_called()

    def test_missing_component_or_newer_version_prevents_install(self):
        session = Mock()
        with patch.object(update, 'UarpSession', return_value=session), patch.object(update, 'UpdateTransport'), \
             patch.object(update.airpods_catalog, 'verified_firmware') as download:
            conflicting = components()
            conflicting['A3064'].staged = '8C1'
            for reports in ({'A3063': components()['A3063']}, components('10C123', '8B34'), conflicting):
                session.discover.return_value = reports
                with self.assertRaises(RuntimeError):
                    update.install(self.device)
        download.assert_not_called()

    def test_case_only_verifies_new_active_build_after_reconnect_without_reapplying(self):
        family = update.airpods_catalog.FAMILIES[3]
        primary, model = family.buds[0], family.case
        before = {primary: SimpleNamespace(route=0, active='8B41', staged=None),
                  model: SimpleNamespace(route=14, active='8B41', staged='9B47', phase='deferred')}
        session = Mock()
        session.discover.return_value = before

        def apply(stream, build, *, before_apply, discovery_timeout):
            before_apply(model)
            return before

        session.install.side_effect = apply
        after = {**before, model: SimpleNamespace(route=29, active='9B47', staged=None)}
        session.verify.side_effect = (after, before)
        new, connected = Mock(), Mock()
        with patch.object(update, 'UarpSession', return_value=session) as create, \
             patch.object(update, 'UpdateTransport'), patch.object(update.airpods_catalog, 'verified_firmware'), \
             patch.object(update, 'wait_reconnect', return_value=(new, connected)) as reconnect:
            self.assertTrue(update.install(self.device, case_only=True))
            self.assertFalse(update.install(self.device, case_only=True))
            self.assertFalse(update.verify(self.device, '9B47', case_only=True))
        self.assertTrue(all(call.kwargs['case_only'] for call in create.call_args_list))
        self.assertEqual({model}, {p.name for p in update._journal(self.target, '9B47').iterdir()})
        session.install.assert_called_once()
        reconnect.assert_called_once_with(self.target, timeout_s=1200)
        new.close.assert_called_once()

    def test_declined_case_apply_stays_terminal_if_transport_close_fails(self):
        family = update.airpods_catalog.FAMILIES[3]
        asset = SimpleNamespace(build='9B47')
        radio = CaseFixture(family, None)
        radio.state[family.case] = OLD, TARGET
        radio.apply_disposition = 2
        radio.open, radio.close = Mock(), Mock(side_effect=OSError('CLOSE failed'))
        with radio.clock(), patch.object(update, 'UpdateTransport', return_value=radio), \
                patch.object(update.airpods_catalog, 'verified_firmware', return_value=case_image(family)), \
                self.assertRaisesRegex(OSError, 'CLOSE failed'):
            update.install_checked(self.device, self.target, {}, family, asset, case_only=True, progress=Mock())
        self.assertEqual([(17, b'')], radio.writes(10))
        self.target.connection_id += 1
        reports = {family.case: SimpleNamespace(route=17, active='8B41', staged=asset.build)}
        self.assertEqual('pending', update.case_attempt(self.target, reports, family, asset.build))

    def test_bad_archive_never_opens_bulk_transport(self):
        session = Mock()
        session.discover.return_value = components()
        with patch.object(update, 'UarpSession', return_value=session), \
             patch.object(update, 'UpdateTransport') as transport, \
             patch.object(update.airpods_catalog, 'verified_firmware', side_effect=RuntimeError('bad archive')):
            with self.assertRaisesRegex(RuntimeError, 'bad archive'):
                update.install(self.device)
        transport.assert_called_once_with(self.device, self.target, bulk=False)
        session.install.assert_not_called()
