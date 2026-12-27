"""Transfer complete UARP frames through the selected Pico's typed USB RPC."""
from dataclasses import dataclass
import errno
import math
import struct
import threading
import time

from audio_diagnostics import HEADER, USB_PRODUCTS, USB_VENDOR, Hid, RequestRejected, Unsupported, rpc_request
from dongle_protocol import CAPABILITIES, FEATURES, RPC_MAXIMUM_PAYLOAD_LENGTH


FEATURE = FEATURES['airpods_update_transport']
CAPABILITY = CAPABILITIES['airpods_update_transport']
VERSION = 1
SEND_PAGE = RPC_MAXIMUM_PAYLOAD_LENGTH - 14
READ_PAGE = RPC_MAXIMUM_PAYLOAD_LENGTH


class ConnectionChanged(RuntimeError):
    pass


@dataclass(frozen=True)
class Target:
    serial: str
    peer: bytes
    generation: int
    connection_id: int


@dataclass(frozen=True)
class TransportStatus:
    submitted_tx: int
    staged_tx: int
    staged_bytes: int
    rx_head: int
    rx_length: int
    rx_count: int


def _serial(device):
    serial = getattr(device, 'serial', None)
    if serial is None:
        # Linux hidraw exposes the same USB iSerial used by Hid(serial) discovery.
        unique = bytearray(256)
        device.ioctl(device.handle, 0x81004808, unique, True)
        serial = unique.split(b'\0', 1)[0].decode('utf-8')
    if not serial or not serial.strip():
        raise RuntimeError('The Pico must report a USB serial number for an AirPods update')
    return serial


def _report(device):
    data = device.get(2)
    if len(data) != 64 or data[:7] != b'\x02' + HEADER:
        raise RuntimeError('Malformed Pico status')
    if not struct.unpack_from('<H', data, 42)[0] & CAPABILITY:
        raise Unsupported('This Pico firmware does not advertise AirPods updates')
    return bytes(data[12:18]), struct.unpack_from('<I', data, 8)[0], bool(data[7] & 2)


def _connection_id(device, generation):
    receipt = rpc_request(device, bytes((FEATURE, 0)), generation)
    if len(receipt) != 5 or receipt[0] != VERSION or not any(receipt[1:]):
        raise RuntimeError('Malformed AirPods connection identifier')
    return struct.unpack_from('<I', receipt, 1)[0]


def identify(device):
    peer, generation, ready = _report(device)
    if not ready or not generation or peer in (bytes(6), b'\xff' * 6):
        raise RuntimeError('Select the AirPods and wait for their settings connection')
    return Target(_serial(device), peer, generation, _connection_id(device, generation))


def _deadline(seconds):
    if not math.isfinite(seconds) or seconds < 0:
        raise ValueError('Timeout must be finite and nonnegative')
    return time.monotonic() + seconds


def _open_cdc(serial_number):
    try:
        import serial
        from serial.tools import list_ports
    except ImportError as error:
        raise RuntimeError('AirPods installation requires pyserial. Install it with python -m pip install pyserial') from error
    ports = [p.device for p in list_ports.comports() if p.vid == USB_VENDOR and
             p.pid in USB_PRODUCTS and p.serial_number == serial_number]
    if len(ports) != 1:
        raise RuntimeError('Expected exactly one Pico serial port matching the selected USB dongle')
    return serial.Serial(ports[0], baudrate=115200, timeout=.2, write_timeout=1, exclusive=True)


def _cdc_exchange(port, data, first):
    magic = b'APU1'
    if not 1 <= len(data) <= RPC_MAXIMUM_PAYLOAD_LENGTH:
        raise ValueError('AirPods update CDC request exceeds the protocol limit')
    end = _deadline(2)
    frame = magic + struct.pack('<H', len(data)) + data
    if port.write(frame) != len(frame):
        raise OSError('Incomplete AirPods update CDC write')

    def read_exact(size):
        buf = bytearray()
        while len(buf) < size:
            if time.monotonic() >= end:
                raise TimeoutError('Timed out waiting for an AirPods update CDC reply')
            buf.extend(port.read(size - len(buf)))
        return bytes(buf)

    prefix = read_exact(len(magic))
    if first:
        # A USB transfer of old console text can complete after the HID arm.
        # Discard only a bounded printable prefix before the first STATUS.
        for _ in range(512):
            if prefix == magic:
                break
            if prefix[0] not in (9, 10, 13) and not 32 <= prefix[0] <= 126:
                break
            prefix = prefix[1:] + read_exact(1)
    if prefix != magic:
        raise RuntimeError('Invalid AirPods update CDC reply header')
    size, error = struct.unpack('<HB', read_exact(3))
    if size > RPC_MAXIMUM_PAYLOAD_LENGTH or (error and size):
        raise RuntimeError('Invalid AirPods update CDC reply length')
    if error == 7:
        raise Unsupported('This Pico does not support the requested update operation')
    if error:
        raise RequestRejected(error, 'update CDC reply')
    return read_exact(size)


