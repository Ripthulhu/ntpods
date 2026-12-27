//! The Pico validates the case against this pair. Windows owns the foreground
//! request and the optional per-pair deadline, never a case address or a key.
use super::*;
use crate::dongle_protocol::spec::{
    case_finder::{self as wire, action},
    nearby_finder as signal,
};
use ntpods_ipc::NearbyFinderState;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

const DAY: u64 = 86_400_000;
const REQUEST_TIMEOUT: Duration = Duration::from_millis(250);
type Clock = [u64; 2];

fn now() -> Clock {
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    [wall.as_millis() as u64, unsafe { GetTickCount64() }]
}

// Uptime includes sleep. Use the wall deadline across a reboot and never
// increase the remaining interval when the wall clock moves backwards.
fn remaining(end: Clock, at: Clock) -> u64 {
    let wall = end[0].saturating_sub(at[0]);
    if wall > DAY {
        return 0;
    }
    if at[1] < end[1].saturating_sub(DAY) {
        wall
    } else {
        wall.min(end[1].saturating_sub(at[1]))
    }
}

#[derive(Default)]
pub(super) struct Lid {
    target: FinderTarget,
    closed: bool,
    opened: Option<Clock>,
}

impl Lid {
    pub(super) fn observe(&mut self, d: &DongleState) {
        let eligible = d.selected && d.capabilities & capability::CASE_LID_EVENTS != 0;
        if !self.target.matches(d) || !eligible {
            *self = Self {
                target: FinderTarget::of(d),
                ..Default::default()
            };
        }
        if !eligible || !self.target.matches(d) {
            return;
        }
        self.edge(d.capabilities, now);
    }

    fn edge(&mut self, flags: u16, clock: impl FnOnce() -> Clock) {
        // Only a verified Closed → Open edge counts. The basic report holds
        // each edge for several polls, including while the health worker is busy.
        match flags & (capability::CASE_LID_CLOSED | capability::CASE_LID_OPEN) {
            capability::CASE_LID_CLOSED => self.closed = true,
            capability::CASE_LID_OPEN if self.closed => {
                self.closed = false;
                self.opened = Some(clock());
            }
            _ => {}
        }
    }

    fn consume_opening(&mut self, d: &DongleState, opening: Option<Clock>) {
        // A wall clock correction before the first match can put this opening
        // past the new deadline. Preserve any newer edge seen during the save.
        if self.target.matches(d) && self.opened == opening {
            self.opened = None;
        }
    }
}

#[derive(Default)]
pub(super) struct Search {
    poll_at: Option<Instant>,
    unsupported: bool,
    queried: bool,
    probed: bool,
    pub(super) can_identify: bool,
    failed_save: Option<String>,
}

pub(crate) fn retain_finders(next: &mut DongleHealthState, old: &DongleHealthState) {
    next.nearby_finder = old.nearby_finder.clone();
    next.case_finder = old.case_finder.clone();
    next.case_keep_awake_supported = old.case_keep_awake_supported;
    next.case_keep_awake_enabled = old.case_keep_awake_enabled;
    next.case_keep_awake_active = old.case_keep_awake_active;
    next.case_keep_awake_remaining_ms = old.case_keep_awake_remaining_ms;
}

fn eligible_model(model: &str, firmware: &str) -> bool {
    matches!(model, "A3063" | "A3064" | "A3065") && firmware == "9B47"
}

pub(super) fn complete_metadata(data: &[u8]) -> bool {
    let Some((model, firmware, _)) = aap::parse_metadata(data) else {
        return false;
    };
    if !eligible_model(&model, &firmware) {
        return false;
    }
    // parse_metadata validates all eleven terminated fields, including packed firmware.
    let fields = data[11..].split(|b| *b == 0).take(11).collect::<Vec<_>>();
    let serials = [fields[3], fields[8], fields[9]];
    serials.iter().enumerate().all(|(index, id)| {
        (1..=20).contains(&id.len())
            && id.iter().any(|b| *b != b'0')
            && id
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && !serials[..index].contains(id)
    })
}

struct Status {
    finder: NearbyFinderState,
    lease: Option<u32>,
}

