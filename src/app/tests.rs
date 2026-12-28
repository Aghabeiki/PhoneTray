use super::*;
use phone_tray::coordinator::{About, AvailableUpdate, PairingStatus, PairingView, UpdateStep};
use phone_tray::lifecycle::TrayMessage;
use phone_tray::model::{
    AppEntry, CatalogResult, Device, DeviceState, Generation, Orientation, RequestTag, UserId,
    DEFAULT_SETTINGS,
};
use phone_tray::update::install::PendingUpdate;

struct Harness {
    app: App,
    commands: mpsc::Receiver<Command>,
    _views: watch::Sender<Arc<View>>,
    _tray: mpsc::Sender<TrayEvent>,
}

fn harness() -> Harness {
    let (commands_tx, commands) = mpsc::channel(8);
    let (views, views_rx) = watch::channel(Arc::new(View::default()));
    let (tray_tx, tray_rx) = mpsc::channel(1);
    let (app, _) = App::with_tray(
        Bridge {
            commands: commands_tx,
            views: views_rx,
        },
        Arc::new(tokio::sync::Mutex::new(tray_rx)),
    );
    Harness {
        app,
        commands,
        _views: views,
        _tray: tray_tx,
    }
}

/// True when the task would run something (anything but `Task::none()`).
fn has_work(task: Task<Message>) -> bool {
    // An empty task (`Task::none()`) has no abort handle to cancel.
    !task.abortable().1.is_aborted()
}

fn id() -> window::Id {
    window::Id::unique()
}

fn tray(message: TrayMessage) -> Message {
    Message::Tray(TrayEvent::Message(message))
}

fn open_normal(h: &mut Harness) -> window::Id {
    assert!(has_work(h.app.update(tray(TrayMessage::Open))));
    let window = id();
    let _ = h.app.update(Message::WindowOpened(window));
    window
}

fn png() -> Vec<u8> {
    let mut out = Vec::new();
    let image = ::image::RgbaImage::from_pixel(96, 96, ::image::Rgba([200, 10, 10, 255]));
    ::image::DynamicImage::ImageRgba8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut out),
            ::image::ImageFormat::Png,
        )
        .unwrap();
    out
}

fn app_entry(package: &str, icon: Option<Vec<u8>>) -> AppEntry {
    AppEntry {
        package: package.into(),
        label: package.into(),
        version_code: 1,
        last_update_time: 1,
        icon_png: icon,
        orientation: Orientation::Any,
        target_sdk: 34,
        is_game: false,
    }
}

fn tag(serial: &str, generation: u64) -> RequestTag {
    RequestTag {
        serial: serial.into(),
        user: UserId(0),
        generation: Generation(generation),
    }
}

fn catalog(serial: &str, generation: u64, apps: Vec<AppEntry>) -> Option<Arc<CatalogResult>> {
    // The coordinator prepares icons off the UI thread; mirror that here.
    let icons = apps
        .iter()
        .filter_map(|app| {
            let icon = phone_tray::icons::prepare_icon(app.icon_png.as_deref()?)?;
            Some((app.package.clone(), icon))
        })
        .collect();
    Some(Arc::new(CatalogResult {
        tag: tag(serial, generation),
        apps,
        skipped_records: 0,
        icons,
    }))
}

fn runtime(h: &mut Harness, change: impl FnOnce(&mut View)) -> Task<Message> {
    let mut view = (*h.app.view).clone();
    change(&mut view);
    h.app.update(Message::Runtime(Arc::new(view)))
}

#[test]
fn tray_registered_opens_no_window() {
    let mut h = harness();
    assert!(!has_work(
        h.app.update(Message::Tray(TrayEvent::Registered))
    ));
    assert!(!h.app.lifecycle.window_is_open());
    let _ = h.app.view(id());
}

#[test]
fn tray_failure_opens_one_fallback_window() {
    let mut h = harness();
    assert!(has_work(
        h.app
            .update(Message::Tray(TrayEvent::Failed("no host".into())))
    ));
    assert!(h.app.lifecycle.fallback_active());
    assert_eq!(h.app.tray_failure.as_deref(), Some("no host"));
    // A second failure must not open another window.
    assert!(!has_work(
        h.app
            .update(Message::Tray(TrayEvent::Failed("again".into())))
    ));
    let _ = h.app.view(id());
}

#[test]
fn tray_open_opens_picker_once_then_only_focuses() {
    let mut h = harness();
    let window = open_normal(&mut h);
    assert_eq!(h.app.tab, Tab::Picker);
    assert_eq!(h.app.window, Some(window));
    assert!(h.app.lifecycle.window_is_open());
    // Already open: focus the existing window, keep the current tab.
    h.app.tab = Tab::Settings;
    assert!(has_work(h.app.update(tray(TrayMessage::Open))));
    assert_eq!(h.app.window, Some(window));
    assert_eq!(h.app.tab, Tab::Settings);
}

