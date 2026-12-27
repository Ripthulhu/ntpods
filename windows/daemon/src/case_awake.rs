//! Short LE connections to the selected pair's verified setup beacon. Nothing
//! here pairs a device, discovers services, writes attributes or requests audio.

use crate::{battery_ble, case_group::Components, nearby_finder::Finder, Ctx};
use ntpods_ipc::CaseKeepAwakeState;
use serde::{Deserialize, Serialize};
use std::{io::Read, path::PathBuf, sync::atomic::Ordering, thread, time::Duration};
use windows::Devices::Bluetooth::{
    BluetoothAddressType, BluetoothConnectionStatus, BluetoothLEDevice,
    GenericAttributeProfile::{GattSession, GattSessionStatus},
};
use windows::Foundation::{AsyncStatus, IAsyncOperation};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

const DAY: u64 = 86_400_000;
const PERIOD: u64 = 8 * 60_000;
const FRESH: u64 = 2_000;

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Clock {
    wall: u64,
    tick: u64,
}

fn now() -> Clock {
    Clock {
        wall: crate::unix_millis(),
        tick: unsafe { GetTickCount64() },
    }
}

impl Clock {
    fn after(self, delay: u64) -> Self {
        Self {
            wall: self.wall.saturating_add(delay),
            tick: self.tick.saturating_add(delay),
        }
    }

    // Uptime includes sleep. Only a reboot can put it before the saved start.
    fn remaining(self, at: Self) -> u64 {
        let wall = self.wall.saturating_sub(at.wall);
        if wall > DAY {
            return 0;
        }
        if at.tick < self.tick.saturating_sub(DAY) {
            wall
        } else {
            wall.min(self.tick.saturating_sub(at.tick))
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Identity {
    parts: [u8; 32],
    radio: [u8; 32],
}

impl Identity {
    fn radio(parts: [u8; 32], address: u64) -> Option<[u8; 32]> {
        let mut data = [0; 40];
        data[..32].copy_from_slice(&parts);
        data[32..].copy_from_slice(&address.to_be_bytes());
        crate::companion::digest(None, &data).ok()
    }
}

// The file exists only for opt-in searches. Neither serials, the group report
// nor the raw case address leave memory. The binding changes with either BLE key.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    binding: [u8; 32],
    identity: Identity,
    deadline: Option<Clock>,
}

#[cfg(not(test))]
fn path(mac: u64) -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some(
        base.join("NTPods")
            .join(format!("case-search-{mac:012x}.dat")),
    )
}

#[cfg(test)]
use tests::path;

fn load(mac: u64, binding: [u8; 32]) -> Option<Saved> {
    let mut bytes = Vec::new();
    std::fs::File::open(path(mac)?)
        .ok()?
        .take(4097)
        .read_to_end(&mut bytes)
        .ok()?;
    decode_saved(&bytes, binding)
}

fn decode_saved(bytes: &[u8], binding: [u8; 32]) -> Option<Saved> {
    let saved: Saved = serde_json::from_slice(&battery_ble::dpapi(bytes, false).ok()?).ok()?;
    (saved.binding == binding).then_some(saved)
}

fn remove(mac: u64) -> bool {
    path(mac).is_some_and(|path| match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    })
}

#[derive(Clone, Copy)]
struct Beacon {
    address: u64,
    observed: Clock,
}

#[derive(Default)]
pub(crate) struct Policy {
    pair: Option<(u64, [u8; 32])>,
    identity: Option<Identity>,
    revision: u64,
    enabled: bool,
    deadline: Option<Clock>,
    pending_deadline: Option<Clock>,
    request_id: u64,
    save_failed: bool,
    closed: bool,
    lid_tick: Option<u64>,
    opened: Option<u64>,
    pending: Option<Beacon>,
    earliest: u64,
    defer_until: u64,
    next_attempt: u64,
    active_until: u64,
    scan: bool,
    playing: bool,
}

