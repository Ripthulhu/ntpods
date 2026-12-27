//! An idle AVDTP stream is already Open and may never receive SUSPEND.
//! AAP can report a takeover before either Windows endpoint has a producer.
use super::pcm::SampleFormat;
use std::time::{Duration, Instant};

#[derive(Default, Clone, Copy)]
pub(crate) struct Route {
    other: Option<u64>,
    pc: Option<u64>,
    pc_idle: Option<Instant>,
    busy: Option<u64>,
    // Only an identified phone playing plain media can later transition to
    // an idle, parked Windows endpoint. Calls and mixed activities cannot.
    media_peer: Option<u64>,
    remote_call: Option<u64>,
    held_since: Option<Instant>,
    volume_handoff: Option<Instant>,
    volume_revoked: Option<Instant>,
    idle: Option<Instant>,
    grant: Option<Instant>,
    denied: bool,
    lost_during_media: bool,
}

impl Route {
    pub fn held_since(&self) -> Option<Instant> {
        self.held_since
    }

    pub(crate) fn volume_granted(&self) -> bool {
        self.grant.is_some() && self.held_since.is_none() && !self.denied
            && self.busy.is_none() && self.remote_call.is_none()
    }

    pub(crate) fn revoke_volume(&mut self, now: Instant) {
        self.volume_revoked = Some(now);
        self.volume_handoff = None;
    }

    pub(super) fn volume_current(&self, returned: Instant) -> bool {
        self.volume_revoked.is_none_or(|at| at < returned)
    }

    pub(super) fn volume_return(&self, since: Instant) -> Option<Instant> {
        self.volume_handoff.filter(|&at| at >= since && self.volume_granted())
    }

    fn takeover(&mut self, now: Instant) {
        self.held_since = Some(now);
        self.volume_revoked = Some(now);
        self.volume_handoff = Some(now);
    }

    fn release_hold(&mut self, now: Instant) {
        // A short alert can end before the playback worker first polls the hold.
        if self.held_since.take().is_some() && self.volume_handoff.is_some() {
            self.volume_handoff = Some(now);
        }
    }

    pub(crate) fn can_park_after_media(&self) -> bool {
        !self.denied && self.can_return_after_media()
    }

    fn can_return_after_media(&self) -> bool {
        self.held_since.is_some()
            && self.other.is_some()
            && self.media_peer == self.other
            && self.idle.is_some()
            && self.busy.is_none()
            && self.remote_call.is_none()
            && (!self.denied || self.lost_during_media)
    }

    fn fresh_pc_idle(&self, after: Instant, now: Instant) -> bool {
        self.pc_idle.is_some_and(|at| at > after && now.duration_since(at) < Duration::from_secs(1))
    }

    fn clear_activity(&mut self, now: Instant) {
        self.busy = None;
        if self.remote_call.take().is_some() {
            // A START received during the call can finish after idle or departure.
            self.held_since = Some(now);
        }
    }

    pub fn hosts(&mut self, hosts: &[(u64, [u8; 2])], local: &[u64], now: Instant) {
        let includes_local = hosts.iter().any(|(a, _)| local.contains(a));
        let pc = hosts.iter().find(|(a, _)| local.contains(a)).map(|(a, _)| *a);
        let next = if hosts.len() == 2 && includes_local {
            hosts
                .iter()
                .find(|(a, _)| !local.contains(a))
                .map(|(a, _)| *a)
        } else {
            None
        };
        // The call can precede the first list, and a disconnected phone may
        // never send NONE. Forget its activity but still require a fresh grant.
        if self.busy.is_some_and(|radio| {
            (Some(radio) == self.other || (includes_local && !local.contains(&radio)))
                && !hosts.iter().any(|(a, _)| *a == radio)
        }) {
            self.clear_activity(now);
        }
        if self.other != next || self.pc != pc {
            if self.other.is_some() || self.pc.is_some() {
                self.revoke_volume(now);
            }
            // A START from the previous host list can finish after the switch.
            if self.other.is_some() && self.held_since.is_some() {
                self.held_since = Some(now);
            }
            self.lost_during_media = false;
            self.pc = pc;
            self.pc_idle = None;
            // The first host list can arrive immediately after the source.
            if self.other.is_some() || self.media_peer != next {
                self.media_peer = None;
            }
            self.other = next;
            self.grant = None;
            self.idle = None;
        }
    }

    pub fn ownership(&mut self, ours: bool, now: Instant) {
        self.pc_idle = None;
        // A single ownership loss can fall between two MEDIA reports from
        // the same phone. A refusal after idle or a repeated loss is final.
        self.lost_during_media = !ours && !self.denied && self.other.is_some()
            && self.busy == self.other && self.media_peer == self.other && self.remote_call.is_none();
        self.denied = !ours;
        self.media_peer = None;
        self.idle = None;
        self.grant = (ours && self.busy.is_none()).then_some(now);
        if !ours {
            self.takeover(now);
        } else if self.grant.is_some() {
            self.release_hold(now);
        }
    }

    pub fn peer_start(&mut self, at: Instant) {
        // A START accepted before a later AAP takeover cannot release it.
        if self.remote_call.is_none() && self.held_since.is_none_or(|since| at >= since) {
            self.release_hold(at);
            self.busy = None;
            self.media_peer = None;
            self.denied = false;
            self.lost_during_media = false;
            self.idle = None;
            self.grant = Some(at);
        }
    }

