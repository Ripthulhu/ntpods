//! Local Plex Companion control; never send a global Play/Pause toggle.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, GUID, HSTRING, PCWSTR};
use windows::Data::Xml::Dom::{XmlDocument, XmlElement, XmlLoadSettings};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::{
    AudioSessionDisconnectReason, AudioSessionState, AudioSessionStateActive,
    AudioSessionStateExpired, AudioSessionStateInactive, IAudioSessionControl2,
    IAudioSessionEvents, IAudioSessionEvents_Impl, IAudioSessionManager2,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

const MAX_RESPONSE: usize = 32 * 1024;
static COMMAND_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, PartialEq, Eq)]
struct Timeline {
    state: String,
    key: String,
    item: String,
    queue: String,
    version: String,
    time: String,
}

impl Timeline {
    fn same_item(&self, other: &Self) -> bool {
        self.key == other.key
            && self.item == other.item
            && self.queue == other.queue
            && self.version == other.version
    }

    fn may_resume(&self, current: &Self) -> bool {
        current.state == "paused" && self.same_item(current)
    }
}

pub struct Paused {
    audio: IAudioSessionControl2,
    observer: IAudioSessionEvents,
    claim: Arc<RenderPauseClaim>,
    player: String,
    timeline: Timeline,
}

#[derive(Default)]
struct RenderPauseClaim(AtomicU8);

impl RenderPauseClaim {
    fn observe(&self, state: AudioSessionState) {
        let _ = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |previous| {
                Some(
                    if previous == 2
                        || state == AudioSessionStateExpired
                        || (state == AudioSessionStateActive && previous == 1)
                    {
                        2
                    } else if state == AudioSessionStateInactive {
                        1
                    } else if state == AudioSessionStateActive {
                        previous
                    } else {
                        2
                    },
                )
            });
    }

    fn may_resume(&self) -> bool {
        self.0.load(Ordering::Acquire) != 2
    }
}

#[implement(IAudioSessionEvents)]
struct RenderObserver(Arc<RenderPauseClaim>);

#[allow(non_snake_case)]
impl IAudioSessionEvents_Impl for RenderObserver_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(
        &self,
        _: u32,
        _: *const f32,
        _: u32,
        _: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, state: AudioSessionState) -> windows::core::Result<()> {
        self.0.observe(state);
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> windows::core::Result<()> {
        self.0.observe(AudioSessionStateExpired);
        Ok(())
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        let _ = unsafe {
            self.audio
                .UnregisterAudioSessionNotification(&self.observer)
        };
    }
}

fn plexamp_audio(address: Option<u64>) -> Option<IAudioSessionControl2> {
    unsafe {
        let device = crate::volume::output_device_for(address).ok()?;
        let manager = device
            .Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)
            .ok()?;
        let sessions = manager.GetSessionEnumerator().ok()?;
        for i in 0..sessions.GetCount().ok()? {
            let session = sessions
                .GetSession(i)
                .ok()?
                .cast::<IAudioSessionControl2>()
                .ok()?;
            if session.GetState().ok()? != AudioSessionStateActive {
                continue;
            }
            let process = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                session.GetProcessId().ok()?,
            );
            if process.is_null() {
                continue;
            }
            let mut path = [0u16; 32768];
            let mut length = path.len() as u32;
            let read = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length);
            CloseHandle(process);
            if read != 0
                && String::from_utf16_lossy(&path[..length as usize])
                    .rsplit('\\')
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case("Plexamp.exe"))
            {
                return Some(session);
            }
        }
    }
    None
}

fn request(path: &str, target: Option<&str>) -> Option<String> {
    request_until(path, target, Instant::now() + Duration::from_millis(300)).ok()
}

