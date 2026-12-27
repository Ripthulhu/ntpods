//! Writer for the NTPodsMic virtual microphone: pushes decoded PCM into the
//! driver's ring buffer over the control device `\\.\NTPodsMic`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
// CTL_CODE(FILE_DEVICE_UNKNOWN, 0x801, METHOD_BUFFERED, FILE_READ_DATA)
const IOCTL_NTPODS_MIC_STATUS: u32 = 0x0022_6004;
const IOCTL_NTPODS_MIC_FLUSH: u32 = 0x0022_A008;
const IOCTL_NTPODS_MIC_WRITE_PCM_FOR_CAPTURE: u32 = 0x0022_A00C;
const MAX_PCM_SAMPLES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverError {
    Unavailable,
    UpgradeRequired,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PcmWrite {
    Submitted,
    NoRecorder,
    Stale,
}

#[derive(Debug, PartialEq, Eq)]
struct CaptureStatus {
    streams: u32,
    generation: u32,
}

impl CaptureStatus {
    fn parse([_reads, streams, generation]: [u32; 3], bytes: u32) -> Result<Self, DriverError> {
        match bytes {
            // A recorder can stop and another start between polls with no change in count.
            4 | 8 => Err(DriverError::UpgradeRequired),
            12 if streams == 0 || generation != 0 => Ok(Self {
                streams,
                generation,
            }),
            _ => Err(DriverError::Unavailable),
        }
    }
}

#[repr(C)]
struct CapturePcm {
    generation: u32,
    samples: [i16; MAX_PCM_SAMPLES],
}

/// Identify ACX or legacy PortCls by its service; both use `\\.\NTPodsMic`.
pub fn driver_kind() -> &'static str {
    use crate::driver::service_running as running;
    match (running("NTPodsMicPC"), running("NTPodsMicACX")) {
        (true, false) => "PortCls (NTPodsMicPC)",
        (false, true) => "ACX (NTPodsMicACX)",
        (true, true) => "both PortCls and ACX are running",
        (false, false) => "none running",
    }
}

struct MicPipe {
    handle: HANDLE,
    generation: u32,
}

// The daemon shares this handle between receive writes and status reads;
// the driver's independent DeviceIoControl paths permit concurrent use.
unsafe impl Send for MicPipe {}
unsafe impl Sync for MicPipe {}

impl MicPipe {
    fn open() -> Result<MicPipe, DriverError> {
        let path: Vec<u16> = r"\\.\NTPodsMic"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            Err(DriverError::Unavailable)
        } else {
            let mut pipe = MicPipe {
                handle,
                generation: 0,
            };
            pipe.generation = pipe.status()?.generation;
            pipe.flush().then_some(pipe).ok_or(DriverError::Unavailable)
        }
    }

    fn status(&self) -> Result<CaptureStatus, DriverError> {
        let mut out = [0u32; 3];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_NTPODS_MIC_STATUS,
                ptr::null(),
                0,
                out.as_mut_ptr() as *mut c_void,
                std::mem::size_of_val(&out) as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok != 0 {
            CaptureStatus::parse(out, returned)
        } else {
            Err(DriverError::Unavailable)
        }
    }

    /// Drop all queued PCM without removing the Windows capture endpoint.
    fn flush(&self) -> bool {
        let mut returned = 0;
        unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_NTPODS_MIC_FLUSH,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            ) != 0
        }
    }

    /// Push mono 16-bit PCM samples into the mic ring. Returns false if the write
    /// failed (handle dead) so the caller can reopen.
    fn write(&self, samples: &[i16]) -> bool {
        samples.chunks(MAX_PCM_SAMPLES).all(|chunk| {
            // The driver compares this tag under the ring lock, even between polls.
            let mut packet = CapturePcm {
                generation: self.generation,
                samples: [0; MAX_PCM_SAMPLES],
            };
            packet.samples[..chunk.len()].copy_from_slice(chunk);
            let bytes = std::mem::size_of::<u32>() + std::mem::size_of_val(chunk);
            let mut returned = 0;
            unsafe {
                DeviceIoControl(
                    self.handle,
                    IOCTL_NTPODS_MIC_WRITE_PCM_FOR_CAPTURE,
                    std::ptr::from_ref(&packet).cast(),
                    bytes as u32,
                    ptr::null_mut(),
                    0,
                    &mut returned,
                    ptr::null_mut(),
                ) != 0
            }
        })
    }
}