fn decode(bytes: &[u8], revision: u64) -> Option<Status> {
    use signal::*;
    if bytes.len() != SIZE || bytes[VERSION_OFFSET] != VERSION {
        return None;
    }
    let word = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let flags = bytes[STATE_OFFSET];
    let state = flags & !(IDENTITY_AVAILABLE_FLAG | wire::LEASE_FLAG);
    let known = flags & IDENTITY_AVAILABLE_FLAG != 0;
    let leased = flags & wire::LEASE_FLAG != 0;
    let session = word(SESSION_OFFSET);
    let age = word(LAST_HEARD_AGE_MILLISECONDS_OFFSET);
    let rssi = bytes[RSSI_OFFSET] as i8;
    let heard = age != AGE_UNKNOWN;
    if state > state::PAUSED
        || (leased && (!known || session == 0 || state == state::STOPPED))
        || (heard && (!leased || !(-126..=20).contains(&rssi)))
        || (heard != (word(MATCHED_REPORTS_OFFSET) > 0))
        || (!heard && rssi != RSSI_UNKNOWN as i8)
        || (matches!(state, state::HEARD | state::OLD_READING) && !heard)
        || (state == state::LISTENING && heard)
        || (state == state::OLD_READING && age < wire::OLD_READING_AFTER_MILLISECONDS)
        || (state == state::HEARD && age >= wire::OLD_READING_AFTER_MILLISECONDS)
        || (!leased && state != state::STOPPED)
    {
        return None;
    }
    let active = leased && known && state != state::STOPPED;
    let fresh = active && heard && age < wire::OLD_READING_AFTER_MILLISECONDS;
    Some(Status {
        // Firmware assigns a nonzero session to an accepted Renew even before
        // the group reply. Only the lease flag authorizes showing a live signal.
        lease: (session != 0).then_some(session),
        finder: NearbyFinderState {
            available_identity: known,
            active,
            paused: active && state == state::PAUSED,
            revision,
            rssi: fresh.then_some(i16::from(rssi)),
            last_heard_age_ms: (active && heard).then_some(u64::from(age)),
            ..Default::default()
        },
    })
}

pub(crate) fn case_stop_matches(ctx: &Ctx, bytes: &[u8]) -> bool {
    let state = ctx.state.lock().unwrap();
    let mut f = ctx.dongle_health.finder.lock().unwrap();
    let Some((target, lease)) = f.case_lease else {
        return false;
    };
    if !target.matches(&state.dongle) {
        return false;
    }
    // Never retry an uncertain stop. The short firmware lease will expire.
    f.case_lease = None;
    decode(bytes, 0).is_some_and(|s| s.lease == Some(lease))
}

pub(crate) fn owns_case(ctx: &Ctx, d: &DongleState) -> bool {
    ctx.dongle_health
        .finder
        .lock()
        .unwrap()
        .case_lease
        .is_some_and(|(target, _)| target.matches(d))
}

#[derive(Clone, PartialEq, Eq)]
struct Demand {
    foreground: Option<u64>,
    enabled: Option<String>,
    deadline: Option<Clock>,
    opening: Option<Clock>,
}

impl Demand {
    fn read(ctx: &Ctx, d: &DongleState, address: u64) -> Self {
        let (foreground, opening) = {
            let f = ctx.dongle_health.finder.lock().unwrap();
            (
                f.selected
                    .filter(|(target, _)| target.matches(d))
                    .map(|(_, owner)| owner),
                f.lid.opened.filter(|_| f.lid.target.matches(d)),
            )
        };
        let prefs = ctx.companion_preferences.lock().unwrap();
        let enabled = prefs
            .get(address, "case_keep_awake")
            .filter(|p| {
                d.capabilities & capability::EXPLICIT_ROUTING_HANDOVER != 0
                    && p.origin == "pc"
                    && p.value == true
            })
            .map(|p| p.rev.clone());
        let deadline = enabled.as_ref().and_then(|_| prefs.case_deadline(address));
        Self {
            foreground,
            enabled,
            deadline,
            opening,
        }
    }

