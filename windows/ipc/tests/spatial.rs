use ntpods_ipc::{from_line, to_line, valid_spatial_room, Command, Event, Snapshot, SpatialState};
use serde_json::{json, Value};

const DEVICE_ID: &str = "001122334455";

#[test]
fn every_spatial_command_requires_a_native_pair() {
    for mut command in [
        json!({"cmd":"set_spatial","mode":"tracked","profile":"default"}),
        json!({"cmd":"set_spatial_room","channel_mask":3,"room":""}),
        json!({"cmd":"recenter_spatial"}),
        json!({"cmd":"calibrate_spatial","stage":"cancel"}),
    ] {
        assert!(from_line::<Command>(&command.to_string()).is_none());
        for id in [
            Value::Null,
            json!(42),
            json!(""),
            json!("00112233445g"),
            json!("dongle:1:1"),
        ] {
            command["device_id"] = id;
            assert!(
                from_line::<Command>(&command.to_string()).is_none(),
                "{command}"
            );
        }
        command["device_id"] = DEVICE_ID.into();
        let parsed = from_line::<Command>(&command.to_string()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), command);
    }
}

#[test]
fn spatial_commands_validate_mode_profile_and_calibration_step() {
    for mode in ["off", "fixed", "tracked"] {
        for profile in ["default", "h3", "h20"] {
            let line = to_line(&Command::SetSpatial {
                device_id: DEVICE_ID.into(),
                mode: mode.into(),
                profile: profile.into(),
            });
            assert!(matches!(from_line::<Command>(&line),
                Some(Command::SetSpatial { device_id, mode: m, profile: p })
                    if device_id == DEVICE_ID && m == mode && p == profile));
        }
    }
    for stage in ["neutral", "up", "return", "finish", "cancel"] {
        let line = to_line(&Command::CalibrateSpatial {
            device_id: DEVICE_ID.into(),
            stage: stage.into(),
        });
        assert!(matches!(from_line::<Command>(&line),
            Some(Command::CalibrateSpatial { device_id, stage: s }) if device_id == DEVICE_ID && s == stage));
    }
    for mut bad in [
        json!({"cmd":"set_spatial","mode":"tracked"}),
        json!({"cmd":"set_spatial","mode":"off","profile":"unknown"}),
        json!({"cmd":"set_spatial","mode":"moving","profile":"default"}),
        json!({"cmd":"calibrate_spatial","stage":"ready"}),
        json!({"cmd":"calibrate_spatial","stage":null}),
        json!({"cmd":"set_spatial_room","channel_mask":0,"room":""}),
        json!({"cmd":"set_spatial_room","channel_mask":3,"room":"ROOM 100 9,0,0"}),
        json!({"cmd":"set_spatial_room","channel_mask":3,"room":"ROOM 100\n"}),
        json!({"cmd":"set_spatial_room","channel_mask":3}),
    ] {
        bad["device_id"] = DEVICE_ID.into();
        assert!(from_line::<Command>(&bad.to_string()).is_none(), "{bad}");
    }
}

#[test]
fn layouts_are_mask_specific_and_only_empty_resets_the_room() {
    for channel_mask in [3, 0x3f, 0x60f, 0x63f] {
        for room in ["", "ROOM 100 0,-30,0,-12"] {
            let line = to_line(&Command::SetSpatialRoom {
                device_id: DEVICE_ID.into(),
                channel_mask,
                room: room.into(),
            });
            assert!(matches!(from_line::<Command>(&line),
                Some(Command::SetSpatialRoom { device_id, channel_mask: mask, room: layout })
                    if device_id == DEVICE_ID && mask == channel_mask && layout == room));
        }
    }
    assert!(!valid_spatial_room(0, ""));
    assert!(!valid_spatial_room(3, " "));
    assert!(!valid_spatial_room(3, "ROOM 100 1,0,0 1,0,0"));
    let longest = format!("{:<256}", "ROOM 100");
    assert!(valid_spatial_room(3, &longest));
    assert!(!valid_spatial_room(3, &(longest + " ")));
}

#[test]
fn spatial_status_is_optional_and_stopped_output_shows_the_saved_stereo_room() {
    let mut snapshot = serde_json::to_value(Snapshot::default()).unwrap();
    assert!(snapshot.get("spatial").is_none());
    let state: Snapshot = serde_json::from_value(snapshot.clone()).unwrap();
    assert!(state.spatial.is_none());
    let spatial = SpatialState {
        room: "ROOM 180 0,-45,15,-9".into(),
        ..Default::default()
    };
    snapshot["spatial"] = json!(spatial);
    let state: Snapshot = serde_json::from_value(snapshot.clone()).unwrap();
    assert_eq!(state.spatial, Some(spatial));
    for (field, bad) in [
        ("room", json!("ROOM 100 9,0,0")),
        ("channel_mask", json!(1)),
        ("tracking", Value::Null),
        ("calibration", json!("finish")),
        ("profile", json!("")),
    ] {
        let mut malformed = snapshot.clone();
        malformed["spatial"][field] = bad;
        assert!(serde_json::from_value::<Snapshot>(malformed).is_err());
    }
}

#[test]
fn pose_preserves_missing_axes_and_requires_consistent_bounded_meters() {
    for pose in [
        "ROOM_POSE none none none 3 0",
        "ROOM_POSE 180 none none 63 48",
        "ROOM_POSE -180 90 -180 3 3 -60,0",
        "ROOM_POSE 90 -90 0 1599 1599 -1,-2,-3,-4,-5,-6,-7,-8",
    ] {
        let line = to_line(&Event::SpatialPose { pose: pose.into() });
        assert!(matches!(from_line::<Event>(&line),
            Some(Event::SpatialPose { pose: received }) if received == pose));
    }
    for bad in [
        "ROOM_POSE 181 0 0 3 0",
        "ROOM_POSE 0 -91 0 3 0",
        "ROOM_POSE 0 0 none 3 0",
        "ROOM_POSE none 0 0 3 0",
        "ROOM_POSE 0 0 0 0 0",
        "ROOM_POSE 0 0 0 3 4",
        "ROOM_POSE 0 0 0 3 0 -3",
        "ROOM_POSE 0 0 0 3 0 -61,0",
        "ROOM_POSE 0 0 0 3 0 1,-60",
        "ROOM_POSE 0 0 0 3 0 -60,-60 extra",
    ] {
        let line = to_line(&Event::SpatialPose { pose: bad.into() });
        assert!(from_line::<Event>(&line).is_none(), "{bad}");
    }
}
