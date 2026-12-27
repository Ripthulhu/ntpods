use super::*;
use std::f32::consts::TAU;

const IDENTITY: [f32; 4] = [0., 0., 0., 1.];
type Stereo = [[f32; 2]; BLOCK];

fn rotation(axis: usize, degrees: f32) -> [f32; 4] {
    let (s, c) = (degrees.to_radians() / 2.).sin_cos();
    let mut q = [0., 0., 0., c];
    q[axis] = s;
    q
}

fn impulse(renderer: &mut Renderer, channel: usize, q: [f32; 4]) -> Stereo {
    let mut pcm = [0.; BLOCK * 8];
    pcm[channel] = 0.1;
    let mut output = [[0.; 2]; BLOCK];
    renderer.reset();
    renderer
        .render(&pcm[..BLOCK * renderer.channels], q, &mut output)
        .unwrap();
    output
}

fn balance(output: &Stereo) -> f32 {
    let [l, r] = output
        .iter()
        .fold([0., 0.], |[l, r], x| [l + x[0] * x[0], r + x[1] * x[1]]);
    assert!(l > 0. && r > 0.);
    10. * (l / r).log10()
}

fn relative_error(actual: &Stereo, reference: &Stereo) -> f32 {
    let energy: f32 = reference.iter().flatten().map(|x| x * x).sum();
    let error: f32 = actual
        .iter()
        .flatten()
        .zip(reference.iter().flatten())
        .map(|(x, y)| (x - y).powi(2))
        .sum();
    (error / energy).sqrt()
}