    fn left(&self, at: Clock) -> Option<u64> {
        let end = self.deadline?;
        // Check the opening itself against both deadlines. Uptime can expire
        // first after a wall clock correction.
        if self
            .opening
            .is_some_and(|edge| edge[0] >= end[0] || edge[1] >= end[1])
        {
            return None;
        }
        Some(remaining(end, at))
    }

    fn wants(&self, at: Clock, failed: Option<&String>) -> bool {
        self.foreground.is_some()
            || (self.enabled.is_some()
                && self.enabled.as_ref() != failed
                && self.left(at) != Some(0))
    }

    fn fresh_match(&self, at: Clock, age: u64) -> bool {
        age <= 2000
            && (self.deadline.is_none()
                || self
                    .opening
                    .is_some_and(|opened| at[1].saturating_sub(opened[1]) >= age))
    }
}

impl Worker {
    fn discover_case(&mut self, ctx: &Ctx, d: &DongleState, address: u64, demand: Demand) {
        let needed = capability::SETTINGS_TRANSPORT | capability::SETTINGS_WORKFLOW_LEASE;
        if self.case_search.queried
            || !self.case_search.can_identify
            || !d.connected
            || !d.controls_ready
            || d.microphone_active
            || d.phone_pairing
            || d.capabilities & needed != needed
            || !eligible_model(&self.health.model, &self.health.firmware)
        {
            return;
        }
        let Ok(mut rpc) = Session::open(ctx.clone(), d.session, d.generation) else {
            return;
        };
        let target = self.target;
        let current = ctx.clone();
        let limit = Instant::now() + Duration::from_secs(3);
        let allowed = std::sync::Arc::new(move || {
            let d = current.state.lock().unwrap().dongle.clone();
            target.matches(&d)
                && d.selected
                && d.connected
                && d.controls_ready
                && !d.pending
                && !d.microphone_active
                && !d.phone_pairing
                && !busy(&current)
                && Instant::now() < limit
                && current.dongle.inventory_ready()
                && demand.wants(now(), None)
                && Demand::read(&current, &d, address) == demand
        });
        ctx.dongle_health
            .initializing
            .store(true, Ordering::Release);
        let _ =
            rpc.case_identity_request(allowed, &mut self.case_search.queried, complete_metadata);
        drop(rpc);
        ctx.dongle_health
            .initializing
            .store(false, Ordering::Release);
    }

