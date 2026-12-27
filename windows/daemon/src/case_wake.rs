//! A fresh, paired earbud removal may open AAP once. It never requests audio,
//! opens hands-free, or asserts ownership. Audio waits for the live AAP route.
use crate::nearby_finder::ReportTime;

const QUIET_MS: u64 = 1_000;
const MAX_AGE_MS: u64 = 2_000;
// Paired reports can be almost three seconds apart. A delayed callback
// still has to meet MAX_AGE_MS and cannot stand in for two observations.
const MAX_GAP_MS: u64 = 3_000;
const BUSY_GUARD_MS: u64 = 5_000;
const ROUTE_FRESH_MS: u64 = 3_000;

/// One passive control session. Source replies can work even when the
/// initial notification subscription yielded no connected-host inventory.
#[derive(Default)]
pub(crate) struct RouteChecks {
    startup: u8,
    retried: bool,
    phone_refresh: Option<u8>,
}

impl RouteChecks {
    pub fn begin(&mut self) {
        self.startup = 10;
        self.phone_refresh = None;
    }

    pub fn source(&mut self, phone_music: bool) {
        // A lost idle notification must not strand the PC. Only a fresh
        // music report schedules another read, never silence or a call.
        self.phone_refresh = phone_music.then_some(10);
    }

    /// Once per healthy status tick. No query or timeout grants ownership.
    pub fn tick(&mut self, missing_hosts: bool, missing_caps: bool, mut send: impl FnMut(&[u8])) {
        use crate::{aap, capabilities};
        if self.startup > 0 {
            self.startup -= 1;
            if self.startup == 8 && !self.retried {
                self.retried = true;
                if missing_hosts {
                    send(&aap::REQUEST_NOTIFS);
                    send(&aap::REQUEST_HOSTS);
                }
                if missing_caps {
                    send(&capabilities::REQUEST);
                }
            }
            if matches!(self.startup, 8 | 5 | 1) {
                send(&aap::REQUEST_SOURCE);
            }
        } else if let Some(ticks) = &mut self.phone_refresh {
            *ticks -= 1;
            if *ticks == 0 {
                self.phone_refresh = None;
                send(&aap::REQUEST_SOURCE);
            }
        }
    }
}

#[derive(Default, Debug, PartialEq)]
enum Cycle {
    // At sign-in we may already have missed the case. Require actual wear.
    #[default]
    Initial,
    Docked,
    Used,
}

#[derive(Default)]
pub(crate) struct Wake {
    cycle: Cycle,
    stamp: Option<u64>,
    quiet: Option<(u64, u64)>,
    busy_at: Option<u64>,
    // A grant belongs to one passive control generation, never a later retry.
    probe: Option<u64>,
    driver_failures: u8,
    check_route: bool,
    route_at: Option<u64>,
}

fn recent(now: u64, then: u64, limit: u64) -> bool {
    now.checked_sub(then).is_some_and(|age| age <= limit)
}

impl Wake {
    pub fn accepts(&self, at: ReportTime, now: u64) -> bool {
        recent(now, at.heard, MAX_AGE_MS) && self.stamp.is_none_or(|s| s < at.stamp)
    }

    pub fn connected(&mut self) {
        self.cycle = Cycle::Used;
        self.probe = None;
        self.driver_failures = 0;
        self.check_route = false;
        self.quiet = None;
        self.route_at = None;
        self.busy_at = None;
    }

    pub fn require_fresh_idle(&mut self) {
        self.route_at = None;
        self.check_route = true;
    }

    // Both buds may stop advertising before Windows notices link loss.
    // Keep an actual in-case report across that disconnect, even if a phone
    // was also connected. A later out-of-case report on AAP consumes it.
    pub fn control_position(&mut self, in_case: Option<bool>) -> bool {
        match in_case {
            Some(true) => {
                self.cycle = Cycle::Docked;
                self.driver_failures = 0;
                self.quiet = None;
                self.route_at = None;
            }
            Some(false) if self.cycle == Cycle::Docked => {
                self.cycle = Cycle::Used;
                // Windows can reconnect and receive idle while both buds are docked.
                self.require_fresh_idle();
                return true;
            }
            _ => {}
        }
        false
    }

