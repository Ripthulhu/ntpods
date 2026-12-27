use super::protocol::invalid;
use std::io;
use std::thread::{self, JoinHandle};

mod backend;
use backend::Renderer;

const BLOCK: usize = 240;
const STEREO_BYTES: usize = 8;
const STEREO: u32 = 3;
// A 256-tap filter can extend into two more 240-frame blocks.
const TAIL_BLOCKS: usize = 2;

#[derive(Default)]
pub(super) struct Spatial {
    enabled: bool,
    bypassed: bool,
    profile: u32,
    mask: u32,
    layout: String,
    stream: Option<Box<Stream>>,
    requested: Option<(u32, u32)>,
    loading: Option<JoinHandle<io::Result<Renderer>>>,
    renderer: Option<Renderer>,
    previous: Option<Renderer>,
    error: Option<String>,
}

impl Spatial {
    pub(super) fn set_source(&mut self, mask: u32) {
        if self.mask != mask {
            self.reset();
            if self.mask.max(STEREO) != mask {
                // A renderer reads exactly the channels it was created for.
                retire(self.renderer.take());
                if self.loading.is_none() {
                    self.requested = None;
                }
                if let Some(stream) = self.stream.as_deref_mut() {
                    stream.targets = room_gains(mask, &self.layout);
                    stream.gains = stream.targets;
                }
            }
            self.mask = mask;
        }
    }

    pub(super) fn configure(&mut self, enabled: bool, profile: u32, layout: &str) {
        if enabled && !self.enabled && self.renderer.is_none() {
            // Off was reversed before the next block reached the filters.
            self.renderer = self.previous.take();
        }
        self.enabled = enabled;
        if !enabled {
            if self.stream.is_some() && !self.has_pending() {
                self.reset();
            } else if self.stream.as_ref().is_some_and(|stream| stream.used == 0) {
                self.begin_bypass();
            }
            self.error = None;
            self.poll(false);
            return;
        }
        if self.stream.is_none() {
            let mut stream = Box::new(Stream::new());
            if self.bypassed {
                stream.live = 2 * BLOCK;
                self.bypassed = false;
            }
            self.stream = Some(stream);
        }
        self.profile = profile;
        let layout = if layout.is_empty() {
            "ROOM 100"
        } else {
            layout
        };
        let changed = self.layout != layout;
        let stream = self.stream.as_mut().unwrap();
        stream.targets = room_gains(self.mask.max(STEREO), layout);
        if stream.pending == 0 {
            stream.gains = stream.targets;
        }
        if changed {
            self.layout.clear();
            self.layout.push_str(layout);
            if self.renderer.is_none() && self.loading.is_none() {
                self.requested = None;
            }
        }
        self.poll(changed);
    }

    fn begin_bypass(&mut self) {
        // Finish a partial block with its original gains. Keep the delay line
        // through the fade until a silent gap permits immediate bypass.
        self.switch_to(None);
        self.stream.as_mut().unwrap().targets = [1.; 8];
    }

    fn switch_to(&mut self, next: Option<Renderer>) {
        let old = std::mem::replace(&mut self.renderer, next);
        if self.has_pending() && self.previous.is_none() {
            self.previous = old;
        } else {
            retire(old);
        }
    }

