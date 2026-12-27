use super::*;

#[test]
fn dongle_selection_restores_host_policy_even_after_startup_and_drops_it_without_identity() {
    let fixture = Fixture::new();
    let address = 0x001122334455;
    let mut store = fixture.load();
    store.local(address, "host_auto_pause", json!(false)).unwrap();
    store.local(address, "conversation_policy", json!(ConversationPolicy::from_legacy(48))).unwrap();
    let ctx = Ctx::for_test();
    *ctx.companion_preferences.lock().unwrap() = fixture.load();
    initialize(&ctx);
    let update = |id: &str, generation, changed, pause, limit| {
        let next = ntpods_ipc::DongleState {
            present: true, selected: true, session: 8, generation, capabilities: 512,
            paired_device_id: Some(id.into()), ..Default::default()
        };
        let (mut state, pair_changed) = lock_for_dongle_update(&ctx, &next);
        state.dongle = next;
        assert_eq!(pair_changed, changed);
        assert_eq!(state.auto_pause, pause);
        assert_eq!(state.conversation_volume, limit);
        drop(state);
        if pair_changed {
            publish(&ctx);
        }
        assert_eq!(ctx.auto_pause.lock().unwrap().permission(true).is_some(), pause);
    };
    update("001122334455", 1, true, false, 48);
    update("001122334455", 2, false, false, 48);
    update("001122334456", 3, true, true, 25);
    update("001122334455", 4, true, false, 48);
    update("ffffffffffff", 5, true, true, 25);
    assert_eq!(fixture.load().saved.devices.len(), 2);
}

#[test]
fn local_settings_follow_the_selected_dongle_and_ignore_retired_phone_commands() {
    use std::sync::atomic::Ordering;
    let fixture = Fixture::new();
    let ctx = Ctx::for_test();
    *ctx.companion_preferences.lock().unwrap() = fixture.load();
    ctx.mac.store(2,Ordering::Release);
    {
        let mut state = ctx.state.lock().unwrap();
        state.dongle = ntpods_ipc::DongleState {
            present: true, selected: true, session: 1, capabilities: 512,
            paired_device_id: Some("001122334455".into()), ..Default::default()
        };
    }
    let address = 0x001122334455;
    assert_eq!(selected_address(&ctx), Some(address));
    assert!(apply_local(&ctx, &Command::CompanionStatus));
    assert!(apply_local(&ctx, &Command::CompanionSetPreference {
        key: "cache_disconnected_battery".into(), value: json!(false),
        device_id: Some("001122334455".into()), request_id: 1,
    }));
    assert_eq!(value(&ctx, "cache_disconnected_battery"), Some(json!(false)));
    assert!(ctx.companion_preferences.lock().unwrap().get(2, "cache_disconnected_battery").is_none());
    assert!(!apply_local(&ctx, &Command::CompanionSetPreference {
        key: "call_takeover_enabled".into(), value: json!(true),
        device_id: Some("001122334455".into()), request_id: 3,
    }));
    ctx.state.lock().unwrap().dongle.ambiguous = true;
    assert!(selected_address(&ctx).is_none());
    assert_eq!(value(&ctx, "cache_disconnected_battery"), None);
}

#[test]
fn case_finder_deadline_is_local_to_this_opt_in_and_the_selected_pair() {
    let fixture = Fixture::new();
    let ctx = Ctx::for_test();
    *ctx.companion_preferences.lock().unwrap() = fixture.load();
    let id = "001122334455";
    let address = 0x001122334455;
    let edit = |device: Option<&str>, enabled: bool| {
        assert!(apply_local(&ctx, &Command::CompanionSetPreference {
            key: "case_keep_awake".into(), value: json!(enabled),
            device_id: device.map(str::to_owned), request_id: 1,
        }));
    };
    ctx.state.lock().unwrap().dongle = ntpods_ipc::DongleState {
        present: true, selected: true, session: 8, pair_token: 4, capabilities: 512,
        paired_device_id: Some(id.into()), ..Default::default()
    };
    edit(Some(id), true);
    ctx.state.lock().unwrap().dongle.health.case_keep_awake_supported = true;
    edit(None, true);
    edit(Some("001122334456"), true);
    assert!(fixture.load().get(address, "case_keep_awake").is_none());
    edit(Some(id), true);
    let rev = fixture.load().get(address, "case_keep_awake").unwrap().rev.clone();
    let save = |which, version| ctx.companion_preferences.lock().unwrap()
        .save_case_deadline(which, version, [123, 456]);
    assert!(!save(address + 1, &rev));
    assert!(!save(address, "previous"));
    assert!(save(address, &rev));
    assert_eq!(fixture.load().case_deadline(address), Some([123, 456]));
    assert_eq!(fixture.load().case_deadline(address + 1), None);
    ctx.state.lock().unwrap().dongle.health.case_keep_awake_supported = false;
    edit(Some(id), false);
    assert_eq!(fixture.load().case_deadline(address), None);
    assert!(!save(address, &rev));
}