    /// The caller verified the selected bond, rotating address, proximity
    /// record and battery slots. Never feed cached batteries or case beacons.
    pub fn observe(
        &mut self,
        at: ReportTime,
        now: u64,
        removed: Option<bool>,
        worn: bool,
        idle: bool,
        previous_case: bool,
    ) {
        if !self.accepts(at, now) {
            return;
        }
        self.stamp = Some(at.stamp);
        // A brief dock can interrupt the idle reports without ending phone activity.
        if !idle {
            self.busy_at = Some(at.heard);
        }
        if removed == Some(false) {
            self.cycle = Cycle::Docked;
            self.probe = None;
            self.driver_failures = 0;
            self.route_at = None;
            self.quiet = None;
            return;
        }
        if previous_case {
            self.cycle = Cycle::Docked;
        }
        // Do not infer silence from an unknown activity, or from the short
        // bursts of idle advertisements observed during phone media start.
        if !idle {
            self.route_at = None;
            self.quiet = None;
            return;
        }
        if removed != Some(true) || (self.cycle == Cycle::Initial && !worn) {
            self.quiet = None;
            return;
        }
        let start = self
            .quiet
            .filter(|(_, last)| recent(at.heard, *last, MAX_GAP_MS))
            .map_or(at.heard, |(start, _)| start);
        self.quiet = Some((start, at.heard));
    }

    fn quiet(&self, now: u64) -> bool {
        self.quiet.is_some_and(|(first, last)| {
            recent(now, last, MAX_AGE_MS)
                && last.saturating_sub(first) >= QUIET_MS
                && self
                    .busy_at
                    .is_none_or(|busy| last.saturating_sub(busy) >= BUSY_GUARD_MS)
        })
    }

    pub fn ready(&self, now: u64) -> bool {
        self.probe.is_none() && self.cycle != Cycle::Used && self.quiet(now)
    }

    pub fn begin(&mut self, request: u64) {
        self.probe = Some(request);
        self.check_route = true;
        self.route_at = None;
    }

    pub fn probing(&self, request: u64) -> bool {
        self.probe == Some(request)
    }

    pub fn may_page(&self, request: u64, now: u64) -> bool {
        self.probing(request) && self.quiet(now)
    }

    // Reserve at selection, consume only at the actual Bluetooth operation.
    // A driver still loading at sign-in gets two more local opens at the
    // normal one-second poll cadence, never extra Bluetooth attempts.
    pub fn defer(&mut self, request: u64, driver_failed: bool) {
        if self.probing(request) {
            self.probe = None;
            if driver_failed {
                self.driver_failures += 1;
                if self.driver_failures >= 3 {
                    self.cycle = Cycle::Used;
                }
            }
        }
    }

    pub fn take_page(&mut self, request: u64, now: u64) -> bool {
        if !self.may_page(request, now) {
            return false;
        }
        self.probe = None;
        self.cycle = Cycle::Used;
        true
    }

    /// A failed probe can leave a transient Classic link. A new passive
    /// claim on it must collect its own route evidence before adoption.
    pub fn control_opened(&mut self, now: u64) -> bool {
        self.probe = None;
        self.route_at = None;
        self.check_route |= self.cycle == Cycle::Docked
            || self.ready(now)
            || self
                .busy_at
                .is_some_and(|at| recent(now, at, BUSY_GUARD_MS));
        self.check_route
    }

    pub fn route(&mut self, activity: u8, now: u64) {
        // This is a second check, never a substitute for media::allows_windows_audio.
        self.route_at = (activity == 0).then_some(now);
    }

