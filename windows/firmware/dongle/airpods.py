# SPDX-License-Identifier: GPL-3.0-or-later
"""USB command subset from the AirPods Dongle CLI."""
from datetime import datetime, timezone
import secrets
import struct
import time

from audio_diagnostics import RequestRejected, Unsupported, typed_request
from airpods_att import PRO3_MODELS, AttSettings
import airpods_catalog
from airpods_battery import read_battery_state
# Setting IDs, value names and encodings are generated from protocol/dongle-protocol.json;
# model gating stays in firmware.
from dongle_protocol import FEATURES, LAYOUTS, RPC_ERRORS, SETTINGS, TOGGLE


GAME_BUFFER = LAYOUTS['game_buffer']
GAME_BUFFER_MS = {str(ms): ms for ms in GAME_BUFFER['groups']['target'].values()}


def snapshot(data):
    if len(data) < 2 or data[0] != 1 or len(data) != 2 + 13 * data[1]:
        raise RuntimeError('Malformed settings snapshot')
    result = {}
    for offset in range(2, len(data), 13):
        control = data[offset]
        age, revision, value = struct.unpack_from('<III', data, offset + 1)
        if control in result or revision == 0:
            raise RuntimeError('Malformed settings record')
        result[control] = (age, revision, value)
    return result


class Unconfirmed(RuntimeError):
    pass


