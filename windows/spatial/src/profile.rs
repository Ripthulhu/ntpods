use audionimbus::HrtfSettings;

#[cfg(not(windows))]
pub fn settings(profile: u32) -> Option<HrtfSettings> {
    (profile == 0).then(HrtfSettings::default)
}

#[cfg(windows)]
pub fn settings(profile: u32) -> Option<HrtfSettings> {
    use audionimbus::Sofa;
    use std::{env, fs::File, io::Read, path::PathBuf};
    let (name, size, digest) = match profile {
        0 => return Some(HrtfSettings::default()),
        3 => (
            "H3.sofa",
            11_654_654,
            "55a4c119a89f1eb35799d0f23a1ef2cf4676042beff9386d84c74a767806d24e",
        ),
        20 => (
            "H20.sofa",
            8_753_949,
            "0377272defbf45f1f098c2fc0256fc4a9aa022545033ac9c80ea661403f61181",
        ),
        _ => return None,
    };
    #[cfg(test)]
    let bundled = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/ear-profiles")
        .join(name);
    #[cfg(not(test))]
    let bundled = module_directory()?.join(name);
    let path = if bundled.is_file() {
        bundled
    } else {
        PathBuf::from(env::var_os("LOCALAPPDATA")?)
            .join("AirPods Spatial Audio")
            .join("hrtf")
            .join(name)
    };
    let mut data = Vec::with_capacity(size + 1);
    File::open(path)
        .ok()?
        .take((size + 1) as u64)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() != size
        || !data.starts_with(b"\x89HDF\r\n\x1a\n")
        || !matches_digest(&data, digest)
    {
        return None;
    }
    Some(HrtfSettings {
        sofa_information: Some(Sofa::Buffer(data)),
        ..Default::default()
    })
}

// Daemon and test hosts may load the renderer from different directories.
// The prepared data ships alongside the DLL.
#[cfg(all(windows, not(test)))]
fn module_directory() -> Option<std::path::PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut module = std::ptr::null_mut();
    let flags =
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let address = crate::ntpods_spatial_create as *const ();
    // The calling loader owns the module for the duration of this call.
    if unsafe { GetModuleHandleExW(flags, address.cast(), &mut module) } == 0 {
        return None;
    }
    let mut path = vec![0_u16; 32768];
    let len = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    if len == 0 || len >= path.len() {
        return None;
    }
    let mut path = PathBuf::from(OsString::from_wide(&path[..len]));
    path.pop().then_some(path)
}

// Verify the exact prepared files before passing user-writable SOFA data to Steam Audio.
#[cfg(windows)]
fn matches_digest(data: &[u8], expected: &str) -> bool {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut hash = [0_u8; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            data.as_ptr(),
            data.len() as u32,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    status == 0
        && expected.len() == 2 * hash.len()
        && hash
            .iter()
            .zip(expected.as_bytes().chunks_exact(2))
            .all(|(&byte, pair)| {
                const HEX: &[u8] = b"0123456789abcdef";
                pair == [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]
            })
}