    pub fn may_start_audio(&self, now: u64) -> bool {
        if self
            .busy_at
            .is_some_and(|at| recent(now, at, BUSY_GUARD_MS - 1))
        {
            return false;
        }
        if self.cycle == Cycle::Docked && self.quiet.is_none() {
            return false;
        }
        !self.check_route
            || self
                .route_at
                .is_some_and(|at| recent(now, at, ROUTE_FRESH_MS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_setup_retries_only_missing_reports_once_and_never_takes_audio() {
        for (hosts, caps, expected) in [
            (false, false, vec![15, 0x2d, 1, 13, 13, 13, 13]),
            (false, true, vec![15, 0x2d, 13, 13, 13, 13]),
            (true, false, vec![1, 13, 13, 13, 13]),
            (true, true, vec![13, 13, 13, 13]),
        ] {
            let mut checks = RouteChecks::default();
            checks.begin();
            let mut sent = Vec::new();
            checks.source(true);
            for _ in 0..60 {
                checks.tick(!hosts, !caps, |packet| sent.push(packet[4]));
            }
            assert_eq!(sent, expected);
            checks.begin();
            for _ in 0..30 {
                checks.tick(!hosts, !caps, |packet| assert_eq!(packet, crate::aap::REQUEST_SOURCE));
            }
        }
    }

    #[test]
    fn passive_refresh_needs_another_media_reply_and_stops_on_idle_or_call() {
        let mut checks = RouteChecks::default();
        checks.source(true);
        for _ in 0..3 {
            for _ in 0..9 {
                checks.tick(false, false, |_| panic!());
            }
            let mut queried = false;
            checks.tick(false, false, |p| {
                assert_eq!(p, crate::aap::REQUEST_SOURCE);
                queried = true;
            });
            assert!(queried);
            checks.source(true);
        }
        checks.source(false);
        for _ in 0..60 {
            checks.tick(false, false, |_| panic!());
        }
    }

    fn at(time: u64) -> ReportTime {
        ReportTime::new(Some(time), time, time).unwrap()
    }

    fn out(wake: &mut Wake, time: u64) {
        wake.observe(at(time), time, Some(true), false, true, false);
    }

    fn dock(wake: &mut Wake, time: u64) {
        wake.observe(at(time), time, Some(false), false, true, false);
    }

    #[test]
    fn late_veto_or_loading_driver_can_defer_but_only_one_page_is_allowed() {
        let mut wake = Wake::default();
        dock(&mut wake, 10);
        out(&mut wake, 20);
        out(&mut wake, 1100);
        for token in [5, 9, 13] {
            assert!(wake.ready(1200));
            wake.begin(token);
            assert!(!wake.ready(1200));
            wake.defer(token, token != 9);
            assert!(!wake.take_page(token, 1200));
        }
        assert!(wake.ready(1200));
        wake.begin(17);
        wake.defer(13, false);
        assert!(wake.take_page(17, 1200));
        assert!(!wake.take_page(17, 1200));
        assert!(!wake.ready(1200));
        dock(&mut wake, 1300);
        out(&mut wake, 1400);
        out(&mut wake, 2500);
        for token in [21, 25, 29] {
            assert!(wake.ready(2500));
            wake.begin(token);
            wake.defer(token, true);
        }
        assert!(!wake.ready(2500));
    }

    #[test]
    fn redock_with_open_controls_requests_fresh_source_once_on_removal() {
        let mut wake = Wake::default();
        dock(&mut wake, 10);
        out(&mut wake, 100);
        out(&mut wake, 1100);
        wake.begin(5);
        assert!(wake.take_page(5, 1100));
        assert!(wake.control_opened(1200));
        wake.route(0, 1300);
        assert!(!wake.control_position(Some(true)));
        assert!(!wake.may_start_audio(1400));
        assert!(wake.control_position(Some(false)));
        assert!(!wake.control_position(Some(false)));
        assert!(!wake.may_start_audio(15000));
        wake.route(0, 15100);
        assert!(wake.may_start_audio(15200));
    }

    #[test]
    fn windows_reconnecting_before_the_buds_leave_the_case_needs_a_new_idle() {
        let mut wake = Wake::default();
        wake.connected();
        wake.control_position(Some(true));
        wake.control_opened(10);
        wake.route(0, 20);
        assert!(!wake.may_start_audio(20));
        assert!(wake.control_position(Some(false)));
        assert!(!wake.may_start_audio(30));
        wake.route(0, 40);
        assert!(wake.may_start_audio(40));

        dock(&mut wake, 50);
        out(&mut wake, 60);
        assert!(wake.control_opened(70));
        assert!(!wake.may_start_audio(70));
        wake.route(0, 80);
        assert!(wake.may_start_audio(80));
    }

    #[test]
    fn dock_observed_on_controls_rearms_after_link_loss_without_a_lid_advertisement() {
        let mut wake = Wake::default();
        wake.connected();
        wake.control_position(Some(true));
        wake.control_position(None);
        assert!(!wake.may_start_audio(20));
        out(&mut wake, 100);
        out(&mut wake, 1200);
        assert!(wake.ready(1200));
        assert!(wake.control_opened(1300)); // Windows reconnected first
        wake.control_position(Some(false));
        assert!(!wake.ready(1300));
        assert!(!wake.may_start_audio(1300));
        wake.route(0, 1400);
        assert!(wake.may_start_audio(1400));
    }

    #[test]
    fn cold_start_requires_removal_after_docking_or_real_wear() {
        let mut wake = Wake::default();
        out(&mut wake, 10);
        out(&mut wake, 1510);
        assert!(!wake.ready(1510));
        dock(&mut wake, 1520);
        dock(&mut wake, 2600);
        assert!(!wake.ready(2600));
        out(&mut wake, 2800);
        assert!(!wake.ready(3800)); // wall time alone cannot establish quiet
        out(&mut wake, 3800);
        assert!(wake.ready(3800));

        let mut reboot = Wake::default();
        for t in [50, 1050] {
            reboot.observe(at(t), t, Some(true), true, true, false);
        }
        assert!(reboot.ready(1050));
    }

    #[test]
    fn stale_reordered_duplicate_or_missing_observations_cannot_trigger() {
        let mut wake = Wake::default();
        dock(&mut wake, 1);
        out(&mut wake, 30);
        wake.observe(at(30), 1030, Some(true), true, true, false);
        assert!(!wake.ready(1030));
        wake.observe(at(1100), 4000, Some(true), true, true, false);
        assert!(!wake.ready(4000));
        out(&mut wake, 4100);
        out(&mut wake, 4020);
        assert!(!wake.ready(4100));
        out(&mut wake, 5200);
        assert!(wake.ready(5200));
        assert!(!wake.ready(7201));
        wake.observe(at(5250), 5250, None, false, true, false);
        assert!(!wake.ready(5250));
        assert!(ReportTime::new(Some(4000), 10000, 1000).is_none());
    }

    #[test]
    fn phone_playback_and_ambiguous_reports_reset_the_quiet_window() {
        let mut wake = Wake::default();
        dock(&mut wake, 5);
        out(&mut wake, 10);
        wake.observe(at(1110), 1110, Some(true), true, false, false);
        for t in [1120, 1140, 2110, 3110, 4109, 6109] {
            out(&mut wake, t);
            assert!(!wake.ready(t));
        }
        out(&mut wake, 6110);
        assert!(wake.ready(6110));
        wake.begin(5);
        wake.observe(at(6120), 6120, Some(true), true, false, false);
        assert!(!wake.may_page(5, 6120));
        wake.control_opened(6130);
        wake.route(0, 6150);
        assert!(!wake.may_start_audio(6150));
        assert!(!wake.may_start_audio(11140)); // old reply has expired
    }

    #[test]
    fn docking_preserves_or_renews_the_phone_activity_guard() {
        for (docked_idle, last_busy) in [(true, 100), (false, 150)] {
            let mut wake = Wake::default();
            wake.observe(at(100), 100, Some(true), true, false, false);
            wake.observe(at(150), 150, Some(false), false, docked_idle, false);
            let deadline = last_busy + BUSY_GUARD_MS;
            for time in [200, 1_200, 3_000, deadline - 1] {
                out(&mut wake, time);
                assert!(!wake.ready(time));
            }
            out(&mut wake, deadline);
            assert!(wake.ready(deadline));
        }
    }

    #[test]
    fn spaced_reports_count_but_redocking_cancels_the_probe() {
        let mut wake = Wake::default();
        dock(&mut wake, 10);
        out(&mut wake, 50);
        out(&mut wake, 2837);
        assert!(wake.ready(2900));
        wake.begin(9);
        dock(&mut wake, 3000);
        assert!(!wake.may_page(9, 3000));
        assert!(wake.control_opened(3100));
        wake.route(0, 3200);
        assert!(!wake.may_start_audio(3300));
    }

    #[test]
    fn old_activity_does_not_change_ordinary_windows_reconnects() {
        let mut wake = Wake::default();
        wake.observe(at(1), 1, Some(true), true, false, false);
        assert!(!wake.control_opened(6100));
        assert!(wake.may_start_audio(6200));
    }

    #[test]
    fn one_control_attempt_per_removal_and_no_old_route_after_retry() {
        let mut wake = Wake::default();
        wake.observe(at(10), 10, Some(true), false, true, true);
        out(&mut wake, 1300);
        assert!(wake.ready(1300));
        wake.begin(5);
        assert!(wake.may_page(5, 1350));
        assert!(!wake.may_page(9, 1350));
        assert!(!wake.may_page(5, 3310));
        assert!(!wake.ready(1350));
        assert!(wake.take_page(5, 1350));
        assert!(wake.control_opened(1400));
        assert!(!wake.may_page(5, 1350));
        assert!(!wake.may_start_audio(1450));
        wake.route(0, 1500);
        assert!(wake.may_start_audio(1550));
        assert!(!wake.may_start_audio(4550));
        assert!(wake.control_opened(1600));
        assert!(!wake.may_start_audio(1650));
        wake.route(0, 1700);
        wake.route(2, 1750);
        assert!(!wake.may_start_audio(1790));
        wake.connected();
        out(&mut wake, 1800);
        out(&mut wake, 3000);
        assert!(!wake.ready(3000));
        dock(&mut wake, 3010);
        out(&mut wake, 3100);
        out(&mut wake, 4150);
        assert!(wake.ready(4150));
    }
}
