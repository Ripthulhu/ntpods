//! Read the host's own SDP database without connecting to a peer.

use super::Inventory;
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::Bluetooth::{
    SdpQueryUuid, GUID_BTHPORT_DEVICE_INTERFACE, MAX_UUIDS_IN_QUERY, SDP_ST_UUID16,
};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_Interface_ListW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_SUCCESS,
};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

// bthioctl.h, BTH_CTL(0x84). The packed request contains a 64-bit local
// selector, search flags, twelve SDK UUID slots and one inclusive range.
const IOCTL_BTH_SDP_SERVICE_ATTRIBUTE_SEARCH: u32 = (0x41 << 16) | (0x84 << 2);
const RANGE: usize = 12 + MAX_UUIDS_IN_QUERY as usize * size_of::<SdpQueryUuid>();

fn request() -> [u8; RANGE + 4] {
    let mut bytes = [0; RANGE + 4];
    bytes[..8].copy_from_slice(&(-2i64).to_le_bytes()); // HANDLE_SDP_LOCAL
    bytes[12..14].copy_from_slice(&0x1200u16.to_le_bytes());
    let kind = 12 + offset_of!(SdpQueryUuid, uuidType);
    bytes[kind..kind + 2].copy_from_slice(&(SDP_ST_UUID16 as u16).to_le_bytes());
    bytes[RANGE + 2..].copy_from_slice(&u16::MAX.to_le_bytes());
    bytes
}

fn one_radio(paths: &[u16]) -> bool {
    matches!(paths.iter().position(|&c| c == 0), Some(n) if n > 0 && paths.get(n + 1) == Some(&0))
}

pub(super) fn inventory() -> io::Result<Inventory> {
    let mut paths = vec![0u16; 32768];
    let status = unsafe {
        CM_Get_Device_Interface_ListW(
            &GUID_BTHPORT_DEVICE_INTERFACE,
            null(),
            paths.as_mut_ptr(),
            paths.len() as u32,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if status != CR_SUCCESS {
        return Err(io::Error::other(format!(
            "Bluetooth interface list failed ({status})"
        )));
    }
    // Winsock publication has no radio selector. Never guess which database applies.
    if !one_radio(&paths) {
        return Ok(Inventory::Other);
    }
    let radio = unsafe {
        let handle = CreateFileW(
            paths.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(handle)
    };
    let mut reply = vec![0; 65536];
    let count = crate::driver::ioctl_with_timeout(
        radio.as_raw_handle(),
        IOCTL_BTH_SDP_SERVICE_ATTRIBUTE_SEARCH,
        &request(),
        &mut reply,
        3000,
    )?;
    Ok(classify(&reply[..count as usize]).unwrap_or(Inventory::Other))
}

// SDP lengths and values are big-endian, unlike the IOCTL envelope.
fn variable<'a>(input: &mut &'a [u8], kind: u8) -> Option<&'a [u8]> {
    let (&tag, rest) = input.split_first()?;
    let width = match tag.checked_sub(kind)? {
        5 => 1,
        6 => 2,
        7 => 4,
        _ => return None,
    };
    let (size, rest) = rest.split_at_checked(width)?;
    let len = size.iter().fold(0usize, |n, &b| (n << 8) | b as usize);
    let (value, tail) = rest.split_at_checked(len)?;
    *input = tail;
    Some(value)
}

fn record(mut bytes: &[u8]) -> Option<(u32, bool)> {
    let rest = bytes.strip_prefix(&[9, 0, 0, 10])?;
    let handle = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?);
    bytes = rest[4..].strip_prefix(&[9, 0, 1])?;
    if handle == 0 || variable(&mut bytes, 0x30)? != [0x19, 0x12, 0] {
        return None;
    }
    // Windows adds a handle and public browse group to our compact record.
    // Only the primary may carry protocol, language and localized text fields.
    let mut metadata = false;
    for (id, kind) in [
        (4, 0x30),
        (5, 0x30),
        (6, 0x30),
        (0x100, 0x20),
        (0x101, 0x20),
    ] {
        if let Some(rest) = bytes.strip_prefix(&[9, (id >> 8) as u8, id as u8]) {
            bytes = rest;
            let value = variable(&mut bytes, kind)?;
            if value.is_empty() || (id == 5 && value != [0x19, 0x10, 2]) {
                return None;
            }
            metadata |= id != 5;
        }
    }
    #[rustfmt::skip]
    let primary = match bytes {
        [9, 2, 0, 9, 1, 3,    // Device ID 1.3
         9, 2, 1, 9, 0, 0x4c, // Apple
         9, 2, 2, 9, _, _,    // product
         9, 2, 3, 9, _, _,    // version
         9, 2, 4, 0x28, 1,
         9, 2, 5, 9, 0, 1] => true,
        [9, 2, 4, 0x28, 0,
         9, 0xa0, 1, 0x0b, 0, 0, 0, 0, 0, 0, 0, 8] if !metadata => false,
        _ => return None,
    };
    Some((handle, primary))
}

