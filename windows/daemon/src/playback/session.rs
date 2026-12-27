use super::protocol::*;
use super::{aac_protocol, codec::Mode, coordination};
use crate::driver::Driver;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::ERROR_REQ_NOT_ACCEP;

const NORMAL_FLUSH_MS: u16 = 200;

pub struct Session {
    driver: Driver,
    address: u64,
    generation: Option<u64>,
    flush_ms: u16,
    pub mode: Mode,
    pub eld_aus: usize,
    opened: Instant,
    media_packets: u64,
    last_request: u8,
    label: u8,
    seid: u8,
    state: StreamState,
    peer_ended: bool,
    // Keep the edge even when a START follows SUSPEND in the same poll.
    pub(super) peer_pause: Option<Instant>,
    pub(super) peer_start: Option<Instant>,
    source_caps: Vec<u8>,
    selected_config: Vec<u8>,
    cancel: Arc<AtomicBool>,
    closing: bool,
    interrupted: Box<dyn Fn() -> bool>,
    coordination: Option<coordination::Coordinator>,
    on_closed: Option<Box<dyn FnOnce(bool)>>,
    pub mtu: usize,
    pub bitrate: u32,
    pub variable: bool,
    pub delay_reporting: bool,
    pub gaming_supported: Option<bool>,
    // AVDTP reports use 100-microsecond units, not measured end-to-end latency.
    pub delay_report: Option<u16>,
    pub delay_serial: u64,
}

pub fn driver_ready(driver: &Driver, address: u64, intent: u64) -> io::Result<Option<u64>> {
    let mut owned = [0; 40];
    match driver.playback_ioctl(0x814, &3u32.to_le_bytes(), &mut owned) {
        Ok(size) => {
            if size != owned.len() { return Err(invalid("Invalid playback ownership response")); }
            owned_driver_ready(&owned, address, intent)?;
            return Ok(Some(intent));
        }
        Err(error) if matches!(error.raw_os_error(), Some(1 | 50 | 87)) => {}
        Err(error) => return Err(error),
    }
    let mut data = [0; 28];
    if driver.playback_ioctl(0x814, &[], &mut data)? != data.len()
        || u32::from_le_bytes(data[..4].try_into().unwrap()) != 1
        || u64::from_le_bytes(data[20..].try_into().unwrap()) != address
    {
        return Err(invalid("NTPods Bluetooth driver is unavailable"));
    }
    if data[4..12] != [0; 8] {
        return Err(invalid("A playback session is already open"));
    }
    Ok(None)
}

fn owned_driver_ready(data: &[u8], address: u64, intent: u64) -> io::Result<()> {
    if data.len() != 40
        || data[..4] != 3u32.to_le_bytes()
        || u64::from_le_bytes(data[20..28].try_into().unwrap()) != address
        || u64::from_le_bytes(data[32..40].try_into().unwrap()) != intent
        || intent == 0
    {
        return Err(invalid("Playback listener belongs to another request"));
    }
    let flags = u32::from_le_bytes(data[28..32].try_into().unwrap());
    if flags & !7 != 0
        || flags & 2 == 0
        || data[8..12] != [0; 4]
        || (data[4..8] != [0; 4] && flags & 1 == 0)
    {
        return Err(invalid("A playback session is already open"));
    }
    Ok(())
}

