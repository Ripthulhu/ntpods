use super::*;

const CASE: u64 = 0x0402_0305_0602;

pub(super) fn path(mac: u64) -> Option<PathBuf> {
    Some(std::env::temp_dir().join(format!(
        "ntpods-case-search-{}-{mac:012x}.dat",
        std::process::id()
    )))
}

#[test]
fn maintenance_always_releases_after_connection_failure_or_cancellation() {
    for (started, active, stopped, expected) in [
        (true, Some(true), true, true),
        (true, None, true, false),
        (false, None, true, false),
        (true, Some(true), false, false),
    ] {
        let mut requests = Vec::new();
        let mut results = [Some(false), active].into_iter();
        let result = maintain_once(
            |on| {
                requests.push(on);
                if on {
                    started
                } else {
                    stopped
                }
            },
            || results.next().unwrap(),
        );
        assert_eq!(requests, [true, false]);
        assert_eq!(result, expected);
    }
}

fn matched() -> (Policy, Clock) {
    let mut wake = Policy::default();
    let ids = Components::new("A3063", "9B47", ["TESTCASE", "TESTLEFT", "TESTRIGHT"]).unwrap();
    assert!(wake.identify(ids, CASE));
    wake.pair = Some((17, [7; 32]));
    (wake, now().after(1_000))
}

#[test]
fn invalid_information_rejects_a_saved_match_in_either_key_order() {
    let mac = 18;
    let device = format!("{mac:012x}");
    let mut packet = vec![4, 0, 4, 0, 0x31, 0, 2, 1, 0, 16, 0];
    packet.extend([1; 16]);
    packet.extend([4, 0, 16, 0]);
    packet.extend([2; 16]);
    let keys = battery_ble::parse_keys(mac, &packet).unwrap();
    let binding = keys.case_binding().unwrap();
    let (mut saved, at) = matched();
    saved.pair = Some((mac, binding));
    for (firmware, case, valid) in [
        ("9B47", "TESTCASE", true),
        ("9A348", "TESTCASE", false),
        ("9B47", "", false),
        ("9B47", "OTHERCASE", false),
    ] {
        let ids = Components::new("A3063", firmware, [case, "TESTLEFT", "TESTRIGHT"]);
        for keys_first in [true, false] {
            saved.persist(Some(at.after(DAY))).unwrap();
            let mut finder = Finder::new(device.clone(), false);
            if !keys_first {
                finder.information(&device, 1, ids);
            }
            finder.set_identity(&device, true);
            finder.restore_case(&keys);
            if keys_first {
                assert!(finder.wake.enabled);
                finder.information(&device, 1, ids);
            }
            assert_eq!(finder.wake.matches(CASE), valid);
            assert_eq!(finder.wake.enabled, valid);
            assert_eq!(load(mac, binding).is_some(), valid);
            assert_eq!(finder.wake.left(at), valid.then_some(DAY));
        }
    }
}

#[test]
fn leaving_find_before_the_worker_tick_saves_the_first_connectable_beacon() {
    for shutdown in [false, true] {
        leave_before_tick(shutdown);
    }
}

fn leave_before_tick(shutdown: bool) {
    let ctx = Ctx::for_test();
    ctx.mac.store(17, Ordering::Release);
    let device = "000000000011";
    ctx.state.lock().unwrap().device_id = device.into();
    let mut finder = ctx.nearby_finder.lock().unwrap();
    finder.set_identity(device, true);
    finder.wake = matched().0;
    finder.wake.enabled = true;
    let owner = finder.start(device).unwrap();
    let first = now();
    let later = first.after(200);
    finder.wake.offer(true, CASE, first, first.after(40));
    finder.wake.offer(true, CASE, later, later);
    assert_eq!(finder.wake.pending.unwrap().observed.tick, later.tick);
    assert!(finder.stop(device, owner));
    assert!(finder.wake.pending.is_none());
    assert_eq!(finder.wake.left(later), Some(DAY - 200));
    drop(finder);
    ctx.shutting_down.store(shutdown, Ordering::Release);
    step(&ctx);
    let saved = load(17, [7; 32]).unwrap();
    assert_eq!(
        saved.deadline.unwrap().remaining(first.after(400)),
        DAY - 400
    );
    assert!(remove(17));
}