#[test]
fn tray_settings_shows_settings_with_saved_values() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| v.settings.max_fps = 33);
    assert!(has_work(h.app.update(tray(TrayMessage::Settings))));
    assert_eq!(h.app.tab, Tab::Settings);
    assert_eq!(h.app.settings.max_fps, "33");
    let _ = h.app.view(id());
}

#[test]
fn tray_quit_requests_quit_once_and_sends_command() {
    let mut h = harness();
    assert!(has_work(h.app.update(tray(TrayMessage::Quit))));
    assert!(h.app.lifecycle.quit_requested());
    assert!(matches!(h.commands.try_recv(), Ok(Command::Quit)));
    // The second request does not start shutdown again.
    assert!(!has_work(h.app.update(Message::Quit)));
    assert!(h.commands.try_recv().is_err());
    let _ = h.app.view(id());
}

#[test]
fn focus_loss_hides_only_after_focus_was_gained() {
    let mut h = harness();
    let window = open_normal(&mut h);
    // Never focused: losing focus must not hide.
    assert!(!has_work(h.app.update(Message::WindowFocus(window, false))));
    assert!(!has_work(h.app.update(Message::WindowFocus(window, true))));
    assert!(h.app.had_focus);
    assert!(has_work(h.app.update(Message::WindowFocus(window, false))));
}

#[test]
fn focus_events_for_other_windows_are_ignored() {
    let mut h = harness();
    let window = open_normal(&mut h);
    let _ = h.app.update(Message::WindowFocus(window, true));
    assert!(!has_work(h.app.update(Message::WindowFocus(id(), false))));
    assert!(h.app.had_focus);
}

#[test]
fn reopened_window_resets_focus_tracking() {
    let mut h = harness();
    let window = open_normal(&mut h);
    let _ = h.app.update(Message::WindowFocus(window, true));
    let _ = h.app.update(Message::WindowClosed(window));
    assert_eq!(h.app.window, None);
    assert!(!h.app.lifecycle.window_is_open());
    open_normal(&mut h);
    assert!(!h.app.had_focus);
}

#[test]
fn hide_closes_a_popup_but_only_for_its_own_window() {
    let mut h = harness();
    let window = open_normal(&mut h);
    assert!(!has_work(h.app.update(Message::Hide(id()))));
    assert!(has_work(h.app.update(Message::Hide(window))));
}

#[test]
fn fallback_window_never_hides() {
    let mut h = harness();
    let _ = h.app.update(Message::Tray(TrayEvent::Failed("x".into())));
    let window = id();
    let _ = h.app.update(Message::WindowOpened(window));
    let _ = h.app.update(Message::WindowFocus(window, true));
    assert!(!has_work(h.app.update(Message::WindowFocus(window, false))));
    assert!(!has_work(h.app.update(Message::Hide(window))));
}

#[test]
fn quit_requested_never_hides() {
    let mut h = harness();
    let window = open_normal(&mut h);
    let _ = h.app.update(Message::WindowFocus(window, true));
    let _ = h.app.update(Message::Quit);
    assert!(!has_work(h.app.update(Message::WindowFocus(window, false))));
    assert!(!has_work(h.app.update(Message::Hide(window))));
}

#[test]
fn runtime_loads_catalog_icons_and_clears_them_on_change() {
    let mut h = harness();
    let apps = vec![
        app_entry("com.a", Some(png())),
        app_entry("com.b", None),
        app_entry("com.c", Some(b"not a png".to_vec())),
    ];
    let _ = runtime(&mut h, |v| v.catalog = catalog("S1", 1, apps));
    // Only icons the coordinator prepared (valid PNG) get a handle.
    assert!(h.app.icons.contains_key("com.a"));
    assert!(!h.app.icons.contains_key("com.b"));
    assert!(!h.app.icons.contains_key("com.c"));
    // Unchanged catalog keeps icons; a new one replaces them.
    let _ = runtime(&mut h, |v| v.status = "x".into());
    assert_eq!(h.app.icons.len(), 1);
    let _ = runtime(&mut h, |v| {
        v.catalog = catalog("S1", 2, vec![app_entry("com.d", Some(png()))])
    });
    assert_eq!(h.app.icons.keys().collect::<Vec<_>>(), ["com.d"]);
    let _ = runtime(&mut h, |v| v.catalog = None);
    assert!(h.app.icons.is_empty());
    let _ = h.app.view(id());
}

#[test]
fn saved_revision_returns_to_picker_with_saved_draft() {
    let mut h = harness();
    let _ = h.app.update(Message::ShowSettings);
    let _ = h
        .app
        .update(Message::Setting(SettingsField::MaxFps, "12".into()));
    assert_eq!(h.app.tab, Tab::Settings);
    let _ = runtime(&mut h, |v| {
        v.saved_revision += 1;
        v.settings.max_fps = 45;
    });
    assert_eq!(h.app.tab, Tab::Picker);
    assert_eq!(h.app.settings.max_fps, "45");
}

#[test]
fn runtime_updates_keep_the_settings_draft_while_editing() {
    let mut h = harness();
    let _ = h.app.update(Message::ShowSettings);
    let _ = h
        .app
        .update(Message::Setting(SettingsField::MaxFps, "12".into()));
    let _ = runtime(&mut h, |v| v.status = "busy".into());
    assert_eq!(h.app.tab, Tab::Settings);
    assert_eq!(h.app.settings.max_fps, "12");
    let _ = h.app.view(id());
}

