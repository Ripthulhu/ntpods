//! A paused player can keep the Windows endpoint running with digital silence.
//! The AirPods only interpret stem swipes as amplification while media is stopped.
use super::pcm::SampleFormat;
use ntpods_ipc::Snapshot;
use std::time::{Duration, Instant};

pub(super) fn enabled(state: &Snapshot) -> bool {
    state.connected
        && !state.link_stale
        && state.anc == 3
        && !state.anc_unconfirmed
        && !state.hearing_aid_pending
        && !state.hardware_diagnostics_pending
        && !state.transparency_pending
        && !state
            .headphone_accommodations
            .as_ref()
            .is_some_and(|s| s.pending)
        && !state.device_controls_pending.contains_key(&0x2F)
        && state
            .device_controls_requested
            .get(&0x2F)
            .or_else(|| state.device_controls.get(&0x2F))
            == Some(&1)
}

// A completed, unacknowledged On can allow an idle suspension. It does not
// authorize an AirPods settings write, infer enrollment, or change any gain.
pub(super) fn hearing_active(modes: crate::hearing::ModeState) -> bool {
    modes.hearing_enrolled == Some(true)
        && modes.hearing_enabled == Some(true)
        && modes.assist_enabled == Some(true)
}

#[derive(Default)]
pub(super) struct Silence {
    next: Option<Instant>,
    since: Option<Instant>,
    previous: Option<[u64; 5]>,
}

impl Silence {
    pub fn due(&mut self, now: Instant) -> bool {
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        self.next = Some(now + Duration::from_millis(250));
        true
    }

    pub fn observe(&mut self, now: Instant, counts: Option<[u64; 5]>) -> bool {
        // Only count consecutive zero packets supplied by the source itself.
        // Driver-generated zeros from starvation, mute or volume setup don't count.
        let last = self.previous;
        self.previous = counts;
        if let (Some([total, missing, zero, signal, gated]), Some(old)) = (counts, last) {
            if total > old[0]
                && total.checked_sub(old[0]) == zero.checked_sub(old[2])
                && missing == old[1]
                && signal == old[3]
                && gated == old[4]
                && total != u64::MAX
            {
                return now.duration_since(*self.since.get_or_insert(now))
                    >= Duration::from_secs(3);
            }
        }
        self.since = None;
        false
    }
}

pub(super) fn signal(format: SampleFormat, data: &[u8]) -> bool {
    match format {
        SampleFormat::S16 => data.iter().any(|byte| *byte != 0),
        SampleFormat::Float32 => data
            .chunks_exact(4)
            .any(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()) & 0x7fff_ffff != 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_transparency_swipe_choice_can_park() {
        let mut state = Snapshot {
            connected: true,
            anc: 3,
            ..Default::default()
        };
        assert!(!enabled(&state));
        state.device_controls.insert(0x2F, 2);
        state.device_controls_requested.insert(0x2F, 1);
        assert!(enabled(&state));
        state.device_controls_pending.insert(0x2F, 2);
        assert!(!enabled(&state));
        state.device_controls_pending.clear();
        state.anc = 2;
        assert!(!enabled(&state));
        state.anc = 3;
        state.link_stale = true;
        assert!(!enabled(&state));
    }

    #[test]
    fn an_open_shared_gate_without_an_active_fitting_is_not_enough() {
        let mode = || crate::hearing::ModeState {
            hearing_enrolled: Some(true),
            hearing_enabled: Some(true),
            assist_enabled: Some(true),
            ..Default::default()
        };
        assert!(hearing_active(mode()));
        for value in [None, Some(false)] {
            assert!(!hearing_active(crate::hearing::ModeState {
                hearing_enrolled: value,
                ..mode()
            }));
            assert!(!hearing_active(crate::hearing::ModeState {
                hearing_enabled: value,
                ..mode()
            }));
            assert!(!hearing_active(crate::hearing::ModeState {
                assist_enabled: value,
                ..mode()
            }));
        }
    }

    #[test]
    fn starvation_mutes_signal_or_missing_counters_break_the_quiet_window() {
        for interruption in [
            None,
            Some([2, 0, 2, 0, 0]),
            Some([3, 1, 2, 0, 0]),
            Some([3, 0, 3, 0, 1]),
            Some([3, 0, 2, 1, 0]),
        ] {
            let mut quiet = Silence::default();
            let t = Instant::now();
            assert!(!quiet.observe(t, Some([1, 0, 1, 0, 0])));
            assert!(!quiet.observe(t, Some([2, 0, 2, 0, 0])));
            assert!(!quiet.observe(t + Duration::from_secs(3), interruption));
            assert!(!quiet.observe(t + Duration::from_secs(4), Some([4, 0, 4, 0, 0])));
        }
    }

    #[test]
    fn unbroken_zero_packets_can_park_after_three_seconds() {
        let t = Instant::now();
        let mut quiet = Silence::default();
        assert!(quiet.due(t));
        assert!(!quiet.due(t));
        for i in 0..=4 {
            assert_eq!(
                quiet.observe(t + Duration::from_secs(i), Some([i, 0, i, 0, 0])),
                i == 4
            );
        }
    }

    #[test]
    fn the_quietest_sample_on_either_channel_wakes_the_stream() {
        assert!(!signal(SampleFormat::S16, &[0; 4]));
        assert!(signal(SampleFormat::S16, &[0, 0, 1, 0]));
        assert!(!signal(SampleFormat::Float32, &[0, 0, 0, 128, 0, 0, 0, 0]));
        assert!(signal(SampleFormat::Float32, &[0, 0, 0, 128, 1, 0, 0, 0]));
    }

    #[test]
    fn a_short_wake_block_survives_startup_priming_in_order() {
        use super::super::pcm::{FrameAssembler, StartupPriming};
        for format in [SampleFormat::S16, SampleFormat::Float32] {
            for frames in [1, 240, 480] {
                let mut pcm = FrameAssembler::new_with_format(480, format).unwrap();
                let mut prefix = vec![0; frames * format.frame_bytes()];
                prefix[0] = 1;
                let mut priming =
                    StartupPriming::new(Duration::from_millis(100), 480, format).unwrap();
                assert!(signal(format, &prefix));
                let onset = pcm.push(&prefix).unwrap();
                priming.start();
                let mut output = Vec::new();
                let mut frame = priming.next_frame(&mut pcm, onset, true).unwrap();
                while let Some(bytes) = frame {
                    output.extend(bytes);
                    frame = priming.next_frame(&mut pcm, None, true).unwrap();
                }
                let pad = 4800 * format.frame_bytes();
                assert_eq!(&output[pad..pad + prefix.len()], prefix);
                assert_eq!(output.iter().filter(|&&b| b != 0).count(), 1);
            }
        }
    }
}