#[test]
fn playback_defers_the_pulse_but_opt_out_cancels_the_unsaved_day() {
    let (mut wake, at) = matched();
    wake.pair = Some((19, [7; 32]));
    wake.enabled = true;
    wake.playing = true;
    wake.offer(true, CASE + 1, at, at);
    wake.offer(true, CASE, at, at.after(FRESH + 1));
    assert!(wake.left(at).is_none());
    wake.offer(true, CASE, at, at.after(50));
    assert!(wake.pending.is_none());
    assert_eq!(wake.left(at.after(50)), Some(DAY - 50));
    wake.set(false, 1);
    wake.save_day(|_, _| panic!("saved after opt-out"));
    assert!(wake.left(at).is_none());
}

#[test]
fn only_a_fresh_matching_connectable_beacon_can_request_a_pulse() {
    let (mut wake, at) = matched();
    assert!(observed(None, at).is_none());
    assert!(observed(Some(at.wall + 1), at).is_none());
    assert!(observed(Some(at.wall - FRESH - 1), at).is_none());
    wake.offer(false, CASE, at, at);
    wake.offer(true, CASE + 1, at, at);
    wake.offer(true, CASE, at, at.after(FRESH + 1));
    wake.offer(true, CASE, at.after(1), at);
    assert!(wake.pending.is_none());
    wake.playing = true;
    wake.offer(true, CASE, at, at);
    assert!(wake.pending.is_none());
    wake.playing = false;
    wake.offer(true, CASE, at, at.after(FRESH));
    assert_eq!(wake.pending.unwrap().address, CASE);
    let pending = wake.revision;
    wake.cancel_attempt();
    assert!(wake.pending.is_none());
    assert_ne!(wake.revision, pending);
    assert!(!wake.enabled);
}

#[test]
fn foreground_and_opt_in_share_the_same_cooldown_without_inventing_a_signal() {
    let (mut wake, at) = matched();
    wake.finish(at.tick, true);
    assert!(wake.snapshot(true, at).active);
    assert!(!wake.snapshot(false, at).active);
    assert_eq!(wake.left(at), None);
    wake.enabled = true;
    wake.scan = true;
    let start = at.after(100);
    wake.offer(false, CASE, start, start);
    wake.save_day(|_, _| true);
    assert_eq!(wake.left(start), Some(DAY));
    assert!(wake.snapshot(false, start).active);
    let early = at.after(PERIOD - 1);
    wake.offer(false, CASE, early, early);
    assert!(wake.pending.is_none());
    let due = at.after(PERIOD);
    wake.offer(false, CASE, due, due);
    assert!(wake.pending.is_some());
    wake.finish(due.tick, false);
    assert!(!wake.snapshot(true, due).active);
    let retry = due.after(60_000);
    wake.offer(true, CASE, due.after(59_999), due.after(59_999));
    assert!(wake.pending.is_none());
    wake.offer(true, CASE, retry, retry);
    assert!(wake.pending.is_some());
}

#[test]
fn repeated_openings_and_reports_never_extend_a_day() {
    let (mut wake, at) = matched();
    wake.enabled = true;
    wake.offer(false, CASE, at, at);
    wake.save_day(|_, _| true);
    wake.finish(at.tick, true);
    let end = at.after(DAY);
    wake.lid(true, at.after(1_000));
    wake.lid(false, at.after(1_200));
    wake.offer(false, CASE, at.after(2_000), at.after(2_000));
    wake.save_day(|_, _| panic!("extended"));
    assert_eq!(wake.left(at.after(2_000)), Some(DAY - 2_000));
    wake.lid(false, end);
    assert_eq!(wake.left(end), Some(0));
    assert!(!wake.background(end));
    wake.offer(false, CASE, end, end);
    assert!(wake.pending.is_none());
    // Foreground Find can still refresh the case but cannot reset this deadline.
    wake.offer(true, CASE, end, end);
    assert!(wake.pending.is_some());
    wake.save_day(|_, _| panic!("rearmed without an edge"));
    wake.lid(true, end.after(1));
    wake.lid(false, end);
    assert!(!wake.background(end.after(2)));
    wake.lid(false, end.after(3));
    assert!(wake.background(end.after(4)));
    assert!(wake.pending.is_none());
    wake.offer(false, CASE, end.after(2), end.after(4));
    wake.save_day(|_, _| panic!("used a pre-opening beacon"));
    wake.offer(false, CASE, end.after(5), end.after(5));
    wake.save_day(|_, _| true);
    assert_eq!(wake.left(end.after(6)), Some(DAY - 1));
    assert!(wake.opened.is_none());
}

