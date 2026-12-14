//! Opt-in receiver reports. The same allowlist handles saved assets and live reads.
use crate::dongle_rpc::STALE_REPLY;
use ntpods_ipc::{DongleReport, DongleReportRow};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub const MOTION_FEATURE: u8 = 30;
const REPORT_FEATURE: u8 = 31;
const MAX_SIZE: usize = 128 * 1024;
const MAX_EXPORT: usize = 4 * 1024 * 1024;
const VERSION: [u8; 16] = [0, 0, 0, 9, 0, 0, 0, 1, 0, 0, 0, 47, 0, 0, 0, 0];
const INVALID: &str = "Invalid AirPods report.";

#[derive(Deserialize)]
struct Layout {
    model: String,
    event: String,
    size: usize,
    fields: BTreeMap<String, (usize, usize, bool)>,
}
static LAYOUTS: LazyLock<Vec<Layout>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("airpods-9b47.json")).expect("packaged 9B47 layouts")
});

fn be(b: &[u8], i: usize) -> usize {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap()) as usize
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    File,
    Bud,
    Case,
}

fn decode_row(meta: &[u8], data: &[u8], source: Source) -> Option<DongleReportRow> {
    if meta.len() != 25 {
        return None;
    }
    let (model, event) = match be(meta, 0) {
        0x20158200 if be(meta, 4) == 5 && be(meta, 13) == 0x20158201 && be(meta, 17) == 4 => {
            (&meta[8..13], be(meta, 21) as u32)
        }
        0x20158201 if be(meta, 4) == 4 && be(meta, 12) == 0x20158200 && be(meta, 16) == 5 => {
            (&meta[20..25], be(meta, 8) as u32)
        }
        _ => return None,
    };
    if source != Source::File && (source == Source::Case) != (model == b"A3122") {
        return None;
    }
    let layout = LAYOUTS.iter().find(|r| {
        r.model.as_bytes() == model
            && r.size == data.len()
            && u32::from_str_radix(&r.event, 16) == Ok(event)
    })?;
    let word = |i| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let mut fields = BTreeMap::new();
    if model == b"A3122" {
        if data[0x15..0x21] != *b"9B47\0\0\0\0\0\0\0\0" || word(0x25) != event {
            return None;
        }
    } else {
        if word(0x40) != 0x009102f0
            || word(0x4c) != event
            || !matches!(data[0x35], 1 | 2)
            || !matches!(data[0x50], 1 | 2)
        {
            return None;
        }
        fields.insert("bud_side".into(), i64::from(data[0x35]));
        fields.insert("role".into(), i64::from(data[0x50]));
    }
    for (name, &(i, width, signed)) in &layout.fields {
        // The same locations carry other data in alternate collection modes.
        if name.contains("_histogram_") {
            continue;
        }
        let v = match (width, signed) {
            (1, false) => i64::from(data[i]),
            (2, false) => i64::from(u16::from_le_bytes([data[i], data[i + 1]])),
            (2, true) => i64::from(i16::from_le_bytes([data[i], data[i + 1]])),
            (4, false) => i64::from(word(i)),
            (4, true) => i64::from(word(i) as i32),
            _ => return None,
        };
        fields.insert(name.clone(), v);
    }
    if event == 0x00110001 {
        let timing = data[0x51] == 2 && data[0x52] == 3;
        for start in [0x55, 0x5f, 0x69, 0x73] {
            for j in 0..5 {
                let i = start + j * 2;
                let k = if start == 0x73 && timing {
                    format!("overwait_{j}")
                } else {
                    format!("raw_{start:x}_{j}")
                };
                fields.insert(k, i64::from(u16::from_le_bytes([data[i], data[i + 1]])));
            }
        }
    }
    if model == b"A3122" {
        for side in ["", "l_", "r_"] {
            let start = format!("{side}start_soc");
            let end = format!("{side}end_soc");
            if (!side.is_empty() && fields[&format!("{side}valid")] != 1)
                || fields[&start] > 100
                || fields[&end] > 100
            {
                fields.remove(&start);
                fields.remove(&end);
            }
        }
    }
    Some(DongleReportRow { event, fields })
}

fn announcement(offer: &[u8]) -> Result<(usize, usize), &'static str> {
    if offer.len() != 30
        || &offer[..6] != b"MTIC\0\x0a"
        || matches!(&offer[6..8], [0, 0] | [255, 255])
    {
        return Err(INVALID);
    }
    let size = be(offer, 24);
    let count = u16::from_be_bytes([offer[28], offer[29]]) as usize;
    if !(1..=64).contains(&count) || !(44 + 40 * count..=MAX_SIZE).contains(&size) {
        return Err(INVALID);
    }
    Ok((size, count))
}

