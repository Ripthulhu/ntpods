//! Convert a verified Windows source block to stereo before AAC framing.
use super::{
    pcm::{FrameAssembler, SampleFormat},
    spatial::Spatial,
};
use crate::{spatial_settings, Ctx};
use std::{fmt::Write, io};

pub(super) struct Room<'a> {
    ctx: &'a Ctx,
    address: u64,
    format: SampleFormat,
    dsp: Spatial,
    revision: u64,
    mask: u32,
    enabled: bool,
    tracked: bool,
    reported: Option<(u32, bool, bool, Option<String>)>,
    peaks: [f32; 8],
    next_pose: u64,
    last_orientation: Option<(u64, [f32; 4])>,
}

impl<'a> Room<'a> {
    pub(super) fn new(ctx: &'a Ctx, address: u64, format: SampleFormat) -> Self {
        Self {
            ctx,
            address,
            format,
            dsp: Spatial::default(),
            revision: 0,
            mask: 0,
            enabled: false,
            tracked: false,
            reported: None,
            peaks: [0.; 8],
            next_pose: 0,
            last_orientation: None,
        }
    }

    fn configure(&mut self, mask: u32) {
        // A mask change also changes the revision. Never reuse an unrelated
        // speaker layout if the settings lock is contended for this block.
        if self.mask != mask {
            self.peaks.fill(0.);
            self.mask = mask;
            // Load the right HRTF on the first request, including surround.
            self.dsp.set_source(mask);
            self.revision = 0;
        }
        if let Some(config) = self
            .ctx
            .spatial
            .try_config(self.address, mask, self.revision)
        {
            self.revision = config.revision;
            // The preferences snapshot can change even when the final mode
            // matches the previous one (for instance a quick off/on).
            self.reported = None;
            self.last_orientation = None;
            self.enabled = config.mode != "off";
            self.tracked = config.mode == "tracked";
            let profile = match config.profile.as_str() {
                "h3" => 3,
                "h20" => 20,
                _ => 0,
            };
            self.dsp.configure(
                self.enabled && self.format == SampleFormat::Float32,
                profile,
                &config.room,
            );
        } else if self.revision == 0 && self.enabled {
            self.enabled = false;
            self.tracked = false;
            self.dsp.configure(false, 0, "");
        }
    }

    fn sample_pose(&mut self, now: u64) -> (Option<[f32; 4]>, Option<[i16; 3]>) {
        if !self.tracked {
            return (None, None);
        }
        let mut pose = None;
        if let Ok(tracker) = self.ctx.head_tracking.try_lock() {
            // Bridge a brief sensor lock without extending the report's lifetime.
            self.last_orientation = tracker
                .orientation(now)
                .map(|(expires, q)| (expires.min(now.saturating_add(20)), q));
            if now >= self.next_pose {
                pose = tracker.pose_degrees(now);
            }
        }
        let orientation = self.last_orientation.filter(|(expires, _)| now < *expires);
        (orientation.map(|(_, q)| q), pose)
    }

    pub(super) fn process(&mut self, mask: u32, data: Vec<u8>) -> io::Result<Vec<u8>> {
        if data.is_empty() {
            return Ok(data);
        }
        self.configure(mask);
        let now = self.ctx.mic_clock.elapsed().as_millis() as u64;
        let (orientation, pose) = self.sample_pose(now);
        let pcm = if self.format == SampleFormat::Float32 {
            if self.enabled {
                self.meter(mask, &data, now, pose);
            }
            self.dsp
                .process(data, mask.count_ones(), mask, orientation)?
        } else {
            data
        };
        let active = self.enabled && self.dsp.active();
        let tracking = active && orientation.is_some();
        let error = if !self.enabled {
            None
        } else if self.format != SampleFormat::Float32 {
            Some("Spatial audio requires the Float32 audio driver.")
        } else {
            self.dsp.error()
        };
        if self.reported.as_ref().is_none_or(|(m, a, t, e)| {
            (*m, *a, *t, e.as_deref()) != (mask, active, tracking, error)
        }) {
            let error = error.map(str::to_owned);
            self.reported = Some((mask, active, tracking, error.clone()));
            spatial_settings::report(self.ctx, self.address, mask, active, tracking, error);
        }
        Ok(pcm)
    }

    fn meter(&mut self, mask: u32, data: &[u8], now: u64, pose: Option<[i16; 3]>) {
        let channels = mask.count_ones() as usize;
        if !(2..=8).contains(&channels) {
            return;
        }
        for frame in data.chunks_exact(channels * 4) {
            for (peak, sample) in self.peaks.iter_mut().zip(frame.chunks_exact(4)) {
                let sample = f32::from_le_bytes(sample.try_into().unwrap());
                if sample.is_finite() {
                    *peak = peak.max(sample.abs());
                }
            }
        }
        if now >= self.next_pose {
            spatial_settings::try_report_pose(
                self.ctx,
                self.address,
                room_pose(mask, pose, &self.peaks),
            );
            self.next_pose = now.saturating_add(100);
            self.peaks.fill(0.);
        }
    }