class UpdateTransport:
    """Owns one token on one physical AirPods connection. Writes are never replayed."""
    def __init__(self, device, target, *, bulk=False):
        self.device = device
        self.target = target
        self.token = None
        self.finished = False
        self.submitted_tx = 0
        self.next_rx = 1
        self.tx_max = self.rx_max = self.rx_depth = 0
        self._sending = 0
        self._bulk = bulk
        self._cdc = None
        self._first_reply = True
        self._io_lock = threading.Lock()

    def _rpc(self, action, body=b''):
        data = bytes((FEATURE, action))
        if action != 1:
            data += struct.pack('<I', self.token)
        data += body
        if self._bulk and action in (2, 3, 4, 5):
            # The firmware fences this token with the peer, USB generation and
            # AACP session on each CDC request. Only one reply may be pending.
            if self.finished or self._cdc is None or not self._io_lock.acquire(blocking=False):
                raise RuntimeError('AirPods update CDC channel is unavailable or busy')
            try:
                result = _cdc_exchange(self._cdc, data, self._first_reply)
                self._first_reply = False
                return result
            finally:
                self._io_lock.release()
        # HID retains ownership of OPEN, ARM and CLOSE under the shared arbiter.
        peer, generation, ready = _report(self.device)
        if (not ready or generation != self.target.generation or peer != self.target.peer):
            raise ConnectionChanged('The selected AirPods connection changed')
        return bytes(rpc_request(self.device, data, generation))

    def open(self):
        if self.token is not None or self.finished:
            raise RuntimeError('The AirPods update transport has already been opened')
        if _serial(self.device) != self.target.serial:
            raise RuntimeError('The Pico or selected AirPods connection changed')
        # A long package download can span a disconnect or a Pico reboot.
        peer, generation, ready = _report(self.device)
        if (not ready or peer != self.target.peer or generation != self.target.generation or
                _connection_id(self.device, generation) != self.target.connection_id):
            raise ConnectionChanged('The selected AirPods connection changed before opening the update')
        try:
            result = self._rpc(1, bytes((VERSION,)) + self.target.peer +
                               struct.pack('<I', self.target.generation))
            if len(result) != 10 or result[0] != VERSION:
                raise RuntimeError('Malformed AirPods update OPEN receipt')
            token, tx, rx, depth = struct.unpack_from('<IHHB', result, 1)
            self.token = token or None  # Release a granted lease even if its limits are invalid.
            if not token or min(tx, rx) < 14 or not depth:
                raise RuntimeError('Invalid AirPods update transport limits')
            self.tx_max, self.rx_max, self.rx_depth = tx, rx, depth
            if self._bulk:
                self._cdc = _open_cdc(self.target.serial)
                self._cdc.reset_input_buffer()
                self._empty(7)
                self._cdc.reset_input_buffer()  # No binary request has been sent yet.
                self.status()  # First binary exchange is a read on this lease.
            return self
        except BaseException:
            try:
                self.close()
            except Exception:
                pass  # Keep the original open error; dropping DTR cancels the lease.
            raise

    def _active(self):
        if self.finished or self.token is None:
            raise RuntimeError('No active AirPods update transport')

    def route_hints(self):
        """Optional same-session route IDs. Every peer still needs fresh identification."""
        self._active()
        try:
            data = self._rpc(8)
        except Unsupported:
            return ()
        except RequestRejected as error:
            if error.code == 1:  # Older firmware rejects unknown actions as malformed.
                return ()
            raise
        if len(data) != 5 or data[0] != VERSION:
            raise RuntimeError('Malformed AirPods route hints')
        routes = tuple(route for route in struct.unpack_from('<HH', data, 1) if route)
        if 0xffff in routes or len(set(routes)) != len(routes):
            raise RuntimeError('Invalid AirPods route hints')
        return routes

    def status(self):
        self._active()
        try:
            data = self._rpc(2)
            if len(data) != 18 or data[0] != VERSION:
                raise RuntimeError('Malformed AirPods update STATUS receipt')
            s = TransportStatus(*struct.unpack_from('<IIHIHB', data, 1))
            expected_tx = (self.submitted_tx, self._sending or self.submitted_tx)
            if (s.submitted_tx not in expected_tx or
                s.staged_tx and (s.staged_tx != self._sending or s.staged_tx != s.submitted_tx + 1) or
                bool(s.staged_bytes) != bool(s.staged_tx) or s.staged_bytes > self.tx_max or
                s.rx_count > self.rx_depth or s.rx_length > self.rx_max or
                bool(s.rx_count) != bool(s.rx_length) or
                s.rx_head != (self.next_rx if s.rx_count else 0)):
                raise RuntimeError('Out-of-order AirPods update transport status')
            return s
        except BaseException:
            self.finished = True
            raise

    def _empty(self, action, body=b''):
        if self._rpc(action, body):
            raise RuntimeError('Unexpected AirPods update command response')

    def send(self, frame):
        self._active()
        if not isinstance(frame, (bytes, bytearray, memoryview)) or not 1 <= memoryview(frame).nbytes <= self.tx_max:
            raise ValueError('UARP frame exceeds the negotiated transport bounds')
        frame = bytes(frame)
        seq = self.submitted_tx + 1
        if seq > 0xffffffff:
            raise RuntimeError('AirPods update transmit sequence exhausted')
        self._sending = seq
        try:
            for offset in range(0, len(frame), SEND_PAGE):
                header = struct.pack('<IHH', seq, len(frame), offset)
                self._empty(3, header + frame[offset:offset + SEND_PAGE])
            end = _deadline(5)
            while self.status().submitted_tx != seq:
                if time.monotonic() >= end:
                    raise TimeoutError('Pico did not confirm sending the UARP frame')
                time.sleep(.02)
            self.submitted_tx = seq
        except BaseException:
            self.finished = True
            raise
        finally:
            self._sending = 0

    def receive(self, timeout_s):
        self._active()
        end = _deadline(timeout_s)
        try:
            while True:
                s = self.status()  # Also renews the firmware's five-second token.
                if s.rx_count:
                    break
                left = end - time.monotonic()
                if left <= 0:
                    return None
                time.sleep(min(.05, left))
            frame = bytearray()
            while len(frame) < s.rx_length:
                page = self._rpc(4, struct.pack('<IH', s.rx_head, len(frame)))
                if not 1 <= len(page) <= min(READ_PAGE, s.rx_length - len(frame)):
                    raise RuntimeError('Invalid AirPods update receive page')
                frame.extend(page)
            self._empty(5, struct.pack('<I', s.rx_head))
            self.next_rx += 1
            return bytes(frame)
        except BaseException:
            self.finished = True
            raise

    def close(self):
        interrupted = self.finished
        self.finished = True
        try:
            if self.token is not None:
                self._empty(6)
        except ConnectionChanged:
            pass  # The old lease was invalidated before CLOSE could be written.
        except RequestRejected as error:
            # A retired token repeats its terminal fault even for CLOSE. Keep
            # any pending Apply readback after an interrupted transfer.
            if error.code not in (3, 4) and not (interrupted and error.code in (2, 5, 6)):
                raise
        except RuntimeError:
            # The common RPC can detect generation loss between USB fragments.
            peer, generation, ready = _report(self.device)
            if ready and generation == self.target.generation and peer == self.target.peer:
                raise
        except OSError as error:
            if error.errno not in (errno.ENODEV, errno.ENXIO) and getattr(error, 'winerror', 0) not in (433, 1167):
                raise
        finally:
            self.token = None
            if self._cdc is not None:
                port, self._cdc = self._cdc, None
                port.close()


