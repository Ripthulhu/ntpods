//! An explicit, bounded battery report read on the current native AAP session.
//! The receiver owns UARP. No additional reader can consume another service's replies.
mod mtic;
mod reader;

use crate::{aap, device_models::pro_three_9b47, driver::Driver, hearing, Ctx};
use ntpods_ipc::{BatteryHealth, Snapshot};
use reader::Reader;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn eligible(s: &Snapshot, device: &str, session: u64) -> bool {
    s.connected
        && !s.link_stale
        && !device.is_empty()
        && s.device_id == device
        && pro_three_9b47(&s.model, &s.firmware)
        && s.battery_health
            .as_ref()
            .is_some_and(|h| h.session == session && !h.reconnect_required)
}

pub(super) fn request(ctx: &Ctx, device: &str, session: u64) {
    let mut state = ctx.state.lock().unwrap();
    if session != hearing::session() || !eligible(&state, device, session) {
        return;
    }
    let health = state.battery_health.as_mut().unwrap();
    if health.pending {
        return;
    }
    health.pending = true;
    health.unavailable = false;
    drop(state);
    ctx.push_state();
}

fn merge(into: &mut BatteryHealth, report: BatteryHealth, received_ms: u64) {
    for (target, item) in [
        (&mut into.left, report.left),
        (&mut into.right, report.right),
        (&mut into.case, report.case),
    ] {
        let Some(mut item) = item else { continue };
        if let Some(old) = target {
            item.cycles = item.cycles.or(old.cycles);
            item.capacity_deci_mah = item.capacity_deci_mah.or(old.capacity_deci_mah);
            item.temperature_c = item.temperature_c.or(old.temperature_c);
            // Charging durations can only be compared within a single counters report.
            if item.charging_seconds.is_none() && item.wireless_seconds.is_none() {
                item.charging_seconds = old.charging_seconds;
                item.wireless_seconds = old.wireless_seconds;
            }
        }
        item.received_ms = received_ms.max(item.received_ms);
        *target = Some(item);
    }
}

struct Read {
    reader: Reader,
    started: Instant,
    progress: Instant,
    packets: usize,
}

pub(super) struct Session {
    address: u64,
    device: String,
    session: u64,
    read: Option<Read>,
    next_poll: Instant,
    role: Option<u8>,
    switching: bool,
    occupied: bool,
}

impl Session {
    pub(super) fn identify(&mut self, s: &mut Snapshot, changed: bool) -> bool {
        if changed {
            self.read = None;
        }
        if !s.connected || !pro_three_9b47(&s.model, &s.firmware) {
            return s.battery_health.take().is_some();
        }
        if !changed
            && s.battery_health
                .as_ref()
                .is_some_and(|h| h.session == self.session)
        {
            return false;
        }
        s.battery_health = Some(BatteryHealth {
            session: self.session,
            reconnect_required: self.occupied,
            ..Default::default()
        });
        true
    }

    fn yield_transfer(&mut self, state: &mut Snapshot) -> bool {
        self.read = None;
        // A foreign transfer can arrive before the first metadata report.
        self.occupied = true;
        let Some(health) = state.battery_health.as_mut().filter(|h| {
            h.session == self.session && state.device_id == self.device && !h.reconnect_required
        }) else {
            return false;
        };
        health.pending = false;
        health.reconnect_required = true;
        true
    }

    pub(super) fn new(address: u64, session: u64) -> Self {
        Self {
            address,
            device: format!("{address:012x}"),
            session,
            read: None,
            next_poll: Instant::now(),
            role: None,
            switching: false,
            occupied: false,
        }
    }

    fn current(&self, ctx: &Ctx) -> bool {
        self.address == ctx.mac()
            && self.session == hearing::session()
            && !ctx.shutting_down.load(Ordering::Acquire)
            && !ctx.wants_reconnect.load(Ordering::Acquire)
            && ctx.connect_requested.load(Ordering::Acquire)
            && !ctx.mic_on.load(Ordering::Acquire)
            && !ctx.capture_active.load(Ordering::Acquire)
            && !self.switching
            && !self.occupied
            && {
                let s = ctx.state.lock().unwrap();
                eligible(&s, &self.device, self.session)
                    && !s.mic_uplink_active
                    && !s
                        .hardware_check
                        .as_ref()
                        .is_some_and(|check| check.is_active())
                    && s.battery_health
                        .as_ref()
                        .is_some_and(|health| health.pending)
            }
    }