fn decode_asset(
    bytes: &[u8],
    offer: Option<&[u8]>,
    source: Source,
) -> Result<DongleReport, &'static str> {
    if !(84..=MAX_SIZE).contains(&bytes.len())
        || be(bytes, 0) != 2
        || be(bytes, 4) != 44
        || be(bytes, 8) != bytes.len()
        || be(bytes, 36) != 44
        || be(bytes, 40) % 40 != 0
    {
        return Err(INVALID);
    }
    let count = be(bytes, 40) / 40;
    let end = 44 + 40 * count;
    if !(1..=64).contains(&count) || end > bytes.len() {
        return Err(INVALID);
    }
    if let Some(offer) = offer {
        if announcement(offer)? != (bytes.len(), count) || offer[8..24] != bytes[12..28] {
            return Err(INVALID);
        }
    }
    let mut used = vec![0..end];
    let mut section = |b: &[u8], i| {
        let start = be(b, i);
        let stop = start.checked_add(be(b, i + 4))?;
        let data = bytes.get(start..stop)?;
        if start != stop {
            if used.iter().any(|r| start < r.end && stop > r.start) {
                return None;
            }
            used.push(start..stop);
        }
        Some(data)
    };
    section(bytes, 28).ok_or(INVALID)?;
    let mut report = DongleReport::default();
    for d in bytes[44..end].chunks_exact(40) {
        if be(d, 0) != 40 || &d[4..8] != b"MTIC" {
            return Err(INVALID);
        }
        let meta = section(d, 24).ok_or(INVALID)?;
        let payload = section(d, 32).ok_or(INVALID)?;
        if meta.is_empty() || payload.is_empty() {
            return Err(INVALID);
        }
        let known = bytes[12..28] == VERSION;
        if let Some(row) = known.then(|| decode_row(meta, payload, source)).flatten() {
            report.rows.push(row);
        } else {
            report.skipped += 1;
        }
    }
    Ok(report)
}

// The export's generated summaries are untrusted. Reconstruct the actual byte ranges.
fn binary(field: &serde_json::Value, size: usize) -> Result<Vec<u8>, &'static str> {
    use windows_sys::Win32::Security::Cryptography::{
        CryptStringToBinaryA, CRYPT_STRING_BASE64, CRYPT_STRING_STRICT,
    };
    let text = field.as_str().ok_or(INVALID)?;
    if size > MAX_SIZE || text.len() != size.div_ceil(3) * 4 || text.contains('\0') {
        return Err(INVALID);
    }
    let mut data = vec![0; size];
    if size == 0 {
        return Ok(data);
    }
    let mut len = size as u32;
    // Both lengths are bounded before supplying the exact input and output buffers.
    let ok = unsafe {
        CryptStringToBinaryA(
            text.as_ptr(),
            text.len() as u32,
            CRYPT_STRING_BASE64 | CRYPT_STRING_STRICT,
            data.as_mut_ptr(),
            &mut len,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || len as usize != size {
        return Err(INVALID);
    }
    Ok(data)
}

fn decode_export(bytes: &[u8]) -> Result<DongleReport, &'static str> {
    let doc: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let assets = doc["assets"].as_array().ok_or(INVALID)?;
    if doc["format"] != "librepods-mtic-diagnostics"
        || !matches!(doc["version"].as_u64(), Some(1 | 2))
        || doc["rawEncoding"] != "base64"
        || assets.len() > 16
    {
        return Err(INVALID);
    }
    let mut result = DongleReport::default();
    for asset in assets {
        let offer = binary(&asset["announcement"], 30)?;
        let (size, count) = announcement(&offer)?;
        if asset
            .get("assetVersion")
            .is_some_and(|version| version != &serde_json::json!([9, 1, 47, 0]))
        {
            result.skipped += count;
            continue;
        }
        let firmware = &asset["activeFirmware"];
        let source = match asset["peerModel"].as_str() {
            Some("A3063" | "A3064") if firmware == "9B47" => Source::Bud,
            Some("A3122") if firmware.is_null() || firmware == "9B47" => Source::Case,
            _ => {
                result.skipped += count;
                continue;
            }
        };
        let rows = asset["rows"].as_array().ok_or(INVALID)?;
        if rows.len() != count
            || asset["globalMetadataOmitted"] == true
            || rows
                .iter()
                .any(|r| r["omissions"].as_array().is_some_and(|o| !o.is_empty()))
        {
            result.skipped += count;
            continue;
        }
        let mut data = vec![0; size];
        let head = binary(&asset["header"], 44)?;
        data[..44].copy_from_slice(&head);
        let mut copy =
            |d: &[u8], i: usize, field: &serde_json::Value| -> Result<(), &'static str> {
                let start = be(d, i);
                let len = be(d, i + 4);
                if len == 0 && field.is_null() {
                    return Ok(());
                }
                let dst = data
                    .get_mut(start..)
                    .and_then(|b| b.get_mut(..len))
                    .ok_or(INVALID)?;
                if len > 0 && start < 44 + count * 40 {
                    return Err(INVALID);
                }
                dst.copy_from_slice(&binary(field, len)?);
                Ok(())
            };
        copy(&head, 28, &asset["globalMetadata"])?;
        let mut descriptors = Vec::with_capacity(count * 40);
        for (index, row) in rows.iter().enumerate() {
            if row["index"] != index {
                return Err(INVALID);
            }
            let d = binary(&row["descriptor"], 40)?;
            copy(&d, 24, &row["metadata"])?;
            copy(&d, 32, &row["payload"])?;
            descriptors.extend_from_slice(&d);
        }
        data[44..44 + descriptors.len()].copy_from_slice(&descriptors);
        let report = decode_asset(&data, Some(&offer), source)?;
        result.skipped += report.skipped;
        result.rows.extend(report.rows);
    }
    Ok(result)
}

