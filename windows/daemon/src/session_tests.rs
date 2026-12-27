//! Device-free context for tests that exercise production session dispatch.
use super::*;

#[cfg(feature = "experimental-playback")]
mod windows_audio {
    use super::*;

    // The research build has one device-wide hearing probe. Its try_lock
    // correctly defers a competing session, so simulate one daemon at a time.
    static SESSION: Mutex<()> = Mutex::new(());

    fn connected() -> (Ctx, u64) {
        let ctx = Ctx::for_test();
        ctx.mac.store(17, Ordering::Release);
        ctx.dongle.inventory_ready();
        {
            let mut s = ctx.state.lock().unwrap();
            s.connected = true;
            s.playback_native_driver = true;
            s.playback_available = true;
            s.playback_mode = ipc::PlaybackMode::AacEld;
            s.playback_state = "disconnected".into();
        }
        assert!(claim_windows_connection(
            true,
            &ctx.connect_requested,
            &ctx.user_disconnected,
            &ctx.shutting_down,
            None
        ));
        let passive = ctx.connect_requested.snapshot();
        (ctx, passive)
    }

    fn adopt(ctx: &Ctx, token: u64) -> bool {
        adopt_windows_audio(ctx, 17, token, |mac| mac == 17, || Some(3))
    }

    fn worn_after_sign_in() -> Ctx {
        let (mut ctx, first) = connected();
        assert!(ctx.connect_requested.release(first));
        ctx.state.lock().unwrap().connected = false;
        ctx.mic_clock = Instant::now() - Duration::from_millis(1500);
        for ms in [10, 1010] {
            let at = nearby_finder::ReportTime::new(Some(ms), ms, ms).unwrap();
            ctx.case_wake.lock().unwrap().observe(at, ms, Some(true), true, true, false);
        }
        ctx
    }

    fn open_from_case(ctx: &Ctx) -> u64 {
        assert!(wake_controls(ctx, 17, None, |mac| mac == 17));
        let request = &ctx.connect_requested;
        let token = request.snapshot();
        assert!(!request.audio_requested() && !request.explicit());
        assert!(!request.may_open_controls(token, false));
        assert!(!wake_controls(ctx, 17, None, |_| panic!()));
        assert!(wake_controls(ctx, 17, Some(token), |_| true));
        assert!(ctx.case_wake.lock().unwrap().take_page(token, 1500));
        ctx.state.lock().unwrap().connected = true;
        assert!(ctx.case_wake.lock().unwrap().control_opened(1500));
        assert!(!adopt(ctx, token));
        token
    }