#[test]
fn stem_shortcuts_require_an_explicit_supported_pair_and_persist_without_arming_other_pairs() {
    let fixture = Fixture::new();
    let ctx = Ctx::for_test();
    *ctx.companion_preferences.lock().unwrap() = fixture.load();
    let id = "001122334455";
    let address = 0x001122334455;
    let edit = |device: Option<&str>, choice| {
        assert!(apply_local(&ctx, &Command::CompanionSetPreference {
            key: "stem_shortcuts".into(), value: json!(choice),
            device_id: device.map(str::to_owned), request_id: 1,
        }));
    };
    let saved = || fixture.load().get(address, "stem_shortcuts").map(|r| r.value.clone());
    ctx.state.lock().unwrap().dongle = ntpods_ipc::DongleState {
        present: true, selected: true, session: 8, generation: 1, pair_token: 4, capabilities: 568,
        paired_device_id: Some(id.into()), connected: true, controls_ready: true,
        health: ntpods_ipc::DongleHealthState {
            model: "A3063".into(), available: true, hearing_aid_enrolled: Some(true),
            hearing_aid_enabled: Some(false), media_assist_enabled: Some(false),
            device_controls: [(0x28, 2)].into(),
            ..Default::default()
        },
        ..Default::default()
    };
    edit(Some(id), "hearing_aid_left");
    assert_eq!(saved(), None);
    ctx.state.lock().unwrap().dongle.health.stem_shortcuts_available = true;
    for wrong_pair in [None, Some("1122334455"), Some("001122334456")] {
        edit(wrong_pair, "hearing_aid_left");
        assert_eq!(saved(), None);
    }
    edit(Some(id), "hearing_aid");
    assert_eq!(saved(), None);
    for choice in [
        "hearing_aid_left", "hearing_aid_right", "hearing_hearing", "previous_hearing",
        "hearing_previous", "conversation_conversation", "previous_conversation", "conversation_previous",
    ] {
        edit(Some(id), choice);
        assert_eq!(saved(), Some(json!(choice)));
        assert!(fixture.load().get(address + 1, "stem_shortcuts").is_none());
    }
    ctx.state.lock().unwrap().dongle.health.hearing_aid_enrolled = Some(false);
    edit(Some(id), "previous_conversation");
    edit(Some(id), "hearing_aid_right");
    assert_eq!(saved(), Some(json!("previous_conversation")));
    {
        let mut state = ctx.state.lock().unwrap();
        state.dongle.health.hearing_aid_enrolled = Some(true);
        state.dongle.health.device_controls.clear();
    }
    edit(Some(id), "previous_hearing");
    edit(Some(id), "conversation_previous");
    assert_eq!(saved(), Some(json!("previous_hearing")));
    ctx.state.lock().unwrap().dongle.connected = false;
    edit(Some(id), "native");
    assert_eq!(saved(), Some(json!("native")));
    edit(Some(id), "hearing_aid_left");
    assert_eq!(saved(), Some(json!("native")));
}

struct Fixture {
    directory: PathBuf,
    path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let directory = std::env::temp_dir().join(format!(
            "ntpods-companion-prefs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("preferences.json");
        Self { directory, path }
    }
    fn load(&self) -> Store {
        Store::load_at(Some(self.path.clone()), false)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.directory.join("blocked"));
        let _ = std::fs::remove_dir(&self.directory);
    }
}

