use super::{invalid, BLOCK};
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

struct Library(HMODULE);

impl Library {
    fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(invalid("Spatial library path must be absolute"));
        }
        let wide: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(module))
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

type Version = unsafe extern "C" fn() -> u32;
type Create = unsafe extern "C" fn(u32, u32, u32) -> *mut c_void;
type Layout = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32;
type Render = unsafe extern "C" fn(*mut c_void, *const f32, *mut f32, *const f32) -> i32;
type Reset = unsafe extern "C" fn(*mut c_void);
type Destroy = unsafe extern "C" fn(*mut c_void);

pub(super) struct Renderer {
    handle: NonNull<c_void>,
    layout: Layout,
    render: Render,
    reset: Reset,
    destroy: Destroy,
    pub(super) profile: u32,
    // Drop the DSP before unloading its code, then release its dependency.
    _library: Library,
    _phonon: Library,
}

// The DLL permits ownership transfer. All handle operations require exclusive access.
unsafe impl Send for Renderer {}

impl Renderer {
    pub(super) fn load(mask: u32, mut profile: u32) -> io::Result<Self> {
        if !matches!(profile, 0 | 3 | 20) {
            return Err(invalid("Unsupported spatial HRTF profile"));
        }
        let root = std::env::current_exe()?.with_file_name("spatial");
        #[cfg(test)]
        let root =
            std::env::var_os("NTPODS_SPATIAL_TEST_DIR").map_or(root, std::path::PathBuf::from);
        let phonon = Library::open(&root.join("phonon.dll"))?;
        let library = Library::open(&root.join("ntpods_spatial.dll"))?;
        macro_rules! function {
            ($name:literal, $signature:ty) => {{
                let name = concat!("ntpods_spatial_", $name, "\0");
                let address = unsafe { GetProcAddress(library.0, name.as_ptr()) }
                    .ok_or_else(io::Error::last_os_error)?;
                // Version 1 exports these exact C signatures.
                unsafe {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $signature>(address)
                }
            }};
        }
        let version = function!("version", Version);
        if unsafe { version() } != 1 {
            return Err(invalid("Incompatible spatial audio library"));
        }
        let create = function!("create", Create);
        let layout = function!("layout", Layout);
        let render = function!("render", Render);
        let reset = function!("reset", Reset);
        let destroy = function!("destroy", Destroy);
        let open = |profile| NonNull::new(unsafe { create(mask.count_ones(), mask, profile) });
        let handle = open(profile)
            .or_else(|| {
                if profile == 0 {
                    return None;
                }
                profile = 0;
                open(profile)
            })
            .ok_or_else(|| io::Error::other("Could not initialize spatial audio"))?;
        Ok(Self {
            handle,
            layout,
            render,
            reset,
            destroy,
            profile,
            _library: library,
            _phonon: phonon,
        })
    }

    pub(super) fn layout(&mut self, layout: &str) -> bool {
        unsafe { (self.layout)(self.handle.as_ptr(), layout.as_ptr(), layout.len()) == 1 }
    }

    pub(super) fn render(
        &mut self,
        input: &[f32; BLOCK * 8],
        stereo: &mut [f32; BLOCK * 2],
        orientation: Option<[f32; 4]>,
    ) -> bool {
        let pose = orientation.as_ref().map_or(ptr::null(), |q| q.as_ptr());
        unsafe {
            (self.render)(
                self.handle.as_ptr(),
                input.as_ptr(),
                stereo.as_mut_ptr(),
                pose,
            ) == 1
        }
    }

    pub(super) fn reset(&mut self) {
        unsafe { (self.reset)(self.handle.as_ptr()) }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.handle.as_ptr()) }
    }
}
