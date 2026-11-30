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
    if d.session == session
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

fn write(endpoint: &IAudioEndpointVolume, edit: Edit) -> windows::core::Result<()> {
    unsafe {
        if let Some(percent) = edit.percent {
            endpoint.SetMasterVolumeLevelScalar(f32::from(percent) / 100.0, std::ptr::null())?;
        }
        if let Some(muted) = edit.muted {
            if endpoint.GetMute()?.as_bool() != muted {
                endpoint.SetMute(muted, std::ptr::null())?;
            }
        }
    }
    Ok(())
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
                    if Some(&edit.target) == target.as_ref()
                        && Target::current(&ctx.state.lock().unwrap().dongle) == target
                    {
                        write(endpoint, edit).ok()?;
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

    #[test]
    fn ipc_dispatch_accepts_only_explicit_edits_for_the_current_readable_output() {
        let ctx = Ctx::for_test();
        ctx.state.lock().unwrap().dongle = DongleState {
            session: 7,
            generation: 4,
            pair_token: 9,
            serial: Some("a".into()),
            present: true,
            selected: true,
            connected: true,
            usb_audio_available: true,
            ..Default::default()
        };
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