/// Serializes mic access and reopens the handle after enumeration delays or driver removal.
pub struct MicPipeCell {
    #[cfg(test)]
    device_free: bool,
    inner: Mutex<Option<MicPipe>>,
    enabled: AtomicBool,
    feature_enabled: AtomicBool,
    capture_active: AtomicBool,
    capture_revision: AtomicU64,
    permission_revision: AtomicU64,
}

impl MicPipeCell {
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            device_free: true,
            inner: Mutex::new(None),
            enabled: AtomicBool::new(false),
            feature_enabled: AtomicBool::new(false),
            capture_active: AtomicBool::new(false),
            capture_revision: AtomicU64::new(0),
            permission_revision: AtomicU64::new(0),
        }
    }

    /// Attempt the first open; later access retries if the device is unavailable.
    pub fn new() -> MicPipeCell {
        MicPipeCell {
            #[cfg(test)]
            device_free: false,
            inner: Mutex::new(MicPipe::open().ok()),
            enabled: AtomicBool::new(false),
            feature_enabled: AtomicBool::new(true),
            capture_active: AtomicBool::new(false),
            capture_revision: AtomicU64::new(0),
            permission_revision: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<MicPipe>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn ensure_open<'a>(
        &self,
        slot: &'a mut Option<MicPipe>,
    ) -> Result<&'a mut MicPipe, DriverError> {
        if let Some(pipe) = slot {
            return Ok(pipe);
        }
        #[cfg(test)]
        if self.device_free {
            return Err(DriverError::Unavailable);
        }
        let pipe = MicPipe::open()?;
        // A replacement driver may reuse the previous driver's generation.
        self.capture_revision.fetch_add(1, Ordering::Release);
        Ok(slot.insert(pipe))
    }

    pub fn availability(&self) -> Result<(), DriverError> {
        self.ensure_open(&mut self.lock()).map(|_| ())
    }

    /// Whether a pipe is currently open (reopening if it was closed).
    pub fn is_open(&self) -> bool {
        self.availability().is_ok()
    }

    pub fn set_feature_enabled(&self, enabled: bool) {
        let mut g = self.lock();
        if self.feature_enabled.swap(enabled, Ordering::AcqRel) && !enabled {
            self.permission_revision.fetch_add(1, Ordering::AcqRel);
        }
        if !enabled {
            self.enabled.store(false, Ordering::Release);
            if g.as_ref().is_some_and(|p| !p.flush()) {
                *g = None;
            }
        }
    }

    pub fn set_capture_active(&self, active: bool) {
        let mut g = self.lock();
        if self.capture_active.swap(active, Ordering::AcqRel) != active {
            // Each client session starts empty. Uplink lifetime is a separate policy.
            self.capture_revision.fetch_add(1, Ordering::Release);
            if g.as_ref().is_some_and(|p| !p.flush()) {
                self.endpoint_lost();
                *g = None;
            }
        }
    }

    // Called with the pipe locked. Reopening a device must not implicitly grant
    // an old uplink permission to write into its replacement.
    fn endpoint_lost(&self) {
        if self.enabled.swap(false, Ordering::AcqRel) {
            self.permission_revision.fetch_add(1, Ordering::Release);
        }
    }

    pub fn capture_revision(&self) -> u64 {
        self.capture_revision.load(Ordering::Acquire)
    }

    fn update_generation(&self, current: &mut u32, next: u32) {
        if *current != next {
            *current = next;
            self.capture_revision.fetch_add(1, Ordering::Release);
        }
    }

    pub fn revoke_stream(&self) {
        let mut g = self.lock();
        self.permission_revision.fetch_add(1, Ordering::AcqRel);
        self.enabled.store(false, Ordering::Release);
        if g.as_ref().is_some_and(|p| !p.flush()) {
            *g = None;
        }
    }

    // checked_status already revoked any active grant. A START may have
    // reopened the device before the poll acquired the preference lock.
    pub fn revoke_after_failed_poll(&self) {
        if self.enabled.load(Ordering::Acquire) {
            self.revoke_stream();
        }
    }

    pub fn permission_revision(&self) -> u64 {
        self.permission_revision.load(Ordering::Acquire)
    }

    /// Clear interrupted audio without granting or changing capture permission.
    pub fn flush(&self) -> Result<(), ()> {
        let mut g = self.lock();
        if g.as_ref().is_some_and(|p| p.flush()) {
            Ok(())
        } else {
            self.enabled.store(false, Ordering::Release);
            *g = None;
            Err(())
        }
    }

    /// Serialize permission changes with writes, so a late decoder cannot refill
    /// the ring after mute/disable has flushed it.
    pub fn set_enabled(&self, enabled: bool) -> Result<bool, ()> {
        let mut g = self.lock();
        self.enabled.store(false, Ordering::Release);
        let ok = self.ensure_open(&mut g).is_ok_and(|p| p.flush());
        if !ok {
            *g = None;
        }
        let permitted = self.feature_enabled.load(Ordering::Acquire);
        self.enabled
            .store(enabled && ok && permitted, Ordering::Release);
        if ok {
            Ok(!enabled || permitted)
        } else {
            Err(())
        }
    }

    /// Push only while permitted; a failed endpoint silences this capture until
    /// the lifecycle explicitly starts it again.
    pub fn write(&self, revision: u64, samples: &[i16]) -> Result<PcmWrite, ()> {
        let mut g = self.lock();
        if revision != self.capture_revision() || !self.enabled.load(Ordering::Acquire) {
            return Ok(PcmWrite::Stale);
        }
        if !self.capture_active.load(Ordering::Acquire) {
            return Ok(PcmWrite::NoRecorder);
        }
        if g.as_ref().is_some_and(|p| p.write(samples)) {
            Ok(PcmWrite::Submitted)
        } else {
            self.enabled.store(false, Ordering::Release);
            *g = None;
            Err(())
        }
    }

    /// Active capture streams; unavailable or old drivers fail closed.
    pub fn status(&self) -> Option<u32> {
        self.checked_status().ok()
    }

    pub fn checked_status(&self) -> Result<u32, DriverError> {
        let mut g = self.lock();
        let result = self.ensure_open(&mut g).and_then(|pipe| {
            let status = pipe.status()?;
            self.update_generation(&mut pipe.generation, status.generation);
            Ok(status.streams)
        });
        if result.is_err() {
            self.endpoint_lost();
            *g = None;
        }
        result
    }
}

