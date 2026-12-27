//! Passive Apple advertisements. The caller verifies the paired device's IRK
//! before using signal or case-wake reports. Short encrypted case battery
//! reports follow a separate, weaker keyed-layout association without routing authority.
//!
//! Scanning is PASSIVE (listen only, no scan requests) and only runs while
//! `should_scan` permits it. Connected scanning requires an explicit setting
//! or temporary finder session; microphone capture and uplink always inhibit it.

use std::time::Instant;
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEAdvertisementWatcherStatus, BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::BluetoothAddressType;
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;

const APPLE_COMPANY_ID: u16 = 0x004C;
/// Watch for Apple advertisements, calling `on_nearby` on each — but
/// only scan while `should_scan()` is true. Blocks (keeps COM + the watcher
/// alive), so run it on its own thread.
pub fn watch_nearby(
    on_nearby: impl Fn(u64, &[u8], Option<i16>, u64, Option<u64>) + Send + Sync + 'static,
    on_case: impl Fn(u64, i16, Option<u64>, bool) + Send + Sync + 'static,
    should_scan: impl Fn() -> bool + Send + 'static,
    clock: Instant,
) {
    crate::volume::init();
    let watcher = match setup(on_nearby, on_case, clock) {
        Ok(w) => w,
        Err(_) => return,
    };
    loop {
        match scan_action(should_scan(), watcher.Status().ok()) {
            Some(true) => {
                let _ = watcher.Start();
            }
            Some(false) => {
                let _ = watcher.Stop();
            }
            None => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

fn scan_action(
    wanted: bool,
    status: Option<BluetoothLEAdvertisementWatcherStatus>,
) -> Option<bool> {
    use BluetoothLEAdvertisementWatcherStatus as Status;
    match (wanted, status) {
        (true, Some(Status::Started | Status::Stopping)) => None,
        (true, _) => Some(true),
        (false, Some(Status::Started)) => Some(false),
        _ => None,
    }
}

fn setup(
    on_nearby: impl Fn(u64, &[u8], Option<i16>, u64, Option<u64>) + Send + Sync + 'static,
    on_case: impl Fn(u64, i16, Option<u64>, bool) + Send + Sync + 'static,
    clock: Instant,
) -> windows::core::Result<BluetoothLEAdvertisementWatcher> {
    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Passive)?;
    let handler = TypedEventHandler::new(
        move |_s: &Option<BluetoothLEAdvertisementWatcher>,
              args: &Option<BluetoothLEAdvertisementReceivedEventArgs>| {
            if let Some(args) = args.as_ref() {
                match args.BluetoothAddressType().ok() {
                    Some(BluetoothAddressType::Random) => read_apple_data(args, &on_nearby, &clock),
                    Some(BluetoothAddressType::Public) => {
                        if let Some((address, rssi)) = read_case_beacon(args) {
                            let connectable = args.IsConnectable().unwrap_or(false)
                                && !args.IsScanResponse().unwrap_or(true);
                            on_case(address, rssi, received_at(args), connectable);
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        },
    );
    watcher.Received(&handler)?;
    Ok(watcher)
}

// WinRT timestamps count 100 ns units since 1601. A delayed callback must
// never make a queued advertisement eligible for a new connection.
fn received_at(args: &BluetoothLEAdvertisementReceivedEventArgs) -> Option<u64> {
    let ticks = u64::try_from(args.Timestamp().ok()?.UniversalTime).ok()?;
    (ticks / 10_000).checked_sub(11_644_473_600_000)
}

// Setup service data has no pairing, lid or battery authority.
fn read_case_beacon(args: &BluetoothLEAdvertisementReceivedEventArgs) -> Option<(u64, i16)> {
    let adv = args.Advertisement().ok()?;
    let sections = adv.GetSectionsByType(0x16).ok()?;
    if sections.Size().ok()? != 1 {
        return None;
    }
    let data = sections.GetAt(0).ok()?.Data().ok()?;
    let mut bytes = [0; 23];
    if data.Length().ok()? != bytes.len() as u32 {
        return None;
    }
    DataReader::FromBuffer(&data).ok()?.ReadBytes(&mut bytes).ok()?;
    if !crate::case_group::setup_beacon(&bytes) {
        return None;
    }
    Some((args.BluetoothAddress().ok()?, args.RawSignalStrengthInDBm().ok()?))
}

fn read_apple_data(
    args: &BluetoothLEAdvertisementReceivedEventArgs,
    on_nearby: &impl Fn(u64, &[u8], Option<i16>, u64, Option<u64>),
    clock: &Instant,
) {
    let Ok(address) = args.BluetoothAddress() else {
        return;
    };
    let Ok(adv) = args.Advertisement() else {
        return;
    };
    let Ok(mfg) = adv.ManufacturerData() else {
        return;
    };
    let size = mfg.Size().unwrap_or(0);
    for i in 0..size {
        let Ok(md) = mfg.GetAt(i) else { continue };
        if md.CompanyId().unwrap_or(0) != APPLE_COMPANY_ID {
            continue;
        }
        if let Ok(buf) = md.Data() {
            let len = buf.Length().unwrap_or(0) as usize;
            if !(2..=254).contains(&len) {
                continue;
            }
            if let Ok(reader) = DataReader::FromBuffer(&buf) {
                let mut bytes = vec![0u8; len];
                if reader.ReadBytes(&mut bytes).is_ok() {
                    on_nearby(
                        address,
                        &bytes,
                        args.RawSignalStrengthInDBm().ok(),
                        clock.elapsed().as_millis() as u64,
                        received_at(args),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aborted_scans_retry_after_radio_loss_without_restarting_an_active_scan() {
        use BluetoothLEAdvertisementWatcherStatus as Status;
        assert_eq!(scan_action(true, Some(Status::Aborted)), Some(true));
        assert_eq!(scan_action(true, Some(Status::Stopped)), Some(true));
        assert_eq!(scan_action(true, Some(Status::Created)), Some(true));
        assert_eq!(scan_action(true, Some(Status::Started)), None);
        assert_eq!(scan_action(true, Some(Status::Stopping)), None);
        assert_eq!(scan_action(false, Some(Status::Started)), Some(false));
        assert_eq!(scan_action(false, Some(Status::Aborted)), None);
    }
}
