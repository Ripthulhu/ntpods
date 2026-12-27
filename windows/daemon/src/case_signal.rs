//! One local group read per live control session, only while Find is open.
//! Never grants battery, pairing, wake, case-control or audio-routing authority.

use crate::{aap, att_settings, case_group, hearing, nearby_finder::CaseQuery, settings_read, Ctx};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(super) fn information(ctx: &Ctx, mac: u64, session: u64, data: &[u8]) {
    if !data.starts_with(&[4, 0, 4, 0, 0x1d, 0]) {
        return;
    }
    let ids = aap::parse_metadata(data).and_then(|(model, firmware, _)| {
        case_group::Components::new(&model, &firmware, aap::parse_component_serials(data)?)
    });
    let mut finder = ctx.nearby_finder.lock().unwrap();
    if ctx.mac() == mac
        && hearing::session() == session
        && finder.information(&format!("{mac:012x}"), session, ids)
    {
        crate::publish_nearby_finder(ctx, &finder);
    }
}

pub(super) fn poll(ctx: &Ctx, mac: u64, session: u64) {
    if ctx.mac() != mac || hearing::session() != session || !hearing::att_available() {
        return;
    }
    let connection = ctx.connect_requested.snapshot();
    let Some(query) = ctx
        .nearby_finder
        .lock()
        .unwrap()
        .claim_case(&format!("{mac:012x}"), session)
    else {
        return;
    };
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let current = || {
            ctx.mac() == mac
                && ctx.connect_requested.snapshot() == connection
                && hearing::session() == session
                && !ctx.shutting_down.load(Ordering::Acquire)
                && !ctx.user_disconnected.load(Ordering::Acquire)
        };
        let result = lookup(&ctx, mac, query, &current);
        let mut finder = ctx.nearby_finder.lock().unwrap();
        if finder.finish_case(query, result.filter(|_| current())) {
            crate::publish_nearby_finder(&ctx, &finder);
        }
    });
}

fn lookup(ctx: &Ctx, mac: u64, query: CaseQuery, current: impl Fn() -> bool) -> Option<u64> {
    let endpoints = crate::hfp_endpoints::Endpoints::new().ok()?;
    if !current()
        || !settings_read::case_read_available(ctx)
        || endpoints.busy(mac).unwrap_or(true)
        || crate::volume::render_activity(ctx.volume_target()).unwrap_or(true)
    {
        return None;
    }
    settings_read::claim_idle(ctx)?;
    let driver = ctx.driver_cell.lock().unwrap().clone()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    // Never queue a background exchange behind a pair handoff.
    let ready = || {
        current()
            && Instant::now() < deadline
            && settings_read::case_read_available(ctx)
            && ctx
                .nearby_finder
                .try_lock()
                .is_ok_and(|f| f.case_current(query))
    };
    hearing::try_att_transaction(&driver, &ready, |exchange| {
        let channel = att_settings::discover_case_channel(&mut |p| exchange(p));
        let Some(handle) = reserve_channel(&ctx.nearby_finder, query, channel, || {
            !crate::volume::render_activity(ctx.volume_target()).unwrap_or(true) && ready()
        })? else {
            return Ok(None);
        };
        case_group::read(
            query.ids,
            handle,
            exchange,
            |ms, buf| driver.att_recv(ms, buf),
            || driver.att_send(&[0x1e]),
            &current,
        )
    })
    .ok()
    .flatten()
    .flatten()
}

fn reserve_channel(
    finder: &std::sync::Mutex<crate::nearby_finder::Finder>,
    query: CaseQuery,
    channel: Result<Option<u16>, String>,
    idle: impl FnOnce() -> bool,
) -> Result<Option<u16>, String> {
    let Ok(Some(handle)) = channel else {
        if let Ok(mut finder) = finder.try_lock() {
            finder.case_discovery_failed(query);
        }
        return channel;
    };
    // Playback can start during discovery. Only the group write can generate a late indication.
    let reserved = idle() && finder.try_lock().is_ok_and(|mut finder| finder.begin_case(query));
    Ok(reserved.then_some(handle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearby_finder::Finder;
    use std::sync::Mutex;

    fn searching() -> Mutex<Finder> {
        let mut finder = Finder::new("a".into(), true);
        let ids = case_group::Components::new("A3063", "9B47", ["C", "L", "R"]);
        finder.information("a", 1, ids);
        finder.start("a").unwrap();
        Mutex::new(finder)
    }

    #[test]
    fn playback_during_discovery_defers_the_only_group_write() {
        let finder = searching();
        let mut writes = 0;
        for idle in [false, true] {
            let query = finder.lock().unwrap().claim_case("a", 1).unwrap();
            let handle = reserve_channel(&finder, query, Ok(Some(0x123)), || idle).unwrap();
            assert_eq!(handle.is_some(), idle);
            if let Some(handle) = handle {
                let result = case_group::read(
                    query.ids,
                    handle,
                    |packet| {
                        assert_eq!(packet, [0x12, 0x23, 1, 1, 0x0b, 1]);
                        writes += 1;
                        Ok(vec![0x13])
                    },
                    |_, _| Ok(0),
                    || unreachable!(),
                    || true,
                );
                assert_eq!(result, Ok(None));
            }
            assert!(!finder.lock().unwrap().finish_case(query, None));
        }
        assert_eq!(writes, 1);
        let mut finder = finder.lock().unwrap();
        finder.start("a").unwrap();
        assert!(finder.claim_case("a", 1).is_none());
    }

    #[test]
    fn failed_discovery_waits_for_a_new_search() {
        let finder = searching();
        for unavailable in [Ok(None), Err("invalid discovery response".to_owned())] {
            let query = finder.lock().unwrap().claim_case("a", 1).unwrap();
            assert_eq!(
                reserve_channel(&finder, query, unavailable.clone(), || unreachable!()),
                unavailable
            );
            let mut finder = finder.lock().unwrap();
            assert!(!finder.finish_case(query, None));
            assert!(finder.claim_case("a", 1).is_none());
            finder.start("a").unwrap();
            let retry = finder.claim_case("a", 1).unwrap();
            assert!(!finder.finish_case(retry, None));
        }
    }
}
