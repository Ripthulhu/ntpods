//! Read and edit the selected USB audio endpoint. Only an explicit client edit writes gain.
use super::{volume, Ctx};
use ntpods_ipc::{Command, DongleState, DongleVolume};
use std::{
    sync::{atomic::Ordering, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;

#[derive(Clone, PartialEq, Eq)]
struct Target {
    serial: String,
    session: u64,
    generation: u32,
    pair: u64,
}

impl Target {
    fn current(d: &DongleState) -> Option<Self> {
        d.has_usb_volume_endpoint().then(|| Self {
            serial: d.serial.clone().unwrap(),
            session: d.session,
            generation: d.generation,
            pair: d.pair_token,
        })
    }
}

struct Edit {
    target: Target,
    percent: Option<u8>,
    muted: Option<bool>,
}

impl Edit {
    fn queue(slot: &mut Option<Self>, target: Target, percent: Option<u8>, muted: Option<bool>) {
        if slot.as_ref().is_none_or(|edit| edit.target != target) {
            *slot = Some(Self {
                target,
                percent: None,
                muted: None,
            });
        }
        let edit = slot.as_mut().unwrap();
        if let Some(percent) = percent {
            edit.percent = Some(percent);
            if percent > 0 {
                edit.muted = Some(false);
            }
        }
        if muted.is_some() {
            edit.muted = muted;
        }
    }

    fn current(&self, ctx: &Ctx) -> bool {
        let state = ctx.state.lock().unwrap();
        if ctx.shutting_down.load(Ordering::Acquire)
            || !ctx.dongle.inventory_ready()
            || state.dongle.output_volume.is_none()
            || Target::current(&state.dongle).as_ref() != Some(&self.target)
        {
            return false;
        }
        let mut pending = ctx.dongle_volume.pending.lock().unwrap();
        if let Some(newer) = pending.as_mut() {
            // A mute queued after dequeue still needs the user's unwritten slider level.
            if newer.target == self.target {
                newer.percent = newer.percent.or(self.percent);
                newer.muted = newer.muted.or(self.muted);
            }
            return false;
        }
        true
    }

    fn apply<E>(
        mut self,
        ctx: &Ctx,
        set_level: impl Fn(u8) -> Result<(), E>,
        get_mute: impl FnOnce() -> Result<bool, E>,
        set_mute: impl FnOnce(bool) -> Result<(), E>,
    ) -> Result<(), E> {
        // Change gain on the muted side of a transition. A COM call can outlive
        // the selected pair or the user's intent, so recheck before each setter.
        if !self.current(ctx) {
            return Ok(());
        }
        if self.muted != Some(true) {
            if let Some(percent) = self.percent.take() {
                set_level(percent)?;
            }
        }
        if let Some(muted) = self.muted {
            if !self.current(ctx) {
                return Ok(());
            }
            let observed = get_mute()?;
            if !self.current(ctx) {
                return Ok(());
            }
            if observed != muted {
                set_mute(muted)?;
            }
            self.muted = None;
            if muted && self.current(ctx) {
                if let Some(percent) = self.percent {
                    set_level(percent)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Controller {
    pending: Mutex<Option<Edit>>,
    worker: OnceLock<thread::Thread>,
}

pub(super) fn apply(ctx: &Ctx, command: &Command) -> bool {
    let Command::SetDongleVolume {
        session,
        generation,
        pair_token,
        percent,
        muted,
    } = *command
    else {
        return false;
    };
    let state = ctx.state.lock().unwrap();
    let d = &state.dongle;
    if ctx.dongle.inventory_ready()
        && d.session == session
        && d.generation == generation
        && d.pair_token == pair_token
        && d.output_volume.is_some()
        && percent.is_some() != muted.is_some()
        && percent.is_none_or(|p| p <= 100)
    {
        if let Some(target) = Target::current(d) {
            let controller = &ctx.dongle_volume;
            Edit::queue(
                &mut controller.pending.lock().unwrap(),
                target,
                percent,
                muted,
            );
            if let Some(worker) = controller.worker.get() {
                worker.unpark();
            }
        }
    }
    true
}

fn read(endpoint: &IAudioEndpointVolume) -> Option<DongleVolume> {
    unsafe {
        let scalar = endpoint.GetMasterVolumeLevelScalar().ok()?;
        if !(0.0..=1.0).contains(&scalar) {
            return None;
        }
        Some(DongleVolume {
            percent: (scalar * 100.0).round() as u8,
            muted: endpoint.GetMute().ok()?.as_bool(),
        })
    }
}

fn write(ctx: &Ctx, endpoint: &IAudioEndpointVolume, edit: Edit) -> windows::core::Result<()> {
    edit.apply(
        ctx,
        |percent| unsafe {
            endpoint.SetMasterVolumeLevelScalar(f32::from(percent) / 100.0, std::ptr::null())
        },
        || unsafe { Ok(endpoint.GetMute()?.as_bool()) },
        |muted| unsafe { endpoint.SetMute(muted, std::ptr::null()) },
    )
}

pub(super) fn start(ctx: Ctx) {
    thread::spawn(move || {
        volume::init();
        let controller = &ctx.dongle_volume;
        let _ = controller.worker.set(thread::current());
        let mut target = None;
        let mut endpoint = None;
        let mut retry = Instant::now();
        while !ctx.shutting_down.load(Ordering::Acquire) {
            let current = Target::current(&ctx.state.lock().unwrap().dongle);
            if target != current {
                target = current;
                endpoint = None;
                retry = Instant::now();
            }
            if let Some(owner) = target.as_ref() {
                if endpoint.is_none() && Instant::now() >= retry {
                    endpoint = volume::dongle_endpoint(&owner.serial);
                    retry = Instant::now() + Duration::from_secs(2);
                }
            }
            let edit = controller.pending.lock().unwrap().take();
            let observed = endpoint.as_ref().and_then(|endpoint| {
                if let Some(edit) = edit {
                    if Some(&edit.target) == target.as_ref() {
                        // Even a failed edit can have applied the first of two setters.
                        let _ = write(&ctx, endpoint, edit);
                    }
                }
                read(endpoint)
            });
            if observed.is_none() {
                endpoint = None;
            }
            let changed = {
                let mut state = ctx.state.lock().unwrap();
                let d = &mut state.dongle;
                let changed = Target::current(d) == target && d.output_volume != observed;
                if changed {
                    d.output_volume = observed;
                }
                changed
            };
            if changed {
                ctx.push_state();
            }
            thread::park_timeout(Duration::from_millis(250));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a connected USB audio dongle and NTPODS_TEST_DONGLE_SERIAL"]
    fn read_selected_hardware_volume() {
        volume::init();
        let serial = std::env::var("NTPODS_TEST_DONGLE_SERIAL").unwrap();
        let endpoint = volume::dongle_endpoint(&serial)
            .expect("selected board has an active hardware volume endpoint");
        let observed = read(&endpoint).expect("physical endpoint readback");
        assert!(observed.percent <= 100);
        assert!(volume::dongle_endpoint("unattached-test-board").is_none());
        // Exercise the same initial USB discovery and snapshot publication used by WinUI.
        let ctx = Ctx::for_test();
        ctx.state.lock().unwrap().dongle = DongleState {
            present: true,
            selected: true,
            connected: true,
            usb_audio_available: true,
            session: 1,
            generation: 1,
            pair_token: 1,
            serial: Some(serial),
            ..Default::default()
        };
        start(ctx.clone());
        let published = || ctx.state.lock().unwrap().dongle.output_volume;
        let deadline = Instant::now() + Duration::from_secs(3);
        while published().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(published(), Some(observed));
        ctx.state.lock().unwrap().dongle.connected = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while published().is_some() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        ctx.shutting_down.store(true, Ordering::Release);
        assert!(published().is_none());
        println!("Selected USB endpoint volume: {observed:?}");
    }

    #[test]
    fn volume_requires_one_connected_usb_board_and_expires_on_handoff_or_replacement() {
        let mut d = DongleState {
            present: true,
            selected: true,
            connected: true,
            usb_audio_available: true,
            session: 11,
            generation: 2,
            pair_token: 5,
            serial: Some("board-a".into()),
            ..Default::default()
        };
        let first = Target::current(&d).unwrap();
        d.pair_token = 0;
        assert!(Target::current(&d).is_none());
        d.pair_token = 5;
        d.generation = 0;
        assert!(Target::current(&d).is_none());
        d.generation = 2;
        d.connected = false;
        assert!(Target::current(&d).is_none());
        d.connected = true;
        d.ambiguous = true;
        assert!(Target::current(&d).is_none());
        d.ambiguous = false;
        d.usb_audio_available = false;
        assert!(Target::current(&d).is_none());
        d.usb_audio_available = true;
        d.serial = Some("board-b".into());
        assert!(Target::current(&d).unwrap() != first);
        d.serial = Some("board-a".into());
        d.generation += 1;
        assert!(Target::current(&d).unwrap() != first);
    }

    #[test]
    fn a_queued_edit_expires_when_endpoint_readback_is_lost() {
        let ctx = connected_ctx();
        let target = Target::current(&ctx.state.lock().unwrap().dongle).unwrap();
        let edit = Edit { target, percent: Some(60), muted: Some(false) };
        ctx.state.lock().unwrap().dongle.output_volume = None;
        edit.apply::<()>(
            &ctx,
            |_| panic!("Stale volume"),
            || panic!("Stale mute read"),
            |_| panic!("Stale unmute"),
        ).unwrap();
    }

    #[test]
    fn coalesced_edits_change_level_only_on_the_muted_side_and_stop_on_failure() {
        let ctx = connected_ctx();
        for (muted, expected) in [(true, ["mute", "level"]), (false, ["level", "unmute"])] {
            for failure in [None, Some(expected[0]), Some(expected[1])] {
                let mut slot = None;
                let target = Target::current(&ctx.state.lock().unwrap().dongle).unwrap();
                Edit::queue(&mut slot, target.clone(), Some(90), None);
                Edit::queue(&mut slot, target, None, Some(muted));
                let calls = std::cell::RefCell::new(Vec::new());
                let record = |name| {
                    calls.borrow_mut().push(name);
                    if failure == Some(name) {
                        Err(name)
                    } else {
                        Ok(())
                    }
                };
                let result = slot.unwrap().apply(
                    &ctx,
                    |percent| {
                        assert_eq!(percent, 90);
                        record("level")
                    },
                    || Ok(!muted),
                    |on| record(if on { "mute" } else { "unmute" }),
                );
                assert_eq!(result.err(), failure);
                let count = if failure == Some(expected[0]) { 1 } else { 2 };
                assert_eq!(calls.into_inner(), &expected[..count]);
            }
        }
    }

    #[test]
    fn a_mute_after_dequeue_keeps_only_the_unwritten_level_for_this_endpoint() {
        let ctx = connected_ctx();
        let target = Target::current(&ctx.state.lock().unwrap().dongle).unwrap();
        let queue_mute = || Edit::queue(
            &mut ctx.dongle_volume.pending.lock().unwrap(),
            target.clone(),
            None,
            Some(true),
        );
        for already_written in [false, true] {
            let edit = Edit { target: target.clone(), percent: Some(5), muted: Some(false) };
            if !already_written {
                queue_mute();
            }
            edit.apply(
                &ctx,
                |_| {
                    assert!(already_written);
                    queue_mute();
                    Ok::<_, ()>(())
                },
                || panic!("Superseded mute read"),
                |_| panic!("Superseded unmute"),
            ).unwrap();
            let next = ctx.dongle_volume.pending.lock().unwrap().take().unwrap();
            assert_eq!(next.muted, Some(true));
            assert_eq!(next.percent, (!already_written).then_some(5));
        }
    }

    #[test]
    fn blocked_level_or_mute_read_cannot_unmute_a_newer_edit_or_replacement_pair() {
        for during_level in [true, false] {
            for replace in [true, false] {
                let ctx = connected_ctx();
                let target = Target::current(&ctx.state.lock().unwrap().dongle).unwrap();
                let edit = Edit {
                    target: target.clone(),
                    percent: Some(90),
                    muted: Some(false),
                };
                let interrupt = || {
                    if replace {
                        ctx.state.lock().unwrap().dongle.pair_token += 1;
                    } else {
                        Edit::queue(
                            &mut ctx.dongle_volume.pending.lock().unwrap(),
                            target.clone(),
                            None,
                            Some(true),
                        );
                    }
                };
                edit.apply(
                    &ctx,
                    |_| {
                        if during_level {
                            interrupt()
                        }
                        Ok::<_, ()>(())
                    },
                    || {
                        assert!(!during_level);
                        interrupt();
                        Ok(true)
                    },
                    |_| panic!("Stale unmute"),
                )
                .unwrap();
                assert_eq!(
                    ctx.dongle_volume
                        .pending
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|e| e.muted),
                    (!replace).then_some(true)
                );
            }
        }
    }

    #[test]
    fn a_newer_change_during_mute_prevents_a_late_gain_write() {
        let ctx = connected_ctx();
        let target = Target::current(&ctx.state.lock().unwrap().dongle).unwrap();
        let edit = Edit {
            target: target.clone(),
            percent: Some(90),
            muted: Some(true),
        };
        edit.apply(
            &ctx,
            |_| panic!("Stale level"),
            || Ok::<_, ()>(false),
            |on| {
                assert!(on);
                Edit::queue(
                    &mut ctx.dongle_volume.pending.lock().unwrap(),
                    target.clone(),
                    Some(20),
                    None,
                );
                Ok(())
            },
        )
        .unwrap();
    }

    #[test]
    fn rapid_edits_keep_latest_gain_and_mute_intent_on_the_same_board_only() {
        let mut slot = None;
        let mut target = Target {
            session: 1,
            generation: 2,
            pair: 3,
            serial: "a".into(),
        };
        Edit::queue(&mut slot, target.clone(), Some(65), None);
        Edit::queue(&mut slot, target.clone(), Some(52), None);
        Edit::queue(&mut slot, target.clone(), None, Some(true));
        assert_eq!(
            slot.as_ref().map(|e| (e.percent, e.muted)),
            Some((Some(52), Some(true)))
        );
        Edit::queue(&mut slot, target.clone(), Some(23), None);
        assert_eq!(slot.as_ref().unwrap().muted, Some(false));
        target.serial = "b".into();
        Edit::queue(&mut slot, target, None, Some(false));
        assert_eq!(slot.unwrap().percent, None);
    }

    fn connected_ctx() -> Ctx {
        let ctx = Ctx::for_test();
        ctx.state.lock().unwrap().dongle = DongleState {
            session: 7,
            generation: 4,
            pair_token: 9,
            serial: Some("a".into()),
            output_volume: Some(DongleVolume { percent: 41, muted: true }),
            present: true,
            selected: true,
            connected: true,
            usb_audio_available: true,
            ..Default::default()
        };
        ctx
    }

    #[test]
    fn ipc_dispatch_accepts_only_explicit_edits_for_the_current_readable_output() {
        let ctx = connected_ctx();
        ctx.state.lock().unwrap().dongle.output_volume = None;
        let send = |session, generation, pair_token, percent, muted| {
            crate::apply_dongle_command(
                &ctx,
                Command::SetDongleVolume {
                    session,
                    generation,
                    pair_token,
                    percent,
                    muted,
                },
            );
            ctx.dongle_volume.pending.lock().unwrap().take()
        };
        assert!(send(7, 4, 9, Some(50), None).is_none());
        ctx.state.lock().unwrap().dongle.output_volume = Some(DongleVolume {
            percent: 41,
            muted: true,
        });
        for (session, generation, pair) in [(8, 4, 9), (7, 5, 9), (7, 4, 8)] {
            assert!(send(session, generation, pair, Some(50), None).is_none());
        }
        assert!(send(7, 4, 9, Some(110), None).is_none());
        assert!(send(7, 4, 9, Some(50), Some(true)).is_none());
        let level = send(7, 4, 9, Some(50), None).unwrap();
        assert_eq!((level.percent, level.muted), (Some(50), Some(false)));
        let mute = send(7, 4, 9, None, Some(true)).unwrap();
        assert_eq!((mute.percent, mute.muted), (None, Some(true)));
        crate::apply_dongle_command(&ctx, Command::ToggleMute);
        assert!(ctx.dongle_volume.pending.lock().unwrap().is_none());
    }
}