#[test]
fn selected_dongle_persists_locally_without_changing_or_exporting_shared_preferences() {
    let fixture = Fixture::new();
    let mut store = fixture.load();
    let records = store.records(0);
    assert_eq!(store.selected_dongle(), None);
    store.set_selected_dongle("BOARD-A").unwrap();
    let loaded = fixture.load();
    assert_eq!(loaded.selected_dongle(), Some("BOARD-A"));
    assert_eq!(loaded.records(0), records);
    assert!(!KEYS.contains(&"selected_dongle"));
    assert!(store.set_selected_dongle("not a serial").is_err());
    assert_eq!(store.selected_dongle(), Some("BOARD-A"));
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&fixture.path).unwrap()).unwrap();
    saved["selected_dongle"] = json!("bad serial");
    std::fs::write(&fixture.path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let invalid = fixture.load();
    assert!(invalid.error.is_some());
    assert_eq!(invalid.selected_dongle(), None);
}

#[test]
fn preference_payloads_cannot_address_credentials_permissions_or_unknown_controls() {
    for key in [
        "secret",
        "peer",
        "device",
        "microphone_enabled",
        "permission",
        "volume",
        "audiogram",
        "held_away",
        "unknown",
    ] {
        assert!(!valid(key, &json!(true)), "{key}");
    }
    assert!(valid("host_auto_pause", &json!(false)));
    assert!(!valid("host_auto_pause", &json!("false")));
    assert!(!valid("theme", &json!("unknown")));
    assert!(!valid("desired_case_volume", &json!(101)));
    assert!(!valid("desired_case_volume", &json!("101")));
    assert!(!valid("desired_noise_modes_cycle", &json!("01")));
    assert!(!valid("desired_noise_modes_cycle", &json!("ff")));
    assert!(!valid(
        "desired_hold_actions",
        &json!({"left":"unset","right":"listening"})
    ));
    assert!(!valid(
        "desired_hold_actions",
        &json!({"left":"listening","right":"assistant","extra":true})
    ));
}

#[test]
fn desired_choices_round_trip_without_inventing_confirmed_values() {
    for (id, value) in [
        (1, 0),
        (1, 1),
        (1, 2),
        (10, 1),
        (10, 2),
        (22, 0x0105),
        (26, 6),
        (35, 2),
        (49, 1),
        (49, 2),
        (64, 0),
        (64, 100),
    ] {
        let (key, saved) = from_control(id, value).unwrap();
        assert_eq!(to_control(key, &saved), Some((id, Some(value))));
    }
    for key in [
        "desired_microphone_side",
        "desired_ear_detection",
        "desired_noise_modes_cycle",
        "desired_swipe_duration",
        "desired_case_sounds",
        "desired_case_volume",
    ] {
        assert!(valid(key, &json!("unset")));
        assert_eq!(to_control(key, &json!("unset")).unwrap().1, None);
    }
    assert_eq!(
        to_control(
            "desired_hold_actions",
            &json!({"left":"unset","right":"unset"})
        ),
        Some((22, None))
    );
    assert!(from_control(1, 4).is_none());
    assert!(from_control(22, 0x0100).is_none());
    assert!(from_control(64, 101).is_none());
    assert!(from_control(0xff, 1).is_none());
}

#[test]
fn hold_choices_use_primary_action_values_and_preserve_left_right_wire_order() {
    for (left, right, raw) in [
        ("listening", "assistant", 0x0501),
        ("assistant", "listening", 0x0105),
        ("listening", "listening", 0x0505),
        ("assistant", "assistant", 0x0101),
    ] {
        let saved = json!({"left":left,"right":right});
        assert_eq!(
            to_control("desired_hold_actions", &saved),
            Some((0x16, Some(raw)))
        );
        assert_eq!(
            from_control(0x16, raw),
            Some(("desired_hold_actions", saved))
        );
    }
    assert!(from_control(0x16, 0x01050501).is_none());
}

