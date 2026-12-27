//! Pro 3 / 9B47 temporary charging exception. The case does not acknowledge it.
use crate::{device_models, hearing, host_clock, Ctx};
use ntpods_ipc::Snapshot;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

const LIMIT: u8 = 0x3B;
const WINDOW_SECONDS: u32 = 4 * 3600;

#[derive(Default)]
pub(super) struct Requests(BTreeMap<String, (Instant, u32)>);

impl Requests {
    fn begin(&mut self, state: &mut Snapshot, now: Instant) -> bool {
        if self
            .0
            .get(&state.device_id)
            .is_some_and(|(sent, _)| now.saturating_duration_since(*sent) < Duration::from_secs(5))
        {
            return false;
        }
        // A retry can clear the prediction and then lose its connection before the window write.
        self.0.remove(&state.device_id);
        state.charge_to_full_requested_until = None;
        true
    }

    fn finish(&mut self, state: &mut Snapshot, until: Option<u32>) {
        state.charge_to_full_failed = until.is_none();
        state.charge_to_full_requested_until = until;
        if let Some(end) = until {
            self.0
                .insert(state.device_id.clone(), (Instant::now(), end));
        }
    }

    pub(super) fn refresh(&mut self, state: &mut Snapshot, now: u64) -> bool {
        if self.0.is_empty() && state.charge_to_full_requested_until.is_none() {
            return false;
        }
        self.0.retain(|_, (_, end)| u64::from(*end) > now);
        let until = self.0.get(&state.device_id).map(|(_, end)| *end);
        let changed = state.charge_to_full_requested_until != until;
        state.charge_to_full_requested_until = until;
        changed
    }
}

fn ready(state: &Snapshot, device_id: &str, session: u64) -> bool {
    state.connected
        && !state.link_stale
        && crate::command_targets_selected_pair(Some(device_id), &state.device_id)
        && session != 0
        && state
            .battery_health
            .as_ref()
            .is_some_and(|h| h.session == session)
        && device_models::pro_three_9b47(&state.model, &state.firmware)
        && state.charge_limit_fresh
        && state.device_controls.get(&LIMIT) == Some(&1)
        && !state.device_controls_pending.contains_key(&LIMIT)
        && !state.device_controls_requested.contains_key(&LIMIT)
}

fn send(now: SystemTime, mut write: impl FnMut(&[u8]) -> bool) -> Option<u32> {
    let clock = host_clock::packet(now).ok()?;
    let start = u32::from_le_bytes(clock[6..10].try_into().unwrap());
    let end = start.checked_add(WINDOW_SECONDS)?;
    if start == 0 {
        return None;
    }
    // Clear the current optimized charging prediction before opening the timed
    // window. Neither operation changes the user's regular 09/3B preference.
    let mut clear = [0; 21];
    clear[..13].copy_from_slice(&[4, 0, 4, 0, 0x17, 0, 0, 0, 2, 0, 9, 0, 1]);
    let mut window = [0; 25];
    window[..9].copy_from_slice(&[4, 0, 4, 0, 0x59, 0, 17, 0, 1]);
    window[9..17].copy_from_slice(&u64::from(start).to_le_bytes());
    window[17..].copy_from_slice(&u64::from(end).to_le_bytes());
    (write(&clock) && write(&clear) && write(&window)).then_some(end)
}

