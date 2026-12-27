# SPDX-License-Identifier: GPL-3.0-or-later
"""One scoped request from NTPods. Only structured status reaches the UI."""
from contextlib import closing, redirect_stdout
import io
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent / 'dongle'))
import airpods
import airpods_catalog as catalog
import airpods_hearing as hearing
import airpods_update as update
from airpods_update_usb import ConnectionChanged, identify
from audio_diagnostics import HEADER, Hid, RequestRejected, SessionChanged, Unsupported
from dongle_protocol import CAPABILITIES, STATUS_FLAGS


FIRMWARE_ACTIONS = ('check', 'verify', 'install')


def result(status, **fields):
    return dict(status=status, **fields)


def part_versions(components, family, case):
    models = (family.case,) if case else family.buds
    return [dict(model=m, active=components[m].active, staged=components[m].staged)
            if m in components else dict(model=m) for m in models]


def firmware(device, request, progress):
    target = identify(device)
    if (target.peer.hex() != request['peer'].lower() or target.generation != request['generation']
            or target.serial != request['serial']):
        return result('Changed')
    case = request['case']
    if type(case) is not bool:
        raise ValueError('Missing component')
    action = request['action']
    if action == 'verify':
        build = request['build']
        catalog.release_order(build)
        with update._session(device, target, case_only=case) as session:
            components = session.verify(build)
        family = update._family(components)
        if family.catalog != request['family']:
            return result('Changed')
        confirmed = update._show_components(components, build, family, case)
        return result('Installed' if confirmed else 'Unconfirmed', build=build,
                      versions=part_versions(components, family, case))
    components, family, asset = update.check(device, target, case_only=case)
    # Installation always makes a fresh discovery. Never silently substitute a
    # newer catalog entry, different part or replacement Bluetooth session.
    if action == 'install' and (request['connection'] != target.connection_id or
            request['family'] != family.catalog or request['build'] != asset.build):
        return result('Changed')
    versions = part_versions(components, family, case)
    state = dict(build=asset.build, family=family.catalog, connection=target.connection_id, case=case,
                 signing=case and bool(family.signing), experimental=family != catalog.PRO3,
                 versions=versions)
    # Some cases need the diagnostic exchange during bulk transfer before
    # they respond. Earbuds always need two known active builds up front.
    if not case and any(not v.get('active') for v in versions):
        return result('Missing', **state)
    if all(v.get('active') == asset.build for v in versions):
        return result('Current', **state)
    if any(v.get('active') and catalog.release_order(v['active']) > catalog.release_order(asset.build)
           for v in versions):
        return result('Newer', **state)
    if any(v.get('staged') and v['staged'] != asset.build for v in versions):
        return result('Staged', **state)
    retry = False
    if case:
        attempt = update.case_attempt(target, components, family, asset.build)
        if attempt == 'pending':
            return result('Unconfirmed', **state)
        retry = attempt == 'retry'
        state['retry'] = retry
    else:
        journal = update._journal(target, asset.build)
        if all(v['active'] == asset.build or (journal / v['model']).exists() for v in versions):
            return result('Unconfirmed', **state)
    if action == 'install' and (request.get('retry') is True) != retry:
        return result('Changed')
    if not asset.has_archive_metadata:
        return result('PackageFailed', **state)
    if action == 'check':
        return result('Available', **state)
    if action != 'install':
        raise ValueError('Unknown operation')
    confirmed = update.install_checked(device, target, components, family, asset, case_only=case,
                                       progress=progress, retry=retry)
    return result('Installed' if confirmed else 'Unconfirmed', build=asset.build)


