use super::{pcm::SampleFormat, protocol::invalid};
use std::cell::{Cell, RefCell};
use std::io;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_REVISION_MISMATCH, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
};

const READ_PCM: u32 = 0x0022_6400;
const WAIT_CHANGE: u32 = 0x0022_6414;
const DIAGNOSTICS: u32 = 0x0022_6418;
const READ_PCM_CURRENT: u32 = 0x0022_641c;
const READ_MULTICHANNEL_CURRENT: u32 = 0x0022_6420;
const SET_RATE: u32 = 0x0022_a424;
const REFRESH_VOLUME: u32 = 0x0022_a428;
const STEREO_MASK: u32 = 0x3;
static DIAGNOSTICS_UNAVAILABLE_LOGGED: AtomicBool = AtomicBool::new(false);

struct Handle(HANDLE);
// Overlapped requests each own their buffers and event; Windows handles are thread-safe.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn event() -> io::Result<Self> {
        let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub struct Render {
    handle: Arc<Handle>,
    event: Handle,
    address: u64,
    ready: Cell<bool>,
    format: Cell<Option<SampleFormat>>,
    generation_reads: Cell<Option<bool>>,
    spatial_reads: Cell<Option<bool>>,
    diagnostics: RefCell<DiagnosticsTrace>,
}

#[derive(Default)]
struct DiagnosticsTrace {
    next: Option<Instant>,
    deadline: Option<Instant>,
    complete: bool,
    disabled: bool,
}

impl DiagnosticsTrace {
    fn begin(&mut self, now: Instant) {
        self.deadline = Some(now + Duration::from_secs(30));
        self.complete = false;
    }

    fn due(&mut self, now: Instant) -> bool {
        if self.disabled || self.deadline.is_none() {
            return false;
        }
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
            return false;
        }
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        self.next = Some(now + Duration::from_secs(1));
        if self.complete {
            self.deadline = None;
        }
        true
    }
}

#[derive(Debug)]
struct Diagnostics {
    generation: u32,
    flags: u32,
    level: i32,
    times: [u64; 5],
    counts: [u64; 9],
}

/// One opportunity per confirmed return. Neither an ordinary START nor a
/// cached Windows slider reading can arm a refresh.
pub(super) struct ReturnVolume {
    pub companion: bool,
    pub returned: Instant,
    first: Option<(Instant, Diagnostics)>,
}

fn volume_cancel(generation: u32) -> [u8; 16] {
    let mut input = [0; 16];
    input[..4].copy_from_slice(&2u32.to_le_bytes());
    input[4..8].copy_from_slice(&generation.to_le_bytes());
    input
}

impl ReturnVolume {
    pub fn new(returned: Instant, companion: bool) -> Self {
        Self { companion, returned, first: None }
    }

    pub fn due(&self, now: Instant) -> bool {
        self.first.as_ref().is_none_or(|(at, _)| now.duration_since(*at) >= Duration::from_millis(500))
    }

    fn sample(
        pending: &mut Option<Self>,
        now: Instant,
        read: impl FnOnce(bool) -> Option<Diagnostics>,
    ) -> Option<[u8; 16]> {
        let current = pending.as_ref()?;
        if !current.due(now) {
            return None;
        }
        let mut current = pending.take()?;
        if now.duration_since(current.returned) > Duration::from_secs(30) {
            return None;
        }
        let d = read(current.companion)?;
        if d.flags != 3 || d.times[1..=4].contains(&0) {
            return None;
        }
        let Some((at, first)) = current.first else {
            current.first = Some((now, d));
            *pending = Some(current);
            return None;
        };
        if now.duration_since(at) > Duration::from_secs(2)
            || d.generation != first.generation || d.level != first.level
            || d.times != first.times || d.counts[3] <= first.counts[3]
            || d.counts[4] != first.counts[4]
        {
            return None;
        }
        // Windows suppresses an event that reads back its cached AVRCP step.
        // The driver can expose the next lower step once, privately, without
        // changing the endpoint level. Never approach mute or exceed 2 dB.
        let step = crate::volume::avrcp_volume_step(d.level as f32 / 65536.0)?;
        if step < 2 { return None; }
        let floor = 10.0_f64.powf(-63.5 / 35.0);
        let lower = (65536.0 * 35.0 * (floor + (1.0 - floor) * f64::from(step - 1) / 127.0).log10()) as i32;
        if !(1..=2 * 65536).contains(&(d.level - lower)) { return None; }
        let mut input = [0; 16];
        input[..8].copy_from_slice(&versioned_value(d.generation));
        input[8..12].copy_from_slice(&d.level.to_le_bytes());
        input[12..].copy_from_slice(&lower.to_le_bytes());
        Some(input)
    }
}

fn parse_diagnostics(data: &[u8], generation: u32) -> io::Result<Option<Diagnostics>> {
    if data.len() != 128
        || u32::from_le_bytes(data[..4].try_into().unwrap()) != 1
        || u32::from_le_bytes(data[8..12].try_into().unwrap()) & !15 != 0
    {
        return Err(invalid("Invalid render diagnostics response"));
    }
    let level = i32::from_le_bytes(data[12..16].try_into().unwrap());
    if !(-635 * 65536 / 10..=0).contains(&level) {
        return Err(invalid("Invalid render diagnostics volume"));
    }
    let observed_generation = u32::from_le_bytes(data[4..8].try_into().unwrap());
    if observed_generation != generation {
        return Ok(None);
    }
    Ok(Some(Diagnostics {
        generation: observed_generation,
        flags: u32::from_le_bytes(data[8..12].try_into().unwrap()),
        level,
        times: std::array::from_fn(|index| {
            u64::from_le_bytes(data[16 + index * 8..24 + index * 8].try_into().unwrap())
        }),
        counts: std::array::from_fn(|index| {
            u64::from_le_bytes(data[56 + index * 8..64 + index * 8].try_into().unwrap())
        }),
    }))
}

#[derive(Debug)]
pub struct ClockStatus {
    pub generation: u32,
    pub phase: u32,
    pub real_hns: u64,
    pub virtual_hns: u64,
}

impl ClockStatus {
    pub fn offset_hns(&self) -> i64 {
        let offset = i128::from(self.virtual_hns) - i128::from(self.real_hns);
        offset.clamp(i64::MIN.into(), i64::MAX.into()) as i64
    }
}

