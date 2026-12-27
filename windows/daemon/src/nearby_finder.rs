//! A temporary, selected-pair BLE signal view. No advertisement starts audio.

use crate::case_group::Components;
use ntpods_ipc::NearbyFinderState;
use std::collections::VecDeque;

const WINDOW: usize = 7;
const TREND_WINDOW: usize = 5;
pub(crate) const MAX_AGE_MS: u64 = 10_000;
// Each accepted setup beacon publishes a full daemon snapshot.
const CASE_METER_INTERVAL_MS: u64 = 200;

#[derive(Default)]
pub struct Finder {
    revision: u64,
    state_revision: u64,
    case_revision: u64,
    active: bool,
    paused: bool,
    device_id: String,
    available_identity: bool,
    buds: Signal,
    case: Signal,
    case_info: CaseInfo,
    pub(crate) wake: crate::case_awake::Policy,
    failed_discovery: Option<u64>,
    attempted: Option<u64>,
    pending: Option<CaseQuery>,
}

// A received information packet can rule out a saved case before BLE keys arrive.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum CaseInfo {
    #[default]
    Unknown,
    Invalid,
    Valid(u64, Components),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CaseQuery {
    owner: u64,
    pub session: u64,
    pub ids: Components,
}

#[derive(Default)]
struct Signal {
    readings: VecDeque<i16>,
    ema: Option<f32>,
    ema_history: VecDeque<f32>,
    last_heard: Option<ReportTime>,
}

#[derive(Clone, Copy)]
pub(crate) struct ReportTime {
    pub(crate) stamp: u64,
    pub(crate) heard: u64,
    delivered: u64,
}

impl ReportTime {
    // Keep the original Windows time for ordering. Translating each callback
    // to the daemon clock can otherwise move a duplicate forward by a tick.
    pub(crate) fn new(stamp: Option<u64>, wall_ms: u64, delivered: u64) -> Option<Self> {
        let stamp = stamp?;
        let age = wall_ms.checked_sub(stamp)?;
        if age > MAX_AGE_MS {
            return None;
        }
        Some(Self {
            stamp,
            heard: delivered.checked_sub(age)?,
            delivered,
        })
    }
}

impl Finder {
    pub fn new(device_id: String, available_identity: bool) -> Self {
        Self {
            device_id,
            available_identity,
            ..Self::default()
        }
    }

