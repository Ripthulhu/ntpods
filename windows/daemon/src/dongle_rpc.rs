//! Bounded HID transactions. Only the hearing coordinator can submit these packets.
use crate::dongle_protocol::spec::{
    self,
    control::capability,
    feature,
    rpc::{self, error, field as rf, operation as op, phase},
    settings_lease_action as lease,
};
use crate::{dongle_health::StemAction, dongle_hid as hid, Ctx};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
};

const HEADER: [u8; spec::frame::HEADER_SIZE] = rpc::HEADER;
const LIMIT: usize = rpc::MAXIMUM_PAYLOAD_LENGTH;
const CHUNK: usize = rpc::MAXIMUM_FRAGMENT_LENGTH;
const LEASE_CAPABILITY: u16 = capability::SETTINGS_WORKFLOW_LEASE;
pub const UNSUPPORTED_FEATURE: &str = "The dongle does not support this feature.";
pub const MALFORMED_FEATURE: &str = "The dongle rejected the settings request format.";
pub const STALE_REPLY: &str = "Dongle connection changed. The reply is stale.";
const ADMISSION_WAIT: Duration = Duration::from_secs(2);
pub(super) const CONTROL_BUSY: &str = "Waiting for the other dongle settings request timed out.";

// This mutex is shared with the CLI. Its raw handle also keeps the guard on its owning thread.
pub(super) struct BusTransaction(HANDLE);
impl BusTransaction {
    fn acquire(serial: &str, deadline: Instant) -> Result<Self, String> {
        let name: Vec<_> = format!("Local\\NTPods.DongleRpc.{}\0", serial.to_ascii_uppercase())
            .encode_utf16()
            .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(format!(
                "Could not open the dongle control lock: {}",
                std::io::Error::last_os_error()
            ));
        }
        let wait_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        match unsafe { WaitForSingleObject(handle, wait_ms) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            result => {
                let error = std::io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                Err(if result == WAIT_TIMEOUT {
                    CONTROL_BUSY.to_owned()
                } else {
                    format!("Could not acquire the dongle control lock: {error}")
                })
            }
        }
    }
}
impl Drop for BusTransaction {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

fn lease_request(action: u8, token: u32) -> [u8; 6] {
    let mut request = [feature::SETTINGS_WORKFLOW_LEASE, action, 0, 0, 0, 0];
    request[2..].copy_from_slice(&token.to_le_bytes());
    request
}

fn lease_token(reply: &[u8]) -> Result<u32, String> {
    if reply.len() != 5 || reply[0] != spec::SETTINGS_LEASE_RESPONSE_VERSION {
        return Err("Unsupported dongle settings lease.".into());
    }
    let token = u32::from_le_bytes(reply[1..].try_into().unwrap());
    if token == 0 {
        return Err("Dongle settings lease is unavailable.".into());
    }
    Ok(token)
}

pub(super) fn lock_transaction<'a>(
    ctx: &'a Ctx,
    serial: &str,
    deadline: Option<Instant>,
) -> Result<(std::sync::MutexGuard<'a, ()>, BusTransaction), String> {
    let end = Instant::now() + ADMISSION_WAIT;
    let end = deadline.map_or(end, |d| d.min(end));
    loop {
        match ctx.dongle.rpc.try_lock() {
            Ok(transaction) => return Ok((transaction, BusTransaction::acquire(serial, end)?)),
            Err(std::sync::TryLockError::WouldBlock) if Instant::now() < end => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(std::sync::TryLockError::WouldBlock) => return Err(CONTROL_BUSY.into()),
            Err(error) => panic!("Dongle transaction lock poisoned: {error}"),
        }
    }
}