fn request_until(path: &str, target: Option<&str>, deadline: Instant) -> io::Result<String> {
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .map(|left| left.min(Duration::from_millis(100)))
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
    };
    let mut stream =
        TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], 32500)), remaining()?)?;
    stream.set_write_timeout(Some(remaining()?))?;
    let target_header = match target {
        Some(id) if valid_player_id(id) => format!("X-Plex-Target-Client-Identifier: {id}\r\n"),
        Some(_) => return Err(io::ErrorKind::InvalidInput.into()),
        None => String::new(),
    };
    let command = COMMAND_ID.fetch_add(1, Ordering::Relaxed);
    let path = if target.is_some() {
        format!("{path}&commandID={command}")
    } else {
        path.into()
    };
    let pid = std::process::id();
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:32500\r\nX-Plex-Client-Identifier: ntpods-ear-detection-{pid}\r\nX-Plex-Product: NTPods\r\n{target_header}Connection: close\r\n\r\n")?;
    let mut bytes = Vec::new();
    loop {
        let timeout = remaining()?;
        if bytes.len() > MAX_RESPONSE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Some(body) = response_body(&bytes) {
            return Ok(body.to_owned());
        }
        stream.set_read_timeout(Some(timeout))?;
        let mut buffer = [0; 4096];
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
}

pub(crate) fn companion_player(required: bool) -> Result<Option<String>, ()> {
    read_companion_player(
        required,
        Instant::now() + Duration::from_millis(150),
        request_until,
    )
}

fn read_companion_player(
    required: bool,
    deadline: Instant,
    mut get: impl FnMut(&str, Option<&str>, Instant) -> io::Result<String>,
) -> Result<Option<String>, ()> {
    if Instant::now() >= deadline {
        return Err(());
    }
    let resources = match get("/resources", None, deadline) {
        Ok(resources) => resources,
        Err(error) if !required && error.kind() == io::ErrorKind::ConnectionRefused => {
            return Ok(None)
        }
        Err(_) => return Err(()),
    };
    let id = player(&resources).ok_or(())?;
    let current =
        timeline(&get("/player/timeline/poll?wait=0", Some(&id), deadline).map_err(|_| ())?)
            .ok_or(())?;
    if Instant::now() >= deadline {
        return Err(());
    }
    match current.state.as_str() {
        "playing" => Ok(Some(format!("plexamp:{id}"))),
        "paused" | "stopped" => Ok(None),
        _ => Err(()),
    }
}

fn response_body(bytes: &[u8]) -> Option<&str> {
    if bytes.len() > MAX_RESPONSE {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let (headers, body) = text.split_once("\r\n\r\n")?;
    let mut lines = headers.lines();
    let mut status = lines.next()?.split_whitespace();
    if !matches!(status.next()?, "HTTP/1.0" | "HTTP/1.1") || status.next()? != "200" {
        return None;
    }
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return None;
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return None;
            }
            length = Some(value.trim().parse::<usize>().ok()?);
        }
    }
    (body.len() == length?).then_some(body)
}

fn valid_player_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn elements(xml: &str, path: &str) -> Option<Vec<XmlElement>> {
    let settings = XmlLoadSettings::new().ok()?;
    settings.SetProhibitDtd(true).ok()?;
    settings.SetResolveExternals(false).ok()?;
    settings.SetMaxElementDepth(8).ok()?;
    let doc = XmlDocument::new().ok()?;
    doc.LoadXmlWithSettings(&HSTRING::from(xml), &settings)
        .ok()?;
    let nodes = doc.SelectNodes(&HSTRING::from(path)).ok()?;
    (0..nodes.Length().ok()?)
        .map(|i| nodes.Item(i).ok()?.cast().ok())
        .collect()
}

fn attribute(element: &XmlElement, name: &str) -> Option<String> {
    let value = element.GetAttribute(&HSTRING::from(name)).ok()?.to_string();
    (!value.is_empty()).then_some(value)
}

fn player(xml: &str) -> Option<String> {
    let players = elements(xml, "/MediaContainer/Player")?;
    if players.len() != 1 || attribute(&players[0], "product")? != "Plexamp" {
        return None;
    }
    let id = attribute(&players[0], "machineIdentifier")?;
    valid_player_id(&id).then_some(id)
}

