use super::*;
use std::time::{Duration, Instant};

const MASKS: [u32; 4] = [STEREO, 0x3f, 0x60f, 0x63f];

fn bytes(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn fallback(mask: u32) -> Spatial {
    Spatial {
        enabled: true,
        mask,
        requested: Some((mask, 0)),
        stream: Some(Box::new(Stream::new())),
        error: Some("Renderer unavailable".into()),
        ..Spatial::default()
    }
}

#[test]
fn fallback_applies_lfe_and_sparse_side_trims_during_a_delayed_load() {
    let mut spatial = Spatial::default();
    spatial.set_source(0x60f);
    let (release, wait) = std::sync::mpsc::channel();
    spatial.requested = Some((0x60f, 20));
    spatial.loading = Some(thread::spawn(move || {
        wait.recv().unwrap();
        Err(io::Error::other("no HRTF"))
    }));
    spatial.configure(true, 20, "ROOM 100 3,0,0,-24 10,90,0,-6");
    let pcm = bytes(&[0., 0., 0., 1., 0., 0.5]).repeat(BLOCK * 2);
    let out = spatial.process(pcm, 6, 0x60f, None).unwrap();
    let lfe = 10_f32.powf(-24. / 20.) * 3. / 32.;
    let side = 10_f32.powf(-6. / 20.) * 0.5 * 8. / 32.;
    assert_eq!(
        &out[BLOCK * STEREO_BYTES..],
        bytes(&[lfe, lfe + side]).repeat(BLOCK)
    );
    release.send(()).unwrap();
    finish_loading(&mut spatial);
    assert!(spatial.error().is_some());
    assert_eq!(
        spatial.drain(BLOCK * STEREO_BYTES).unwrap(),
        &out[BLOCK * STEREO_BYTES..]
    );
    let input = bytes(&[0., 0., 0., 1., 0., 0.]);
    spatial.process(input, 6, 0x60f, None).unwrap();
    spatial.configure(false, 0, "");
    let tail = spatial.drain(BLOCK * STEREO_BYTES).unwrap();
    assert_eq!(&tail[tail.len() - STEREO_BYTES..], bytes(&[lfe, lfe]));
}

#[test]
fn live_enable_covers_the_first_block_across_fragmented_reads() {
    let mut spatial = Spatial::default();
    let sample = bytes(&[0.25, -0.5]);
    spatial
        .process(sample.repeat(480), 2, STEREO, None)
        .unwrap();
    spatial.configure(false, 0, "");
    spatial.configure(true, u32::MAX, "");
    for frames in [1, 239, 11, 480, 1024] {
        let pcm = sample.repeat(frames);
        assert_eq!(spatial.process(pcm.clone(), 2, STEREO, None).unwrap(), pcm);
    }
    assert_eq!(
        spatial.drain(BLOCK * STEREO_BYTES).unwrap(),
        sample.repeat(BLOCK)
    );
    assert!(!spatial.has_pending());
}

fn finish_loading(spatial: &mut Spatial) {
    let start = Instant::now();
    while spatial.loading.is_some() {
        assert!(start.elapsed() < Duration::from_secs(30));
        thread::sleep(Duration::from_millis(2));
        spatial.poll(false);
    }
}

#[test]
fn disabled_preserves_stereo_in_place_and_validates_frames() {
    let mut spatial = Spatial::default();
    let pcm = bytes(&[1e-10, -0.0, f32::MIN_POSITIVE, 1.01]);
    let reference = pcm.clone();
    let address = pcm.as_ptr();
    let out = spatial.process(pcm, 2, STEREO, None).unwrap();
    assert_eq!(out.as_ptr(), address);
    assert_eq!(out, reference);
    assert!(!spatial.has_pending());
    assert!(spatial.loading.is_none());
    for (channels, mask, length) in [(0, 0, 4), (2, 3, 7), (6, 3, 24), (8, 0xff, 32)] {
        assert_eq!(
            spatial
                .process(vec![0; length], channels, mask, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    assert!(spatial.drain(7).is_err());
}

#[test]
fn fallback_routes_each_speaker_and_keeps_coherent_full_scale_below_unity() {
    for mask in [0x3fu32, 0x60f, 0x63f] {
        let channels = mask.count_ones() as usize;
        let (front, center, surround) = if channels == 6 {
            (11., 8., 8.)
        } else {
            (10., 7., 5.)
        };
        let weights: [[f32; 2]; 8] = [
            [front, 0.],
            [0., front],
            [center; 2],
            [3.; 2],
            [surround, 0.],
            [0., surround],
            [surround, 0.],
            [0., surround],
        ];
        let mut pcm = vec![0.0; channels * channels];
        for speaker in 0..channels {
            pcm[speaker * channels + speaker] = 1.0;
        }
        pcm.extend(vec![1.0; channels]);
        pcm.extend(vec![f32::NAN; channels]);
        let input = bytes(&pcm);
        let address = input.as_ptr();
        let out = Spatial::default()
            .process(input, channels as u32, mask, None)
            .unwrap();
        assert_eq!(out.as_ptr(), address);
        let mut expected = weights[..channels]
            .iter()
            .flatten()
            .map(|x| x / 32.0)
            .collect::<Vec<f32>>();
        expected.extend([30.0 / 32.0, 30.0 / 32.0, 0.0, 0.0]);
        assert_eq!(out, bytes(&expected));
    }
}

#[test]
fn fragmented_eld_and_aac_reads_keep_exactly_one_block_of_delay() {
    for mask in MASKS {
        let channels = mask.count_ones() as usize;
        let mut spatial = fallback(mask);
        let mut actual = Vec::new();
        let mut expected = vec![0; BLOCK * STEREO_BYTES];
        for frames in [1, 239, 11, 480, 1024, 97, 3] {
            let samples = (1..=frames * channels)
                .map(|i| i as f32 * 0.00001)
                .collect::<Vec<_>>();
            let input = bytes(&samples);
            let mut reference = input.clone();
            if channels != 2 {
                downmix(&mut reference, channels);
            }
            expected.extend(reference);
            let address = input.as_ptr();
            let out = spatial.process(input, channels as u32, mask, None).unwrap();
            assert_eq!(out.len(), frames * STEREO_BYTES);
            assert_eq!(out.as_ptr(), address);
            actual.extend(out);
            assert!(spatial
                .process(Vec::new(), 2, STEREO, None)
                .unwrap()
                .is_empty());
        }
        assert!(spatial.has_pending());
        for frames in [1, 17, 222] {
            let part = spatial.drain(frames * STEREO_BYTES).unwrap();
            assert_eq!(part.len(), frames * STEREO_BYTES);
            actual.extend(part);
        }
        assert_eq!(actual, expected);
        assert!(!spatial.has_pending());
        assert!(spatial.drain(480 * STEREO_BYTES).unwrap().is_empty());
    }
}

#[test]
fn reset_drops_both_partial_input_and_previously_rendered_audio() {
    let mut spatial = fallback(STEREO);
    let signal = bytes(&vec![0.25; (BLOCK + 17) * 2]);
    spatial.process(signal, 2, STEREO, None).unwrap();
    assert!(spatial.has_pending());
    spatial.reset();
    let silent = vec![0; 480 * STEREO_BYTES];
    assert_eq!(
        spatial.process(silent.clone(), 2, STEREO, None).unwrap(),
        silent
    );
    assert!(!spatial.has_pending());
    assert_eq!(normalize([0.0; 4]), None);
    assert_eq!(normalize([f32::NAN; 4]), None);
    assert_eq!(normalize([0., 0., 0., 2.]), Some([0., 0., 0., 1.]));
}

#[test]
fn load_failure_is_reported_once_and_disabled_playback_stays_dry() {
    let mut spatial = Spatial::default();
    spatial.configure(true, u32::MAX, "ROOM 100");
    finish_loading(&mut spatial);
    assert!(!spatial.active());
    assert!(spatial.error().is_some());
    spatial.configure(true, u32::MAX, "ROOM 100");
    assert!(spatial.loading.is_none());
    spatial.configure(false, 0, "");
    assert!(spatial.error().is_none());
    let signal = bytes(&[0.5, -0.25]);
    assert_eq!(
        spatial.process(signal.clone(), 2, STEREO, None).unwrap(),
        signal
    );
}

#[test]
#[ignore = "requires packaged DLLs in NTPODS_SPATIAL_TEST_DIR"]
fn packaged_spatial_renderer() {
    let root = std::env::var_os("NTPODS_SPATIAL_TEST_DIR").unwrap();
    assert!(std::path::Path::new(&root).is_absolute());
    let tracker = crate::head_tracking::Tracker::for_calibration_test(100);
    let pose_at = |now| tracker.orientation(now).map(|(_, q)| q);
    for mask in MASKS {
        let channels = mask.count_ones();
        let mut spatial = Spatial {
            mask,
            ..Spatial::default()
        };
        spatial.configure(true, 0, "ROOM 100 0,0,0");
        finish_loading(&mut spatial);
        assert!(spatial.active(), "{mask:x}: {:?}", spatial.error());
        let mut responses = Vec::new();
        for pose in [None, pose_at(100), pose_at(350)] {
            spatial.reset();
            let mut pcm = vec![0.; BLOCK * channels as usize];
            pcm[(BLOCK - 1) * channels as usize] = 0.5;
            let delayed = spatial.process(bytes(&pcm), channels, mask, pose).unwrap();
            assert_eq!(delayed, vec![0; BLOCK * STEREO_BYTES]);
            let tail = spatial.drain(1024 * STEREO_BYTES).unwrap();
            assert_eq!(tail.len(), (1 + TAIL_BLOCKS) * BLOCK * STEREO_BYTES);
            assert!(!spatial.has_pending());
            assert!(spatial.active(), "{:?}", spatial.error());
            let mut values = tail
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()));
            assert!(values.clone().all(|v| v.is_finite() && v.abs() <= 1.0));
            assert!(values.any(|v| v.abs() > 0.00001));
            responses.push(tail);
        }
        // A right turn shifts a centered source left relative to this HRTF's
        // own balance. Expired motion must match fixed playback exactly.
        let balance = |pcm: &[u8]| {
            let mut energy = [0.; 2];
            for frame in pcm.chunks_exact(STEREO_BYTES) {
                let mut pair = [0.; 2];
                unpack(frame, &mut pair);
                for ear in 0..2 {
                    energy[ear] += pair[ear] * pair[ear];
                }
            }
            energy[0] / energy[1]
        };
        assert!(balance(&responses[1]) > balance(&responses[0]));
        assert_eq!(responses[2], responses[0]);
        spatial.configure(true, 0, "INVALID");
        assert!(!spatial.active());
        assert!(spatial.error().is_some());
        spatial.reset();
        let pcm = vec![0.5; channels as usize];
        spatial.process(bytes(&pcm), channels, mask, None).unwrap();
        let tail = spatial.drain(BLOCK * STEREO_BYTES).unwrap();
        assert_eq!(&tail[tail.len() - STEREO_BYTES..], bytes(&mix(&pcm)));
    }

    let mut spatial = Spatial::default();
    for profile in [3, 20] {
        spatial.configure(true, profile, "ROOM 100");
        finish_loading(&mut spatial);
        assert!(spatial.active(), "{:?}", spatial.error());
        let actual = spatial.renderer.as_ref().unwrap().profile;
        if std::path::Path::new(&root)
            .join(format!("H{profile}.sofa"))
            .is_file()
        {
            assert_eq!(actual, profile, "{:?}", spatial.error());
        } else if actual == 0 {
            assert!(spatial.error().is_some());
        }
    }

    let mut spatial = Spatial::default();
    spatial.set_source(0x60f);
    let layout = "ROOM 100 3,0,0,-24";
    let lfe = bytes(&[0., 0., 0., 1., 0., 0.]).repeat(BLOCK);
    let expected = 0.25 * 10_f32.powf(-24. / 20.);
    spatial.configure(true, 3, layout);
    finish_loading(&mut spatial);
    assert!(spatial.active());
    spatial.process(lfe.clone(), 6, 0x60f, None).unwrap();
    for profile in [20, 3, u32::MAX] {
        spatial.configure(true, profile, layout);
        assert!(
            spatial.active(),
            "dropped the current HRTF before polling the loader"
        );
        finish_loading(&mut spatial);
        assert!(spatial.active(), "{:?}", spatial.error());
        let out = spatial.process(lfe.repeat(3), 6, 0x60f, None).unwrap();
        for sample in out.chunks_exact(4) {
            let value = f32::from_le_bytes(sample.try_into().unwrap());
            assert!(
                (value - expected).abs() < 1e-6,
                "LFE gain changed to {value}"
            );
        }
    }
    assert!(spatial.error().is_some());
    spatial.set_source(STEREO);
    assert!(!spatial.active());
}