    pub fn scanning(&self) -> bool {
        self.active && self.available_identity && !self.paused
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn selected(&self, device: &str) -> bool {
        self.available_identity && !device.is_empty() && self.for_device(device)
    }

    pub(crate) fn for_device(&self, device: &str) -> bool {
        self.device_id == device
    }

    pub(crate) fn restore_case(&mut self, keys: &crate::battery_ble::Keys) {
        self.wake.restore(keys);
        let compatible = match self.case_info {
            CaseInfo::Unknown => true,
            CaseInfo::Invalid => false,
            CaseInfo::Valid(_, ids) => self.wake.belongs_to(ids),
        };
        if self.wake.matched() && !compatible {
            self.wake.forget_match();
        }
    }

    fn scan_changed(&mut self) {
        self.wake.cancel_attempt();
        self.state_revision = self.state_revision.wrapping_add(1);
        self.case_revision = self.case_revision.wrapping_add(1);
    }

    pub fn set_paused(&mut self, paused: bool) -> bool {
        if self.paused == paused {
            return false;
        }
        self.paused = paused;
        self.scan_changed();
        true
    }

    pub fn set_identity(&mut self, device_id: &str, available_identity: bool) -> bool {
        if self.device_id == device_id && self.available_identity == available_identity {
            return false;
        }
        if self.device_id != device_id || !available_identity {
            if self.device_id != device_id || self.case_info != CaseInfo::Invalid {
                self.case_info = CaseInfo::Unknown;
            }
            self.wake.clear_pair();
            self.pending = None;
            self.clear();
            self.device_id = device_id.into();
        }
        self.available_identity = available_identity;
        self.scan_changed();
        true
    }

    pub fn start(&mut self, device_id: &str) -> Option<u64> {
        if device_id.is_empty() || self.device_id != device_id || !self.available_identity {
            return None;
        }
        self.buds = Signal::default();
        self.case = Signal::default();
        self.revision = self.revision.wrapping_add(1);
        self.scan_changed();
        self.active = true;
        Some(self.revision)
    }

    pub fn stop(&mut self, device_id: &str, owner: u64) -> bool {
        if !self.active || self.device_id != device_id || self.revision != owner {
            return false;
        }
        self.clear();
        true
    }

    pub fn clear(&mut self) -> bool {
        let changed = self.active || self.paused || self.buds.last_heard.is_some();
        self.revision = self.revision.wrapping_add(1);
        self.active = false;
        self.paused = false;
        self.buds = Signal::default();
        self.case = Signal::default();
        if changed {
            self.scan_changed();
        }
        changed
    }

    pub(crate) fn information(&mut self, device: &str, session: u64, ids: Option<Components>) -> bool {
        if self.device_id != device {
            return false;
        }
        let replacement = ids.map_or(CaseInfo::Invalid, |ids| CaseInfo::Valid(session, ids));
        if self.case_info == replacement {
            return false;
        }
        // A new control session alone doesn't change the case. Keep its original
        // observation time only when all three validated component IDs still match.
        let matched = ids.is_some_and(|parts| self.wake.belongs_to(parts));
        self.case_info = replacement;
        if matched {
            return false;
        }
        self.wake.forget_match();
        self.case = Signal::default();
        self.pending = None;
        self.case_revision = self.case_revision.wrapping_add(1);
        true
    }

    pub(crate) fn claim_case(&mut self, device: &str, session: u64) -> Option<CaseQuery> {
        let CaseInfo::Valid(source, ids) = self.case_info else {
            return None;
        };
        if !self.scanning() || self.device_id != device || self.wake.matched()
            || self.failed_discovery == Some(self.case_revision)
            || self.pending.is_some() || self.attempted == Some(session) || source != session
        {
            return None;
        }
        let query = CaseQuery { owner: self.case_revision, session, ids };
        self.pending = Some(query);
        Some(query)
    }

    pub(crate) fn case_current(&self, query: CaseQuery) -> bool {
        self.pending == Some(query) && self.scanning() && self.case_revision == query.owner
    }

    // Avoid rediscovering a missing channel every second. Restarting Find can retry discovery.
    pub(crate) fn case_discovery_failed(&mut self, query: CaseQuery) {
        if self.case_current(query) {
            self.failed_discovery = Some(query.owner);
        }
    }

    // Only a new ATT session can disambiguate a late indication from another request.
    pub(crate) fn begin_case(&mut self, query: CaseQuery) -> bool {
        if !self.case_current(query) || self.attempted == Some(query.session) {
            return false;
        }
        self.attempted = Some(query.session);
        true
    }

    pub(crate) fn finish_case(&mut self, query: CaseQuery, address: Option<u64>) -> bool {
        if self.pending != Some(query) {
            return false;
        }
        let accept = self.case_current(query) && self.attempted == Some(query.session)
            && address.is_some_and(|radio| self.wake.identify(query.ids, radio));
        self.pending = None;
        if accept {
            self.case_revision = self.case_revision.wrapping_add(1);
        }
        accept
    }

    pub(crate) fn observe_case(
        &mut self,
        device: &str,
        address: u64,
        rssi: i16,
        at: ReportTime,
    ) -> bool {
        if !self.scanning()
            || self.device_id != device
            || !self.wake.matches(address)
            || self.case.last_heard.is_some_and(|then| {
                at.delivered.saturating_sub(then.delivered) < CASE_METER_INTERVAL_MS
            })
            || !self.case.observe(rssi, at)
        {
            return false;
        }
        self.case_revision = self.case_revision.wrapping_add(1);
        true
    }

    /// Call only after the rotating address resolves with the selected pair's IRK.
    pub(crate) fn observe_verified(&mut self, device_id: &str, rssi: i16, at: ReportTime) -> bool {
        if !self.scanning() || self.device_id != device_id || !self.buds.observe(rssi, at) {
            return false;
        }
        self.state_revision = self.state_revision.wrapping_add(1);
        true
    }

    pub fn snapshot(&self, now_ms: u64) -> NearbyFinderState {
        self.buds.snapshot(self, self.state_revision, self.available_identity, now_ms)
    }

    pub(crate) fn case_snapshot(&self, now_ms: u64) -> NearbyFinderState {
        self.case.snapshot(self, self.case_revision, self.wake.matched(), now_ms)
    }
}

impl Signal {
    fn observe(&mut self, rssi: i16, at: ReportTime) -> bool {
        // Windows uses -127 for an out-of-range event with the previous advertisement.
        if !(-126..=20).contains(&rssi) {
            return false;
        }
        if let Some(then) = self.last_heard {
            if at.stamp <= then.stamp || at.heard <= then.heard {
                return false;
            }
            if at.heard - then.heard > MAX_AGE_MS {
                *self = Self::default();
            }
        }
        self.readings.push_back(rssi);
        if self.readings.len() > WINDOW {
            self.readings.pop_front();
        }
        let mut sorted: Vec<_> = self.readings.iter().copied().collect();
        sorted.sort_unstable();
        let median = f32::from(sorted[sorted.len() / 2]);
        let smoothed = self
            .ema
            .map_or(median, |previous| previous * 0.7 + median * 0.3);
        self.ema = Some(smoothed);
        self.ema_history.push_back(smoothed);
        if self.ema_history.len() > TREND_WINDOW {
            self.ema_history.pop_front();
        }
        self.last_heard = Some(at);
        true
    }