    fn poll(&mut self, update_layout: bool) {
        // A room edit also applies to the HRTF still playing during a load.
        if update_layout
            && self
                .renderer
                .as_mut()
                .is_some_and(|r| !r.layout(&self.layout))
        {
            self.switch_to(None);
            self.error = Some("Invalid spatial speaker layout".into());
        }
        // At most one loader. Rapid changes coalesce to the latest
        // profile and mask rather than queuing expensive HRTF loads.
        if self.loading.as_ref().is_some_and(|job| !job.is_finished()) {
            return;
        }
        let desired = self
            .enabled
            .then_some((self.mask.max(STEREO), self.profile));
        if let Some(job) = self.loading.take() {
            match job
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("Spatial loader stopped")))
            {
                Ok(renderer) if self.requested != desired => retire(Some(renderer)),
                Ok(mut renderer) => {
                    if renderer.layout(&self.layout) {
                        if renderer.profile != self.profile {
                            self.error =
                                Some("Requested HRTF unavailable. Using the default HRTF.".into());
                        }
                        self.switch_to(Some(renderer));
                    } else {
                        retire(Some(renderer));
                        self.error = Some("Invalid spatial speaker layout".into());
                    }
                }
                Err(error) if self.requested == desired => {
                    self.error = Some(format!("Spatial audio unavailable: {error}"));
                }
                Err(_) => {}
            }
        }
        if self.requested != desired {
            self.requested = desired;
            self.error = None;
            let Some((mask, profile)) = desired else {
                return;
            };
            if self.renderer.as_ref().is_some_and(|r| r.profile == profile) {
                return;
            }
            let job = thread::Builder::new()
                .name("spatial-loader".into())
                .spawn(move || Renderer::load(mask, profile));
            match job {
                Ok(job) => self.loading = Some(job),
                Err(error) => self.error = Some(format!("Could not start spatial audio: {error}")),
            }
        }
    }

    pub(super) fn active(&self) -> bool {
        self.enabled && self.renderer.is_some()
    }

    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(super) fn reset(&mut self) {
        self.bypassed = false;
        retire(self.previous.take());
        if !self.enabled {
            retire(self.renderer.take());
            self.stream = None;
        } else if let Some(stream) = self.stream.as_deref_mut() {
            let gains = stream.targets;
            *stream = Stream::new();
            stream.gains = gains;
            stream.targets = gains;
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.reset();
        }
    }

    pub(super) fn process(
        &mut self,
        mut pcm: Vec<u8>,
        channels: u32,
        mask: u32,
        orientation: Option<[f32; 4]>,
    ) -> io::Result<Vec<u8>> {
        // An empty read carries no reliable mask and is not a discontinuity.
        if pcm.is_empty() {
            return Ok(pcm);
        }
        if !matches!(
            (channels, mask),
            (2, STEREO) | (6, 0x3f | 0x60f) | (8, 0x63f)
        ) || pcm.len() % (channels as usize * 4) != 0
        {
            return Err(invalid("Invalid spatial PCM block"));
        }
        self.set_source(mask);
        if self.stream.is_none() {
            self.bypassed = true;
            if self.loading.is_some() {
                self.poll(false);
            }
            if channels != 2 {
                downmix(&mut pcm, channels as usize);
            }
            return Ok(pcm);
        }
        self.poll(false);
        if let Some(stream) = self.stream.as_deref_mut() {
            stream.pose = orientation.and_then(normalize);
        }
        self.convert(&mut pcm, false);
        Ok(pcm)
    }

    pub(super) fn has_pending(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|stream| stream.pending != 0)
    }

    pub(super) fn drain(&mut self, maximum: usize) -> io::Result<Vec<u8>> {
        if maximum % STEREO_BYTES != 0 {
            return Err(invalid("Partial stereo frame in spatial drain"));
        }
        let pending = self.stream.as_ref().map_or(0, |stream| stream.pending);
        let mut pcm = vec![0; maximum.min(pending * STEREO_BYTES)];
        if !pcm.is_empty() {
            self.convert(&mut pcm, true);
        }
        Ok(pcm)
    }

    fn convert(&mut self, pcm: &mut Vec<u8>, draining: bool) {
        let channels = self.mask.count_ones() as usize;
        let stride = if draining { STEREO_BYTES } else { channels * 4 };
        let frames = pcm.len() / stride;
        // Read a complete input frame before reusing its storage for stereo.
        // One block of fixed delay lets a 1,024-frame AAC read split anywhere.
        for frame in 0..frames {
            let stream = self.stream.as_deref_mut().unwrap();
            let offset = stream.used * channels;
            let target = &mut stream.input[offset..offset + channels];
            if draining {
                target.fill(0.0);
            } else {
                unpack(&pcm[frame * stride..(frame + 1) * stride], target);
            }
            if target.iter().any(|&v| v != 0.0) {
                stream.pending = BLOCK
                    * if self.renderer.is_some() {
                        1 + TAIL_BLOCKS
                    } else {
                        1
                    };
                stream.signal = true;
            } else {
                stream.pending = stream.pending.saturating_sub(1);
            }
            let index = stream.used * 2;
            let mut out = [stream.stereo[index], stream.stereo[index + 1]];
            if stream.live != 0 {
                // On a live enable, cover the first block with the current
                // downmix, then crossfade to the buffered timeline.
                let t = (2 * BLOCK + 1 - stream.live).min(BLOCK) as f32 / BLOCK as f32;
                let dry = mix_with_gains(target, &[1.; 8], &stream.targets, t);
                let weight = stream.live.min(BLOCK) as f32 / BLOCK as f32;
                for side in 0..2 {
                    out[side] = dry[side] * weight + out[side] * (1. - weight);
                }
                stream.live -= 1;
            }
            store(pcm, frame, out);
            stream.used += 1;
            if stream.used == BLOCK {
                stream.used = 0;
                self.render_block(channels);
                if !self.enabled {
                    self.begin_bypass();
                }
            }
        }
        pcm.truncate(frames * STEREO_BYTES);
        if !self.enabled && !self.has_pending() {
            self.reset();
        }
    }

    fn render_block(&mut self, channels: usize) {
        let stream = self.stream.as_deref_mut().unwrap();
        let mut previous = self.previous.take();
        if !stream.signal && stream.tail == 0 {
            stream.stereo.fill(0.);
            stream.dry = false;
            stream.gains = stream.targets;
            retire(previous);
            return;
        }

        // Both HRTFs see the same input block and pose. A replacement must
        // produce valid output before the last good filter is released.
        let mut from = [0.; BLOCK * 2];
        let old_ok = previous.as_mut().is_some_and(|r| {
            r.render(&stream.input, &mut from, stream.pose) && from.iter().all(|v| v.is_finite())
        });
        if let Some(renderer) = &mut self.renderer {
            if !renderer.render(&stream.input, &mut stream.stereo, stream.pose)
                || !stream.stereo.iter().all(|v| v.is_finite())
            {
                retire(self.renderer.take());
                if old_ok {
                    self.renderer = previous.take();
                    stream.stereo = from;
                    self.error = Some("Spatial renderer failed. Keeping the previous HRTF.".into());
                } else {
                    self.error = Some("Spatial renderer failed. Using stereo.".into());
                }
            }
        }
        let fade_from_dry = stream.dry && self.renderer.is_some() && !old_ok;
        if fade_from_dry {
            stream.downmix(channels, &mut from);
        }
        if let Some(renderer) = &mut self.renderer {
            if stream.signal {
                // The renderer may have loaded halfway through a partial block.
                if stream.pending <= BLOCK {
                    stream.pending += BLOCK * TAIL_BLOCKS;
                }
                stream.tail = TAIL_BLOCKS;
            } else {
                stream.tail -= 1;
                if stream.tail == 0 {
                    renderer.reset();
                }
            }
        } else {
            stream.tail = 0;
            let mut dry = [0.; BLOCK * 2];
            stream.downmix(channels, &mut dry);
            stream.stereo = dry;
        }
        if (old_ok && previous.is_some()) || fade_from_dry {
            for (i, pair) in stream.stereo.chunks_exact_mut(2).enumerate() {
                let t = (i + 1) as f32 / BLOCK as f32;
                for side in 0..2 {
                    pair[side] = from[2 * i + side] * (1. - t) + pair[side] * t;
                }
            }
        }
        stream.dry = self.renderer.is_none() && stream.signal;
        stream.signal = false;
        stream.gains = stream.targets;
        retire(previous);
    }
}