pub(super) fn request(ctx: &Ctx, device_id: &str, session: u64) {
    let _write = ctx.settings_write.lock().unwrap();
    let connection = ctx.connect_requested.snapshot();
    let Some(driver) = ctx.driver_cell.lock().unwrap().clone() else {
        return;
    };
    let current = || {
        !ctx.shutting_down.load(Ordering::Acquire)
            && !ctx.user_disconnected.load(Ordering::Acquire)
            && !ctx.wants_reconnect.load(Ordering::Acquire)
            && ctx.connect_requested.load(Ordering::Acquire)
            && ctx.connect_requested.is_current(connection)
            && hearing::session() == session
            && ctx
                .driver_cell
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|d| d.same_handle(&driver))
    };
    if !current() {
        return;
    }
    {
        let mut requests = ctx.charge_requests.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if !ready(&state, device_id, session) || !requests.begin(&mut state, Instant::now()) {
            return;
        }
    }
    let until = send(SystemTime::now(), |packet| {
        current()
            && ready(&ctx.state.lock().unwrap(), device_id, session)
            && driver.send_settings(packet).is_ok()
    });
    if !current() {
        return;
    }
    {
        let mut requests = ctx.charge_requests.lock().unwrap();
        let mut state = ctx.state.lock().unwrap();
        if !crate::command_targets_selected_pair(Some(device_id), &state.device_id)
            || hearing::session() != session
        {
            return;
        }
        requests.finish(&mut state, until);
        if until.is_some() {
            crate::log("charge to full: sent three packets, case acceptance unconfirmed");
        }
    }
    ctx.push_state();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_settings::PendingSettings;
    use std::time::UNIX_EPOCH;

    const ID: &str = "001122334455";

    #[test]
    fn clock_prediction_and_window_share_one_instant_and_never_set_the_preference() {
        let mut frames = Vec::new();
        let end = send(
            UNIX_EPOCH + Duration::new(1_796_463_691, 461_338_000),
            |p| {
                frames.push(p.to_vec());
                true
            },
        );
        assert_eq!(end, Some(1_796_478_091));
        assert_eq!(frames.len(), 3);
        assert_eq!(
            &frames[0][..16],
            &[4, 0, 4, 0, 0x1b, 0, 0x4b, 0xdc, 0x13, 0x6b, 0x1a, 0x0a, 7, 0, 25, 0]
        );
        assert_eq!(&frames[0][16..], b"2026-12-05T09:41:31+00:00");
        assert_eq!(
            frames[1],
            [4, 0, 4, 0, 0x17, 0, 0, 0, 2, 0, 9, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(&frames[2][..9], &[4, 0, 4, 0, 0x59, 0, 17, 0, 1]);
        assert_eq!(&frames[2][9..17], &1_796_463_691u64.to_le_bytes());
        assert_eq!(&frames[2][17..], &1_796_478_091u64.to_le_bytes());
    }

    #[test]
    fn invalid_clock_and_partial_writes_stop_the_sequence() {
        let last = UNIX_EPOCH + Duration::from_secs(u64::from(u32::MAX - WINDOW_SECONDS));
        for invalid in [UNIX_EPOCH, last + Duration::from_secs(1)] {
            assert_eq!(send(invalid, |_| panic!("invalid clock")), None);
        }
        assert_eq!(send(last, |_| true), Some(u32::MAX));
        for stop in 1..=3 {
            let mut attempts = 0;
            assert_eq!(
                send(last, |_| {
                    attempts += 1;
                    attempts != stop
                }),
                None
            );
            assert_eq!(attempts, stop);
        }
    }

    #[test]
    fn only_a_current_profile_and_confirmed_charge_limit_can_start() {
        let mut state = Snapshot {
            connected: true,
            device_id: ID.into(),
            model: "A3063".into(),
            firmware: "9B47".into(),
            ..Default::default()
        };
        let mut pending = PendingSettings::default();
        pending.confirm_control(&mut state, LIMIT, 1);
        assert!(!ready(&state, ID, 7));
        state.battery_health = Some(ntpods_ipc::BatteryHealth {
            session: 7,
            ..Default::default()
        });
        assert!(ready(&state, ID, 7));
        assert!(!ready(&state, "001122334456", 7));
        assert!(!ready(&state, ID, 8));
        state.firmware = "9B48".into();
        assert!(!ready(&state, ID, 7));
        state.firmware = "9B47".into();
        state.model = "A3047".into();
        assert!(!ready(&state, ID, 7));
        state.model = "A3065".into();
        let token = pending.begin_control(&mut state, LIMIT, 2, false);
        assert!(!ready(&state, ID, 7));
        pending.finish_control(&mut state, LIMIT, 2, token, false);
        assert!(!ready(&state, ID, 7));
        assert!(pending.confirm_control(&mut state, LIMIT, 1));
        assert!(ready(&state, ID, 7));
        for raw in [2, 0, 0x101] {
            pending.confirm_control(&mut state, LIMIT, raw);
            assert!(!ready(&state, ID, 7));
        }
        state.charge_to_full_failed = true;
        pending.reset(&mut state);
        assert!(!state.charge_to_full_failed);
        assert!(!state.charge_limit_fresh);
    }

    #[test]
    fn duplicate_taps_and_receipt_expiry_are_pair_scoped() {
        let mut requests = Requests::default();
        let now = Instant::now();
        requests.0.insert(ID.into(), (now, 100));
        let mut state = Snapshot::default();
        assert!(!requests.refresh(&mut state, 90));
        state.device_id = ID.into();
        assert!(requests.refresh(&mut state, 90));
        assert!(!requests.begin(&mut state, now + Duration::from_millis(4999)));
        assert_eq!(state.charge_to_full_requested_until, Some(100));
        assert!(requests.refresh(&mut state, 100));
        assert_eq!(state.charge_to_full_requested_until, None);
    }

    #[test]
    fn failed_window_write_replaces_only_this_pairs_previous_deadline() {
        let now = Instant::now();
        let mut requests = Requests::default();
        requests.0.insert(ID.into(), (now, 100));
        requests.0.insert("001122334456".into(), (now, 110));
        let mut state = Snapshot {
            device_id: ID.into(),
            device_settings_error: Some("Other setting".into()),
            ..Default::default()
        };
        assert!(requests.refresh(&mut state, 90));
        assert!(requests.begin(&mut state, now + Duration::from_secs(5)));
        let mut writes = Vec::new();
        let until = send(UNIX_EPOCH + Duration::from_secs(90), |packet| {
            writes.push(packet[4]);
            packet[4] != 0x59
        });
        assert_eq!(writes, [0x1b, 0x17, 0x59]);
        requests.finish(&mut state, until);
        assert!(state.charge_to_full_failed);
        assert!(!requests.refresh(&mut state, 91));
        assert_eq!(state.charge_to_full_requested_until, None);
        assert!(requests.begin(&mut state, now + Duration::from_secs(6)));
        requests.finish(&mut state, Some(120));
        assert!(!state.charge_to_full_failed);
        assert_eq!(state.charge_to_full_requested_until, Some(120));
        assert_eq!(
            state.device_settings_error.as_deref(),
            Some("Other setting")
        );

        state.device_id = "001122334456".into();
        assert!(requests.refresh(&mut state, 91));
        assert_eq!(state.charge_to_full_requested_until, Some(110));
    }
}