impl Session {
    pub fn open(
        driver: Driver,
        address: u64,
        generation: Option<u64>,
        mode: Mode,
        eld_aus: usize,
        bitrates: [ntpods_ipc::PlaybackBitrate; 2],
        cancel: Arc<AtomicBool>,
        interrupted: impl Fn() -> bool + 'static,
        on_mode: impl FnOnce(Mode),
        on_closed: impl FnOnce(bool) + 'static,
    ) -> io::Result<Self> {
        validate_eld_aus(eld_aus)?;
        let gaming_supported = super::capabilities::gaming_supported(address);
        let mut session = Self {
            driver,
            address,
            generation,
            flush_ms: NORMAL_FLUSH_MS,
            mode,
            eld_aus,
            opened: Instant::now(),
            media_packets: 0,
            last_request: 0,
            label: 0,
            seid: 0,
            state: StreamState::Idle,
            peer_ended: false,
            peer_pause: None,
            peer_start: None,
            source_caps: mode.source_configuration()[2..].to_vec(),
            selected_config: Vec::new(),
            cancel,
            closing: false,
            interrupted: Box::new(interrupted),
            coordination: None,
            on_closed: Some(Box::new(on_closed)),
            mtu: 0,
            bitrate: 0,
            variable: false,
            delay_reporting: false,
            gaming_supported,
            delay_report: None,
            delay_serial: 0,
        };
        open_signaling_with_retry(
            || session.open_channel(address, 0),
            |delay| {
                crate::log(&format!(
                    "playback signaling: initial channel rejected, retrying in {} ms",
                    delay.as_millis()
                ));
                let deadline = Instant::now() + delay;
                while Instant::now() < deadline {
                    session.check_cancelled()?;
                    thread::sleep(
                        Duration::from_millis(50)
                            .min(deadline.saturating_duration_since(Instant::now())),
                    );
                }
                session.check_cancelled()?;
                if !crate::bt::is_connected(address) {
                    return Err(io::Error::new(
                        io::ErrorKind::NotConnected,
                        "AirPods disconnected before playback could start",
                    ));
                }
                Ok(())
            },
        )
        .map_err(initial_signaling_error)?;
        let mut endpoints = sinks(&session.request(DISCOVER, &[])?)?.into_iter();
        let deadline = Instant::now() + Duration::from_secs(15);
        let selected = select_configuration(
            mode,
            bitrates,
            || loop {
                session.check_cancelled()?;
                let Some(seid) = endpoints.next() else {
                    return Ok(None);
                };
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Playback capability discovery timed out",
                    ));
                }
                let caps =
                    match discover_capabilities(|signal| session.request(signal, &[seid << 2])) {
                        Ok(caps) => caps,
                        Err(error) if request_not_supported(&error, GET_CAPABILITIES) => continue,
                        Err(error) => return Err(error),
                    };
                return Ok(Some((seid, caps)));
            },
            on_mode,
        )?;
        session.check_cancelled()?;
        session.mode = selected.mode;
        session.source_caps = selected.mode.source_configuration()[2..].to_vec();
        session.seid = selected.seid;
        session.selected_config = selected.config;
        session.bitrate = selected.bitrate;
        let mode = session.mode;
        let preference = bitrates[usize::from(mode == Mode::Eld)];
        session.variable = preference.variable;
        crate::log(&format!(
            "playback signaling: {} selected endpoint {}, {} bps",
            mode.name(),
            session.seid,
            session.bitrate
        ));
        session.configure()?;
        session.delay_reporting = selected.delay_reporting;
        session.request(OPEN, &[session.seid << 2])?;
        session.state = StreamState::Open;
        session.mtu = session.open_channel(address, 1)?;
        crate::log(&format!(
            "playback signaling: {} media channel opened, MTU {}",
            mode.name(),
            session.mtu
        ));
        if session.mtu < 48 {
            return Err(invalid("Media MTU is too small for the selected codec"));
        }
        if mode == Mode::Eld {
            let maximum = eld_bitrate_limit(session.mtu, session.eld_aus)?;
            if session.bitrate > maximum {
                if !preference.best_effort {
                    return Err(invalid("Media MTU is too small for this bitrate"));
                }
                session.bitrate = mode.bitrate(preference, maximum)?;
                let (request, config) =
                    eld_reconfiguration(session.seid, session.bitrate, session.delay_reporting);
                session.request(RECONFIGURE, &request)?;
                session.selected_config = config;
            }
        }
        Ok(session)
    }

    fn open_channel(&self, address: u64, channel: u32) -> io::Result<usize> {
        self.check_cancelled()?;
        let version = if self.generation.is_some() {
            3u32
        } else {
            1u32
        };
        let mut input = [
            version.to_le_bytes().as_slice(),
            channel.to_le_bytes().as_slice(),
            address.to_le_bytes().as_slice(),
        ]
        .concat();
        if let Some(generation) = self.generation {
            input.extend_from_slice(
                &(if channel == 0 {
                    u16::MAX as u32
                } else {
                    u32::from(NORMAL_FLUSH_MS)
                })
                .to_le_bytes(),
            );
            input.extend_from_slice(&generation.to_le_bytes());
        }
        let mut output = [0; 16];
        if self.driver.playback_ioctl(0x810, &input, &mut output)? != output.len()
            || output[..4] != version.to_le_bytes()
            || output[4..8] != channel.to_le_bytes()
        {
            return Err(invalid("Invalid playback channel response"));
        }
        Ok(u32::from_le_bytes(output[8..12].try_into().unwrap()) as usize)
    }

    fn open_media(&self, flush_ms: u16) -> io::Result<usize> {
        self.check_cancelled()?;
        let mut input = media_open_request(self.address, flush_ms)?;
        let version = if let Some(generation) = self.generation {
            input[..4].copy_from_slice(&3u32.to_le_bytes());
            input.extend_from_slice(&generation.to_le_bytes());
            3u32
        } else {
            2u32
        };
        let mut output = [0; 16];
        if self.driver.playback_ioctl(0x810, &input, &mut output)? != output.len()
            || output[..4] != version.to_le_bytes()
            || output[4..8] != 1u32.to_le_bytes()
        {
            return Err(invalid(
                "The Bluetooth driver does not support buffer trials",
            ));
        }
        Ok(u32::from_le_bytes(output[8..12].try_into().unwrap()) as usize)
    }

    pub fn check_flush_support(&self) -> io::Result<()> {
        let mut data = [0; 28];
        if self
            .driver
            .playback_ioctl(0x814, &2u32.to_le_bytes(), &mut data)?
            != data.len()
            || data[..4] != 2u32.to_le_bytes()
            || data[4..8] != 1u32.to_le_bytes()
            || data[8..12] != 1u32.to_le_bytes()
            || u64::from_le_bytes(data[20..].try_into().unwrap()) != self.address
        {
            return Err(invalid(
                "The Bluetooth driver does not support buffer trials on this stream",
            ));
        }
        Ok(())
    }

    pub fn reopen_media(&mut self, flush_ms: u16) -> io::Result<()> {
        media_open_request(self.address, flush_ms)?;
        if self.peer_pause.is_some() || (self.flush_ms == flush_ms && self.state == StreamState::Open) {
            return Ok(());
        }
        self.suspend()?;
        if self.peer_pause.is_some() { return Ok(()); }
        self.request(CLOSE, &[self.seid << 2])?;
        self.state = StreamState::Idle;
        let seid = self.seid;
        self.seid = 0;
        let close = self.close_input(1);
        if self.driver.playback_ioctl(0x811, &close, &mut [])? != 0 {
            return Err(invalid("Invalid media close response"));
        }
        self.delay_report = None;
        self.seid = seid;
        self.configure()?;
        self.request(OPEN, &[self.seid << 2])?;
        self.state = StreamState::Open;
        self.mtu = self.open_media(flush_ms)?;
        self.flush_ms = flush_ms;
        if self.mtu < 48
            || (self.mode == Mode::Eld && self.bitrate > eld_bitrate_limit(self.mtu, self.eld_aus)?)
        {
            return Err(invalid(
                "Reopened media MTU is too small for the selected bitrate",
            ));
        }
        crate::log(&format!(
            "playback media: reopened with {flush_ms} ms flush timeout"
        ));
        Ok(())
    }

    fn configure(&mut self) -> io::Result<()> {
        let config = self.selected_config.clone();
        if let Err(error) = self.request(SET_CONFIGURATION, &config) {
            // An explicit rejection gives us no ownership of the peer's endpoint.
            if error.kind() == io::ErrorKind::Unsupported {
                self.seid = 0;
            }
            return Err(error);
        }
        self.state = StreamState::Configured;
        Ok(())
    }

    pub fn restore_media_timeout(&mut self) -> io::Result<()> {
        if self.flush_ms != NORMAL_FLUSH_MS {
            self.reopen_media(NORMAL_FLUSH_MS)?;
        }
        Ok(())
    }

    pub(super) fn restore_after_phone(&mut self, ctx: &crate::Ctx) -> io::Result<bool> {
        let allowed = self.poll()?
            && self.coordination_allows_playback()
            && super::route_hold(ctx).is_none();
        self.check_cancelled()?;
        resume_retained_media(allowed, self.flush_ms, |timeout| {
            self.reopen_media(timeout)?;
            // A second peer SUSPEND can interrupt the reopen. Windows can
            // also request suspension while we wait for signaling responses.
            let drained = self.poll()?;
            self.check_cancelled()?;
            Ok(drained && self.coordination_allows_playback())
        })
    }

    fn send(&self, channel: u32, packet: &[u8]) -> io::Result<()> {
        let header = if self.generation.is_some() { 16 } else { 8 };
        let mut input = Vec::with_capacity(header + packet.len());
        input.extend_from_slice(
            &(if self.generation.is_some() {
                3u32
            } else {
                1u32
            })
            .to_le_bytes(),
        );
        input.extend_from_slice(&channel.to_le_bytes());
        if let Some(generation) = self.generation {
            input.extend_from_slice(&generation.to_le_bytes());
        }
        input.extend_from_slice(packet);
        self.driver.playback_ioctl(0x812, &input, &mut [])?;
        Ok(())
    }

    fn receive(&self, wait_ms: u32) -> io::Result<Vec<u8>> {
        let mut input = vec![];
        input.extend_from_slice(
            &(if self.generation.is_some() {
                3u32
            } else {
                1u32
            })
            .to_le_bytes(),
        );
        input.extend_from_slice(&0u32.to_le_bytes());
        if let Some(generation) = self.generation {
            input.extend_from_slice(&generation.to_le_bytes());
        }
        input.extend_from_slice(&wait_ms.to_le_bytes());
        let mut output = vec![0; 8192];
        let size = self.driver.playback_ioctl(0x813, &input, &mut output)?;
        output.truncate(size);
        Ok(output)
    }

    fn close_input(&self, channel: u32) -> Vec<u8> {
        if let Some(generation) = self.generation {
            [
                3u32.to_le_bytes().as_slice(),
                channel.to_le_bytes().as_slice(),
                generation.to_le_bytes().as_slice(),
            ]
            .concat()
        } else if channel == 1 {
            [2u32.to_le_bytes(), 1u32.to_le_bytes()].concat()
        } else {
            vec![]
        }
    }

    fn request(&mut self, signal: u8, payload: &[u8]) -> io::Result<Vec<u8>> {
        self.last_request = signal;
        let started = Instant::now();
        let mut send_elapsed = Duration::ZERO;
        let mut response_elapsed = Duration::ZERO;
        let result = (|| {
            self.check_cancelled()?;
            self.label = (self.label + 1) & 15;
            let sending = Instant::now();
            let sent = self.send(0, &command(self.label, signal, payload));
            send_elapsed = sending.elapsed();
            sent?;
            let waiting = Instant::now();
            let response = self.wait_response(signal);
            response_elapsed = waiting.elapsed();
            response
        })();
        crate::log(&format!(
            "playback signaling: {} {} {}, state {:?}, {} ms, send_us={}, response_wait_us={}",
            self.mode.name(),
            signal_name(signal),
            if result.is_ok() { "accepted" } else { "failed" },
            self.state,
            started.elapsed().as_millis(),
            send_elapsed.as_micros(),
            response_elapsed.as_micros()
        ));
        result
    }

    fn wait_response(&mut self, signal: u8) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            self.check_cancelled()?;
            let reply = self.receive(100)?;
            if reply.is_empty() {
                continue;
            }
            if self.peer_command(&reply)? {
                continue;
            }
            if let Some(payload) = response(&reply, self.label, signal)? {
                return Ok(payload.to_vec());
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "AirPods did not acknowledge the playback request",
        ))
    }

    pub(super) fn check_cancelled(&self) -> io::Result<()> {
        if !self.closing && (self.cancel.load(Ordering::Acquire) || (self.interrupted)()) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Playback selection changed",
            ))
        } else {
            Ok(())
        }
    }

    fn peer_command(&mut self, packet: &[u8]) -> io::Result<bool> {
        let received = Instant::now();
        let caps = if packet.get(1) == Some(&GET_CONFIGURATION) {
            self.selected_config.get(2..).unwrap_or_default()
        } else {
            &self.source_caps
        };
        let Some((reply, action)) =
            peer_response(packet, self.state, caps, self.delay_reporting, || {
                if self.closing {
                    return Ok(false);
                }
                // START can arrive during a response wait or before poll() reaches
                // the Windows query. Check the latest policy before accepting it.
                let Some(coordinator) = &mut self.coordination else {
                    return Ok(true);
                };
                coordinator.poll(&self.driver)?;
                Ok(coordinator.allows_playback())
            })?
        else {
            return Ok(false);
        };
        crate::log(&format!(
            "playback signaling: {} peer {} ({:#04x}), endpoint {:?}, state {:?}, action {:?}, last request {}, {} media packets, {} ms since open",
            self.mode.name(), signal_name(packet[1]), packet[1],
            packet.get(2).map(|seid| seid >> 2), self.state, action,
            signal_name(self.last_request), self.media_packets, self.opened.elapsed().as_millis()
        ));
        self.send(0, &reply)?;
        match action {
            PeerAction::None => {}
            PeerAction::Start => {
                // A peer START does not establish that Windows is producing PCM.
                self.state = StreamState::Streaming;
                self.peer_start = Some(received);
            }
            PeerAction::Suspend => {
                self.state = StreamState::Open;
                self.peer_start = None;
                self.peer_pause = Some(Instant::now());
            }
            PeerAction::Close => {
                self.state = StreamState::Idle;
                self.peer_ended = true;
                self.delay_reporting = false;
                self.delay_report = None;
            }
            PeerAction::DelayReport(delay) => {
                if self.delay_report != Some(delay) {
                    crate::log(&format!(
                        "playback signaling: {} earbud-reported delay {}.{} ms",
                        self.mode.name(),
                        delay / 10,
                        delay % 10
                    ));
                }
                self.delay_report = Some(delay);
                self.delay_serial = self.delay_serial.wrapping_add(1);
            }
        }
        if action == PeerAction::Close {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "AirPods ended playback",
            ));
        }
        Ok(true)
    }

    pub fn poll(&mut self) -> io::Result<bool> {
        let drained = drain_signaling(|| {
            self.check_cancelled()?;
            let data = self.receive(1)?;
            if data.is_empty() {
                return Ok(false);
            }
            self.peer_command(&data)?;
            Ok(true)
        })?;
        if let Some(coordinator) = &mut self.coordination {
            coordinator.poll(&self.driver)?;
        }
        Ok(drained)
    }

    pub fn enable_coordination(&mut self) -> io::Result<()> {
        self.check_cancelled()?;
        self.coordination = coordination::Coordinator::enable(&self.driver)?;
        crate::log(if self.coordination.is_some() {
            "playback: Windows Bluetooth profile coordination enabled"
        } else {
            "playback: Windows Bluetooth profile coordination unavailable"
        });
        self.check_cancelled()
    }

    pub fn coordination_request(&self) -> Option<coordination::Request> {
        self.coordination.as_ref()?.pending()
    }

    pub fn coordination_suspended(&self) -> bool {
        self.coordination
            .as_ref()
            .is_some_and(|coordinator| coordinator.suspended())
    }

    pub fn coordination_allows_playback(&self) -> bool {
        self.peer_pause.is_none() && self.coordination
            .as_ref()
            .is_none_or(|coordinator| coordinator.allows_playback())
    }

    pub(super) fn peer_started(&self) -> bool {
        self.state == StreamState::Streaming
    }

    pub(super) fn has_sent_media(&self) -> bool {
        self.media_packets != 0
    }

    // Only resume a previously used, still-open stream. A matched rejection
    // leaves it parked. A transport error has an unknown outcome and must
    // follow normal error handling rather than replaying START.
    pub(super) fn try_return_start(&mut self, ready: impl FnOnce() -> io::Result<bool>) -> io::Result<bool> {
        if !self.has_sent_media() || !self.poll()? || self.state != StreamState::Open
            || self.coordination_request().is_some() || !self.coordination_allows_playback()
            || !ready()?
        {
            return Ok(false);
        }
        match self.request(START, &[self.seid << 2]) {
            Err(error) if rejected(&error, START) => return Ok(false),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        Ok(finish_start(&mut self.state, self.peer_pause))
    }

    pub(super) fn route_control(&self, data: &[u8]) -> io::Result<()> {
        self.check_cancelled()?;
        self.driver.send_playback_control(data)
    }

    pub fn report_coordination(
        &mut self,
        applied_policy_suspended: bool,
        producer_playing: bool,
        acknowledge: u32,
    ) -> io::Result<()> {
        if let Some(coordinator) = &mut self.coordination {
            coordinator.report(
                &self.driver,
                applied_policy_suspended,
                producer_playing,
                acknowledge,
            )?;
        }
        Ok(())
    }

    pub fn media(&mut self, packet: &[u8]) -> io::Result<()> {
        self.check_cancelled()?;
        self.send(1, packet)?;
        self.media_packets += 1;
        if self.mode == Mode::Eld && self.media_packets <= 3 {
            crate::log(&format!(
                "playback media: AAC-ELD packet {}, {} bytes, RTP {:02x?}",
                self.media_packets,
                packet.len(),
                packet.get(..12).unwrap_or_default()
            ));
        }
        Ok(())
    }

    // A local stall never authorizes taking ownership, changing media settings,
    // or overriding a peer/Windows suspension. Poll again after blocking work.
    pub(super) fn ready_for_reprime_with_flush(
        &mut self,
        expected: StreamState,
        expected_flush_ms: u16,
    ) -> io::Result<bool> {
        if !reusable_media(
            self.mode,
            self.generation,
            self.media_packets,
            self.flush_ms,
            expected_flush_ms,
        ) || (expected_flush_ms == 60 && !self.delay_reporting)
            || self.closing
            || self.peer_ended
            || !self.poll()?
        {
            return Ok(false);
        }
        self.check_cancelled()?;
        Ok(self.state == expected
            && self.coordination_request().is_none()
            && self.coordination_allows_playback())
    }

    pub fn suspend(&mut self) -> io::Result<()> {
        if self.state == StreamState::Streaming {
            let reply = self.request(SUSPEND, &[self.seid << 2]);
            finish_suspend(reply, self.state, self.peer_pause)?;
            self.state = StreamState::Open;
        }
        Ok(())
    }

    pub(super) fn check_route(&mut self, ctx: &crate::Ctx) -> io::Result<bool> {
        if let Some(since) = pause_for_route(ctx, self.peer_pause, || self.suspend())? {
            // A real peer SUSPEND can arrive during our request.
            self.peer_pause.get_or_insert(since);
            return Ok(false);
        }
        Ok(true)
    }

    pub fn start(&mut self, ctx: &crate::Ctx) -> io::Result<bool> {
        if !self.check_route(ctx)? {
            return Ok(false);
        }
        let started = start_if_needed(self.state, self.coordination_allows_playback(), || {
            self.request(START, &[self.seid << 2]).map(|_| ())
        })?;
        if started && finish_start(&mut self.state, self.peer_pause) {
            // The control reader can report a handoff while START is in flight.
            return self.check_route(ctx);
        }
        Ok(false)
    }
}