    #[test]
    fn reboot_wake_needs_a_bond_live_windows_link_and_fresh_idle_source() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = worn_after_sign_in();
        assert!(!wake_controls(&ctx, 17, None, |_| false));
        assert!(!wake_controls(&ctx, 18, None, |_| true));
        ctx.state.lock().unwrap().link_stale = true;
        let token = open_from_case(&ctx);
        ctx.state.lock().unwrap().link_stale = false;
        assert!(!adopt(&ctx, token));
        ctx.case_wake.lock().unwrap().route(0, 1500);
        assert!(!adopt_windows_audio(&ctx, 17, token, |_| false, || panic!()));
        assert!(adopt(&ctx, token));
        assert!(ctx.connect_requested.audio_requested());
        assert!(!ctx.connect_requested.explicit());
        assert!(!adopt(&ctx, token));
    }

    #[test]
    fn disconnect_holds_just_this_pair_across_sign_in_and_cancels_pending_wake() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = worn_after_sign_in();
        ctx.save_disconnect(17, true);
        assert!(!ctx.user_disconnected.load(Ordering::Acquire));
        assert!(!wake_controls(&ctx, 17, None, |_| true));
        ctx.save_disconnect(17, false);
        ctx.save_disconnect(18, true);
        assert!(wake_controls(&ctx, 17, None, |_| true));
        let token = ctx.connect_requested.snapshot();
        ctx.save_disconnect(17, true);
        assert!(!wake_controls(&ctx, 17, Some(token), |_| true));
        ctx.state.lock().unwrap().connected = true;
        ctx.case_wake.lock().unwrap().route(0, 1500);
        assert!(!adopt(&ctx, token));
        ctx.connect_requested.store(false, Ordering::Release);
        ctx.save_disconnect(17, false);
        ctx.state.lock().unwrap().connected = false;
        assert!(!wake_controls(&ctx, 17, Some(token), |_| true));
        assert!(ctx.manually_disconnected(18));
    }

    #[test]
    fn phone_music_or_call_during_handshake_prevents_windows_audio() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        for activity in [1, 2, 3] {
            let ctx = worn_after_sign_in();
            let token = open_from_case(&ctx);
            ctx.case_wake.lock().unwrap().route(0, 1500);
            media::observe_route(&ctx, &[4, 0, 4, 0, 14, 0, 18, 0, 0, 0, 0, 0, activity], &[17]);
            assert!(!adopt(&ctx, token));
            assert!(!ctx.connect_requested.audio_requested());
        }
    }

    #[test]
    fn reconnect_after_a_phone_takeover_needs_fresh_idle_before_adoption() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        for activity in [1, 2, 3] {
            let (ctx, token) = connected();
            assert!(adopt(&ctx, token));
            let request = &ctx.connect_requested;
            media::observe_route(&ctx, &[4, 0, 4, 0, 14, 0, 18, 0, 0, 0, 0, 0, activity], &[17]);
            assert!(request.release(request.snapshot()));
            media::reset_route(&ctx);
            assert!(request.claim());
            let next = request.snapshot();
            media::reset_route(&ctx);
            assert!(ctx.case_wake.lock().unwrap().control_opened(0));
            assert!(!adopt(&ctx, next));
            let now = ctx.mic_clock.elapsed().as_millis() as u64;
            ctx.case_wake.lock().unwrap().route(0, now);
            assert!(adopt(&ctx, next));
        }
    }

    #[test]
    fn phone_first_removal_can_publish_a_parked_output_only_after_matching_idle() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        // Pro 3: phone music, two-host inventory, more phone music, then
        // a source-less NONE when the Pixel player pauses.
        let hosts = [4, 0, 4, 0, 46, 0, 0, 0, 2, 0, 0, 0, 0, 0, 17, 0, 0, 0, 0, 0, 0, 0, 18, 0, 0];
        for idle_radio in [0, 18] {
            let ctx = worn_after_sign_in();
            let token = open_from_case(&ctx);
            let source = |radio, activity| {
                media::observe_route(&ctx, &[4, 0, 4, 0, 14, 0, radio, 0, 0, 0, 0, 0, activity], &[17]);
                ctx.case_wake.lock().unwrap().route(activity, 1500);
            };
            source(18, 2);
            media::observe_route(&ctx, &hosts, &[17]);
            source(18, 2);
            assert!(!adopt(&ctx, token));
            source(17, 0);
            assert!(!adopt(&ctx, token));
            source(idle_radio, 0);
            assert!(adopt(&ctx, token));
            assert!(automatic_route_available(&ctx, 17));
            assert!(!media::allows_windows_audio(&ctx));
            assert!(playback::route_hold(&ctx).is_some());
            assert!(!ctx.connect_requested.explicit());
            source(18, 2);
            assert!(!automatic_route_available(&ctx, 17));
        }
    }

    #[test]
    fn late_phone_activity_blocks_passive_playback_even_after_adoption() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = worn_after_sign_in();
        let token = open_from_case(&ctx);
        ctx.case_wake.lock().unwrap().route(0, 1500);
        assert!(adopt(&ctx, token));
        assert!(automatic_route_available(&ctx, 17));
        media::observe_route(&ctx, &[4, 0, 4, 0, 14, 0, 18, 0, 0, 0, 0, 0, 2], &[17]);
        assert!(!automatic_route_available(&ctx, 17));
    }

    #[test]
    fn wake_respects_find_capture_dongle_and_late_loss_of_bond() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = worn_after_sign_in();
        ctx.capture_active.store(true, Ordering::Release);
        assert!(!wake_controls(&ctx, 17, None, |_| true));
        ctx.capture_active.store(false, Ordering::Release);
        ctx.state.lock().unwrap().dongle.present = true;
        assert!(!wake_controls(&ctx, 17, None, |_| true));
        ctx.state.lock().unwrap().dongle.present = false;
        assert!(wake_controls(&ctx, 17, None, |_| true));
        let token = ctx.connect_requested.snapshot();
        assert!(!wake_controls(&ctx, 17, Some(token), |_| false));
        let mut finder = nearby_finder::Finder::new("x".into(), true);
        assert!(finder.start("x").is_some());
        *ctx.nearby_finder.lock().unwrap() = finder;
        assert!(!wake_controls(&ctx, 17, Some(token), |_| true));
        ctx.state.lock().unwrap().connected = true;
        ctx.case_wake.lock().unwrap().route(0, 1500);
        assert!(!adopt(&ctx, token));
    }

    #[test]
    fn startup_adopts_once_per_live_link_and_never_grants_paging() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let (ctx, first) = connected();
        let request = &ctx.connect_requested;
        assert!(!request.audio_requested());
        assert!(!adopt_windows_audio(
            &ctx,
            17,
            first,
            |_| false,
            || panic!()
        ));
        assert!(adopt(&ctx, first));
        let active = request.snapshot();
        assert!(!request.explicit() && request.audio_requested());
        assert!(request.may_open_controls(active, true));
        assert!(!request.may_open_controls(active, false));
        assert!(!request.claim() && !request.release(first));
        assert!(!adopt_windows_audio(
            &ctx,
            17,
            first,
            |_| panic!(),
            || panic!()
        ));
        assert!(!adopt(&ctx, active));
        assert!(request.release(active));
        assert!(!request.audio_requested());
        assert!(request.claim());
        assert!(!adopt(&ctx, first));
        assert!(adopt(&ctx, request.snapshot()));
        request.store(true, Ordering::Release);
        assert!(!adopt(&ctx, request.snapshot()));
        assert!(request.explicit());
    }

    #[test]
    fn late_driver_with_waiting_windows_capture_can_start_stereo_then_the_mic() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let (ctx, token) = connected();
        ctx.capture_active.store(true, Ordering::Release);
        ctx.state.lock().unwrap().playback_native_driver = false;
        assert!(!adopt(&ctx, token));
        ctx.state.lock().unwrap().playback_native_driver = true;
        assert!(!adopt_windows_audio(&ctx, 17, token, |_| true, || None));
        assert!(adopt(&ctx, token));
        let s = ctx.state.lock().unwrap();
        assert_eq!(s.playback_state, "starting");
        assert!(microphone_connection_allowed(
            &s,
            ctx.connect_requested.audio_requested()
        ));
        assert!(!selected_audio_output_ready(
            s.playback_mode,
            "starting",
            17,
            false,
            Some(17),
            true
        ));
        assert!(selected_audio_output_ready(
            s.playback_mode,
            "ready",
            17,
            false,
            Some(17),
            ctx.connect_requested.audio_requested()
        ));
    }

    #[test]
    fn startup_respects_disconnect_repair_handoff_and_mic_activity() {
        let _session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let (ctx, token) = connected();
        for flag in [
            &ctx.shutting_down,
            &ctx.user_disconnected,
            &ctx.wants_reconnect,
            &ctx.mic_on,
        ] {
            flag.store(true, Ordering::Release);
            assert!(!adopt(&ctx, token));
            flag.store(false, Ordering::Release);
        }
        let blockers: &[fn(&mut Snapshot)] = &[
            |s| s.connected = false,
            |s| s.link_stale = true,
            |s| s.dongle.present = true,
            |s| s.playback_mode = ipc::PlaybackMode::Windows,
            |s| s.mic_uplink_active = true,
            |s| s.playback_buffer_target_ms = Some(60),
        ];
        for block in blockers {
            let (blocked, t) = connected();
            block(&mut blocked.state.lock().unwrap());
            assert!(!adopt(&blocked, t));
        }
        *ctx.paired_target.lock().unwrap() = Some(PairedTarget {
            address: 19,
            request: token,
            stage: PairingStage::Validating,
        });
        assert!(!adopt(&ctx, token));
        *ctx.paired_target.lock().unwrap() = None;
        ctx.pending_audio_disconnect.lock().unwrap().needs_rebuild = true;
        assert!(!adopt(&ctx, token));
        ctx.pending_audio_disconnect.lock().unwrap().needs_rebuild = false;
        media::observe_route(&ctx, &[4, 0, 4, 0, 9, 0, 6, 2, 0, 0, 0], &[17]);
        assert!(!adopt(&ctx, token));
        media::observe_route(&ctx, &[4, 0, 4, 0, 9, 0, 6, 1, 0, 0, 0], &[17]);
        assert!(!adopt_windows_audio(
            &ctx,
            17,
            token,
            |_| {
                ctx.connect_requested.store(false, Ordering::Release);
                true
            },
            || panic!("a stale discovery must not reserve an audio intent")
        ));
    }
}