#[test]
fn runtime_refreshes_the_draft_outside_settings() {
    let mut h = harness();
    h.app.settings.max_fps = "junk".into();
    let _ = runtime(&mut h, |v| v.settings.max_fps = 50);
    assert_eq!(h.app.settings.max_fps, "50");
}

#[test]
fn pairing_qr_follows_the_payload() {
    let mut h = harness();
    let pairing = |payload: Option<&str>| PairingView {
        qr_payload: payload.map(str::to_owned),
        status: PairingStatus::WaitingForScan,
    };
    let _ = h.app.update(Message::ShowPairing);
    assert_eq!(h.app.tab, Tab::Pairing);
    assert!(matches!(h.commands.try_recv(), Ok(Command::StartQrPairing)));
    let _ = runtime(&mut h, |v| {
        v.pairing = Some(pairing(Some("WIFI:T:ADB;S:a;P:b;;")))
    });
    assert_eq!(
        h.app.qr.as_ref().map(|(t, _)| t.as_str()),
        Some("WIFI:T:ADB;S:a;P:b;;")
    );
    let _ = h.app.view(id());
    let _ = runtime(&mut h, |v| {
        v.pairing = Some(pairing(Some("WIFI:T:ADB;S:c;P:d;;")))
    });
    assert_eq!(
        h.app.qr.as_ref().map(|(t, _)| t.as_str()),
        Some("WIFI:T:ADB;S:c;P:d;;")
    );
    let _ = runtime(&mut h, |v| v.pairing = Some(pairing(None)));
    assert!(h.app.qr.is_none());
    let _ = runtime(&mut h, |v| v.pairing = None);
    assert!(h.app.qr.is_none());
    let _ = h.app.view(id());
}

#[test]
fn runtime_exits_when_the_coordinator_stopped() {
    let mut h = harness();
    assert!(has_work(runtime(&mut h, |v| v.stopped = true)));
}

#[test]
fn runtime_exits_on_unconfirmed_shutdown_only_after_quit() {
    let mut h = harness();
    assert!(!has_work(runtime(&mut h, |v| {
        v.shutdown_error = Some("stuck".into())
    })));
    let _ = h.app.update(Message::Quit);
    assert!(has_work(runtime(&mut h, |v| {
        v.shutdown_error = Some("stuck".into())
    })));
}

#[test]
fn quit_requested_without_error_keeps_running() {
    let mut h = harness();
    let _ = h.app.update(Message::Quit);
    assert!(!has_work(runtime(&mut h, |v| v.status = "stopping".into())));
    let _ = h.app.view(id());
}

#[test]
fn open_sends_the_displayed_catalog_tag() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| {
        v.catalog = catalog("S1", 7, vec![app_entry("com.a", None)])
    });
    let _ = h.app.update(Message::Open("com.a".into()));
    match h.commands.try_recv() {
        Ok(Command::OpenTagged { tag: sent, package }) => {
            assert_eq!(sent, tag("S1", 7));
            assert_eq!(package, "com.a");
        }
        other => panic!("expected OpenTagged, got {other:?}"),
    }
    assert!(h.commands.try_recv().is_err());
}

#[test]
fn open_without_a_catalog_is_ignored() {
    let mut h = harness();
    let _ = h.app.update(Message::Open("com.a".into()));
    assert!(h.commands.try_recv().is_err());
    assert!(h.app.local_error.is_none());
}

#[test]
fn full_command_queue_is_reported_not_lost_silently() {
    let mut h = harness();
    for _ in 0..8 {
        let _ = h.app.update(Message::Refresh);
    }
    assert!(h.app.local_error.is_none());
    let _ = h.app.update(Message::Refresh);
    assert!(h.app.local_error.is_some());
    let _ = h.app.view(id());
}

#[test]
fn view_builds_for_every_tab_and_state() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| {
        v.catalog = catalog("S1", 1, vec![app_entry("com.a", Some(png()))]);
        v.warnings = vec!["careful".into()];
        v.settings = DEFAULT_SETTINGS;
    });
    for tab in [Tab::Picker, Tab::Settings, Tab::Pairing] {
        h.app.tab = tab;
        let _ = h.app.view(id());
    }
    h.app.advanced_open = true;
    h.app.tab = Tab::Settings;
    let _ = h.app.view(id());
    let _ = h
        .app
        .update(Message::Tray(TrayEvent::Failed("no tray".into())));
    let _ = h.app.view(id());
    let _ = h.app.update(Message::Quit);
    let _ = h.app.view(id());
}

fn focused_window(h: &mut Harness) -> window::Id {
    let window = open_normal(h);
    let _ = h.app.update(Message::WindowFocus(window, true));
    window
}