fn finish_start(state: &mut StreamState, peer_pause: Option<Instant>) -> bool {
    // A peer START and SUSPEND can both precede our START reply. Preserve
    // the peer's last state until the playback loop handles the pause.
    if peer_pause.is_some() {
        return false;
    }
    *state = StreamState::Streaming;
    true
}

fn pause_for_route(
    ctx: &crate::Ctx,
    pending: Option<Instant>,
    suspend: impl FnOnce() -> io::Result<()>,
) -> io::Result<Option<Instant>> {
    if pending.is_some() {
        return Ok(pending);
    }
    let hold = super::route_hold(ctx);
    if hold.is_some() {
        suspend()?;
    }
    Ok(hold)
}

fn finish_suspend(
    reply: io::Result<Vec<u8>>,
    state: StreamState,
    peer_pause: Option<Instant>,
) -> io::Result<()> {
    match reply {
        Ok(_) => Ok(()),
        // The peer already paused us and can reject our crossed request.
        Err(error) if state == StreamState::Open && peer_pause.is_some()
            && rejected(&error, SUSPEND) => Ok(()),
        Err(error) => Err(error),
    }
}

fn reusable_media(
    mode: Mode,
    generation: Option<u64>,
    media_packets: u64,
    flush_ms: u16,
    expected_flush_ms: u16,
) -> bool {
    mode == Mode::Eld
        && generation.is_some_and(|intent| intent != 0)
        && media_packets != 0
        && matches!(expected_flush_ms, 60 | 200)
        && flush_ms == expected_flush_ms
}

