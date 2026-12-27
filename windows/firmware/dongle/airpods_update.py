# SPDX-License-Identifier: GPL-3.0-or-later
"""Install and verify a matching Apple update through the USB dongle."""
from contextlib import contextmanager, suppress
import hashlib
import os
from pathlib import Path
import time

import airpods_case
import airpods_catalog
from airpods_uarp import RECONNECT_HINT, UarpSession
from airpods_update_usb import UpdateTransport, identify, wait_reconnect


BUDS = airpods_catalog.PRO3.buds


@contextmanager
def _session(device, target, *, bulk=False, family=None, case_only=False, previous=None):
    transport = UpdateTransport(device, target, bulk=bulk)
    transport.open()
    try:
        yield UarpSession(transport, family=family, case_only=case_only, previous=previous)
    except BaseException:
        with suppress(RuntimeError, OSError):
            transport.close()
        raise
    else:
        transport.close()


def _family(components):
    primary = next((name for name, peer in components.items() if peer.route == 0), None)
    if primary is None:
        raise RuntimeError('Primary earbud did not report its model. ' + RECONNECT_HINT)
    family = airpods_catalog.family_for_model(primary)
    if primary not in family.buds:
        raise RuntimeError('No matching primary earbud')
    return family


def _show_components(components, build, family, case_only=False, *, guide=True):
    if guide and any(model not in components for model in ((family.case,) if case_only else family.buds)):
        print(RECONNECT_HINT)
    verified = True
    for model in family.buds:
        component = components.get(model)
        active = component.active if component else None
        staged = component.staged if component else None
        verified &= active == build
        print(f'{model} active {active or "unknown"}, staged {staged or "unknown"}')
    case = components.get(family.case)
    if case and case.active:
        print(f'Charging case active {case.active}')
    if case_only:
        primary = any(name in family.buds and peer.route == 0 and peer.active
                      for name, peer in components.items())
        return bool(primary and case and case.route and case.active == build)
    return verified


def _journal(target, build):
    # Keep a local hash of the selected dongle and bond, plus Apply intents.
    root = Path(os.environ.get('LOCALAPPDATA') or Path.home() / 'AppData' / 'Local')
    key = hashlib.sha256(target.serial.upper().encode('ascii') + b'\0' + target.peer).hexdigest()
    return root / 'AirPodsDongle' / 'update-attempts' / key / build


def _mark_apply(journal, model, models=BUDS, *, receipt=b'apply requested\n'):
    if model not in models:
        raise RuntimeError('Update attempted to apply to an unexpected component')
    journal.mkdir(parents=True, exist_ok=True)
    try:
        with (journal / model).open('xb') as marker:
            marker.write(receipt)
            marker.flush()
            os.fsync(marker.fileno())
    except FileExistsError as error:
        raise RuntimeError(f'{model} already has an Apply attempt. Read the active firmware before retrying.') from error


def _versions_for_install(components, build, models):
    expected = airpods_catalog.release_order(build)
    for model in models:
        component = components.get(model)
        try:
            installed = airpods_catalog.release_order(component.active if component else None)
        except ValueError as error:
            raise RuntimeError(f'{model} must report its active public build before an update. ' + RECONNECT_HINT) from error
        if installed > expected:
            raise RuntimeError(f'{model} already has a newer build than {build}')
        if component.staged and component.staged != build:
            raise RuntimeError(f'{model} already has {component.staged} staged. Let it finish before updating.')


def verify(device, build, *, case_only=False):
    try:
        airpods_catalog.release_order(build)
    except ValueError as error:
        raise RuntimeError('Enter an Apple public firmware build such as 9B47') from error
    target = identify(device)
    with _session(device, target, case_only=case_only) as session:
        components = session.verify(build)
    return _show_components(components, build, _family(components), case_only)


def _secondary_readback(device, target, applied, build, deadline, family, transfer):
    # A downstream bud can reboot without closing the primary's AACP channel.
    # Reprobe its route on this connection only. Never reuse its version.
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            with _session(device, target, family=family, previous=transfer) as session:
                components = session.verify(build, timeout=min(15, remaining))
        except (RuntimeError, OSError):
            try:
                if identify(device) != target:
                    return None
            except (RuntimeError, OSError):
                return None
        else:
            if (all(model in components and components[model].active for model in family.buds)
                    and all(components[model].active == build for model in applied)):
                return components
        time.sleep(min(2, max(0, deadline - time.monotonic())))
    return None


def check(device, target, *, case_only=False):
    with _session(device, target, case_only=case_only) as session:
        components = session.discover()
    family = _family(components)
    asset = airpods_catalog.latest_asset(airpods_catalog.fetch_catalog(family), family)
    return components, family, asset


def install(device, *, case_only=False):
    target = identify(device)
    return install_checked(device, target, *check(device, target, case_only=case_only),
                           case_only=case_only, progress=lambda stage: None)


