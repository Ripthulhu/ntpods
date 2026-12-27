---
opcode: 0x001D
title: Device Information
description: Model, firmware and identity strings reported by the accessory on connection.
---

# Device information

On connection the accessory can report [opcode `0x001D`](opcodes.md).
After the six-byte AAP header and five-byte information prefix, the
[metadata parser](../windows/daemon/src/aap.rs) reads eleven NUL-terminated
UTF-8 strings from packet offset 11. It rejects missing terminators, invalid
UTF-8 and control characters. Keep names and serial numbers private.

| Index | Observed field |
| --- | --- |
| 0 | Name |
| 1 | Model number |
| 2 | Manufacturer, observed as `Apple Inc.` |
| 3 | Serial number |
| 4–5 | Version strings 1 and 2 |
| 6 | Possible hardware revision, observed as `1.0.0` |
| 7 | Possible updater version, observed as `com.apple.accessory.updater.app.71` |
| 8–9 | Additional serial numbers. Side mapping unverified in these observations. |
| 10 | Version field, sometimes decimal, for example `8454371` |

For firmware, the parser checks index 10 and then 4 for a recognized public
version. If neither matches, it tries the packed decimal form at index 10.
It leaves any bytes after the final terminator undecoded.