// Bound signaling work so a busy peer cannot starve media; true means an empty read was observed.
fn drain_signaling(mut receive_one: impl FnMut() -> io::Result<bool>) -> io::Result<bool> {
    for _ in 0..8 {
        if !receive_one()? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn media_open_request(address: u64, flush_ms: u16) -> io::Result<Vec<u8>> {
    if address == 0
        || address > 0xffff_ffff_ffff
        || ![60, 80, 100, 120, 140, 150, 200, 300].contains(&flush_ms)
    {
        return Err(invalid("Invalid media flush timeout or device address"));
    }
    Ok([
        2u32.to_le_bytes().as_slice(),
        1u32.to_le_bytes().as_slice(),
        address.to_le_bytes().as_slice(),
        u32::from(flush_ms).to_le_bytes().as_slice(),
    ]
    .concat())
}

fn signal_name(signal: u8) -> &'static str {
    match signal {
        DISCOVER => "DISCOVER",
        GET_CAPABILITIES => "GET_CAPABILITIES",
        SET_CONFIGURATION => "SET_CONFIGURATION",
        GET_CONFIGURATION => "GET_CONFIGURATION",
        RECONFIGURE => "RECONFIGURE",
        OPEN => "OPEN",
        START => "START",
        CLOSE => "CLOSE",
        SUSPEND => "SUSPEND",
        ABORT => "ABORT",
        GET_ALL_CAPABILITIES => "GET_ALL_CAPABILITIES",
        DELAY_REPORT => "DELAY_REPORT",
        _ => "UNKNOWN",
    }
}

#[derive(Debug)]
struct Configuration {
    mode: Mode,
    seid: u8,
    config: Vec<u8>,
    bitrate: u32,
    delay_reporting: bool,
}

fn discover_capabilities(
    mut request: impl FnMut(u8) -> io::Result<Vec<u8>>,
) -> io::Result<Vec<u8>> {
    match request(GET_ALL_CAPABILITIES) {
        Err(error) if request_not_supported(&error, GET_ALL_CAPABILITIES) => {
            request(GET_CAPABILITIES)
        }
        result => result,
    }
}

fn with_delay_reporting(mut config: Vec<u8>, delay_reporting: bool) -> Vec<u8> {
    if delay_reporting {
        config.extend_from_slice(&[DELAY_REPORTING, 0]);
    }
    config
}

fn eld_reconfiguration(seid: u8, bitrate: u32, delay_reporting: bool) -> (Vec<u8>, Vec<u8>) {
    let config = configuration_at(seid, bitrate);
    // RECONFIGURE changes the codec; the negotiated reporting capability stays in GET_CONFIGURATION.
    let mut request = vec![seid << 2];
    request.extend_from_slice(&config[4..]);
    (request, with_delay_reporting(config, delay_reporting))
}

fn select_configuration(
    requested: Mode,
    bitrates: [ntpods_ipc::PlaybackBitrate; 2],
    mut next: impl FnMut() -> io::Result<Option<(u8, Vec<u8>)>>,
    on_mode: impl FnOnce(Mode),
) -> io::Result<Configuration> {
    let mut fallback = Vec::new();
    let mut eld_offered = false;
    let mut aac_offered = false;
    while let Some((seid, caps)) = next()? {
        let delay_reporting = supports_delay_reporting(&caps)?;
        let selected = match requested {
            Mode::Aac => {
                aac_offered |=
                    aac_protocol::select_codec_at(&caps, ntpods_ipc::PlaybackBitrate::default())?
                        .is_some();
                aac_protocol::select_codec_at(&caps, bitrates[0])?
                    .map(|(codec, bitrate)| (aac_protocol::configuration(seid, codec), bitrate))
            }
            Mode::Eld => {
                eld_offered |=
                    select_apple_eld(&caps, ntpods_ipc::PlaybackBitrate::default())?.is_some();
                let selected = select_apple_eld(&caps, bitrates[1])?
                    .map(|bitrate| (configuration_at(seid, bitrate), bitrate));
                if selected.is_none() {
                    fallback.push((seid, caps));
                }
                selected
            }
        };
        if let Some((config, bitrate)) = selected {
            on_mode(requested);
            return Ok(Configuration {
                mode: requested,
                seid,
                config: with_delay_reporting(config, delay_reporting),
                bitrate,
                delay_reporting,
            });
        }
    }
    if requested == Mode::Eld {
        if eld_offered {
            on_mode(Mode::Eld);
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The AirPods cannot use this AAC-ELD bitrate.",
            ));
        }
        // Fall back only after all endpoints were checked, before configuring any of them.
        for (seid, caps) in fallback {
            aac_offered |=
                aac_protocol::select_codec_at(&caps, ntpods_ipc::PlaybackBitrate::default())?
                    .is_some();
            if let Some((codec, bitrate)) = aac_protocol::select_codec_at(&caps, bitrates[0])? {
                let delay_reporting = supports_delay_reporting(&caps)?;
                on_mode(Mode::Aac);
                return Ok(Configuration {
                    mode: Mode::Aac,
                    seid,
                    config: with_delay_reporting(
                        aac_protocol::configuration(seid, codec),
                        delay_reporting,
                    ),
                    bitrate,
                    delay_reporting,
                });
            }
        }
    }
    if aac_offered {
        on_mode(Mode::Aac);
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The AirPods cannot use this AAC bitrate.",
        ));
    }
    Err(invalid(&format!(
        "AirPods did not offer {} stereo",
        requested.name()
    )))
}