pub fn decode_stdin() -> Result<(), &'static str> {
    let mut data = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_EXPORT as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| INVALID)?;
    if data.len() > MAX_EXPORT {
        return Err(INVALID);
    }
    let report = if data.first() == Some(&0) {
        decode_asset(&data, None, Source::File)?
    } else {
        decode_export(&data)?
    };
    serde_json::to_writer(std::io::stdout().lock(), &report).map_err(|_| INVALID)
}

// Open only on explicit request. The Pico owns UARP. No uploader or global update mode is needed.
pub fn collect(
    peer: [u8; 6],
    generation: u32,
    mut exchange: impl FnMut(&[u8]) -> Result<Vec<u8>, String>,
) -> Result<DongleReport, String> {
    if generation == 0 || peer == [0; 6] || peer == [255; 6] {
        return Err(INVALID.into());
    }
    let mut open = vec![REPORT_FEATURE, 1, 1];
    open.extend(peer);
    open.extend(generation.to_le_bytes());
    let receipt = exchange(&open)?;
    if receipt.len() != 5 || receipt[0] != 1 || receipt[1..] == [0; 4] {
        return Err(INVALID.into());
    }
    let req = |op| {
        [
            REPORT_FEATURE,
            op,
            receipt[1],
            receipt[2],
            receipt[3],
            receipt[4],
        ]
    };
    let outcome = (|| -> Result<DongleReport, String> {
        let offer_end = Instant::now() + Duration::from_secs(5);
        let poll = |reply: &[u8]| reply.len() == 55 && reply[0] == 1 && reply[3] == 0;
        let status = loop {
            let state = exchange(&req(2))?;
            if !poll(&state) || state[1] > 1 {
                return Err(INVALID.into());
            }
            if state[1] == 1 {
                break state;
            }
            if Instant::now() >= offer_end {
                return Ok(DongleReport::default());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let offer = &status[25..];
        let (size, count) = announcement(offer)?;
        if !matches!(status[2], 5 | 6)
            || !matches!(&status[4..9], b"A3063" | b"A3064")
            || status[9..25] != VERSION
            || offer[8..24] != VERSION
        {
            return Ok(DongleReport {
                skipped: count,
                ..Default::default()
            });
        }
        let mut bytes = Vec::with_capacity(size);
        while bytes.len() < size {
            let mut read = req(3).to_vec();
            read.extend((bytes.len() as u32).to_le_bytes());
            let chunk = exchange(&read)?;
            if chunk.is_empty() {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            if !(5..=452).contains(&chunk.len())
                || chunk[..4] != read[6..]
                || chunk.len() - 4 > size - bytes.len()
            {
                return Err(INVALID.into());
            }
            bytes.extend_from_slice(&chunk[4..]);
        }
        let mut report = decode_asset(&bytes, Some(offer), Source::Bud)?;
        // Completion can consume the report. Leave unknown or mixed assets on the buds.
        if report.skipped != 0 || report.rows.is_empty() {
            return Ok(report);
        }
        // A lost completion reply can mean the buds already consumed the asset.
        // Never repeat Finish. Keep validated rows only while the same scope holds.
        report.completion_unconfirmed = true;
        let mut op = 4;
        let confirmation_end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < confirmation_end {
            match exchange(&req(op)) {
                Err(e) if e == STALE_REPLY => return Err(e),
                Err(_) => break,
                Ok(reply) if op == 4 && reply.is_empty() => op = 2,
                Ok(reply) if op == 2 && poll(&reply) => {
                    if reply[2..] != status[2..] {
                        return Err(INVALID.into());
                    }
                    match reply[1] {
                        2 => {
                            report.completion_unconfirmed = false;
                            break;
                        }
                        1 => std::thread::sleep(Duration::from_millis(50)),
                        // This token was already ready. A waiting state belongs to another lease.
                        _ => return Err(INVALID.into()),
                    }
                }
                // A contradictory response is different from a lost acknowledgement.
                _ => return Err(INVALID.into()),
            }
        }
        Ok(report)
    })();
    if let Err(e) = exchange(&req(5)) {
        if e == STALE_REPLY {
            return Err(e);
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    fn asset(layout: &Layout) -> Vec<u8> {
        let size = 109 + layout.size;
        let mut b = vec![0; size];
        for (i, n) in [
            (0, 2),
            (4, 44),
            (8, size),
            (36, 44),
            (40, 40),
            (44, 40),
            (68, 84),
            (72, 25),
            (76, 109),
            (80, layout.size),
        ] {
            b[i..i + 4].copy_from_slice(&(n as u32).to_be_bytes());
        }
        b[12..28].copy_from_slice(&VERSION);
        b[48..52].copy_from_slice(b"MTIC");
        b[84..92].copy_from_slice(b"\x20\x15\x82\0\0\0\0\x05");
        b[92..97].copy_from_slice(layout.model.as_bytes());
        b[97..105].copy_from_slice(b"\x20\x15\x82\x01\0\0\0\x04");
        let event = u32::from_str_radix(&layout.event, 16).unwrap();
        b[105..109].copy_from_slice(&event.to_be_bytes());
        let p = &mut b[109..];
        if layout.model == "A3122" {
            p[0x15..0x19].copy_from_slice(b"9B47");
            p[0x25..0x29].copy_from_slice(&event.to_le_bytes());
        } else {
            p[0x35] = 1;
            p[0x50] = 2;
            p[0x40..0x44].copy_from_slice(&0x009102f0u32.to_le_bytes());
            p[0x4c..0x50].copy_from_slice(&event.to_le_bytes());
        }
        b
    }
    fn audio() -> Vec<u8> {
        let mut b = asset(LAYOUTS.iter().find(|row| row.event == "00110001").unwrap());
        b[109 + 0x51..109 + 0x53].copy_from_slice(&[2, 3]);
        b[109 + 0x73..109 + 0x79].copy_from_slice(&[4, 0, 4, 0, 1, 0]);
        b
    }
    #[test]
    fn exact_schema_only_and_no_arbitrary_metadata() {
        assert_eq!(LAYOUTS.len(), 10);
        for layout in LAYOUTS.iter() {
            let mut b = asset(layout);
            let report = decode_asset(&b, None, Source::File).unwrap();
            assert!(report.rows.len() == 1 && report.skipped == 0);
            b[109 + if layout.model == "A3122" { 0x15 } else { 0x40 }] ^= 1;
            assert_eq!(decode_asset(&b, None, Source::File).unwrap().skipped, 1);
        }
        let mut b = audio();
        b[109..109 + 14].copy_from_slice(b"private-string");
        let result = decode_asset(&b, None, Source::File).unwrap();
        let fields = &result.rows[0].fields;
        assert_eq!(
            (
                fields["overwait_0"],
                fields["overwait_1"],
                fields["overwait_2"],
                fields["overwait_4"]
            ),
            (4, 4, 1, 0)
        );
        assert!(fields.contains_key("raw_55_0"));
        assert!(!serde_json::to_string(&result).unwrap().contains("private"));
        b[109 + 0x52] = 4;
        let raw = decode_asset(&b, None, Source::File).unwrap();
        assert_eq!(raw.rows[0].fields["raw_73_0"], 4);
        assert!(!raw.rows[0].fields.contains_key("overwait_0"));
        b[109 + 0x4c] ^= 1;
        assert_eq!(decode_asset(&b, None, Source::File).unwrap().skipped, 1);
    }
    #[test]
    fn saved_exports_use_the_raw_sections_and_ignore_display_hints() {
        // Fabricated case record. A right-side reading with no valid flag must stay unavailable.
        let mut file = serde_json::json!({
            "format": "librepods-mtic-diagnostics", "version": 1, "rawEncoding": "base64",
            "assets": [{
                "peerModel": "A3122", "activeFirmware": null,
                "announcement":"TVRJQwAKAAEAAAAJAAAAAQAAAC8AAAAAAAAAqgAB",
                "header":"AAAAAgAAACwAAACqAAAACQAAAAEAAAAvAAAAAAAAAFQAAAAAAAAALAAAACg=",
                "rows": [{
                    "index":0, "nativeEvent":0x00110001, "model":"A3064",
                    "descriptor":"AAAAKE1USUMAAAAAAAAAAAAAAAAAAAAAAAAAVAAAABkAAABtAAAAPQ==",
                    "metadata":"IBWCAAAAAAVBMzEyMiAVggEAAAAEAA8AAQ==",
                    "payload":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAOUI0NwAAAAAAAAAAAAAAAAEADwADFVsAAAADAAAAAQROAAAAAwMAAA=="
                }]
            }]
        });
        for version in [1, 2] {
            file["version"] = version.into();
            let report = decode_export(file.to_string().as_bytes()).unwrap();
            let row = &report.rows[0];
            assert_eq!(row.event, 0x000f0001);
            assert_eq!(row.fields["l_end_soc"], 78);
            assert!(!row.fields.contains_key("r_end_soc"));
        }
        file["assets"][0]["assetVersion"] = serde_json::json!([9, 0, 348, 0]);
        assert_eq!(
            decode_export(file.to_string().as_bytes()).unwrap().skipped,
            1
        );
        file["assets"][0]["assetVersion"] = serde_json::json!([9, 1, 47, 0]);
        file["assets"][0]["activeFirmware"] = "9A1".into();
        assert_eq!(
            decode_export(file.to_string().as_bytes()).unwrap().skipped,
            1
        );
        file["assets"][0]["activeFirmware"] = "9B47".into();
        file["assets"][0]["peerModel"] = "A3063".into();
        assert_eq!(
            decode_export(file.to_string().as_bytes()).unwrap().skipped,
            1
        );
        file["assets"][0]["peerModel"] = "A3122".into();
        file["assets"][0]["rows"][0]["payload"] = "broken".into();
        assert!(decode_export(file.to_string().as_bytes()).is_err());
    }

    #[test]
    fn invalid_bud_identity_or_incomplete_charge_tuple_does_not_escape() {
        for offset in [0x35, 0x50] {
            for value in [0, 3] {
                let mut b = audio();
                b[109 + offset] = value;
                assert_eq!(decode_asset(&b, None, Source::Bud).unwrap().skipped, 1);
            }
        }
        let mut case = asset(LAYOUTS.iter().find(|row| row.model == "A3122").unwrap());
        case[109 + 0x2a] = 101;
        case[109 + 0x33] = 1;
        case[109 + 0x35] = 255;
        case[109 + 0x38] = 1;
        let report = decode_asset(&case, None, Source::Case).unwrap();
        let fields = &report.rows[0].fields;
        assert!(!fields.contains_key("end_soc") && !fields.contains_key("l_start_soc"));
        assert_eq!(fields["r_start_soc"], 0);
        assert_eq!(decode_asset(&case, None, Source::Bud).unwrap().skipped, 1);
        assert_eq!(
            decode_asset(&audio(), None, Source::Case).unwrap().skipped,
            1
        );
    }

    #[test]
    fn reject_bad_ranges_and_incomplete_records() {
        let b = audio();
        for n in 0..b.len() {
            assert!(decode_asset(&b[..n], None, Source::File).is_err());
        }
        for (i, n) in [
            (68, 43u32),
            (76, 105),
            (76, u32::MAX),
            (80, u32::MAX),
            (40, 80),
            (48, 0), // wrong descriptor tag
            (72, 0), // empty metadata
            (80, 0), // empty payload
        ] {
            let mut bad = b.clone();
            bad[i..i + 4].copy_from_slice(&n.to_be_bytes());
            assert!(decode_asset(&bad, None, Source::File).is_err());
        }
    }

    #[test]
    fn bounded_report_lease_finishes_only_after_validated_data_and_always_closes() {
        for scenario in [
            "normal",
            "finish_lost",
            "ack_lost",
            "ack_changed",
            "ack_rewound",
            "ack_bad_version",
            "stale_finish",
            "stale_close",
            "bad_range",
            "retired",
            "unknown",
            "bad_id",
            "other_version",
            "wrong_offset",
        ] {
            let mut asset = audio();
            match scenario {
                "bad_range" => asset[79] = 95,
                "unknown" => asset[109 + 0x4c] ^= 1,
                _ => {}
            }
            let mut status = vec![1, 1, 6, 0];
            status.extend(b"A3064");
            status.extend(VERSION);
            status.extend(b"MTIC\0\x0a\0\x01");
            status.extend(VERSION);
            status.extend((asset.len() as u32).to_be_bytes());
            status.extend([0, 1]);
            if scenario == "bad_id" {
                status[32] = 0;
            }
            if scenario == "other_version" {
                status[20] ^= 1;
            }
            let mut ops = vec![];
            let mut consumed = 0;
            let result = collect([3; 6], 7, |req| {
                assert_eq!(req[0], 31);
                if req[1] != 1 {
                    assert_eq!(req[2..6], [99, 0, 0, 0]);
                }
                ops.push(req[1]);
                match req[1] {
                    1 => {
                        assert_eq!(req, [31, 1, 1, 3, 3, 3, 3, 3, 3, 7, 0, 0, 0]);
                        Ok(vec![1, 99, 0, 0, 0])
                    }
                    2 if status[1] == 2 && scenario == "ack_lost" => Err("timeout".into()),
                    2 => Ok(status.clone()),
                    3 => {
                        assert_eq!(req[6..], (consumed as u32).to_le_bytes());
                        if scenario == "retired" && consumed > 0 {
                            return Err("route changed".into());
                        }
                        let end = asset.len().min(consumed + 448);
                        let mut out = req[6..].to_vec();
                        if scenario == "wrong_offset" {
                            out[0] ^= 1;
                        }
                        out.extend(&asset[consumed..end]);
                        consumed = end;
                        Ok(out)
                    }
                    4 => {
                        assert_eq!(consumed, asset.len());
                        status[1] = 2;
                        match scenario {
                            "finish_lost" => return Err("timeout".into()),
                            "stale_finish" => return Err(STALE_REPLY.into()),
                            "ack_changed" => status[32] += 1,
                            "ack_rewound" => status[1] = 0,
                            "ack_bad_version" => status[0] += 1,
                            _ => {}
                        }
                        Ok(vec![])
                    }
                    5 if scenario == "stale_close" => Err(STALE_REPLY.into()),
                    5 => Ok(vec![]),
                    _ => panic!(),
                }
            });
            assert_eq!(ops.last(), Some(&5));
            let validated = matches!(
                scenario,
                "normal"
                    | "finish_lost"
                    | "ack_lost"
                    | "ack_changed"
                    | "ack_rewound"
                    | "ack_bad_version"
                    | "stale_finish"
                    | "stale_close"
            );
            assert_eq!(
                ops.iter().filter(|&&op| op == 4).count(),
                usize::from(validated)
            );
            if matches!(scenario, "normal" | "finish_lost" | "ack_lost") {
                let mut expected = decode_asset(&asset, None, Source::File).unwrap();
                expected.completion_unconfirmed = scenario != "normal";
                assert_eq!(result.unwrap(), expected);
            } else if matches!(scenario, "unknown" | "other_version") {
                assert_eq!(result.unwrap().skipped, 1);
            } else {
                assert!(result.is_err());
            }
        }
    }
    #[test]
    fn motion_distinguishes_advertisement_and_unknown_primary_from_delivery() {
        let mut reply = vec![1, 0, 4, 2, 50, 1, 25, 0];
        for n in [8u32, 50, 100, 60, 40, 9] {
            reply.extend(n.to_le_bytes());
        }
        let a = crate::dongle_features::motion(&reply).unwrap();
        assert_eq!(
            (
                a.applied_hz,
                a.advertised,
                a.accepted,
                a.published,
                a.withheld
            ),
            (50, Some(25), 100, 60, 40)
        );
        reply[5] = 0;
        assert_eq!(
            crate::dongle_features::motion(&reply).unwrap().advertised,
            None
        );
        reply[1] = 3;
        assert!(crate::dongle_features::motion(&reply).is_none());
        assert!(crate::dongle_features::motion(&reply[..8]).is_none());
    }
}