#[test]
fn all_wave_masks_place_each_source_in_the_expected_ear() {
    for (channels, mask) in [(2, 3), (6, 0x3f), (6, 0x60f), (8, 0x63f)] {
        let mut renderer = Renderer::new(channels, mask, 0).unwrap();
        for ch in 0..renderer.channels {
            let db = balance(&impulse(&mut renderer, ch, IDENTITY));
            match ch {
                0 | 4 | 6 => assert!(db > 2., "{mask:x} channel {ch}, {db} dB"),
                1 | 5 | 7 => assert!(db < -2., "{mask:x} channel {ch}, {db} dB"),
                2 => {
                    for yaw in [-45., 45.] {
                        let db = balance(&impulse(&mut renderer, ch, rotation(1, yaw)));
                        assert!(db * yaw.signum() > 2., "yaw {yaw}, {db} dB");
                    }
                }
                3 => assert!(db.abs() < 0.001),
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn pitch_roll_and_width_match_the_corresponding_speaker_positions() {
    let mut renderer = Renderer::new(8, 0x63f, 0).unwrap();
    for (ch, q, layout) in [
        (2, rotation(0, -25.), "ROOM 100 2,0,-25"),
        (7, rotation(2, 25.), "ROOM 100 10,90,25"),
        (6, rotation(2, 25.), "ROOM 100 9,-90,-25"),
    ] {
        renderer.set_layout(Layout::default());
        let tracked = impulse(&mut renderer, ch, q);
        renderer.set_layout(Layout::parse(layout.as_bytes()).unwrap());
        let fixed = impulse(&mut renderer, ch, IDENTITY);
        assert!(relative_error(&tracked, &fixed) < 0.002, "{layout}");
    }
    for (width, front) in [(300, 60), (400, 75), (500, 90)] {
        renderer.set_layout(Layout::parse(format!("ROOM {width} 0,-30,15,-6").as_bytes()).unwrap());
        let wide = impulse(&mut renderer, 0, IDENTITY);
        renderer
            .set_layout(Layout::parse(format!("ROOM 100 0,-{front},15,-6").as_bytes()).unwrap());
        let fixed = impulse(&mut renderer, 0, IDENTITY);
        assert!(relative_error(&wide, &fixed) < 0.002, "{width}");
    }
}

#[test]
fn centered_bass_and_live_channel_trim_ramp_over_one_block() {
    let mut renderer = Renderer::new(6, 0x60f, 0).unwrap();
    let mut pcm = [0.; BLOCK * 6];
    for frame in pcm.chunks_exact_mut(6) {
        frame[3] = 1.;
    }
    let mut stereo = [[0.; 2]; BLOCK];
    renderer
        .render(&pcm, rotation(1, 90.), &mut stereo)
        .unwrap();
    assert!(stereo.iter().all(|&pair| pair == [0.25; 2]));
    renderer.set_layout(Layout::parse(b"ROOM 500 3,0,0,-12").unwrap());
    renderer
        .render(&pcm, rotation(2, -15.), &mut stereo)
        .unwrap();
    assert!(stereo.iter().all(|pair| pair[0] == pair[1]));
    assert!(stereo.windows(2).all(|pair| pair[0][0] > pair[1][0]));
    assert!((stereo[BLOCK - 1][0] - 0.25 * 10_f32.powf(-12. / 20.)).abs() < 1e-5);
}

#[test]
fn full_scale_correlated_bed_preserves_headroom_and_recovers_for_quiet_audio() {
    let mut renderer = Renderer::new(8, 0x63f, 0).unwrap();
    let reference = impulse(&mut renderer, 0, IDENTITY);
    let mut stereo = [[0.; 2]; BLOCK];
    let mut pcm = [0.; BLOCK * 8];
    let mut peak = 0_f32;
    for block in 0..256 {
        for (i, frame) in pcm.chunks_exact_mut(8).enumerate() {
            frame.fill((TAU * 440. * (block * BLOCK + i) as f32 / 48000.).sin());
        }
        renderer
            .render(&pcm, rotation(1, block as f32), &mut stereo)
            .unwrap();
        for &sample in stereo.iter().flatten() {
            assert!(sample.is_finite() && sample.abs() <= 0.98001);
            peak = peak.max(sample.abs());
        }
    }
    assert!(peak > 0.97);
    pcm.fill(0.);
    for _ in 0..24 {
        renderer.render(&pcm, IDENTITY, &mut stereo).unwrap();
    }
    pcm[0] = 1e-5;
    renderer.render(&pcm, IDENTITY, &mut stereo).unwrap();
    for sample in stereo.iter_mut().flatten() {
        *sample *= 1e4;
    }
    assert!(relative_error(&stereo, &reference) < 0.002);
}

#[test]
fn finite_overflow_cannot_poison_subsequent_audio() {
    let mut renderer = Renderer::new(2, 3, 0).unwrap();
    let reference = impulse(&mut renderer, 1, IDENTITY);
    renderer.reset();
    let mut pcm = [f32::MAX; BLOCK * 2];
    let mut stereo = [[0.; 2]; BLOCK];
    renderer.render(&pcm, IDENTITY, &mut stereo).unwrap();
    assert_eq!(stereo, [[0.; 2]; BLOCK]);
    pcm.fill(0.);
    pcm[1] = 0.1;
    renderer.render(&pcm, IDENTITY, &mut stereo).unwrap();
    assert_eq!(stereo, reference);
}

#[test]
fn abi_rejects_bad_formats_and_updates_without_replacing_the_current_room() {
    assert_eq!(ntpods_spatial_version(), 1);
    for (channels, mask, profile) in [(6, 3, 0), (8, 0xff, 0), (1, 4, 0), (2, 3, 21)] {
        assert!(ntpods_spatial_create(channels, mask, profile).is_null());
    }
    let handle = ntpods_spatial_create(2, 3, 0);
    assert!(!handle.is_null());
    let mut pcm = [0.; BLOCK * 2];
    let mut stereo = [[0.; 2]; BLOCK];
    let output = stereo.as_mut_ptr().cast::<f32>();
    let room = b"ROOM 100 0,90,0,-3";
    let bad = b"ROOM 100 0,-90,0 1,45,91";
    let surround = b"ROOM 100 0,-90,0 9,-110,0";
    unsafe {
        assert_eq!(ntpods_spatial_layout(handle, room.as_ptr(), room.len()), 1);
        assert_eq!(ntpods_spatial_layout(handle, bad.as_ptr(), bad.len()), 0);
        assert_eq!(
            ntpods_spatial_layout(handle, surround.as_ptr(), surround.len()),
            0
        );
        assert_eq!(ntpods_spatial_layout(handle, ptr::null(), 0), 0);
        pcm[0] = f32::NAN;
        assert_eq!(
            ntpods_spatial_render(handle, pcm.as_ptr(), output, ptr::null()),
            0
        );
        pcm[0] = 0.1;
        for q in [[0.; 4], [f32::INFINITY; 4]] {
            assert_eq!(
                ntpods_spatial_render(handle, pcm.as_ptr(), output, q.as_ptr()),
                0
            );
        }
        assert_eq!(
            ntpods_spatial_render(handle, pcm.as_ptr(), output, ptr::null()),
            1
        );
        assert!(balance(&stereo) < -2.);
        pcm.fill(0.);
        pcm[2 * (BLOCK - 1)] = 0.1;
        assert_eq!(
            ntpods_spatial_render(handle, pcm.as_ptr(), output, ptr::null()),
            1
        );
        pcm.fill(0.);
        assert_eq!(
            ntpods_spatial_render(handle, pcm.as_ptr(), output, ptr::null()),
            1
        );
        assert!(stereo.iter().flatten().any(|v| v.abs() > 1e-6));
        pcm[2 * (BLOCK - 1)] = 0.1;
        assert_eq!(
            ntpods_spatial_render(handle, pcm.as_ptr(), output, ptr::null()),
            1
        );
        ntpods_spatial_reset(handle);
        pcm.fill(0.);
        assert_eq!(
            ntpods_spatial_render(handle, pcm.as_ptr(), output, ptr::null()),
            1
        );
        assert!(stereo.iter().flatten().all(|v| v.abs() < 1e-8));
        ntpods_spatial_destroy(handle);
        ntpods_spatial_destroy(ptr::null_mut());
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires the prepared SADIE II SOFA files"]
fn measured_profiles_use_distinct_filters_and_the_same_direct_bass() {
    let mut previous = None;
    for profile in [0, 3, 20] {
        let mut renderer = Renderer::new(8, 0x63f, profile).unwrap();
        let response = impulse(&mut renderer, 7, IDENTITY);
        assert!(balance(&response) < -2.);
        if let Some(reference) = previous {
            assert!(relative_error(&response, &reference) > 0.01);
        }
        previous = Some(response);
        let bass = impulse(&mut renderer, 3, rotation(1, 90.));
        assert_eq!(bass[0], [0.025; 2]);
    }
}