fn timeline(xml: &str) -> Option<Timeline> {
    let rows = elements(xml, "/MediaContainer/Timeline[@type='music']")?;
    if rows.len() != 1 {
        return None;
    }
    let row = &rows[0];
    Some(Timeline {
        state: attribute(row, "state")?,
        key: attribute(row, "key")?,
        item: attribute(row, "playQueueItemID")?,
        queue: attribute(row, "playQueueID")?,
        version: attribute(row, "playQueueVersion")?,
        time: attribute(row, "time")?,
    })
}

pub fn pause(address: Option<u64>, permitted: impl FnOnce() -> bool) -> Option<Paused> {
    let audio = plexamp_audio(address)?;
    let player = player(&request("/resources", None)?)?;
    let before = timeline(&request("/player/timeline/poll?wait=0", Some(&player))?)?;
    if before.state != "playing" {
        return None;
    }
    let claim = Arc::new(RenderPauseClaim::default());
    let observer: IAudioSessionEvents = RenderObserver(claim.clone()).into();
    unsafe {
        audio.RegisterAudioSessionNotification(&observer).ok()?;
    }
    let mut paused = Paused {
        audio,
        observer,
        claim,
        player,
        timeline: before,
    };
    if !permitted() {
        return None;
    }
    request("/player/playback/pause?type=music", Some(&paused.player))?;
    let after = timeline(&request(
        "/player/timeline/poll?wait=0",
        Some(&paused.player),
    )?)?;
    if after.state != "paused" || !paused.timeline.same_item(&after) {
        return None;
    }
    paused.timeline = after;
    // The HTTP position can advance after Pause; actual render events track user playback.
    paused
        .claim
        .observe(unsafe { paused.audio.GetState().ok()? });
    Some(paused)
}

impl Paused {
    pub fn resume(self, permitted: impl FnOnce() -> bool) -> bool {
        (|| -> Option<()> {
            if !self.claim.may_resume() {
                crate::log("media: Plexamp resume refused: intervening playback or session change");
                return None;
            }
            if unsafe { self.audio.GetState().ok()? } == AudioSessionStateExpired {
                crate::log("media: Plexamp resume refused: audio session expired");
                return None;
            }
            resume_player(
                &self.player,
                &self.timeline,
                request,
                crate::media::companion_players,
                || permitted() && self.claim.may_resume(),
            )
        })()
        .is_some()
    }
}