def install_checked(device, target, components, family, asset, *, case_only, progress, retry=False):
    build = asset.build
    if case_only:
        return _install_case(device, target, components, family, asset, progress, retry)
    if _show_components(components, build, family, guide=False):
        return True
    _versions_for_install(components, build, family.buds)

    journal = _journal(target, build)
    attempted = frozenset(model for model in family.buds if (journal / model).exists())
    if all(components[model].active == build or model in attempted for model in family.buds):
        return False
    print(f'Verifying Apple package {build}. Keep both earbuds close to the dongle.', flush=True)
    progress('Download')
    with airpods_catalog.verified_firmware(asset) as image:
        progress('Transfer')
        deadline = time.monotonic() + 60 * 60
        owned_device = None
        try:
            for _ in family.buds:
                attempted = frozenset(model for model in family.buds if (journal / model).exists())
                pending = [model for model in family.buds if components[model].active != build]
                remaining = deadline - time.monotonic()
                if remaining <= 0 or all(model in attempted for model in pending):
                    return False
                image.seek(0)
                with _session(owned_device or device, target, bulk=True, family=family, previous=components) as session:
                    session.progress = progress
                    transfer = session.install(image, build, attempted_models=attempted,
                                               before_apply=lambda model: _mark_apply(journal, model, family.buds), timeout_s=remaining)
                applied = [model for model in pending if model not in attempted and (journal / model).exists()]
                if not applied:
                    # A previously staged build can activate during the download.
                    return _show_components(transfer, build, family)
                read_deadline = min(deadline, time.monotonic() + 300)
                if any(model in transfer and transfer[model].route != 0 for model in applied):
                    progress('Readback')
                    current = _secondary_readback(owned_device or device, target, applied, build,
                                                  read_deadline, family, transfer)
                    if current is not None:
                        if _show_components(current, build, family):
                            return True
                        _versions_for_install(current, build, family.buds)
                        components = current
                        continue
                remaining = read_deadline - time.monotonic()
                if remaining <= 0:
                    return False
                progress('Reconnect')
                if owned_device is not None:
                    owned_device.close()
                    owned_device = None
                try:
                    owned_device, target = wait_reconnect(target, timeout_s=remaining)
                except TimeoutError:
                    return False
                with _session(owned_device, target, family=family) as session:
                    components = session.verify(build)
                if _show_components(components, build, family):
                    return True
                if any(model not in components or not components[model].active for model in family.buds):
                    return False
                _versions_for_install(components, build, family.buds)
        finally:
            if owned_device is not None:
                owned_device.close()
    return False


def case_attempt(target, components, family, build):
    """Retry only an earlier case Apply on a different link, with a known older active version."""
    journal = _journal(target, build)
    pending = journal / family.case
    if not pending.exists():
        return 'first'
    if (journal / 'retry' / family.case).exists():
        return 'pending'
    case = components.get(family.case)
    if not case or not case.route or not case.active or case.staged not in (None, build):
        return 'pending'
    with pending.open('rb') as marker:
        receipt = marker.read(10)
    previous = int.from_bytes(receipt[5:], 'little')
    if (len(receipt) == 9 and receipt[:5] == b'case:' and previous and previous != target.connection_id and
            airpods_catalog.release_order(case.active) < airpods_catalog.release_order(build)):
        return 'retry'
    return 'pending'


def _install_case(device, target, components, family, asset, progress, retry):
    build = asset.build
    model = family.case
    if _show_components(components, build, family, True, guide=False):
        return True
    if model in components and components[model].active:
        _versions_for_install(components, build, (model,))
    journal = _journal(target, build)
    if case_attempt(target, components, family, build) != ('retry' if retry else 'first'):
        return False
    if retry:
        journal = journal / 'retry'
    receipt = b'case:' + target.connection_id.to_bytes(4, 'little')

    # A sleeping case may only respond after a pending MTIC exchange. The bulk
    # session rechecks both the primary and the case before it can offer bytes.
    print('Keep the case powered with both buds inside. Leave the lid open until prompted.', flush=True)
    if family.signing:
        progress('Preflight')
        airpods_case.preflight()
        print('If requested by the case, Apple will receive its signing IDs, nonce hash and image measurements.')
    progress('Download')
    with airpods_catalog.verified_firmware(asset) as image:
        progress('Transfer')
        with _session(device, target, bulk=True, family=family, case_only=True, previous=components) as session:
            session.progress = progress
            transfer = session.install(image, build,
                                       before_apply=lambda name: _mark_apply(journal, name, (model,), receipt=receipt),
                                       discovery_timeout=90)
            case = transfer.get(model)
            if case and case.phase == 'declined' and (journal / model).exists():
                # Record refusal before a failing CLOSE can make Apply look interrupted.
                with (journal / model).open('ab') as marker:
                    marker.write(b'!')
                    marker.flush()
                    os.fsync(marker.fileno())
    if not case:
        return False
    if case.active == build:
        return True
    if case.phase not in ('accepted', 'deferred', 'awaiting-readback') or not (journal / model).exists():
        print(f'{model} update status: {case.phase}')
        return False
    progress('CloseCase')
    try:
        reconnected, new_target = wait_reconnect(target, timeout_s=1200)
    except TimeoutError:
        return False
    try:
        with _session(reconnected, new_target, family=family, case_only=True) as session:
            return _show_components(session.verify(build), build, family, True)
    finally:
        reconnected.close()