#[test]
fn focus_loss_never_hides_settings_or_pairing() {
    for tab in [Tab::Settings, Tab::Pairing] {
        let mut h = harness();
        let window = focused_window(&mut h);
        h.app.tab = tab;
        assert!(!has_work(h.app.update(Message::WindowFocus(window, false))));
    }
}

#[test]
fn reopen_keeps_settings_tab_and_draft() {
    let mut h = harness();
    let window = focused_window(&mut h);
    let _ = h.app.update(Message::ShowSettings);
    let _ = h
        .app
        .update(Message::Setting(SettingsField::MaxFps, "12".into()));
    let _ = h.app.update(Message::Hide(window));
    let _ = h.app.update(Message::WindowClosed(window));
    open_normal(&mut h);
    assert_eq!(h.app.tab, Tab::Settings);
    assert_eq!(h.app.settings.max_fps, "12");
}

#[test]
fn tray_open_toggles_a_focused_popup_closed() {
    let mut h = harness();
    let _window = focused_window(&mut h);
    assert!(has_work(h.app.update(tray(TrayMessage::Open))));
    assert!(h.app.closing);
    // While closing, another click must not refocus or reopen.
    assert!(!has_work(h.app.update(tray(TrayMessage::Open))));
}

#[test]
fn tray_open_right_after_focus_loss_close_does_not_reopen() {
    let mut h = harness();
    let window = focused_window(&mut h);
    assert!(has_work(h.app.update(Message::WindowFocus(window, false))));
    let _ = h.app.update(Message::WindowClosed(window));
    assert!(!has_work(h.app.update(tray(TrayMessage::Open))));
    assert!(!h.app.lifecycle.window_is_open());
    // A later click (outside the debounce) opens again.
    h.app.focus_close_at = Some(Instant::now() - Duration::from_secs(1));
    assert!(has_work(h.app.update(tray(TrayMessage::Open))));
    assert!(h.app.lifecycle.window_is_open());
}

#[test]
fn tray_open_on_unfocused_settings_only_refocuses() {
    let mut h = harness();
    let _ = focused_window(&mut h);
    h.app.tab = Tab::Settings;
    h.app.focused = false;
    assert!(has_work(h.app.update(tray(TrayMessage::Open))));
    assert!(!h.app.closing);
    assert_eq!(h.app.tab, Tab::Settings);
}

#[test]
fn hide_button_only_for_popups_and_header_builds() {
    let mut h = harness();
    let _ = open_normal(&mut h);
    assert!(h.app.hides_like_a_popup());
    let _ = h.app.view(id());
    assert!(has_work(h.app.update(Message::Drag)));
    let mut f = harness();
    let _ = f.app.update(Message::Tray(TrayEvent::Failed("x".into())));
    let _ = f.app.update(Message::WindowOpened(id()));
    assert!(!f.app.hides_like_a_popup());
    let _ = f.app.view(id());
    assert!(has_work(f.app.update(Message::Drag)));
}

#[test]
fn save_with_invalid_fields_shows_errors_and_sends_nothing() {
    let mut h = harness();
    let _ = h.app.update(Message::ShowSettings);
    let _ = h
        .app
        .update(Message::Setting(SettingsField::MaxFps, "abc".into()));
    let _ = h
        .app
        .update(Message::Setting(SettingsField::Dpi, "x".into()));
    let _ = h.app.update(Message::SaveSettings);
    assert!(h.commands.try_recv().is_err());
    assert_eq!(h.app.field_errors.len(), 2);
    let _ = h.app.view(id());
    // Editing a field clears its error only.
    let _ = h
        .app
        .update(Message::Setting(SettingsField::Dpi, " 320 ".into()));
    assert_eq!(h.app.field_errors.len(), 1);
    let _ = h
        .app
        .update(Message::Setting(SettingsField::MaxFps, " 60 ".into()));
    let _ = h.app.update(Message::SaveSettings);
    assert!(matches!(h.commands.try_recv(), Ok(Command::Save(_))));
}

#[test]
fn warnings_can_be_dismissed() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| v.warnings = vec!["careful".into()]);
    let _ = h.app.update(Message::DismissWarning("careful".into()));
    assert!(h.app.dismissed.contains("careful"));
    let _ = h.app.view(id());
    h.app.local_error = Some("x".into());
    let _ = h.app.update(Message::DismissLocalError);
    assert!(h.app.local_error.is_none());
}

fn ready_catalog(h: &mut Harness) {
    let _ = runtime(h, |v| {
        v.ready = true;
        v.catalog_current = true;
        v.catalog = catalog(
            "S1",
            1,
            vec![
                app_entry("com.a", None),
                app_entry("com.b", None),
                app_entry("com.c", None),
            ],
        );
    });
}