def dispatch(device, request, progress):
    client = airpods.SettingsClient(device)
    status = client.status
    if (device.serial != request['serial'] or len(status) != 64 or status[:7] != b'\x02' + HEADER
            or not client.generation or client.generation != request['generation']
            or not any(status[12:18]) or status[12:18].hex() != request['peer'].lower()):
        return result('Changed')
    action = request['action']
    if action in FIRMWARE_ACTIONS:
        return firmware(device, request, progress)
    if action in ('buffer', 'restart', 'charge', 'mic'):
        connected = STATUS_FLAGS['a2dp_connected'] | STATUS_FLAGS['aacp_ready']
        if status[7] & connected != connected:
            return result('Changed')
        if not status[42] & CAPABILITIES['typed_features']:
            return result('Unavailable')
    if action == 'buffer':
        return result('BufferSet', buffer=client.game_buffer(request.get('buffer')))
    if action == 'restart':
        client.restart_audio()
        return result('Restarted')
    if action == 'charge':
        client.charge_to_full()
        return result('ChargeSent')
    if action == 'mic':
        timing = airpods.status_snapshot(device, client.generation, 'mic_timing')
        return result('MicRead', counts=[timing[name] for name in ('packets', 'decoded', 'published', 'role_changes')])
    if action in ('backup', 'compare'):
        path = Path(request['path'])
        if not path.is_absolute():
            raise ValueError('Choose a local file')
        same = hearing.hearing_backup(
            airpods.AttSettings(device, client.generation),
            lambda: airpods.status_snapshot(device, client.generation, 'primary_status'),
            lambda: client.read(extended=True).get(airpods.SETTINGS['gain-swipe'][0]), path,
            compare=action == 'compare')
        return result('Saved' if action == 'backup' else 'Match' if same else 'Different')
    raise ValueError('Unknown service action')


def execute(request, notify):
    phase = None
    applying = False

    def progress(stage):
        nonlocal phase, applying
        applying |= stage == "Apply"
        phase = stage
        notify(stage)

    try:
        if not request.get('serial') or not request.get('peer'):
            return result('Changed')
        with closing(Hid(request['serial'])) as device:
            return dispatch(device, request, progress)
    except airpods.Unconfirmed:
        return result('Unverified')
    except airpods.OptimizedChargingRequired:
        return result('ChargeRequired')
    except (OSError, RuntimeError, ValueError, KeyError) as error:
        if applying or phase in ('Reconnect', 'Readback', 'CloseCase'):
            return result('Unconfirmed', build=request['build'])
        if phase == 'Preflight':
            return result('Network')
        if phase == 'Sign':
            return result('SigningFailed')
        if isinstance(error, (SessionChanged, ConnectionChanged)):
            return result('Changed')
        if isinstance(error, RequestRejected) and error.code == 2:
            return result('Busy')
        if isinstance(error, Unsupported) or isinstance(error, RequestRejected) and error.code in (1, 7):
            return result('Unavailable')
        if request.get('action') not in FIRMWARE_ACTIONS:
            return result('Failed')
        if isinstance(error, (TimeoutError, ConnectionError)) or isinstance(error.__cause__, OSError):
            return result('Network')
        if phase == 'Download':
            return result('PackageFailed')
        if request.get('action') == 'install' and phase:
            return result('Unconfirmed', build=request['build'])
        return result('Failed')


def main():
    if sys.argv[1:] == ['--self-test']:
        from serial.tools import list_ports
        import ssl
        import airpods_mtic
        import airpods_case
        assert airpods_case._signing_context().check_hostname
        assert list_ports.comports and ssl.create_default_context() and airpods_mtic.validate_asset
        assert airpods.GAME_BUFFER_MS == {15, 30, 60}
        print('Packaged AirPods service ready')
        return
    stream = sys.stdout

    def emit(message):
        try:
            print(json.dumps(message), file=stream, flush=True)
        except OSError:
            # Closing the window during an approved update must not abort Apply.
            pass

    request = json.loads(sys.stdin.buffer.readline(32768))
    with redirect_stdout(io.StringIO()):
        response = execute(request, lambda stage: emit(dict(progress=stage)))
    emit(response)


if __name__ == '__main__':
    main()
