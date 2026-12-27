use crate::spatial_layout;
use serde::{de::Error, Deserialize, Deserializer, Serialize};

/// Saved spatial preferences and current renderer status. A missing object means
/// the daemon does not expose native spatial playback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpatialState {
    pub mode: String,
    pub profile: String,
    pub channel_mask: u32,
    pub active: bool,
    pub tracking: bool,
    /// Renderer status, including fallback to the default HRTF.
    pub error: Option<String>,
    pub edit_error: Option<String>,
    pub room: String,
    pub calibration: Option<String>,
    pub calibration_error: Option<String>,
}

impl Default for SpatialState {
    fn default() -> Self {
        Self {
            mode: "off".into(),
            profile: "default".into(),
            channel_mask: 0,
            active: false,
            tracking: false,
            error: None,
            edit_error: None,
            room: String::new(),
            calibration: None,
            calibration_error: None,
        }
    }
}

pub fn valid_spatial_settings(mode: &str, profile: &str) -> bool {
    matches!(mode, "off" | "fixed" | "tracked") && matches!(profile, "default" | "h3" | "h20")
}

fn valid_mask(mask: u32) -> bool {
    matches!(mask, 3 | 0x3f | 0x60f | 0x63f)
}

pub fn valid_spatial_room(channel_mask: u32, room: &str) -> bool {
    if room.is_empty() {
        return valid_mask(channel_mask);
    }
    room.len() <= spatial_layout::MAX_LAYOUT_BYTES
        && room.bytes().all(|b| (b' '..=b'~').contains(&b))
        && spatial_layout::valid_for_mask(room.as_bytes(), channel_mask)
}

pub(super) fn state<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SpatialState>, D::Error> {
    let value = Option::<SpatialState>::deserialize(d)?;
    if let Some(s) = &value {
        // While stopped, the editor shows the saved stereo layout.
        let mask = if s.channel_mask == 0 {
            3
        } else {
            s.channel_mask
        };
        if !valid_spatial_settings(&s.mode, &s.profile)
            || !valid_spatial_room(mask, &s.room)
            || !matches!(
                s.calibration.as_deref(),
                None | Some("ready" | "neutral" | "up" | "return" | "calibrated" | "failed")
            )
        {
            return Err(D::Error::custom("invalid spatial state"));
        }
    }
    Ok(value)
}

pub(super) fn settings<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<(String, String, String), D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        #[serde(deserialize_with = "crate::deserialize_device_id")]
        device_id: String,
        mode: String,
        profile: String,
    }
    let settings = Settings::deserialize(d)?;
    if !valid_spatial_settings(&settings.mode, &settings.profile) {
        return Err(D::Error::custom("invalid spatial mode or profile"));
    }
    Ok((settings.device_id, settings.mode, settings.profile))
}

pub(super) fn room<'de, D: Deserializer<'de>>(d: D) -> Result<(String, u32, String), D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Room {
        #[serde(deserialize_with = "crate::deserialize_device_id")]
        device_id: String,
        channel_mask: u32,
        room: String,
    }
    let layout = Room::deserialize(d)?;
    if !valid_spatial_room(layout.channel_mask, &layout.room) {
        return Err(D::Error::custom("invalid spatial room for channel mask"));
    }
    Ok((layout.device_id, layout.channel_mask, layout.room))
}

pub(super) fn stage<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let stage = String::deserialize(d)?;
    match stage.as_str() {
        "neutral" | "up" | "return" | "finish" | "cancel" => Ok(stage),
        _ => Err(D::Error::custom("invalid spatial calibration stage")),
    }
}

/// Angles are whole degrees or "none". Meters are optional and follow mask bit order.
pub fn valid_spatial_pose(pose: &str) -> bool {
    if pose.len() > 120 || !pose.starts_with("ROOM_POSE ") {
        return false;
    }
    let mut fields = pose["ROOM_POSE ".len()..].split(' ');
    let (Some(yaw), Some(pitch), Some(roll), Some(mask), Some(active)) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return false;
    };
    let (Ok(mask), Ok(active)) = (mask.parse::<u32>(), active.parse::<u32>()) else {
        return false;
    };
    let angle = |s: &str, max: i16| {
        s == "none" || s.parse::<i16>().is_ok_and(|v| (-max..=max).contains(&v))
    };
    if !valid_mask(mask)
        || active & !mask != 0
        || !angle(yaw, 180)
        || !angle(pitch, 90)
        || !angle(roll, 180)
        || (pitch == "none") != (roll == "none")
        || (yaw == "none" && pitch != "none")
    {
        return false;
    }
    let Some(levels) = fields.next() else {
        return true;
    };
    let mut levels = levels.split(',');
    fields.next().is_none()
        && levels.clone().count() == mask.count_ones() as usize
        && levels.all(|db| db.parse::<i8>().is_ok_and(|v| (-60..=0).contains(&v)))
}

pub(super) fn pose<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let pose = String::deserialize(d)?;
    if !valid_spatial_pose(&pose) {
        return Err(D::Error::custom("invalid spatial pose"));
    }
    Ok(pose)
}