#[test]
fn arrows_select_and_enter_opens_selected_or_first() {
    let mut h = harness();
    ready_catalog(&mut h);
    // Enter without a selection opens the first launchable app.
    let _ = h.app.update(Message::LaunchSelected);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::OpenTagged { package, .. }) if package == "com.a"
    ));
    let _ = h.app.update(Message::NavApp(1));
    assert_eq!(h.app.selected_app.as_deref(), Some("com.a"));
    let _ = h.app.update(Message::NavApp(1));
    let _ = h.app.update(Message::NavApp(1));
    let _ = h.app.update(Message::NavApp(1));
    assert_eq!(h.app.selected_app.as_deref(), Some("com.c"));
    let _ = h.app.update(Message::NavApp(-1));
    assert_eq!(h.app.selected_app.as_deref(), Some("com.b"));
    let _ = h.app.update(Message::LaunchSelected);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::OpenTagged { package, .. }) if package == "com.b"
    ));
    let _ = h.app.view(id());
}

#[test]
fn navigation_skips_running_apps_and_respects_search_and_busy() {
    let mut h = harness();
    ready_catalog(&mut h);
    let _ = runtime(&mut h, |v| {
        v.active
            .insert("S1".into(), ["com.a".to_owned()].into_iter().collect());
    });
    let _ = h.app.update(Message::NavApp(1));
    assert_eq!(h.app.selected_app.as_deref(), Some("com.b"));
    let _ = h.app.update(Message::SearchChanged("com.c".into()));
    assert_eq!(h.app.selected_app, None);
    let _ = h.app.update(Message::LaunchSelected);
    assert!(matches!(
        h.commands.try_recv(),
        Ok(Command::OpenTagged { package, .. }) if package == "com.c"
    ));
    let _ = runtime(&mut h, |v| v.launching = true);
    let _ = h.app.update(Message::LaunchSelected);
    assert!(h.commands.try_recv().is_err(), "busy: Enter does nothing");
    let _ = h.app.update(Message::ClearSearch);
    assert!(h.app.search.is_empty());
    let _ = h.app.view(id());
}

#[test]
fn transitional_and_disconnected_states_build() {
    let mut h = harness();
    ready_catalog(&mut h);
    let _ = runtime(&mut h, |v| {
        v.loading = true;
        v.launching = true;
        v.launching_label = Some("A".into());
        v.selected = Some("GONE".into());
    });
    let _ = h.app.view(id());
    h.app.advanced_open = true;
    h.app.tab = Tab::Settings;
    let _ = h.app.view(id());
}

#[test]
fn reopen_keeps_pairing_and_settings_tray_cancels_it() {
    let mut h = harness();
    let window = focused_window(&mut h);
    let _ = h.app.update(Message::ShowPairing);
    let _ = h.commands.try_recv();
    let _ = h.app.update(Message::Hide(window));
    let _ = h.app.update(Message::WindowClosed(window));
    open_normal(&mut h);
    assert_eq!(h.app.tab, Tab::Pairing);
    let _ = h.app.update(tray(TrayMessage::Settings));
    assert_eq!(h.app.tab, Tab::Settings);
    // The window coming and going is told too.
    assert!(std::iter::from_fn(|| h.commands.try_recv().ok())
        .any(|command| matches!(command, Command::CancelPairing)));
}

#[test]
fn every_number_field_is_in_an_always_visible_group() {
    let shown: Vec<SettingsField> = settings::LAYOUT_ROWS
        .iter()
        .flat_map(|(_, fields)| *fields)
        .chain(
            [
                settings::STREAM_ROWS.as_slice(),
                &settings::WIFI_ROWS,
                &settings::APP_ROWS,
            ]
            .concat()
            .into_iter()
            .map(|(_, field)| field),
        )
        .collect();
    for d in &phone_tray::settings::NUMERIC_FIELDS {
        assert!(shown.contains(&d.field), "{:?}", d.field);
    }
}

#[test]
fn an_invalid_wifi_field_is_named_and_outlined_without_opening_advanced() {
    let mut h = harness();
    let _ = h.app.update(Message::ShowSettings);
    let _ = h
        .app
        .update(Message::Setting(SettingsField::WifiMaxFps, "999".into()));
    let _ = h.app.update(Message::SaveSettings);
    assert!(h.commands.try_recv().is_err());
    assert!(!h.app.advanced_open);
    assert_eq!(h.app.field_errors[0].field(), SettingsField::WifiMaxFps);
    let banner = h.app.settings_banner().unwrap();
    assert!(banner.starts_with("Wi-Fi frame rate limit"), "{banner}");
}

fn device(serial: &str, state: DeviceState) -> Device {
    Device {
        serial: serial.into(),
        state,
        model: None,
        product: None,
        device: None,
        transport_id: None,
        hardware_id: None,
        connections: vec![serial.into()],
    }
}

#[test]
fn an_only_unusable_phone_says_what_to_do() {
    for (state, status, detail) in [
        (
            DeviceState::Unauthorized,
            "Allow USB debugging on the phone",
            "tap Allow",
        ),
        (DeviceState::Offline, "The phone is offline", "Reconnect it"),
        (
            DeviceState::Other("recovery".into()),
            "The phone is not ready",
            "recovery",
        ),
    ] {
        let mut h = harness();
        // Nothing is selected: an unusable phone is never picked by itself.
        let _ = runtime(&mut h, |v| {
            v.ready = true;
            v.devices = vec![device("S1", state.clone())];
        });
        let guidance = h.app.guidance();
        assert!(guidance.status.starts_with(status), "{}", guidance.status);
        assert_eq!(guidance.title, guidance.status);
        let text = guidance.detail.unwrap();
        assert!(text.contains(detail), "{text}");
        assert!(!guidance.add_wifi);
        let _ = h.app.view(id());
    }
    // A Wi-Fi connection has no USB to speak of.
    let mut h = harness();
    let _ = runtime(&mut h, |v| {
        v.ready = true;
        v.devices = vec![device("192.168.1.5:5555", DeviceState::Unauthorized)];
    });
    assert_eq!(h.app.guidance().status, "Allow debugging on the phone");
}