fn eld_bitrate_limit(mtu: usize, aus: usize) -> io::Result<u32> {
    validate_eld_aus(aus)?;
    // CBR may use one padding byte per access unit.
    let au_budget = mtu.saturating_sub(12 + 4 * aus) / aus;
    Ok(au_budget.saturating_sub(1).min(320) as u32 * 800)
}

#[derive(Debug)]
struct InitialSignalingRejected(io::Error);

impl std::fmt::Display for InitialSignalingRejected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Initial playback channel was rejected: {}",
            self.0
        )
    }
}

impl std::error::Error for InitialSignalingRejected {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

fn initial_signaling_error(error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(ERROR_REQ_NOT_ACCEP as i32) {
        io::Error::other(InitialSignalingRejected(error))
    } else {
        error
    }
}

pub fn initial_signaling_rejected(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|error| error.is::<InitialSignalingRejected>())
}

fn open_signaling_with_retry(
    mut open: impl FnMut() -> io::Result<usize>,
    mut wait: impl FnMut(Duration) -> io::Result<()>,
) -> io::Result<usize> {
    // Exhaust short retries before asking the control owner for one full session repair.
    let mut retries = 0;
    loop {
        match open() {
            Err(error)
                if error.raw_os_error() == Some(ERROR_REQ_NOT_ACCEP as i32) && retries < 2 =>
            {
                retries += 1;
                wait(Duration::from_secs(retries))?;
            }
            result => return result,
        }
    }
}

fn start_if_needed(
    state: StreamState,
    allowed: bool,
    request: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    if !allowed {
        return Ok(false);
    }
    match state {
        StreamState::Streaming => Ok(true),
        StreamState::Open => request().map(|()| true),
        _ => Err(invalid("Playback stream is not open")),
    }
}

fn resume_retained_media(
    allowed: bool,
    flush_ms: u16,
    reopen: impl FnOnce(u16) -> io::Result<bool>,
) -> io::Result<bool> {
    if !allowed || flush_ms == NORMAL_FLUSH_MS {
        return Ok(allowed);
    }
    reopen(NORMAL_FLUSH_MS)
}