pub struct Cached {
    pub age_ms: u32,
    pub revision: u32,
    pub packet: Vec<u8>,
}
fn cached_report(result: &[u8]) -> Result<Option<Cached>, String> {
    if result.is_empty() {
        return Ok(None);
    }
    if !(spec::cached_report::ENVELOPE_SIZE + 1..=LIMIT).contains(&result.len()) {
        return Err("Incomplete dongle report.".into());
    }
    let revision = u32::from_le_bytes(
        result[spec::cached_report::REVISION_OFFSET
            ..spec::cached_report::REVISION_OFFSET + spec::cached_report::REVISION_SIZE]
            .try_into()
            .unwrap(),
    );
    if revision == 0 {
        return Err("Dongle report has no reception revision.".into());
    }
    Ok(Some(Cached {
        age_ms: u32::from_le_bytes(
            result[spec::cached_report::AGE_MILLISECONDS_OFFSET
                ..spec::cached_report::AGE_MILLISECONDS_OFFSET
                    + spec::cached_report::AGE_MILLISECONDS_SIZE]
                .try_into()
                .unwrap(),
        ),
        revision,
        packet: result[spec::cached_report::ENVELOPE_SIZE..].to_vec(),
    }))
}
struct Reply {
    op: u8,
    generation: u32,
    sequence: u32,
    total: usize,
    offset: usize,
    phase: u8,
    data: Vec<u8>,
}
impl Reply {
    fn check_failure(&self, active: &mut bool) -> Result<(), String> {
        if self.phase != phase::FAILED {
            return Ok(());
        }
        let (1, 0, &[code]) = (self.total, self.offset, self.data.as_slice()) else {
            return Err("Invalid dongle failure response.".into());
        };
        // Firmware only acknowledges Cancel while assembling or running a request.
        *active = false;
        Err(match code {
            error::UNSUPPORTED if self.op == op::TYPED_FEATURE_REQUEST => UNSUPPORTED_FEATURE,
            error::MALFORMED if self.op == op::TYPED_FEATURE_REQUEST => MALFORMED_FEATURE,
            error::STALE => STALE_REPLY,
            error::TIMEOUT => "AirPods settings timed out. Reconnect, then read settings again.",
            error::CANCELLED => "Dongle settings request was cancelled.",
            _ => "AirPods did not complete the settings request. Read settings again.",
        }
        .into())
    }
}
fn parse(bytes: &[u8; spec::frame::SIZE]) -> Result<Reply, String> {
    let u16_at = |at| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize;
    let u32_at = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let total = u16_at(rf::TOTAL_LENGTH_OFFSET);
    let offset = u16_at(rf::FRAGMENT_OFFSET_OFFSET);
    let size = bytes[rf::FRAGMENT_LENGTH_OFFSET] as usize;
    if bytes[..HEADER.len()] != HEADER
        || !matches!(
            bytes[rf::OPERATION_OFFSET],
            0 | op::SEND_ATT_REQUEST
                | op::SEND_AACP_PACKET
                | op::READ_CACHED_REPORT
                | op::TYPED_FEATURE_REQUEST
        )
        || bytes[rf::RESPONSE_PHASE_OFFSET] > phase::FAILED
        || total > LIMIT
        || offset > total
        || size > CHUNK
        || size > total - offset
        || bytes[rf::PAYLOAD_OFFSET + size..].iter().any(|b| *b != 0)
    {
        return Err("Unsupported dongle settings response.".into());
    }
    Ok(Reply {
        op: bytes[rf::OPERATION_OFFSET],
        generation: u32_at(rf::CONNECTION_GENERATION_OFFSET),
        sequence: u32_at(rf::TRANSACTION_SEQUENCE_OFFSET),
        total,
        offset,
        phase: bytes[rf::RESPONSE_PHASE_OFFSET],
        data: bytes[rf::PAYLOAD_OFFSET..rf::PAYLOAD_OFFSET + size].to_vec(),
    })
}
fn packet(
    opcode: u8,
    generation: u32,
    sequence: u32,
    total: usize,
    offset: usize,
    data: &[u8],
) -> Result<[u8; spec::frame::SIZE], String> {
    if !(op::SEND_ATT_REQUEST..=op::TYPED_FEATURE_REQUEST).contains(&opcode)
        || sequence == 0
        || total > LIMIT
        || data.len() > CHUNK
        || offset > LIMIT
    {
        return Err("Invalid dongle settings request.".into());
    }
    let mut b = [0; spec::frame::SIZE];
    b[..HEADER.len()].copy_from_slice(&HEADER);
    b[rf::OPERATION_OFFSET] = opcode;
    b[rf::CONNECTION_GENERATION_OFFSET
        ..rf::CONNECTION_GENERATION_OFFSET + rf::CONNECTION_GENERATION_SIZE]
        .copy_from_slice(&generation.to_le_bytes());
    b[rf::TRANSACTION_SEQUENCE_OFFSET
        ..rf::TRANSACTION_SEQUENCE_OFFSET + rf::TRANSACTION_SEQUENCE_SIZE]
        .copy_from_slice(&sequence.to_le_bytes());
    b[rf::TOTAL_LENGTH_OFFSET..rf::TOTAL_LENGTH_OFFSET + rf::TOTAL_LENGTH_SIZE]
        .copy_from_slice(&(total as u16).to_le_bytes());
    b[rf::FRAGMENT_OFFSET_OFFSET..rf::FRAGMENT_OFFSET_OFFSET + rf::FRAGMENT_OFFSET_SIZE]
        .copy_from_slice(&(offset as u16).to_le_bytes());
    b[rf::FRAGMENT_LENGTH_OFFSET] = data.len() as u8;
    b[rf::PAYLOAD_OFFSET..rf::PAYLOAD_OFFSET + data.len()].copy_from_slice(data);
    Ok(b)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Primary([u8; spec::primary_status::SIZE]);

impl Primary {
    fn parse(reply: &[u8]) -> Result<Self, String> {
        use spec::primary_status as layout;
        let invalid = "Invalid primary earbud status.";
        let bytes: [u8; layout::SIZE] = reply.try_into().map_err(|_| invalid)?;
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        // Zero is the initial unreported role. The generation still advances
        // at every transition, including a switch back to the same earbud.
        if bytes[layout::VERSION_OFFSET] != layout::VERSION
            || bytes[layout::PRIMARY_OFFSET] > 2
            || bytes[layout::RESERVED_OFFSET..layout::GENERATION_OFFSET] != [0, 0]
            || word(layout::GENERATION_OFFSET) == 0
            || word(layout::CONTROL_SESSION_OFFSET) == 0
        {
            return Err(invalid.into());
        }
        Ok(Self(bytes))
    }
}

pub struct Session {
    ctx: Ctx,
    usb: std::sync::Arc<hid::Device>,
    session: u64,
    pair_token: u64,
    generation: u32,
    sequence: u32,
    peer: [u8; 6],
    active: bool,
    local: bool,
    deadline: Option<Instant>,
    cleanup: bool,
    lease_supported: bool,
    lease_token: Option<u32>,
    lease_failed: bool,
    primary: Option<Primary>,
    expected_modes: Option<[Option<u32>; 3]>,
    pub(super) stem: Option<StemAction>,
    pub(super) write_guard: Option<crate::dongle_health::WriteGuard>,
    permission: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
}
impl Session {
    pub fn open(ctx: Ctx, session: u64, generation: u32) -> Result<Self, String> {
        Self::open_kind(ctx, session, generation, false)
    }
    pub fn open_local(ctx: Ctx, session: u64, generation: u32) -> Result<Self, String> {
        Self::open_kind(ctx, session, generation, true)
    }
    fn open_kind(ctx: Ctx, session: u64, generation: u32, local: bool) -> Result<Self, String> {
        {
            let state = ctx.state.lock().unwrap();
            let d = &state.dongle;
            if !d.present
                || d.ambiguous
                || d.session != session
                || d.generation != generation
                || (!local && !d.controls_ready)
                || d.capabilities
                    & if local {
                        capability::TYPED_FEATURES
                    } else {
                        capability::SETTINGS_TRANSPORT
                    }
                    == 0
            {
                return Err("Reconnect the dongle's AirPods, then try again.".into());
            }
        }
        let usb = crate::dongle::research_device(&ctx, session, generation)
            .ok_or("Dongle connection changed.")?;
        Self::connect(ctx, usb, session, generation, local, None)
    }
    fn connect(
        ctx: Ctx,
        usb: std::sync::Arc<hid::Device>,
        session: u64,
        generation: u32,
        local: bool,
        cleanup_deadline: Option<Instant>,
    ) -> Result<Self, String> {
        let report = usb.read().map_err(|_| "Could not read dongle identity.")?;
        let pair_token = {
            let state = ctx.state.lock().unwrap();
            if state.dongle.paired_device_id != crate::dongle_protocol::paired_device_id(report.address) {
                return Err("Dongle connection changed.".into());
            }
            state.dongle.pair_token
        };
        if report.state.generation != generation
            || report.state.capabilities
                & if local {
                    capability::TYPED_FEATURES
                } else {
                    capability::SETTINGS_TRANSPORT
                }
                == 0
            || (!local && !report.state.controls_ready)
        {
            return Err("Dongle connection changed. Read the settings again.".into());
        }
        let result = Self {
            ctx,
            usb,
            session,
            pair_token,
            generation,
            sequence: 0,
            peer: report.address,
            active: false,
            local,
            deadline: cleanup_deadline,
            cleanup: cleanup_deadline.is_some(),
            lease_supported: report.state.capabilities & LEASE_CAPABILITY != 0,
            lease_token: None,
            lease_failed: false,
            primary: None,
            expected_modes: None,
            stem: None,
            write_guard: None,
            permission: None,
        };
        if !result.current() {
            return Err("Dongle connection changed.".into());
        }
        Ok(result)
    }
    // The USB owner retains the handle for a bounded Stop on each claimed feature.
    pub fn stop_leases(ctx: &Ctx, usb: &std::sync::Arc<hid::Device>, d: &ntpods_ipc::DongleState) {
        let stop = |request: &[u8]| {
            let deadline = Instant::now() + Duration::from_millis(300);
            if let Ok(mut rpc) = Self::connect(ctx.clone(), usb.clone(), d.session, d.generation, true, Some(deadline)) {
                let _ = rpc.feature(request);
            }
        };
        if let Some(request) = crate::dongle_health::take_heart_rate_stop(ctx, d) {
            stop(&request);
        }
        if let Some(request) = crate::dongle_health::take_stem_stop(ctx, d) {
            stop(&request);
        }
        if crate::dongle_health::owns_case(ctx, d) {
            stop(&[feature::CASE_FINDER, spec::case_finder::action::STOP]);
        }
    }

    pub fn stop_finder_at_shutdown(
        ctx: Ctx,
        usb: std::sync::Arc<hid::Device>,
        session: u64,
        generation: u32,
    ) -> Result<(), String> {
        if !ctx.shutting_down.load(std::sync::atomic::Ordering::Acquire) {
            return Err("Dongle shutdown has not started.".into());
        }
        let mut rpc = Self::connect(
            ctx,
            usb,
            session,
            generation,
            true,
            Some(Instant::now() + Duration::from_secs(1)),
        )?;
        if !rpc.feature(&[feature::STOP_NEARBY_FINDER])?.is_empty() {
            return Err("Unsupported finder response.".into());
        }
        Ok(())
    }
    pub fn peer(&self) -> [u8; 6] {
        self.peer
    }
    pub fn extended(&self) -> bool {
        self.ctx.state.lock().unwrap().dongle.capabilities & capability::TYPED_FEATURES != 0
    }
    pub fn current(&self) -> bool {
        if self.permission.as_ref().is_some_and(|allowed| !allowed()) {
            return false;
        }
        if self.deadline.is_some_and(|deadline| Instant::now() >= deadline)
            || (!self.cleanup && self.ctx.shutting_down.load(std::sync::atomic::Ordering::Acquire))
        {
            return false;
        }
        let s = self.ctx.state.lock().unwrap();
        let d = &s.dongle;
        d.present
            && !d.ambiguous
            && d.session == self.session
            && d.generation == self.generation
            && d.pair_token == self.pair_token
            && (self.local || d.controls_ready)
    }
    fn send(&self, op: u8, total: usize, offset: usize, data: &[u8]) -> Result<(), String> {
        self.send_observed(op, total, offset, data, || {})
    }
    fn send_observed(
        &self, op: u8, total: usize, offset: usize, data: &[u8], submitting: impl FnOnce(),
    ) -> Result<(), String> {
        if !self.current() {
            return Err("Dongle connection changed.".into());
        }
        let frame = packet(op, self.generation, self.sequence, total, offset, data)?;
        submitting();
        self.usb
            .write(frame)
            .map_err(|_| "Dongle settings transfer failed; the request was not retried.".into())
    }
    fn wait(
        &mut self,
        op: u8,
        deadline: Instant,
        accept: impl Fn(&Reply) -> bool,
    ) -> Result<Reply, String> {
        // A staged HID receipt can land one USB frame after the first read.
        // Allow one more read before sleeping for a Windows scheduler tick.
        let mut retry_immediately = self.stem.is_some();
        loop {
            if !self.current() {
                return Err("Dongle connection changed.".into());
            }
            if Instant::now() >= deadline {
                return Err("Dongle settings timed out; the request was not retried.".into());
            }
            let reply = parse(
                &self
                    .usb
                    .read_feature(rpc::REPORT_ID)
                    .map_err(|_| "Could not read dongle settings response.")?,
            )?;
            if reply.generation != self.generation {
                return Err(STALE_REPLY.into());
            }
            if reply.sequence == self.sequence && reply.op == op {
                reply.check_failure(&mut self.active)?;
                if accept(&reply) {
                    return Ok(reply);
                }
            }
            if !std::mem::take(&mut retry_immediately) {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    fn transact(&mut self, op: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
        self.transact_observed(op, payload, || {})
    }
    fn transact_observed(
        &mut self, op: u8, payload: &[u8], committing: impl FnOnce(),
    ) -> Result<Vec<u8>, String> {
        if payload.is_empty() || payload.len() > LIMIT {
            return Err("Invalid dongle settings payload length.".into());
        }
        if !self.ctx.dongle.inventory_ready() {
            return Err("Dongle connection changed.".into());
        }
        let ctx = self.ctx.clone();
        let _transaction = lock_transaction(&ctx, &self.usb.serial, self.deadline)?;
        // A stem action already acquired its lease. Board-local cached slots
        // cannot change the buds. Still renew the original token before *every*
        // ATT exchange and control write, including the first after these reads.
        let cached_stem = op == op::READ_CACHED_REPORT && self.stem.is_some()
            && self.lease_token.is_some() && !self.lease_failed;
        if !cached_stem {
            self.ensure_lease(matches!(op, op::SEND_ATT_REQUEST | op::SEND_AACP_PACKET))?;
        }
        if settings_write(op, payload) {
            // A competing USB request can hold the transaction lock past the
            // worker's preflight. Revalidate under that lock before staging.
            if let Some(expected) = self.expected_modes.take() {
                for (slot, revision) in (2..=4).zip(expected) {
                    let reply = self.transact_locked(op::READ_CACHED_REPORT, &[slot])?;
                    if cached_report(&reply)?.map(|p| p.revision) != revision {
                        return Err("Hearing modes changed before sending. Read the settings again.".into());
                    }
                }
            }
            self.check_primary_locked()?;
        }
        if let Some(action) = self.stem.filter(|_| stem_write(op, payload)) {
            // Revalidate the actual press under the board lock after any profile reads.
            action.check(&ctx)?;
            let status = self.transact_locked(op::TYPED_FEATURE_REQUEST, &action.renew())?;
            action.verify(&status)?;
        }
        if op == op::TYPED_FEATURE_REQUEST && payload == [feature::CASE_FINDER, spec::case_finder::action::STOP] {
            // The USB client is shared with the CLI. Keep the board lock from
            // an unrenewed probe through Stop so another search cannot replace ours.
            let snapshot = self.transact_locked(op, &[feature::CASE_FINDER, spec::case_finder::action::PROBE])?;
            if !crate::dongle_health::case_stop_matches(&ctx, &snapshot) {
                return Ok(snapshot);
            }
        }
        if op == op::TYPED_FEATURE_REQUEST && payload == [feature::STOP_NEARBY_FINDER] {
            // Hold the board lock across verification and Stop, including at shutdown.
            let snapshot = self.transact_locked(op, &[feature::READ_NEARBY_FINDER])?;
            if !crate::dongle_health::finder_reply(&ctx, false, &snapshot) {
                return Ok(Vec::new());
            }
        }
        let result = self.transact_locked_observed(op, payload, committing)?;
        if op == op::TYPED_FEATURE_REQUEST && payload == [feature::START_NEARBY_FINDER]
            && !crate::dongle_health::finder_reply(&ctx, true, &result)
        {
            return Err("The dongle did not confirm the search.".into());
        }
        Ok(result)
    }
    fn ensure_lease(&mut self, raw: bool) -> Result<(), String> {
        if self.lease_failed {
            return Err("Dongle settings lease ended. Read the settings again.".into());
        }
        if let Some(token) = self.lease_token {
            // Keep one lease through read/modify/verify and cached mode-confirmation polling.
            // A rejected renewal must never acquire a replacement halfway through an edit.
            self.lease_failed = true;
            if !self
                .transact_locked(
                    op::TYPED_FEATURE_REQUEST,
                    &lease_request(lease::RENEW, token),
                )?
                .is_empty()
            {
                return Err("Unsupported dongle settings lease renewal.".into());
            }
            self.lease_failed = false;
        } else if raw {
            if !self.lease_supported {
                return Err(
                    "Update the dongle firmware before reading or changing hearing data.".into(),
                );
            }
            self.lease_failed = true;
            let reply =
                self.transact_locked(op::TYPED_FEATURE_REQUEST, &lease_request(lease::ACQUIRE, 0))?;
            self.lease_token = Some(lease_token(&reply)?);
            self.lease_failed = false;
        }
        Ok(())
    }
    pub fn acquire_settings_lease(&mut self) -> Result<(), String> {
        let ctx = self.ctx.clone();
        let _transaction = lock_transaction(&ctx, &self.usb.serial, self.deadline)?;
        self.ensure_lease(true)
    }
    pub(super) fn expect_modes(&mut self, revisions: [Option<u32>; 3]) {
        self.expected_modes = Some(revisions);
    }
    pub(super) fn pin_primary(&mut self) -> Result<Option<Primary>, String> {
        if self.extended() {
            self.primary = match self.feature(&[feature::PRIMARY_STATUS]) {
                Ok(reply) => Some(Primary::parse(&reply)?),
                Err(error) if error == UNSUPPORTED_FEATURE => None,
                Err(error) => return Err(error),
            };
        }
        Ok(self.primary)
    }
    fn check_primary_locked(&mut self) -> Result<(), String> {
        if let Some(expected) = self.primary {
            let reply = self.transact_locked(op::TYPED_FEATURE_REQUEST, &[feature::PRIMARY_STATUS])?;
            if Primary::parse(&reply)? != expected {
                return Err("The primary AirPod changed. Read the settings again.".into());
            }
        }
        Ok(())
    }
    pub(super) fn confirm_primary(&mut self) -> Result<(), String> {
        if self.primary.is_none() {
            return Ok(());
        }
        let ctx = self.ctx.clone();
        let _transaction = lock_transaction(&ctx, &self.usb.serial, self.deadline)?;
        self.ensure_lease(false)?;
        self.check_primary_locked()
    }
    fn transact_locked(&mut self, op: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
        self.transact_locked_observed(op, payload, || {})
    }
    fn transact_locked_observed(
        &mut self, op: u8, payload: &[u8], committing: impl FnOnce(),
    ) -> Result<Vec<u8>, String> {
        if !self.current() || !self.ctx.dongle.inventory_ready() {
            return Err("Dongle connection changed.".into());
        }
        if self.active {
            return Err("The previous dongle request has not finished cancelling.".into());
        }
        // Older clients may already be staging a request or paging a completed reply.
        let mut first_page = None;
        let mut since = None;
        loop {
            let initial = parse(
                &self
                    .usb
                    .read_feature(rpc::REPORT_ID)
                    .map_err(|_| "Could not read dongle settings response.")?,
            )?;
            if initial.generation != self.generation {
                return Err(STALE_REPLY.into());
            }
            if !self.current() {
                return Err("Dongle connection changed.".into());
            }
            let partial = (initial.phase == phase::COMPLETE
                && initial.offset + initial.data.len() < initial.total)
                .then_some((initial.sequence, initial.offset, initial.total));
            if partial.is_none() && !matches!(initial.phase, phase::ASSEMBLING | phase::RUNNING) {
                self.sequence = initial.sequence.wrapping_add(1).max(1);
                break;
            }
            if since.is_none() {
                first_page = partial;
            }
            if partial != first_page {
                first_page = None;
            }
            if since.get_or_insert_with(Instant::now).elapsed() >= ADMISSION_WAIT {
                if first_page.is_none() {
                    return Err(CONTROL_BUSY.into());
                }
                // A finished reply left on precisely this page for the whole interval was abandoned.
                self.sequence = initial.sequence.wrapping_add(1).max(1);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        self.active = true;
        let result = (|| {
            let deadline = Instant::now() + Duration::from_secs(4);
            for (index, data) in payload.chunks(CHUNK).enumerate() {
                let offset = index * CHUNK;
                self.send(op, payload.len(), offset, data)?;
                self.wait(op, deadline, |r| {
                    r.phase == phase::ASSEMBLING
                        && r.total == payload.len()
                        && r.offset == offset + data.len()
                })?;
            }
            // Staging may have crossed a new inventory scan. Cancel an uncommitted
            // request, but preserve receipt collection once Commit has gone out.
            if !self.ctx.dongle.inventory_ready() || !self.current() {
                return Err("Dongle connection changed.".into());
            }
            if let Some(action) = self.stem.filter(|_| stem_write(op, payload)) {
                action.check(&self.ctx)?;
            }
            if let Some(guard) = self.write_guard.as_ref().filter(|_| settings_write(op, payload)) {
                guard.check(&self.ctx)?;
            }
            if op == op::TYPED_FEATURE_REQUEST && matches!(payload, [feature::START_NEARBY_FINDER] | [feature::STOP_NEARBY_FINDER]) {
                crate::dongle_health::finder_commit(&self.ctx, payload[0] == feature::START_NEARBY_FINDER)?;
            }
            // Only the requested transaction reaches this callback. Nested lease
            // renewals, staged data and validation failures cannot retire a report.
            self.send_observed(op::COMMIT_TRANSACTION, 0, 0, &[], committing)?;
            let mut reply = self.wait(op, Instant::now() + Duration::from_secs(4), |r| {
                r.phase == phase::COMPLETE && r.offset == 0
            })?;
            let total = reply.total;
            let mut output = Vec::with_capacity(total);
            loop {
                if reply.total != total
                    || reply.offset != output.len()
                    || (reply.data.is_empty() && output.len() < total)
                {
                    return Err("Dongle returned an incomplete settings response.".into());
                }
                output.extend_from_slice(&reply.data);
                if output.len() == total {
                    return Ok(output);
                }
                self.send(op::SELECT_RESPONSE_PAGE, 0, output.len(), &[])?;
                reply = self.wait(op, Instant::now() + Duration::from_secs(1), |r| {
                    r.phase == phase::COMPLETE && r.offset == output.len()
                })?;
            }
        })();
        if result.is_err() {
            self.cancel();
        } else {
            self.active = false;
        }
        result
    }
    fn release_lease(&mut self) {
        let Some(token) = self.lease_token.take() else {
            if self.active {
                let ctx = self.ctx.clone();
                if let Ok(_transaction) =
                    lock_transaction(&ctx, &self.usb.serial, self.deadline)
                {
                    self.cancel();
                };
            }
            return;
        };
        self.lease_failed = true;
        self.cleanup = true;
        let previous = self.deadline;
        self.deadline =
            Some(previous.unwrap_or_else(|| Instant::now() + Duration::from_secs(1)));
        let ctx = self.ctx.clone();
        let _ = (|| -> Result<(), String> {
            let _transaction = lock_transaction(&ctx, &self.usb.serial, self.deadline)?;
            self.cancel();
            // Cancel is queued; wait for its receipt before staging the release.
            while self.current() {
                let reply = parse(
                    &self
                        .usb
                        .read_feature(rpc::REPORT_ID)
                        .map_err(|_| "Could not release dongle settings lease.")?,
                )?;
                if reply.generation != self.generation {
                    break;
                }
                if !matches!(reply.phase, phase::ASSEMBLING | phase::RUNNING) {
                    self.transact_locked(
                        op::TYPED_FEATURE_REQUEST,
                        &lease_request(lease::RELEASE, token),
                    )?;
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        })();
        self.deadline = previous;
    }
    pub(super) fn loud_sound_reduction(
        &mut self,
        allowed: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        model: &str,
        firmware: &str,
        requested: Option<bool>,
    ) -> Result<crate::hearing::LoudSoundRead, String> {
        self.guarded_settings(allowed, model, firmware, |rpc| {
            crate::hearing::loud_sound_transaction(requested, |pdu| rpc.exchange(pdu))
        })
    }
    pub(super) fn guarded_settings<T>(
        &mut self,
        allowed: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        model: &str,
        firmware: &str,
        run: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        self.restrict(allowed);
        let result = (|| {
            self.acquire_settings_lease()?;
            let metadata = self.cached(1)?
                .filter(|packet| packet.packet.len() <= 384)
                .and_then(|packet| crate::aap::parse_metadata(&packet.packet));
            if !metadata.is_some_and(|(m, f, _)| m == model && f == firmware) {
                return Err("The AirPods changed. Read the setting again.".into());
            }
            run(self)
        })();
        // Cancellation must still allow release of this session's lease.
        self.permission = None;
        result
    }
    pub fn exchange(&mut self, pdu: &[u8]) -> Result<Vec<u8>, String> {
        self.transact(op::SEND_ATT_REQUEST, pdu)
    }
    pub fn case_identity_request(
        &mut self,
        allowed: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        queried: &mut bool,
        eligible: impl Fn(&[u8]) -> bool,
    ) -> Result<(), String> {
        self.restrict(allowed);
        let result = (|| {
            self.acquire_settings_lease()?;
            if !self.cached(1)?.is_some_and(|p| eligible(&p.packet)) { return Ok(()); }
            *queried = true;
            let Some(handle) = crate::att_settings::discover_case_channel(&mut |p| self.exchange(p))? else {
                return Ok(());
            };
            let [lo, hi] = handle.to_le_bytes();
            if self.exchange(&[0x12, lo, hi, 1, 0x0b, 1])? != [0x13] {
                return Err("The case query was not acknowledged.".into());
            }
            Ok(())
        })();
        // A cancelled Find still needs to release the original settings lease.
        self.permission = None;
        result
    }
    pub fn send_aacp(&mut self, pdu: &[u8]) -> Result<(), String> {
        self.send_aacp_observed(pdu, || {})
    }
    pub(super) fn send_aacp_observed(
        &mut self, pdu: &[u8], committing: impl FnOnce(),
    ) -> Result<(), String> {
        self.transact_observed(op::SEND_AACP_PACKET, pdu, committing).map(|_| ())
    }
    pub fn firmware_version(&mut self) -> Result<crate::dongle_features::FirmwareVersion, String> {
        crate::dongle_features::firmware_version(&self.feature(&[feature::READ_FIRMWARE_VERSION])?)
    }
    pub fn feature(&mut self, payload: &[u8]) -> Result<Vec<u8>, String> {
        self.transact(op::TYPED_FEATURE_REQUEST, payload)
    }
    pub fn read_finder(&mut self, revision: u64) -> Result<ntpods_ipc::NearbyFinderState, String> {
        let snapshot = self.feature(&[feature::READ_NEARBY_FINDER])?;
        let status = crate::dongle_features::nearby(&snapshot, revision)?;
        if !crate::dongle_health::finder_reply(&self.ctx, false, &snapshot) && status.active {
            return Ok(ntpods_ipc::NearbyFinderState {
                revision,
                available_identity: status.available_identity,
                ..Default::default()
            });
        }
        Ok(status)
    }
    pub fn feature_until(&mut self, payload: &[u8], deadline: Instant) -> Result<Vec<u8>, String> {
        let previous = self.deadline;
        self.deadline = Some(previous.map_or(deadline, |old| old.min(deadline)));
        // A timeout on an ordinary request must not let it commit during shutdown.
        self.cleanup = matches!(payload, [feature::MTIC_READ, spec::mtic_status::operation::CLOSE, _, _, _, _]);
        let result = self.transact(op::TYPED_FEATURE_REQUEST, payload);
        if payload == [feature::CASE_FINDER, spec::case_finder::action::RENEW]
            || payload.first() == Some(&feature::HEART_RATE)
        {
            // A foreground request may have ended while staging. Drop must
            // still be able to cancel the unfinished transaction on this board.
            self.permission = None;
        }
        self.cleanup = false;
        self.deadline = previous;
        result
    }
    pub fn restrict(&mut self, allowed: std::sync::Arc<dyn Fn() -> bool + Send + Sync>) {
        self.permission = Some(allowed);
    }
    pub fn cached(&mut self, slot: u8) -> Result<Option<Cached>, String> {
        let eq = slot == spec::cached_slot::EQUALIZER && self.lease_supported;
        if !(1..=5).contains(&slot) && !eq {
            return Err("Unknown dongle report.".into());
        }
        cached_report(&self.transact(op::READ_CACHED_REPORT, &[slot])?)
    }
    fn cancel(&mut self) {
        if self.active && self.current() && self.send(op::CANCEL_TRANSACTION, 0, 0, &[]).is_ok() {
            // SetFeature only queues Cancel. Its receipt must precede cleanup traffic.
            let deadline = Instant::now() + Duration::from_secs(1);
            while self.current() && Instant::now() < deadline {
                let Ok(bytes) = self.usb.read_feature(rpc::REPORT_ID) else {
                    break;
                };
                let Ok(reply) = parse(&bytes) else { break };
                if reply.generation != self.generation {
                    break;
                }
                if reply.sequence == self.sequence
                    && reply.phase == phase::FAILED
                    && reply.data == [error::CANCELLED]
                {
                    self.active = false;
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}
fn settings_write(operation: u8, payload: &[u8]) -> bool {
    stem_write(operation, payload)
        || (operation == op::SEND_ATT_REQUEST && matches!(payload.first(), Some(0x12 | 0x52)))
}
fn stem_write(operation: u8, payload: &[u8]) -> bool {
    // The notification request also goes to the earbuds. Cached reads can
    // continue after the press expires without sending another AACP packet.
    operation == op::SEND_AACP_PACKET
        || (operation == op::TYPED_FEATURE_REQUEST && (payload.first() == Some(&feature::WRITE_SETTING)
            || payload.starts_with(&[feature::STEM_SHORTCUTS, spec::stem_shortcuts::action::PREVIOUS])))
}

impl Drop for Session {
    fn drop(&mut self) {
        self.release_lease();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hearing_primary_status_includes_control_session_and_role_generation() {
        let bytes = [1, 2, 0, 0, 41, 0, 0, 0, 42, 0, 0, 0];
        let status = Primary::parse(&bytes).unwrap();
        assert!(Primary::parse(&bytes[..11]).is_err());
        for offset in [1, 4, 8] {
            let mut changed = bytes;
            changed[offset] -= 1;
            assert_ne!(status, Primary::parse(&changed).unwrap());
        }
        for (offset, bad) in [(0, 2), (1, 3), (2, 1), (4, 0), (8, 0)] {
            let mut invalid = bytes;
            invalid[offset] = bad;
            assert!(Primary::parse(&invalid).is_err());
        }
    }

    #[test]
    fn terminal_feature_rejections_allow_another_read_without_cancelling() {
        for (code, expected) in [
            (error::UNSUPPORTED, UNSUPPORTED_FEATURE),
            (error::MALFORMED, MALFORMED_FEATURE),
        ] {
            let mut active = true;
            let mut bytes = packet(op::TYPED_FEATURE_REQUEST, 9, 3, 1, 0, &[code]).unwrap();
            bytes[rf::RESPONSE_PHASE_OFFSET] = phase::RUNNING;
            parse(&bytes).unwrap().check_failure(&mut active).unwrap();
            assert!(active);
            bytes[rf::RESPONSE_PHASE_OFFSET] = phase::FAILED;
            bytes[rf::TOTAL_LENGTH_OFFSET] = 2;
            assert_ne!(parse(&bytes).unwrap().check_failure(&mut active).unwrap_err(), expected);
            assert!(active);
            bytes[rf::TOTAL_LENGTH_OFFSET] = 1;
            assert_eq!(parse(&bytes).unwrap().check_failure(&mut active).unwrap_err(), expected);
            assert!(!active);
        }
    }
    #[test]
    fn canonical_rpc_vectors_use_the_production_response_parser_and_request_encoder() {
        use crate::dongle_protocol::golden;
        let fixtures = golden::fixtures();
        for vector in fixtures["rpc_frames"].as_array().unwrap() {
            let name = vector["name"].as_str().unwrap();
            let bytes: [u8; spec::frame::SIZE] = golden::bytes(&vector["hex"]).try_into().unwrap();
            let fields = &vector["fields"];
            if name.starts_with("response:") {
                let reply = parse(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(reply.op, op::TYPED_FEATURE_REQUEST);
                assert_eq!(
                    ["idle", "assembling", "running", "complete", "failed"]
                        [usize::from(reply.phase)],
                    fields["response_phase"].as_str().unwrap()
                );
                assert_eq!(
                    reply.generation,
                    fields["connection_generation"].as_u64().unwrap() as u32
                );
                assert_eq!(
                    reply.sequence,
                    fields["transaction_sequence"].as_u64().unwrap() as u32
                );
                assert_eq!(
                    reply.total,
                    fields["total_length"].as_u64().unwrap() as usize
                );
                assert_eq!(
                    reply.offset,
                    fields["fragment_offset"].as_u64().unwrap() as usize
                );
                assert_eq!(reply.data, golden::bytes(&fields["payload"]));
            } else if name.starts_with("rejected:") {
                assert!(parse(&bytes).is_err(), "{name}");
            } else if name.starts_with("request:") {
                let operation = match fields["operation"].as_str().unwrap() {
                    "send_att_request" => op::SEND_ATT_REQUEST,
                    "send_aacp_packet" => op::SEND_AACP_PACKET,
                    "read_cached_report" => op::READ_CACHED_REPORT,
                    "select_response_page" => op::SELECT_RESPONSE_PAGE,
                    "cancel_transaction" => op::CANCEL_TRANSACTION,
                    "commit_transaction" => op::COMMIT_TRANSACTION,
                    "typed_feature_request" => op::TYPED_FEATURE_REQUEST,
                    other => panic!("unknown operation {other}"),
                };
                let encoded = packet(
                    operation,
                    fields["connection_generation"].as_u64().unwrap() as u32,
                    fields["transaction_sequence"].as_u64().unwrap() as u32,
                    fields["total_length"].as_u64().unwrap() as usize,
                    fields["fragment_offset"].as_u64().unwrap() as usize,
                    &golden::bytes(&fields["payload"]),
                )
                .unwrap();
                assert_eq!(encoded, bytes, "{name}");
            }
        }
    }
    #[test]
    fn settings_lease_wire_requires_exact_version_and_a_nonzero_token() {
        assert_eq!(lease_request(0, 0), [10, 0, 0, 0, 0, 0]);
        assert_eq!(
            lease_request(2, 0x7654_3210),
            [10, 2, 0x10, 0x32, 0x54, 0x76]
        );
        assert_eq!(
            lease_token(&[1, 0x10, 0x32, 0x54, 0x76]).unwrap(),
            0x7654_3210
        );
        for reply in [
            vec![],
            vec![1],
            vec![1, 0, 0, 0, 0],
            vec![2, 1, 0, 0, 0],
            vec![1, 1, 0, 0, 0, 0],
        ] {
            assert!(lease_token(&reply).is_err());
        }
    }
    #[test]
    fn a_bounded_local_request_never_waits_forever_for_another_settings_owner() {
        let ctx = Ctx::for_test();
        let _busy = ctx.dongle.rpc.lock().unwrap();
        let start = Instant::now();
        assert!(
            lock_transaction(&ctx, "test-board", Some(start + Duration::from_millis(20))).is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn named_control_lock_serializes_the_same_serial_in_both_cases() {
        let serial = format!("rpc-test-{}", std::process::id());
        let deadline = Instant::now() + ADMISSION_WAIT;
        let owner = BusTransaction::acquire(&serial, deadline).unwrap();
        thread::scope(|s| {
            s.spawn(|| {
                assert!(BusTransaction::acquire(
                    &serial.to_uppercase(),
                    Instant::now() + Duration::from_millis(25)
                )
                .is_err());
                assert!(BusTransaction::acquire(&format!("{serial}-other"), deadline).is_ok());
            })
            .join()
            .unwrap();
        });
        drop(owner);
        thread::spawn(move || drop(BusTransaction::acquire(&serial, deadline).unwrap()))
            .join()
            .unwrap();
    }
    #[test]
    fn cache_envelope_keeps_report_age_and_revision_separate() {
        assert!(cached_report(&[]).unwrap().is_none());
        for size in 1..=8 {
            assert!(cached_report(&vec![1; size]).is_err());
        }
        assert!(cached_report(&[0; 9]).is_err());
        assert!(cached_report(&[1; 513]).is_err());
        let bytes = [
            123u32.to_le_bytes().as_slice(),
            u32::MAX.to_le_bytes().as_slice(),
            &[4, 0, 4, 0, 6],
        ]
        .concat();
        let cached = cached_report(&bytes).unwrap().unwrap();
        assert_eq!(cached.age_ms, 123);
        assert_eq!(cached.revision, u32::MAX);
        assert_eq!(cached.packet, [4, 0, 4, 0, 6]);
    }
    #[test]
    fn reports_reject_unknown_and_inconsistent_bounds() {
        let mut b = [0; 64];
        b[..7].copy_from_slice(&HEADER);
        assert!(parse(&b).is_ok());
        for (i, v) in [(0, 2), (5, 2), (7, 9), (21, 5), (20, 43), (63, 1), (18, 1)] {
            let mut bad = b;
            bad[i] = v;
            assert!(parse(&bad).is_err(), "{i}");
        }
        b[21] = 3;
        b[16] = 255;
        b[17] = 1;
        b[20] = 42;
        assert!(parse(&b).is_ok());
        b[17] = 2;
        assert!(parse(&b).is_err());
    }
    #[test]
    fn fragments_pin_generation_and_do_not_include_unwritten_bytes() {
        for n in 1..=512 {
            let payload = vec![0x77; n];
            for (i, chunk) in payload.chunks(CHUNK).enumerate() {
                let b = packet(1, 9, 11, n, i * CHUNK, chunk).unwrap();
                assert_eq!(&b[8..12], &9u32.to_le_bytes());
                assert_eq!(&b[12..16], &11u32.to_le_bytes());
                assert_eq!(&b[22..22 + chunk.len()], chunk);
                assert!(b[22 + chunk.len()..].iter().all(|b| *b == 0));
            }
        }
        assert!(packet(1, 9, 0, 1, 0, &[1]).is_err());
        assert!(packet(1, 9, 1, 513, 0, &[1]).is_err());
    }
}