#[test]
fn persisted_deadline_counts_sleep_and_reboot_without_a_fresh_day() {
    let start = Clock {
        wall: DAY * 10,
        tick: 40_000,
    };
    let end = start.after(DAY);
    let resumed = start.after(DAY / 2);
    assert_eq!(end.remaining(resumed), DAY / 2);
    assert_eq!(
        end.remaining(Clock {
            wall: resumed.wall - 5_000,
            ..resumed
        }),
        DAY / 2
    );
    assert_eq!(
        end.remaining(Clock {
            tick: 1_000,
            ..resumed
        }),
        DAY / 2
    );
    assert_eq!(
        end.remaining(Clock {
            wall: start.wall - 1,
            tick: 1_000
        }),
        0
    );
    assert_eq!(end.remaining(end.after(10_000)), 0);
}

#[test]
fn failed_deadline_save_disarms_background_until_an_explicit_edit() {
    let (mut wake, at) = matched();
    wake.enabled = true;
    wake.scan = true;
    wake.offer(true, CASE, at, at);
    wake.cancel_attempt();
    wake.save_day(|_, _| false);
    assert!(wake.snapshot(false, at).save_failed);
    assert!(!wake.scan);
    wake.offer(false, CASE, at, at);
    assert!(wake.pending.is_none());
    wake.offer(true, CASE, at, at);
    wake.save_day(|_, _| panic!("repeated a failed save"));
    assert!(wake.pending.is_some());
    wake.clear_pair();
    assert!(!wake.matched() && !wake.enabled && !wake.save_failed);
    assert!(wake.pending.is_none());
}

#[test]
fn persisted_identity_omits_raw_component_identifiers_and_rejects_replacements() {
    let (wake, at) = matched();
    let saved = Saved {
        binding: [7; 32],
        identity: wake.identity.unwrap(),
        deadline: Some(at.after(DAY)),
    };
    let json = serde_json::to_string(&saved).unwrap();
    assert!(
        !json.contains("TESTCASE") && !json.contains("TESTLEFT") && !json.contains("TESTRIGHT")
    );
    assert!(!json.contains(&CASE.to_string()));
    let mut protected = battery_ble::dpapi(json.as_bytes(), true).unwrap();
    let restored = decode_saved(&protected, [7; 32]).unwrap();
    assert_eq!(restored.deadline.unwrap().remaining(at), DAY);
    assert!(decode_saved(&protected, [8; 32]).is_none());
    protected[0] ^= 1;
    assert!(decode_saved(&protected, [7; 32]).is_none());
    assert!(wake.matches(CASE));
    assert!(!wake.matches(CASE + 1));
    assert!(!wake
        .belongs_to(Components::new("A3063", "9B47", ["NEW", "TESTLEFT", "TESTRIGHT"]).unwrap()));
}

#[test]
fn shutting_down_or_switching_routes_revokes_extra_scan_permission() {
    let ctx = Ctx::for_test();
    ctx.mac.store(17, Ordering::Release);
    let device = "000000000011";
    ctx.state.lock().unwrap().device_id = device.into();
    let mut finder = ctx.nearby_finder.lock().unwrap();
    finder.set_identity(device, true);
    finder.wake = matched().0;
    finder.wake.enabled = true;
    drop(finder);
    playback(&ctx, 17, true);
    assert!(scanning(&ctx));
    playback(&ctx, 17, false);
    assert!(!scanning(&ctx));
    playback(&ctx, 17, true);
    ctx.state.lock().unwrap().dongle.present = true;
    assert!(!scanning(&ctx));
    ctx.state.lock().unwrap().dongle.present = false;
    ctx.capture_active.store(true, Ordering::Release);
    assert!(!scanning(&ctx));
    ctx.capture_active.store(false, Ordering::Release);
    ctx.shutting_down.store(true, Ordering::Release);
    assert!(!scanning(&ctx));
}

#[test]
fn stale_pair_or_zero_request_cannot_enable_background_search() {
    let ctx = Ctx::for_test();
    ctx.mac.store(17, Ordering::Release);
    let device = "000000000011";
    ctx.state.lock().unwrap().device_id = device.into();
    ctx.nearby_finder.lock().unwrap().set_identity(device, true);
    set(&ctx, "000000000012", true, 1);
    set(&ctx, device, true, 0);
    assert_eq!(ctx.state.lock().unwrap().case_keep_awake.request_id, 0);
    set(&ctx, device, true, 2);
    let status = ctx.state.lock().unwrap().case_keep_awake;
    assert!(status.save_failed && !status.enabled && !status.supported);
    assert_eq!(status.request_id, 2);
}