    fn snapshot(&self, finder: &Finder, revision: u64, available_identity: bool, now_ms: u64) -> NearbyFinderState {
        let trend = if finder.paused
            || self
                .last_heard
                .is_none_or(|last| now_ms.saturating_sub(last.heard) > MAX_AGE_MS)
            || self.ema_history.len() < TREND_WINDOW
        {
            "unknown"
        } else {
            let delta = self.ema.unwrap_or_default() - self.ema_history[0];
            if delta >= 3.0 {
                "stronger"
            } else if delta <= -3.0 {
                "weaker"
            } else {
                "steady"
            }
        };
        NearbyFinderState {
            revision,
            active: finder.active,
            paused: finder.paused,
            available_identity,
            rssi: self
                .last_heard
                .and_then(|_| self.ema.map(|rssi| rssi.round() as i16)),
            trend: trend.into(),
            last_heard_age_ms: self.last_heard.map(|last| now_ms.saturating_sub(last.heard)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> ReportTime {
        ReportTime::new(Some(ms), ms, ms).unwrap()
    }

    fn matched_case() -> (Finder, Components) {
        let mut finder = Finder::new("a".into(), true);
        let ids = Components::new("A3063", "9B47", ["C", "L", "R"]).unwrap();
        finder.information("a", 1, Some(ids));
        finder.start("a").unwrap();
        let query = finder.claim_case("a", 1).unwrap();
        assert!(finder.begin_case(query));
        assert!(finder.finish_case(query, Some(22)));
        assert!(finder.observe_case("a", 22, -70, at(1_000)));
        (finder, ids)
    }

    #[test]
    fn reconnect_preserves_only_the_same_validated_case_and_its_age() {
        for replacement in [
            Components::new("A3063", "9B47", ["NEW", "L", "R"]),
            Components::new("A3063", "9B47", ["C", "NEW", "R"]),
            Components::new("A3063", "9B47", ["C", "L", "NEW"]),
            Components::new("A3063", "9A348", ["C", "L", "R"]),
        ] {
            let (mut finder, ids) = matched_case();
            let revision = finder.case_snapshot(1_000).revision;
            assert!(!finder.information("a", 2, Some(ids)));
            assert!(finder.claim_case("a", 2).is_none());
            let signal = finder.case_snapshot(5_000);
            assert_eq!(signal.revision, revision);
            assert_eq!(signal.last_heard_age_ms, Some(4_000));
            assert!(finder.observe_case("a", 22, -61, at(5_000)));
            assert!(finder.information("a", 3, replacement));
            assert!(!finder.observe_case("a", 22, -44, at(6_000)));
            assert!(!finder.case_snapshot(6_000).available_identity);
            assert_eq!(finder.case_snapshot(6_000).rssi, None);
            assert_eq!(finder.claim_case("a", 3).is_some(), replacement.is_some());
        }

        let (mut finder, ids) = matched_case();
        finder.set_identity("a", false);
        finder.set_identity("a", true);
        finder.information("a", 2, Some(ids));
        finder.start("a").unwrap();
        assert!(!finder.observe_case("a", 22, -50, at(2_000)));
        assert!(finder.claim_case("a", 2).is_some());
    }

    #[test]
    fn only_recent_windows_timestamps_can_seed_a_signal() {
        let report = |stamp| ReportTime::new(stamp, 120_000, 20_000);
        assert!(report(None).is_none());
        assert!(report(Some(120_001)).is_none());
        assert!(report(Some(108_000)).is_none());
        assert!(report(Some(109_999)).is_none());
        assert_eq!(report(Some(110_000)).unwrap().heard, 10_000);
        assert!(ReportTime::new(Some(119_000), 120_000, 999).is_none());
    }

    #[test]
    fn queued_bud_and_case_reports_keep_their_age_and_cannot_replace_newer_readings() {
        let (mut finder, _) = matched_case();
        finder.start("a").unwrap();
        let first = ReportTime::new(Some(117_000), 120_000, 20_000).unwrap();
        assert!(finder.observe_verified("a", -70, first));
        assert!(finder.observe_case("a", 22, -50, first));
        let buds = finder.snapshot(20_000);
        let case = finder.case_snapshot(20_000);
        assert_eq!(buds.last_heard_age_ms, Some(3_000));
        assert_eq!(case.last_heard_age_ms, Some(3_000));
        let burst = ReportTime::new(Some(119_000), 120_020, 20_020).unwrap();
        assert!(!finder.observe_case("a", 22, -20, burst));

        for stamp in [116_000, 117_000] {
            let late = ReportTime::new(Some(stamp), 121_000, 21_001).unwrap();
            assert!(!finder.observe_verified("a", -20, late));
            assert!(!finder.observe_case("a", 22, -20, late));
        }
        assert_eq!(finder.snapshot(22_000).revision, buds.revision);
        assert_eq!(finder.case_snapshot(22_000).revision, case.revision);
        assert_eq!(finder.snapshot(22_000).last_heard_age_ms, Some(5_000));
        assert_eq!(finder.case_snapshot(22_000).last_heard_age_ms, Some(5_000));
    }

    #[test]
    fn case_bursts_do_not_flood_snapshots_or_delay_earbud_reports() {
        let (mut finder, _) = matched_case();
        let revision = finder.case_snapshot(1_000).revision;
        for time in [900, 1_000, 1_040, 1_080, 1_120, 1_160, 1_199] {
            assert!(!finder.observe_case("a", 22, -40, at(time)));
        }
        assert_eq!(finder.case_snapshot(1_199).revision, revision);
        assert_eq!(finder.case_snapshot(1_199).last_heard_age_ms, Some(199));
        assert!(finder.observe_verified("a", -74, at(1_150)));
        assert!(!finder.observe_verified("a", -40, at(1_150)));
        assert!(finder.observe_verified("a", -72, at(1_151)));
        assert!(finder.observe_case("a", 22, -64, at(1_200)));
        assert_eq!(finder.case_snapshot(1_200).last_heard_age_ms, Some(0));
        assert_eq!(finder.snapshot(1_200).last_heard_age_ms, Some(49));
        finder.start("a").unwrap();
        assert!(finder.observe_case("a", 22, -55, at(1_201)));
    }

    #[test]
    fn case_requires_matching_live_pair_and_separate_signal() {
        let mut finder = Finder::new("a".into(), true);
        let ids = Components::new("A3063", "9B47", ["C", "L", "R"]);
        assert!(finder.information("a", 1, ids));
        assert!(finder.claim_case("a", 1).is_none());
        let owner = finder.start("a").unwrap();
        assert!(!finder.observe_case("a", 22, -50, at(0)));
        assert!(finder.claim_case("a", 2).is_none());
        let query = finder.claim_case("a", 1).unwrap();
        assert!(finder.claim_case("a", 1).is_none());
        assert!(finder.begin_case(query));
        assert!(!finder.begin_case(query));
        assert!(finder.finish_case(query, Some(22)));
        assert!(!finder.observe_case("b", 22, -50, at(0)));
        assert!(!finder.observe_case("a", 23, -50, at(0)));
        assert!(!finder.observe_case("a", 22, -127, at(0)));
        let buds_revision = finder.snapshot(1).revision;
        assert!(finder.observe_case("a", 22, -51, at(2)));
        assert!(!finder.observe_case("a", 22, -60, at(2)));
        assert_eq!(finder.snapshot(3).revision, buds_revision);
        assert_eq!(finder.snapshot(3).rssi, None);
        assert_eq!(finder.case_snapshot(3).rssi, Some(-51));
        assert_eq!(finder.case_snapshot(3).last_heard_age_ms, Some(1));
        let case_revision = finder.case_snapshot(3).revision;
        assert!(finder.observe_verified("a", -70, at(3)));
        assert_eq!(finder.case_snapshot(3).revision, case_revision);
        finder.set_paused(true);
        assert!(!finder.observe_case("a", 22, -40, at(4)));
        assert!(finder.stop("a", owner));
        assert!(finder.case_snapshot(4).available_identity);
        assert_eq!(finder.case_snapshot(4).rssi, None);
        finder.set_identity("b", true);
        assert!(!finder.case_snapshot(4).available_identity);
    }

    #[test]
    fn stopped_or_replaced_case_query_cannot_commit() {
        let mut finder = Finder::new("a".into(), true);
        let ids = Components::new("A3063", "9B47", ["C", "L", "R"]);
        finder.information("a", 1, ids);
        finder.start("a");
        let first = finder.claim_case("a", 1).unwrap();
        assert!(finder.begin_case(first));
        finder.start("a");
        assert!(!finder.finish_case(first, Some(22)));
        assert!(finder.claim_case("a", 1).is_none());
        finder.information("a", 2, ids);
        let second = finder.claim_case("a", 2).unwrap();
        assert!(!finder.finish_case(second, None));
        let retry = finder.claim_case("a", 2).unwrap();
        assert!(finder.begin_case(retry));
        finder.information("a", 2, None);
        assert!(!finder.finish_case(retry, Some(22)));
        finder.information("a", 2, ids);
        assert!(finder.claim_case("a", 2).is_none());
        assert!(!finder.case_snapshot(0).available_identity);
        // Renewing the BLE identity leaves the same ATT bearer in place.
        finder.set_identity("a", false);
        finder.set_identity("a", true);
        finder.information("a", 2, ids);
        finder.start("a").unwrap();
        assert!(finder.claim_case("a", 2).is_none());
        finder.information("a", 3, ids);
        assert!(finder.claim_case("a", 3).is_some());
    }

    #[test]
    fn stale_owner_cannot_stop_new_client_or_new_pair() {
        let mut finder = Finder::new("aaa".into(), true);
        let old = finder.start("aaa").unwrap();
        let new = finder.start("aaa").unwrap();
        assert!(!finder.stop("aaa", old));
        assert!(finder.scanning());
        assert!(!finder.stop("bbb", new));
        finder.set_identity("bbb", true);
        assert!(!finder.stop("bbb", new));
        assert!(!finder.scanning());
    }

    #[test]
    fn unavailable_identity_never_activates_scan() {
        let mut finder = Finder::new("aaa".into(), false);
        assert!(finder.start("aaa").is_none());
        assert!(finder.start("bbb").is_none());
        finder.set_identity("aaa", true);
        assert!(finder.start("aaa").is_some());
        assert!(finder.set_paused(true));
        assert!(!finder.scanning());
        assert!(!finder.observe_verified("aaa", -60, at(100)));
        assert!(finder.set_paused(false));
        assert!(finder.scanning());
        finder.set_identity("aaa", false);
        assert!(!finder.scanning());
    }

    #[test]
    fn median_ema_trend_and_age_use_only_valid_monotonic_samples() {
        let mut finder = Finder::new("aaa".into(), true);
        finder.start("aaa");
        for (i, value) in [-75, -74, -73, -72, -71, -70, -30, -60, -55, -50, -45]
            .into_iter()
            .enumerate()
        {
            assert!(finder.observe_verified("aaa", value, at(i as u64 * 1_000)));
        }
        assert!(!finder.observe_verified("aaa", 21, at(11_000)));
        assert!(!finder.observe_verified("aaa", -20, at(1_000)));
        let snap = finder.snapshot(12_000);
        assert_eq!(snap.last_heard_age_ms, Some(2_000));
        assert_eq!(snap.trend, "stronger");
        assert_ne!(snap.rssi, Some(-30));
        assert_eq!(finder.snapshot(25_000).trend, "unknown");
        assert!(finder.observe_verified("aaa", -40, at(25_000)));
        assert_eq!(finder.snapshot(25_000).trend, "unknown");
        finder.clear();
        assert_eq!(finder.snapshot(25_000).last_heard_age_ms, None);
    }

    #[test]
    fn delayed_advertisement_from_previous_pair_cannot_seed_new_pair_signal() {
        let mut finder = Finder::new("old".into(), true);
        finder.start("old");
        assert!(finder.observe_verified("old", -70, at(100)));
        finder.set_identity("new", true);
        finder.start("new");
        assert!(!finder.observe_verified("old", -25, at(200)));
        assert_eq!(finder.snapshot(200).rssi, None);
        assert!(finder.observe_verified("new", -75, at(300)));
        assert_eq!(finder.snapshot(300).rssi, Some(-75));
    }

    #[test]
    fn snapshot_revision_advances_on_session_and_signal_changes() {
        let mut finder = Finder::new("old".into(), true);
        let initial = finder.snapshot(0).revision;
        let owner = finder.start("old").unwrap();
        let started = finder.snapshot(0).revision;
        assert!(started > initial);
        assert!(finder.observe_verified("old", -70, at(100)));
        let observed = finder.snapshot(100).revision;
        assert!(observed > started);
        finder.set_paused(true);
        let paused = finder.snapshot(100).revision;
        assert!(paused > observed);
        assert!(finder.stop("old", owner));
        let stopped = finder.snapshot(100).revision;
        assert!(stopped > paused);
        finder.set_identity("new", false);
        assert!(finder.snapshot(100).revision > stopped);
    }

    #[test]
    fn out_of_range_event_does_not_refresh_last_heard() {
        let mut finder = Finder::new("aaa".into(), true);
        finder.start("aaa");
        assert!(!finder.observe_verified("aaa", -127, at(100)));
        assert_eq!(finder.snapshot(100).last_heard_age_ms, None);
        assert!(finder.observe_verified("aaa", 0, at(110)));
        assert!(!finder.observe_verified("aaa", 21, at(200)));
        assert_eq!(finder.snapshot(200).last_heard_age_ms, Some(90));
        assert!(finder.observe_verified("aaa", 20, at(300)));
        assert!(!finder.observe_verified("aaa", -127, at(400)));
        assert_eq!(finder.snapshot(400).last_heard_age_ms, Some(100));
    }
}