fn classify(reply: &[u8]) -> Option<Inventory> {
    let (header, mut bytes) = reply.split_at_checked(8)?;
    let size = (bytes.len() as u32).to_le_bytes();
    if header[..4] != size || header[4..] != size {
        return None;
    }
    let mut records = variable(&mut bytes, 0x30)?;
    if !bytes.is_empty() {
        return None;
    }
    let first = record(variable(&mut records, 0x30)?)?;
    if records.is_empty() {
        return first.1.then_some(Inventory::Eligible);
    }
    let second = record(variable(&mut records, 0x30)?)?;
    (records.is_empty() && first.0 != second.0 && first.1 != second.1)
        .then_some(Inventory::Supplement)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rustfmt::skip]
    const PRIMARY: &[u8] = &[
        9, 0, 0, 10, 0, 1, 0, 0, 9, 0, 1, 0x35, 3, 0x19, 0x12, 0,
        9, 0, 4, 0x35, 13, 0x35, 6, 0x19, 1, 0, 9, 0, 1, 0x35, 3, 0x19, 0, 1,
        9, 0, 5, 0x35, 3, 0x19, 0x10, 2,
        9, 2, 0, 9, 1, 3, 9, 2, 1, 9, 0, 0x4c,
        9, 2, 2, 9, 0, 1, 9, 2, 3, 9, 10, 0,
        9, 2, 4, 0x28, 1, 9, 2, 5, 9, 0, 1,
    ];
    #[rustfmt::skip]
    const EXTRA: &[u8] = &[
        9, 0, 0, 10, 0, 1, 0, 10, 9, 0, 1, 0x35, 3, 0x19, 0x12, 0,
        9, 0, 5, 0x35, 3, 0x19, 0x10, 2,
        9, 2, 4, 0x28, 0, 9, 0xa0, 1, 11, 0, 0, 0, 0, 0, 0, 0, 8,
    ];

    fn reply(records: &[&[u8]]) -> Vec<u8> {
        let mut bytes = vec![0; 8];
        bytes.extend([0x36, 0, 0]);
        for r in records {
            bytes.extend([0x35, r.len() as u8]);
            bytes.extend_from_slice(r);
        }
        let len = bytes.len() - 8;
        bytes[9..11].copy_from_slice(&((len - 3) as u16).to_be_bytes());
        bytes[..8].copy_from_slice(&(len as u32).to_le_bytes().repeat(2));
        bytes
    }

    #[test]
    fn local_search_and_single_radio_only() {
        let request = request();
        assert_eq!(request.len(), 256);
        assert_eq!(&request[..8], &(-2i64).to_le_bytes());
        assert_eq!(&request[12..14], &[0, 0x12]);
        assert_eq!(&request[28..30], &[0x30, 1]);
        assert_eq!(&request[252..], &[0, 0, 255, 255]);
        assert!(one_radio(&[1, 2, 0, 0]));
        for paths in [&[0, 0][..], &[1, 0], &[1, 0, 2, 0, 0]] {
            assert!(!one_radio(paths));
        }
    }

    #[test]
    fn detects_only_one_primary_and_an_optional_distinct_supplement() {
        assert!(matches!(
            classify(&reply(&[PRIMARY])),
            Some(Inventory::Eligible)
        ));
        for records in [[PRIMARY, EXTRA], [EXTRA, PRIMARY]] {
            assert!(matches!(
                classify(&reply(&records)),
                Some(Inventory::Supplement)
            ));
        }
        for records in [
            &[][..],
            &[EXTRA],
            &[PRIMARY, PRIMARY],
            &[PRIMARY, EXTRA, EXTRA],
        ] {
            assert!(classify(&reply(records)).is_none());
        }
    }

    #[test]
    fn windows_language_and_text_attributes_stay_on_the_primary() {
        let mut primary = PRIMARY[..42].to_vec();
        primary.extend([9, 0, 6, 0x35, 9, 9, 0x65, 0x6e, 9, 0, 0x6a, 9, 1, 0]);
        for id in [0, 1] {
            primary.extend([9, 1, id, 0x25, 24]);
            primary.extend([b'x'; 24]);
        }
        primary.extend_from_slice(&PRIMARY[42..]);
        let mut response = reply(&[&primary, EXTRA]);
        // The captured 204-byte Windows response uses a short outer sequence.
        response.remove(9);
        response[8] = 0x35;
        response[..8].copy_from_slice(&196u32.to_le_bytes().repeat(2));
        assert_eq!(response.len(), 204);
        assert!(matches!(classify(&response), Some(Inventory::Supplement)));
    }

    #[test]
    fn conflicts_and_partial_responses_are_rejected() {
        let valid = reply(&[PRIMARY, EXTRA]);
        for end in 0..valid.len() {
            assert!(classify(&valid[..end]).is_none());
        }
        for i in [0, 4, 8, 10, 12] {
            let mut invalid = valid.clone();
            invalid[i] ^= 1;
            assert!(classify(&invalid).is_none());
        }
        for i in [7, 14, 28, 32, 40] {
            let mut other = EXTRA.to_vec();
            other[i] = if i == 7 { 0 } else { other[i] ^ 1 };
            assert!(classify(&reply(&[PRIMARY, &other])).is_none());
        }
        for i in [PRIMARY.len() - 24, PRIMARY.len() - 7, PRIMARY.len() - 1] {
            let mut other = PRIMARY.to_vec();
            other[i] = 0;
            assert!(classify(&reply(&[&other])).is_none());
        }
        let mut other = PRIMARY.to_vec();
        other.extend_from_slice(&EXTRA[29..]);
        assert!(classify(&reply(&[&other])).is_none());
        for field in [
            &[9, 2, 1, 9, 0, 0x4c][..],
            &[9, 0xa0, 0, 10, 0, 0, 0, 0],
            &[9, 0xaf, 0xff, 9, 0, 1],
        ] {
            let extra = [&EXTRA[..24], field, &EXTRA[24..]].concat();
            assert!(classify(&reply(&[PRIMARY, &extra])).is_none());
        }
    }
}