#[test]
fn revision_comparison_is_unsigned_and_deterministic_across_platforms() {
    let mut pc = record("host_auto_pause", json!(true));
    let mut android = pc.clone();
    android.origin = "android".into();
    assert!(rank(&pc) > rank(&android));
    android.rev = "8000000000000000".into();
    pc.rev = "7fffffffffffffff".into();
    assert!(rank(&android) > rank(&pc));
    pc.rev = "ffffffffffffffff".into();
    assert!(rank(&pc) > rank(&android));
    for revision in [
        "0",
        "0000000000000000",
        "000000000000000A",
        "10000000000000000",
        "-000000000000001",
    ] {
        pc.rev = revision.into();
        assert!(rank(&pc).is_none(), "{revision}");
    }
}

#[test]
fn all_behavior_and_desired_choices_are_pair_scoped_while_theme_is_global() {
    let fixture = Fixture::new();
    let mut store = fixture.load();
    store.ensure_device(1).unwrap();
    store.ensure_device(2).unwrap();
    store.local(1, "host_auto_pause", json!(false)).unwrap();
    store
        .local(1, "desired_microphone_side", json!("left"))
        .unwrap();
    store.local(1, "theme", json!("dark")).unwrap();
    assert_eq!(store.get(2, "host_auto_pause").unwrap().value, json!(true));
    assert_eq!(
        store.get(2, "desired_microphone_side").unwrap().value,
        json!("unset")
    );
    assert_eq!(store.get(2, "theme").unwrap().value, json!("dark"));
}

#[test]
fn failed_persistence_rolls_back_existing_and_new_records_without_offering_them() {
    let fixture = Fixture::new();
    let mut store = fixture.load();
    store.ensure_device(1).unwrap();
    let before = store.get(1, "host_auto_pause").unwrap().clone();
    let blocked = fixture.directory.join("blocked");
    std::fs::write(&blocked, b"not a directory").unwrap();
    store.storage = Some(blocked.join("preferences.json"));
    assert!(store.local(1, "host_auto_pause", json!(false)).is_err());
    assert_eq!(store.get(1, "host_auto_pause"), Some(&before));
    store.remove(1, "desired_case_volume");
    assert!(store.local(1, "desired_case_volume", json!("50")).is_err());
    assert!(store.get(1, "desired_case_volume").is_none());
}

#[test]
fn seeds_are_durable_and_corruption_does_not_fabricate_revision_one() {
    let fixture = Fixture::new();
    let mut store = fixture.load();
    assert!(fixture.path.is_file());
    store.ensure_device(1).unwrap();
    let persisted = fixture.load();
    assert_eq!(store.records(1), persisted.records(1));
    std::fs::write(&fixture.path, b"{truncated").unwrap();
    let mut broken = fixture.load();
    assert!(broken.error.is_some());
    assert!(broken.records(1).is_empty());
    assert!(broken.ensure_device(1).is_err());
    assert!(broken.local(1, "host_auto_pause", json!(true)).is_err());
    assert_eq!(std::fs::read(&fixture.path).unwrap(), b"{truncated");
}

#[test]
fn overflow_refuses_an_edit_and_preserves_the_winner() {
    let fixture = Fixture::new();
    let mut store = fixture.load();
    store.ensure_device(1).unwrap();
    let incoming = CompanionPreference {
        rev: "ffffffffffffffff".into(),
        origin: "android".into(),
        ..record("host_auto_pause", json!(false))
    };
    store.put(1, incoming.clone());
    assert!(store.local(1, "host_auto_pause", json!(true)).is_err());
    assert_eq!(store.get(1, "host_auto_pause"), Some(&incoming));
}