// Destroying a renderer can free large HRTF tables and unload both DLLs.
fn retire(renderer: Option<Renderer>) {
    if let Some(renderer) = renderer {
        let _ = thread::Builder::new()
            .name("spatial-release".into())
            .spawn(move || drop(renderer));
    }
}

fn room_gains(mask: u32, layout: &str) -> [f32; 8] {
    let mut gains = [1.; 8];
    if let Some(room) = ntpods_ipc::spatial_layout::Layout::parse(layout.as_bytes()) {
        let bits = (0..room.speakers.len()).filter(|bit| mask & (1 << bit) != 0);
        for (gain, bit) in gains.iter_mut().zip(bits) {
            if let Some((_, _, db)) = room.speakers[bit] {
                *gain = 10_f32.powf(f32::from(db) / 20.);
            }
        }
    }
    gains
}

struct Stream {
    input: [f32; BLOCK * 8],
    stereo: [f32; BLOCK * 2],
    pose: Option<[f32; 4]>,
    used: usize,
    pending: usize,
    signal: bool,
    tail: usize,
    live: usize,
    dry: bool,
    gains: [f32; 8],
    targets: [f32; 8],
}

impl Stream {
    fn new() -> Self {
        Self {
            input: [0.0; BLOCK * 8],
            stereo: [0.0; BLOCK * 2],
            pose: None,
            used: 0,
            pending: 0,
            signal: false,
            tail: 0,
            live: 0,
            dry: false,
            gains: [1.; 8],
            targets: [1.; 8],
        }
    }