def wait_reconnect(target, timeout_s=120):
    """Return a caller-owned HID and prove a new AACP session on the same pair."""
    end = _deadline(timeout_s)
    device = None
    last_probed_generation = None
    try:
        while time.monotonic() < end:
            if device is None:
                try:
                    device = Hid(target.serial)
                except (RuntimeError, OSError):
                    time.sleep(.1)
                    continue
                if _serial(device) != target.serial:
                    raise RuntimeError('The reconnected Pico has a different USB serial')
            try:
                peer, generation, ready = _report(device)
                if any(peer) and peer != target.peer:
                    raise RuntimeError('A different AirPods pair was selected during reconnect')
                if not ready:
                    last_probed_generation = None
                if ready and peer == target.peer and generation and generation != last_probed_generation:
                    try:
                        epoch = _connection_id(device, generation)
                    except RequestRejected as error:
                        if error.code not in (2, 3, 4):
                            raise
                    except RuntimeError:
                        if _report(device) == (peer, generation, ready):
                            raise
                    else:
                        last_probed_generation = generation
                        if epoch != target.connection_id:
                            result = device, Target(target.serial, peer, generation, epoch)
                            device = None
                            return result
            except OSError:
                device.close()
                device = None
                last_probed_generation = None
            time.sleep(.1)
        raise TimeoutError('A fresh connection to the same AirPods was not witnessed')
    finally:
        if device is not None:
            device.close()
