use crate::{layout::Layout, profile};
use audionimbus::{
    AudioBufferMut, AudioBufferRef, AudioSettings, BinauralEffect, BinauralEffectParams,
    BinauralEffectSettings, Context, ContextSettings, Direction, Hrtf, HrtfInterpolation,
};

pub const BLOCK: usize = 240;
const LFE: usize = 3;

struct Speaker {
    channel: usize,
    bit: usize,
    azimuth: f32,
    direction: [f32; 3],
    effect: BinauralEffect,
    pending_samples: usize,
}

pub struct Renderer {
    pub channels: usize,
    pub mask: u32,
    speakers: Vec<Speaker>,
    params: BinauralEffectParams,
    gains: [f32; 8],
    targets: [f32; 8],
    playing: bool,
    headroom: f32,
}

fn placement(layout: &Layout, bit: usize, azimuth: f32) -> ([f32; 3], f32) {
    let (az, el, db) = layout.speakers[bit].map_or((azimuth, 0., 0.), |(az, el, db)| {
        (f32::from(az), f32::from(el), f32::from(db))
    });
    let (s, c) = az.to_radians().sin_cos();
    let mut bearing = (s * f32::from(layout.width.min(300)) / 100.).atan2(c);
    // At 300% the default front speakers reach ±60°. Only the fronts widen
    // further, reaching the listener's sides at 500%.
    if layout.width > 300 && bit < 2 {
        let extra = (f32::from(layout.width - 300) * 0.15).to_radians();
        bearing += if bit == 0 { -extra } else { extra };
    }
    let (s, c) = bearing.sin_cos();
    let (height, horizontal) = el.to_radians().sin_cos();
    (
        [s * horizontal, height, -c * horizontal],
        10_f32.powf(db / 20.),
    )
}

fn rotate([x, y, z, w]: [f32; 4], [a, b, c]: [f32; 3]) -> Direction {
    let u = 2. * (y * c - z * b);
    let v = 2. * (z * a - x * c);
    let t = 2. * (x * b - y * a);
    Direction::new(
        a + w * u + y * t - z * v,
        b + w * v + z * u - x * t,
        c + w * t + x * v - y * u,
    )
}

impl Renderer {
    pub fn new(channels: u32, mask: u32, profile: u32) -> Option<Self> {
        let angles: &[f32] = match (channels, mask) {
            (2, 3) => &[-30., 30.],
            (6, 0x3f | 0x60f) => &[-30., 30., 0., 0., -110., 110.],
            (8, 0x63f) => &[-30., 30., 0., 0., -150., 150., -90., 90.],
            _ => return None,
        };
        let audio = AudioSettings {
            sampling_rate: 48_000,
            frame_size: BLOCK as u32,
        };
        let hrtf_settings = profile::settings(profile)?;
        let context = Context::try_new(&ContextSettings::default()).ok()?;
        let hrtf = Hrtf::try_new(&context, &audio, &hrtf_settings).ok()?;
        let settings = BinauralEffectSettings { hrtf: hrtf.clone() };
        let mut speakers = Vec::with_capacity(angles.len());
        let bits = (0..11).filter(|bit| mask & (1 << bit) != 0);
        for (channel, (bit, &azimuth)) in bits.zip(angles).enumerate() {
            if bit != LFE {
                speakers.push(Speaker {
                    channel,
                    bit,
                    azimuth,
                    direction: placement(&Layout::default(), bit, azimuth).0,
                    effect: BinauralEffect::try_new(&context, &audio, &settings).ok()?,
                    pending_samples: 0,
                });
            }
        }
        Some(Self {
            channels: channels as usize,
            mask,
            speakers,
            params: BinauralEffectParams {
                direction: Direction::new(0., 0., -1.),
                interpolation: HrtfInterpolation::Bilinear,
                spatial_blend: 1.,
                hrtf,
                peak_delays: None,
            },
            gains: [1.; 8],
            targets: [1.; 8],
            playing: false,
            headroom: 1.,
        })
    }

    pub fn reset(&mut self) {
        for speaker in &mut self.speakers {
            speaker.effect.reset();
            speaker.pending_samples = 0;
        }
        self.playing = false;
        self.gains = self.targets;
        self.headroom = 1.;
    }

    pub fn set_layout(&mut self, layout: Layout) {
        for speaker in &mut self.speakers {
            (speaker.direction, self.targets[speaker.channel]) =
                placement(&layout, speaker.bit, speaker.azimuth);
        }
        self.targets[LFE] = placement(&layout, LFE, 0.).1;
        if !self.playing {
            self.gains = self.targets;
        }
    }

