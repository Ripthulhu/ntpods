# SPDX-License-Identifier: GPL-3.0-or-later
"""HID transport and typed RPC from the AirPods Dongle CLI."""
from contextlib import contextmanager, nullcontext
import ctypes as C
import glob
import os
import struct
import time

HEADER = b'APDG' + bytes((1, 64))
USB_VENDOR = 0xcafe
USB_PRODUCTS = (0x4015, 0x4005)  # Audio composite or control-only mode.
RPC_ADMISSION_SECONDS = 2


class Hid:
    def __init__(self, serial=None):
        self.handle = None
        if os.name != 'nt':
            import fcntl
            self.ioctl = fcntl.ioctl
            found = []
            for path in glob.glob('/dev/hidraw*'):
                fd, keep = None, False
                try:
                    fd = os.open(path, os.O_RDWR | os.O_CLOEXEC)
                    info = bytearray(8)
                    self.ioctl(fd, 0x80084803, info, True)
                    _, vid, pid = struct.unpack('<IHH', info)
                    if vid != USB_VENDOR or pid not in USB_PRODUCTS:
                        continue
                    unique = bytearray(256)
                    try:
                        self.ioctl(fd, 0x81004808, unique, True)  # HIDIOCGRAWUNIQ(256)
                        identity = unique.split(b'\0', 1)[0].decode('utf-8')
                    except (OSError, UnicodeDecodeError):
                        identity = None
                    if serial and identity != serial:
                        continue
                    # Older firmware also exposes a separate motion interface.
                    status = bytearray(64)
                    status[0] = 2
                    if self.ioctl(fd, 0xC0404807, status, True) != 64 or status[:7] != b'\x02' + HEADER:
                        continue
                    found.append((fd, identity))
                    keep = True
                except OSError:
                    continue
                finally:
                    if fd is not None and not keep:
                        os.close(fd)
            if len(found) != 1:
                for fd, _ in found:
                    os.close(fd)
                raise RuntimeError('Expected exactly one matching Pico HID interface (CAFE:4015/4005)')
            self.handle, self.serial = found[0]
            return
        from ctypes import wintypes as W
        self.kernel = C.WinDLL('kernel32', use_last_error=True)
        self.hid = C.WinDLL('hid', use_last_error=True)
        setup = C.WinDLL('setupapi', use_last_error=True)

        class Guid(C.Structure):
            _fields_ = [('a', W.DWORD), ('b', W.WORD), ('c', W.WORD), ('d', C.c_ubyte * 8)]

        class Interface(C.Structure):
            _fields_ = [('size', W.DWORD), ('guid', Guid), ('flags', W.DWORD), ('reserved', C.c_void_p)]

        class Attributes(C.Structure):
            _fields_ = [('size', W.DWORD), ('vid', W.WORD), ('pid', W.WORD), ('version', W.WORD)]

        class Overlapped(C.Structure):
            _fields_ = [('internal', C.c_size_t), ('internal_high', C.c_size_t),
                        ('offset', W.DWORD), ('offset_high', W.DWORD), ('event', W.HANDLE)]

        self.Overlapped = Overlapped
        self.kernel.CreateEventW.restype = W.HANDLE
        self.kernel.CreateEventW.argtypes = [C.c_void_p, W.BOOL, W.BOOL, W.LPCWSTR]
        self.kernel.WaitForSingleObject.argtypes = [W.HANDLE, W.DWORD]
        self.kernel.WaitForSingleObject.restype = W.DWORD
        self.kernel.CreateMutexW.argtypes = [C.c_void_p, W.BOOL, W.LPCWSTR]
        self.kernel.CreateMutexW.restype = W.HANDLE
        self.kernel.ReleaseMutex.argtypes = [W.HANDLE]
        self.kernel.DeviceIoControl.argtypes = [W.HANDLE, W.DWORD, C.c_void_p, W.DWORD,
                                               C.c_void_p, W.DWORD, C.POINTER(W.DWORD), C.POINTER(Overlapped)]
        self.kernel.CancelIoEx.argtypes = [W.HANDLE, C.POINTER(Overlapped)]
        self.kernel.GetOverlappedResult.argtypes = [W.HANDLE, C.POINTER(Overlapped), C.POINTER(W.DWORD), W.BOOL]

        setup.SetupDiGetClassDevsW.restype = W.HANDLE
        setup.SetupDiGetClassDevsW.argtypes = [C.POINTER(Guid), W.LPCWSTR, W.HWND, W.DWORD]
        setup.SetupDiEnumDeviceInterfaces.argtypes = [W.HANDLE, C.c_void_p, C.POINTER(Guid), W.DWORD, C.POINTER(Interface)]
        setup.SetupDiGetDeviceInterfaceDetailW.argtypes = [W.HANDLE, C.POINTER(Interface), C.c_void_p, W.DWORD, C.POINTER(W.DWORD), C.c_void_p]
        setup.SetupDiDestroyDeviceInfoList.argtypes = [W.HANDLE]
        self.kernel.CreateFileW.restype = W.HANDLE
        self.kernel.CreateFileW.argtypes = [W.LPCWSTR, W.DWORD, W.DWORD, C.c_void_p, W.DWORD, W.DWORD, W.HANDLE]
        self.kernel.CloseHandle.argtypes = [W.HANDLE]
        self.hid.HidD_GetAttributes.argtypes = [W.HANDLE, C.POINTER(Attributes)]
        self.hid.HidD_GetPreparsedData.argtypes = [W.HANDLE, C.POINTER(C.c_void_p)]
        self.hid.HidD_FreePreparsedData.argtypes = [C.c_void_p]
        self.hid.HidP_GetCaps.argtypes = [C.c_void_p, C.c_void_p]
        self.hid.HidD_GetSerialNumberString.argtypes = [W.HANDLE, C.c_void_p, W.DWORD]
        for name in ('HidD_GetFeature', 'HidD_SetFeature'):
            getattr(self.hid, name).argtypes = [W.HANDLE, C.c_void_p, W.DWORD]
        guid = Guid()
        self.hid.HidD_GetHidGuid(C.byref(guid))
        info = setup.SetupDiGetClassDevsW(C.byref(guid), None, None, 0x12)
        if info == C.c_void_p(-1).value:
            raise C.WinError(C.get_last_error())
        found = []
        try:
            for index in range(256):
                interface = Interface()
                interface.size = C.sizeof(interface)
                if not setup.SetupDiEnumDeviceInterfaces(info, None, C.byref(guid), index, C.byref(interface)):
                    if C.get_last_error() == 259:
                        break
                    raise C.WinError(C.get_last_error())
                required = W.DWORD()
                setup.SetupDiGetDeviceInterfaceDetailW(info, C.byref(interface), None, 0, C.byref(required), None)
                if not 8 <= required.value <= 65536:
                    raise RuntimeError('Invalid HID interface detail size')
                detail = C.create_string_buffer(required.value)
                struct.pack_into('<I', detail, 0, 8 if C.sizeof(C.c_void_p) == 8 else 6)
                if not setup.SetupDiGetDeviceInterfaceDetailW(info, C.byref(interface), detail, required, None, None):
                    raise C.WinError(C.get_last_error())
                path = C.wstring_at(C.addressof(detail) + 4)
                if not any(f'vid_cafe&pid_{pid:04x}' in path.lower() for pid in USB_PRODUCTS):
                    continue
                handle = self.kernel.CreateFileW(path, 0xc0000000, 3, None, 3, 0x40000000, None)
                if handle == C.c_void_p(-1).value:
                    raise C.WinError(C.get_last_error())
                keep = False
                try:
                    attr = Attributes()
                    attr.size = C.sizeof(attr)
                    if (not self.hid.HidD_GetAttributes(handle, C.byref(attr)) or
                        attr.vid != USB_VENDOR or attr.pid not in USB_PRODUCTS):
                        continue
                    prep = C.c_void_p()
                    if not self.hid.HidD_GetPreparsedData(handle, C.byref(prep)):
                        raise C.WinError(C.get_last_error())
                    caps = C.create_string_buffer(64)
                    try:
                        status = self.hid.HidP_GetCaps(prep, caps)
                    finally:
                        self.hid.HidD_FreePreparsedData(prep)
                    if status != 0x110000 or struct.unpack_from('<HH', caps) != (1, 0xff31) or struct.unpack_from('<H', caps, 8)[0] != 64:
                        continue
                    value = C.create_unicode_buffer(256)
                    if not self.hid.HidD_GetSerialNumberString(handle, value, C.sizeof(value)):
                        raise C.WinError(C.get_last_error())
                    if serial and value.value != serial:
                        continue
                    found.append((handle, value.value))
                    keep = True
                finally:
                    if not keep:
                        self.kernel.CloseHandle(handle)
        finally:
            setup.SetupDiDestroyDeviceInfoList(info)
        if len(found) != 1:
            for handle, _ in found:
                self.kernel.CloseHandle(handle)
            raise RuntimeError('Expected exactly one matching Pico vendor HID collection')
        self.handle, self.serial = found[0]

    @contextmanager
    def transaction(self):
        # Both writing reports share this host lock. Each has one receipt per dongle.
        if os.name == 'nt':
            mutex = self.kernel.CreateMutexW(None, False, 'Local\\NTPods.DongleRpc.' + self.serial.upper())
            if not mutex:
                raise C.WinError(C.get_last_error())
            try:
                result = self.kernel.WaitForSingleObject(mutex, RPC_ADMISSION_SECONDS * 1000)
                if result == 258:  # WAIT_TIMEOUT
                    raise RequestRejected(2, 'waiting for the host transaction lock')
                if result not in (0, 0x80):  # WAIT_OBJECT_0 or WAIT_ABANDONED, both grant ownership.
                    raise C.WinError(C.get_last_error())
                try:
                    yield
                finally:
                    self.kernel.ReleaseMutex(mutex)
            finally:
                self.kernel.CloseHandle(mutex)
        else:
            import fcntl
            deadline = time.monotonic() + RPC_ADMISSION_SECONDS
            while True:
                try:
                    fcntl.flock(self.handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    if time.monotonic() >= deadline:
                        raise RequestRejected(2, 'waiting for the host transaction lock') from None
                    time.sleep(.01)
            try:
                yield
            finally:
                fcntl.flock(self.handle, fcntl.LOCK_UN)

    def close(self):
        if self.handle is not None:
            if os.name == 'nt':
                self.kernel.CloseHandle(self.handle)
            else:
                os.close(self.handle)
            self.handle = None

    def get(self, report):
        data = bytearray(64)
        data[0] = report
        if os.name == 'nt':
            self._feature(False, data)
        else:
            self.ioctl(self.handle, 0xC0404807, data, True)
        if data[:7] != bytes((report,)) + HEADER:
            raise RuntimeError('Unsupported HID report identity/version')
        return data

    def set(self, data):
        if os.name == 'nt':
            self._feature(True, data)
        else:
            self.ioctl(self.handle, 0xC0404806, data)

    def _feature(self, writing, data):
        from ctypes import wintypes as W
        event = self.kernel.CreateEventW(None, True, False, None)
        if not event:
            raise C.WinError(C.get_last_error())
        transfer = self.Overlapped()
        transfer.event = event
        count = W.DWORD()
        buffer = (C.c_ubyte * 64).from_buffer(data)
        try:
            ok = self.kernel.DeviceIoControl(self.handle, 0x000b0191 if writing else 0x000b0192,
                                            buffer if writing else None, 64 if writing else 0,
                                            None if writing else buffer, 0 if writing else 64,
                                            C.byref(count), C.byref(transfer))
            if not ok and C.get_last_error() != 997:
                raise C.WinError(C.get_last_error())
            if not ok and self.kernel.WaitForSingleObject(event, 400) != 0:
                self.kernel.CancelIoEx(self.handle, C.byref(transfer))
                # The kernel owns buffer/OVERLAPPED until cancellation completes.
                self.kernel.GetOverlappedResult(self.handle, C.byref(transfer), C.byref(count), True)
                raise TimeoutError('USB feature transfer exceeded 400 ms')
            if not self.kernel.GetOverlappedResult(self.handle, C.byref(transfer), C.byref(count), False):
                raise C.WinError(C.get_last_error())
            if not writing and count.value != 64:
                raise RuntimeError('Incomplete USB feature report')
        finally:
            self.kernel.CloseHandle(event)


class Unsupported(RuntimeError):
    pass


class SessionChanged(RuntimeError):
    """The dongle changed transport generation during an RPC."""


class RequestRejected(RuntimeError):
    def __init__(self, code, stage=None):
        self.code = code
        message = {1: 'malformed request', 2: 'control channel busy',
                   3: 'stale session', 4: 'AirPods disconnected', 5: 'device timeout',
                   6: 'transport failure', 8: 'cancelled'}.get(code, str(code))
        super().__init__('RPC failure: ' + message + (f' ({stage})' if stage else ''))


def typed_request(device, payload, generation=None):
    """One bounded report-3 typed request; never retries uncertain writes."""
    if not 1 <= len(payload) <= 42:
        raise ValueError('Typed requests must fit one 1..42 byte HID fragment')
    return rpc_request(device, payload, generation)


def rpc_request(device, payload, generation=None, operation=7):
    """One settings RPC, including fragmented ATT/AACP; commit exactly once."""
    if operation not in (1, 2, 3, 7) or not 1 <= len(payload) <= 512:
        raise ValueError('Invalid settings RPC operation or payload length')
    current = struct.unpack_from('<I', device.get(2), 8)[0]
    if generation is not None and generation != current:
        raise SessionChanged('Pico session changed; reconnect before issuing another command')
    with getattr(device, 'transaction', nullcontext)():
        return _rpc_locked(device, payload, current, operation)


def _rpc_locked(device, payload, generation, operation):
    # Older companions do not take the host lock. Let their request and response pages finish.
    deadline = time.monotonic() + RPC_ADMISSION_SECONDS
    first_page = None
    page_changed = False
    while True:
        if struct.unpack_from('<I', device.get(2), 8)[0] != generation:
            raise SessionChanged('Pico session changed before request')
        initial = device.get(3)
        if struct.unpack_from('<I', initial, 8)[0] != generation:
            raise SessionChanged('Pico session changed before request')
        phase = initial[21]
        total, offset = struct.unpack_from('<HH', initial, 16)
        partial = phase == 3 and offset + initial[20] < total
        if phase not in (1, 2) and not partial:
            break
        if first_page is None:
            first_page = initial
        elif initial != first_page:
            page_changed = True
        if time.monotonic() >= deadline:
            # A crashed legacy reader can leave COMPLETE parked at an intermediate page forever.
            if partial and not page_changed:
                break
            raise RequestRejected(2, 'waiting for an earlier request before upload')
        time.sleep(.01)
    sequence = (struct.unpack_from('<I', initial, 12)[0] + 1) & 0xffffffff or 1

    def send(op, total=0, offset=0, payload=b''):
        if struct.unpack_from('<I', device.get(2), 8)[0] != generation:
            raise SessionChanged('Pico session changed during request')
        data = bytearray(64)
        data[:7] = bytes((3,)) + HEADER
        data[7] = op
        struct.pack_into('<IIHHB', data, 8, generation, sequence, total, offset, len(payload))
        data[22:22 + len(payload)] = payload
        device.set(data)

    def wait(phase, offset):
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline:
            if struct.unpack_from('<I', device.get(2), 8)[0] != generation:
                raise SessionChanged('Pico session changed during request')
            data = device.get(3)
            if data[7] == operation and struct.unpack_from('<II', data, 8) == (generation, sequence):
                if data[21] == 4:
                    if data[22] == 7:
                        raise Unsupported('Firmware does not support this request for this device')
                    raise RequestRejected(data[22], 'upload' if phase == 1 else 'response')
                if (data[21] == phase and struct.unpack_from('<H', data, 18)[0] == offset
                        and (phase != 1 or struct.unpack_from('<H', data, 16)[0] == len(payload))):
                    if data[20] > 42:
                        raise RuntimeError('Oversized HID page')
                    return data
            time.sleep(.005)
        raise TimeoutError('Pico diagnostic read timed out')

    for offset in range(0, len(payload), 42):
        fragment = payload[offset:offset + 42]
        send(operation, len(payload), offset, fragment)
        wait(1, offset + len(fragment))
    send(6)
    page = wait(3, 0)
    total = struct.unpack_from('<H', page, 16)[0]
    if not 0 <= total <= 4096:
        raise RuntimeError('Invalid diagnostic length')
    output = bytearray()
    while total:
        if struct.unpack_from('<H', page, 16)[0] != total or not page[20]:
            raise RuntimeError('Invalid diagnostic pagination')
        output.extend(page[22:22 + page[20]])
        if len(output) > total:
            raise RuntimeError('Diagnostic page exceeds declared length')
        if len(output) == total:
            break
        send(4, offset=len(output))
        page = wait(3, len(output))
    if struct.unpack_from('<I', device.get(2), 8)[0] != generation:
        raise SessionChanged('Pico session changed during read')
    return output