impl Render {
    pub fn open(address: u64) -> io::Result<Self> {
        if address == 0 || address > 0xffff_ffff_ffff {
            return Err(invalid("Invalid playback device address"));
        }
        let handle = unsafe {
            CreateFileW(
                crate::wide(&format!(r"\\.\NTPodsPlayback_{address:012x}")).as_ptr(),
                0xc000_0000,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let result = Self {
            handle: Arc::new(Handle(handle)),
            event: Handle::event()?,
            address,
            ready: Cell::new(false),
            format: Cell::new(None),
            generation_reads: Cell::new(None),
            spatial_reads: Cell::new(None),
            diagnostics: RefCell::new(DiagnosticsTrace::default()),
        };
        result.status()?;
        Ok(result)
    }

    fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
        self.ioctl_guarded(code, input, output, ())
    }

    fn ioctl_guarded<G>(&self, code: u32, input: &[u8], output: &mut [u8], guards: G) -> io::Result<usize> {
        let mut returned = 0;
        let mut operation: OVERLAPPED = unsafe { std::mem::zeroed() };
        operation.hEvent = self.event.0;
        let completed = start_ioctl(
            self.handle.0,
            code,
            input,
            output,
            &mut operation,
            &mut returned,
        )?;
        // Serialize submission against a route change, never the overlapped wait.
        drop(guards);
        if !completed {
            if unsafe { GetOverlappedResult(self.handle.0, &operation, &mut returned, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if returned as usize > output.len() {
            return Err(invalid("Invalid render response size"));
        }
        Ok(returned as usize)
    }

    pub fn status(&self) -> io::Result<[u32; 4]> {
        let mut data = [0; 48];
        if self.ioctl(0x0022_6404, &[], &mut data)? != data.len() {
            return Err(invalid("Truncated playback driver status"));
        }
        let status = parse_status(&data, self.address, self.ready.get())?;
        let format = status_format(&data)?;
        if self.format.get().is_some_and(|previous| previous != format) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "Playback sample format changed",
            ));
        }
        self.format.set(Some(format));
        Ok(status)
    }

    pub fn format(&self) -> io::Result<SampleFormat> {
        self.format
            .get()
            .ok_or_else(|| invalid("Playback format has not been checked"))
    }

    pub fn clock(&self) -> io::Result<ClockStatus> {
        let mut data = [0; 64];
        if self.ioctl(0x0022_6410, &[], &mut data)? != data.len() {
            return Err(invalid("Truncated playback clock response"));
        }
        parse_clock(&data)
    }

    pub fn begin_startup_diagnostics(&self) {
        self.diagnostics.borrow_mut().begin(Instant::now());
    }

    pub fn finish_startup_diagnostics(&self) {
        self.diagnostics.borrow_mut().complete = true;
    }

    fn read_diagnostics(&self, generation: u32) -> io::Result<Option<Diagnostics>> {
        let mut data = [0; 128];
        let bytes = self.ioctl(DIAGNOSTICS, &[], &mut data)?;
        parse_diagnostics(&data[..bytes], generation)
    }

    pub(super) fn return_volume_request(
        &self, pending: &mut Option<ReturnVolume>, generation: u32,
    ) -> Option<[u8; 16]> {
        ReturnVolume::sample(pending, Instant::now(), |_| {
            self.read_diagnostics(generation).ok().flatten()
        })
    }

    pub(super) fn submit_return_volume<G>(&self, input: &[u8; 16], guards: G) -> bool {
        // Older drivers lack this optional operation. Never retry a write
        // with an uncertain result or interrupt playback on rejection.
        matches!(self.ioctl_guarded(REFRESH_VOLUME, input, &mut [], guards), Ok(0))
    }

    pub(super) fn cancel_return_volume(&self, generation: u32) {
        let _ = self.ioctl(REFRESH_VOLUME, &volume_cancel(generation), &mut []);
    }

    // Include missing packets and muted/gated periods. Those are exactly
    // the intervals that swipe_counts must exclude from silence detection.
    pub(super) fn packet_counts(&self, generation: u32) -> Option<[u64; 5]> {
        if self.diagnostics.borrow().disabled {
            return None;
        }
        let d = self.read_diagnostics(generation).ok()??;
        Some(d.counts[..5].try_into().unwrap())
    }

    pub(super) fn swipe_counts(&self, generation: u32) -> Option<[u64; 5]> {
        // A legacy destructive read could consume the next producer's onset.
        if (self.generation_reads.get() != Some(true) && self.spatial_reads.get() != Some(true))
            || self.diagnostics.borrow().disabled
        {
            return None;
        }
        let d = self.read_diagnostics(generation).ok()??;
        (d.flags == 3).then(|| d.counts[..5].try_into().unwrap())
    }

    pub fn trace_startup_diagnostics(&self, generation: u32) {
        if !self.diagnostics.borrow_mut().due(Instant::now()) {
            return;
        }
        match self.read_diagnostics(generation) {
            Ok(Some(d)) => crate::log(&format!(
                "playback startup diagnostics: generation={} initialized={} subscribed={} muted={} minimum={} level_16_16={} packets={} missing={} source_zero={} source_nonzero={} gated={} gate_uninitialized={} gate_unsubscribed={} gate_muted={} gate_minimum={} first_packet_hns={} initialized_hns={} subscribed_hns={} first_source_nonzero_hns={} first_forwarded_nonzero_hns={}",
                d.generation, d.flags & 1 != 0, d.flags & 2 != 0, d.flags & 4 != 0,
                d.flags & 8 != 0, d.level, d.counts[0], d.counts[1], d.counts[2], d.counts[3],
                d.counts[4], d.counts[5], d.counts[6], d.counts[7], d.counts[8], d.times[0],
                d.times[1], d.times[2], d.times[3], d.times[4],
            )),
            Ok(None) => {}, // A producer transition invalidated this sample.
            Err(error) => {
                self.diagnostics.borrow_mut().disabled = true;
                if !DIAGNOSTICS_UNAVAILABLE_LOGGED.swap(true, Ordering::AcqRel) {
                    crate::log(&format!("playback startup diagnostics unavailable: {error}"));
                }
            }
        }
    }

    pub fn set_clock(&self, generation: u32, interval: u32, delta_ms: u32) -> io::Result<()> {
        let input = clock_request(generation, interval, delta_ms)?;
        if self.ioctl(0x0022_a40c, &input, &mut [])? != 0 {
            return Err(invalid("Invalid playback clock response"));
        }
        Ok(())
    }

    pub fn set_rate(&self, generation: u32, ppm: i32) -> io::Result<()> {
        let send = |generation| {
            write_rate(generation, ppm, |code, input, output| {
                self.ioctl(code, input, output)
            })
        };
        if ppm == 0 {
            cancel_generation_clock(generation, || Ok(self.clock()?.generation), send)
        } else {
            send(generation)
        }
    }

    pub fn cancel_clock(&self, generation: u32) -> io::Result<()> {
        cancel_generation_clock(
            generation,
            || Ok(self.clock()?.generation),
            |original| self.set_clock(original, 10, 0),
        )
    }

    pub fn set_ready(&self, ready: bool) -> io::Result<()> {
        let input = [1u32.to_le_bytes(), u32::from(ready).to_le_bytes()].concat();
        if self.ioctl(0x0022_a408, &input, &mut [])? != 0 {
            return Err(invalid("Invalid provider response"));
        }
        self.ready.set(ready);
        Ok(())
    }

    pub fn read_current(&self, maximum: usize, generation: u32) -> io::Result<Vec<u8>> {
        read_pcm(
            self.format()?,
            maximum,
            generation,
            &self.generation_reads,
            |code, input, output| self.ioctl(code, input, output),
        )
    }

    /// The caller budgets stereo bytes. Return the speaker mask and interleaved
    /// source samples for at most that many frames in the negotiated format.
    pub fn read_spatial(&self, maximum: usize, generation: u32) -> io::Result<(u32, Vec<u8>)> {
        read_spatial_pcm(
            self.format()?,
            maximum,
            generation,
            &self.spatial_reads,
            &self.generation_reads,
            |code, input, output| self.ioctl(code, input, output),
        )
    }

    pub fn notifications(&self, target: Thread) -> io::Result<Option<Notifications>> {
        let mut output = [0; 4];
        let bytes = match self.ioctl(WAIT_CHANGE, &versioned_value(0), &mut output) {
            Ok(bytes) => bytes,
            Err(error) if matches!(error.raw_os_error(), Some(1 | 50)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let sequence = change_reply(bytes, &output)?;
        let stop = Arc::new(Handle::event()?);
        let alive = Arc::new(AtomicBool::new(true));
        let handle = self.handle.clone();
        let worker_stop = stop.clone();
        let worker_alive = alive.clone();
        let worker = thread::Builder::new()
            .name("playback-pcm-ready".into())
            .spawn(move || {
                if let Err(error) = wait_changes(&handle, &worker_stop, &target, sequence) {
                    crate::log(&format!("playback: PCM notifications stopped: {error}"));
                }
                worker_alive.store(false, Ordering::Release);
                target.unpark();
            })?;
        Ok(Some(Notifications {
            stop,
            alive,
            worker: Some(worker),
        }))
    }
}

fn cancel_generation_clock(
    generation: u32,
    mut current: impl FnMut() -> io::Result<u32>,
    cancel: impl FnOnce(u32) -> io::Result<()>,
) -> io::Result<()> {
    // Pause resets the driver's clock, even if it races the generation-checked write.
    // Confirm replacement without ever writing to the successor.
    if current()? != generation {
        return Ok(());
    }
    let Err(error) = cancel(generation) else {
        return Ok(());
    };
    if error.raw_os_error() == Some(ERROR_REVISION_MISMATCH as i32) && current()? != generation {
        Ok(())
    } else {
        Err(error)
    }
}

pub struct Notifications {
    stop: Arc<Handle>,
    alive: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Notifications {
    pub fn available(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        unsafe { SetEvent(self.stop.0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn start_ioctl(
    handle: HANDLE,
    code: u32,
    input: &[u8],
    output: &mut [u8],
    operation: &mut OVERLAPPED,
    returned: &mut u32,
) -> io::Result<bool> {
    unsafe {
        if ResetEvent(operation.hEvent) == 0 {
            return Err(io::Error::last_os_error());
        }
        if DeviceIoControl(
            handle,
            code,
            if input.is_empty() {
                ptr::null()
            } else {
                input.as_ptr().cast()
            },
            input.len() as u32,
            if output.is_empty() {
                ptr::null_mut()
            } else {
                output.as_mut_ptr().cast()
            },
            output.len() as u32,
            returned,
            operation,
        ) != 0
        {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}

fn read_frames(format: SampleFormat, maximum: usize) -> io::Result<usize> {
    if maximum == 0 || maximum > format.read_bytes() || maximum % format.frame_bytes() != 0 {
        return Err(invalid("Invalid PCM read size"));
    }
    Ok(maximum / format.frame_bytes())
}

// A read can consume PCM. Fall back only if the first request establishes
// that this handle does not support the IOCTL.
fn probe_read<T>(
    supported: &Cell<Option<bool>>,
    read: impl FnOnce() -> io::Result<T>,
) -> io::Result<Option<T>> {
    if supported.get() == Some(false) {
        return Ok(None);
    }
    match read() {
        Ok(result) => {
            supported.set(Some(true));
            Ok(Some(result))
        }
        Err(error) if supported.get().is_none() && matches!(error.raw_os_error(), Some(1 | 50)) => {
            supported.set(Some(false));
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn read_pcm(
    format: SampleFormat,
    maximum: usize,
    generation: u32,
    supported: &Cell<Option<bool>>,
    mut ioctl: impl FnMut(u32, &[u8], &mut [u8]) -> io::Result<usize>,
) -> io::Result<Vec<u8>> {
    read_frames(format, maximum)?;
    let mut pcm = vec![0; maximum];
    let bytes = match probe_read(supported, || {
        ioctl(READ_PCM_CURRENT, &versioned_value(generation), &mut pcm)
    })? {
        Some(bytes) => bytes,
        None => ioctl(READ_PCM, &[], &mut pcm)?,
    };
    if bytes > maximum || bytes % format.frame_bytes() != 0 {
        return Err(invalid("Invalid stereo PCM response"));
    }
    pcm.truncate(bytes);
    Ok(pcm)
}

fn read_spatial_pcm(
    format: SampleFormat,
    maximum: usize,
    generation: u32,
    spatial: &Cell<Option<bool>>,
    stereo: &Cell<Option<bool>>,
    mut ioctl: impl FnMut(u32, &[u8], &mut [u8]) -> io::Result<usize>,
) -> io::Result<(u32, Vec<u8>)> {
    const HEADER: usize = 16;
    if format == SampleFormat::Float32 {
        let frames = read_frames(format, maximum)?;
        let mut data = Vec::new();
        let result = probe_read(spatial, || {
            let mut input = [0; 12];
            input[..8].copy_from_slice(&versioned_value(generation));
            input[8..].copy_from_slice(&(frames as u32).to_le_bytes());
            data.resize(HEADER + frames * 8 * 4, 0);
            ioctl(READ_MULTICHANNEL_CURRENT, &input, &mut data)
        })?;
        if let Some(bytes) = result {
            if bytes == 0 {
                return Ok((STEREO_MASK, Vec::new()));
            }
            if bytes <= HEADER || bytes > data.len() {
                return Err(invalid("Invalid multichannel PCM response size"));
            }
            let word = |offset| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
            let channels = word(8);
            let mask = word(12);
            if word(0) != 1
                || word(4) != generation
                || !matches!(
                    (channels, mask),
                    (2, STEREO_MASK) | (6, 0x3f | 0x60f) | (8, 0x63f)
                )
            {
                return Err(invalid("Invalid multichannel PCM header"));
            }
            let stride = channels as usize * 4;
            if (bytes - HEADER) % stride != 0 || bytes - HEADER > frames * stride {
                return Err(invalid("Invalid multichannel PCM frame count"));
            }
            data.copy_within(HEADER..bytes, 0);
            data.truncate(bytes - HEADER);
            return Ok((mask, data));
        }
    }
    read_pcm(format, maximum, generation, stereo, ioctl).map(|pcm| (STEREO_MASK, pcm))
}

fn versioned_value(value: u32) -> [u8; 8] {
    let mut input = [0; 8];
    input[..4].copy_from_slice(&1u32.to_le_bytes());
    input[4..].copy_from_slice(&value.to_le_bytes());
    input
}

fn change_reply(bytes: usize, output: &[u8; 4]) -> io::Result<u32> {
    let sequence = u32::from_le_bytes(*output);
    if bytes != output.len() || sequence == 0 {
        Err(invalid("Invalid playback notification response"))
    } else {
        Ok(sequence)
    }
}

fn wait_changes(
    handle: &Handle,
    stop: &Handle,
    target: &Thread,
    mut sequence: u32,
) -> io::Result<()> {
    let event = Handle::event()?;
    let _scheduling = super::scheduling::AudioScheduling::acquire();
    loop {
        let input = versioned_value(sequence);
        let mut output = [0; 4];
        let mut operation: OVERLAPPED = unsafe { std::mem::zeroed() };
        operation.hEvent = event.0;
        let mut bytes = 0;
        let immediate = start_ioctl(
            handle.0,
            WAIT_CHANGE,
            &input,
            &mut output,
            &mut operation,
            &mut bytes,
        )?;
        if !unsafe { wait_notification(handle.0, stop.0, &operation, &mut bytes, immediate)? } {
            return Ok(());
        }
        sequence = change_reply(bytes as usize, &output)?;
        target.unpark();
    }
}

// The operation and its buffers remain live until completion or cancellation drains.
unsafe fn wait_notification(
    handle: HANDLE,
    stop: HANDLE,
    operation: &OVERLAPPED,
    returned: &mut u32,
    immediate: bool,
) -> io::Result<bool> {
    if immediate {
        return match WaitForSingleObject(stop, 0) {
            WAIT_OBJECT_0 => Ok(false),
            WAIT_TIMEOUT => Ok(true),
            _ => Err(io::Error::last_os_error()),
        };
    }
    let wait = WaitForMultipleObjects(2, [stop, operation.hEvent].as_ptr(), 0, INFINITE);
    if wait == WAIT_OBJECT_0 + 1 {
        return if GetOverlappedResult(handle, operation, returned, 1) != 0 {
            Ok(true)
        } else {
            Err(io::Error::last_os_error())
        };
    }
    let error = io::Error::last_os_error();
    CancelIoEx(handle, operation);
    GetOverlappedResult(handle, operation, returned, 1);
    if wait == WAIT_OBJECT_0 {
        Ok(false)
    } else {
        Err(error)
    }
}

fn clock_request(generation: u32, interval: u32, delta_ms: u32) -> io::Result<Vec<u8>> {
    if !((interval == 10 && delta_ms == 0)
        || ([9, 11].contains(&interval) && (1..=500).contains(&delta_ms)))
    {
        return Err(invalid("Invalid playback clock adjustment"));
    }
    Ok([1, generation, interval, delta_ms]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect())
}

fn write_rate(
    generation: u32,
    ppm: i32,
    ioctl: impl FnOnce(u32, &[u8], &mut [u8]) -> io::Result<usize>,
) -> io::Result<()> {
    if !(-1000..=1000).contains(&ppm) {
        return Err(invalid("Invalid playback clock rate"));
    }
    let mut input = [0; 12];
    input[..8].copy_from_slice(&versioned_value(generation));
    input[8..].copy_from_slice(&ppm.to_le_bytes());
    if ioctl(SET_RATE, &input, &mut [])? != 0 {
        return Err(invalid("Invalid playback rate response"));
    }
    Ok(())
}

fn parse_clock(data: &[u8; 64]) -> io::Result<ClockStatus> {
    let value = |offset| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
    let interval = value(8);
    let phase = value(12);
    let requested = value(32);
    let delta_ms = value(36);
    if value(0) != 1
        || ![9, 10, 11].contains(&interval)
        || phase > 5
        || ![9, 10, 11].contains(&requested)
        || delta_ms > 500
        || (phase != 2 && interval != 10)
    {
        return Err(invalid("Unsupported playback clock response"));
    }
    Ok(ClockStatus {
        generation: value(4),
        phase,
        real_hns: u64::from_le_bytes(data[16..24].try_into().unwrap()),
        virtual_hns: u64::from_le_bytes(data[24..32].try_into().unwrap()),
    })
}

fn status_format(data: &[u8; 48]) -> io::Result<SampleFormat> {
    let value = |offset| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
    match (value(0), value(4), value(8), value(12)) {
        (3, 48_000, 2, 16) => Ok(SampleFormat::S16),
        (4, 48_000, 2, 32) => Ok(SampleFormat::Float32),
        _ => Err(invalid("Unsupported playback driver format")),
    }
}

fn parse_status(data: &[u8; 48], address: u64, expected_ready: bool) -> io::Result<[u32; 4]> {
    let format = status_format(data)?;
    let value = |offset| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
    let ready = value(40);
    let online = value(44);
    let queued = value(20);
    if ready > 1
        || online > 1
        || (format == SampleFormat::Float32 && queued > 4_800)
        || u64::from_le_bytes(data[32..40].try_into().unwrap()) != address
    {
        return Err(invalid("Unsupported playback driver format"));
    }
    if online == 0 {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "AirPods playback is offline",
        ));
    }
    if expected_ready && ready == 0 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "AirPods playback driver restarted",
        ));
    }
    Ok([value(16), queued, value(24), value(28)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume_sample(source_packets: u64) -> Diagnostics {
        let mut d = Diagnostics {
            generation: 7, flags: 3, level: -5 * 65536,
            times: [4, 1, 2, 5, 5], counts: [0; 9],
        };
        d.counts[3] = source_packets;
        d
    }

    #[test]
    fn cancellation_names_the_stream_and_carries_no_volume() {
        assert_eq!(volume_cancel(0x04030201), [2, 0, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn one_private_step_only_after_a_stable_audible_return() {
        let t = Instant::now();
        let later = t + Duration::from_millis(500);
        let mut pending = None;
        assert!(ReturnVolume::sample(&mut pending, t, |_| panic!("ordinary track")).is_none());
        for companion in [false, true] {
            pending = Some(ReturnVolume::new(t, companion));
            assert!(ReturnVolume::sample(&mut pending, t, |acquired| {
                assert_eq!(acquired, companion);
                Some(volume_sample(10))
            }).is_none());
            assert!(ReturnVolume::sample(&mut pending, later - Duration::from_millis(1),
                |_| panic!("too soon")).is_none());
            let request = ReturnVolume::sample(&mut pending, later, |_| Some(volume_sample(12))).unwrap();
            assert_eq!(request[..8], versioned_value(7));
            let expected = i32::from_le_bytes(request[8..12].try_into().unwrap());
            let lower = i32::from_le_bytes(request[12..].try_into().unwrap());
            assert_eq!(expected, -5 * 65536);
            assert!((1..=2 * 65536).contains(&(expected - lower)));
            let step = |db| crate::volume::avrcp_volume_step(db as f32 / 65536.0).unwrap();
            assert_eq!(step(lower) + 1, step(expected));
            assert!(ReturnVolume::sample(&mut pending, later, |_| panic!("already spent")).is_none());
        }
    }

    #[test]
    fn mute_edits_replacement_silence_and_lost_authority_revoke_return() {
        let t = Instant::now();
        for change in 0..=10 {
            let mut pending = Some(ReturnVolume::new(t, false));
            let mut first = volume_sample(10);
            let mut next = volume_sample(12);
            let mut wait = Duration::from_millis(510);
            match change {
                0 => first.flags |= 4,
                1 => next.flags |= 4,
                2 => next.level -= 1,
                3 => next.generation += 1,
                4 => next.times[2] += 1,
                5 => next.counts[3] = 10,
                6 => next.counts[4] += 1,
                7 => wait = Duration::from_secs(3),
                8 => { first.level = -60 * 65536; next.level = first.level; }
                9 => next.flags = 1,
                _ => {}
            }
            assert!(ReturnVolume::sample(&mut pending, t, |_| Some(first)).is_none());
            assert!(ReturnVolume::sample(&mut pending, t + wait,
                |_| (change != 10).then_some(next)).is_none());
            assert!(pending.is_none());
        }
        let mut late = Some(ReturnVolume::new(t, true));
        assert!(ReturnVolume::sample(&mut late, t + Duration::from_secs(31),
            |_| panic!("expired return")).is_none());
    }

    #[test]
    fn pause_during_clock_cancellation_never_writes_to_the_replacement() {
        let mut reads = [u32::MAX, 0].into_iter();
        cancel_generation_clock(
            u32::MAX,
            || Ok(reads.next().unwrap()),
            |generation| {
                assert_eq!(generation, u32::MAX);
                Err(io::Error::from_raw_os_error(ERROR_REVISION_MISMATCH as i32))
            },
        )
        .unwrap();
        assert!(reads.next().is_none());
        cancel_generation_clock(7, || Ok(8), |_| panic!("already replaced")).unwrap();
    }

    #[test]
    fn clock_cancellation_requires_confirmed_replacement_on_revision_mismatch() {
        let mismatch = |_| Err(io::Error::from_raw_os_error(ERROR_REVISION_MISMATCH as i32));
        let error = cancel_generation_clock(7, || Ok(7), mismatch).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_REVISION_MISMATCH as i32));

        let mut reads = [Ok(7), Err(io::Error::from(io::ErrorKind::NotConnected))].into_iter();
        let error = cancel_generation_clock(7, || reads.next().unwrap(), mismatch).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected);

        let mut reads = [7].into_iter();
        let error = cancel_generation_clock(
            7,
            || Ok(reads.next().unwrap()),
            |_| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn diagnostics_validate_abi_and_keep_prior_generation_counts_out_of_startup() {
        let mut data = [0u8; 128];
        data[..4].copy_from_slice(&1u32.to_le_bytes());
        data[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        data[8..12].copy_from_slice(&3u32.to_le_bytes());
        data[12..16].copy_from_slice(&(-10i32 * 65536).to_le_bytes());
        for index in 0..14 {
            data[16 + index * 8..24 + index * 8]
                .copy_from_slice(&(index as u64 + 100).to_le_bytes());
        }
        let parsed = parse_diagnostics(&data, u32::MAX).unwrap().unwrap();
        assert_eq!(parsed.flags, 3);
        assert_eq!(parsed.level, -10 * 65536);
        assert_eq!(parsed.times, [100, 101, 102, 103, 104]);
        assert_eq!(parsed.counts, [105, 106, 107, 108, 109, 110, 111, 112, 113]);
        assert!(parse_diagnostics(&data, 0).unwrap().is_none());
        for length in 0..data.len() {
            assert!(parse_diagnostics(&data[..length], u32::MAX).is_err());
        }
        let mut trailing = data.to_vec();
        trailing.push(0);
        assert!(parse_diagnostics(&trailing, u32::MAX).is_err());
        for (offset, value) in [
            (0, 2u32),
            (8, 16),
            (12, 1),
            (12, (-635i32 * 65536 / 10 - 1) as u32),
        ] {
            let mut malformed = data;
            malformed[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(parse_diagnostics(&malformed, u32::MAX).is_err());
        }
    }

    #[test]
    fn startup_diagnostics_are_bounded_and_restarts_do_not_bypass_one_second_rate_limit() {
        let now = Instant::now();
        let mut trace = DiagnosticsTrace::default();
        assert!(!trace.due(now));
        trace.begin(now);
        assert!(trace.due(now));
        assert!(!trace.due(now));
        trace.begin(now + Duration::from_millis(200));
        assert!(!trace.due(now + Duration::from_millis(999)));
        assert!(trace.due(now + Duration::from_secs(1)));
        trace.complete = true;
        assert!(!trace.due(now + Duration::from_millis(1999)));
        assert!(trace.due(now + Duration::from_secs(2)));
        assert!(!trace.due(now + Duration::from_secs(3)));
        trace.begin(now + Duration::from_secs(3));
        assert!(!trace.due(now + Duration::from_secs(33)));
        trace.begin(now + Duration::from_secs(34));
        trace.disabled = true;
        assert!(!trace.due(now + Duration::from_secs(34)));
    }

    #[test]
    fn float_and_legacy_status_require_matching_version_and_format() {
        for (version, bits, format) in [(3, 16, SampleFormat::S16), (4, 32, SampleFormat::Float32)]
        {
            let values = [version, 48_000, 2, bits, 1, 480, 0, u32::MAX, 42, 0, 1, 1];
            let bytes: Vec<_> = values.into_iter().flat_map(u32::to_le_bytes).collect();
            let mut data: [u8; 48] = bytes.try_into().unwrap();
            assert_eq!(status_format(&data).unwrap(), format);
            assert_eq!(
                parse_status(&data, 42, true).unwrap(),
                [1, 480, 0, u32::MAX]
            );
            for (offset, invalid_value) in [
                (0, 2u32),
                (0, 5),
                (4, 44_100),
                (8, 1),
                (12, if bits == 16 { 32 } else { 16 }),
            ] {
                let saved: [u8; 4] = data[offset..offset + 4].try_into().unwrap();
                data[offset..offset + 4].copy_from_slice(&invalid_value.to_le_bytes());
                assert!(status_format(&data).is_err());
                data[offset..offset + 4].copy_from_slice(&saved);
            }
        }
    }

    #[test]
    fn float_status_bounds_queue_to_the_drivers_hundred_millisecond_ring() {
        let mut data = [0; 48];
        for (index, word) in [4u32, 48_000, 2, 32, 1, 4_800, 0, 3, 42, 0, 1, 1]
            .into_iter()
            .enumerate()
        {
            data[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        assert_eq!(parse_status(&data, 42, true).unwrap(), [1, 4_800, 0, 3]);
        data[20..24].copy_from_slice(&4_801u32.to_le_bytes());
        assert!(parse_status(&data, 42, true).is_err());
    }

    #[test]
    fn a_stale_read_cannot_consume_the_next_generations_first_frame() {
        for format in [SampleFormat::Float32, SampleFormat::S16] {
            let supported = Cell::new(None);
            let first = &b"\x01\x02\x03\x04\x05\x06\x07\x08"[..format.frame_bytes()];
            let mut onset = Some(first);
            let mut driver = |code: u32, input: &[u8], output: &mut [u8]| {
                assert_eq!(code, READ_PCM_CURRENT);
                assert_eq!(&input[..4], &1u32.to_le_bytes());
                if input[4..] == u32::MAX.to_le_bytes() {
                    return Ok(0);
                }
                assert_eq!(&input[4..], &0u32.to_le_bytes());
                output[..first.len()].copy_from_slice(onset.take().unwrap());
                Ok(first.len())
            };
            let size = format.read_bytes();
            let stale = read_pcm(format, size, u32::MAX, &supported, &mut driver).unwrap();
            assert!(stale.is_empty());
            assert_eq!(supported.get(), Some(true));
            let current = read_pcm(format, size, 0, &supported, driver).unwrap();
            assert_eq!(current, first);
            assert!(onset.is_none());
        }
    }

    #[test]
    fn spatial_reads_preserve_layout_and_generation_across_wrap() {
        let format = SampleFormat::Float32;
        for (channels, mask) in [(2u32, 3u32), (6, 0x3f), (6, 0x60f), (8, 0x63f)] {
            let spatial = Cell::new(None);
            let stereo = Cell::new(None);
            let samples: Vec<_> = (0..channels * 2)
                .flat_map(|i| (i as f32 / 16.0).to_le_bytes())
                .collect();
            let mut onset = Some(&samples);
            let mut driver = |code: u32, input: &[u8], output: &mut [u8]| {
                assert_eq!(code, READ_MULTICHANNEL_CURRENT);
                assert_eq!(input.len(), 12);
                assert_eq!(&input[..4], &1u32.to_le_bytes());
                assert_eq!(&input[8..], &480u32.to_le_bytes());
                assert_eq!(output.len(), 16 + 480 * 32);
                if input[4..8] == u32::MAX.to_le_bytes() {
                    return Ok(0);
                }
                assert_eq!(&input[4..8], &0u32.to_le_bytes());
                let header: Vec<_> = [1, 0, channels, mask]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect();
                output[..16].copy_from_slice(&header);
                let payload = onset.take().unwrap();
                output[16..16 + payload.len()].copy_from_slice(payload);
                Ok(16 + payload.len())
            };
            let size = format.read_bytes();
            let stale = read_spatial_pcm(format, size, u32::MAX, &spatial, &stereo, &mut driver);
            assert!(stale.unwrap().1.is_empty());
            let current = read_spatial_pcm(format, size, 0, &spatial, &stereo, driver).unwrap();
            assert_eq!(current, (mask, samples));
            assert_eq!(spatial.get(), Some(true));
            assert_eq!(stereo.get(), None);
        }
    }

    #[test]
    fn unsupported_spatial_reads_keep_the_stereo_generation_check() {
        for format in [SampleFormat::Float32, SampleFormat::S16] {
            let spatial = Cell::new(None);
            let stereo = Cell::new(None);
            let mut probes = 0usize;
            for generation in [7, 8] {
                let (mask, data) = read_spatial_pcm(
                    format,
                    format.frame_bytes(),
                    generation,
                    &spatial,
                    &stereo,
                    |code, input, output| {
                        if code == READ_MULTICHANNEL_CURRENT {
                            probes += 1;
                            return Err(io::Error::from_raw_os_error(1));
                        }
                        assert_eq!(code, READ_PCM_CURRENT);
                        assert_eq!(input, versioned_value(generation));
                        output.fill(42);
                        Ok(output.len())
                    },
                )
                .unwrap();
                assert_eq!(mask, 3);
                assert_eq!(data, vec![42; format.frame_bytes()]);
            }
            assert_eq!(probes, usize::from(format == SampleFormat::Float32));
        }
    }

    #[test]
    fn spatial_reads_never_retry_uncertain_or_malformed_replies() {
        let format = SampleFormat::Float32;
        let stereo = Cell::new(None);
        for size in [0, 4, format.read_bytes() + 8] {
            let result = read_spatial_pcm(
                format,
                size,
                1,
                &Cell::new(None),
                &stereo,
                |_, _, _| unreachable!(),
            );
            assert!(result.is_err());
        }
        for (header, bytes) in [
            ([1, 1, 2, 3], 15),
            ([1, 1, 2, 3], 16),
            ([1, 1, 2, 3], 23),
            ([1, 1, 2, 3], 32), // Two stereo frames exceed the one-frame budget.
            ([1, 1, 8, 0x63f], 49),
            ([2, 1, 2, 3], 24),
            ([1, 2, 2, 3], 24),
            ([1, 1, 0, 0], 24),
            ([1, 1, 6, 0x63f], 40),
            ([1, 1, 8, 0xff], 48),
        ] {
            let result =
                read_spatial_pcm(format, 8, 1, &Cell::new(None), &stereo, |code, _, out| {
                    assert_eq!(code, READ_MULTICHANNEL_CURRENT);
                    assert_eq!(out.len(), 48);
                    for (word, dest) in header.iter().zip(out.chunks_exact_mut(4)) {
                        dest.copy_from_slice(&u32::to_le_bytes(*word));
                    }
                    Ok(bytes)
                });
            assert!(result.is_err());
        }
        for (supported, error) in [(None, 995), (Some(true), 1), (Some(true), 50)] {
            let result = read_spatial_pcm(
                format,
                8,
                1,
                &Cell::new(supported),
                &stereo,
                |code, _, _| {
                    assert_eq!(code, READ_MULTICHANNEL_CURRENT);
                    Err(io::Error::from_raw_os_error(error))
                },
            );
            assert_eq!(result.unwrap_err().raw_os_error(), Some(error));
        }
        assert_eq!(stereo.get(), None);
    }

    #[test]
    fn unsupported_generation_reads_probe_only_once_per_handle() {
        for unsupported in [1, 50] {
            let supported = Cell::new(None);
            let mut calls = Vec::new();
            for generation in [1, 2] {
                let pcm = read_pcm(
                    SampleFormat::S16,
                    4,
                    generation,
                    &supported,
                    |code, input, out| {
                        calls.push(code);
                        if code == READ_PCM_CURRENT {
                            return Err(io::Error::from_raw_os_error(unsupported));
                        }
                        assert!(input.is_empty());
                        out.copy_from_slice(b"abcd");
                        Ok(4)
                    },
                );
                assert_eq!(pcm.unwrap(), b"abcd");
            }
            assert_eq!(calls, [READ_PCM_CURRENT, READ_PCM, READ_PCM]);
        }
    }

    #[test]
    fn uncertain_or_malformed_reads_are_never_retried() {
        let format = SampleFormat::Float32;
        for (capability, error) in [(None, 5), (None, 995), (Some(true), 1), (Some(true), 50)] {
            let supported = Cell::new(capability);
            let result = read_pcm(format, 8, 3, &supported, |code, _, _| {
                assert_eq!(code, READ_PCM_CURRENT);
                Err(io::Error::from_raw_os_error(error))
            });
            assert_eq!(result.unwrap_err().raw_os_error(), Some(error));
            assert_eq!(supported.get(), capability);
        }
        let supported = Cell::new(None);
        for size in [0, 4, format.read_bytes() + 8] {
            assert!(read_pcm(format, size, 3, &supported, |_, _, _| unreachable!()).is_err());
        }
        for bytes in [1, 4, 16] {
            assert!(read_pcm(format, 8, 3, &supported, |_, _, _| Ok(bytes)).is_err());
        }
    }

    #[test]
    fn notification_abi_rejects_invalid_replies_and_preserves_wrap() {
        for sequence in [0u32, 1, u32::MAX] {
            let request = versioned_value(sequence);
            assert_eq!(&request[..4], &1u32.to_le_bytes());
            assert_eq!(&request[4..], &sequence.to_le_bytes());
        }
        for sequence in [1u32, u32::MAX] {
            assert_eq!(change_reply(4, &sequence.to_le_bytes()).unwrap(), sequence);
        }
        assert!(change_reply(4, &[0; 4]).is_err());
        assert!(change_reply(3, &1u32.to_le_bytes()).is_err());
        assert!(change_reply(5, &1u32.to_le_bytes()).is_err());
    }

    #[test]
    fn notification_stop_drains_pending_io_and_tolerates_completed_io() {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_OPERATION_ABORTED};
        use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile, PIPE_ACCESS_DUPLEX};
        use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS};
        unsafe {
            for (complete, stop_first) in [(false, true), (true, false), (true, true)] {
                let name = crate::wide(&format!(
                    r"\\.\pipe\NTPods-pcm-notification-test-{}-{complete}-{stop_first}",
                    std::process::id()
                ));
                let server = Handle(CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                    PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    64,
                    64,
                    0,
                    ptr::null(),
                ));
                assert_ne!(server.0, INVALID_HANDLE_VALUE);
                let client = Handle(CreateFileW(
                    name.as_ptr(),
                    0xc000_0000,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                ));
                assert_ne!(client.0, INVALID_HANDLE_VALUE);
                let event = Handle::event().unwrap();
                let stop = Handle::event().unwrap();
                let mut operation: OVERLAPPED = std::mem::zeroed();
                operation.hEvent = event.0;
                let mut output = [0u8; 4];
                let mut bytes = 0;
                assert_eq!(
                    ReadFile(
                        server.0,
                        output.as_mut_ptr(),
                        4,
                        ptr::null_mut(),
                        &mut operation
                    ),
                    0
                );
                assert_eq!(GetLastError(), ERROR_IO_PENDING);
                if complete {
                    assert_ne!(
                        WriteFile(client.0, b"abcd".as_ptr(), 4, &mut bytes, ptr::null_mut()),
                        0
                    );
                }
                if stop_first {
                    assert_ne!(SetEvent(stop.0), 0);
                }
                assert_eq!(
                    wait_notification(server.0, stop.0, &operation, &mut bytes, false).unwrap(),
                    !stop_first
                );
                if !complete {
                    assert_eq!(GetOverlappedResult(server.0, &operation, &mut bytes, 0), 0);
                    assert_eq!(GetLastError(), ERROR_OPERATION_ABORTED);
                    assert_eq!(output, [0; 4]);
                } else if !stop_first {
                    assert_eq!(bytes, 4);
                    assert_eq!(&output, b"abcd");
                }
                assert_ne!(SetEvent(stop.0), 0);
                assert!(
                    !wait_notification(server.0, stop.0, &operation, &mut bytes, true).unwrap()
                );
            }
        }
    }

    #[test]
    fn clock_requests_reject_unbounded_or_ambiguous_adjustments() {
        for (interval, delta) in [(9, 1), (11, 500), (10, 0)] {
            let request = clock_request(u32::MAX, interval, delta).unwrap();
            assert_eq!(request.len(), 16);
            assert_eq!(&request[4..8], &u32::MAX.to_le_bytes());
        }
        for (interval, delta) in [(9, 0), (11, 501), (10, 1), (0, 1), (12, 50)] {
            assert!(clock_request(0, interval, delta).is_err());
        }
    }

    #[test]
    fn rate_writes_preserve_signed_ppm_and_generation_including_cancellation() {
        for (generation, ppm) in [(0x1234_5678, -1000), (0, 0), (u32::MAX, 1000)] {
            write_rate(generation, ppm, |code, input, output| {
                assert_eq!(code, 0x0022_a424);
                assert_eq!(input.len(), 12);
                assert_eq!(&input[..4], &1u32.to_le_bytes());
                assert_eq!(&input[4..8], &generation.to_le_bytes());
                assert_eq!(&input[8..], &ppm.to_le_bytes());
                assert!(output.is_empty());
                Ok(0)
            })
            .unwrap();
        }
    }

    #[test]
    fn rate_writes_reject_invalid_rates_and_nonempty_responses() {
        for ppm in [i32::MIN, -1001, 1001, i32::MAX] {
            assert!(write_rate(7, ppm, |_, _, _| unreachable!()).is_err());
        }
        assert!(write_rate(7, 0, |_, _, _| Ok(1)).is_err());
        let error = write_rate(7, -1, |_, _, _| Err(io::Error::from_raw_os_error(50)));
        assert_eq!(error.unwrap_err().raw_os_error(), Some(50));
    }

    #[test]
    fn clock_response_preserves_generation_and_rejects_unknown_states() {
        let mut data = [0; 64];
        data[..4].copy_from_slice(&1u32.to_le_bytes());
        data[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        data[8..12].copy_from_slice(&10u32.to_le_bytes());
        data[16..24].copy_from_slice(&123_456_800u64.to_le_bytes());
        data[24..32].copy_from_slice(&123_456_789u64.to_le_bytes());
        data[32..36].copy_from_slice(&11u32.to_le_bytes());
        for phase in 0u32..=5 {
            data[12..16].copy_from_slice(&phase.to_le_bytes());
            let snapshot = parse_clock(&data).unwrap();
            assert_eq!(snapshot.generation, u32::MAX);
            assert_eq!(snapshot.phase, phase);
            assert_eq!(snapshot.real_hns, 123_456_800);
            assert_eq!(snapshot.virtual_hns, 123_456_789);
            assert_eq!(snapshot.offset_hns(), -11);
        }
        data[12..16].copy_from_slice(&6u32.to_le_bytes());
        assert!(parse_clock(&data).is_err());
        data[12..16].copy_from_slice(&3u32.to_le_bytes());
        data[8..12].copy_from_slice(&11u32.to_le_bytes());
        assert!(parse_clock(&data).is_err());
    }

    #[test]
    fn clock_offset_preserves_sign_across_the_full_timestamp_range() {
        let midpoint = 1u64 << 63;
        for (real_hns, virtual_hns, offset) in [
            (midpoint, midpoint, 0),
            (midpoint - 1, midpoint + 1, 2),
            (midpoint + 1, midpoint - 1, -2),
            (0, u64::MAX, i64::MAX),
            (u64::MAX, 0, i64::MIN),
        ] {
            let snapshot = ClockStatus {
                generation: 1,
                phase: 0,
                real_hns,
                virtual_hns,
            };
            assert_eq!(snapshot.offset_hns(), offset);
        }
    }

    #[test]
    fn power_loss_requires_negotiation_again() {
        let values = [3u32, 48000, 2, 16, 1, 0, 0, 2, 42, 0, 0, 1];
        let bytes: Vec<_> = values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let data = bytes.as_slice().try_into().unwrap();
        assert!(parse_status(data, 42, false).is_ok());
        assert_eq!(
            parse_status(data, 42, true).unwrap_err().kind(),
            io::ErrorKind::ConnectionReset
        );
    }

    #[test]
    fn status_requires_generation_aware_driver_and_preserves_wrap() {
        let mut values = [3u32, 48_000, 2, 16, 1, 480, 0, 0, 42, 0, 0, 1];
        let decode = |values: [u32; 12]| {
            let bytes: Vec<_> = values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect();
            parse_status(bytes.as_slice().try_into().unwrap(), 42, false)
        };
        for generation in [0, 1, u32::MAX] {
            values[7] = generation;
            assert_eq!(decode(values).unwrap(), [1, 480, 0, generation]);
        }
        values[0] = 1;
        assert!(decode(values).is_err());
        values[0] = 3;
        values[2] = 1;
        assert!(decode(values).is_err());
        values[2] = 2;
        values[8] = 43;
        assert!(decode(values).is_err());
        values[8] = 42;
        values[11] = 0;
        assert_eq!(
            decode(values).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
        values[11] = 1;
        values[10] = 2;
        assert!(decode(values).is_err());
    }
}