impl Drop for MicPipe {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disconnected_test_pipe() -> MicPipeCell {
        MicPipeCell {
            device_free: true,
            inner: Mutex::new(None),
            enabled: AtomicBool::new(true),
            feature_enabled: AtomicBool::new(true),
            capture_active: AtomicBool::new(false),
            capture_revision: AtomicU64::new(0),
            permission_revision: AtomicU64::new(0),
        }
    }

    #[test]
    fn legacy_status_requires_an_upgrade_even_if_capture_is_idle() {
        for bytes in [4, 8] {
            for status in [[18, 0, 0], [18, 1, 0], [18, 2, 7]] {
                assert_eq!(
                    CaptureStatus::parse(status, bytes),
                    Err(DriverError::UpgradeRequired)
                );
            }
        }
    }

    #[test]
    fn capture_status_requires_a_generation_while_running() {
        assert_eq!(
            CaptureStatus::parse([19, 1, 7], 12),
            Ok(CaptureStatus {
                streams: 1,
                generation: 7,
            })
        );
        assert!(CaptureStatus::parse([0, 0, 0], 12).is_ok());
        assert_eq!(
            CaptureStatus::parse([1, 1, 0], 12),
            Err(DriverError::Unavailable)
        );
        for bytes in [0, 7, 9, 11, 13] {
            assert_eq!(
                CaptureStatus::parse([1, 1, 1], bytes),
                Err(DriverError::Unavailable)
            );
        }
        assert_eq!(std::mem::offset_of!(CapturePcm, samples), 4);
        assert_eq!(std::mem::size_of::<CapturePcm>(), 8196);
    }

