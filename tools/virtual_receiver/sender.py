"""Generate or load single-AU AAC-ELD traffic without opening audio or Bluetooth devices."""

from pathlib import Path
import struct
import subprocess
import tempfile

import numpy as np


PROTOCOL = Path(__file__).resolve().parents[2] / "windows/daemon/src/playback/protocol.rs"
PCM_HEADER = b"NPF32001" + struct.pack("<IHH", 48000, 2, 480)
ELD_HEADER = b"NPELD001" + struct.pack("<HH", 480, 4) + bytes.fromhex("f8e65000")
SSRC = 0x11223344

# Use the one-AU, 48 kHz defaults from playback/settings.rs and playback/codec.rs.
HARNESS = r"""
fn main() -> io::Result<()> {
    use std::io::{Read, Write};
    let mut input = io::stdin().lock();
    let mut output = io::BufWriter::new(io::stdout().lock());
    let mut writer = Packetizer::new(0x11223344);
    let mut timestamp = 0u32;
    let mut len = [0; 2];
    while input.read(&mut len[..1])? != 0 {
        input.read_exact(&mut len[1..])?;
        let mut unit = vec![0; u16::from_le_bytes(len) as usize];
        input.read_exact(&mut unit)?;
        let packet = writer.packet(&[unit], timestamp, 1000)?;
        output.write_all(&packet)?;
        timestamp = timestamp.wrapping_add(FRAME_SAMPLES as u32);
    }
    output.flush()
}
"""


def _build_writer(folder: Path) -> Path:
    # The rest of protocol.rs depends on daemon codec negotiation and IPC.
    src = PROTOCOL.read_text(encoding="utf-8")
    bounds = src[src.index("pub const FRAME_SAMPLES:"):src.index("pub fn command(")]
    writer = src[src.index("pub struct Packetizer {"):src.index("#[cfg(test)]")]
    exe = folder / "writer.exe"
    subprocess.run(
        ["rustc", "--edition=2021", "-O", "-", "-o", exe], cwd=folder,
        input=("use std::io;\n" + bounds + writer + HARNESS).encode(),
        check=True, timeout=90,
    )
    return exe


def _pcm(seconds: int, signal="wide", prime=False, *, normal=False):
    rng = np.random.default_rng(42)
    if signal not in ("wide", "mono", "band"):
        raise ValueError("Unknown synthetic signal")
    yield PCM_HEADER
    if signal == "band":
        # A continuous 300–3400 Hz centered noise probe, not recorded speech.
        n = np.arange(-240, 241)
        edge = lambda f: (2*f/48000)*np.sinc(2*f*n/48000)
        kernel = (edge(3400)-edge(300))*np.hanning(len(n))
        tail = np.zeros(len(kernel)-1)
    for second in range(seconds):
        mid, side = rng.uniform(-0.15, 0.15, (2, 48000))
        if signal == "band":
            padded = np.concatenate((tail,mid))
            mid = np.convolve(padded,kernel,"valid")
            tail = padded[1-len(kernel):].copy()
        side *= 0.075 if signal == "wide" else 0
        stereo = np.column_stack((mid + side, mid - side)).astype("<f4")
        # Model the sender's priming interval within a fixed test duration.
        if prime and second == 0:
            stereo[:4800 if normal else 960] = 0
        yield stereo.tobytes()


def _packets(encoded: bytes, wire: bytes, seconds: int) -> list[bytes]:
    packets = []
    pos, offset = len(ELD_HEADER), 0
    while pos < len(encoded):
        if pos + 2 > len(encoded):
            raise ValueError("Incomplete AAC-ELD length")
        size, = struct.unpack_from("<H", encoded, pos)
        pos += 2
        if not 1 <= size <= 321 or pos + size > len(encoded):
            raise ValueError("Invalid AAC-ELD frame length")
        i = len(packets)
        packet = wire[offset:offset + 16 + size]
        header = struct.pack(">HHIIHH", 0x8060, i & 0xffff, i * 480, SSRC,
                             0xb000 | ((i + 1) & 0xfff), 0x1000 | size)
        if packet[:16] != header or packet[16:] != encoded[pos:pos + size]:
            raise ValueError(f"Unexpected RTP header or payload at packet {i}")
        packets.append(packet)
        pos += size
        offset += len(packet)
    if offset != len(wire):
        raise ValueError("Unexpected trailing RTP bytes")
    expected = seconds * 100 + 1
    if len(packets) != expected:
        raise ValueError(f"Expected {expected} frames including drain, got {len(packets)}")
    return packets


def read_packets(path: Path) -> list[bytes]:
    """Read length-prefixed 48 kHz stereo RTP, one continuous stream before any faults."""
    packets = []
    with path.open("rb") as stream:
        while prefix := stream.read(2):
            if len(prefix) != 2 or len(packets) >= 360_000:
                raise ValueError("Truncated length or more than one hour of packets")
            size = int.from_bytes(prefix, "little")
            if not 17 <= size <= 16 + 321:
                raise ValueError("Invalid single-AU RTP packet size")
            packet = stream.read(size)
            if len(packet) != size:
                raise ValueError("Truncated RTP packet")
            tag, seq, timestamp, ssrc, au, length = struct.unpack_from(">HHIIHH", packet)
            if not packets:
                # The hosts may start their counters independently, including
                # when the input intentionally omits an initial silent primer.
                origin = (seq, timestamp, ssrc, au & 0xFFF)
            first, pts, source, index = origin
            i = len(packets)
            expected = (0x8060, (first + i) & 0xFFFF, (pts + i*480) & 0xFFFFFFFF,
                        source, 0xB000 | ((index + i) & 0xFFF), 0x1000 | (size - 16))
            if (tag, seq, timestamp, ssrc, au, length) != expected:
                raise ValueError(f"Unexpected RTP or AAC-ELD header at packet {i}")
            packets.append(packet)
    if len(packets) < 2:
        raise ValueError("Expected at least two consecutive RTP packets")
    return packets


def generate(encoder: Path, folder: Path, seconds: int, signal="wide", *, prime=False, normal=False) -> tuple[bytes, list[bytes]]:
    """Return the NPELD001 stream and raw RTP packets, including one drain frame."""
    if type(seconds) is not int or seconds < 1:
        raise ValueError("Expected a positive whole number of seconds")
    return _encode(encoder, folder, seconds, _pcm(seconds, signal, prime, normal=normal))


def _encode(encoder: Path, folder: Path, seconds: int, chunks) -> tuple[bytes, list[bytes]]:
    with tempfile.TemporaryDirectory(dir=folder) as name:
        writer = _build_writer(Path(name).resolve())
        # Spool one second at a time so long runs need no full-size PCM array.
        with tempfile.TemporaryFile(dir=name) as pcm:
            pcm.writelines(chunks)
            pcm.seek(0)
            encoded = subprocess.run(
                [encoder.resolve(strict=True), "--pcm-f32", "--vbr", "--link-budget", "256"],
                stdin=pcm, stdout=subprocess.PIPE, check=True, timeout=180,
            ).stdout
        if not encoded.startswith(ELD_HEADER):
            raise ValueError("Unexpected AAC-ELD stream header or configuration")
        wire = subprocess.run(
            [writer], input=encoded[len(ELD_HEADER):], stdout=subprocess.PIPE,
            check=True, timeout=60,
        ).stdout
        return encoded, _packets(encoded, wire, seconds)