    pub fn render(
        &mut self,
        input: &[f32],
        rotation: [f32; 4],
        stereo: &mut [[f32; 2]; BLOCK],
    ) -> Option<()> {
        let norm = rotation.iter().map(|x| x * x).sum::<f32>();
        if !(0.9..=1.1).contains(&norm)
            || input.len() != BLOCK * self.channels
            || input.iter().any(|sample| !sample.is_finite())
        {
            return None;
        }
        let rotation = rotation.map(|value| value / norm.sqrt());
        let mut mono = [0.; BLOCK];
        let mut planes = [0.; 2 * BLOCK];
        let mut buffer = AudioBufferMut::try_new(&mut planes, 2).ok()?;
        let step = |ch: usize| (self.targets[ch] - self.gains[ch]) / BLOCK as f32;
        if self.channels == 2 {
            stereo.fill([0.; 2]);
        } else {
            // The LFE channel bypasses head tracking and is equal in both ears.
            let mut gain = self.gains[LFE];
            let delta = step(LFE);
            for (out, frame) in stereo.iter_mut().zip(input.chunks_exact(self.channels)) {
                gain += delta;
                *out = [frame[LFE] * gain * 0.25; 2];
            }
        }
        for speaker in &mut self.speakers {
            let mut active = false;
            for (sample, frame) in mono.iter_mut().zip(input.chunks_exact(self.channels)) {
                *sample = frame[speaker.channel];
                active |= *sample != 0.;
            }
            if !active && speaker.pending_samples == 0 {
                continue;
            }
            self.params.direction = rotate(rotation, speaker.direction);
            let source = AudioBufferRef::try_new(&mono, 1).ok()?;
            speaker
                .effect
                .apply(&self.params, &source, &mut buffer)
                .ok()?;
            // Steam Audio still windows the previous input on the next apply().
            // Flush that block and its convolution tail with the live head pose.
            speaker.pending_samples = if active {
                BLOCK + speaker.effect.tail_size()
            } else {
                speaker.pending_samples.saturating_sub(BLOCK)
            };
            let left = buffer.channel(0)?;
            let right = buffer.channel(1)?;
            let mut gain = self.gains[speaker.channel];
            let delta = step(speaker.channel);
            for (i, out) in stereo.iter_mut().enumerate() {
                gain += delta;
                out[0] += left[i] * gain * 0.5;
                out[1] += right[i] * gain * 0.5;
            }
        }
        self.gains = self.targets;
        self.playing = true;
        let mut peak = 0_f32;
        for &sample in stereo.iter().flatten() {
            if !sample.is_finite() {
                self.reset();
                // Extreme finite PCM can overflow convolution. Drop that block
                // without disabling spatial playback for the rest of the stream.
                if input.iter().any(|sample| sample.abs() > 1.) {
                    stereo.fill([0.; 2]);
                    return Some(());
                }
                return None;
            }
            peak = peak.max(sample.abs());
        }
        // Correlated full-scale speakers can exceed unity even with the mix trim.
        // Link both ears to preserve localization and release over 100 ms.
        const CEILING: f32 = 0.98;
        let limit = if peak > CEILING { CEILING / peak } else { 1. };
        self.headroom = self.headroom.min(limit);
        if self.headroom < 1. {
            let start = self.headroom;
            self.headroom = (start + 0.05).min(limit);
            let delta = (self.headroom - start) / BLOCK as f32;
            for (i, out) in stereo.iter_mut().enumerate() {
                let gain = start + (i + 1) as f32 * delta;
                out[0] *= gain;
                out[1] *= gain;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_surround_channels_leave_their_filters_idle() {
        let mut renderer = Renderer::new(8, 0x63f, 0).unwrap();
        let mut pcm = [0.; BLOCK * 8];
        let mut stereo = [[1.; 2]; BLOCK];
        let identity = [0., 0., 0., 1.];
        renderer.render(&pcm, identity, &mut stereo).unwrap();
        assert_eq!(stereo, [[0.; 2]; BLOCK]);
        for frame in pcm.chunks_exact_mut(8) {
            frame[0] = 0.1;
            frame[1] = -0.1;
        }
        renderer.render(&pcm, identity, &mut stereo).unwrap();
        for speaker in &renderer.speakers {
            assert_eq!(speaker.effect.tail_size() > 0, speaker.channel < 2);
        }
        renderer.reset();
        assert!(renderer.speakers.iter().all(|s| s.pending_samples == 0));
    }

    #[test]
    fn late_impulse_and_returning_surround_match_continuous_filtering() {
        let mut renderer = Renderer::new(8, 0x63f, 0).unwrap();
        let mut reference = Renderer::new(8, 0x63f, 0).unwrap();
        for block in 0..18 {
            let mut pcm = [0.; BLOCK * 8];
            if block == 0 || block == 2 {
                pcm[BLOCK * 8 - 1] = 0.1;
            }
            if block == 9 {
                assert_eq!(renderer.speakers.last().unwrap().pending_samples, 0);
                let layout = Layout::parse(b"ROOM 100 10,75,10,-6").unwrap();
                renderer.set_layout(layout);
                reference.set_layout(layout);
            }
            if block == 11 {
                pcm[7] = 1e-12;
            }
            let (s, c) = (block as f32 * 0.09).sin_cos();
            let pose = [0., s, 0., c];
            let mut actual = [[0.; 2]; BLOCK];
            let mut expected = [[0.; 2]; BLOCK];
            for speaker in &mut reference.speakers {
                speaker.pending_samples = BLOCK;
            }
            reference.render(&pcm, pose, &mut expected).unwrap();
            renderer.render(&pcm, pose, &mut actual).unwrap();
            assert_eq!(actual, expected, "block {block}");
            if matches!(block, 1 | 3 | 11) {
                assert!(actual.iter().flatten().any(|&v| v != 0.));
            }
        }
    }
}
