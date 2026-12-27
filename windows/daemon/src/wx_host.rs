// SPDX-License-Identifier: GPL-3.0-only
//! Host-side Device ID supplement for timed WX reports on Pro 3 / 9B47.
mod local;
use std::io;
use std::mem::{offset_of, size_of, zeroed};
use std::ptr::null_mut;
use windows_sys::Win32::Devices::Bluetooth::{BTH_SDP_VERSION, BTH_SET_SERVICE, NS_BTH};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::*;
use windows_sys::Win32::System::Com::BLOB;

// A supplement to the system record, not a second complete Device ID.
// The buds request 0201/0202/0203/0205/A000/A001/AFFF with a 64-byte cap.
// Repeating the identity fields would grow the 42-byte response to 66 bytes.
#[rustfmt::skip]
const RECORD: &[u8] = &[
    0x35, 25,
    0x09, 0x00, 0x01, 0x35, 3, 0x19, 0x12, 0x00, // ServiceClassIDList
    0x09, 0x02, 0x04, 0x28, 0,                   // not primary
    0x09, 0xa0, 0x01, 0x0b, 0, 0, 0, 0, 0, 0, 0, 8, // UINT64, big endian
];

fn service(operation: WSAESETSERVICEOP, handle: &mut HANDLE) -> io::Result<()> {
    let mut version = BTH_SDP_VERSION;
    const OFFSET: usize = offset_of!(BTH_SET_SERVICE, pRecord);
    let mut data = [0u8; OFFSET + RECORD.len()];
    // The SDK packs BTH_SET_SERVICE at one-byte alignment. Its inline array
    // extends to the end of the blob. Both output pointers stay valid for the call.
    unsafe {
        let header = &mut *data.as_mut_ptr().cast::<BTH_SET_SERVICE>();
        header.pSdpVersion = &mut version;
        header.pRecordHandle = handle;
        header.ulRecordLength = RECORD.len() as u32;
        data[OFFSET..].copy_from_slice(RECORD);
        let mut blob = BLOB {
            cbSize: data.len() as u32,
            pBlobData: data.as_mut_ptr(),
        };
        let mut query: WSAQUERYSETW = zeroed();
        query.dwSize = size_of::<WSAQUERYSETW>() as u32;
        query.dwNameSpace = NS_BTH;
        query.lpBlob = &mut blob;
        if WSASetServiceW(&query, operation, 0) == SOCKET_ERROR {
            return Err(io::Error::from_raw_os_error(WSAGetLastError()));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Inventory {
    Eligible,
    Supplement,
    Other,
}

struct Registration {
    handle: HANDLE,
    _winsock: crate::companion::Winsock,
}

impl Registration {
    fn open() -> io::Result<Self> {
        let winsock = crate::companion::Winsock::open()?;
        let mut handle = null_mut();
        service(RNRSERVICE_REGISTER, &mut handle)?;
        if handle.is_null() {
            return Err(io::Error::other("no SDP registration handle"));
        }
        Ok(Self {
            handle,
            _winsock: winsock,
        })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // Only the handle returned to this process can authorize removal.
        if let Err(e) = service(RNRSERVICE_DELETE, &mut self.handle) {
            crate::log(&format!("WX host: SDP release failed: {e}"));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Inactive,
    Shared,
    Published,
    Failed,
}

// Re-read the local database after registration. A radio reset can retire
// our registration without restarting the process or changing the pairing.
fn reconcile<T>(
    owned: &mut Option<T>,
    mut query: impl FnMut() -> io::Result<Inventory>,
    publish: impl FnOnce() -> io::Result<T>,
) -> io::Result<State> {
    match query()? {
        Inventory::Supplement => {
            return Ok(if owned.is_some() {
                State::Published
            } else {
                State::Shared
            });
        }
        Inventory::Other => {
            *owned = None;
            return Ok(State::Inactive);
        }
        Inventory::Eligible => {}
    }
    *owned = None;
    let registration = publish()?;
    if query()? != Inventory::Supplement {
        return Err(io::Error::other("unexpected Device ID after publication"));
    }
    *owned = Some(registration);
    Ok(State::Published)
}

#[derive(Default)]
pub(super) struct Host {
    owned: Option<Registration>,
    last: Option<State>,
}

impl Host {
    // This is a local host capability. The peer can query it before either
    // AACP or the audio endpoint is connected. Never wait for a motion request.
    pub(super) fn refresh(&mut self) {
        let result = if crate::driver::service_running("NTPodsAudio") {
            reconcile(&mut self.owned, local::inventory, Registration::open)
        } else {
            self.owned = None;
            Ok(State::Inactive)
        };
        let state = result.as_ref().copied().unwrap_or(State::Failed);
        if self.last.replace(state) != Some(state) {
            match result {
                Ok(s) => crate::log(&format!("WX host: local SDP {s:?}")),
                Err(e) => crate::log(&format!("WX host: local SDP check failed: {e}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Devices::Bluetooth::*;

    #[test]
    #[ignore = "registers a local Bluetooth service, requires a native test PC with the daemon stopped or pre-WX"]
    fn local_registration_survives_refresh_and_releases_only_its_own_record() {
        assert_eq!(local::inventory().unwrap(), Inventory::Eligible);
        let mut host = Host::default();
        host.refresh();
        assert_eq!(host.last, Some(State::Published));
        let handle = host.owned.as_ref().unwrap().handle;
        host.refresh();
        assert_eq!(host.owned.as_ref().unwrap().handle, handle);
        let mut observer = Host::default();
        observer.refresh();
        assert_eq!(observer.last, Some(State::Shared));
        drop(observer);
        assert_eq!(local::inventory().unwrap(), Inventory::Supplement);
        drop(host);
        assert_eq!(local::inventory().unwrap(), Inventory::Eligible);
    }

    #[test]
    fn windows_decodes_only_secondary_class_and_host_short_report_flag() {
        assert_eq!(RECORD.len(), 2 + RECORD[1] as usize);
        assert_eq!(std::mem::align_of::<BTH_SET_SERVICE>(), 1);
        let attr = |id| unsafe {
            let mut element: SDP_ELEMENT_DATA = zeroed();
            (BluetoothSdpGetAttributeValue(RECORD.as_ptr(), RECORD.len() as u32, id, &mut element)
                == 0)
                .then_some(element)
        };
        unsafe {
            let class = attr(1).unwrap();
            assert_eq!(class.r#type, SDP_TYPE_SEQUENCE);
            assert_eq!(class.data.sequence.length, 5);
            let primary = attr(0x0204).unwrap();
            assert_eq!(primary.r#type, SDP_TYPE_BOOLEAN);
            assert_eq!(primary.data.booleanVal, 0);
            let feature = attr(0xa001).unwrap();
            assert_eq!(feature.specificType, SDP_ST_UINT64);
            assert_eq!(feature.data.uint64, 8);
        }
        for id in [0x0201, 0x0202, 0x0203, 0x0205, 0xa000, 0xafff] {
            assert!(attr(id).is_none());
        }
    }

    #[test]
    fn registration_is_owned_once_replaced_after_radio_reset_and_released_on_conflict() {
        use std::cell::Cell;
        struct Lease<'a>(&'a Cell<u32>);
        impl Drop for Lease<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let released = Cell::new(0);
        let mut owner = None;
        let mut step = |records: &[Inventory]| {
            let mut list = records.iter().copied();
            let state = reconcile(
                &mut owner,
                || Ok(list.next().unwrap()),
                || Ok(Lease(&released)),
            );
            assert_eq!(list.len(), 0);
            state
        };
        use Inventory::*;
        assert_eq!(step(&[Supplement]).unwrap(), State::Shared);
        assert_eq!(step(&[Other]).unwrap(), State::Inactive);
        assert_eq!(step(&[Eligible, Supplement]).unwrap(), State::Published);
        assert_eq!(step(&[Supplement]).unwrap(), State::Published);
        assert_eq!(released.get(), 0);
        assert_eq!(step(&[Eligible, Supplement]).unwrap(), State::Published);
        assert_eq!(released.get(), 1);
        assert_eq!(step(&[Other]).unwrap(), State::Inactive);
        assert_eq!(released.get(), 2);
        assert!(step(&[Eligible, Other]).is_err());
        assert_eq!(released.get(), 3);
    }

    #[test]
    fn transient_read_error_does_not_duplicate_a_record_or_claim_a_failed_write() {
        let mut owned = Some(7u32);
        assert!(reconcile(
            &mut owned,
            || Err(io::Error::other("query")),
            || unreachable!()
        )
        .is_err());
        assert_eq!(owned, Some(7));
        assert!(reconcile(
            &mut owned,
            || Ok(Inventory::Eligible),
            || Err(io::Error::other("write"))
        )
        .is_err());
        assert_eq!(owned, None);
    }
}