impl Drop for Session {
    fn drop(&mut self) {
        self.closing = true;
        let _ = self.suspend();
        let mut closed = true;
        if let Some(coordinator) = self.coordination.take() {
            // V3 close disarms and drains coordination with channel ownership.
            // A control disconnect may already have performed that same close.
            if let Err(error) = if self.generation.is_none() {
                coordinator.disable(&self.driver)
            } else {
                Ok(())
            } {
                closed = false;
                crate::log(&format!(
                    "playback: profile coordination cleanup failed: {error}"
                ));
            }
        }
        if self.seid != 0 && !self.peer_ended {
            let signal = if matches!(self.state, StreamState::Open | StreamState::Streaming) {
                CLOSE
            } else {
                ABORT
            };
            let _ = self.request(signal, &[self.seid << 2]);
        }
        if let Err(error) = self
            .driver
            .playback_ioctl(0x811, &self.close_input(2), &mut [])
        {
            closed = false;
            crate::log(&format!("playback: channel cleanup failed: {error}"));
        }
        if let Some(on_closed) = self.on_closed.take() {
            on_closed(closed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ntpods_ipc::PlaybackBitrate;

    #[test]
    fn phone_return_restores_game_and_trial_timeouts_before_releasing_audio() {
        use super::super::phone_return::{Action, Hold, Route};

        let now = Instant::now();
        let mut phone = Hold::new(now);
        // Capture demand leaves no playback producer to run prepare().
        let route = Route::default();
        assert_eq!(phone.step(now, route, None, false), Action::Wait);
        let peer_started = phone.step(now, route, None, true) == Action::Resume;
        for flush in [60, 80, 100, 120, 140] {
            let mut restored = None;
            let ready = resume_retained_media(peer_started, flush, |timeout| {
                restored = Some(timeout);
                Ok(true)
            })
            .unwrap();
            assert!(ready);
            assert_eq!(restored, Some(200));
        }
        assert!(resume_retained_media(true, 200, |_| panic!("already restored")).unwrap());
    }

    #[test]
    fn a_new_suspension_or_failed_reopen_keeps_phone_return_blocked() {
        for flush in [60, 200] {
            assert!(!resume_retained_media(false, flush, |_| panic!("still suspended")).unwrap());
        }
        assert!(!resume_retained_media(true, 60, |_| Ok(false)).unwrap());
        let error =
            resume_retained_media(true, 60, |_| Err(io::ErrorKind::TimedOut.into())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn recovery_requires_an_owned_active_eld_channel_with_the_expected_flush() {
        for (flush, mismatch) in [(60, 200), (200, 60)] {
            assert!(reusable_media(Mode::Eld, Some(7), 1, flush, flush));
            for generation in [None, Some(0)] {
                assert!(!reusable_media(Mode::Eld, generation, 1, flush, flush));
            }
            assert!(!reusable_media(Mode::Aac, Some(7), 1, flush, flush));
            assert!(!reusable_media(Mode::Eld, Some(7), 0, flush, flush));
            assert!(!reusable_media(Mode::Eld, Some(7), 1, flush, mismatch));
        }
        for flush in [15, 30, 80, 100, 120, 140, 150, 300] {
            assert!(!reusable_media(Mode::Eld, Some(7), 1, flush, flush));
        }
    }

    #[test]
    fn readiness_adopts_only_current_unclaimed_signaling() {
        let mut data = [0; 40];
        data[..4].copy_from_slice(&3u32.to_le_bytes());
        data[20..28].copy_from_slice(&42u64.to_le_bytes());
        data[32..40].copy_from_slice(&7u64.to_le_bytes());
        for (signaling, media, flags, allowed) in [
            (0u32, 0u32, 2u32, true),
            (0, 0, 6, true),
            (1, 0, 3, true),
            (1, 0, 2, false),
            (1, 1, 3, false),
            (0, 0, 0, false),
            (1, 0, 11, false),
        ] {
            data[4..8].copy_from_slice(&signaling.to_le_bytes());
            data[8..12].copy_from_slice(&media.to_le_bytes());
            data[28..32].copy_from_slice(&flags.to_le_bytes());
            assert_eq!(owned_driver_ready(&data, 42, 7).is_ok(), allowed);
            assert!(owned_driver_ready(&data, 43, 7).is_err());
            assert!(owned_driver_ready(&data, 42, 8).is_err());
        }
    }

    #[test]
    fn signaling_drain_requires_an_empty_read_and_bounds_busy_peers() {
        for packets in 0..=9 {
            let mut reads = 0;
            let drained = drain_signaling(|| {
                reads += 1;
                Ok(reads <= packets)
            })
            .unwrap();
            assert_eq!(drained, packets < 8);
            assert_eq!(reads, (packets + 1).min(8));
        }
        for kind in [io::ErrorKind::Interrupted, io::ErrorKind::ConnectionAborted] {
            let mut reads = 0;
            let error = drain_signaling(|| {
                reads += 1;
                if reads == 2 {
                    Err(io::Error::from(kind))
                } else {
                    Ok(true)
                }
            })
            .unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(reads, 2);
        }
    }

    #[test]
    fn media_options_preserve_the_versioned_packed_driver_layout() {
        let address = 0x1234_5678_9abc;
        let request = media_open_request(address, 60).unwrap();
        assert_eq!(request.len(), 20);
        assert_eq!(&request[..8], &[2, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&request[8..16], &address.to_le_bytes());
        assert_eq!(&request[16..], &[60, 0, 0, 0]);
        for timeout in [0, 30, 59, 61, 500, u16::MAX] {
            assert!(media_open_request(address, timeout).is_err());
        }
        for address in [0, 0x1_0000_0000_0000, u64::MAX] {
            assert!(media_open_request(address, 200).is_err());
        }
    }

    fn select_configuration(
        requested: Mode,
        bitrates: [PlaybackBitrate; 2],
        next: impl FnMut() -> io::Result<Option<(u8, Vec<u8>)>>,
    ) -> io::Result<Configuration> {
        super::select_configuration(requested, bitrates, next, |_| {})
    }

    fn aac_caps() -> Vec<u8> {
        aac_protocol::configuration(1, aac_protocol::AAC_CAPABILITIES)[2..].to_vec()
    }

    #[test]
    fn capability_discovery_falls_back_only_for_explicit_unsupported_replies() {
        for packet in [
            vec![0x31, GET_ALL_CAPABILITIES],
            vec![0x33, GET_ALL_CAPABILITIES, 0x19],
        ] {
            let mut signals = Vec::new();
            let caps = discover_capabilities(|signal| {
                signals.push(signal);
                if signal == GET_ALL_CAPABILITIES {
                    response(&packet, 3, signal).map(|_| unreachable!())
                } else {
                    Ok(aac_caps())
                }
            })
            .unwrap();
            assert_eq!(caps, aac_caps());
            assert_eq!(signals, [GET_ALL_CAPABILITIES, GET_CAPABILITIES]);
        }
        for error in [
            response(&[0x33, GET_ALL_CAPABILITIES, 0x31], 3, GET_ALL_CAPABILITIES).unwrap_err(),
            response(&[0x33, GET_ALL_CAPABILITIES, 0x12], 3, GET_ALL_CAPABILITIES).unwrap_err(),
            response(&[0x31, GET_ALL_CAPABILITIES, 0], 3, GET_ALL_CAPABILITIES).unwrap_err(),
            response(&[0x33, GET_CAPABILITIES, 0x19], 3, GET_CAPABILITIES).unwrap_err(),
            io::Error::from(io::ErrorKind::TimedOut),
            io::Error::from(io::ErrorKind::NotConnected),
            io::Error::from(io::ErrorKind::Interrupted),
            io::Error::from(io::ErrorKind::Unsupported),
        ] {
            let mut error = Some(error);
            assert!(discover_capabilities(|signal| {
                assert_eq!(signal, GET_ALL_CAPABILITIES);
                Err(error.take().expect("must not fall back"))
            })
            .is_err());
        }
        let mut calls = 0;
        assert_eq!(
            discover_capabilities(|signal| {
                calls += 1;
                assert_eq!(signal, GET_ALL_CAPABILITIES);
                Ok(aac_caps())
            })
            .unwrap(),
            aac_caps()
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn delay_reporting_follows_the_selected_endpoint_and_survives_reconfiguration() {
        for (requested, offered, actual) in [
            (Mode::Aac, Mode::Aac, Mode::Aac),
            (Mode::Eld, Mode::Eld, Mode::Eld),
            (Mode::Eld, Mode::Aac, Mode::Aac),
        ] {
            for reporting in [false, true] {
                let caps =
                    with_delay_reporting(offered.source_configuration()[2..].to_vec(), reporting);
                let mut endpoints = vec![(3, caps)].into_iter();
                let selected =
                    select_configuration(requested, [PlaybackBitrate::default(); 2], || {
                        Ok(endpoints.next())
                    })
                    .unwrap();
                assert_eq!(selected.mode, actual);
                assert_eq!(selected.delay_reporting, reporting);
                assert_eq!(
                    supports_delay_reporting(&selected.config[2..]).unwrap(),
                    reporting
                );
                let (request, config) = eld_reconfiguration(3, 192_000, reporting);
                assert_eq!(request[0], 3 << 2);
                assert_eq!(request[1], 7);
                assert!(!supports_delay_reporting(&request[1..]).unwrap());
                assert_eq!(supports_delay_reporting(&config[2..]).unwrap(), reporting);
                assert_eq!(
                    select_apple_eld(&config[2..], PlaybackBitrate::default()).unwrap(),
                    Some(192_000)
                );
            }
        }
        // A capability on the fallback endpoint must not enable it on a different selected endpoint.
        let mut endpoints = vec![
            (1, with_delay_reporting(aac_caps(), true)),
            (2, configuration(2)[2..].to_vec()),
        ]
        .into_iter();
        let selected = select_configuration(Mode::Eld, [PlaybackBitrate::default(); 2], || {
            Ok(endpoints.next())
        })
        .unwrap();
        assert_eq!(selected.seid, 2);
        assert!(!selected.delay_reporting);
    }

    #[test]
    fn delay_report_during_open_wait_does_not_complete_the_open_request() {
        let no_start = || panic!("OPEN negotiation must not query START permission");
        let report = command(3, DELAY_REPORT, &[4, 0x05, 0xdd]);
        let (reply, action) = peer_response(&report, StreamState::Configured, &[], true, no_start)
            .unwrap()
            .unwrap();
        assert_eq!(reply, [0x32, DELAY_REPORT]);
        assert_eq!(action, PeerAction::DelayReport(1501));
        assert_eq!(response(&report, 3, OPEN).unwrap(), None);
        assert!(
            peer_response(&[0x32, OPEN], StreamState::Configured, &[], true, no_start)
                .unwrap()
                .is_none()
        );
        assert_eq!(response(&[0x32, OPEN], 3, OPEN).unwrap(), Some(&[][..]));
    }

    #[test]
    fn variable_profile_negotiates_its_peak_and_keeps_aac_fallback_constant() {
        let preferences = [
            PlaybackBitrate::default(),
            PlaybackBitrate {
                variable: true,
                ..PlaybackBitrate::default()
            },
        ];
        let mut caps = vec![(1, aac_caps()), (2, configuration(2)[2..].to_vec())].into_iter();
        let selected = select_configuration(Mode::Eld, preferences, || Ok(caps.next())).unwrap();
        assert_eq!(selected.mode, Mode::Eld);
        assert_eq!(selected.bitrate, 256_000);
        assert_eq!(selected.config, configuration_at(2, 256_000));

        let mut caps = vec![
            (1, aac_caps()),
            (2, configuration_at(2, 192_000)[2..].to_vec()),
        ]
        .into_iter();
        assert_eq!(
            select_configuration(Mode::Eld, preferences, || Ok(caps.next()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        let mut caps = vec![(1, aac_caps())].into_iter();
        let fallback = select_configuration(Mode::Eld, preferences, || Ok(caps.next())).unwrap();
        assert_eq!(fallback.mode, Mode::Aac);
        assert!(!preferences[0].variable);
        assert_eq!(fallback.bitrate, 512_000);

        for (aus, sufficient_mtu) in [(1, 337), (2, 662), (3, 987)] {
            for mtu in [48, sufficient_mtu - 1] {
                assert!(Mode::Eld
                    .bitrate(preferences[1], eld_bitrate_limit(mtu, aus).unwrap())
                    .is_err());
            }
            assert_eq!(
                Mode::Eld
                    .bitrate(
                        preferences[1],
                        eld_bitrate_limit(sufficient_mtu, aus).unwrap()
                    )
                    .unwrap(),
                256_000
            );
        }
    }

    #[test]
    fn eld_takes_precedence_and_fallback_uses_the_aac_preference() {
        let requested = Mode::Eld;
        let preferences = [
            PlaybackBitrate {
                variable: false,
                best_effort: false,
                kbps: 129,
            },
            PlaybackBitrate::default(),
        ];
        let mut caps = vec![(3, aac_caps())].into_iter();
        let selected = select_configuration(requested, preferences, || Ok(caps.next())).unwrap();
        assert_eq!(selected.mode, Mode::Aac);
        assert_eq!(selected.seid, 3);
        assert_eq!(selected.bitrate, 129000);
        assert_eq!(selected.config[0], 3 << 2);
        assert_eq!(&selected.config[6..8], &[0, 2]);

        let mut caps = vec![(1, aac_caps()), (2, configuration(2)[2..].to_vec())].into_iter();
        let selected = select_configuration(requested, preferences, || Ok(caps.next())).unwrap();
        assert_eq!(selected.mode, Mode::Eld);
        assert_eq!(selected.seid, 2);
        assert_eq!(selected.bitrate, 256000);
    }

    #[test]
    fn unsupported_eld_profile_can_fall_back_but_a_manual_bitrate_cannot() {
        let mut unsupported = configuration(2);
        unsupported[17] = 4; // Apple codec without the implemented 48 kHz profile.
        for eld in [
            unsupported[2..].to_vec(),
            configuration_at(2, 96000)[2..].to_vec(),
        ] {
            let mut caps = vec![(1, aac_caps()), (2, eld)].into_iter();
            let selected = select_configuration(Mode::Eld, [PlaybackBitrate::default(); 2], || {
                Ok(caps.next())
            })
            .unwrap();
            assert_eq!(selected.mode, Mode::Aac);
            assert_eq!(selected.bitrate, 512000);
        }
        let mut caps = vec![
            (1, aac_caps()),
            (2, configuration_at(2, 192000)[2..].to_vec()),
        ]
        .into_iter();
        let preferences = [
            PlaybackBitrate::default(),
            PlaybackBitrate {
                variable: false,
                best_effort: false,
                kbps: 256,
            },
        ];
        let error = select_configuration(Mode::Eld, preferences, || Ok(caps.next())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(error.to_string().contains("bitrate"));
    }

    #[test]
    fn fallback_does_not_hide_bad_capabilities_or_discovery_errors() {
        let mut malformed_aac = aac_caps();
        malformed_aac[3] = 7;
        malformed_aac.pop();
        for invalid_caps in [vec![7, 16, 0, 0xff], malformed_aac] {
            let mut caps = vec![(1, invalid_caps)].into_iter();
            assert_eq!(
                select_configuration(Mode::Eld, [PlaybackBitrate::default(); 2], || Ok(
                    caps.next()
                ))
                .unwrap_err()
                .kind(),
                io::ErrorKind::InvalidData
            );
        }
        for kind in [
            io::ErrorKind::Interrupted,
            io::ErrorKind::NotConnected,
            io::ErrorKind::TimedOut,
        ] {
            let mut candidate = Some((1, aac_caps()));
            let error = super::select_configuration(
                Mode::Eld,
                [PlaybackBitrate::default(); 2],
                || {
                    candidate
                        .take()
                        .map_or_else(|| Err(io::Error::from(kind)), |caps| Ok(Some(caps)))
                },
                |_| panic!("failed discovery must not select a codec"),
            )
            .unwrap_err();
            assert_eq!(error.kind(), kind);
        }
    }

    #[test]
    fn aac_never_falls_forward_to_eld_and_fallback_obeys_aac_bitrate_limits() {
        let mut caps = vec![(2, configuration(2)[2..].to_vec())].into_iter();
        assert!(
            select_configuration(Mode::Aac, [PlaybackBitrate::default(); 2], || Ok(
                caps.next()
            ))
            .is_err()
        );
        let mut aac = aac_caps();
        let end = aac.len();
        aac[end - 3..].copy_from_slice(&[0x01, 0xf4, 0]); // 128 kbps ceiling.
        let mut preferences = [
            PlaybackBitrate {
                variable: false,
                best_effort: false,
                kbps: 129,
            },
            PlaybackBitrate::default(),
        ];
        for requested in [Mode::Aac, Mode::Eld] {
            let mut attempted = requested;
            let mut caps = vec![(1, aac.clone())].into_iter();
            let error = super::select_configuration(
                requested,
                preferences,
                || Ok(caps.next()),
                |mode| attempted = mode,
            )
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Unsupported);
            assert_eq!(
                error.to_string(),
                "The AirPods cannot use this AAC bitrate."
            );
            assert_eq!(attempted, Mode::Aac);
        }
        preferences[0].kbps = 128;
        let mut attempted = Mode::Eld;
        let mut caps = vec![(1, aac)].into_iter();
        let selected = super::select_configuration(
            Mode::Eld,
            preferences,
            || Ok(caps.next()),
            |mode| attempted = mode,
        )
        .unwrap();
        assert_eq!(attempted, Mode::Aac);
        assert_eq!(selected.mode, attempted);
        assert_eq!(selected.bitrate, 128000);
    }

    #[test]
    fn only_initial_channel_limit_can_request_control_session_repair() {
        let initial = initial_signaling_error(io::Error::from_raw_os_error(71));
        assert!(initial_signaling_rejected(&initial));
        assert!(!initial_signaling_rejected(&io::Error::from_raw_os_error(
            71
        )));
        assert!(!initial_signaling_rejected(&io::Error::other(
            initial.to_string()
        )));
        for code in [5, 995, 1167, 1460] {
            let error = initial_signaling_error(io::Error::from_raw_os_error(code));
            assert!(!initial_signaling_rejected(&error));
            assert_eq!(error.raw_os_error(), Some(code));
        }
        let interrupted = initial_signaling_error(io::Error::from(io::ErrorKind::Interrupted));
        assert_eq!(interrupted.kind(), io::ErrorKind::Interrupted);
        assert!(!initial_signaling_rejected(&interrupted));
    }

    #[test]
    fn initial_signaling_rejection_retries_then_succeeds() {
        assert_eq!(
            open_signaling_with_retry(|| Ok(1023), |_| panic!("successful open must not wait"))
                .unwrap(),
            1023
        );
        let mut attempts = 0;
        let mut waits = Vec::new();
        let mtu = open_signaling_with_retry(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(io::Error::from_raw_os_error(ERROR_REQ_NOT_ACCEP as i32))
                } else {
                    Ok(1023)
                }
            },
            |delay| {
                waits.push(delay);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(mtu, 1023);
        assert_eq!(attempts, 3);
        assert_eq!(waits, [Duration::from_secs(1), Duration::from_secs(2)]);
    }

    #[test]
    fn initial_signaling_retry_is_bounded_and_specific() {
        for (code, expected_attempts) in [(71, 3), (5, 1), (995, 1), (1167, 1), (1460, 1)] {
            let mut attempts = 0;
            let error = open_signaling_with_retry(
                || {
                    attempts += 1;
                    Err(io::Error::from_raw_os_error(code))
                },
                |_| Ok(()),
            )
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
            assert_eq!(attempts, expected_attempts);
        }
        assert!(open_signaling_with_retry(
            || Err(invalid("Invalid playback channel response")),
            |_| panic!("protocol errors must not retry")
        )
        .is_err());
    }

    #[test]
    fn cancellation_or_disconnect_during_wait_stops_signaling_retry() {
        for kind in [io::ErrorKind::Interrupted, io::ErrorKind::NotConnected] {
            let mut attempts = 0;
            let error = open_signaling_with_retry(
                || {
                    attempts += 1;
                    Err(io::Error::from_raw_os_error(ERROR_REQ_NOT_ACCEP as i32))
                },
                |_| Err(io::Error::from(kind)),
            )
            .unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn eld_mtu_budget_includes_cbr_padding() {
        for (aus, maximum_mtu, minimum_mtu) in [(1, 337, 177), (2, 662, 342), (3, 987, 507)] {
            assert_eq!(eld_bitrate_limit(1023, aus).unwrap(), 256000);
            assert_eq!(eld_bitrate_limit(maximum_mtu, aus).unwrap(), 256000);
            assert_eq!(eld_bitrate_limit(maximum_mtu - 1, aus).unwrap(), 255200);
            assert_eq!(eld_bitrate_limit(minimum_mtu, aus).unwrap(), 128000);
            assert_eq!(eld_bitrate_limit(minimum_mtu - 1, aus).unwrap(), 127200);
            assert_eq!(eld_bitrate_limit(0, aus).unwrap(), 0);
            assert_eq!(eld_bitrate_limit(usize::MAX, aus).unwrap(), 256000);
        }
        for aus in [0, 4, usize::MAX] {
            assert!(eld_bitrate_limit(1023, aus).is_err());
        }
    }

    #[test]
    fn aap_takeover_during_start_or_playback_pauses_once_without_peer_suspend() {
        for during_start in [true, false] {
            for takeover in [
                &[4, 0, 4, 0, 9, 0, 6, 2, 0, 0, 0][..],
                &[4, 0, 4, 0, 14, 0, 18, 0, 0, 0, 0, 0, 1],
                &[4, 0, 4, 0, 14, 0, 18, 0, 0, 0, 0, 0, 2],
            ] {
                let ctx = crate::Ctx::for_test();
                let observe = |data: &[u8]| crate::media::observe_route(&ctx, data, &[17]);
                let pc_media = [4, 0, 4, 0, 14, 0, 17, 0, 0, 0, 0, 0, 2];
                observe(&pc_media);
                let allowed = || pause_for_route(&ctx, None, || panic!("local media")).unwrap().is_none();
                assert!(start_if_needed(StreamState::Open, allowed(), || {
                    if during_start {
                        observe(takeover);
                    }
                    Ok(())
                }).unwrap());
                if !during_start {
                    assert!(allowed());
                    observe(takeover);
                }
                let mut suspends = 0;
                let edge = pause_for_route(&ctx, None, || {
                    suspends += 1;
                    Ok(())
                }).unwrap();
                assert!(edge.is_some());
                assert_eq!(suspends, 1);
                assert_eq!(pause_for_route(&ctx, edge, || panic!("duplicate SUSPEND")).unwrap(), edge);
                observe(&[4, 0, 4, 0, 14, 0, 18, 0, 0, 0, 0, 0, 0]);
                observe(&[4, 0, 4, 0, 9, 0, 6, 1, 0, 0, 0]);
                assert!(allowed());
            }
        }
    }

    #[test]
    fn late_start_reply_preserves_peer_suspend_and_any_subsequent_peer_start() {
        use super::super::phone_return::{Action, Hold, Route};
        let now = Instant::now();
        let mut state = StreamState::Open;
        assert!(finish_start(&mut state, None));
        assert_eq!(state, StreamState::Streaming);
        for (signals, expected) in [
            (&[START, SUSPEND][..], Action::Wait),
            (&[START, SUSPEND, START], Action::Resume),
        ] {
            let mut state = StreamState::Open;
            let mut paused = None;
            for &signal in signals {
                let packet = command(3, signal, &[4]);
                let (_, action) = peer_response(&packet, state, &[], false, || Ok(true))
                    .unwrap()
                    .unwrap();
                match action {
                    PeerAction::Start => state = StreamState::Streaming,
                    PeerAction::Suspend => {
                        paused = Some(now);
                        state = StreamState::Open;
                    }
                    _ => panic!("unexpected peer command"),
                }
            }
            assert!(!finish_start(&mut state, paused));
            let mut hold = Hold::new(paused.unwrap());
            let next = hold.step(now, Route::default(), Some(7), state == StreamState::Streaming);
            assert_eq!(next, expected);
        }
    }

    #[test]
    fn crossed_suspend_accepts_only_a_confirmed_peer_pause_or_local_success() {
        let edge = Some(Instant::now());
        let denied = || response(&[0x33, SUSPEND, 4, 0x31], 3, SUSPEND).map(|_| vec![]);
        assert!(finish_suspend(Ok(vec![]), StreamState::Streaming, None).is_ok());
        assert!(finish_suspend(denied(), StreamState::Open, edge).is_ok());
        assert!(finish_suspend(denied(), StreamState::Streaming, edge).is_err());
        assert!(finish_suspend(denied(), StreamState::Open, None).is_err());
        assert!(finish_suspend(Err(io::ErrorKind::TimedOut.into()), StreamState::Open, edge).is_err());
        let unrelated = response(&[0x33, START, 4, 0x31], 3, START).map(|_| vec![]);
        assert!(finish_suspend(unrelated, StreamState::Open, edge).is_err());
    }

    #[test]
    fn idle_open_stream_and_recorder_wait_for_the_phone_without_a_suspend() {
        use crate::mic_lifecycle::{Action, Lifecycle};
        let ctx = crate::Ctx::for_test();
        let owner = |value| {
            crate::media::observe_route(&ctx, &[4, 0, 4, 0, 9, 0, 6, value, 0, 0, 0], &[17])
        };
        let source = |radio, activity| {
            crate::media::observe_route(
                &ctx,
                &[4, 0, 4, 0, 14, 0, radio, 0, 0, 0, 0, 0, activity],
                &[17],
            )
        };
        let mut mic = Lifecycle::default();
        let mut check = |now, allowed| {
            let mut sent = false;
            let started = start_if_needed(
                StreamState::Open,
                crate::playback::route_hold(&ctx).is_none(),
                || {
                    sent = true;
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!((started, sent), (allowed, allowed));
            mic.set_windows_suspended(crate::microphone_suspended(&ctx));
            assert_eq!(
                mic.tick(now, true, true),
                if allowed { Action::Start } else { Action::None }
            );
        };
        // Both endpoints passed preflight before an AAP report arrived.
        assert!(crate::playback::route_hold(&ctx).is_none());
        assert!(!crate::microphone_suspended(&ctx));
        owner(2);
        check(1, false);
        source(18, 1);
        owner(1);
        source(17, 2);
        check(2, false);
        source(17, 0);
        check(3, false);
        source(18, 0);
        check(4, false);
        owner(1);
        check(5, true);
    }

    #[test]
    fn accepted_peer_start_does_not_send_a_second_start() {
        let (_, action) = peer_response(
            &command(3, START, &[4]),
            StreamState::Open,
            &[],
            false,
            || Ok(true),
        )
        .unwrap()
        .unwrap();
        assert_eq!(action, PeerAction::Start);
        start_if_needed(StreamState::Streaming, true, || {
            panic!("peer already started the stream")
        })
        .unwrap();
        for state in [StreamState::Idle, StreamState::Configured] {
            assert!(start_if_needed(state, true, || panic!("stream is not open")).is_err());
        }
        let mut requests = 0;
        start_if_needed(StreamState::Open, true, || {
            requests += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(requests, 1);
        assert!(
            start_if_needed(StreamState::Open, true, || Err(invalid("START rejected"))).is_err()
        );
    }
}