class SettingsClient:
    def __init__(self, device):
        self.device = device
        self.status = device.get(2)
        self.generation = struct.unpack_from('<I', self.status, 8)[0]

    def read(self, extended=False):
        if not struct.unpack_from('<H', self.status, 42)[0] & 16:
            raise RuntimeError('Firmware does not advertise typed settings support')
        if extended:
            try:
                return snapshot(typed_request(self.device, b'\x02\x01', self.generation))
            except Unsupported:
                pass
            except RequestRejected as error:
                if error.code != 1:
                    raise
        return snapshot(typed_request(self.device, b'\x02', self.generation))

    def charge_to_full(self):
        session = read_battery_state(self.device, self.generation).control_session
        model, version1, version3 = AttSettings(self.device, self.generation).firmware_fields()
        if model not in PRO3_MODELS or airpods_catalog.public_build(version1, version3) != '9B47':
            raise Unsupported('Charge to Full requires AirPods Pro 3 running 9B47')
        setting = self.read(extended=True).get(SETTINGS['optimized-charging'][0])
        if setting is None or setting[2] != TOGGLE['on']:
            raise RuntimeError('Optimized charging must already be reported as on')
        start, ns = divmod(time.time_ns(), 1_000_000_000)
        end = start + 4 * 3600
        if start <= 0 or end > 0xffffffff:
            raise RuntimeError('The computer clock is outside the AirPods charging window range')
        stamp = datetime.fromtimestamp(start, timezone.utc).isoformat(timespec='seconds').encode('ascii')
        request = struct.pack('<BIIIH', FEATURES['charge_to_full'], session, start, ns // 1000, len(stamp)) + stamp
        try:
            result = typed_request(self.device, request, self.generation)
        except Unsupported:
            raise
        except (OSError, RuntimeError) as error:
            if isinstance(error, RequestRejected) and error.code in (1, 2, 3):
                raise
            raise Unconfirmed(f'Charge request interrupted. Some steps may have been sent. {error}') from error
        if len(result) != 1 or result[0] > 3:
            raise Unconfirmed('Missing or invalid charge request receipt')
        if result[0] != 3:
            raise Unconfirmed(f'Charge request interrupted after {result[0]} of 3 packets. No automatic retry.')
        return datetime.fromtimestamp(end, timezone.utc).isoformat(timespec='seconds')

    def restart_audio(self):
        request_id = secrets.randbelow(0xffffffff) + 1
        feature = FEATURES['restart_audio']
        action = LAYOUTS['restart_audio']['groups']['action']
        layout = LAYOUTS['restart_audio_status']
        phase = layout['groups']['phase']
        token = struct.pack('<I', request_id)
        deadline = time.monotonic() + 10
        first_request = True
        while True:
            starting = first_request
            first_request = False  # A lost Start receipt may still have restarted audio.
            if not starting:
                if time.monotonic() >= deadline:
                    raise Unconfirmed('The dongle could not confirm that audio restarted')
                time.sleep(.15)
            try:
                operation = action['start'] if starting else action['query']
                reply = typed_request(self.device, bytes((feature, operation)) + token, self.generation)
            except Unsupported:
                raise
            except RequestRejected as error:
                if starting and error.code not in (5, 6):
                    raise
                if error.code not in (2, 5, 6):
                    raise Unconfirmed(f'Audio restart status unavailable: {error}') from error
                continue
            except OSError:
                continue
            except RuntimeError as error:
                if not starting:
                    raise Unconfirmed(f'Audio restart status unavailable: {error}') from error
                continue
            if (len(reply) != layout['size'] or reply[0] != layout['version'] or reply[2] not in (1, 2) or
                    reply[3] or reply[4:] != token or reply[1] not in phase.values() or reply[1] == phase['idle']):
                raise Unconfirmed('Audio restart returned an invalid status')
            if reply[1] == phase['submitted']:
                source = 'USB' if reply[2] == 1 else 'Bluetooth relay'
                return f'Audio restarted on {source}. The dongle submitted a new AAC-ELD audio packet.'
            if reply[1] == phase['cancelled']:
                raise Unconfirmed('Audio restart cancelled because the playback route changed')
            if reply[1] == phase['unconfirmed']:
                raise Unconfirmed('The dongle could not confirm that audio restarted')

    def game_buffer(self, milliseconds=None):
        if milliseconds is not None and milliseconds not in GAME_BUFFER_MS.values():
            raise ValueError('Unsupported buffer target')
        if not struct.unpack_from('<H', self.status, 42)[0] & 16:
            raise Unsupported('Game buffer requires newer dongle firmware. No changes sent.')

        def request(*args):
            payload = bytes((FEATURES['game_buffer'], *args))
            try:
                reply = typed_request(self.device, payload, self.generation)
            except RequestRejected as error:
                if error.code == RPC_ERRORS['busy']:
                    raise RequestRejected(error.code, 'Pause playback and microphone use, then wait for the dongle '
                                          'to settle. If still busy, close the player or stop spatial audio.') from error
                raise
            if (len(reply) != GAME_BUFFER['size'] or reply[0] != GAME_BUFFER['version'] or
                    reply[1] not in GAME_BUFFER_MS.values()):
                raise RuntimeError('Malformed game-buffer response')
            return reply[1]

        # Probe this optional feature before writing, even on firmware that supports Game Mode.
        try:
            current = request()
        except Unsupported as error:
            raise Unsupported('Game buffer unavailable. Check dongle firmware and saved settings. No changes sent.') from error
        if milliseconds is None:
            return current
        if milliseconds == current:
            return current
        accepted = False
        try:
            saved = request(milliseconds)
            accepted = True
            if saved != milliseconds or request() != milliseconds:
                raise RuntimeError('Saved target did not match the request')
        except (OSError, RuntimeError) as error:
            if not accepted and (isinstance(error, Unsupported) or
                                 isinstance(error, RequestRejected) and error.code in (1, 2, 3, 4)):
                raise
            raise Unconfirmed(f'Game buffer unconfirmed. {error}. Run get game-buffer before retrying.') from error
        return saved


def status_snapshot(device, generation, feature):
    data = typed_request(device, bytes((FEATURES[feature],)), generation)
    layout = LAYOUTS[feature]
    if len(data) != layout['size'] or data[0] != layout['version']:
        raise RuntimeError(f'Invalid {feature} response')
    result = {key: int.from_bytes(data[at:at+size], 'little')
              for key, (at, size) in layout['fields'].items()}
    if result.pop('reserved'):
        raise RuntimeError(f'Invalid {feature} response')
    if feature == 'primary_status':
        if result['primary'] not in (1, 2) or not result['generation'] or not result['control_session']:
            raise RuntimeError('Waiting for primary earbud identification')
    elif feature == 'motion_status':
        if result['advertised_valid'] > 1:
            raise RuntimeError('Invalid motion status')
        if not result['advertised_valid']:
            result['advertised'] = None
    elif (result['running'] > 1 or result['owner'] > 2 or
          (result['running'] and (not result['owner'] or not result['mic_session']))):
        raise RuntimeError('Invalid mic-timing response')
    return result