    #[test]
    fn capture_restart_discards_in_flight_pcm_without_revoking_retained_uplink() {
        let pipe = disconnected_test_pipe();
        pipe.set_capture_active(true);
        let old = pipe.capture_revision();
        pipe.set_capture_active(false);
        pipe.set_capture_active(true);
        assert_eq!(pipe.write(old, &[42]), Ok(PcmWrite::Stale));
        assert!(pipe.enabled.load(Ordering::Acquire));
        assert_eq!(pipe.permission_revision(), 0);

        // A second restart was too fast for the 100 ms demand poll. Its stream
        // count is unchanged, but ACX saw the last PAUSE and next first RUN.
        let before = pipe.capture_revision();
        let first = CaptureStatus::parse([18, 1, 3], 12).unwrap();
        let second = CaptureStatus::parse([19, 1, 5], 12).unwrap();
        let mut generation = first.generation;
        pipe.update_generation(&mut generation, first.generation);
        assert_eq!(pipe.capture_revision(), before);
        pipe.update_generation(&mut generation, second.generation);
        assert_eq!(generation, second.generation);
        assert_eq!(pipe.capture_revision(), before + 1);
        assert_eq!(pipe.write(before, &[0; 3840]), Ok(PcmWrite::Stale));
        assert_eq!(pipe.write(before, &[42]), Ok(PcmWrite::Stale));
        assert_eq!(pipe.permission_revision(), 0);
        // A current write actually reaches the disconnected bridge.
        assert_eq!(pipe.write(pipe.capture_revision(), &[42]), Err(()));
    }

    #[test]
    fn status_loss_revokes_the_live_uplink_once_before_reopening() {
        let pipe = disconnected_test_pipe();
        pipe.set_capture_active(true);
        let revision = pipe.capture_revision();
        assert_eq!(pipe.status(), None);
        pipe.revoke_after_failed_poll();
        assert_eq!(pipe.write(revision, &[42]), Ok(PcmWrite::Stale));
        assert_eq!(pipe.status(), None);
        pipe.revoke_after_failed_poll();
        assert_eq!(pipe.permission_revision(), 1);
        assert!(!pipe.enabled.load(Ordering::Acquire));

        pipe.enabled.store(true, Ordering::Release);
        pipe.revoke_after_failed_poll();
        assert_eq!(pipe.permission_revision(), 2);
        assert!(!pipe.enabled.load(Ordering::Acquire));
    }

    #[test]
    fn retained_stream_discards_pcm_without_an_app_and_keeps_its_health() {
        let pipe = disconnected_test_pipe();
        let mut mic = crate::mic_lifecycle::Lifecycle::default();
        mic.tick(0, true, true);
        mic.start_attempted();
        for now in [1, 4_000, 8_000, 12_000] {
            // No handle exists: touching the bridge here would fail the test.
            assert_eq!(
                pipe.write(pipe.capture_revision(), &[1, 2, 3]),
                Ok(PcmWrite::NoRecorder)
            );
            mic.pcm_received(now);
            assert!(!mic.capture_timed_out(now + 1));
            assert!(pipe.enabled.load(Ordering::Acquire));
        }
        pipe.set_capture_active(true);
        pipe.set_capture_active(false);
        assert!(pipe.enabled.load(Ordering::Acquire));
        assert_eq!(pipe.permission_revision(), 0);
        pipe.set_feature_enabled(false);
        assert!(!pipe.enabled.load(Ordering::Acquire));
        assert_eq!(pipe.permission_revision(), 1);
        assert_eq!(
            pipe.write(pipe.capture_revision(), &[1, 2, 3]),
            Ok(PcmWrite::Stale)
        );
    }

    #[test]
    fn manual_stop_revokes_a_stream_even_if_capture_remains_open() {
        let pipe = disconnected_test_pipe();
        pipe.set_capture_active(true);
        pipe.revoke_stream();
        assert!(pipe.capture_active.load(Ordering::Acquire));
        assert!(!pipe.enabled.load(Ordering::Acquire));
        assert_eq!(pipe.permission_revision(), 1);
        assert_eq!(
            pipe.write(pipe.capture_revision(), &[1, 2, 3]),
            Ok(PcmWrite::Stale)
        );
    }
}