    fn downmix(&self, channels: usize, output: &mut [f32; BLOCK * 2]) {
        for (i, (frame, pair)) in self
            .input
            .chunks_exact(channels)
            .zip(output.chunks_exact_mut(2))
            .enumerate()
        {
            let t = (i + 1) as f32 / BLOCK as f32;
            pair.copy_from_slice(&mix_with_gains(frame, &self.gains, &self.targets, t));
        }
    }
}

fn mix_with_gains(frame: &[f32], gains: &[f32; 8], targets: &[f32; 8], t: f32) -> [f32; 2] {
    let mut samples = [0.; 8];
    for ch in 0..frame.len() {
        let gain = gains[ch] + t * (targets[ch] - gains[ch]);
        samples[ch] = frame[ch] * gain;
    }
    mix(&samples[..frame.len()])
}

fn normalize(q: [f32; 4]) -> Option<[f32; 4]> {
    let length = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    (length.is_finite() && length > 1e-6).then(|| q.map(|x| x / length))
}

fn unpack(bytes: &[u8], output: &mut [f32]) {
    for (sample, bytes) in output.iter_mut().zip(bytes.chunks_exact(4)) {
        let value = f32::from_le_bytes(bytes.try_into().unwrap());
        *sample = if value.is_finite() { value } else { 0.0 };
    }
}

fn store(pcm: &mut [u8], frame: usize, [left, right]: [f32; 2]) {
    let index = frame * STEREO_BYTES;
    pcm[index..index + 4].copy_from_slice(&left.to_le_bytes());
    pcm[index + 4..index + 8].copy_from_slice(&right.to_le_bytes());
}

// Keep the driver's RenderDownmixStereo weights without quantizing float samples.
fn mix(frame: &[f32]) -> [f32; 2] {
    if frame.len() == 2 {
        return [frame[0], frame[1]];
    }
    let sample = |index: usize| frame[index].clamp(-1.0, 1.0);
    let common = sample(2) * if frame.len() == 6 { 8.0 } else { 7.0 } + sample(3) * 3.0;
    std::array::from_fn(|side| {
        let value = if frame.len() == 6 {
            sample(side) * 11.0 + common + sample(4 + side) * 8.0
        } else {
            sample(side) * 10.0 + common + (sample(4 + side) + sample(6 + side)) * 5.0
        };
        value / 32.0
    })
}

fn downmix(pcm: &mut Vec<u8>, channels: usize) {
    let stride = channels * 4;
    let frames = pcm.len() / stride;
    let mut samples = [0.0; 8];
    for frame in 0..frames {
        unpack(&pcm[frame * stride..(frame + 1) * stride], &mut samples);
        store(pcm, frame, mix(&samples[..channels]));
    }
    pcm.truncate(frames * STEREO_BYTES);
}

#[cfg(test)]
mod tests;