    pub(super) fn poll_case_finder(&mut self, ctx: &Ctx) {
        let instant = Instant::now();
        if self.case_search.poll_at.is_some_and(|at| instant < at) {
            return;
        }
        let d = ctx.state.lock().unwrap().dongle.clone();
        if !self.target.matches(&d)
            || !d.selected
            || d.pair_token == 0
            || d.capabilities & capability::TYPED_FEATURES == 0
            || !ctx.dongle.inventory_ready()
        {
            return;
        }
        let Some(address) = d
            .paired_device_id
            .as_ref()
            .and_then(|id| u64::from_str_radix(id, 16).ok())
            .filter(|address| *address != 0 && *address < 0xffff_ffff_ffff)
        else {
            return;
        };
        let demand = Demand::read(ctx, &d, address);
        let at = now();
        self.health.case_keep_awake_enabled = demand.enabled.is_some();
        self.health.case_keep_awake_remaining_ms = demand.left(at);
        if d.pending || busy(ctx) {
            return;
        }
        self.case_search.poll_at = Some(instant + Duration::from_secs(1));
        // A saved opt-in can still be turned off on older dongle firmware.
        if self.case_search.unsupported {
            return;
        }
        let eligible = self.health.case_finder.available_identity
            || eligible_model(&self.health.model, &self.health.firmware);
        // The microphone suspends scanning and case identification. Keep the
        // initial probe, open Find window and existing leases working.
        let defer_start = d.microphone_active
            && demand.foreground.is_none()
            && !self.health.case_finder.available_identity
            && !owns_case(ctx, &d);
        let wanted =
            eligible && !defer_start && demand.wants(at, self.case_search.failed_save.as_ref());
        let action = if wanted {
            action::RENEW
        } else if owns_case(ctx, &d) {
            action::STOP
        } else {
            if self.case_search.probed {
                self.health.case_keep_awake_supported = eligible;
                return;
            }
            action::PROBE
        };
        let result =
            Session::open_local(ctx.clone(), d.session, d.generation).and_then(|mut rpc| {
                if action == action::RENEW {
                    let current = ctx.clone();
                    let request = demand.clone();
                    let target = self.target;
                    rpc.restrict(std::sync::Arc::new(move || {
                        let d = current.state.lock().unwrap().dongle.clone();
                        target.matches(&d)
                            && d.selected
                            && !d.pending
                            && request.wants(now(), None)
                            && Demand::read(&current, &d, address) == request
                    }));
                }
                rpc.feature_until(&[feature::CASE_FINDER, action], instant + REQUEST_TIMEOUT)
            });
        let revision = self.health.case_finder.revision.wrapping_add(1);
        let response = match result {
            Ok(bytes) => decode(&bytes, revision),
            Err(error) => {
                self.case_search.unsupported = error == crate::dongle_rpc::UNSUPPORTED_FEATURE;
                None
            }
        };
        let Some(status) = response else {
            self.case_search.probed = false;
            self.health.case_finder = NearbyFinderState {
                revision,
                ..Default::default()
            };
            self.health.case_keep_awake_active = false;
            self.health.case_keep_awake_supported = false;
            return;
        };
        self.case_search.probed = true;
        let known = status.finder.available_identity;
        let supported = known || eligible_model(&self.health.model, &self.health.firmware);
        self.health.case_keep_awake_supported = supported;
        if action == action::RENEW {
            ctx.dongle_health.finder.lock().unwrap().case_lease =
                status.lease.map(|lease| (FinderTarget::of(&d), lease));
        }
        let current = ctx.state.lock().unwrap().dongle.clone();
        let still_wanted = wanted
            && self.target.matches(&current)
            && current.selected
            && Demand::read(ctx, &current, address) == demand
            && status.lease.is_some();
        self.health.case_keep_awake_active = still_wanted && status.finder.active;
        self.health.case_finder = if still_wanted && demand.foreground.is_some() {
            status.finder.clone()
        } else {
            NearbyFinderState {
                revision,
                available_identity: known,
                ..Default::default()
            }
        };
        if !still_wanted {
            return;
        }
        if !known {
            // The firmware confirms the asynchronous indication itself. An ATT
            // write receipt does not identify a case or update either signal.
            self.discover_case(ctx, &current, address, demand);
            return;
        }
        let Some(ref rev) = demand.enabled else {
            return;
        };
        if self.health.case_keep_awake_remaining_ms.is_none()
            && self.case_search.failed_save.as_ref() != Some(rev)
            && !status.finder.paused
            && status
                .finder
                .last_heard_age_ms
                .is_some_and(|age| demand.fresh_match(at, age))
        {
            let deadline = at.map(|clock| clock + DAY);
            if ctx
                .companion_preferences
                .lock()
                .unwrap()
                .save_case_deadline(address, rev, deadline)
            {
                ctx.dongle_health
                    .finder
                    .lock()
                    .unwrap()
                    .lid
                    .consume_opening(&current, demand.opening);
                self.health.case_keep_awake_remaining_ms = Some(DAY);
            } else {
                // A restart must not silently grant an extra day on a failed save.
                self.case_search.failed_save = Some(rev.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_finder_never_displays_unverified_or_stale_reports() {
        use signal::*;
        let mut bytes = [0; SIZE];
        bytes[VERSION_OFFSET] = VERSION;
        bytes[RSSI_OFFSET] = RSSI_UNKNOWN as u8;
        bytes[LAST_HEARD_AGE_MILLISECONDS_OFFSET..][..4]
            .copy_from_slice(&AGE_UNKNOWN.to_le_bytes());
        assert_eq!(decode(&bytes, 9).unwrap().lease, None);
        bytes[STATE_OFFSET] = IDENTITY_AVAILABLE_FLAG | wire::LEASE_FLAG | state::OLD_READING;
        bytes[RSSI_OFFSET] = (-61i8) as u8;
        bytes[MATCHED_REPORTS_OFFSET] = 1;
        bytes[LAST_HEARD_AGE_MILLISECONDS_OFFSET..][..4].copy_from_slice(&15000u32.to_le_bytes());
        assert!(decode(&bytes, 10).is_none());
        bytes[SESSION_OFFSET] = 4;
        let old = decode(&bytes, 11).unwrap();
        assert_eq!(old.finder.revision, 11);
        assert_eq!(old.finder.rssi, None);
        bytes[STATE_OFFSET] = IDENTITY_AVAILABLE_FLAG | wire::LEASE_FLAG | state::HEARD;
        assert!(decode(&bytes, 12).is_none());
        bytes[LAST_HEARD_AGE_MILLISECONDS_OFFSET..][..4].copy_from_slice(&14999u32.to_le_bytes());
        assert_eq!(decode(&bytes, 13).unwrap().finder.rssi, Some(-61));
        bytes[STATE_OFFSET] &= !IDENTITY_AVAILABLE_FLAG;
        assert!(decode(&bytes, 14).is_none());
    }

    #[test]
    fn case_finder_clock_rollback_cannot_reuse_an_opening_for_another_day() {
        let d = DongleState {
            present: true,
            selected: true,
            session: 1,
            pair_token: 2,
            ..Default::default()
        };
        let mut lid = Lid {
            target: FinderTarget::of(&d),
            ..Default::default()
        };
        let opened = [3 * DAY, DAY + 5000];
        lid.edge(capability::CASE_LID_CLOSED, || unreachable!());
        lid.edge(capability::CASE_LID_OPEN, || opened);
        let first_match = [2 * DAY, DAY + 6000];
        let mut demand = Demand {
            foreground: None,
            enabled: Some("pc".into()),
            deadline: Some(opened),
            opening: lid.opened,
        };
        assert_eq!(demand.left(first_match), None);
        assert!(demand.fresh_match(first_match, 100));
        let end = first_match.map(|n| n + DAY);
        demand.deadline = Some(end);
        lid.consume_opening(&d, demand.opening);
        lid.edge(capability::CASE_LID_OPEN, || panic!("repeated open"));
        demand.opening = lid.opened;
        assert_eq!(demand.left(first_match.map(|n| n + 1000)), Some(DAY - 1000));
        assert!(!demand.wants(end, None));

        lid.edge(capability::CASE_LID_CLOSED, || unreachable!());
        lid.edge(capability::CASE_LID_OPEN, || end);
        lid.consume_opening(&d, Some(opened));
        let replacement = DongleState { pair_token: 3, ..d };
        lid.consume_opening(&replacement, Some(end));
        demand.opening = lid.opened;
        assert!(demand.wants(end, None));
    }

    #[test]
    fn case_finder_timer_rejects_old_edges_and_signals() {
        let end = [DAY + 5000, DAY + 1000];
        assert_eq!(remaining(end, [end[0] - 100, end[1] - 20]), 20);
        assert_eq!(remaining(end, [end[0] - 100, 10]), 100);
        assert_eq!(remaining(end, [100, 10]), 0);
        let mut demand = Demand {
            foreground: None,
            enabled: Some("pc".into()),
            deadline: Some(end),
            opening: Some(end.map(|n| n - 1)),
        };
        assert_eq!(demand.left(end), Some(0));
        demand.opening = Some([end[0] - 100, end[1]]);
        assert_eq!(demand.left([end[0] - 50, end[1] + 50]), None);
        demand.opening = Some([end[0], 10]);
        assert_eq!(demand.left([end[0] + 50, 60]), None);
        let opened = end.map(|n| n + 100);
        demand.opening = Some(opened);
        let at = opened.map(|n| n + 100);
        assert_eq!(demand.left(at), None);
        assert!(!demand.fresh_match(at, 101));
        assert!(demand.fresh_match(at, 100));
        let mut lid = Lid::default();
        lid.edge(capability::CASE_LID_OPEN, || panic!("initial open"));
        lid.edge(capability::CASE_LID_CLOSED, || unreachable!());
        lid.edge(capability::CASE_LID_OPEN, || opened);
        lid.edge(capability::CASE_LID_OPEN, || panic!("repeated open"));
        assert_eq!(lid.opened, Some(opened));
    }
}
