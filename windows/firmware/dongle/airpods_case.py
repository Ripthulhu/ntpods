# SPDX-License-Identifier: GPL-3.0-or-later
"""Bind a live UARP case challenge and Apple's Rap ticket to one verified image.

Ported from LibrePods CasePersonalization and CaseSigningService. Apple's endpoint
signs the measurements. The case checks Apple's signature before installation.
"""
import base64
import hashlib
import http.client
from pathlib import Path
import plistlib
import ssl
from threading import Event
import struct
import time
import xml.etree.ElementTree as ET

from airpods_catalog import _plist, _value

NAMES = {b'icnf': 'RTKitIOConfig', b'rkos': 'RTKitOS', b'sbd1': 'SoftwareBinaryDsp1'}
MAX_REPLY = 64 * 1024


def _check(condition):
    if not condition:
        raise ValueError('Case challenge, Apple ticket or firmware measurements do not match')


def _fields(data):
    _check(len(data) <= 8192)
    result = {}
    pos = 0
    while pos < len(data):
        _check(pos + 8 <= len(data))
        key, size = struct.unpack_from('>II', data, pos)
        pos += 8
        _check(key >> 8 == 0x88b291 and pos + size <= len(data))
        result.setdefault(key & 255, []).append(data[pos:pos + size])
        pos += size
    return result


def _one(fields, key, size):
    values = fields.get(key, ())
    _check(len(values) == 1 and len(values[0]) == size)
    return values[0]


def _number(fields, key, size=4):
    return int.from_bytes(_one(fields, key, size), 'big')


def _measurements(fields, payload, from_case):
    expected = {b'rkos', b'sbd1'} | ({b'icnf'} if payload == b'ROSE' else set())
    result = {}
    for part in fields.get(16, ()):
        row = _fields(part)
        _check(row.keys() == set(range(17, 24)))
        tag = _one(row, 17, 4)
        _check(tag in expected and tag not in result)
        name = NAMES[tag].encode('ascii')
        _check(_one(row, 18, len(name)) == name)
        # ESEC and EPRO are byte pairs in the case report and BE words in the package.
        flags = 0x100 if from_case else 1
        _check([_number(row, key, 2) for key in range(20, 24)] == [2, flags, flags, 1])
        result[tag] = _one(row, 19, 48)
    _check(result.keys() == expected)
    return result


def request(challenge, firmware_id, image):
    """Validate all identifiers and the matching payload row before any network I/O."""
    payload = image.family.signing
    _check(payload in (b'ROSE', b'R1FW') and 1 <= firmware_id <= 65534)
    _check(95 <= len(challenge) <= 8192)
    _check(struct.unpack_from('>11I', challenge) == (2, 44, len(challenge), 0, 0, 0, 0, 84, 10, 44, 40))
    _check(struct.unpack_from('>I4s8I', challenge, 44) == (40, b'IM4M', 0, 0, 0, 0, 94, len(challenge)-94, 0, 0))
    _check(_number(_fields(challenge[84:94]), 2, 2) == firmware_id)
    fields = _fields(challenge[94:])
    _check(fields.keys() == {1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 16, 24})
    _check(_one(fields, 1, 4) == payload and _one(fields, 3, 3) == b'Rap')
    board, chip, ecid = _number(fields, 4), _number(fields, 5), _number(fields, 6, 8)
    if payload == b'ROSE':
        _check((board, chip) == (22, 0x2024))
    else:
        _check(1 <= board <= 0xfe and 1 <= chip <= 0xfffe)
    nonce = _one(fields, 8, 32)
    _check(ecid > 0 and nonce == hashlib.sha384(_one(fields, 7, 8)).digest()[:32])
    _check(all(_number(fields, key) == 1 for key in (9, 10, 11)) and _number(fields, 24, 1) == 0)
    _one(fields, 12, 4)
    _one(fields, 15, 4)
    parts = _measurements(fields, payload, True)
    index = _number(fields, 14)
    _check(index < image.count)
    width, tag, offset, length = struct.unpack('>I4s16xII', image.read(44 + 40 * index, 32))
    _check(width == 40 and tag == payload and 44 + 40 * image.count <= offset and
           length <= 8192 and offset + length <= image.size)
    stock = _fields(image.read(offset, length))
    _check(_number(stock, 0) == 1 and _one(stock, 3, 3) == b'Rap')
    _check(parts == _measurements(stock, payload, False))
    req = {'@Rap,Ticket': True, 'Rap,BoardID': board, 'Rap,ChipID': chip, 'Rap,ECID': ecid,
           'Rap,SecurityDomain': 1, 'Rap,ProductionMode': True, 'Rap,SecurityMode': True, 'Rap,Nonce': nonce}
    for tag, digest in parts.items():
        req['Rap,' + NAMES[tag]] = dict(Digest=digest, ESEC=True, EPRO=True, Trusted=True)
    return req


def _der(data):
    items = []
    pos = 0
    while pos < len(data):
        tag = data[pos]
        pos += 1
        if tag & 31 == 31:
            while pos < len(data) and data[pos] & 128:
                pos += 1
            pos += 1
        _check(pos < len(data))
        size = data[pos]
        pos += 1
        if size >= 128:
            width = size - 128
            _check(width in (1, 2) and pos + width <= len(data))
            size = int.from_bytes(data[pos:pos + width], 'big')
            pos += width
        _check(pos + size <= len(data))
        items.append((tag, data[pos:pos + size]))
        pos += size
    return items


def _der_seq(data):
    [(tag, seq)] = _der(data)
    _check(tag == 0x30)
    return _der(seq)


