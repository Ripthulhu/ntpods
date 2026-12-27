//! The Pro 3 9B47 MTIC layouts use big-endian metadata and little-endian payloads.
use ntpods_ipc::{BatteryHealth, BatteryHealthReport as Report};

pub(super) const VERSION: [u8; 16] = [0, 0, 0, 9, 0, 0, 0, 1, 0, 0, 0, 47, 0, 0, 0, 0];

fn be(bytes: &[u8], offset: usize) -> usize {
    u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

pub(super) fn announcement(offer: &[u8]) -> Option<usize> {
    if offer.len() != 30
        || &offer[..6] != b"MTIC\0\x0a"
        || matches!(&offer[6..8], [0, 0] | [255, 255])
        || offer[8..24] != VERSION
    {
        return None;
    }
    let parts = usize::from(u16::from_be_bytes([offer[28], offer[29]]));
    let size = be(offer, 24);
    ((1..=64).contains(&parts) && (44 + 40 * parts..=128 * 1024).contains(&size)).then_some(size)
}

fn row(meta: &[u8], data: &[u8], case: bool, result: &mut BatteryHealth) {
    if meta.len() != 25 {
        return;
    }
    let (model, event) = match be(meta, 0) {
        0x20158200 if be(meta, 4) == 5 && be(meta, 13) == 0x20158201 && be(meta, 17) == 4 => {
            (&meta[8..13], be(meta, 21))
        }
        0x20158201 if be(meta, 4) == 4 && be(meta, 12) == 0x20158200 && be(meta, 16) == 5 => {
            (&meta[20..25], be(meta, 8))
        }
        _ => return,
    };
    let short = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
    let word = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let valid = |v: u32| (v != u32::MAX).then_some(v);
    let capacity = |i| match short(i) {
        0 | u16::MAX => None,
        n => Some(u32::from(n)),
    };
    // These tags and embedded build checks are specific to the captured TMAP layouts.
    let (target, base) = match (case, model, event, data.len()) {
        (true, b"A3122", 0x80001, 962)
            if &data[0x15..0x21] == b"9B47\0\0\0\0\0\0\0\0" && word(0x25) == event as u32 =>
        {
            (&mut result.case, 0x49)
        }
        (false, b"A3064", 0x90000, 1015) | (false, b"A3064", 0x80000 | 0x80001, 213)
            if word(0x40) == 0x009102f0
                && word(0x4c) == event as u32
                && matches!(data[0x50], 1 | 2) =>
        {
            // Physical side is independent of which bud currently owns the link.
            let target = match data[0x35] {
                1 => &mut result.right,
                2 => &mut result.left,
                _ => return,
            };
            if data.len() == 213 {
                if let Some(value) = capacity(0x8d) {
                    target.get_or_insert_with(Report::default).capacity_deci_mah = Some(value);
                }
                return;
            }
            (target, 0x71)
        }
        _ => return,
    };
    let cycles = short(base + 0x14);
    let [max, avg, min] = [0x16, 0x18, 0x1a].map(|i| short(base + i) as i16);
    let charging = valid(word(base));
    let wireless = if case { valid(word(base + 8)) } else { None };
    let mut report = target.unwrap_or_default();
    report.cycles = (cycles != u16::MAX).then_some(cycles).or(report.cycles);
    report.capacity_deci_mah = capacity(base + 0x20)
        .map(|v| v * 10)
        .or(report.capacity_deci_mah);
    if charging.is_some() || wireless.is_some() {
        report.charging_seconds = charging;
        report.wireless_seconds = wireless;
    }
    if i16::MIN < min && min <= avg && avg <= max && max < i16::MAX {
        report.temperature_c = Some([min, avg, max]);
    }
    if report != Report::default() {
        *target = Some(report);
    }
}

// Hold all decoded fields privately until even the last descriptor has been validated.
pub(super) fn decode(offer: &[u8], bytes: &[u8], case: bool) -> Option<BatteryHealth> {
    let count = usize::from(u16::from_be_bytes(offer.get(28..30)?.try_into().ok()?));
    if bytes.len() != announcement(offer)?
        || be(bytes, 0) != 2
        || be(bytes, 4) != 44
        || be(bytes, 8) != bytes.len()
        || bytes[12..28] != VERSION
        || be(bytes, 36) != 44
        || be(bytes, 40) != count * 40
    {
        return None;
    }
    let end = 44 + count * 40;
    let mut used = vec![0..end];
    let mut section = |b: &[u8], pos| {
        let start = be(b, pos);
        let stop = start.checked_add(be(b, pos + 4))?;
        let data = bytes.get(start..stop)?;
        if start != stop {
            if used.iter().any(|r| start < r.end && stop > r.start) {
                return None;
            }
            used.push(start..stop);
        }
        Some(data)
    };
    section(bytes, 28)?;
    let mut result = BatteryHealth::default();
    for d in bytes[44..end].chunks_exact(40) {
        if be(d, 0) != 40 || &d[4..8] != b"MTIC" {
            return None;
        }
        let meta = section(d, 24)?;
        let payload = section(d, 32)?;
        if meta.is_empty() || payload.is_empty() {
            return None;
        }
        row(meta, payload, case, &mut result);
    }
    Some(result)
}