    pub fn source(&mut self, address: u64, activity: u8, local: &[u64], now: Instant) {
        self.pc_idle = (activity == 0 && self.pc == Some(address) && local.contains(&address)
            && self.can_return_after_media()).then_some(now);
        if self.lost_during_media {
            let same_phone = Some(address) == self.other;
            self.lost_during_media = match activity {
                2 => same_phone && self.busy == self.other,
                // A duplicate idle can invalidate the most recent PC reply,
                // but cannot change the identity or age of this handoff.
                0 if self.idle.is_some() => self.pc_idle.is_some() || same_phone || address == 0,
                0 => self.media_peer == self.other && (address == 0 || same_phone),
                _ => false,
            };
        }
        if activity != 0 {
            self.media_peer = (activity == 2 && self.remote_call.is_none()
                && !local.is_empty() && !local.contains(&address)).then_some(address);
        }
        // A Windows media report cannot end the other radio's call.
        if activity != 0 && self.remote_call.is_some_and(|radio| radio != address) {
            return;
        }
        if activity == 0 {
            // A local NONE does not release a phone. An anonymous idle only
            // counts after activity from the one known peer on this pair.
            if self.busy.is_some_and(|radio| {
                radio == address || (address == 0 && Some(radio) == self.other)
            }) {
                if self.busy == self.other {
                    self.idle = Some(now);
                }
                self.clear_activity(now);
            }
        } else if activity == 2 && local.contains(&address) {
            self.busy = None;
            self.idle = None;
            if !self.denied {
                self.grant = Some(now);
                self.release_hold(now);
            }
        } else {
            // Even when radio enumeration failed, activity can veto a stale grant.
            let identified = activity == 1 || !local.is_empty() || self.remote_call.is_some();
            self.busy = identified.then_some(address);
            self.idle = None;
            self.grant = None;
            if identified && !local.contains(&address) {
                self.takeover(now);
                if activity == 1 {
                    self.remote_call = Some(address);
                }
            } else {
                self.revoke_volume(now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn both() -> Route {
        let mut r = Route::default();
        r.hosts(&[(17, [0; 2]), (18, [0; 2])], &[17], Instant::now());
        r
    }

    #[test]
    fn normal_start_needs_no_report_and_local_calls_are_not_remote_takeovers() {
        let t = Instant::now();
        let mut r = Route::default();
        assert!(r.held_since().is_none());
        r.hosts(&[(17, [0; 2]), (18, [0; 2])], &[], t);
        r.source(17, 2, &[], t);
        assert!(r.held_since().is_none());
        r.ownership(false, t);
        r.source(17, 2, &[], t);
        assert!(r.held_since().is_some());
        r.ownership(true, t);
        assert!(r.held_since().is_none());
        r.source(17, 1, &[17], t);
        assert!(r.held_since().is_none());
        r.source(18, 2, &[17], t);
        assert_eq!(r.held_since(), Some(t));
        r.source(17, 2, &[17], t);
        assert!(r.held_since().is_none());
    }

    #[test]
    fn a_peer_play_pause_cycle_alone_does_not_authorize_volume_refresh() {
        let t = Instant::now();
        let mut r = both();
        let mut ordinary = Hold::new(t);
        r.peer_start(t);
        assert_eq!(ordinary.step(t, r, Some(1), true), Action::Resume);
        assert!(r.volume_return(ordinary.since).is_none());

        let mut transfer = Hold::new(t);
        r.source(18, 2, &[17], t);
        assert_eq!(transfer.step(t, r, Some(1), false), Action::Wait);
        r.source(18, 0, &[17], t);
        assert_eq!(transfer.step(t, r, Some(1), false), Action::Wait);
        r.peer_start(t);
        assert_eq!(transfer.step(t, r, Some(1), true), Action::Resume);
        assert_eq!(r.volume_return(transfer.since), Some(t));
    }

    #[test]
    fn quick_alert_grants_one_return_even_if_the_first_poll_sees_start() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut r = both();
        r.source(18, 2, &[17], t);
        r.source(0, 0, &[17], at(100));
        let mut hold = Hold::new(r.held_since().unwrap());
        r.peer_start(at(101));
        assert_eq!(hold.step(at(102), r, Some(1), true), Action::Resume);
        assert_eq!(r.volume_return(hold.since), Some(at(101)));
        r.peer_start(at(201));
        assert!(r.volume_return(at(200)).is_none());
    }

    #[test]
    fn a_new_grant_cannot_revalidate_volume_after_an_interruption() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut r = both();
        r.source(18, 2, &[17], t);
        r.peer_start(at(100));
        let returned = r.volume_return(t).unwrap();
        assert!(r.volume_current(returned));
        for event in 0..4 {
            let mut changed = r;
            match event {
                0 => changed.ownership(false, at(200)),
                1 => changed.hosts(&[(17, [0; 2]), (19, [0; 2])], &[17], at(200)),
                2 => changed.source(18, 2, &[17], at(200)),
                _ => changed.revoke_volume(at(200)), // brief capture
            }
            changed.source(18, 0, &[17], at(210));
            changed.ownership(true, at(220));
            assert!(changed.volume_granted());
            assert!(!changed.volume_current(returned));
        }
    }

    #[test]
    fn an_active_remote_call_vetoes_peer_start_and_stale_grants() {
        let t = Instant::now();
        let later = t + Duration::from_millis(5);
        let mut r = both();
        r.source(18, 1, &[17], t);
        let mut h = Hold::new(r.held_since().unwrap());
        r.peer_start(later);
        assert_eq!(h.step(later, r, Some(1), true), Action::Wait);
        r.source(18, 0, &[17], later);
        r.peer_start(t);
        assert_eq!(h.step(later, r, Some(1), true), Action::Wait);
        r.ownership(false, later);
        r.peer_start(t);
        assert_eq!(h.step(later, r, Some(1), true), Action::Wait);
        r.peer_start(later);
        assert_eq!(h.step(later, r, Some(1), false), Action::Resume);
    }

    #[test]
    fn an_ended_call_can_request_ownership_but_pc_idle_cannot_start_playback() {
        let t = Instant::now();
        let mut route = both();
        let mut hold = Hold::new(t);
        route.source(18, 1, &[17], t);
        let idle = t + Duration::from_secs(2);
        route.source(18, 0, &[17], idle);
        let sent = idle + Duration::from_millis(350);
        hold.observe(7, SampleFormat::S16, &[9, 0], sent);
        assert!(hold.begin_request(route, route, sent, 7));
        hold.request_sent(7, sent);
        let reply = sent + Duration::from_millis(500);
        hold.observe(7, SampleFormat::S16, &[9, 0], reply);
        route.source(17, 0, &[17], reply);
        assert!(!hold.take_start(route, reply, Some(7)));
        assert!(!hold.begin_request(route, route, reply, 7));
        route.ownership(true, reply);
        assert_eq!(hold.step(reply, route, Some(7), false), Action::Resume);
    }

    #[test]
    fn a_start_received_before_the_phone_changed_cannot_release_the_hold() {
        let t = Instant::now();
        let mut route = both();
        route.source(18, 2, &[17], t);
        let changed = t + Duration::from_millis(5);
        route.hosts(&[(17, [0; 2]), (19, [0; 2])], &[17], changed);
        let mut hold = Hold::new(t);
        route.peer_start(t);
        assert_eq!(hold.step(changed, route, None, true), Action::Wait);
        route.peer_start(changed);
        assert_eq!(hold.step(changed, route, None, true), Action::Resume);
        assert!(route.volume_return(hold.since).is_none());
    }

    #[test]
    fn a_peer_start_survives_the_timeout_restore_on_a_suspended_channel() {
        let t = Instant::now();
        let mut r = both();
        let mut h = Hold::new(t);
        r.peer_start(t);
        assert_eq!(h.step(t, r, None, false), Action::Resume);
    }

    #[test]
    fn old_grant_open_endpoint_and_elapsed_time_never_authorize_media() {
        let t = Instant::now();
        let mut route = both();
        route.ownership(true, t);
        let mut h = Hold::new(t + Duration::from_secs(1));
        let now = t + Duration::from_secs(10);
        assert_eq!(h.step(now, route, Some(1), false), Action::Subscribe);
        assert_eq!(h.step(now, route, Some(1), false), Action::Wait);
        h.observe(1, SampleFormat::S16, &[5, 0], now);
        assert_eq!(h.step(now, route, Some(1), false), Action::Query);
        assert_eq!(h.step(now, route, Some(1), false), Action::Wait);
        route.ownership(true, now);
        assert_eq!(h.step(now, route, Some(1), false), Action::Resume);
    }

    #[test]
    fn parked_endpoint_needs_one_known_media_peer_without_a_veto() {
        let t = Instant::now();
        let mut r = Route::default();
        r.source(18, 2, &[17], t);
        r.source(0, 0, &[17], t);
        assert!(!r.can_park_after_media());
        r.hosts(&[(17, [0; 2]), (18, [0; 2])], &[17], t);
        assert!(!r.can_park_after_media());
        for activity in [1, 3, 5, 0x3f] {
            let mut r = both();
            r.source(18, 2, &[17], t);
            r.source(18, activity, &[17], t);
            r.source(0, 0, &[17], t);
            assert!(!r.can_park_after_media());
        }
        let mut r = both();
        r.source(18, 2, &[17], t);
        r.source(19, 0, &[17], t);
        assert!(!r.can_park_after_media());
        r.source(0, 0, &[17], t);
        assert!(r.can_park_after_media());
        let mut h = Hold::new(t);
        let later = t + Duration::from_secs(10);
        assert_eq!(h.step(later, r, None, false), Action::Subscribe);
        h.observe(7, SampleFormat::S16, &[0; 16], later);
        assert_eq!(h.step(later, r, Some(7), false), Action::Wait);
        let mut denied = r;
        denied.ownership(false, later);
        assert!(!denied.can_park_after_media());
        let mut changed = r;
        changed.hosts(&[(17, [0; 2]), (19, [0; 2])], &[17], later);
        assert!(!changed.can_park_after_media());
        r.source(18, 1, &[17], later);
        assert!(!r.can_park_after_media());
    }

    #[test]
    fn matched_idle_requires_real_current_pcm_and_only_requests_once() {
        let t = Instant::now();
        let mut r = both();
        let mut h = Hold::new(t);
        r.source(18, 2, &[17], t);
        r.source(17, 0, &[17], t);
        assert!(r.idle.is_none());
        r.source(0, 0, &[17], t);
        let now = t + Duration::from_millis(350);
        h.observe(1, SampleFormat::S16, &[5, 0], t);
        assert_eq!(h.step(now, r, Some(1), false), Action::Subscribe);
        assert_eq!(h.step(now, r, Some(1), false), Action::Wait);
        h.observe(1, SampleFormat::S16, &[4, 0, 252, 255], now);
        h.observe(1, SampleFormat::Float32, &f32::NAN.to_le_bytes(), now);
        assert_eq!(h.step(now, r, Some(1), false), Action::Wait);
        h.observe(1, SampleFormat::Float32, &0.2f32.to_le_bytes(), now);
        assert_eq!(h.step(now, r, Some(2), false), Action::Wait);
        assert_eq!(h.step(now, r, Some(1), false), Action::Request);
        assert!(h.begin_request(r, r, now, 1));
        assert_eq!(h.step(now, r, Some(1), false), Action::Wait);
        r.ownership(true, now);
        assert_eq!(h.step(now, r, Some(1), false), Action::Resume);
    }

    fn after_alert(t: Instant) -> (Route, Hold) {
        let mut r = both();
        r.source(17, 2, &[17], t);
        r.source(18, 2, &[17], t + Duration::from_millis(10));
        r.source(0, 0, &[17], t + Duration::from_millis(110));
        let mut h = Hold::new(r.held_since().unwrap());
        let now = t + Duration::from_millis(500);
        h.observe(7, SampleFormat::S16, &[9, 0], now);
        assert_eq!(h.step(now, r, Some(7), false), Action::Subscribe);
        assert_eq!(h.step(now, r, Some(7), false), Action::Request);
        assert!(h.begin_request(r, r, now, 7));
        (r, h)
    }

    fn after_takeover(t: Instant) -> Route {
        let mut r = both();
        r.source(18, 2, &[17], t);
        r.ownership(false, t + Duration::from_millis(151));
        r.source(18, 2, &[17], t + Duration::from_millis(452));
        r.source(0, 0, &[17], t + Duration::from_secs(83));
        r
    }

    #[test]
    fn ownership_loss_during_phone_media_requires_two_fresh_pc_replies() {
        let t = Instant::now();
        let mut r = after_takeover(t);
        let mut h = Hold::new(t);
        let query = t + Duration::from_secs(118);
        assert!(!r.can_park_after_media());
        assert_eq!(h.step(query, r, None, false), Action::Subscribe);
        h.observe(7, SampleFormat::S16, &[0; 8], query);
        assert_eq!(h.step(query, r, Some(7), false), Action::Wait);
        h.observe(7, SampleFormat::S16, &[9, 0], query);
        assert_eq!(h.step(query, r, Some(7), false), Action::Query);
        r.source(17, 0, &[17], query);
        // A failed read or a never-used channel cannot arm the request.
        assert_eq!(h.step(query, r, Some(7), false), Action::Wait);
        h.source_queried(Some(7), query);
        assert_eq!(h.step(query, r, Some(7), false), Action::Wait);
        let reply = query + Duration::from_millis(50);
        r.source(17, 0, &[17], reply);
        assert_eq!(h.step(reply, r, Some(7), false), Action::Request);
        assert!(!h.begin_request(r, r, reply, 8));
        let mut stale = Hold::new(t);
        stale.source_queried(Some(7), query);
        let late = reply + Duration::from_secs(1);
        stale.observe(7, SampleFormat::S16, &[9, 0], late);
        assert!(!stale.begin_request(r, r, late, 7));
        let mut delayed = r;
        delayed.source(17, 0, &[17], late);
        assert!(!stale.begin_request(r, delayed, late, 7));
        let mut refused = r;
        refused.ownership(false, reply);
        assert!(!h.begin_request(r, refused, reply, 7));
        assert!(h.begin_request(r, r, reply, 7));
        assert!(!h.begin_request(r, r, reply, 7));
        let sent = reply + Duration::from_millis(2);
        h.request_sent(7, sent);
        assert_eq!(h.step(sent, r, Some(7), false), Action::Query);
        let now = sent + Duration::from_millis(500);
        h.observe(7, SampleFormat::S16, &[9, 0], now);
        assert_eq!(h.step(now, r, Some(7), false), Action::Wait);
        r.source(17, 0, &[17], now);
        assert_eq!(h.step(now, r, Some(7), false), Action::TryStart);
        assert!(!h.take_start(refused, now, Some(7)));
        let mut interrupted = r;
        interrupted.source(18, 1, &[17], now);
        assert!(!h.take_start(interrupted, now, Some(7)));
        assert!(h.take_start(r, now, Some(7)));
        assert!(!h.take_start(r, now, Some(7)));
        assert!(r.held_since().is_some());
        assert!(!h.accept_start(&mut refused, now));
        assert!(!h.accept_start(&mut interrupted, now));
        assert!(h.accept_start(&mut r, now));
        assert_eq!(h.step(now, r, Some(7), false), Action::Resume);
    }

    #[test]
    fn duplicate_idle_needs_another_pc_reply_and_never_renews_a_request() {
        let t = Instant::now();
        for peer in [0, 18] {
            let mut r = after_takeover(t);
            let mut h = Hold::new(t);
            let at = t + Duration::from_secs(118);
            let idle = r.idle;
            h.observe(7, SampleFormat::S16, &[9, 0], at);
            h.source_queried(Some(7), at);
            let now = at + Duration::from_millis(10);
            r.source(17, 0, &[17], now);
            let snapshot = r;
            r.source(peer, 0, &[17], now);
            assert_eq!(r.idle, idle);
            assert!(!h.begin_request(snapshot, r, now, 7));
            assert!(!r.can_park_after_media());
            r.source(17, 0, &[17], now);
            assert!(h.begin_request(r, r, now, 7));
            r.source(peer, 0, &[17], now);
            r.source(17, 0, &[17], now);
            assert!(!h.begin_request(r, r, now, 7));
        }
    }

    #[test]
    fn a_denial_outside_one_uninterrupted_phone_takeover_stays_in_force() {
        let t = Instant::now();
        let mut before = both();
        before.ownership(false, t);
        before.source(18, 2, &[17], t);
        let mut after = both();
        after.source(18, 2, &[17], t);
        after.ownership(false, t);
        let mut repeated = after;
        repeated.ownership(false, t);
        repeated.source(18, 2, &[17], t);
        let mut wrong_peer = after;
        wrong_peer.source(19, 2, &[17], t);
        wrong_peer.source(18, 2, &[17], t);
        let mut changed = after;
        changed.hosts(&[(17, [0; 2]), (19, [0; 2])], &[17], t);
        changed.source(19, 2, &[17], t);
        let mut cases = vec![before, after, repeated, wrong_peer, changed];
        for activity in [1, 2, 3, 0x3f] {
            let mut r = after_takeover(t);
            r.source(18, activity, &[17], t + Duration::from_secs(84));
            cases.push(r);
        }
        for mut r in cases {
            let mut h = Hold::new(t);
            r.source(0, 0, &[17], t + Duration::from_secs(85));
            let query = t + Duration::from_secs(86);
            h.source_queried(Some(7), query);
            let now = query + Duration::from_millis(30);
            r.source(17, 0, &[17], now);
            h.observe(7, SampleFormat::S16, &[9, 0], now);
            assert!(!h.begin_request(r, r, now, 7));
            assert!(r.held_since().is_some());
        }
    }

    #[test]
    fn repeated_pc_idle_allows_one_return_attempt_but_cannot_grant_audio() {
        let t = Instant::now();
        let (mut r, mut h) = after_alert(t);
        let sent = t + Duration::from_millis(510);
        h.request_sent(7, sent);
        assert_eq!(h.step(sent, r, Some(7), false), Action::Query);
        r.source(17, 0, &[17], sent + Duration::from_millis(67));
        let now = sent + Duration::from_millis(500);
        h.observe(7, SampleFormat::S16, &[9, 0], now - Duration::from_millis(1));
        assert_eq!(h.step(now - Duration::from_millis(1), r, Some(7), false), Action::Wait);
        assert_eq!(h.step(now, r, Some(7), false), Action::TryStart);
        assert!(h.take_start(r, now, Some(7)));
        assert!(r.held_since().is_some());
        let mut accepted = r;
        assert!(h.accept_start(&mut accepted, now));
        assert_eq!(h.step(now, accepted, Some(7), false), Action::Resume);
        // A rejected START has no local suspension. New replies must not retry it.
        let later = now + Duration::from_secs(4);
        h.observe(8, SampleFormat::S16, &[9, 0], later);
        assert_eq!(h.step(later, r, Some(8), false), Action::Query);
        h.source_queried(Some(8), later);
        let reply = later + Duration::from_millis(5);
        r.source(17, 0, &[17], reply);
        assert_eq!(h.step(reply, r, Some(8), false), Action::Wait);
        assert!(!h.take_start(r, reply, Some(8)));
        h.pause_again(reply);
        for n in 1..=50 {
            let at = reply + Duration::from_secs(n * 4);
            r.source(17, 0, &[17], at);
            h.observe(7, SampleFormat::S16, &[9, 0], at);
            assert!(matches!(h.step(at, r, Some(7), false), Action::Wait | Action::Query));
            assert!(r.held_since().is_some());
        }
    }

    #[test]
    fn a_locally_suspended_accepted_start_allows_one_fresh_attempt() {
        // Capture can interrupt generation 7, or a new producer can replace it.
        for successor in [7, 8] {
            let t = Instant::now();
            let mut r = after_takeover(t);
            let mut h = Hold::new(t);
            let query = t + Duration::from_secs(118);
            assert_eq!(h.step(query, r, None, false), Action::Subscribe);
            h.observe(7, SampleFormat::S16, &[9, 0], query);
            assert_eq!(h.step(query, r, Some(7), false), Action::Query);
            h.source_queried(Some(7), query);
            let sent = query + Duration::from_millis(20);
            r.source(17, 0, &[17], sent);
            assert!(h.begin_request(r, r, sent, 7));
            h.request_sent(7, sent);
            r.source(17, 0, &[17], sent + Duration::from_millis(20));
            let started = sent + Duration::from_millis(500);
            h.observe(7, SampleFormat::S16, &[9, 0], started);
            assert!(h.take_start(r, started, Some(7)));
            h.local_preemption(r, started + Duration::from_millis(10));

            let query = started + Duration::from_millis(20);
            assert_eq!(h.step(query, r, Some(successor), false), Action::Wait);
            h.observe(successor, SampleFormat::S16, &[9, 0], query);
            assert_eq!(h.step(query, r, Some(successor), false), Action::Query);
            let now = query + Duration::from_millis(500);
            h.observe(successor, SampleFormat::S16, &[9, 0], now);
            r.source(17, 0, &[17], now);
            assert!(!h.take_start(r, now, Some(successor)));
            h.source_queried(Some(successor), now);
            assert!(!h.take_start(r, now, Some(successor)));
            let reply = now + Duration::from_millis(1);
            r.source(17, 0, &[17], reply);
            let mut changed = r;
            changed.hosts(&[(17, [0; 2]), (19, [0; 2])], &[17], reply);
            assert!(!h.take_start(changed, reply, Some(successor)));
            let mut denied = r;
            denied.ownership(false, reply);
            assert!(!h.take_start(denied, reply, Some(successor)));
            assert!(!h.begin_request(r, r, reply, successor));
            assert!(h.take_start(r, reply, Some(successor)));
            let mut accepted = r;
            assert!(h.accept_start(&mut accepted, reply));
            assert_eq!(h.step(reply, accepted, Some(successor), true), Action::Resume);

            // If Windows interrupts the retry too, no third START is possible.
            h.local_preemption(r, reply);
            let later = reply + Duration::from_secs(1);
            h.observe(successor, SampleFormat::S16, &[9, 0], later);
            h.source_queried(Some(successor), later);
            r.source(17, 0, &[17], later + Duration::from_millis(1));
            assert!(!h.take_start(r, later + Duration::from_millis(2), Some(successor)));
        }
    }

    #[test]
    fn new_producer_after_short_sound_needs_fresh_idle_without_second_request() {
        let t = Instant::now();
        let (mut r, mut h) = after_alert(t);
        let sent = t + Duration::from_millis(510);
        h.request_sent(7, sent);
        r.source(17, 0, &[17], sent + Duration::from_millis(10));
        let at = sent + Duration::from_millis(550);
        assert_eq!(h.step(at, r, None, false), Action::Wait);
        h.observe(8, SampleFormat::S16, &[9, 0], at);
        assert_eq!(h.step(at, r, Some(8), false), Action::Query);
        assert!(!h.take_start(r, at, Some(8)));
        let later = at + Duration::from_millis(500);
        h.observe(8, SampleFormat::S16, &[9, 0], later);
        assert!(!h.take_start(r, later, Some(8)));
        r.source(17, 0, &[17], later);
        assert!(h.take_start(r, later, Some(8)));
        assert!(!h.take_start(r, later, Some(8)));
    }

    #[test]
    fn grant_during_start_is_valid_until_a_later_suspend_or_takeover() {
        let t = Instant::now();
        let (mut r, mut h) = after_alert(t);
        let at = t + Duration::from_secs(1);
        r.ownership(true, at);
        assert!(h.accept_start(&mut r, at));
        h.pause_again(at + Duration::from_millis(1));
        assert_eq!(h.step(at + Duration::from_millis(2), r, Some(7), false), Action::Wait);
        r.source(18, 2, &[17], at + Duration::from_millis(3));
        assert!(!h.accept_start(&mut r, at + Duration::from_millis(4)));
    }

    #[test]
    fn return_attempt_needs_matching_peer_write_producer_and_fresh_reply() {
        let t = Instant::now();
        let (mut r, mut h) = after_alert(t);
        let sent = t + Duration::from_millis(510);
        let now = sent + Duration::from_millis(600);
        h.observe(7, SampleFormat::S16, &[9, 0], now);
        r.source(17, 0, &[17], sent);
        assert!(!h.take_start(r, now, Some(7)));
        h.request_sent(7, sent);
        assert!(!h.take_start(r, now, Some(7)));
        for address in [0, 18, 19] {
            r.source(address, 0, &[17], now);
            assert!(!h.take_start(r, now, Some(7)));
        }
        r.source(17, 0, &[17], now);
        assert!(!h.take_start(r, now, None));
        assert!(!h.take_start(r, now, Some(8)));
        assert!(!h.take_start(r, now + Duration::from_millis(150), Some(7)));
        for activity in [1, 2, 3, 0x3f] {
            let mut changed = r;
            changed.source(18, activity, &[17], now);
            assert!(!h.take_start(changed, now, Some(7)));
            assert!(!h.accept_start(&mut changed, now));
        }
        let mut changed = r;
        changed.hosts(&[(17, [0; 2]), (19, [0; 2])], &[17], now);
        assert!(!h.take_start(changed, now, Some(7)));
        changed = r;
        changed.ownership(false, now);
        assert!(!h.take_start(changed, now, Some(7)));
        let stale = now + Duration::from_secs(1);
        h.observe(7, SampleFormat::S16, &[9, 0], stale);
        assert!(!h.take_start(r, stale, Some(7)));
    }

    #[test]
    fn microphone_delay_does_not_spend_the_request_or_bypass_a_new_owner() {
        let t = Instant::now();
        let mut r = both();
        let mut h = Hold::new(t);
        r.source(18, 2, &[17], t);
        r.source(18, 0, &[17], t);
        let now = t + Duration::from_millis(350);
        h.observe(1, SampleFormat::S16, &[5, 0], now);
        assert_eq!(h.step(now, r, Some(1), false), Action::Subscribe);
        assert_eq!(h.step(now, r, Some(1), false), Action::Request);
        // The microphone was busy, so the caller did not begin the write.
        let later = now + Duration::from_millis(5);
        assert_eq!(h.step(later, r, Some(1), false), Action::Request);
        let mut changed = r;
        changed.source(18, 1, &[17], later);
        assert!(!h.begin_request(r, changed, later, 1));
        changed = r;
        changed.ownership(false, later);
        assert!(!h.begin_request(r, changed, later, 1));
        assert_eq!(h.step(later, changed, Some(1), false), Action::Wait);
        assert!(h.begin_request(r, r, later, 1));
        assert!(!h.begin_request(r, r, later, 1));
        assert_eq!(h.step(later, r, Some(1), false), Action::Wait);
    }

    #[test]
    fn a_departed_phone_cannot_block_a_fresh_grant_or_grant_by_departing() {
        let t = Instant::now();
        let mut r = both();
        let mut h = Hold::new(t);
        r.source(18, 2, &[17], t);
        r.ownership(true, t);
        r.hosts(&[(17, [0; 2])], &[17], t);
        assert_eq!(h.step(t, r, Some(1), false), Action::Wait);
        r.ownership(true, t);
        assert_eq!(h.step(t, r, Some(1), false), Action::Resume);

        let mut r = Route::default();
        r.source(18, 1, &[17], t);
        let left = t + Duration::from_millis(5);
        r.hosts(&[(17, [0; 2])], &[17], left);
        r.peer_start(t);
        assert_eq!(r.held_since(), Some(left));
        r.ownership(true, left);
        assert!(r.held_since().is_none());
    }

    #[test]
    fn missing_local_radio_cannot_hide_a_call_or_identify_a_phone() {
        let t = Instant::now();
        let mut r = Route::default();
        r.hosts(&[(17, [0; 2]), (18, [0; 2])], &[], t);
        let mut h = Hold::new(t);
        r.ownership(true, t);
        r.source(18, 1, &[], t);
        assert_eq!(h.step(t, r, Some(1), false), Action::Wait);
        r.ownership(true, t);
        assert_eq!(h.step(t, r, Some(1), false), Action::Wait);
        r.source(18, 0, &[], t);
        assert!(r.idle.is_none());
        assert_eq!(h.step(t, r, Some(1), false), Action::Wait);
        r.ownership(true, t);
        assert_eq!(h.step(t, r, Some(1), false), Action::Resume);
    }

    #[test]
    fn changes_of_owner_call_or_pair_cancel_return_evidence() {
        let t = Instant::now();
        for activity in [1, 2, 3, 0x3f] {
            let mut r = both();
            let mut h = Hold::new(t);
            r.ownership(true, t);
            r.source(18, activity, &[17], t);
            r.ownership(true, t);
            assert_eq!(h.step(t, r, Some(2), false), Action::Wait);
            r.source(18, 0, &[17], t);
            assert_eq!(h.step(t, r, Some(2), false), Action::Wait);
            r.hosts(&[(17, [0; 2]), (22, [0; 2])], &[17], t);
            assert!(r.idle.is_none());
            r.ownership(false, t);
            r.source(17, 2, &[17], t);
            assert_eq!(h.step(t, r, Some(2), false), Action::Wait);
            r.peer_start(t);
            assert_eq!(h.step(t, r, None, true), Action::Resume);
        }
    }
}

#[derive(PartialEq, Debug)]
pub(super) enum Action {
    Wait,
    Subscribe,
    Query,
    Request,
    TryStart,
    Resume,
}

pub(super) struct Hold {
    pub since: Instant,
    subscribed: bool,
    next_query: Instant,
    queried: Option<(u32, Instant)>,
    requested: Option<Instant>,
    rearmed: bool,
    // A successful ownership write and a later PC-addressed idle reply
    // permit a START attempt. Neither event is an ownership grant.
    awaiting: Option<(u32, Instant)>,
    last_pcm: Option<(u32, Instant)>,
}

impl Hold {
    pub fn pause_again(&mut self, since: Instant) {
        // A second SUSPEND cannot mint another ownership request for the same idle.
        self.since = self.since.max(since);
        self.queried = None;
        self.awaiting = None;
        self.last_pcm = None;
    }

    pub fn new(since: Instant) -> Self {
        Self {
            since,
            subscribed: false,
            next_query: since + Duration::from_millis(800),
            queried: None,
            requested: None,
            rearmed: false,
            awaiting: None,
            last_pcm: None,
        }
    }

    pub fn observe(&mut self, generation: u32, format: SampleFormat, data: &[u8], now: Instant) {
        let real = match format {
            SampleFormat::S16 => data
                .chunks_exact(2)
                .any(|p| i16::from_le_bytes(p.try_into().unwrap()).unsigned_abs() > 4),
            SampleFormat::Float32 => data.chunks_exact(4).any(|p| {
                let sample = f32::from_le_bytes(p.try_into().unwrap());
                sample.is_finite() && sample.abs() > 4.0 / 32768.0
            }),
        };
        if real {
            self.last_pcm = Some((generation, now));
        }
    }

    pub fn step(
        &mut self,
        now: Instant,
        route: Route,
        producer: Option<u32>,
        peer_started: bool,
    ) -> Action {
        if route.held_since().is_none()
            && (peer_started
                || (route.busy.is_none() && route.grant.is_some_and(|grant| grant >= self.since)))
        {
            return Action::Resume;
        }
        if !self.subscribed && now.duration_since(self.since) >= Duration::from_millis(300) {
            self.subscribed = true;
            return Action::Subscribe;
        }
        if self.requested != route.idle || !route.can_return_after_media() {
            self.awaiting = None;
        }
        if !self.demand(now, producer) {
            self.queried = None;
            return Action::Wait;
        }
        // A short Windows sound can stop before the AirPods reply. Require a
        // new source read for its successor without repeating the ownership write.
        if let (Some((previous, _)), Some(current)) = (self.awaiting, producer) {
            if previous != current {
                self.request_sent(current, now);
            }
        }
        if self.can_request(route, now, producer) {
            return Action::Request;
        }
        if self.can_try_start(route, now, producer) {
            return Action::TryStart;
        }
        if now >= self.next_query {
            self.next_query = now + Duration::from_secs(4);
            return Action::Query;
        }
        Action::Wait
    }

    pub fn demand(&self, now: Instant, producer: Option<u32>) -> bool {
        self.last_pcm.is_some_and(|(generation, at)| {
            producer == Some(generation) && now.duration_since(at) < Duration::from_millis(150)
        })
    }

    pub fn request_sent(&mut self, producer: u32, at: Instant) {
        self.awaiting = Some((producer, at));
        self.next_query = at;
    }

    pub fn source_queried(&mut self, producer: Option<u32>, at: Instant) {
        self.queried = producer.map(|generation| (generation, at));
    }

    fn can_request(&self, route: Route, now: Instant, producer: Option<u32>) -> bool {
        let Some(idle) = route.idle else { return false };
        if route.busy.is_some() || idle < self.since || self.requested == Some(idle)
            || now.duration_since(idle) < Duration::from_millis(350)
        {
            return false;
        }
        // After ownership loss, require a PC-addressed reply to this producer's
        // source query on a previously used stream before even asking to return.
        !route.denied || (self.requested.is_none() && route.can_return_after_media()
            && self.fresh_reply(route, now, producer, idle))
    }

    fn fresh_reply(&self, route: Route, now: Instant, producer: Option<u32>, after: Instant) -> bool {
        self.queried.is_some_and(|(generation, sent)| {
            producer == Some(generation) && sent > after
                && now.duration_since(sent) < Duration::from_secs(1)
                && route.fresh_pc_idle(sent, now)
        })
    }

    // Only Windows interrupted this accepted START. Allow one more attempt
    // after a fresh source read, without a second ownership write.
    pub fn local_preemption(&mut self, route: Route, now: Instant) {
        if self.rearmed || self.requested != route.idle || !route.can_return_after_media() {
            return;
        }
        if let Some((generation, _)) = self.last_pcm.take() {
            self.rearmed = true;
            self.queried = None;
            self.request_sent(generation, now);
        }
    }

    fn can_try_start(&self, route: Route, now: Instant, producer: Option<u32>) -> bool {
        self.awaiting.is_some_and(|(generation, sent)| {
            producer == Some(generation) && self.requested == route.idle
                && route.can_return_after_media()
                && now.duration_since(sent) >= Duration::from_millis(500)
                && if self.rearmed {
                    self.fresh_reply(route, now, producer, sent)
                } else {
                    route.fresh_pc_idle(sent, now)
                }
        })
    }

    pub fn take_start(&mut self, route: Route, now: Instant, producer: Option<u32>) -> bool {
        if !self.demand(now, producer) || !self.can_try_start(route, now, producer) {
            return false;
        }
        self.awaiting = None;
        true
    }

    pub fn accept_start(&self, route: &mut Route, now: Instant) -> bool {
        // A real grant can race the START reply and supersede the idle evidence.
        if route.held_since.is_none() && route.busy.is_none() && !route.denied
            && route.grant.is_some_and(|grant| grant >= self.since)
        {
            return true;
        }
        if !route.can_return_after_media() || self.requested != route.idle {
            return false;
        }
        route.peer_start(now);
        true
    }

    // Recheck the idle after microphone preflight. Count the write attempt
    // even on timeout because the peer may already have received it.
    pub fn begin_request(&mut self, route: Route, current: Route, now: Instant, producer: u32) -> bool {
        if current.idle != route.idle || !self.demand(now, Some(producer))
            || !self.can_request(current, now, Some(producer))
        {
            return false;
        }
        self.requested = current.idle;
        self.rearmed = false;
        true
    }
}