    pub(super) fn reset(&mut self) {
        self.last_orientation = None;
        self.dsp.reset();
        self.peaks.fill(0.);
        if self.reported.take().is_some() {
            spatial_settings::report(self.ctx, self.address, 0, false, false, None);
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        self.dsp.has_pending()
    }

    pub(super) fn drain_frame(&mut self, pcm: &mut FrameAssembler) -> io::Result<Option<Vec<u8>>> {
        while self.has_pending() {
            let data = self.dsp.drain(pcm.read_limit())?;
            if data.is_empty() {
                break;
            }
            if let Some(frame) = pcm.push(&data)? {
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }
}

impl Drop for Room<'_> {
    fn drop(&mut self) {
        if self.reported.is_some() {
            spatial_settings::report(self.ctx, self.address, 0, false, false, None);
        }
    }
}

fn room_pose(mask: u32, pose: Option<[i16; 3]>, peaks: &[f32; 8]) -> String {
    let mut bits = mask;
    let mut active = 0;
    let mut levels = String::with_capacity(32);
    for &peak in peaks.iter().take(mask.count_ones() as usize) {
        let db = (20. * peak.log10()).round().clamp(-60., 0.) as i8;
        if db > -60 {
            active |= bits & bits.wrapping_neg();
        }
        bits &= bits - 1;
        if !levels.is_empty() {
            levels.push(',');
        }
        write!(&mut levels, "{db}").unwrap();
    }
    match pose {
        Some([y, p, r]) => format!("ROOM_POSE {y} {p} {r} {mask} {active} {levels}"),
        None => format!("ROOM_POSE none none none {mask} {active} {levels}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_tracker_never_extends_a_pose_beyond_its_sensor_deadline() {
        let ctx = Ctx::for_test();
        *ctx.head_tracking.lock().unwrap() =
            crate::head_tracking::Tracker::for_calibration_test(100);
        let mut room = Room::new(&ctx, 17, SampleFormat::Float32);
        room.tracked = true;
        let (fresh, angles) = room.sample_pose(120);
        assert_eq!(angles, Some([10, 0, 0]));
        {
            let _busy = ctx.head_tracking.lock().unwrap();
            assert_eq!(room.sample_pose(139).0, fresh);
            assert_eq!(room.sample_pose(140).0, None);
        }
        let fading = room.sample_pose(340).0;
        assert!(fading.is_some() && fading != fresh);
        let _busy = ctx.head_tracking.lock().unwrap();
        assert_eq!(room.sample_pose(349).0, fading);
        assert_eq!(room.sample_pose(350).0, None);
    }

    #[test]
    fn meter_preserves_sparse_side_channel_positions() {
        let mut peaks = [0.; 8];
        peaks[0] = 0.5;
        peaks[5] = 1.0;
        let pose = room_pose(0x60f, Some([-102, 12, 7]), &peaks);
        assert_eq!(pose, "ROOM_POSE -102 12 7 1551 1025 -6,-60,-60,-60,-60,0");
        assert!(ntpods_ipc::valid_spatial_pose(&pose));
        assert!(ntpods_ipc::valid_spatial_pose(&room_pose(
            0x63f, None, &peaks
        )));
    }

    #[test]
    fn last_partial_block_drains_before_padding_and_reset_cancels_the_tail() {
        let ctx = Ctx::for_test();
        let mut room = Room::new(&ctx, 17, SampleFormat::Float32);
        room.mask = 3;
        room.dsp.configure(true, u32::MAX, "");
        let mut pcm = FrameAssembler::new_with_format(480, SampleFormat::Float32).unwrap();
        let signal = 0.25f32.to_le_bytes().repeat(250 * 2);
        let started = room.process(3, signal.clone()).unwrap();
        assert!(pcm.push(&started).unwrap().is_none());
        let frame = room.drain_frame(&mut pcm).unwrap().unwrap();
        assert_eq!(&frame[..240 * 8], &[0; 240 * 8]);
        assert_eq!(&frame[240 * 8..], &signal[..240 * 8]);
        assert!(room.drain_frame(&mut pcm).unwrap().is_none());
        let tail = pcm.finish().unwrap();
        assert_eq!(&tail[..10 * 8], &signal[240 * 8..]);
        assert!(tail[10 * 8..].iter().all(|v| *v == 0));
        room.process(3, signal).unwrap();
        assert!(room.has_pending());
        room.reset();
        assert!(!room.has_pending());
        assert!(room.drain_frame(&mut pcm).unwrap().is_none());
    }

    #[test]
    fn switching_off_keeps_the_last_pulse_then_releases_the_delay_at_silence() {
        let ctx = Ctx::for_test();
        for frames in [479, 480, 1024] {
            let mut room = Room::new(&ctx, 17, SampleFormat::Float32);
            room.dsp.configure(true, u32::MAX, "");
            let mut pulse = vec![0; frames * 8];
            pulse[(frames - 1) * 8..].copy_from_slice(&0.25f32.to_le_bytes().repeat(2));
            let start = room.process(3, pulse.clone()).unwrap();
            assert!(start.iter().all(|&b| b == 0));
            room.dsp.configure(false, 0, "");
            assert!(room.has_pending());
            let mut delayed = room.process(3, vec![0; 17 * 8]).unwrap();
            delayed.extend(room.process(3, vec![0; 223 * 8]).unwrap());
            assert_eq!(delayed, &pulse[(frames - 240) * 8..]);
            assert!(!room.has_pending());
            assert_eq!(room.process(3, pulse.clone()).unwrap(), pulse);
        }
    }

    #[test]
    fn conventional_stereo_is_unchanged_and_empty_reads_keep_the_layout() {
        let ctx = Ctx::for_test();
        for format in [SampleFormat::Float32, SampleFormat::S16] {
            let mut room = Room::new(&ctx, 17, format);
            let raw = vec![27; format.read_bytes()];
            assert_eq!(room.process(3, raw.clone()).unwrap(), raw);
            assert!(room.process(0, vec![]).unwrap().is_empty());
            assert_eq!(room.mask, 3);
            assert!(!room.has_pending());
            room.reset();
            assert!(room.reported.is_none());
        }
    }
}