fn resume_player(
    id: &str,
    paused: &Timeline,
    mut send: impl FnMut(&str, Option<&str>) -> Option<String>,
    mut players: impl FnMut() -> Result<Vec<String>, ()>,
    permitted: impl FnOnce() -> bool,
) -> Option<()> {
    let mut idle = || {
        let quiet = players().is_ok_and(|playing| playing.is_empty());
        if !quiet {
            crate::log("media: Plexamp resume refused: Windows playback active or unknown");
        }
        quiet
    };
    if !idle() {
        return None;
    }
    if player(&send("/resources", None)?)? != id {
        crate::log("media: Plexamp resume refused: player changed");
        return None;
    }
    let current = timeline(&send("/player/timeline/poll?wait=0", Some(id))?)?;
    if !paused.may_resume(&current) {
        crate::log("media: Plexamp resume refused: track or playback state changed");
        return None;
    }
    // Another Windows session can start during the two Plexamp requests.
    if !idle() || !permitted() {
        return None;
    }
    send("/player/playback/play?type=music", Some(id))?;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(state: &str, time: &str) -> Timeline {
        Timeline {
            state: state.into(),
            key: "/library/metadata/1".into(),
            item: "2".into(),
            queue: "3".into(),
            version: "1".into(),
            time: time.into(),
        }
    }

    const RESOURCES: &str = "<MediaContainer><Player product='Plexamp' machineIdentifier='test-player'/></MediaContainer>";

    fn companion_timeline(state: &str, key: &str, time: &str) -> String {
        format!("<MediaContainer><Timeline type='music' state='{state}' key='{key}' playQueueItemID='2' playQueueID='3' playQueueVersion='1' time='{time}'/></MediaContainer>")
    }

    #[test]
    fn cached_xml_factories_survive_sequential_disposable_com_workers() {
        for _ in 0..8 {
            std::thread::spawn(|| {
                crate::media::init();
                assert_eq!(player(RESOURCES).as_deref(), Some("test-player"));
                assert_eq!(timeline(&companion_timeline("playing", "track", "100")).unwrap().state, "playing");
            }).join().unwrap();
        }
    }

    #[test]
    fn companion_reads_actual_playback_with_one_shared_deadline_and_stable_identity() {
        crate::media::init();
        for (state, expected) in [
            ("playing", Some("plexamp:test-player")),
            ("paused", None),
            ("stopped", None),
        ] {
            for (key, time) in [("track-one", "100"), ("track-two", "300")] {
                let deadline = Instant::now() + Duration::from_secs(1);
                let mut requests = 0;
                let found = read_companion_player(true, deadline, |path, target, until| {
                    assert_eq!(until, deadline);
                    requests += 1;
                    match requests {
                        1 => {
                            assert_eq!((path, target), ("/resources", None));
                            Ok(RESOURCES.into())
                        }
                        2 => {
                            assert_eq!(
                                (path, target),
                                ("/player/timeline/poll?wait=0", Some("test-player"))
                            );
                            Ok(companion_timeline(state, key, time))
                        }
                        _ => panic!("only two bounded reads"),
                    }
                });
                assert_eq!(found, Ok(expected.map(str::to_owned)));
                assert_eq!(requests, 2);
            }
        }
    }

    #[test]
    fn companion_fails_closed_on_stale_failed_or_ambiguous_playback_evidence() {
        crate::media::init();
        assert_eq!(
            read_companion_player(
                true,
                Instant::now() - Duration::from_millis(1),
                |_, _, _| panic!("expired before I/O")
            ),
            Err(())
        );
        for required in [true, false] {
            for failure in [
                io::ErrorKind::TimedOut,
                io::ErrorKind::UnexpectedEof,
                io::ErrorKind::InvalidData,
            ] {
                assert_eq!(
                    read_companion_player(
                        required,
                        Instant::now() + Duration::from_secs(1),
                        |_, _, _| Err(failure.into())
                    ),
                    Err(())
                );
            }
        }
        assert_eq!(
            read_companion_player(
                true,
                Instant::now() + Duration::from_secs(1),
                |_, _, _| Err(io::ErrorKind::ConnectionRefused.into())
            ),
            Err(())
        );
        assert_eq!(
            read_companion_player(false, Instant::now() + Duration::from_secs(1), |_, _, _| {
                Err(io::ErrorKind::ConnectionRefused.into())
            }),
            Ok(None)
        );
        for resources in ["<MediaContainer/>", "<MediaContainer><Player product='Plexamp' machineIdentifier='one'/><Player product='Plexamp' machineIdentifier='two'/></MediaContainer>"] {
            assert_eq!(read_companion_player(true, Instant::now() + Duration::from_secs(1), |_, _, _| Ok(resources.into())), Err(()));
        }
        assert_eq!(
            read_companion_player(
                true,
                Instant::now() + Duration::from_secs(1),
                |path, _, _| {
                    if path == "/resources" {
                        Ok(RESOURCES.into())
                    } else {
                        Err(io::ErrorKind::TimedOut.into())
                    }
                }
            ),
            Err(())
        );
    }

    #[test]
    fn resume_requires_all_windows_players_idle_before_and_after_the_timeline_read() {
        use std::cell::Cell;
        crate::media::init();
        let paused = track("paused", "100");
        let quiet = || Ok(Vec::<String>::new());
        let busy = || Ok(vec!["other-player".to_owned()]);
        for (before, after, expected_reads, play) in [
            (busy(), quiet(), 0, false),
            (Err(()), quiet(), 0, false),
            (quiet(), busy(), 2, false),
            (quiet(), Err(()), 2, false),
            (quiet(), quiet(), 2, true),
        ] {
            let reads = Cell::new(0);
            let mut plays = 0;
            let result = resume_player(
                "test-player",
                &paused,
                |path, target| match (path, target) {
                    ("/resources", None) => {
                        reads.set(1);
                        Some(RESOURCES.into())
                    }
                    ("/player/timeline/poll?wait=0", Some("test-player")) => {
                        reads.set(2);
                        Some(companion_timeline("paused", &paused.key, "101"))
                    }
                    ("/player/playback/play?type=music", Some("test-player")) => {
                        plays += 1;
                        Some(String::new())
                    }
                    _ => panic!("unexpected Plexamp command"),
                },
                || if reads.get() < 2 { before.clone() } else { after.clone() },
                || true,
            );
            assert_eq!(reads.get(), expected_reads);
            assert_eq!(result.is_some(), play);
            assert_eq!(plays, u8::from(play));
        }
    }

    #[test]
    fn resume_requires_the_same_paused_track_but_allows_reported_position_drift() {
        let paused = track("paused", "100");
        assert!(paused.may_resume(&track("paused", "100")));
        assert!(paused.may_resume(&track("paused", "479")));
        for field in ["state", "key", "item", "queue", "version"] {
            let mut current = track("paused", "100");
            match field {
                "state" => current.state = "playing".into(),
                "key" => current.key = "other".into(),
                "item" => current.item = "other".into(),
                "queue" => current.queue = "other".into(),
                _ => current.version = "2".into(),
            }
            assert!(!paused.may_resume(&current), "{field}");
        }
    }

    #[test]
    fn render_events_revoke_resume_after_manual_playback_even_if_paused_again() {
        let claim = RenderPauseClaim::default();
        claim.observe(AudioSessionStateActive);
        assert!(claim.may_resume());
        claim.observe(AudioSessionStateInactive);
        claim.observe(AudioSessionStateInactive);
        assert!(claim.may_resume());
        claim.observe(AudioSessionStateActive);
        claim.observe(AudioSessionStateInactive);
        assert!(!claim.may_resume());
        let expired = RenderPauseClaim::default();
        expired.observe(AudioSessionStateExpired);
        assert!(!expired.may_resume());
    }

    #[test]
    fn http_rejects_truncated_oversized_redirected_or_ambiguous_responses() {
        assert_eq!(
            response_body(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"),
            Some("ok")
        );
        for response in [
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\no",
            "HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\n\r\n",
        ] {
            assert!(response_body(response.as_bytes()).is_none());
        }
        assert!(response_body(&vec![b'x'; MAX_RESPONSE + 1]).is_none());
        assert!(!valid_player_id("id\r\nInjected: header"));
        assert!(!valid_player_id(""));
    }

    #[test]
    fn xml_requires_one_local_player_and_one_complete_music_timeline() {
        crate::media::init();
        assert_eq!(player("<MediaContainer><Player product='Plexamp' machineIdentifier='test-player'/></MediaContainer>"), Some("test-player".into()));
        assert!(player("<MediaContainer><Player product='Other' machineIdentifier='test-player'/></MediaContainer>").is_none());
        assert!(player("<MediaContainer><Player product='Plexamp'/><Player product='Plexamp'/></MediaContainer>").is_none());
        assert!(player("<!DOCTYPE MediaContainer [<!ENTITY x SYSTEM 'file:///private'>]><MediaContainer>&x;</MediaContainer>").is_none());
        assert!(timeline(
            "<MediaContainer><Timeline type='music' state='paused'/></MediaContainer>"
        )
        .is_none());
        assert!(timeline(
            "<MediaContainer><Timeline type='video' state='paused'/></MediaContainer>"
        )
        .is_none());
        assert!(timeline("<MediaContainer").is_none());
        assert_eq!(timeline("<MediaContainer><Timeline type='music' state='paused' key='/library/metadata/1' playQueueItemID='2' playQueueID='3' playQueueVersion='1' time='100'/></MediaContainer>"), Some(track("paused", "100")));
    }

    #[test]
    #[ignore = "Requires local Plexamp with a loaded track; does not change playback"]
    fn local_player_and_timeline_can_be_read_without_credentials() {
        crate::media::init();
        let id = player(&request("/resources", None).expect("Plexamp resources")).unwrap();
        let snapshot = timeline(
            &request("/player/timeline/poll?wait=0", Some(&id)).expect("Plexamp timeline"),
        )
        .unwrap();
        assert!(matches!(snapshot.state.as_str(), "playing" | "paused"));
    }
}
