use ntpods_ipc::{valid_game_target_ms, PlaybackBitrate, PlaybackLinkSettings, PlaybackMode, Snapshot};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct Selection {
    pub mode: PlaybackMode,
    pub revision: u64,
    pub cancel: Option<Arc<AtomicBool>>,
    pub(super) mic_restart: Option<MicRestart>,
    pub bitrates: [PlaybackBitrate; 2],
    pub link: PlaybackLinkSettings,
    pub game_mode: GameMode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RestartOwner {
    pub address: u64,
    pub intent: u64,
    pub connection: u64,
    pub revision: u64,
}

pub(super) struct MicRestart {
    pub owner: RestartOwner,
    pub ready: Option<std::sync::mpsc::SyncSender<RestartOutcome>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RestartOutcome {
    Ready,
    Suspended,
    Failed,
}

pub const DEFAULT_GAME_TARGET_MS: u16 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GameMode {
    enabled: bool,
    #[serde(default, deserialize_with = "saved_game_target")]
    target_ms: u16,
    #[serde(default)]
    adaptive: bool,
}

fn saved_game_target<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    // Treat an unreadable target like a missing one so decode preserves the saved switch.
    let value = serde::Deserialize::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Default for GameMode {
    fn default() -> Self {
        Self::new(true, DEFAULT_GAME_TARGET_MS, false)
    }
}

impl GameMode {
    fn new(enabled: bool, target_ms: u16, adaptive: bool) -> Self {
        Self {
            enabled,
            target_ms,
            // Adaptive buffering can raise the receiver target only up to 60 ms.
            adaptive: adaptive && target_ms < 60,
        }
    }

    pub fn requested(
        self,
        enabled: bool,
        target_ms: Option<u16>,
        adaptive: Option<bool>,
    ) -> io::Result<Self> {
        let target_ms = target_ms.unwrap_or(self.target_ms);
        if !valid_game_target_ms(target_ms) {
            return Err(io::Error::other("Choose a supported Game Mode target."));
        }
        Ok(Self::new(enabled, target_ms, adaptive.unwrap_or(self.adaptive)))
    }

    pub fn publish(self, state: &mut Snapshot) {
        state.playback_game_mode = Some(self.enabled);
        state.playback_game_target_ms = Some(self.target_ms);
        state.playback_game_adaptive = Some(self.adaptive);
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        // Earlier releases saved just the switch.
        if let Ok(enabled) = serde_json::from_slice::<bool>(bytes) {
            return Some(Self { enabled, ..Self::default() });
        }
        let mut game: Self = serde_json::from_slice(bytes).ok()?;
        if !valid_game_target_ms(game.target_ms) {
            game.target_ms = DEFAULT_GAME_TARGET_MS;
        }
        Some(Self::new(game.enabled, game.target_ms, game.adaptive))
    }
}

impl Selection {
    pub fn new(mode: PlaybackMode) -> Self {
        Self {
            mode,
            revision: 0,
            cancel: None,
            mic_restart: None,
            bitrates: [PlaybackBitrate::default(); 2],
            link: PlaybackLinkSettings::default(),
            game_mode: GameMode::default(),
        }
    }

    pub fn change(
        &mut self,
        mode: PlaybackMode,
        retry: bool,
        microphone_busy: bool,
        persist: impl FnOnce(PlaybackMode) -> io::Result<()>,
    ) -> io::Result<bool> {
        if mode == PlaybackMode::Windows {
            return Err(io::Error::other(
                "Restore the Windows driver from the installer.",
            ));
        }
        if !retry && self.mode == mode {
            return Ok(false);
        }
        if microphone_busy {
            return Err(io::Error::other(
                "Stop the microphone before changing playback.",
            ));
        }
        persist(mode)?;
        self.stop();
        self.mode = mode;
        self.revision = self.revision.wrapping_add(1);
        Ok(true)
    }

    pub fn stop(&self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Release);
        }
    }

    pub fn should_attempt(
        &self,
        attempted: Option<u64>,
        stopped: bool,
        state: &Snapshot,
        drained_restart: bool,
        mic_on: bool,
        audio_requested: bool,
    ) -> bool {
        audio_requested && state.connected && !state.link_stale
            && !stopped && attempted != Some(self.revision)
            // A command reserves the transition before a new capture client can start.
            && (matches!(state.playback_state.as_str(), "starting" | "stopping")
                || (!mic_on && !state.mic_uplink_active
                    && (drained_restart && state.mic_state == "recovering"
                        || !matches!(state.mic_state.as_str(), "starting" | "capturing" | "stopping" | "recovering"))))
    }

    pub fn uses_bitrate(&self, mode: PlaybackMode, active: Option<PlaybackMode>) -> bool {
        mode == self.mode
            || active == Some(mode)
            || (active.is_none() && self.mode == PlaybackMode::AacEld && mode == PlaybackMode::Aac)
    }

    pub fn change_bitrate(
        &mut self,
        mode: PlaybackMode,
        bitrate: PlaybackBitrate,
        active: Option<PlaybackMode>,
        busy: bool,
        persist: impl FnOnce([PlaybackBitrate; 2]) -> io::Result<()>,
    ) -> io::Result<bool> {
        validate_bitrate(mode, bitrate)?;
        let index = usize::from(mode == PlaybackMode::AacEld);
        if self.bitrates[index] == bitrate {
            return Ok(false);
        }
        let affects_playback = self.uses_bitrate(mode, active);
        if busy && affects_playback {
            return Err(io::Error::other(
                "Stop the microphone before changing playback.",
            ));
        }
        let mut next = self.bitrates;
        next[index] = bitrate;
        persist(next)?;
        self.bitrates = next;
        if affects_playback {
            self.stop();
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(true)
    }

    pub fn uses_link(&self, active: Option<PlaybackMode>) -> bool {
        active.unwrap_or(self.mode) == PlaybackMode::AacEld && self.bitrates[1].variable
    }

    pub fn change_game_mode(
        &mut self,
        enabled: bool,
        target_ms: Option<u16>,
        adaptive: Option<bool>,
        busy: bool,
        persist: impl FnOnce(GameMode) -> io::Result<()>,
    ) -> io::Result<bool> {
        let next = self.game_mode.requested(enabled, target_ms, adaptive)?;
        if self.game_mode == next {
            return Ok(false);
        }
        if busy {
            return Err(io::Error::other(
                "Stop the microphone before changing playback.",
            ));
        }
        persist(next)?;
        // The stream owns the buffer transition; keep its existing PCM and session.
        self.game_mode = next;
        Ok(true)
    }

    pub fn change_link(
        &mut self,
        settings: PlaybackLinkSettings,
        active: Option<PlaybackMode>,
        busy: bool,
        persist: impl FnOnce(PlaybackLinkSettings) -> io::Result<()>,
    ) -> io::Result<bool> {
        if !settings.is_valid() {
            return Err(io::Error::other(
                "Frame limit must be between 128 and 256 kbps.",
            ));
        }
        if settings == self.link {
            return Ok(false);
        }
        let affects_playback = self.uses_link(active);
        if busy && affects_playback {
            return Err(io::Error::other(
                "Stop the microphone before changing playback.",
            ));
        }
        persist(settings)?;
        self.link = settings;
        if affects_playback {
            self.stop();
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(true)
    }
}

pub fn validate_bitrate(mode: PlaybackMode, bitrate: PlaybackBitrate) -> io::Result<()> {
    let range = match mode {
        PlaybackMode::Aac => 96..=512,
        PlaybackMode::AacEld => 128..=256,
        PlaybackMode::Windows => return Err(io::Error::other("Select AAC or AAC-ELD.")),
    };
    if !range.contains(&bitrate.kbps) {
        return Err(io::Error::other("Bitrate is outside the supported range."));
    }
    if bitrate.variable
        && (mode != PlaybackMode::AacEld || !bitrate.best_effort || bitrate.kbps != 256)
    {
        return Err(io::Error::other(
            "Variable bitrate requires the AAC-ELD profile.",
        ));
    }
    Ok(())
}

pub fn attempted_revision(attempted: Option<(u64, u64)>, intent: u64) -> Option<u64> {
    attempted
        .filter(|(_, previous)| *previous == intent)
        .map(|(revision, _)| revision)
}

pub fn microphone_busy(state: &Snapshot, capture_active: bool, mic_on: bool) -> bool {
    capture_active
        || mic_on
        || state.mic_capture_active
        || state.mic_uplink_active
        || matches!(
            state.mic_state.as_str(),
            "starting" | "capturing" | "stopping" | "recovering"
        )
}

fn path() -> io::Result<std::path::PathBuf> {
    Ok(std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .ok_or_else(|| io::Error::other("Local app data is unavailable"))?,
    )
    .join("NTPods")
    .join("playback-mode.json"))
}

pub fn load() -> PlaybackMode {
    normalize_mode(
        path()
            .ok()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default(),
    )
}

fn normalize_mode(mode: PlaybackMode) -> PlaybackMode {
    match mode {
        PlaybackMode::Windows => PlaybackMode::AacEld,
        mode => mode,
    }
}

pub fn load_bitrates() -> [PlaybackBitrate; 2] {
    path()
        .ok()
        .and_then(|path| std::fs::read(path.with_file_name("playback-bitrates.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<[PlaybackBitrate; 2]>(&bytes).ok())
        .filter(|values| {
            validate_bitrate(PlaybackMode::Aac, values[0]).is_ok()
                && validate_bitrate(PlaybackMode::AacEld, values[1]).is_ok()
        })
        .unwrap_or([PlaybackBitrate::default(); 2])
}

pub fn save_bitrates(values: [PlaybackBitrate; 2]) -> io::Result<()> {
    crate::persist_preference("playback-bitrates.json", &serde_json::to_vec(&values)?)
}

pub fn load_link() -> PlaybackLinkSettings {
    path()
        .ok()
        .and_then(|path| std::fs::read(path.with_file_name("playback-link.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<PlaybackLinkSettings>(&bytes).ok())
        .filter(|settings| settings.is_valid())
        .unwrap_or_default()
}

pub fn save_link(settings: PlaybackLinkSettings) -> io::Result<()> {
    crate::persist_preference("playback-link.json", &serde_json::to_vec(&settings)?)
}

pub fn load_game_mode() -> GameMode {
    path()
        .ok()
        .and_then(|path| std::fs::read(path.with_file_name("playback-game-mode.json")).ok())
        .and_then(|bytes| GameMode::decode(&bytes))
        .unwrap_or_default()
}

pub fn save_game_mode(game: GameMode) -> io::Result<()> {
    crate::persist_preference("playback-game-mode.json", &serde_json::to_vec(&game)?)
}

pub fn save(mode: PlaybackMode) -> io::Result<()> {
    crate::persist_preference("playback-mode.json", &serde_json::to_vec(&mode)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_mode_persists_before_publishing_without_replacing_the_stream() {
        let mut selected = Selection::new(PlaybackMode::AacEld);
        let cancel = Arc::new(AtomicBool::new(false));
        selected.cancel = Some(cancel.clone());
        assert_eq!(selected.game_mode, GameMode::default());
        assert!(!selected.game_mode.adaptive);
        assert!(selected
            .change_game_mode(true, Some(15), Some(true), true, |_| panic!("busy"))
            .is_err());
        assert!(selected
            .change_game_mode(false, Some(15), Some(true), false, |_| {
                Err(io::Error::other("disk full"))
            })
            .is_err());
        assert!(selected
            .change_game_mode(true, Some(16), None, false, |_| panic!("invalid"))
            .is_err());
        assert_eq!(selected.game_mode, GameMode::default());
        assert!(selected
            .change_game_mode(true, None, None, true, |_| panic!("no change"))
            .is_ok_and(|changed| !changed));
        assert!(selected
            .change_game_mode(false, Some(15), Some(true), false, |game| {
                assert_eq!(game, GameMode::new(false, 15, true));
                Ok(())
            })
            .unwrap());
        assert!(!selected.game_mode.enabled);
        assert!(selected
            .change_game_mode(true, None, None, false, |_| Ok(()))
            .unwrap());
        let mut state = Snapshot::default();
        selected.game_mode.publish(&mut state);
        assert_eq!(state.playback_game_mode, Some(true));
        assert_eq!(state.playback_game_target_ms, Some(15));
        assert_eq!(state.playback_game_adaptive, Some(true));
        assert!(selected
            .change_game_mode(true, Some(30), None, false, |_| Ok(()))
            .unwrap());
        assert_eq!(selected.game_mode.target_ms, 30);
        assert!(selected.game_mode.adaptive);
        assert!(selected
            .change_game_mode(true, None, Some(false), false, |_| Ok(()))
            .unwrap());
        assert!(!selected.game_mode.adaptive);
        assert_eq!(selected.game_mode.target_ms, 30);
        assert_eq!(selected.revision, 0);
        assert!(!cancel.load(Ordering::Acquire));
    }

    #[test]
    fn maximum_game_target_clears_adaptive_until_it_is_requested_again() {
        let mut selected = Selection::new(PlaybackMode::AacEld);
        for adaptive in [None, Some(true)] {
            selected.game_mode = GameMode::new(true, 15, true);
            assert!(selected
                .change_game_mode(true, Some(60), adaptive, false, |game| {
                    assert!(!game.adaptive);
                    Ok(())
                })
                .unwrap());
            assert!(selected
                .change_game_mode(true, Some(15), None, false, |_| Ok(()))
                .unwrap());
            assert!(!selected.game_mode.adaptive);
            assert!(selected
                .change_game_mode(true, None, Some(true), false, |_| Ok(()))
                .unwrap());
            assert!(selected.game_mode.adaptive);
        }
    }

    #[test]
    fn game_target_survives_restart_and_legacy_switches_keep_the_default() {
        for enabled in [false, true] {
            let legacy = GameMode::decode(&serde_json::to_vec(&enabled).unwrap()).unwrap();
            assert_eq!(legacy, GameMode::new(enabled, 60, false));
            for target_ms in [15, 30, 60] {
                for adaptive in [false, true] {
                    let game = GameMode {
                        enabled,
                        target_ms,
                        adaptive,
                    };
                    let saved = serde_json::to_vec(&game).unwrap();
                    let loaded = GameMode::decode(&saved).unwrap();
                    assert_eq!(loaded.enabled, enabled);
                    assert_eq!(loaded.target_ms, target_ms);
                    assert_eq!(loaded.adaptive, adaptive && target_ms != 60);
                }
            }
        }
        let legacy = GameMode::decode(br#"{"enabled":true,"target_ms":15}"#).unwrap();
        assert_eq!(legacy, GameMode::new(true, 15, false));
        let missing = GameMode::decode(br#"{"enabled":false,"adaptive":true}"#).unwrap();
        assert_eq!(missing, GameMode::new(false, 60, false));
        assert!(GameMode::decode(br#"{"enabled":true,"target_ms":15,"adaptive":1}"#).is_none());
    }

    #[test]
    fn invalid_saved_target_keeps_game_mode_off() {
        for target in ["1", "null", "-1", "65536", "65551", "30.0", r#""15""#] {
            let saved = format!(r#"{{"enabled":false,"target_ms":{target},"adaptive":true}}"#);
            assert_eq!(
                GameMode::decode(saved.as_bytes()),
                Some(GameMode::new(false, 60, false)),
                "{saved}"
            );
        }
    }

    #[test]
    fn link_preferences_are_bounded_and_persist_before_cancellation() {
        let mut selected = Selection::new(PlaybackMode::AacEld);
        selected.bitrates[1].variable = true;
        let cancel = Arc::new(AtomicBool::new(false));
        selected.cancel = Some(cancel.clone());
        let manual = PlaybackLinkSettings {
            mode: ntpods_ipc::PlaybackLinkMode::Manual,
            kbps: 174,
        };
        for invalid in [127, 257, u16::MAX] {
            assert!(selected
                .change_link(
                    PlaybackLinkSettings {
                        kbps: invalid,
                        ..manual
                    },
                    None,
                    false,
                    |_| panic!("invalid value persisted")
                )
                .is_err());
        }
        assert!(selected
            .change_link(manual, None, true, |_| panic!("busy stream changed"))
            .is_err());
        assert!(selected
            .change_link(manual, None, false, |_| Err(io::Error::other("disk full")))
            .is_err());
        assert_eq!(selected.link, PlaybackLinkSettings::default());
        assert_eq!(selected.revision, 0);
        assert!(!cancel.load(Ordering::Acquire));
        assert!(selected
            .change_link(manual, None, false, |value| {
                assert_eq!(value, manual);
                Ok(())
            })
            .unwrap());
        assert_eq!(selected.link, manual);
        assert_eq!(selected.revision, 1);
        assert!(cancel.load(Ordering::Acquire));
        assert!(!selected
            .change_link(manual, None, true, |_| panic!(
                "unchanged preference written"
            ))
            .unwrap());
    }

    #[test]
    fn dormant_link_choices_do_not_restart_aac_or_fixed_bitrate() {
        for (mode, active, variable) in [
            (PlaybackMode::Aac, Some(PlaybackMode::Aac), false),
            (PlaybackMode::AacEld, Some(PlaybackMode::Aac), true),
            (PlaybackMode::AacEld, Some(PlaybackMode::AacEld), false),
        ] {
            let mut selected = Selection::new(mode);
            selected.bitrates[1].variable = variable;
            let cancel = Arc::new(AtomicBool::new(false));
            selected.cancel = Some(cancel.clone());
            let value = PlaybackLinkSettings {
                mode: ntpods_ipc::PlaybackLinkMode::Automatic,
                ..PlaybackLinkSettings::default()
            };
            assert!(selected
                .change_link(value, active, true, |_| Ok(()))
                .unwrap());
            assert_eq!(selected.link, value);
            assert_eq!(selected.revision, 0);
            assert!(!cancel.load(Ordering::Acquire));
        }
    }

    #[test]
    fn variable_profile_is_opt_in_and_restarts_only_eld() {
        let variable = PlaybackBitrate {
            variable: true,
            ..PlaybackBitrate::default()
        };
        assert!(!PlaybackBitrate::default().variable);
        assert!(validate_bitrate(PlaybackMode::AacEld, variable).is_ok());
        assert!(validate_bitrate(PlaybackMode::Aac, variable).is_err());
        assert!(validate_bitrate(
            PlaybackMode::AacEld,
            PlaybackBitrate {
                best_effort: false,
                ..variable
            }
        )
        .is_err());
        assert!(validate_bitrate(
            PlaybackMode::AacEld,
            PlaybackBitrate {
                kbps: 192,
                ..variable
            }
        )
        .is_err());

        let mut selection = Selection::new(PlaybackMode::AacEld);
        let cancel = Arc::new(AtomicBool::new(false));
        selection.cancel = Some(cancel.clone());
        assert!(selection
            .change_bitrate(PlaybackMode::AacEld, variable, None, false, |values| {
                assert_eq!(values, [PlaybackBitrate::default(), variable]);
                Ok(())
            })
            .unwrap());
        assert_eq!(selection.revision, 1);
        assert!(cancel.load(Ordering::Acquire));
    }

    #[test]
    fn new_audio_intent_allows_reconnect_but_same_failure_requires_retry() {
        assert_eq!(attempted_revision(Some((4, 8)), 8), Some(4));
        assert_eq!(attempted_revision(Some((4, 8)), 9), None);
        assert_eq!(attempted_revision(None, 8), None);
    }

    #[test]
    fn legacy_and_missing_selections_use_eld_without_driver_rebinding() {
        assert_eq!(
            normalize_mode(PlaybackMode::default()),
            PlaybackMode::AacEld
        );
        assert_eq!(normalize_mode(PlaybackMode::Windows), PlaybackMode::AacEld);
    }

    #[test]
    fn saved_codec_preferences_are_preserved() {
        for (saved, expected) in [
            (r#""aac""#, PlaybackMode::Aac),
            (r#""aac_eld""#, PlaybackMode::AacEld),
        ] {
            assert_eq!(
                normalize_mode(serde_json::from_str(saved).unwrap()),
                expected
            );
        }
    }

    #[test]
    fn bitrate_preferences_are_separate_and_preserve_active_recording() {
        let mut selected = Selection::new(PlaybackMode::Aac);
        let cancel = Arc::new(AtomicBool::new(false));
        selected.cancel = Some(cancel.clone());
        let manual = PlaybackBitrate {
            variable: false,
            best_effort: false,
            kbps: 128,
        };
        assert!(selected
            .change_bitrate(PlaybackMode::AacEld, manual, None, true, |values| {
                assert_eq!(values[0], PlaybackBitrate::default());
                assert_eq!(values[1], manual);
                Ok(())
            })
            .unwrap());
        assert_eq!(selected.revision, 0);
        assert!(!cancel.load(Ordering::Acquire));
        assert!(selected
            .change_bitrate(PlaybackMode::Aac, manual, None, true, |_| panic!(
                "recording"
            ))
            .is_err());
        assert!(selected
            .change_bitrate(PlaybackMode::Aac, manual, None, false, |_| Err(
                io::Error::other("disk full")
            ))
            .is_err());
        assert_eq!(selected.bitrates[0], PlaybackBitrate::default());
        assert!(!cancel.load(Ordering::Acquire));
        assert!(selected
            .change_bitrate(PlaybackMode::Aac, manual, None, false, |_| Ok(()))
            .unwrap());
        assert_eq!(selected.revision, 1);
        assert!(cancel.load(Ordering::Acquire));
        assert!(!selected
            .change_bitrate(PlaybackMode::Aac, manual, None, false, |_| panic!(
                "unchanged"
            ))
            .unwrap());
        for (mode, kbps) in [
            (PlaybackMode::Windows, 256),
            (PlaybackMode::Aac, 95),
            (PlaybackMode::Aac, 513),
            (PlaybackMode::AacEld, 127),
            (PlaybackMode::AacEld, 257),
        ] {
            assert!(validate_bitrate(
                mode,
                PlaybackBitrate {
                    variable: false,
                    best_effort: true,
                    kbps
                }
            )
            .is_err());
        }
    }

    #[test]
    fn fallback_bitrate_edits_preserve_recording_and_invalidate_pending_preferences() {
        let manual = PlaybackBitrate {
            variable: false,
            best_effort: false,
            kbps: 192,
        };
        for active in [None, Some(PlaybackMode::Aac)] {
            let mut selected = Selection::new(PlaybackMode::AacEld);
            let cancel = Arc::new(AtomicBool::new(false));
            selected.cancel = Some(cancel.clone());
            assert!(selected
                .change_bitrate(PlaybackMode::Aac, manual, active, true, |_| panic!(
                    "recording"
                ))
                .is_err());
            assert_eq!(selected.bitrates[0], PlaybackBitrate::default());
            assert_eq!(selected.revision, 0);
            assert!(!cancel.load(Ordering::Acquire));
            assert!(selected
                .change_bitrate(PlaybackMode::Aac, manual, active, false, |_| Ok(()))
                .unwrap());
            assert_eq!(selected.mode, PlaybackMode::AacEld);
            assert_eq!(selected.revision, 1);
            assert!(cancel.load(Ordering::Acquire));
        }
        let mut selected = Selection::new(PlaybackMode::AacEld);
        assert!(selected
            .change_bitrate(
                PlaybackMode::Aac,
                manual,
                Some(PlaybackMode::AacEld),
                true,
                |_| Ok(())
            )
            .unwrap());
        assert_eq!(selected.revision, 0);
    }

    #[test]
    fn selecting_mode_cancels_only_after_preference_is_saved() {
        let mut selected = Selection::new(PlaybackMode::Windows);
        let cancel = Arc::new(AtomicBool::new(false));
        selected.cancel = Some(cancel.clone());
        assert!(selected
            .change(PlaybackMode::Aac, false, false, |_| Err(io::Error::other(
                "disk full"
            )))
            .is_err());
        assert_eq!(selected.mode, PlaybackMode::Windows);
        assert_eq!(selected.revision, 0);
        assert!(!cancel.load(Ordering::Acquire));
        assert!(selected
            .change(PlaybackMode::Aac, false, false, |_| Ok(()))
            .unwrap());
        assert_eq!(selected.mode, PlaybackMode::Aac);
        assert_eq!(selected.revision, 1);
        assert!(cancel.load(Ordering::Acquire));
        assert!(!selected
            .change(PlaybackMode::Aac, false, false, |_| panic!(
                "unchanged preference"
            ))
            .unwrap());
        assert!(selected
            .change(PlaybackMode::Aac, true, false, |_| Ok(()))
            .unwrap());
        assert_eq!(selected.revision, 2);
        assert!(selected
            .change(PlaybackMode::Windows, false, false, |_| panic!(
                "no driver rebinding"
            ))
            .is_err());
    }

    #[test]
    fn mode_changes_and_retries_preserve_active_capture() {
        let mut selected = Selection::new(PlaybackMode::Aac);
        let cancel = Arc::new(AtomicBool::new(false));
        selected.cancel = Some(cancel.clone());
        for (mode, retry) in [
            (PlaybackMode::Windows, false),
            (PlaybackMode::AacEld, false),
            (PlaybackMode::Aac, true),
        ] {
            assert!(selected
                .change(mode, retry, true, |_| panic!("must not persist"))
                .is_err());
            assert_eq!(selected.mode, PlaybackMode::Aac);
            assert_eq!(selected.revision, 0);
            assert!(!cancel.load(Ordering::Acquire));
        }
    }

    #[test]
    fn microphone_and_playback_transitions_are_mutually_exclusive() {
        let mut state = Snapshot::default();
        assert!(!microphone_busy(&state, false, false));
        assert!(microphone_busy(&state, true, false));
        assert!(microphone_busy(&state, false, true));
        for phase in ["starting", "capturing", "stopping", "recovering"] {
            state.mic_state = phase.into();
            assert!(microphone_busy(&state, false, false));
        }
        state.mic_state = "idle".into();
        state.mic_uplink_active = true;
        assert!(microphone_busy(&state, false, false));
    }

    #[test]
    fn control_only_acl_cannot_start_avdtp_or_reuse_completed_audio_intent() {
        use crate::connection_request::ConnectionRequest;
        let selected = Selection::new(PlaybackMode::AacEld);
        let requested = ConnectionRequest::new(false);
        let state = Snapshot {
            connected: true,
            playback_native_driver: true,
            playback_mode: PlaybackMode::AacEld,
            playback_state: "disconnected".into(),
            ..Default::default()
        };
        assert!(requested.claim());
        for capture in [false, true] {
            assert!(!selected.should_attempt(
                None,
                false,
                &state,
                capture,
                false,
                requested.audio_requested()
            ));
        }
        requested.store(true, Ordering::Release);
        let completed = requested.snapshot();
        assert!(selected.should_attempt(None, false, &state, false, false, requested.audio_requested()));
        assert!(requested.release(completed));
        assert!(!selected.should_attempt(None, false, &state, true, false, requested.audio_requested()));
        assert!(requested.claim());
        assert!(!selected.should_attempt(None, false, &state, false, false, requested.audio_requested()));
        requested.store(true, Ordering::Release);
        assert!(!requested.release(completed));
        assert!(selected.should_attempt(None, false, &state, false, false, requested.audio_requested()));
    }

    #[test]
    fn playback_waits_for_fresh_control_handshake_after_connect_or_repair() {
        let selected = Selection::new(PlaybackMode::AacEld);
        let mut state = Snapshot {
            playback_state: "starting".into(),
            ..Default::default()
        };
        assert!(!selected.should_attempt(None, false, &state, false, false, true));
        state.connected = true;
        assert!(selected.should_attempt(None, false, &state, false, false, true));
        state.link_stale = true;
        assert!(!selected.should_attempt(None, false, &state, false, false, true));
        state.connected = false;
        state.link_stale = false;
        assert!(!selected.should_attempt(None, false, &state, false, false, true));
        state.connected = true;
        assert!(selected.should_attempt(None, false, &state, false, false, true));
    }

    #[test]
    fn failure_waits_for_retry_and_saved_choices_wait_for_existing_capture() {
        let mut selected = Selection::new(PlaybackMode::Aac);
        let mut state = Snapshot {
            connected: true,
            playback_mode: PlaybackMode::Aac,
            playback_state: "disconnected".into(),
            ..Default::default()
        };
        assert!(selected.should_attempt(None, false, &state, true, false, true));
        assert!(!selected.should_attempt(None, false, &state, false, true, true));
        assert!(selected.should_attempt(None, false, &state, false, false, true));
        let attempted = Some(selected.revision);
        state.playback_state = "error".into();
        assert!(!selected.should_attempt(attempted, false, &state, false, false, true));
        selected
            .change(PlaybackMode::Aac, true, false, |_| Ok(()))
            .unwrap();
        state.playback_state = "starting".into();
        assert!(selected.should_attempt(attempted, false, &state, true, false, true));
        state.playback_state = "stopping".into();
        assert!(selected.should_attempt(attempted, false, &state, true, false, true));
        assert!(!selected.should_attempt(attempted, true, &state, false, false, true));
        assert!(selected
            .change(PlaybackMode::Windows, true, false, |_| panic!(
                "no driver rebinding"
            ))
            .is_err());
        assert_eq!(selected.mode, PlaybackMode::Aac);
    }
}