def _der_fields(data):
    result = {}
    for tag, value in _der(data):
        _check(tag == 0xff)
        (kind, name), field = _der_seq(value)
        _check(kind == 0x16 and len(name) == 4 and name not in result)
        result[name] = field
    return result


def _der_value(fields, key, kind):
    _check(key in fields and fields[key][0] == kind)
    return fields[key][1]


def _check_ticket(ticket, req):
    _check(100 <= len(ticket) <= 32768)
    seq = _der_seq(ticket)
    _check([kind for kind, _ in seq] == [0x16, 2, 0x31, 4, 0x30])
    _check(seq[0][1] == b'IM4M' and seq[3][1] and seq[4][1])
    manifest = _der_fields(_der_value(_der_fields(seq[2][1]), b'MANB', 0x31))
    props = _der_fields(_der_value(manifest, b'MANP', 0x31))
    for prop, name in ((b'ECID', 'ECID'), (b'CHIP', 'ChipID'), (b'BORD', 'BoardID'), (b'SDOM', 'SecurityDomain')):
        _check(int.from_bytes(_der_value(props, prop, 2), 'big', signed=True) == req['Rap,' + name])
    _check(_der_value(props, b'BNCH', 4) == req['Rap,Nonce'])
    for tag, name in NAMES.items():
        key = 'Rap,' + name
        _check((tag in manifest) == (key in req))
        if key in req:
            part = _der_fields(_der_value(manifest, tag, 0x31))
            _check(_der_value(part, b'DGST', 4) == req[key]['Digest'])


def _signing_context():
    # gs.apple.com uses Apple's own CA, absent from some Windows trust stores.
    # Scope the published Apple root to TSS. Keep normal hostname and chain checks.
    pem = Path(__file__).with_name('apple-root-ca.pem').read_text(encoding='ascii')
    root = ssl.PEM_cert_to_DER_cert(pem)
    if hashlib.sha256(root).hexdigest() != 'b0b1730ecbc7ff4505142c49f1295e6eda6bcaed7e2c68c5be91b5a11001f024':
        raise ssl.SSLError('Apple signing root does not match the published certificate')
    return ssl.create_default_context(cadata=root)


def _request(xml):
    conn = http.client.HTTPSConnection('gs.apple.com', timeout=12, context=_signing_context())
    deadline = time.monotonic() + 30
    try:
        headers = {'Accept-Encoding': 'identity'}
        if xml is not None:
            headers['Content-Type'] = 'text/xml; charset=utf-8'
        conn.request('HEAD' if xml is None else 'POST', '/TSS/controller?action=2', body=xml, headers=headers)
        sock = conn.sock
        with conn.getresponse() as response:
            status = response.status
            # A server requiring authentication or rejecting HEAD is reachable.
            if xml is None and (200 <= status < 300 or status in (401, 405)):
                return
            if status in (408, 429, 500, 502, 503, 504):
                raise ConnectionError(f'Apple case signing returned HTTP {status}')
            if status != 200:
                raise RuntimeError(f'Apple case signing returned HTTP {status}')
            data = bytearray()
            while not response.isclosed():
                left = deadline - time.monotonic()
                if left <= 0:
                    raise TimeoutError('Apple case signing timed out')
                sock.settimeout(min(left, 12))
                chunk = response.read1(MAX_REPLY + 1 - len(data))
                if not chunk:
                    break
                data.extend(chunk)
                if len(data) > MAX_REPLY:
                    raise RuntimeError('Apple case signing reply too large')
            if isinstance(response.length, int) and response.length > 0:
                raise ConnectionError('Apple case signing reply was truncated')
            return bytes(data)
    except (http.client.IncompleteRead, http.client.RemoteDisconnected) as error:
        raise ConnectionError('Apple case signing connection closed early') from error
    except http.client.HTTPException as error:
        raise RuntimeError('Could not read the Apple case signing reply') from error
    finally:
        conn.close()


def _exchange(xml=None, retired=None):
    # Retry only network failures, never a rejected ticket or a failed TLS check.
    retired = retired if retired is not None else Event()
    for attempt in range(1, 4):
        if retired.is_set():
            break
        try:
            return _request(xml)
        except ssl.SSLError:
            raise
        except OSError:
            if attempt == 3:
                raise
            if retired.wait(attempt):
                break
    raise RuntimeError('Case signing challenge retired')


def preflight():
    """Check reachability without sending any case data."""
    _exchange()


def _post(xml, retired=None):
    return _exchange(xml, retired)


def personalize(challenge, req, retired=None):
    """USB stays on its owner thread. The worker only observes the cancellation event."""
    response = _post(plistlib.dumps(req, sort_keys=False), retired)
    prefix = b'STATUS=0&MESSAGE=SUCCESS&REQUEST_STRING='
    if not response.startswith(prefix):
        raise RuntimeError('Apple did not issue a case signing ticket')
    try:
        fields = _plist(response[len(prefix):].rstrip(b'\0'), MAX_REPLY)
        ticket = base64.b64decode(''.join(_value(fields, 'Rap,Ticket', 'data').split()), validate=True)
        _check_ticket(ticket, req)
    except (ValueError, ET.ParseError) as error:
        raise RuntimeError('Apple case ticket did not match the device challenge and firmware') from error
    personalized = bytearray(challenge + ticket)
    struct.pack_into('>I', personalized, 8, len(personalized))
    struct.pack_into('>II', personalized, 76, len(challenge), len(ticket))
    return bytes(personalized)
