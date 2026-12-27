//! Validate the Pro 3 local setup beacon against the live component group.
//! Neither the public address nor these serials are an ownership credential.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Components([[u8; 20]; 3]);

impl Components {
    pub(crate) fn fingerprint(&self) -> Option<[u8; 32]> {
        crate::companion::digest(None, self.0.as_flattened()).ok()
    }

    pub(crate) fn new(model: &str, firmware: &str, [case, left, right]: [&str; 3]) -> Option<Self> {
        if !matches!(model, "A3063" | "A3064" | "A3065") || firmware != "9B47" {
            return None;
        }
        let mut ids = [[0; 20]; 3];
        for (role, value) in [left, right, case].into_iter().enumerate() {
            if !(1..=20).contains(&value.len())
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                || value.bytes().all(|b| b == b'0')
            {
                return None;
            }
            ids[role][..value.len()].copy_from_slice(value.as_bytes());
            if ids[..role].contains(&ids[role]) {
                return None;
            }
        }
        Some(Self(ids))
    }

    fn case_address(&self, group: &[u8]) -> Option<u64> {
        // 010C, three records in any order, one unused zeroed slot.
        if group.len() != 115 || group[..3] != [12, 1, 3] || group[87..] != [0; 28] {
            return None;
        }
        let mut seen = [0; 3];
        for row in group[3..87].chunks_exact(28) {
            let role = usize::from(row[26]);
            if role >= 3
                || row[27] != u8::from(role == 2)
                || seen[role] != 0
                || row[..20] != self.0[role]
                || row[20] & 1 != 0
            {
                return None;
            }
            // These public addresses are in display order, unlike ATT handles.
            let address = row[20..26]
                .iter()
                .fold(0u64, |v, &b| (v << 8) | u64::from(b));
            if address == 0x0200_0000_0000 || seen.contains(&address) {
                return None;
            }
            seen[role] = address;
        }
        Some(seen[2])
    }
}

pub(crate) fn setup_beacon(data: &[u8]) -> bool {
    data.len() == 23 && data.starts_with(&[0x44, 0xfd, 0x4c, 0, 0, 0, 0x29, 0x20])
}

/// Keep the same ATT transaction locked through the indication. Only a group
/// received after the write acknowledgement can answer this request.
pub(crate) fn read(
    ids: Components,
    handle: u16,
    mut exchange: impl FnMut(&[u8]) -> Result<Vec<u8>, String>,
    mut receive: impl FnMut(u32, &mut [u8]) -> std::io::Result<usize>,
    mut confirm: impl FnMut() -> std::io::Result<()>,
    same_session: impl Fn() -> bool,
) -> Result<Option<u64>, String> {
    let [lo, hi] = handle.to_le_bytes();
    if handle == 0 || exchange(&[0x12, lo, hi, 1, 0x0b, 1])? != [0x13] {
        return Ok(None);
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut buffer = [0; 512];
    for _ in 0..16 {
        let ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        if ms == 0 || !same_session() {
            break;
        }
        let Ok(n) = receive(ms, &mut buffer) else {
            break;
        };
        if !same_session() {
            break;
        }
        match &buffer[..n] {
            [0x1b, _, _, ..] => continue,
            [0x1d, l, h, body @ ..] => {
                // Confirm even an unrelated or malformed indication on this bearer.
                if confirm().is_err() || Instant::now() >= deadline {
                    break;
                }
                if (*l, *h) == (lo, hi) {
                    return Ok(body
                        .strip_prefix(&[1])
                        .and_then(|group| ids.case_address(group)));
                }
            }
            _ => break,
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> Components {
        Components::new("A3065", "9B47", ["CASE", "LEFT", "RIGHT"]).unwrap()
    }
    fn group() -> Vec<u8> {
        let mut data = vec![0; 115];
        data[..3].copy_from_slice(&[12, 1, 3]);
        for (slot, role) in [2, 0, 1].into_iter().enumerate() {
            let row = &mut data[3 + slot * 28..][..28];
            row[..20].copy_from_slice(&ids().0[role]);
            row[20..26].copy_from_slice(&[4, 2, 3, 5, 6, role as u8]);
            row[26] = role as u8;
            row[27] = u8::from(role == 2);
        }
        data
    }

    #[test]
    fn accepts_only_known_hardware_and_exact_component_rows() {
        for (model, fw, serials) in [
            ("A3047", "9B47", ["C", "L", "R"]),
            ("A3064", "9A348", ["C", "L", "R"]),
            ("A3064", "9B47", ["C", "L", "L"]),
            ("A3064", "9B47", ["C", "000", "R"]),
            ("A3064", "9B47", ["C", "L", "r"]),
        ] {
            assert!(Components::new(model, fw, serials).is_none());
        }
        let input = group();
        assert_eq!(ids().case_address(&input), Some(0x0402_0305_0602));
        for n in 0..115 {
            assert!(ids().case_address(&input[..n]).is_none());
        }
        for pos in [0, 1, 2, 3, 22, 23, 29, 30, 31, 57, 58, 59, 85, 86, 87, 114] {
            let mut bad = input.clone();
            bad[pos] ^= 1;
            assert!(ids().case_address(&bad).is_none());
        }
        for addr in [[0; 6], [2, 0, 0, 0, 0, 0], [4, 2, 3, 5, 6, 0]] {
            let mut bad = input.clone();
            bad[23..29].copy_from_slice(&addr);
            assert!(ids().case_address(&bad).is_none());
        }
    }

    #[test]
    fn matches_only_complete_setup_service_data() {
        let mut data = [0; 24];
        data[..8].copy_from_slice(&[0x44, 0xfd, 0x4c, 0, 0, 0, 0x29, 0x20]);
        assert!(setup_beacon(&data[..23]));
        assert!(!setup_beacon(&data));
        assert!(!setup_beacon(&data[..22]));
        data[7] = 0;
        assert!(!setup_beacon(&data[..23]));
    }

    #[test]
    fn ack_and_matching_indication_required_on_original_session() {
        let mut reply = vec![0x1d, 0x23, 1, 1];
        reply.extend(group());
        for (ack, session, expected) in [(0x13, true, true), (1, true, false), (0x13, false, false)]
        {
            let mut queue = [vec![0x1b, 1, 0], vec![0x1d, 2, 0], reply.clone()].into_iter();
            let mut confirmations = 0;
            let result = read(
                ids(),
                0x123,
                |p| {
                    assert_eq!(p, [0x12, 0x23, 1, 1, 11, 1]);
                    Ok(vec![ack])
                },
                |ms, buf| {
                    assert!(ms <= 1500);
                    let p = queue.next().unwrap();
                    buf[..p.len()].copy_from_slice(&p);
                    Ok(p.len())
                },
                || {
                    confirmations += 1;
                    Ok(())
                },
                || session,
            )
            .unwrap();
            assert_eq!(result, expected.then_some(0x0402_0305_0602));
            assert_eq!(confirmations, if expected { 2 } else { 0 });
        }
    }
}