#[test]
fn several_phones_ask_for_a_choice() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| {
        v.ready = true;
        v.devices = vec![
            device("S1", DeviceState::Unauthorized),
            device("S2", DeviceState::Authorized),
        ];
    });
    assert_eq!(h.app.guidance().status, "Choose a phone");
}

#[test]
fn with_no_phone_the_main_area_explains_how_to_connect_one() {
    let mut h = harness();
    assert!(!h.app.guidance().add_wifi, "still starting");
    let _ = runtime(&mut h, |v| v.ready = true);
    let guidance = h.app.guidance();
    assert_eq!(guidance.status, "No phone connected");
    assert!(guidance.detail.unwrap().contains("USB debugging"));
    assert!(guidance.add_wifi);
    let _ = h.app.view(id());
}

fn running(h: &mut Harness, packages: &[&str]) {
    let _ = runtime(h, |v| {
        v.active.insert(
            "S1".into(),
            packages.iter().map(|p| (*p).to_owned()).collect(),
        );
    });
}

#[test]
fn a_running_app_is_listed_only_in_the_card() {
    let mut h = harness();
    ready_catalog(&mut h);
    running(&mut h, &["com.a"]);
    let listed: Vec<_> = h
        .app
        .visible_apps("S1")
        .iter()
        .map(|a| a.package.clone())
        .collect();
    assert_eq!(listed, ["com.b", "com.c"]);
    let _ = h.app.view(id());
}

#[test]
fn a_search_matching_only_running_apps_says_they_are_open() {
    let mut h = harness();
    ready_catalog(&mut h);
    running(&mut h, &["com.a"]);
    let _ = h.app.update(Message::SearchChanged("com.a".into()));
    let message = h.app.empty_list_message("S1");
    assert!(message.contains("Now streaming"), "{message}");
    let _ = h.app.update(Message::SearchChanged("zzz".into()));
    assert!(h.app.empty_list_message("S1").starts_with("No apps match"));
    let _ = h.app.view(id());
}

#[test]
fn the_limit_line_shows_only_at_the_limit() {
    let mut h = harness();
    ready_catalog(&mut h);
    running(&mut h, &["com.a", "com.b"]);
    assert_eq!(h.app.limit_line(), None);
    running(&mut h, &["com.a", "com.b", "com.c"]);
    assert_eq!(
        h.app.limit_line().as_deref(),
        Some("3 of 3 apps open. Stop one to open another.")
    );
    // The limit was lowered while apps were open.
    let _ = runtime(&mut h, |v| v.settings.max_apps_per_phone = 2);
    assert_eq!(
        h.app.limit_line().as_deref(),
        Some("3 apps open, the limit is 2. Stop some to open another.")
    );
    let _ = h.app.view(id());
}

#[test]
fn a_problem_stays_until_dismissed_whatever_the_status_says() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| v.report(About::Action, "It broke."));
    let _ = runtime(&mut h, |v| v.status = "14 apps".into());
    let id = h.app.problem().unwrap().id;
    let _ = h.app.update(Message::DismissProblem(id));
    assert!(h.app.problem().is_none());
    // The same thing failing again is news.
    let _ = runtime(&mut h, |v| v.report(About::Action, "It broke."));
    assert!(h.app.problem().is_some());
}

#[test]
fn dismissing_reveals_the_next_problem_by_priority() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| {
        v.report(About::Apps, "apps");
        v.report(About::Action, "action");
    });
    assert_eq!(h.app.problem().unwrap().text, "action");
    let id = h.app.problem().unwrap().id;
    let _ = h.app.update(Message::DismissProblem(id));
    assert_eq!(h.app.problem().unwrap().text, "apps");
}

#[test]
fn a_lost_phone_beside_an_unusable_one_is_reported_as_lost() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| {
        v.ready = true;
        v.selected = Some("GONE".into());
        v.devices = vec![device("S2", DeviceState::Unauthorized)];
    });
    assert_eq!(h.app.guidance().status, "GONE disconnected");
    assert_eq!(h.app.selector_placeholder(), "Phone disconnected");
}

#[test]
fn the_selector_names_an_only_unusable_phone() {
    let mut h = harness();
    let _ = runtime(&mut h, |v| {
        v.devices = vec![device("S1", DeviceState::Unauthorized)];
    });
    assert_eq!(h.app.selector_placeholder(), "S1 \u{00b7} USB");
}