#[test]
fn synchronized_intent_changes_only_fallbacks_and_never_confirmed_reports() {
    let mut state = ntpods_ipc::Snapshot {
        model: "A3064".into(),
        firmware: "9A348".into(),
        ..Default::default()
    };
    let mut pending = device_settings::PendingSettings::default();
    assert!(project_choice(
        &mut state,
        &pending,
        "desired_microphone_side",
        &json!("left")
    ));
    assert_eq!(state.device_controls_requested.get(&1), Some(&2));
    assert!(state.device_controls.is_empty());
    assert!(state.device_controls_pending.is_empty());
    assert!(project_choice(
        &mut state,
        &pending,
        "desired_microphone_side",
        &json!("right")
    ));
    assert_eq!(state.device_controls_requested.get(&1), Some(&1));
    pending.confirm_control(&mut state, 1, 0);
    assert!(!project_choice(
        &mut state,
        &pending,
        "desired_microphone_side",
        &json!("left")
    ));
    assert_eq!(state.device_controls.get(&1), Some(&0));
    assert!(!state.device_controls_requested.contains_key(&1));
    assert!(state.device_controls_pending.is_empty());
}

#[test]
fn pending_local_write_and_model_capabilities_block_synced_fallback_projection() {
    let mut state = ntpods_ipc::Snapshot {
        model: "A3064".into(),
        firmware: "9A348".into(),
        ..Default::default()
    };
    let mut pending = device_settings::PendingSettings::default();
    let token = pending.begin_control(&mut state, 1, 1, true);
    assert!(!project_choice(
        &mut state,
        &pending,
        "desired_microphone_side",
        &json!("left")
    ));
    assert!(!state.device_controls_requested.contains_key(&1));
    pending.finish_control(&mut state, 1, 1, token, true);
    assert_eq!(state.device_controls_requested.get(&1), Some(&1));
    state.model = "unknown".into();
    assert!(!project_choice(
        &mut state,
        &pending,
        "desired_microphone_side",
        &json!("left")
    ));
    assert_eq!(state.device_controls_requested.get(&1), Some(&1));
}

#[test]
fn synced_allow_off_remains_unconfirmed_and_cannot_override_readback_or_local_write() {
    let mut state = ntpods_ipc::Snapshot {
        model: "A3064".into(),
        firmware: "9A348".into(),
        ..Default::default()
    };
    let mut pending = device_settings::PendingSettings::default();
    assert!(project_choice(
        &mut state,
        &pending,
        "desired_allow_off",
        &json!("on")
    ));
    assert_eq!(state.allow_off_requested, Some(true));
    assert!(!state.allow_off);
    let token = pending.begin_control(&mut state, 0x34, 2, false);
    assert!(!project_choice(
        &mut state,
        &pending,
        "desired_allow_off",
        &json!("on")
    ));
    pending.finish_control(&mut state, 0x34, 2, token, true);
    assert_eq!(state.allow_off_requested, Some(false));
    pending.confirm_control(&mut state, 0x34, 2);
    assert!(!project_choice(
        &mut state,
        &pending,
        "desired_allow_off",
        &json!("on")
    ));
    assert_eq!(state.allow_off_requested, None);
    assert!(!state.allow_off);
    state.device_controls.clear();
    state.model = "A2083".into();
    assert!(!project_choice(
        &mut state,
        &pending,
        "desired_allow_off",
        &json!("on")
    ));
}

#[test]
fn old_phone_preferences_are_readable_but_never_enable_calls_or_overwrite_local_settings() {
    let fixture = Fixture::new();
    let mut store = fixture.load();
    store.ensure_device(1).unwrap();
    let old = store.get(1, "desired_case_volume").unwrap().clone();
    let observed = CompanionPreference {
        rev: "8000000000000000".into(),
        origin: "android".into(),
        ..record("desired_case_volume", json!("50"))
    };
    store.saved.observed.insert("000000000001:desired_case_volume".into(), observed);
    store.saved.local_call_consent = true;
    store.put(1, record("call_takeover_enabled", json!(true)));
    store.persist().unwrap();
    let mut restored = fixture.load();
    assert_eq!(restored.get(1, "desired_case_volume"), Some(&old));
    assert!(!restored.status(1).local_call_consent);
    assert!(!restored.records(1).iter().any(|r| r.key == "call_takeover_enabled"));
    let edited = restored
        .local(1, "desired_case_volume", json!("25"))
        .unwrap();
    assert_eq!(edited.rev, "8000000000000001");
    assert_eq!(edited.origin, "pc");
}