impl Policy {
    pub(crate) fn cancel_attempt(&mut self) {
        self.pending = None;
        self.earliest = now().tick;
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn clear_pair(&mut self) {
        *self = Self {
            revision: self.revision.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(crate) fn restore(&mut self, keys: &battery_ble::Keys) {
        let Some(binding) = keys.case_binding() else {
            return;
        };
        if self.pair == Some((keys.mac, binding)) {
            return;
        }
        self.clear_pair();
        self.pair = Some((keys.mac, binding));
        if let Some(saved) = load(keys.mac, binding) {
            self.enabled = true;
            self.identity = Some(saved.identity);
            self.deadline = saved.deadline;
        }
        self.cancel_attempt();
    }

    pub(crate) fn forget_match(&mut self) {
        let pair = self.pair;
        let failed = self.enabled && pair.is_some_and(|(mac, _)| !remove(mac));
        self.clear_pair();
        self.pair = pair;
        self.save_failed = failed;
    }

    pub(crate) fn identify(&mut self, ids: Components, address: u64) -> bool {
        let Some(parts) = ids.fingerprint() else {
            return false;
        };
        let Some(radio) = Identity::radio(parts, address) else {
            return false;
        };
        self.identity = Some(Identity { parts, radio });
        self.cancel_attempt();
        true
    }

    pub(crate) fn matched(&self) -> bool {
        self.identity.is_some()
    }

    pub(crate) fn belongs_to(&self, ids: Components) -> bool {
        self.identity
            .is_some_and(|id| ids.fingerprint() == Some(id.parts))
    }

    pub(crate) fn matches(&self, address: u64) -> bool {
        self.identity
            .is_some_and(|id| Identity::radio(id.parts, address) == Some(id.radio))
    }

    fn persist(&self, deadline: Option<Clock>) -> Option<()> {
        let (mac, binding) = self.pair?;
        let saved = Saved {
            binding,
            identity: self.identity?,
            deadline,
        };
        let bytes = serde_json::to_vec(&saved).ok()?;
        let protected = battery_ble::dpapi(&bytes, true).ok()?;
        crate::atomic_file::write(&path(mac)?, &protected).ok()
    }

    fn set(&mut self, enabled: bool, request_id: u64) {
        self.cancel_attempt();
        self.request_id = request_id;
        if self.enabled == enabled && !self.save_failed {
            return;
        }
        self.save_failed = if enabled {
            self.persist(self.deadline).is_none()
        } else {
            self.pending_deadline = None;
            !self.pair.is_some_and(|(mac, _)| remove(mac))
        };
        // A failed save must never start or continue background connections.
        if self.save_failed {
            self.scan = false;
            return;
        }
        self.enabled = enabled;
        if !self.enabled {
            self.deadline = None;
            self.closed = false;
            self.opened = None;
            self.scan = false;
        }
    }

    fn left(&self, at: Clock) -> Option<u64> {
        self.pending_deadline
            .or(self.deadline)
            .map(|end| end.remaining(at))
    }

    fn background(&self, at: Clock) -> bool {
        self.enabled && !self.save_failed && (self.left(at) != Some(0) || self.opened.is_some())
    }

    fn lid(&mut self, closed: bool, at: Clock) {
        if !self.enabled
            || at.tick < self.earliest
            || self.lid_tick.is_some_and(|last| at.tick <= last)
        {
            return;
        }
        self.lid_tick = Some(at.tick);
        if self.closed && !closed && self.left(at) == Some(0) {
            self.opened = Some(at.tick);
            self.cancel_attempt();
        }
        self.closed = closed;
    }

    fn save_day(&mut self, save: impl FnOnce(&Self, Clock) -> bool) {
        let Some(deadline) = self.pending_deadline.take() else {
            return;
        };
        if save(self, deadline) {
            self.deadline = Some(deadline);
        } else {
            self.save_failed = true;
            self.scan = false;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn offer(&mut self, foreground: bool, address: u64, observed: Clock, at: Clock) {
        if observed.tick < self.earliest
            || observed.tick > at.tick
            || at.tick - observed.tick > FRESH
            || (!foreground && !self.background(at))
        {
            return;
        }
        let starts_day = self.enabled
            && !self.save_failed
            && self.pending_deadline.is_none()
            && (self.deadline.is_none()
                || self.opened.is_some_and(|opened| observed.tick >= opened));
        let pulse = !self.playing
            && observed.tick >= self.defer_until
            && at.tick >= self.next_attempt
            && self
                .pending
                .is_none_or(|old| observed.tick > old.observed.tick);
        if !(starts_day || pulse) || !self.matches(address) {
            return;
        }
        // Leaving Find cancels the pulse. The worker must still save the first
        // connectable observation, even if a newer beacon replaces the pulse.
        if starts_day {
            self.pending_deadline = Some(observed.after(DAY));
            self.opened = None;
            self.revision = self.revision.wrapping_add(1);
        }
        if pulse {
            self.pending = Some(Beacon { address, observed });
        }
    }

    fn finish(&mut self, tick: u64, success: bool) {
        self.pending = None;
        self.next_attempt = tick + if success { PERIOD } else { 60_000 };
        self.active_until = if success { self.next_attempt } else { 0 };
        self.revision = self.revision.wrapping_add(1);
    }

    fn snapshot(&self, foreground: bool, at: Clock) -> CaseKeepAwakeState {
        CaseKeepAwakeState {
            revision: self.revision,
            supported: self.matched() && self.pair.is_some(),
            enabled: self.enabled,
            active: self.matched()
                && self.pair.is_some()
                && (foreground || (self.scan && self.background(at)))
                && at.tick < self.active_until,
            remaining_ms: self.left(at),
            request_id: self.request_id,
            save_failed: self.save_failed,
        }
    }
}

pub(crate) fn snapshot(finder: &Finder) -> CaseKeepAwakeState {
    finder.wake.snapshot(finder.scanning(), now())
}

pub(crate) fn restore(ctx: &Ctx, finder: &mut Finder) {
    let mac = ctx.mac();
    if !finder.selected(&format!("{mac:012x}")) {
        return;
    }
    let keys = ctx.battery_keys.lock().unwrap().clone();
    if let Some(keys) = keys.filter(|k| k.mac == mac) {
        finder.restore_case(&keys);
    }
}

pub(crate) fn set(ctx: &Ctx, device: &str, enabled: bool, request_id: u64) {
    let mut finder = ctx.nearby_finder.lock().unwrap();
    if request_id == 0 || !finder.selected(device) || device != format!("{:012x}", ctx.mac()) {
        return;
    }
    finder.wake.set(enabled, request_id);
    crate::publish_nearby_finder(ctx, &finder);
}

fn observed(stamp: Option<u64>, at: Clock) -> Option<Clock> {
    let wall = stamp?;
    let age = at.wall.checked_sub(wall)?;
    if age > FRESH {
        return None;
    }
    Some(Clock {
        wall,
        tick: at.tick.checked_sub(age)?,
    })
}

pub(crate) fn lid(ctx: &Ctx, mac: u64, closed: bool, stamp: Option<u64>) {
    let Some(at) = observed(stamp, now()) else {
        return;
    };
    let mut finder = ctx.nearby_finder.lock().unwrap();
    if ctx.mac() == mac && finder.selected(&format!("{mac:012x}")) {
        finder.wake.lid(closed, at);
    }
}

pub(crate) fn beacon(
    finder: &mut Finder,
    device: &str,
    address: u64,
    rssi: i16,
    stamp: Option<u64>,
) {
    if !finder.selected(device) || !(-126..=20).contains(&rssi) {
        return;
    }
    let at = now();
    if let Some(event) = observed(stamp, at) {
        let foreground = finder.scanning();
        finder.wake.offer(foreground, address, event, at);
    }
}

fn available(ctx: &Ctx, mac: u64) -> bool {
    if mac == 0
        || ctx.mac() != mac
        || ctx.shutting_down.load(Ordering::Acquire)
        || ctx.capture_active.load(Ordering::Acquire)
        || ctx.mic_on.load(Ordering::Acquire)
        || ctx.paired_target.lock().unwrap().is_some()
    {
        return false;
    }
    let state = ctx.state.lock().unwrap();
    state.device_id == format!("{mac:012x}")
        && (state.connected
            || (!state.dongle.present
                && !state.dongle.ambiguous
                && state.dongle.available_devices.is_empty()))
        && !state.dongle.phone_pairing
        && !state.dongle.microphone_active
        && !state.mic_capture_active
        && !state.mic_uplink_active
        && !matches!(
            state.mic_state.as_str(),
            "starting" | "capturing" | "recovering" | "stopping"
        )
        && !matches!(
            state.playback_state.as_str(),
            "starting" | "streaming" | "playing"
        )
        && state.playback_buffer_target_ms.is_none()
        && !crate::diagnostic_controls::active(&state)
}

fn idle(ctx: &Ctx, mac: u64) -> bool {
    if !available(ctx, mac) {
        return false;
    }
    let connected = ctx.state.lock().unwrap().connected;
    let output = if connected { ctx.volume_target() } else { None };
    !crate::volume::render_activity(output).unwrap_or(true)
        && !crate::hfp_endpoints::Endpoints::new()
            .and_then(|e| e.busy(mac))
            .unwrap_or(true)
}

// Reuse the audio worker's existing render sample. Do not enumerate Windows
// audio sessions for every beacon or every tick of an opt-in day.
pub(crate) fn playback(ctx: &Ctx, mac: u64, idle: bool) {
    let connected = ctx.state.lock().unwrap().connected;
    let mut finder = ctx.nearby_finder.lock().unwrap();
    if ctx.mac() != mac || !finder.selected(&format!("{mac:012x}")) {
        return;
    }
    let wake = &mut finder.wake;
    wake.playing = connected && !idle;
    // Continue listening for verified lid transitions after expiry. This
    // permission never enters the ordinary pairing or battery scan policy.
    wake.scan = idle
        && wake.enabled
        && !wake.save_failed
        && wake.matched()
        && wake.pair.is_some_and(|(owner, _)| owner == mac);
}

pub(crate) fn scanning(ctx: &Ctx) -> bool {
    let mac = ctx.mac();
    let scan = {
        let finder = ctx.nearby_finder.lock().unwrap();
        finder.wake.scan && finder.selected(&format!("{mac:012x}"))
    };
    scan && available(ctx, mac)
}

pub(crate) fn start(ctx: Ctx) {
    {
        let mut finder = ctx.nearby_finder.lock().unwrap();
        restore(&ctx, &mut finder);
        if finder.wake.matched() {
            crate::publish_nearby_finder(&ctx, &finder);
        }
    }
    thread::spawn(move || {
        crate::volume::init();
        while !ctx.shutting_down.load(Ordering::Acquire) {
            step(&ctx);
            thread::sleep(Duration::from_millis(400));
        }
        // A final beacon may have arrived while the worker was asleep.
        step(&ctx);
        ctx.case_awake_done.store(true, Ordering::Release);
    });
}

fn step(ctx: &Ctx) {
    let mac = ctx.mac();
    let device = format!("{mac:012x}");
    let (revision, pair, candidate) = {
        let mut finder = ctx.nearby_finder.lock().unwrap();
        if !finder.selected(&device) || !finder.wake.matched() || finder.wake.pair.is_none() {
            return;
        }
        let wake = &mut finder.wake;
        wake.save_day(|policy, end| policy.persist(Some(end)).is_some());
        if ctx.shutting_down.load(Ordering::Acquire) {
            return;
        }
        (wake.revision, wake.pair, wake.pending)
    };
    let ready = candidate.is_some_and(|b| {
        b.address != mac
            && idle(ctx, mac)
            && crate::bt::paired_aap_name(mac).is_some()
            && crate::bt::paired_device(b.address).is_none()
            && current_pair(ctx) == pair
    });
    let mut finder = ctx.nearby_finder.lock().unwrap();
    if ctx.mac() != mac || finder.wake.revision != revision {
        return;
    }
    let foreground = finder.scanning();
    let at = now();
    let wake = &mut finder.wake;
    // Leave a newly arrived beacon for the next idle check.
    if candidate.is_none() && wake.pending.is_some() {
        return;
    }
    if candidate.is_some() && !ready {
        wake.defer_until = at.tick + 2_000;
    }
    let beacon = wake.pending.take().filter(|b| {
        ready
            && !wake.playing
            && at.tick.saturating_sub(b.observed.tick) <= FRESH
            && (foreground || wake.background(at))
            && b.address != mac
    });
    let status = wake.snapshot(foreground, at);
    let publish = {
        let mut state = ctx.state.lock().unwrap();
        if state.device_id != device {
            return;
        }
        let old = state.case_keep_awake;
        state.case_keep_awake = status;
        old.revision != status.revision
            || old.active != status.active
            || old.remaining_ms.map(|t| t == 0) != status.remaining_ms.map(|t| t == 0)
    };
    if publish {
        ctx.push_state();
    }
    let Some(beacon) = beacon else { return };
    if at.tick < wake.next_attempt || (!foreground && !wake.background(at)) {
        return;
    }
    let owner = wake.revision;
    drop(finder);

    let current = || {
        if !available(ctx, mac) {
            return false;
        }
        let finder = ctx.nearby_finder.lock().unwrap();
        finder.wake.revision == owner
            && !finder.wake.playing
            && finder.selected(&device)
            && (finder.scanning() || finder.wake.background(now()))
    };
    let success = pulse(beacon, current, || {
        idle(ctx, mac) && current_pair(ctx) == pair
    });
    let mut finder = ctx.nearby_finder.lock().unwrap();
    if !finder.selected(&device) || finder.wake.revision != owner {
        return;
    }
    finder.wake.finish(now().tick, success);
    crate::publish_nearby_finder(ctx, &finder);
}

fn current_pair(ctx: &Ctx) -> Option<(u64, [u8; 32])> {
    let keys = ctx.battery_keys.lock().unwrap();
    let keys = keys.as_ref()?;
    Some((keys.mac, keys.case_binding()?))
}

fn wait<T: windows_core::RuntimeType + 'static>(
    operation: IAsyncOperation<T>,
    current: &impl Fn() -> bool,
) -> Option<T> {
    while current() {
        match operation.Status().ok()? {
            AsyncStatus::Completed => return operation.GetResults().ok(),
            AsyncStatus::Started => thread::sleep(Duration::from_millis(40)),
            _ => return None,
        }
    }
    let _ = operation.Cancel();
    None
}

fn pulse(beacon: Beacon, current: impl Fn() -> bool, idle: impl Fn() -> bool) -> bool {
    let end = now().tick + 4_000;
    let live = || current() && now().tick < end;
    let fresh = || live() && now().tick.saturating_sub(beacon.observed.tick) <= FRESH;
    let address = beacon.address;
    if !fresh() {
        return false;
    }
    let Ok(operation) = BluetoothLEDevice::FromBluetoothAddressWithBluetoothAddressTypeAsync(
        address,
        BluetoothAddressType::Public,
    ) else {
        return false;
    };
    let Some(device) = wait(operation, &fresh) else {
        return false;
    };
    let result = (|| {
        if device.BluetoothAddress().ok()? != address
            || device.BluetoothAddressType().ok()? != BluetoothAddressType::Public
            || device.ConnectionStatus().ok()? != BluetoothConnectionStatus::Disconnected
            || device
                .DeviceInformation()
                .ok()?
                .Pairing()
                .ok()?
                .IsPaired()
                .ok()?
            || !fresh()
        {
            return None;
        }
        let session = wait(
            GattSession::FromDeviceIdAsync(&device.BluetoothDeviceId().ok()?).ok()?,
            &fresh,
        )?;
        let mut success = session.CanMaintainConnection().unwrap_or(false)
            && !session.MaintainConnection().unwrap_or(true)
            && idle()
            && session.SessionStatus().ok() == Some(GattSessionStatus::Closed)
            && device.ConnectionStatus().ok() == Some(BluetoothConnectionStatus::Disconnected)
            && device
                .DeviceInformation()
                .and_then(|d| d.Pairing())
                .and_then(|p| p.IsPaired())
                .ok()
                == Some(false)
            && fresh()
            && maintain_once(
                |enabled| session.SetMaintainConnection(enabled).is_ok(),
                || {
                    if !live() {
                        return None;
                    }
                    let connected = session.SessionStatus().ok()? == GattSessionStatus::Active;
                    if !connected {
                        thread::sleep(Duration::from_millis(40));
                    }
                    Some(connected)
                },
            );
        success &= session.Close().is_ok();
        Some(success)
    })();
    device.Close().is_ok() && result == Some(true)
}

// MaintainConnection otherwise waits indefinitely. Release on every exit,
// including a failed setter, timeout, lost owner or unreadable status.
fn maintain_once(
    mut set: impl FnMut(bool) -> bool,
    mut poll: impl FnMut() -> Option<bool>,
) -> bool {
    let mut connected = false;
    if set(true) {
        while let Some(active) = poll() {
            if active {
                connected = true;
                break;
            }
        }
    }
    set(false) && connected
}

#[cfg(test)]
#[path = "case_awake_tests.rs"]
mod tests;
