//! Steam Audio binaural rendering for the native playback daemon.
//! Each handle has one owner. A completed call can hand ownership to another thread.

pub mod layout;
mod profile;
mod renderer;

use layout::{Layout, MAX_LAYOUT_BYTES};
use renderer::{BLOCK, Renderer};
use std::{ffi::c_void, panic::catch_unwind, ptr, slice};

#[unsafe(no_mangle)]
pub extern "C" fn ntpods_spatial_version() -> u32 {
    1
}

/// Profiles 0, 3 and 20 select the Steam Audio, SADIE H3 and SADIE H20 HRTFs.
/// A null result means the format or profile could not be opened.
#[unsafe(no_mangle)]
pub extern "C" fn ntpods_spatial_create(channels: u32, mask: u32, profile: u32) -> *mut c_void {
    catch_unwind(|| Renderer::new(channels, mask, profile))
        .ok()
        .flatten()
        .map_or(ptr::null_mut(), |r| Box::into_raw(Box::new(r)).cast())
}

/// Returns 1 on success. A rejected update leaves the current layout intact.
///
/// # Safety
/// The handle must be live and exclusively owned. The byte range must be readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ntpods_spatial_layout(
    handle: *mut c_void,
    bytes: *const u8,
    len: usize,
) -> i32 {
    if handle.is_null() || bytes.is_null() || len > MAX_LAYOUT_BYTES {
        return 0;
    }
    let renderer = unsafe { &mut *handle.cast::<Renderer>() };
    let bytes = unsafe { slice::from_raw_parts(bytes, len) };
    let Some(layout) = Layout::parse_for_mask(bytes, renderer.mask) else {
        return 0;
    };
    renderer.set_layout(layout);
    1
}

/// Renders 240 interleaved frames at 48 kHz. Returns 1 on success.
///
/// # Safety
/// The handle must be live and exclusively owned. PCM must contain 240 frames in
/// ascending WAVE mask order. Stereo must point to 480 writable floats separate
/// from the input. Orientation is null for identity or points to four floats
/// (room-to-listener quaternion XYZW, +X right, +Y up, -Z forward).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ntpods_spatial_render(
    handle: *mut c_void,
    pcm: *const f32,
    stereo: *mut f32,
    orientation_xyzw: *const f32,
) -> i32 {
    if handle.is_null() || pcm.is_null() || stereo.is_null() {
        return 0;
    }
    let q = if orientation_xyzw.is_null() {
        [0., 0., 0., 1.]
    } else {
        unsafe { *orientation_xyzw.cast::<[f32; 4]>() }
    };
    let renderer = unsafe { &mut *handle.cast::<Renderer>() };
    let input = unsafe { slice::from_raw_parts(pcm, BLOCK * renderer.channels) };
    let output = unsafe { &mut *stereo.cast::<[[f32; 2]; BLOCK]>() };
    i32::from(renderer.render(input, q, output).is_some())
}

/// # Safety
/// A non-null handle must be live and exclusively owned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ntpods_spatial_reset(handle: *mut c_void) {
    if let Some(renderer) = unsafe { handle.cast::<Renderer>().as_mut() } {
        renderer.reset();
    }
}

/// # Safety
/// A non-null handle must have been returned by create and must never be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ntpods_spatial_destroy(handle: *mut c_void) {
    if !handle.is_null() {
        unsafe { drop(Box::from_raw(handle.cast::<Renderer>())) };
    }
}

#[cfg(test)]
mod tests;