fn fallback_window(h: &mut Harness) -> window::Id {
    let _ = h
        .app
        .update(Message::Tray(TrayEvent::Failed("no watcher yet".into())));
    let window = id();
    let _ = h.app.update(Message::WindowOpened(window));
    let _ = h.app.update(Message::WindowFocus(window, true));
    window
}

#[test]
fn a_tray_that_appears_late_turns_the_fallback_into_a_popup() {
    let mut h = harness();
    let window = fallback_window(&mut h);
    assert!(!has_work(
        h.app.update(Message::Tray(TrayEvent::Registered))
    ));
    assert!(!h.app.lifecycle.fallback_active(), "no tray notice anymore");
    assert!(has_work(h.app.update(Message::Hide(window))));
    let mut h = harness();
    let window = fallback_window(&mut h);
    let _ = h.app.update(Message::Tray(TrayEvent::Registered));
    assert!(has_work(h.app.update(Message::WindowFocus(window, false))));
}

#[test]
fn a_tray_lost_while_a_window_is_open_makes_it_the_fallback() {
    let mut h = harness();
    let _ = h.app.update(Message::Tray(TrayEvent::Registered));
    let window = focused_window(&mut h);
    assert!(!has_work(
        h.app
            .update(Message::Tray(TrayEvent::Failed("gone".into())))
    ));
    assert!(h.app.lifecycle.fallback_active());
    assert!(!has_work(h.app.update(Message::Hide(window))));
    assert!(!has_work(h.app.update(Message::WindowFocus(window, false))));
}

#[test]
fn a_tray_lost_while_the_popup_is_closing_opens_the_fallback() {
    let mut h = harness();
    let _ = h.app.update(Message::Tray(TrayEvent::Registered));
    let window = focused_window(&mut h);
    assert!(has_work(h.app.update(Message::Hide(window))));
    let _ = h
        .app
        .update(Message::Tray(TrayEvent::Failed("gone".into())));
    assert!(has_work(h.app.update(Message::WindowClosed(window))));
    assert!(h.app.lifecycle.fallback_active());
}

fn told(h: &mut Harness) -> Vec<bool> {
    std::iter::from_fn(|| h.commands.try_recv().ok())
        .filter_map(|command| match command {
            Command::SetWindowOpen(open) => Some(open),
            _ => None,
        })
        .collect()
}

#[test]
fn the_coordinator_is_told_when_the_window_is_shown_and_closed() {
    let mut h = harness();
    let _ = h.app.update(Message::Tray(TrayEvent::Registered));
    assert_eq!(told(&mut h), [false], "nothing is shown at startup");
    let window = open_normal(&mut h);
    assert_eq!(told(&mut h), [true]);
    let _ = h.app.update(Message::Tray(TrayEvent::Registered));
    assert_eq!(told(&mut h), [] as [bool; 0]);
    let _ = h.app.update(Message::WindowClosed(window));
    assert_eq!(told(&mut h), [false]);
}

#[test]
fn a_fallback_window_closed_by_the_window_manager_is_reopened() {
    let mut h = harness();
    let window = fallback_window(&mut h);
    assert!(has_work(h.app.update(Message::WindowClosed(window))));
    assert!(h.app.lifecycle.fallback_active());
    // Until it is there, a tray click must not open a second one.
    assert!(!has_work(h.app.update(tray(TrayMessage::Open))));
    let _ = h.app.update(Message::WindowOpened(id()));
    // Not after Quit.
    let mut h = harness();
    let window = fallback_window(&mut h);
    let _ = h.app.update(Message::Quit);
    assert!(!has_work(h.app.update(Message::WindowClosed(window))));
}

#[test]
fn a_close_request_hides_only_what_may_be_hidden() {
    let mut h = harness();
    let _ = h.app.update(Message::Tray(TrayEvent::Registered));
    let window = focused_window(&mut h);
    assert!(has_work(h.app.update(Message::Hide(window))));
    assert!(!crate::app::popup::window_settings().exit_on_close_request);
}

fn newer(h: &mut Harness, can_install: bool) {
    let _ = runtime(h, |v| {
        v.update.available = Some(AvailableUpdate {
            version: "9.0.0".into(),
            can_install,
        });
        v.update.checked = true;
    });
}

fn sent(h: &mut Harness) -> Vec<Command> {
    std::iter::from_fn(|| h.commands.try_recv().ok())
        .filter(|c| !matches!(c, Command::SetWindowOpen(_)))
        .collect()
}

#[test]
fn the_banner_shows_an_update_until_dismissed_and_the_tray_brings_it_back() {
    let mut h = harness();
    let window = open_normal(&mut h);
    assert_eq!(h.app.update_title(), None);
    newer(&mut h, true);
    assert_eq!(
        h.app.update_title().as_deref(),
        Some("Update available: v9.0.0")
    );
    let _ = h.app.view(window);
    let _ = h.app.update(Message::DismissUpdate);
    assert!(matches!(sent(&mut h).as_slice(), [Command::DismissUpdate]));
    let _ = runtime(&mut h, |v| v.update.dismissed = true);
    assert_eq!(h.app.update_title(), None);
    // Settings still shows it.
    assert_eq!(
        h.app.update_status().as_deref(),
        Some("Update available: v9.0.0")
    );
    let _ = h.app.update(tray(TrayMessage::ShowUpdate));
    assert!(h.app.update_title().is_some());
    let _ = h.app.view(window);
}