impl Ctx {
    pub(crate) fn for_test() -> Self {
        Self {
            dongle: Arc::default(),
            dongle_health: Arc::default(),
            companion: Arc::default(),
            companion_preferences: Arc::new(Mutex::new(companion_prefs::Store::for_test())),
            companion_actions: Arc::default(),
            state: Arc::new(Mutex::new(Snapshot::default())),
            battery_keys: Arc::default(),
            battery_cache: Arc::default(),
            case_battery_cache: Arc::default(),
            settings_pending: Arc::default(),
            charge_requests: Arc::default(),
            settings_write: Arc::default(),
            mic_preference: Arc::default(),
            #[cfg(feature = "experimental-playback")]
            playback_selection: Arc::new(Mutex::new(playback::Selection::new(
                ipc::PlaybackMode::Windows,
            ))),
            #[cfg(feature = "experimental-playback")]
            playback_buffer: Arc::default(),
            #[cfg(feature = "experimental-playback")]
            audio_change_busy: Arc::default(),
            mic_demand: Arc::default(),
            mic_clock: Instant::now(),
            hardware_check: Arc::default(),
            case_observed_tick: Arc::default(),
            hr_commands: Arc::default(),
            hr_generation: Arc::default(),
            spatial: Arc::default(),
            head_tracking: Arc::default(),
            nearby_finder: Arc::new(Mutex::new(nearby_finder::Finder::new(String::new(), false))),
            nearby_last_heard_tick: Arc::default(),
            case_last_heard_tick: Arc::default(),
            case_awake_done: Arc::new(AtomicBool::new(true)),
            auto_pause: Arc::new(Mutex::new(media::AutoPausePolicy::new(true))),
            hr_db: hrdb::HrDb::for_test(),
            state_publication: Arc::default(),
            clients: Arc::default(),
            driver_cell: Arc::default(),
            shared_driver: Arc::default(),
            mic_on: Arc::default(),
            hq_mic_quiet: Arc::new(AtomicBool::new(true)),
            capture_active: Arc::default(),
            shutting_down: Arc::default(),
            receiver_done: Arc::default(),
            wx_host_done: Arc::new(AtomicBool::new(true)),
            playback_done: Arc::default(),
            shutdown_cleanup_failed: Arc::default(),
            auto_mode: Arc::default(),
            hr_on: Arc::default(),
            hr_got_sample: Arc::default(),
            hr_stream_live: Arc::default(),
            hr_retrying: Arc::default(),
            connect_requested: Arc::new(ConnectionRequest::new(false)),
            case_return: Arc::default(),
            case_wake: Arc::default(),
            manual_disconnect: Arc::default(),
            paired_target: Arc::default(),
            wants_reconnect: Arc::default(),
            wants_settings_refresh: Arc::default(),
            hearing_confirmation: Arc::default(),
            accommodations_confirmation: Arc::default(),
            accommodations_edits: Arc::default(),
            automatic_settings: Arc::default(),
            pipe: Arc::new(micpipe::MicPipeCell::for_test()),
            conv_duck: Arc::new(Mutex::new(volume::ConvDuck::new(25))),
            user_disconnected: Arc::default(),
            pending_audio_disconnect: Arc::default(),
            last_repair: Arc::default(),
            dev_name: Arc::default(),
            mac: Arc::default(),
        }
    }
}