    fn finish(&mut self, ctx: &Ctx, publish: bool) {
        let read = self.read.take();
        if self.address != ctx.mac() || self.session != hearing::session() {
            return;
        }
        let mut state = ctx.state.lock().unwrap();
        if state.device_id != self.device {
            return;
        }
        let Some(health) = state
            .battery_health
            .as_mut()
            .filter(|h| h.session == self.session && h.pending)
        else {
            return;
        };
        let reports = read
            .filter(|r| publish && r.reader.identified())
            .map(|r| r.reader.reports);
        health.unavailable = reports
            .as_ref()
            .is_none_or(|r| r.left.is_none() && r.right.is_none() && r.case.is_none());
        if let Some(reports) = reports {
            merge(health, reports, 0);
        }
        health.pending = false;
        drop(state);
        ctx.push_state();
    }

    pub(super) fn poll(&mut self, ctx: &Ctx, driver: &Driver) {
        let now = Instant::now();
        if now < self.next_poll {
            return;
        }
        self.next_poll = now + Duration::from_millis(100);
        if self.read.is_none()
            && !ctx
                .state
                .lock()
                .unwrap()
                .battery_health
                .as_ref()
                .is_some_and(|h| h.pending)
        {
            return;
        }
        if !self.current(ctx) {
            self.finish(ctx, false);
            return;
        }
        if let Some(active) = &self.read {
            if active.started.elapsed() >= Duration::from_secs(60)
                || active.progress.elapsed() >= Duration::from_secs(5)
            {
                self.finish(ctx, true);
            }
            return;
        }
        let (reader, sync) = Reader::start();
        self.read = Some(Read {
            reader,
            started: now,
            progress: now,
            packets: 0,
        });
        if driver.send_settings(&sync).is_err() {
            self.finish(ctx, false);
        }
    }

    pub(super) fn receive(&mut self, ctx: &Ctx, driver: &Driver, data: &[u8]) {
        match data {
            [4, 0, 4, 0, 0x47 | 0x48, 0, ..] => {
                self.switching = true;
                self.role = None;
                if self.read.is_some() {
                    self.finish(ctx, false);
                }
            }
            [4, 0, 4, 0, 0x49 | 0x4a, 0, ..] => self.switching = false,
            [4, 0, 4, 0, 8, 0, role, _, _, _] => {
                if self.role.replace(*role).is_some_and(|old| old != *role) && self.read.is_some() {
                    self.finish(ctx, false);
                }
                self.switching = !matches!(*role, 1 | 2);
            }
            [4, 0, 4, 0, 0x1d, 0, ..] if aap::parse_metadata(data).is_none() => {
                self.read = None;
                let mut state = ctx.state.lock().unwrap();
                if self.address == ctx.mac()
                    && self.session == hearing::session()
                    && state.battery_health.take().is_some()
                {
                    drop(state);
                    ctx.push_state();
                }
            }
            [4, 0, 4, 0, 0x4f, 0, ..] => {
                // Yield the session to any pre-existing controller or non-MTIC transfer.
                if reader::other_transfer(data) {
                    let mut state = ctx.state.lock().unwrap();
                    if self.address == ctx.mac()
                        && self.session == hearing::session()
                        && self.yield_transfer(&mut state)
                    {
                        drop(state);
                        ctx.push_state();
                    }
                    return;
                }
                if self.read.is_none() {
                    return;
                }
                if !self.current(ctx) {
                    self.finish(ctx, false);
                    return;
                }
                let active = self.read.as_mut().unwrap();
                active.packets += 1;
                if active.packets > 2048
                    || active.started.elapsed() >= Duration::from_secs(60)
                    || active.progress.elapsed() >= Duration::from_secs(5)
                {
                    self.finish(ctx, true);
                    return;
                }
                let previous = active.reader.progress;
                let Some(messages) = active.reader.receive(data, crate::unix_millis()) else {
                    self.finish(ctx, false);
                    return;
                };
                if active.reader.progress != previous {
                    active.progress = Instant::now();
                }
                for message in messages {
                    if !self.current(ctx) || driver.send_settings(&message).is_err() {
                        self.finish(ctx, false);
                        break;
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