#[test]
fn update_asks_first_only_while_apps_run() {
    let mut h = harness();
    let window = open_normal(&mut h);
    newer(&mut h, true);
    let _ = h.app.update(Message::Update);
    assert!(matches!(sent(&mut h).as_slice(), [Command::InstallUpdate]));
    assert!(!h.app.confirming_update());

    running(&mut h, &["a"]);
    let _ = h.app.update(Message::Update);
    assert!(h.app.confirming_update());
    assert!(sent(&mut h).is_empty(), "nothing before the answer");
    let _ = h.app.view(window);
    let _ = h.app.update(Message::CancelUpdate);
    assert!(!h.app.confirming_update());
    let _ = h.app.update(Message::Update);
    let _ = h.app.update(Message::ConfirmUpdate);
    assert!(matches!(sent(&mut h).as_slice(), [Command::InstallUpdate]));

    // A launch still being prepared counts as an app.
    let _ = runtime(&mut h, |v| {
        v.active.clear();
        v.launching = true;
    });
    let _ = h.app.update(Message::Update);
    assert!(h.app.confirming_update());
}

#[test]
fn an_update_under_way_shows_its_step_and_blocks_opening() {
    let mut h = harness();
    let window = open_normal(&mut h);
    ready_catalog(&mut h);
    newer(&mut h, true);
    assert!(!h.app.launchable_packages().is_empty());
    for (step, line) in [
        (UpdateStep::Downloading, "Downloading v9.0.0\u{2026}"),
        (UpdateStep::Verifying, "Verifying update\u{2026}"),
        (UpdateStep::Installing, "Installing update\u{2026}"),
    ] {
        // Also after a dismissal: something is happening.
        let _ = runtime(&mut h, |v| {
            v.update.step = step;
            v.update.dismissed = true;
        });
        assert_eq!(h.app.update_title().as_deref(), Some(line));
        assert_eq!(h.app.update_status().as_deref(), Some(line));
        assert!(h.app.launchable_packages().is_empty());
        let _ = h.app.view(window);
    }
}

#[test]
fn settings_shows_the_updates_group_states_and_saves_the_switch() {
    let mut h = harness();
    let window = open_normal(&mut h);
    let _ = h.app.update(Message::ShowSettings);
    assert_eq!(h.app.update_status(), None);
    let _ = h.app.view(window);
    let _ = runtime(&mut h, |v| v.update.checking = true);
    assert_eq!(h.app.update_status().as_deref(), Some("Checking\u{2026}"));
    let _ = runtime(&mut h, |v| {
        v.update.checking = false;
        v.update.checked = true;
    });
    assert_eq!(h.app.update_status().as_deref(), Some("Up to date"));
    let _ = runtime(&mut h, |v| {
        v.update.check_error = Some("Could not reach GitHub.".into());
    });
    assert_eq!(
        h.app.update_status().as_deref(),
        Some("Could not reach GitHub.")
    );
    let _ = runtime(&mut h, |v| v.report(About::Update, "It broke."));
    assert_eq!(h.app.update_status().as_deref(), Some("It broke."));
    let _ = h.app.view(window);
    newer(&mut h, false);
    let _ = h.app.view(window);
    let _ = h.app.update(Message::OpenRelease);
    let _ = h.app.update(Message::CheckForUpdates);
    assert!(matches!(
        sent(&mut h).as_slice(),
        [Command::OpenReleasePage, Command::CheckForUpdates]
    ));

    let _ = h.app.update(Message::CheckUpdates(false));
    let _ = h.app.update(Message::SaveSettings);
    match sent(&mut h).as_slice() {
        [Command::Save(draft)] => assert!(!draft.check_for_updates),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unconfirmed_shutdown_for_an_update_still_leaves() {
    let mut h = harness();
    let window = open_normal(&mut h);
    assert!(has_work(runtime(&mut h, |v| {
        v.pending_update = Some(PendingUpdate {
            version: "9.0.0".into(),
            staged_dir: "/staged".into(),
            installed_bin: "/bin/phone-tray".into(),
            no_autostart: false,
        });
        v.shutdown_error = Some("a stream is left".into());
    })));
    // And Quit works once the coordinator is gone.
    drop(h.commands);
    let _ = h.app.view(window);
    assert!(has_work(h.app.update(Message::Quit)));
}

#[test]
fn a_question_that_no_longer_matters_is_forgotten() {
    let mut h = harness();
    let _ = open_normal(&mut h);
    newer(&mut h, true);
    running(&mut h, &["a"]);
    let _ = h.app.update(Message::Update);
    assert!(h.app.confirming_update());
    // The app is closed in its own window; a later one must not ask again.
    let _ = runtime(&mut h, |v| v.active.clear());
    running(&mut h, &["a"]);
    assert!(!h.app.confirming_update());
}
