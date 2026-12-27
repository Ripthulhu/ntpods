#!/usr/bin/env python3
"""Extract and annotate AirPods AAP packets from a hex/text export.

Accepts tshark `-e data` output, Wireshark plain-text exports and hex dumps.
Prints byte runs starting with the AAP header `04 00 04 00`, annotated with
their opcode. It does not reassemble fragmented packets.

    tshark -r cap.pklg -Y btl2cap -T fields -e frame.time_relative -e data \
      | python3 aap_extract.py

"""
import re
import sys

AAP_HEADER = bytes([0x04, 0x00, 0x04, 0x00])

# Names for the little-endian AAP opcode at offset 4.
OPCODES = {
    0x04: "battery",
    0x06: "ear-detection",
    0x09: "control-command",
    0x0F: "request-notifications",
    0x1A: "rename",
    0x4B: "conversational-awareness",
    0x4D: "set-features",
    0x58: "hi-res-audio",
    0x17: "rtbuddy",
}

# Control ID at offset 6, after the two-byte opcode.
CONTROL_IDS = {
    0x0D: "ANC (1=off 2=NC 3=transparency 4=adaptive)",
    0x26: "adaptive/personalized volume",
    0x28: "conversational awareness",
    0x2E: "adaptive-noise strength (0..100)",
    0x30: "HRM state",
    0x34: "allow-off",
}

BATT_COMPONENT = {0x01: "headphone", 0x02: "right", 0x04: "left", 0x08: "case"}
BATT_STATUS = {
    0x01: "charging", 0x02: "not-charging", 0x04: "disconnected",
    0x05: "optimized-charge-limit", 0x06: "optimized-battery-charging",
}

# Accept contiguous hex bytes or space/colon separators.
HEX_RUN = re.compile(r"(?:[0-9a-fA-F]{2}[\s:]*){4,}")


def to_bytes(token: str) -> bytes:
    h = re.sub(r"[^0-9a-fA-F]", "", token)
    if len(h) % 2:
        h = h[:-1]
    try:
        return bytes.fromhex(h)
    except ValueError:
        return b""


def annotate(b: bytes) -> str:
    if len(b) >= 6 and b[:4] == AAP_HEADER:
        op = int.from_bytes(b[4:6], "little")
        name = OPCODES.get(op, f"opcode 0x{op:02x} (UNKNOWN)")
        extra = ""
        if op == 0x09 and len(b) >= 8:
            cid = b[6]
            extra = f"  id=0x{cid:02x} {CONTROL_IDS.get(cid, 'UNKNOWN')}  value=0x{b[7]:02x}"
        elif op == 0x17 and len(b) >= 12 and len(b) == 12 + int.from_bytes(b[10:12], "little"):
            # Several sensors share each transport.
            transport = int.from_bytes(b[6:10], "little")
            extra = {0x00100000: " (SensorDataWX)", 0x00000800: " (RemoteHID)"}.get(transport, "")
        elif op == 0x04 and len(b) >= 7:
            # battery: count at b[6], then 5-byte records (id, ?, level, status, ?)
            count = b[6]
            parts = []
            base = 7
            for _ in range(count):
                if base + 3 >= len(b):
                    break
                comp = BATT_COMPONENT.get(b[base], f"0x{b[base]:02x}")
                level = b[base + 2]
                status = BATT_STATUS.get(b[base + 3], f"0x{b[base + 3]:02x}")
                parts.append(f"{comp}={level}%/{status}")
                base += 5
            extra = "  " + "  ".join(parts)
        elif op == 0x06 and len(b) >= 8:
            ear = {0x00: "in-ear", 0x01: "out-of-ear", 0x02: "in-case",
                   0x03: "disconnected", 0x04: "transitional"}
            extra = f"  primary={ear.get(b[6], hex(b[6]))} secondary={ear.get(b[7], hex(b[7]))}"
        return f"{name}{extra}"
    return "(non-AAP)"


def main() -> None:
    seen = 0
    for line in sys.stdin:
        for m in HEX_RUN.finditer(line):
            b = to_bytes(m.group())
            if len(b) >= 6 and b[:4] == AAP_HEADER:
                seen += 1
                hexs = " ".join(f"{x:02x}" for x in b)
                print(f"{annotate(b):<48}  {hexs}")
    if seen == 0:
        print("no AAP packets found — check the export format "
              "(need hex byte runs starting 04 00 04 00)", file=sys.stderr)


if __name__ == "__main__":
    main()
