use crate::Ctx;
use ntpods_ipc::{
    valid_spatial_pose, valid_spatial_room, valid_spatial_settings, Command, Event, SpatialState,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Preferences {
    mode: String,
    profile: String,
    #[serde(default)]
    rooms: BTreeMap<u32, String>,
}

impl Default for Preferences {
    fn default() -> Self {
        let defaults = SpatialState::default();
        Self {
            mode: defaults.mode,
            profile: defaults.profile,
            rooms: BTreeMap::new(),
        }
    }
}

impl Preferences {
    fn valid(&self) -> bool {
        valid_spatial_settings(&self.mode, &self.profile)
            && self
                .rooms
                .iter()
                .all(|(&mask, room)| valid_spatial_room(mask, room))
    }

    fn room(&self, mask: u32) -> String {
        self.rooms
            .get(&editable_mask(mask))
            .cloned()
            .unwrap_or_default()
    }

    fn project(&self, state: &mut SpatialState) {
        state.mode.clone_from(&self.mode);
        state.profile.clone_from(&self.profile);
        state.room = self.room(state.channel_mask);
        state.active &= state.channel_mask != 0 && self.mode != "off";
        state.tracking &= state.active && self.mode == "tracked";
    }
}

// With no running producer the editor previews stereo. The published mask stays unknown.
fn editable_mask(mask: u32) -> u32 {
    if mask == 0 {
        3
    } else {
        mask
    }
}

#[derive(Clone, Default)]
struct Selected {
    address: u64,
    revision: u32,
    recenter: u64,
    preferences: Preferences,
}

pub(crate) struct Config {
    pub revision: u64,
    pub mode: String,
    pub profile: String,
    pub room: String,
    pub recenter: u64,
}

struct Runtime {
    address: u64,
    channel_mask: u32,
    active: bool,
    tracking: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Settings {
    directory: Option<PathBuf>,
    selected: Mutex<Selected>,
    pending: Mutex<Option<Runtime>>,
    pose: Mutex<Option<(u64, String)>>,
}

impl Settings {
    pub(super) fn new() -> Self {
        Self {
            directory: std::env::var_os("LOCALAPPDATA")
                .filter(|s| !s.is_empty())
                .map(|s| PathBuf::from(s).join("NTPods")),
            ..Self::default()
        }
    }

    fn path(&self, address: u64) -> Option<PathBuf> {
        let directory = self.directory.as_ref()?;
        (1..=0xffff_ffff_ffff)
            .contains(&address)
            .then(|| directory.join(format!("spatial-{address:012x}.json")))
    }

    pub(super) fn load(&self, address: u64) -> Preferences {
        self.path(address)
            .and_then(|path| {
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .ok()?
                    .take(4097)
                    .read_to_end(&mut bytes)
                    .ok()?;
                if bytes.len() > 4096 {
                    return None;
                }
                serde_json::from_slice::<Preferences>(&bytes).ok()
            })
            .filter(Preferences::valid)
            .unwrap_or_default()
    }

    fn save(&self, address: u64, preferences: &Preferences) -> io::Result<()> {
        let path = self
            .path(address)
            .ok_or_else(|| io::Error::other("Missing settings path"))?;
        crate::atomic_file::write(&path, &serde_json::to_vec(preferences)?)
    }

    pub(super) fn select(&self, address: u64, preferences: Preferences) -> Option<SpatialState> {
        let mut selected = self.selected.lock().unwrap();
        let address = if (1..=0xffff_ffff_ffff).contains(&address) {
            address
        } else {
            0
        };
        *selected = Selected {
            address,
            preferences,
            revision: selected.revision.wrapping_add(1).max(1),
            recenter: 0,
        };
        *self.pending.lock().unwrap() = None;
        *self.pose.lock().unwrap() = None;
        if address == 0 {
            return None;
        }
        let mut state = SpatialState::default();
        selected.preferences.project(&mut state);
        Some(state)
    }

    /// Keep the previous frame configuration on contention. A producer format change
    /// must select its own room even when no preference changed.
    pub(crate) fn try_config(
        &self,
        address: u64,
        channel_mask: u32,
        previous_revision: u64,
    ) -> Option<Config> {
        let selected = self.selected.try_lock().ok()?;
        let revision = (u64::from(channel_mask) << 32) | u64::from(selected.revision);
        if address == 0 || address != selected.address || previous_revision == revision {
            return None;
        }
        let preferences = &selected.preferences;
        Some(Config {
            revision,
            mode: preferences.mode.clone(),
            profile: preferences.profile.clone(),
            room: preferences.room(channel_mask),
            recenter: selected.recenter,
        })
    }
}

fn edit(
    selected: &mut Selected,
    mask: u32,
    cmd: Command,
    save: impl FnOnce(&Preferences) -> io::Result<()>,
) -> Result<(), &'static str> {
    let recenter = matches!(cmd, Command::RecenterSpatial { .. });
    let mut next = selected.preferences.clone();
    match cmd {
        Command::SetSpatial { mode, profile, .. } => {
            next.mode = mode;
            next.profile = profile;
            if !next.valid() {
                return Err("Choose a supported spatial mode and profile.");
            }
        }
        Command::SetSpatialRoom {
            channel_mask, room, ..
        } => {
            if channel_mask != editable_mask(mask) {
                return Err("The speaker layout changed. Reopen the room editor.");
            }
            if !valid_spatial_room(channel_mask, &room) {
                return Err("Choose a valid speaker layout.");
            }
            if room.is_empty() {
                next.rooms.remove(&channel_mask);
            } else {
                next.rooms.insert(channel_mask, room);
            }
        }
        Command::RecenterSpatial { .. } if next.mode == "tracked" => {
            selected.recenter = selected.recenter.wrapping_add(1);
        }
        _ => return Err("Turn on head tracking before recentering."),
    }
    if selected.preferences != next {
        save(&next).map_err(|_| "Could not save spatial audio settings.")?;
        selected.preferences = next;
    } else if !recenter {
        return Ok(());
    }
    selected.revision = selected.revision.wrapping_add(1).max(1);
    Ok(())
}

pub(super) fn apply(ctx: &Ctx, cmd: Command) {
    let device_id = match &cmd {
        Command::SetSpatial { device_id, .. }
        | Command::SetSpatialRoom { device_id, .. }
        | Command::RecenterSpatial { device_id } => device_id,
        _ => return,
    };
    // Pair selection holds the same gate. Never hold the audio reader's lock over disk I/O.
    let write = ctx.settings_write.lock().unwrap();
    let address = ctx.mac();
    if address == 0 || ctx.shutting_down.load(Ordering::Acquire) {
        return;
    }
    let mask = {
        let state = ctx.state.lock().unwrap();
        if !crate::command_targets_selected_pair(Some(device_id), &state.device_id) {
            return;
        }
        let Some(spatial) = &state.spatial else {
            return;
        };
        spatial.channel_mask
    };
    let mut selected = ctx.spatial.selected.lock().unwrap().clone();
    if selected.address != address {
        return;
    }
    let revision = selected.revision;
    let recenter = matches!(cmd, Command::RecenterSpatial { .. });
    let result = edit(&mut selected, mask, cmd, |prefs| {
        ctx.spatial.save(address, prefs)
    });
    {
        let mut state = ctx.state.lock().unwrap();
        let Some(spatial) = state.spatial.as_mut() else {
            return;
        };
        spatial.edit_error = result.err().map(str::to_owned);
        if result.is_ok() && selected.revision != revision {
            selected.preferences.project(spatial);
            *ctx.spatial.selected.lock().unwrap() = selected;
        }
    }
    if recenter && result.is_ok() {
        ctx.head_tracking.lock().unwrap().recenter();
    }
    drop(write);
    ctx.push_state();
}

// Keep snapshot publication and named-pipe work off the playback thread.
pub(crate) fn report(
    ctx: &Ctx,
    address: u64,
    channel_mask: u32,
    active: bool,
    tracking: bool,
    error: Option<String>,
) {
    let mut pending = ctx.spatial.pending.lock().unwrap();
    if address != 0 && ctx.mac() == address {
        let channel_mask = if valid_spatial_room(channel_mask, "") {
            channel_mask
        } else {
            0
        };
        *pending = Some(Runtime {
            address,
            channel_mask,
            active,
            tracking,
            error,
        });
    }
}

pub(super) fn poll(ctx: &Ctx) -> bool {
    let Some(runtime) = ctx.spatial.pending.lock().unwrap().take() else {
        return false;
    };
    let mut state = ctx.state.lock().unwrap();
    let Some(spatial) = state.spatial.as_mut() else {
        return false;
    };
    let selected = ctx.spatial.selected.lock().unwrap();
    if runtime.address != ctx.mac() || selected.address != runtime.address {
        return false;
    }
    let active = runtime.active && runtime.channel_mask != 0 && spatial.mode != "off";
    let tracking = runtime.tracking && active && spatial.mode == "tracked";
    if spatial.channel_mask == runtime.channel_mask
        && spatial.active == active
        && spatial.tracking == tracking
        && spatial.error == runtime.error
    {
        return false;
    }
    spatial.channel_mask = runtime.channel_mask;
    spatial.room = selected.preferences.room(runtime.channel_mask);
    spatial.active = active;
    spatial.tracking = tracking;
    spatial.error = runtime.error;
    true
}

pub(crate) fn try_report_pose(ctx: &Ctx, address: u64, pose: String) {
    let Ok(mut slot) = ctx.spatial.pose.try_lock() else {
        return;
    };
    if address != 0 && ctx.mac() == address {
        *slot = Some((address, pose));
    }
}

pub(super) fn publish_pose(ctx: &Ctx) {
    let Some((address, pose)) = ctx.spatial.pose.lock().unwrap().take() else {
        return;
    };
    if !valid_spatial_pose(&pose) {
        return;
    }
    let mask = pose.split(' ').nth(4).and_then(|s| s.parse::<u32>().ok());
    let state = ctx.state.lock().unwrap();
    if ctx.mac() == address
        && state
            .spatial
            .as_ref()
            .is_some_and(|s| s.mode != "off" && Some(s.channel_mask) == mask)
    {
        ctx.send_event(&Event::SpatialPose { pose });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const FIRST_PAIR: &str = "000000000011";

    fn select(ctx: &Ctx, address: u64) {
        ctx.mac.store(address, Ordering::Release);
        let mut state = ctx.state.lock().unwrap();
        state.device_id = format!("{address:012x}");
        state.spatial = ctx.spatial.select(address, ctx.spatial.load(address));
    }

    fn room(channel_mask: u32, room: &str) -> Command {
        Command::SetSpatialRoom {
            device_id: FIRST_PAIR.into(),
            channel_mask,
            room: room.into(),
        }
    }

    fn tracked() -> Command {
        Command::SetSpatial {
            device_id: FIRST_PAIR.into(),
            mode: "tracked".into(),
            profile: "h3".into(),
        }
    }

    fn recenter() -> Command {
        Command::RecenterSpatial {
            device_id: FIRST_PAIR.into(),
        }
    }

    fn with_storage(name: &str) -> (Ctx, PathBuf) {
        let directory = std::env::temp_dir().join(format!(
            "ntpods-spatial-{name}-{}-{}",
            std::process::id(),
            crate::unix_millis()
        ));
        std::fs::create_dir(&directory).unwrap();
        let mut ctx = Ctx::for_test();
        ctx.spatial = Arc::new(Settings {
            directory: Some(directory.clone()),
            ..Default::default()
        });
        (ctx, directory)
    }

    #[test]
    fn queued_edits_cannot_change_another_pair_with_the_same_layout() {
        let (ctx, directory) = with_storage("switch");
        select(&ctx, 17);
        let queued = [tracked(), room(3, "ROOM 120"), recenter()];
        let saved = Preferences {
            mode: "tracked".into(),
            profile: "h20".into(),
            rooms: BTreeMap::from([(3, "ROOM 150".into())]),
        };
        ctx.spatial.save(18, &saved).unwrap();
        select(&ctx, 18);
        let state = ctx.state.lock().unwrap().spatial.clone();
        let revision = ctx.spatial.try_config(18, 3, 0).unwrap().revision;
        for cmd in queued {
            crate::apply_command(&ctx, cmd);
            assert_eq!(ctx.state.lock().unwrap().spatial, state);
            assert!(ctx.spatial.try_config(18, 3, revision).is_none());
            assert!(ctx.spatial.load(18) == saved);
        }
        assert!(!ctx.spatial.path(17).unwrap().exists());
        std::fs::remove_file(ctx.spatial.path(18).unwrap()).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn live_preferences_follow_the_pair_and_room_without_restarting_playback() {
        let (ctx, directory) = with_storage("live");
        select(&ctx, 17);
        #[cfg(feature = "experimental-playback")]
        {
            ctx.playback_selection.lock().unwrap().cancel = Some(Arc::default());
        }
        crate::apply_command(&ctx, tracked());
        crate::apply_command(&ctx, room(3, "ROOM 120"));
        let stereo = ctx.spatial.try_config(17, 3, 0).unwrap();
        assert_eq!(stereo.mode, "tracked");
        assert_eq!(stereo.profile, "h3");
        assert_eq!(stereo.room, "ROOM 120");
        assert!(ctx.spatial.try_config(17, 3, stereo.revision).is_none());
        let surround = ctx.spatial.try_config(17, 0x60f, stereo.revision).unwrap();
        assert!(surround.room.is_empty());
        report(&ctx, 17, 0x60f, true, true, None);
        assert!(poll(&ctx));
        crate::apply_command(&ctx, room(0x60f, "ROOM 100 9,-90,0"));
        crate::apply_command(&ctx, recenter());
        let now = ctx
            .spatial
            .try_config(17, 0x60f, surround.revision)
            .unwrap();
        assert_eq!(now.room, "ROOM 100 9,-90,0");
        assert_eq!(now.recenter, 1);
        #[cfg(feature = "experimental-playback")]
        {
            let session = ctx.playback_selection.lock().unwrap();
            assert_eq!(session.revision, 0);
            assert!(!session.cancel.as_ref().unwrap().load(Ordering::Acquire));
        }
        select(&ctx, 18);
        assert!(ctx.spatial.try_config(17, 3, 0).is_none());
        assert_eq!(ctx.spatial.try_config(18, 3, 0).unwrap().mode, "off");
        select(&ctx, 17);
        let restored = ctx.state.lock().unwrap().spatial.clone().unwrap();
        assert_eq!(restored.room, "ROOM 120");
        assert_eq!(restored.channel_mask, 0);
        assert!(!restored.active && !restored.tracking);
        assert_eq!(ctx.spatial.try_config(17, 3, 0).unwrap().recenter, 0);
        crate::apply_command(&ctx, room(3, ""));
        let saved = ctx.spatial.load(17);
        assert!(saved.room(3).is_empty());
        assert_eq!(saved.room(0x60f), now.room);
        let path = ctx.spatial.path(17).unwrap();
        std::fs::write(
            &path,
            br#"{"mode":"tracked","profile":"h3","rooms":{"3":"ROOM 100 9,0,0"}}"#,
        )
        .unwrap();
        assert_eq!(ctx.spatial.load(17).mode, "off");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn invalid_or_failed_writes_cannot_publish_new_audio_settings() {
        let mut selected = Selected::default();
        for invalid in [
            room(3, "ROOM 100 9,0,0"),
            room(0x3f, "ROOM 120"),
            room(0, ""),
            Command::SetSpatial {
                device_id: FIRST_PAIR.into(),
                mode: "bogus".into(),
                profile: "h3".into(),
            },
            recenter(),
        ] {
            assert!(edit(&mut selected, 0, invalid, |_| panic!("invalid write")).is_err());
        }
        let failed = edit(&mut selected, 3, tracked(), |_| {
            Err(io::Error::other("disk"))
        });
        assert!(failed.is_err());
        assert_eq!(selected.preferences.mode, "off");
        assert_eq!(selected.revision, 0);
        assert_eq!(selected.recenter, 0);
    }

    #[test]
    fn renderer_warnings_and_failed_saves_are_independent() {
        let ctx = Ctx::for_test();
        ctx.mac.store(17, Ordering::Release);
        ctx.state.lock().unwrap().device_id = FIRST_PAIR.into();
        let preferences = Preferences {
            mode: "fixed".into(),
            profile: "h3".into(),
            ..Default::default()
        };
        ctx.state.lock().unwrap().spatial = ctx.spatial.select(17, preferences);
        let state = || ctx.state.lock().unwrap().spatial.clone().unwrap();
        let warning = "Requested HRTF unavailable. Using the default HRTF.";
        report(&ctx, 17, 3, true, false, Some(warning.into()));
        assert!(poll(&ctx));
        assert!(state().edit_error.is_none());

        // The test context has no settings directory, so this write fails.
        apply(&ctx, room(3, "ROOM 120"));
        assert_eq!(state().error.as_deref(), Some(warning));
        assert_eq!(
            state().edit_error.as_deref(),
            Some("Could not save spatial audio settings.")
        );
        assert!(state().room.is_empty());
        report(&ctx, 17, 3, true, false, None);
        assert!(poll(&ctx));
        assert!(state().error.is_none() && state().edit_error.is_some());
        apply(&ctx, room(3, ""));
        assert!(state().edit_error.is_none());
    }

    #[test]
    fn runtime_status_requires_current_pair_layout_and_tracking_mode() {
        let ctx = Ctx::for_test();
        for invalid in [0, 0x1_0000_0000_0000, u64::MAX] {
            select(&ctx, invalid);
            assert!(ctx.state.lock().unwrap().spatial.is_none());
            assert!(ctx.spatial.try_config(invalid, 3, 0).is_none());
        }
        ctx.mac.store(17, Ordering::Release);
        let preferences = Preferences {
            mode: "fixed".into(),
            ..Default::default()
        };
        ctx.state.lock().unwrap().spatial = ctx.spatial.select(17, preferences);
        report(&ctx, 17, 3, true, true, None);
        assert!(poll(&ctx));
        let state = ctx.state.lock().unwrap().spatial.clone().unwrap();
        assert!(state.active && !state.tracking);
        report(&ctx, 17, 3, true, true, None);
        assert!(!poll(&ctx));
        report(&ctx, 17, 0, true, true, None);
        assert!(poll(&ctx));
        let state = ctx.state.lock().unwrap().spatial.clone().unwrap();
        assert!(!state.active && !state.tracking);
        report(&ctx, 17, 3, true, true, None);
        select(&ctx, 18);
        assert!(!poll(&ctx));
    }

    #[test]
    fn frame_reads_skip_busy_settings_and_publication_discards_stale_poses() {
        let ctx = Ctx::for_test();
        ctx.mac.store(17, Ordering::Release);
        let preferences = Preferences {
            mode: "tracked".into(),
            ..Default::default()
        };
        ctx.state.lock().unwrap().spatial = ctx.spatial.select(17, preferences);
        {
            let _editing = ctx.spatial.selected.lock().unwrap();
            assert!(ctx.spatial.try_config(17, 3, 0).is_none());
        }
        report(&ctx, 17, 3, false, false, None);
        report(&ctx, 18, 0x3f, true, true, None);
        assert!(poll(&ctx));
        let (sender, receiver) = std::sync::mpsc::sync_channel(4);
        ctx.clients
            .lock()
            .unwrap()
            .push(crate::ipc_server::ClientTx::new(sender));
        for pose in ["ROOM_POSE 0 0 0 63 0", "malformed"] {
            try_report_pose(&ctx, 17, pose.into());
            publish_pose(&ctx);
            assert!(receiver.try_recv().is_err());
        }
        try_report_pose(&ctx, 17, "ROOM_POSE 1 0 0 3 0".into());
        try_report_pose(&ctx, 17, "ROOM_POSE 2 0 0 3 0".into());
        publish_pose(&ctx);
        let event: Event = serde_json::from_slice(&receiver.try_recv().unwrap().bytes()).unwrap();
        assert!(matches!(event, Event::SpatialPose { pose } if pose == "ROOM_POSE 2 0 0 3 0"));
        try_report_pose(&ctx, 17, "ROOM_POSE 3 0 0 3 0".into());
        select(&ctx, 18);
        publish_pose(&ctx);
        assert!(receiver.try_recv().is_err());
    }
}
