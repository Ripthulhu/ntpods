from contextlib import ExitStack
from pathlib import Path
import struct
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import service as s
from test_airpods_catalog import asset, plist


class AppFlow(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.folder = stack.enter_context(tempfile.TemporaryDirectory())
        stack.enter_context(patch.dict(s.update.os.environ, LOCALAPPDATA=self.folder))
        self.target = SimpleNamespace(serial='PICO', peer=b'abcdef', generation=13, connection_id=42)
        self.device = Mock(serial=self.target.serial)
        self.raw = bytearray(64)
        self.raw[:8] = b'\x02' + s.HEADER + b'\x03'
        self.raw[8:18] = struct.pack('<I', 13) + self.target.peer
        self.raw[42:44] = struct.pack('<H', 1024 | 0x38)
        self.device.get.return_value = self.raw
        stack.enter_context(patch.object(s, 'Hid', return_value=self.device))
        stack.enter_context(patch.object(s, 'identify', return_value=self.target))
        self.family = s.catalog.PRO3
        self.parts = {model: SimpleNamespace(active='8B41', staged=None, route=n)
                      for n, model in enumerate((*self.family.buds, self.family.case))}
        selected = s.catalog.latest_asset(plist(asset('9B47')))
        self.check = stack.enter_context(patch.object(s.update, 'check', return_value=(self.parts, self.family, selected)))
        self.install = stack.enter_context(patch.object(s.update, 'install_checked', return_value=True))
        self.notify = Mock()

    def run_action(self, action, **kwargs):
        request = dict(serial='PICO', peer=b'abcdef'.hex(), generation=13, case=False, action=action,
                       connection=42, family=self.family.catalog, build='9B47')
        return s.execute(request | kwargs, self.notify)

    def test_check_is_read_only_and_versions_are_separate(self):
        result = self.run_action('check')
        self.assertEqual('Available', result['status'])
        self.assertEqual(list(self.family.buds), [part['model'] for part in result['versions']])
        self.assertFalse(result['signing'])
        self.assertEqual(42, result['connection'])
        case = self.run_action('check', case=True)
        self.assertTrue(case['case'] and case['signing'])
        self.assertFalse(result['case'])
        self.assertEqual(self.family.case, case['versions'][0]['model'])
        self.install.assert_not_called()
        self.assertEqual(2, self.device.close.call_count)

    def test_unverifiable_latest_build_is_never_offered_or_replaced_with_an_older_build(self):
        missing_digest = asset('9B47')
        del missing_digest['_Measurement-SHA256']
        for newest in (missing_digest, dict(asset('9B47'), _DownloadSize=s.catalog.MAX_PACKAGE)):
            selected = s.catalog.latest_asset(plist(asset('9B46'), newest))
            self.check.return_value = self.parts, self.family, selected
            for action in ('check', 'install'):
                reply = self.run_action(action)
                self.assertEqual(('PackageFailed', '9B47'), (reply['status'], reply['build']))
        self.install.assert_not_called()
        for part in self.parts.values():
            part.active = '9B47'
        self.assertEqual('Current', self.run_action('check')['status'])

    def test_selection_revalidated_before_any_operation(self):
        for changed in (dict(serial='OTHER'), dict(peer='090807060504'), dict(generation=14)):
            self.assertEqual('Changed', self.run_action('install', **changed)['status'])
        self.check.assert_not_called()
        for changed in (dict(connection=23), dict(family='A3440'), dict(build='9B46'), dict(retry=True)):
            self.assertEqual('Changed', self.run_action('install', **changed)['status'])
        self.install.assert_not_called()

    def test_pair_preflight_no_partial_install(self):
        secondary = self.parts[self.family.buds[1]]
        for active, staged, expected in ((None, None, 'Missing'), ('10A1', None, 'Newer'),
                                          ('8B41', '9B46', 'Staged')):
            secondary.active, secondary.staged = active, staged
            self.assertEqual(expected, self.run_action('install')['status'])
        for part in self.parts.values():
            part.active, part.staged = '9B47', None
        self.assertEqual('Current', self.run_action('install')['status'])
        self.install.assert_not_called()

    def test_only_confirmed_readback_is_installed(self):
        self.install.return_value = False
        self.assertEqual('Unconfirmed', self.run_action('install')['status'])
        self.install.return_value = True
        self.assertEqual('Installed', self.run_action('install', case=True)['status'])
        self.assertTrue(self.install.call_args.kwargs['case_only'])
        with patch.object(s.update, '_session') as session:
            session.return_value.__enter__.return_value.verify.return_value = self.parts
            for part in self.parts.values():
                part.staged = '9B47'
            buds = self.run_action('verify')
            self.assertEqual('Unconfirmed', buds['status'])
            self.assertEqual([dict(model=m, active='8B41', staged='9B47') for m in self.family.buds],
                             buds['versions'])
            self.parts[self.family.case].active = '9B47'
            case = self.run_action('verify', case=True)
            self.assertEqual('Installed', case['status'])
            self.assertEqual([dict(model=self.family.case, active='9B47', staged='9B47')], case['versions'])
            self.assertEqual('Unconfirmed', self.run_action('verify')['status'])
            self.assertEqual(2, self.install.call_count)

    def test_case_retry_needs_new_link_lower_version_and_new_confirmation(self):
        model = self.family.case
        journal = s.update._journal(self.target, '9B47')
        s.update._mark_apply(journal, model, (model,), receipt=b'case:' + (42).to_bytes(4, 'little'))
        self.assertEqual('Unconfirmed', self.run_action('check', case=True)['status'])
        self.target.connection_id = 43
        self.parts[model].active = None
        self.assertEqual('Unconfirmed', self.run_action('check', case=True)['status'])
        self.parts[model].active = '8B41'
        self.assertTrue(self.run_action('check', case=True)['retry'])
        self.assertEqual('Changed', self.run_action('install', case=True, connection=43)['status'])
        self.install.assert_not_called()
        self.assertEqual('Installed', self.run_action('install', case=True, connection=43, retry=True)['status'])
        self.assertTrue(self.install.call_args.kwargs['retry'])
        s.update._mark_apply(journal / 'retry', model, (model,))
        self.assertEqual('Unconfirmed', self.run_action('install', case=True, connection=43, retry=True)['status'])
        self.install.assert_called_once()

    def test_unknown_original_connection_cannot_authorize_case_retry(self):
        model = self.family.case
        journal = s.update._journal(self.target, '9B47')
        s.update._mark_apply(journal, model, (model,), receipt=b'case:' + bytes(4))
        self.assertEqual('Unconfirmed', self.run_action('check', case=True)['status'])
        self.assertEqual('Unconfirmed', self.run_action('install', case=True, retry=True)['status'])
        self.install.assert_not_called()

    def test_interrupted_apply_does_not_trigger_automatic_retry(self):
        def interrupted(*args, progress, **kwargs):
            progress('Apply')
            raise s.ConnectionChanged()
        self.install.side_effect = interrupted
        self.assertEqual('Unconfirmed', self.run_action('install')['status'])
        self.notify.assert_called_once_with('Apply')
        self.install.assert_called_once()

    def test_buffer_read_and_write_confirmation(self):
        with patch.object(s.airpods, 'typed_request', side_effect=[b'\1\x3c', b'\1\x1e', b'\1\x1e']) as send:
            self.assertEqual(30, self.run_action('buffer', buffer=30)['buffer'])
            self.assertEqual([b'\x1d', b'\x1d\x1e', b'\x1d'], [c.args[1] for c in send.call_args_list])
        with patch.object(s.airpods, 'typed_request', side_effect=[b'\1\x3c', b'\1\x1e', b'\1\x3c']):
            self.assertEqual('Unverified', self.run_action('buffer', buffer=30)['status'])

    def test_local_usb_timeout_never_reports_an_apple_outage_or_retries_a_write(self):
        for replies, expected in (([TimeoutError()], 'Failed'), ([b'\1\x1e', TimeoutError()], 'Unverified'),
                                  ([b'\1\x1e', b'\1\x3c', TimeoutError()], 'Unverified')):
            with self.subTest(step=len(replies)), patch.object(s.airpods, 'typed_request', side_effect=replies) as send:
                self.assertEqual(dict(status=expected), self.run_action('buffer', buffer=60))
                self.assertEqual(len(replies), send.call_count)
        self.device.get.side_effect = TimeoutError()
        for action in ('buffer', 'mic', 'charge', 'restart'):
            self.assertEqual(dict(status='Failed'), self.run_action(action))

    def test_buffer_probe_skips_unchanged_target_and_rejects_invalid_input(self):
        with patch.object(s.airpods, 'typed_request', return_value=b'\1\x3c') as send:
            for value in (0, 40, 30.0):
                self.assertEqual('Failed', self.run_action('buffer', buffer=value)['status'])
            send.assert_not_called()
            self.assertEqual(dict(status='BufferSet', buffer=60), self.run_action('buffer', buffer=60))
            send.assert_called_once_with(self.device, b'\x1d', 13)

    def test_buffer_rejection_differs_from_an_unconfirmed_write(self):
        for replies, expected in (([s.Unsupported()], 'Unavailable'), ([b'\1\x3c', s.RequestRejected(2)], 'Busy'),
                                  ([b'\1\x3c', b'\1\x0f', s.RequestRejected(2)], 'Unverified')):
            with self.subTest(expected=expected), patch.object(s.airpods, 'typed_request', side_effect=replies) as send:
                self.assertEqual(dict(status=expected), self.run_action('buffer', buffer=15))
                self.assertEqual(len(replies), send.call_count)

    def test_local_tools_recheck_connection_and_capability_before_sending(self):
        with patch.object(s.airpods, 'typed_request') as send:
            for flags, capabilities, result in ((1, 0x38, 'Changed'), (2, 0x38, 'Changed'), (3, 8, 'Unavailable')):
                self.raw[7] = flags
                self.raw[42] = capabilities
                for action in ('buffer', 'mic', 'charge', 'restart'):
                    self.assertEqual(dict(status=result), self.run_action(action))
            send.assert_not_called()

    def test_restart_once_and_mic_metadata_only(self):
        def accept(device, payload, generation):
            self.assertIs(device, self.device)
            self.assertEqual(13, generation)
            phase = s.airpods.LAYOUTS['restart_audio_status']['groups']['phase']['submitted']
            return bytes((1, phase, 1, 0)) + payload[-4:]
        with patch.object(s.airpods, 'typed_request', side_effect=accept) as send:
            self.assertEqual('Restarted', self.run_action('restart')['status'])
            send.assert_called_once()
        data = bytearray(s.airpods.LAYOUTS['mic_timing']['size'])
        data[0] = 1
        with patch.object(s.airpods, 'typed_request', return_value=data):
            self.assertEqual(dict(status='MicRead', counts=[0]*4), self.run_action('mic'))

    def test_backup_comparison_no_data_in_reply(self):
        path = str(Path(self.folder) / 'private.bin')
        with patch.object(s.hearing, 'hearing_backup', side_effect=[True, False]) as backup:
            self.assertEqual(dict(status='Saved'), self.run_action('backup', path=path))
            self.assertEqual(dict(status='Different'), self.run_action('compare', path=path))
            self.assertTrue(backup.call_args.kwargs['compare'])

    def test_disconnect_after_first_apply_keeps_pending_status(self):
        def interrupted(*args, progress, **kwargs):
            for phase in ('Transfer', 'Apply', 'Readback', 'Transfer'):
                progress(phase)
            raise s.ConnectionChanged()
        self.install.side_effect = interrupted
        self.assertEqual('Unconfirmed', self.run_action('install')['status'])
        self.install.assert_called_once()

    def test_charge_requires_opt_in_and_does_not_repeat_partial_command(self):
        client = s.airpods
        def snapshot(value):
            return b'\x01\x01' + struct.pack('<BIII', client.SETTINGS['optimized-charging'][0], 0, 7, value)
        with patch.object(client, 'read_battery_state', return_value=SimpleNamespace(control_session=42)), \
                patch.object(client, 'AttSettings') as att, patch.object(client, 'typed_request') as send:
            att.return_value.firmware_fields.return_value = ('A3064', '9B47', '')
            send.side_effect = [snapshot(client.TOGGLE['off'])]
            self.assertEqual('ChargeRequired', self.run_action('charge')['status'])
            send.side_effect = [snapshot(client.TOGGLE['on']), b'\x02']
            self.assertEqual('Unverified', self.run_action('charge')['status'])
            self.assertEqual(3, send.call_count)
            self.assertEqual((client.FEATURES['charge_to_full'], 42), struct.unpack_from('<BI', send.call_args.args[1]))
            send.side_effect = [snapshot(client.TOGGLE['on']), b'\x03']
            self.assertEqual('ChargeSent', self.run_action('charge')['status'])

    def test_real_backup_roundtrip_changed_settings_and_replaced_primary(self):
        path = Path(self.folder) / 'backup.bin'
        att = MagicMock(peer=self.target.peer)
        att.model_fields.return_value = ['', 'A3064', '', 'pair', '9B47', '', '', '', 'left', 'right', '']
        reports = {2: bytes.fromhex('0400040009002c01010000'), 3: bytes.fromhex('0400040009003301000000'),
                   4: s.hearing.PME_HEADER + b'\0\1\1' + bytes(128)}
        att.cached.side_effect = lambda slot: (0, 1, reports[slot]) if slot in reports else None
        values = {s.hearing.FITTING: b'\x02\x02\x60\0' + bytes(100), s.hearing.TRANSPARENCY: bytes(104)}
        att.discover.side_effect = lambda key: key
        att.read.side_effect = values.__getitem__
        primary = dict(primary=1, control_session=42, generation=13)
        with patch.object(s.airpods, 'AttSettings', return_value=att), \
                patch.object(s.airpods, 'status_snapshot', return_value=primary) as state, \
                patch.object(s.airpods.SettingsClient, 'read', return_value={}):
            self.assertEqual('Saved', self.run_action('backup', path=str(path))['status'])
            self.assertEqual(413, path.stat().st_size)
            self.assertEqual('Match', self.run_action('compare', path=str(path))['status'])
            values[s.hearing.FITTING] = b'\x02\x02\x64\0' + struct.pack('<f', 1) + bytes(96)
            self.assertEqual('Different', self.run_action('compare', path=str(path))['status'])
            self.assertEqual('Failed', self.run_action('backup', path=str(path))['status'])
            state.side_effect = [primary, dict(primary, primary=2)]
            other = path.with_name('other.bin')
            self.assertEqual('Failed', self.run_action('backup', path=str(other))['status'])
            self.assertFalse(other.exists())
            att.write.assert_not_called()

    def test_incomplete_earbud_apply_offers_verification_instead_of_another_install(self):
        journal = s.update._journal(self.target, '9B47')
        left, right = self.family.buds
        s.update._mark_apply(journal, left)
        self.assertEqual('Available', self.run_action('check')['status'])
        self.parts[right].active = '9B47'
        self.assertEqual('Unconfirmed', self.run_action('check')['status'])
        self.assertEqual('Unconfirmed', self.run_action('install')['status'])
        self.install.assert_not_called()
        self.parts[left].active = '9B47'
        self.assertEqual('Current', self.run_action('check')['status'])
