"""Replay a synthetic AAC-ELD microphone uplink with relative host arrival times."""

import argparse
import hashlib
import json
from pathlib import Path
import struct
import subprocess

from .mic_fixture import ELD_HEADER, RATE


AU_US = 480 * 1_000_000 // RATE
# Bytes 8–21 are opaque to the host parsers.
SDU_HEADER = bytes.fromhex("0400040058000100") + bytes(14)
CASES = ("clean", "single", "loss", "hold", "gap", "duplicate", "malformed", "short", "corrupt")


def read_units(path: Path) -> list[bytes]:
    units = []
    with path.open("rb") as stream:
        if stream.read(len(ELD_HEADER)) != ELD_HEADER:
            raise ValueError("Expected 480-sample mono AAC-ELD with ASC F8 E6 30 00")
        while prefix := stream.read(2):
            size = int.from_bytes(prefix, "little")
            if len(prefix) != 2 or not 2 <= size <= 255:
                raise ValueError("Invalid microphone AU length")
            unit = stream.read(size)
            if len(unit) != size:
                raise ValueError("Truncated microphone AU")
            if len(units) >= 3_600_000_000 // AU_US:
                raise ValueError("Expected at most one hour of audio")
            units.append(unit)
    if not units:
        raise ValueError("Empty microphone fixture")
    return units


def packets(units: list[bytes], case: str):
    """Return each delivered SDU and arrival time. Device stamps are arbitrary AU indices."""
    width = 1 if case == "single" else 4
    count = (len(units) + width - 1) // width
    release = 0
    for i in range(count):
        start = i * width
        arrival = start * AU_US
        fault = case if i == count // 2 else None
        if fault == "loss":
            continue
        if fault == "hold":
            release = arrival + 85_000
        if case == "gap" and i >= count // 2:
            arrival += 2_000_000
        group = units[start:start + width]
        if fault in ("short", "corrupt"):
            group[-1] = b"\xff" if fault == "short" else b"\xff\xff"
        data = SDU_HEADER + b"".join(struct.pack("<IB", start + j, len(au)) + au
                                    for j, au in enumerate(group))
        if fault == "malformed":
            data = data[:-1]
        yield max(arrival, release), data
        if fault == "duplicate":
            yield arrival + 5_000, data


def run(source: Path, folder: Path, case="clean", decoder: Path | None = None):
    units = read_units(source)
    if case not in CASES or (case not in ("clean", "single") and len(units) <= 8):
        raise ValueError("Use a known case and at least three SDUs for fault trials")
    if decoder:
        decoder = decoder.resolve(strict=True)
    folder.mkdir(parents=True, exist_ok=False)
    frames = folder / "mic.frames"
    digest = hashlib.sha256()
    with frames.open("xb") as stream:
        for count, (arrival, data) in enumerate(packets(units, case), 1):
            record = struct.pack("<QH", arrival, len(data)) + data
            stream.write(record)
            digest.update(record)
    result = dict(case=case, source_aus=len(units), source_duration_us=len(units)*AU_US,
                  packets=count, last_arrival_us=arrival, frames_sha256=digest.hexdigest())
    if decoder:
        pcm = folder / "mic.s16"
        output = subprocess.run([decoder, frames, pcm],
                                stdout=subprocess.PIPE, check=True, timeout=180)
        stats = json.loads(output.stdout)
        if (not isinstance(stats, dict) or stats.get("packets") != count or
                not isinstance(stats.get("samples"), int) or stats["samples"] * 2 != pcm.stat().st_size):
            raise ValueError("Decoder packet or PCM count mismatch")
        result["decoder"] = stats
    with (folder / "summary.json").open("x") as stream:
        json.dump(result, stream, indent=2, allow_nan=False)
        stream.write("\n")
    return result


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--input", type=Path, required=True, help="Mono NPELD001 from mic_fixture")
    cli.add_argument("--out", type=Path, required=True, help="New directory for packets and summary")
    cli.add_argument("--case", choices=CASES, default="clean", help="Faults start at the middle packet")
    cli.add_argument("--decoder", type=Path, help="Also replay through mic_decode.exe")
    args = cli.parse_args()
    try:
        print(json.dumps(run(args.input, args.out, args.case, args.decoder), indent=2))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        cli.error(str(error))
