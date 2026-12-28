use phone_tray::{
    coordinator::{self, About, Bridge, Command, PairingStatus, Programs, ScreenChange, View},
    model::*,
    picker::settings_form::draft_from_settings,
};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
#[path = "support/scratch.rs"]
mod scratch_guard;
use scratch_guard::Scratch;
#[path = "coordinator/updates.rs"]
mod updates;

struct Fixture {
    _scratch: Scratch,
    root: PathBuf,
    paths: AppPaths,
    programs: Programs,
}
impl Fixture {
    fn new() -> Self {
        // Some tests run files they made here, and `/tmp` may be `noexec`.
        let scratch = Scratch::new_in(
            std::path::Path::new(env!("CARGO_TARGET_TMPDIR")),
            "coordinator",
        );
        let root = scratch.path().to_path_buf();
        let exe = root.join("fake");
        // Use an immutable executable: concurrent fork/exec must never inherit a
        // writable descriptor for another fixture's copied executable (ETXTBSY).
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fake-phone-tool"), &exe).unwrap();
        fs::write(
            root.join("devices"),
            "List of devices attached\nphone1 device model:Pixel\n",
        )
        .unwrap();
        fs::write(root.join("user"), "0\n").unwrap();
        fs::write(root.join("catalog"), "@@APP {\"package\":\"com.example.app\",\"label\":\"Example\",\"version_code\":1,\"last_update_time\":2,\"icon_png_b64\":\"\"}\n@@DONE {\"count\":1}\n").unwrap();
        let helper = root.join("helper.jar");
        fs::write(&helper, "fake helper").unwrap();
        Self {
            _scratch: scratch,
            paths: AppPaths {
                config_file: root.join("config/config.toml"),
                history_file: root.join("state/history.json"),
                cache_dir: root.join("cache"),
            },
            programs: Programs {
                adb: exe.clone(),
                scrcpy: exe,
                helper,
                update: None,
            },
            root,
        }
    }
    fn start(&self) -> Bridge {
        coordinator::spawn(self.paths.clone(), self.programs.clone())
    }
    fn set(&self, file: &str, data: &str) {
        fs::write(self.root.join(file), data).unwrap();
    }
    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.root.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }
}
async fn until(bridge: &mut Bridge, predicate: impl Fn(&View) -> bool) -> Arc<View> {
    until_within(bridge, Duration::from_secs(12), predicate).await
}
async fn until_within(
    bridge: &mut Bridge,
    limit: Duration,
    predicate: impl Fn(&View) -> bool,
) -> Arc<View> {
    tokio::time::timeout(limit, async {
        loop {
            let view = bridge.views.borrow_and_update().clone();
            if predicate(&view) {
                return view;
            }
            bridge.views.changed().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|e| {
        panic!(
            "runtime state deadline: {e}; last view: {:?}",
            bridge.views.borrow()
        )
    })
}
async fn send(bridge: &Bridge, cmd: Command) {
    bridge.commands.send(cmd).await.unwrap();
}
/// Open from the catalog currently shown, exactly as the UI does.
async fn open(bridge: &Bridge, package: &str) {
    let tag = bridge
        .views
        .borrow()
        .catalog
        .as_ref()
        .map(|catalog| catalog.tag.clone())
        .expect("open needs a displayed catalog");
    send(
        bridge,
        Command::OpenTagged {
            tag,
            package: package.into(),
        },
    )
    .await;
}
async fn quit(bridge: &mut Bridge) {
    send(bridge, Command::Quit).await;
    until(bridge, |v| v.stopped).await;
}
#[tokio::test]
async fn scripted_success_settings_history_owned_stream_and_cleanup() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.width = "720".into();
    send(&b, Command::Save(Box::new(draft))).await;
    until(&mut b, |v| v.saved_revision == 1).await;
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| !v.active.is_empty()).await;
    assert_eq!(v.history.entries.len(), 1);
    assert!(f.paths.history_file.is_file());
    wait_file(&f, "stream.started").await;
    let mut next = draft_from_settings(&v.settings);
    next.width = "800".into();
    send(&b, Command::Save(Box::new(next))).await;
    until(&mut b, |v| v.saved_revision == 2).await;
    open(&b, "com.example.app").await; // blocked while active
    send(
        &b,
        Command::Stop {
            phone_key: "phone1".into(),
            package: "com.example.app".into(),
        },
    )
    .await;
    until(&mut b, |v| v.active.is_empty()).await;
    fs::remove_file(f.root.join("stream.started")).unwrap();
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| !v.active.is_empty()).await;
    wait_file(&f, "stream.started").await;
    assert_eq!(v.history.entries.len(), 1); // deduped launch history
    quit(&mut b).await;
    let calls = f.calls();
    let launch = calls
        .iter()
        .find(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .unwrap();
    assert!(launch.contains(&"--new-display=720x1920/420".into()));
    assert!(calls
        .iter()
        .any(|a| a.contains(&"--new-display=800x1920/420".into())));
    assert_eq!(
        calls
            .iter()
            .filter(|a| a.contains(&"--serial".into()))
            .count(),
        2
    );
    for args in calls
        .iter()
        .filter(|a| a.contains(&"shell".into()) || a.contains(&"push".into()))
    {
        assert_eq!(&args[..2], &["-s", "phone1"]);
    }
    // Stale helper folders are swept (best effort) before each new mkdir.
    let sweep = calls
        .iter()
        .position(|a| a.contains(&"find".into()))
        .expect("stale sweep ran");
    let mkdir = calls
        .iter()
        .position(|a| a.contains(&"mkdir".into()))
        .unwrap();
    assert!(sweep < mkdir, "sweep must run before mkdir");
    assert_eq!(calls[sweep][..4], ["-s", "phone1", "shell", "find"]);
    let cleanup = calls
        .iter()
        .find(|a| a.contains(&"rm".into()) && !a.contains(&"find".into()))
        .unwrap();
    assert!(cleanup
        .last()
        .unwrap()
        .starts_with("/data/local/tmp/phone-tray-"));
    let helper = calls
        .iter()
        .find(|a| a.contains(&"CatalogHelper".into()))
        .unwrap();
    assert_eq!(helper.last().unwrap(), "0");
}
#[tokio::test]
async fn current_user_revalidated_before_spawn_and_reloads() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    f.set("user", "10\n");
    open(&b, "com.example.app").await;
    until(&mut b, |v| {
        v.catalog_current && v.catalog.as_ref().unwrap().tag.user == UserId(10)
    })
    .await;
    assert!(!f.calls().iter().any(|a| a.contains(&"--serial".into())));
    assert!(b.views.borrow().history.entries.is_empty());
    quit(&mut b).await;
}
#[tokio::test]
async fn explicit_multi_device_stale_selection_and_quit_cancels_catalog() {
    let f = Fixture::new();
    f.set(
        "devices",
        "phone1 device model:Same\nphone2 device model:Same\n",
    );
    let mut b = f.start();
    until(&mut b, |v| v.devices.len() == 2).await;
    assert!(b.views.borrow().selected.is_none());
    f.set("catalog.delay", "10000");
    send(&b, Command::Select("phone1".into())).await;
    until(&mut b, |v| v.loading).await;
    wait_file(&f, "catalog.started").await;
    send(&b, Command::Select("phone2".into())).await;
    until(&mut b, |v| v.selected.as_deref() == Some("phone2")).await;
    assert!(!b.views.borrow().catalog_current);
    quit(&mut b).await;
    assert!(f
        .calls()
        .iter()
        // Direct cleanups (the stale sweep's rm runs inside `find -exec`).
        .filter(|a| a.contains(&"rm".into()) && !a.contains(&"find".into()))
        .all(|a| a.last().unwrap().starts_with("/data/local/tmp/phone-tray-")));
}
#[tokio::test]
async fn protocol_failures_push_failure_and_missing_artifact_never_enable_launch() {
    for (file, data) in [
        ("catalog", "@@DONE nonsense\n"),
        (
            "catalog",
            "@@INCOMPLETE {\"count\":0,\"reason\":\"user_changed\"}\n",
        ),
        ("catalog", "@@ERROR {}\n"),
        ("catalog", "@@DONE {\"count\":0}\n@@ERROR {}\n"),
        ("catalog.fail", "yes"),
        ("catalog", "noise\n"),
        ("push.fail", "yes"),
    ] {
        let f = Fixture::new();
        f.set(file, data);
        let mut b = f.start();
        until(&mut b, |v| {
            problem(v).contains("Could not load the app list")
        })
        .await;
        assert!(!b.views.borrow().catalog_current);
        quit(&mut b).await;
        assert!(f.calls().iter().any(|a| a.contains(&"rm".into())));
    }
    let f = Fixture::new();
    fs::remove_file(&f.programs.helper).unwrap();
    let mut b = f.start();
    until(&mut b, |v| {
        problem(v).contains("A Phone Tray file is missing")
    })
    .await;
    quit(&mut b).await;
}
#[tokio::test]
async fn disconnect_and_spawn_failure_do_not_record_launch_or_choose_other_phone() {
    let mut f = Fixture::new();
    let scrcpy = f.root.join("scrcpy-fake");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fake-phone-tool"), &scrcpy).unwrap();
    f.programs.scrcpy = scrcpy.clone();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    fs::remove_file(scrcpy).unwrap();
    open(&b, "com.example.app").await;
    until(&mut b, |v| problem(v).contains("Could not start scrcpy")).await;
    assert!(b.views.borrow().history.entries.is_empty());
    f.set("devices", "phone2 device model:Other\n");
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.catalog_current).await;
    until(&mut b, |v| v.devices.iter().any(|d| d.serial == "phone2")).await;
    assert_eq!(b.views.borrow().selected.as_deref(), Some("phone1"));
    quit(&mut b).await;
}
#[tokio::test]
async fn failed_device_probe_keeps_streams_but_real_loss_stops_them() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| v.active.contains_key("phone1")).await;
    wait_file(&f, "stream.started").await;

    // `adb devices` now fails (as on a timeout or an adb server restart). A
    // failed probe clears the device list but must not stop the stream.
    f.set("devices.fail", "yes");
    send(&b, Command::Refresh).await;
    let v = until(&mut b, |v| v.devices.is_empty()).await;
    assert!(
        v.active.contains_key("phone1"),
        "a failed probe stopped a healthy stream"
    );
    // Let further failing polls run; the stream must survive all of them.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(b.views.borrow().active.contains_key("phone1"));

    // A successful listing without the phone is a real loss and still stops it.
    fs::remove_file(f.root.join("devices.fail")).unwrap();
    f.set(
        "devices",
        "List of devices attached\nphone2 device model:Other\n",
    );
    until(&mut b, |v| !v.active.contains_key("phone1")).await;
    quit(&mut b).await;
}
#[tokio::test]
async fn several_apps_per_phone_up_to_the_configured_limit() {
    let f = Fixture::new();
    let app = |package: &str| {
        format!(
            "@@APP {{\"package\":\"{package}\",\"label\":\"{package}\",\"version_code\":1,\"last_update_time\":2,\"icon_png_b64\":\"\"}}\n"
        )
    };
    f.set(
        "catalog",
        &format!(
            "{}{}{}@@DONE {{\"count\":3}}\n",
            app("com.example.a"),
            app("com.example.b"),
            app("com.example.c")
        ),
    );
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.max_apps_per_phone = "2".into();
    send(&b, Command::Save(Box::new(draft))).await;
    until(&mut b, |v| v.settings.max_apps_per_phone == 2).await;

    open(&b, "com.example.a").await;
    until(&mut b, |v| {
        v.active
            .get("phone1")
            .is_some_and(|a| a.contains("com.example.a"))
    })
    .await;
    until(&mut b, |v| !v.launching).await;
    open(&b, "com.example.b").await;
    let v = until(&mut b, |v| {
        v.active.get("phone1").is_some_and(|a| a.len() == 2)
    })
    .await;
    assert!(v.active["phone1"].contains("com.example.b"));
    until(&mut b, |v| !v.launching).await;

    // A third app on the same phone is refused at the configured limit.
    open(&b, "com.example.c").await;
    until(&mut b, |v| problem(v).contains("already has 2 apps open")).await;
    assert_eq!(b.views.borrow().active["phone1"].len(), 2);

    // Stopping one app leaves the other running.
    send(
        &b,
        Command::Stop {
            phone_key: "phone1".into(),
            package: "com.example.a".into(),
        },
    )
    .await;
    let v = until(&mut b, |v| {
        v.active.get("phone1").is_some_and(|a| a.len() == 1)
    })
    .await;
    assert!(v.active["phone1"].contains("com.example.b"));
    quit(&mut b).await;

    // Exactly two scrcpy launches, one per app.
    let launches: Vec<_> = f
        .calls()
        .into_iter()
        .filter(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .collect();
    assert_eq!(launches.len(), 2);
    assert!(launches[0].contains(&"--start-app=com.example.a".into()));
    assert!(launches[1].contains(&"--start-app=com.example.b".into()));
}
#[tokio::test]
async fn layout_profile_is_persisted_and_limits_which_apps_open() {
    let f = Fixture::new();
    f.set(
        "catalog",
        "@@APP {\"package\":\"com.example.tall\",\"label\":\"Tall\",\"version_code\":1,\"last_update_time\":2,\"icon_png_b64\":\"\",\"orientation\":\"portrait\",\"target_sdk\":34}\n\
         @@APP {\"package\":\"com.example.free\",\"label\":\"Free\",\"version_code\":1,\"last_update_time\":2,\"icon_png_b64\":\"\"}\n\
         @@DONE {\"count\":2}\n",
    );
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    send(&b, Command::SetProfile(ProfileKind::Desktop)).await;
    until(&mut b, |v| v.settings.profile == ProfileKind::Desktop).await;

    // A portrait-only app is refused in the Desktop layout, before any launch.
    open(&b, "com.example.tall").await;
    until(&mut b, |v| {
        problem(v).contains("can't open in the Desktop layout")
    })
    .await;

    // An unlocked app opens with the Desktop size.
    open(&b, "com.example.free").await;
    until(&mut b, |v| {
        v.active
            .get("phone1")
            .is_some_and(|a| a.contains("com.example.free"))
    })
    .await;
    quit(&mut b).await;
    let launches: Vec<_> = f
        .calls()
        .into_iter()
        .filter(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .collect();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].contains(&"--new-display=1920x1080/160".into()));
    assert!(launches[0].contains(&"--start-app=com.example.free".into()));

    // The selected layout survives a restart.
    let text = fs::read_to_string(&f.paths.config_file).expect("config written");
    assert!(text.contains("profile = \"desktop\""));
    let mut b = f.start();
    until(&mut b, |v| v.settings.profile == ProfileKind::Desktop).await;
    quit(&mut b).await;
}
fn pairing_status(v: &View) -> Option<PairingStatus> {
    v.pairing.as_ref().map(|p| p.status.clone())
}
#[tokio::test]
async fn qr_pairing_waits_for_the_scan_then_pairs_and_connects() {
    let f = Fixture::new();
    let mut b = f.start();
    send(&b, Command::StartQrPairing).await;
    let v = until(&mut b, |v| {
        pairing_status(v) == Some(PairingStatus::WaitingForScan)
    })
    .await;
    let payload = v
        .pairing
        .as_ref()
        .unwrap()
        .qr_payload
        .clone()
        .expect("QR shown");
    let service = payload
        .strip_prefix("WIFI:T:ADB;S:")
        .and_then(|rest| rest.split(";P:").next())
        .unwrap()
        .to_owned();
    let password = payload
        .split(";P:")
        .nth(1)
        .unwrap()
        .trim_end_matches(";;")
        .to_owned();
    // Nothing is paired before the phone scans the code.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!f
        .calls()
        .iter()
        .any(|a| a.first().map(String::as_str) == Some("pair")));

    // The phone scans the code and announces itself; adb pairs and connects.
    f.set(
        "mdns",
        &format!(
            "List of discovered mdns services\n{service}\t_adb-tls-pairing._tcp\t192.168.1.42:41234\n\
             adb-X\t_adb-tls-connect._tcp\t192.168.1.42:37389\n"
        ),
    );
    f.set(
        "pair",
        "Successfully paired to 192.168.1.42:41234 [guid=adb-X]\n",
    );
    // adb connects the paired phone by itself (mDNS auto-connect).
    f.set(
        "devices",
        "List of devices attached\nphone1 device model:Pixel\nadb-X._adb-tls-connect._tcp device model:Pixel\n",
    );
    until(&mut b, |v| {
        pairing_status(v) == Some(PairingStatus::Connected("192.168.1.42:37389".into()))
    })
    .await;
    let calls = f.calls();
    assert!(calls.contains(&vec!["pair".into(), "192.168.1.42:41234".into(), password]));
    // No second connection to the same phone.
    assert!(!calls
        .iter()
        .any(|a| a.first().map(String::as_str) == Some("connect")));
    quit(&mut b).await;
}
#[tokio::test]
async fn code_pairing_checks_input_and_reports_failures() {
    let f = Fixture::new();
    let mut b = f.start();
    let pair = |address: &str, code: &str| Command::PairWithCode {
        address: address.into(),
        code: code.into(),
    };
    send(&b, pair("not an address", "123456")).await;
    until(
        &mut b,
        |v| matches!(pairing_status(v), Some(PairingStatus::Failed(r)) if r.contains("IP address")),
    )
    .await;
    send(&b, pair("192.168.1.42:41234", "12ab56")).await;
    until(
        &mut b,
        |v| matches!(pairing_status(v), Some(PairingStatus::Failed(r)) if r.contains("6 digits")),
    )
    .await;
    assert!(!f
        .calls()
        .iter()
        .any(|a| a.first().map(String::as_str) == Some("pair")));

    // A wrong code: adb reports failure and nothing is connected.
    f.set(
        "pair",
        "Failed: Wrong password or connection was dropped.\n",
    );
    send(&b, pair("192.168.1.42:41234", "123456")).await;
    until(&mut b, |v| matches!(pairing_status(v), Some(PairingStatus::Failed(r)) if r.contains("Pairing failed"))).await;
    assert!(!f
        .calls()
        .iter()
        .any(|a| a.first().map(String::as_str) == Some("connect")));

    // The right code connects through the announced connect port.
    f.set("pair", "Successfully paired to 192.168.1.42:41234\n");
    f.set("mdns", "adb-X\t_adb-tls-connect._tcp\t192.168.1.42:37389\n");
    f.set("connect", "connected to 192.168.1.42:37389\n");
    send(&b, pair("192.168.1.42:41234", "123456")).await;
    until(&mut b, |v| {
        matches!(pairing_status(v), Some(PairingStatus::Connected(_)))
    })
    .await;
    quit(&mut b).await;
}
#[tokio::test]
async fn cancelled_pairing_never_pairs() {
    let f = Fixture::new();
    let mut b = f.start();
    send(&b, Command::StartQrPairing).await;
    let v = until(&mut b, |v| v.pairing.is_some()).await;
    let payload = v.pairing.as_ref().unwrap().qr_payload.clone().unwrap();
    let service = payload
        .strip_prefix("WIFI:T:ADB;S:")
        .unwrap()
        .split(";P:")
        .next()
        .unwrap()
        .to_owned();
    send(&b, Command::CancelPairing).await;
    until(&mut b, |v| v.pairing.is_none()).await;
    // Even if the phone scans the old code afterwards, nothing pairs.
    f.set(
        "mdns",
        &format!("{service}\t_adb-tls-pairing._tcp\t192.168.1.42:41234\n"),
    );
    f.set("pair", "Successfully paired to 192.168.1.42:41234\n");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!f
        .calls()
        .iter()
        .any(|a| a.first().map(String::as_str) == Some("pair")));
    assert!(b.views.borrow().pairing.is_none());
    quit(&mut b).await;
}
#[tokio::test]
async fn one_phone_over_usb_and_wifi_is_one_row_and_selection_follows_it() {
    let f = Fixture::new();
    f.set(
        "devices",
        "List of devices attached\nHW1 device model:Pixel\n192.168.1.42:37389 device model:Pixel\nadb-X._adb-tls-connect._tcp device model:Pixel\n",
    );
    f.set("hwid.192.168.1.42:37389", "HW1");
    f.set("hwid.adb-X._adb-tls-connect._tcp", "HW1");
    let mut b = f.start();
    let v = until(&mut b, |v| {
        v.devices.len() == 1 && v.devices[0].connections.len() == 3
    })
    .await;
    assert_eq!(v.devices[0].serial, "HW1", "USB preferred");
    until(&mut b, |v| {
        v.selected.as_deref() == Some("HW1") && v.catalog_current
    })
    .await;

    // Launches are recorded under the phone, not the connection.
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| !v.history.entries.is_empty()).await;
    assert_eq!(v.history.entries[0].serial, "HW1");

    // USB unplugged: the same phone stays selected, now over Wi-Fi.
    f.set(
        "devices",
        "List of devices attached\n192.168.1.42:37389 device model:Pixel\nadb-X._adb-tls-connect._tcp device model:Pixel\n",
    );
    let v = until(&mut b, |v| {
        v.devices.len() == 1 && v.selected.as_deref().is_some_and(|s| s != "HW1")
    })
    .await;
    assert!(v.devices[0].connections.iter().all(|c| c != "HW1"));
    assert_eq!(v.selected.as_deref(), Some(v.devices[0].serial.as_str()));
    quit(&mut b).await;
}
#[tokio::test]
async fn remove_wifi_disconnects_only_wifi_connections() {
    let f = Fixture::new();
    f.set(
        "devices",
        "List of devices attached\nHW1 device model:Pixel\n192.168.1.42:37389 device model:Pixel\n",
    );
    f.set("hwid.192.168.1.42:37389", "HW1");
    let mut b = f.start();
    until(&mut b, |v| {
        v.devices.len() == 1 && v.selected.as_deref() == Some("HW1")
    })
    .await;
    send(&b, Command::RemoveWifi).await;
    until(&mut b, |v| v.status.starts_with("Removed Wi-Fi connection")).await;
    let disconnects: Vec<_> = f
        .calls()
        .into_iter()
        .filter(|a| a.first().map(String::as_str) == Some("disconnect"))
        .collect();
    assert_eq!(
        disconnects,
        vec![vec![
            "disconnect".to_string(),
            "192.168.1.42:37389".to_string()
        ]]
    );
    quit(&mut b).await;
}
#[test]
fn scrcpy_help_flags_reads_every_option_name() {
    let help = "Usage: scrcpy [options]\n\n    --always-on-top\n        Make scrcpy window always on top (above other windows).\n    -b, --video-bit-rate=value\n    --new-display[=[<width>x<height>][/<dpi>]]\n    -x, --flex-display\n        Continuously resize the virtual display to match the window.\n    --mouse-bind=xxxx[:xxxx]\n    Default is 'bhsn:++++' for SDK mouse, see --keyboard and --mouse.\n";
    let flags = phone_tray::coordinator::scrcpy_help_flags(help);
    for flag in [
        "--always-on-top",
        "--video-bit-rate",
        "--new-display",
        "--flex-display",
        "--mouse-bind",
        "--keyboard",
        "--mouse",
    ] {
        assert!(flags.contains(flag), "{flag}");
    }
    assert!(!flags
        .iter()
        .any(|f| f == "--" || f.contains('[') || f.contains('.')));
}
#[tokio::test]
async fn launch_needing_an_option_scrcpy_lacks_is_refused_by_name() {
    let f = Fixture::new();
    // An older scrcpy: core and phone options, no --flex-display.
    f.set("help", "--serial=serial --new-display[=WxH[/DPI]] --start-app=name --max-fps=fps --video-bit-rate=rate --video-codec=codec --no-power-on --no-clipboard-autosync --display-ime-policy=policy --window-title=text --no-audio --keep-active --turn-screen-off");
    f.set(
        "catalog",
        "@@APP {\"package\":\"com.example.free\",\"label\":\"Free\",\"version_code\":1,\"last_update_time\":2,\"icon_png_b64\":\"\"}\n@@DONE {\"count\":1}\n",
    );
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    // Desktop resizes with its window by default, which needs --flex-display.
    send(&b, Command::SetProfile(ProfileKind::Desktop)).await;
    until(&mut b, |v| v.settings.profile == ProfileKind::Desktop).await;
    open(&b, "com.example.free").await;
    until(&mut b, |v| {
        problem(v).contains("does not support --flex-display")
    })
    .await;
    // Phone does not need it, so it still opens.
    send(&b, Command::SetProfile(ProfileKind::Phone)).await;
    until(&mut b, |v| v.settings.profile == ProfileKind::Phone).await;
    open(&b, "com.example.free").await;
    until(&mut b, |v| {
        v.active
            .get("phone1")
            .is_some_and(|a| a.contains("com.example.free"))
    })
    .await;
    quit(&mut b).await;
    let launches = f
        .calls()
        .into_iter()
        .filter(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .count();
    assert_eq!(launches, 1, "the refused launch never ran scrcpy");
}
#[tokio::test]
async fn invalid_save_keeps_settings_and_writes_nothing() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.width = "720".into();
    draft.max_fps = "bogus".into();
    send(&b, Command::Save(Box::new(draft))).await;
    let v = until(&mut b, |v| v.settings_error.is_some()).await;
    assert!(v.problems.is_empty(), "shown inside Settings only");
    assert_eq!(
        v.settings_error.as_deref(),
        Some("Frame rate limit must be a whole number")
    );
    assert_eq!(v.settings, DEFAULT_SETTINGS, "nothing applied");
    assert_eq!(v.saved_revision, 0);
    assert!(!f.paths.config_file.exists(), "nothing persisted");
    quit(&mut b).await;
}
fn app_record(package: &str) -> String {
    format!(
        "@@APP {{\"package\":\"{package}\",\"label\":\"{package}\",\"version_code\":1,\"last_update_time\":2,\"icon_png_b64\":\"\"}}\n"
    )
}
fn calls_with(f: &Fixture, word: &str) -> Vec<Vec<String>> {
    f.calls()
        .into_iter()
        .filter(|a| a.iter().any(|s| s == word))
        .collect()
}
#[tokio::test]
async fn phone_tray_owns_the_phone_screen_on_android_15_and_later() {
    let f = Fixture::new();
    set_group0(&f, true);
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\n",
    );
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    f.set(
        "catalog",
        &format!(
            "{}{}@@DONE {{\"count\":2}}\n",
            app_record("com.example.a"),
            app_record("com.example.b")
        ),
    );
    f.set("appgroup.none", "yes");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;

    // First app: an asleep phone is asked, then woken, before scrcpy starts.
    open(&b, "com.example.a").await;
    until(&mut b, |v| v.screen_off.contains("192.168.1.5:5555")).await;
    let calls = f.calls();
    let asked = position(&calls, ASK, 0);
    let stream = calls
        .iter()
        .position(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .expect("streamed");
    assert!(asked < stream, "asked before the stream starts");
    assert!(
        position(&calls, "KEYCODE_WAKEUP", 0) < stream,
        "woken first"
    );
    let launch = &calls[stream];
    assert!(launch.contains(&"--keep-active".to_string()));
    assert!(
        !launch.contains(&"--turn-screen-off".to_string()),
        "Phone Tray owns the screen"
    );
    assert_eq!(
        calls_with(&f, "power-off").last().unwrap(),
        &[
            "-s",
            "192.168.1.5:5555",
            "shell",
            "cmd",
            "display",
            "power-off",
            "0"
        ]
    );
    assert_eq!(calls_with(&f, "help").len(), 1, "probed once");

    // Second app, then closing the first: the screen stays off.
    open(&b, "com.example.b").await;
    until(&mut b, |v| {
        v.active
            .get("192.168.1.5:5555")
            .is_some_and(|a| a.len() == 2)
    })
    .await;
    send(
        &b,
        Command::Stop {
            phone_key: "192.168.1.5:5555".into(),
            package: "com.example.a".into(),
        },
    )
    .await;
    until(&mut b, |v| {
        v.active
            .get("192.168.1.5:5555")
            .is_some_and(|a| a.len() == 1)
    })
    .await;
    assert!(
        calls_with(&f, "power-reset").is_empty(),
        "other app still open"
    );

    // Last app closed: the screen goes back to Android.
    send(
        &b,
        Command::Stop {
            phone_key: "192.168.1.5:5555".into(),
            package: "com.example.b".into(),
        },
    )
    .await;
    until(&mut b, |v| {
        v.active.is_empty() && !v.screen_off.contains("192.168.1.5:5555")
    })
    .await;
    wait_calls(&f, "power-reset", 1).await;
    assert_eq!(
        calls_with(&f, "KEYCODE_SLEEP").len(),
        1,
        "we woke it: back to sleep"
    );

    // By hand with no app left: nothing to darken, nothing to give back.
    send(
        &b,
        Command::SetPhoneScreen {
            phone_key: "192.168.1.5:5555".into(),
            off: true,
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(4500)).await;
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "power-off").len(), 1);
    assert_eq!(calls_with(&f, "power-reset").len(), 1);
}
#[tokio::test]
async fn older_android_uses_scrcpy_for_the_first_app_only() {
    let f = Fixture::new();
    set_group0(&f, true);
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\n",
    );
    // No power-off in `cmd display help`.
    f.set(
        "catalog",
        &format!(
            "{}{}@@DONE {{\"count\":2}}\n",
            app_record("com.example.a"),
            app_record("com.example.b")
        ),
    );
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.a").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    open(&b, "com.example.b").await;
    until(&mut b, |v| {
        v.active
            .get("192.168.1.5:5555")
            .is_some_and(|a| a.len() == 2)
    })
    .await;
    quit(&mut b).await;
    let launches: Vec<_> = f
        .calls()
        .into_iter()
        .filter(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .collect();
    assert_eq!(launches.len(), 2);
    assert!(launches[0].contains(&"--turn-screen-off".to_string()));
    assert!(!launches[1].contains(&"--turn-screen-off".to_string()));
    assert!(calls_with(&f, "power-off").is_empty());
    assert!(calls_with(&f, "power-reset").is_empty());
}
#[tokio::test]
async fn a_phone_that_was_asleep_goes_back_to_sleep() {
    let f = Fixture::new();
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\n",
    );
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    set_group0(&f, true);
    f.set(
        "catalog",
        &format!(
            "{}{}@@DONE {{\"count\":2}}\n",
            app_record("com.example.a"),
            app_record("com.example.b")
        ),
    );
    f.set("appgroup.none", "yes");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.a").await;
    until(&mut b, |v| v.screen_off.contains("192.168.1.5:5555")).await;
    // The phone is awake now (woken); that must not count.
    open(&b, "com.example.b").await;
    until(&mut b, |v| {
        v.active
            .get("192.168.1.5:5555")
            .is_some_and(|a| a.len() == 2)
    })
    .await;
    send(
        &b,
        Command::Stop {
            phone_key: "192.168.1.5:5555".into(),
            package: "com.example.a".into(),
        },
    )
    .await;
    send(
        &b,
        Command::Stop {
            phone_key: "192.168.1.5:5555".into(),
            package: "com.example.b".into(),
        },
    )
    .await;
    until(&mut b, |v| {
        v.active.is_empty() && !v.screen_off.contains("192.168.1.5:5555")
    })
    .await;
    wait_calls(&f, "power-reset", 1).await;
    let calls = f.calls();
    let sleep = calls
        .iter()
        .position(|a| a.iter().any(|s| s == "KEYCODE_SLEEP"))
        .expect("slept");
    let reset = calls
        .iter()
        .position(|a| a.iter().any(|s| s == "power-reset"))
        .unwrap();
    assert!(sleep < reset, "sleep first, so the screen stays dark");

    // Quit with an app open on a phone that was asleep: same restore.
    set_group0(&f, true);
    open(&b, "com.example.a").await;
    until(&mut b, |v| v.screen_off.contains("192.168.1.5:5555")).await;
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "KEYCODE_SLEEP").len(), 2);
    assert_eq!(calls_with(&f, "power-reset").len(), 2);
}
#[tokio::test]
async fn screen_off_waits_for_the_wake_and_is_cancelled_by_a_quick_close() {
    let f = Fixture::new();
    set_group0(&f, true);
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\n",
    );
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    f.set("appgroup.none", "yes");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    // Not right away: the phone may still be waking up.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(calls_with(&f, "power-off").is_empty(), "too early");
    // Closed before the screen was switched off: nothing is sent later.
    send(
        &b,
        Command::Stop {
            phone_key: "192.168.1.5:5555".into(),
            package: "com.example.app".into(),
        },
    )
    .await;
    until(&mut b, |v| v.active.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert!(
        calls_with(&f, "power-off").is_empty(),
        "cancelled by the close"
    );
    quit(&mut b).await;
}
#[tokio::test]
async fn screen_state_is_per_phone_and_commands_use_the_connection() {
    let f = Fixture::new();
    set_group0(&f, true);
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\n",
    );
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    f.set("hwid.192.168.1.5:5555", "HW1\n");
    f.set("appgroup.none", "yes");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| v.screen_off.contains("HW1")).await;
    assert!(v.screen_controllable.contains("HW1"), "keyed by the phone");
    assert_eq!(
        calls_with(&f, "power-off").last().unwrap(),
        &[
            "-s",
            "192.168.1.5:5555",
            "shell",
            "cmd",
            "display",
            "power-off",
            "0"
        ],
        "adb talks to the connection"
    );
    send(
        &b,
        Command::SetPhoneScreen {
            phone_key: "HW1".into(),
            off: false,
        },
    )
    .await;
    until(&mut b, |v| !v.screen_off.contains("HW1")).await;
    wait_calls(&f, "power-reset", 1).await;
    quit(&mut b).await;
}
#[tokio::test]
async fn usb_phone_never_gets_its_screen_switched_off() {
    let f = Fixture::new();
    // Android 15+ and asleep before: woken, kept running, never switched off
    // and never put to sleep.
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| !v.active.is_empty()).await;
    assert!(v.screen_controllable.is_empty(), "no button over USB");
    // Longer than both automatic switch-off delays.
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert!(calls_with(&f, "power-off").is_empty(), "never switched off");
    assert!(!calls_with(&f, "KEYCODE_WAKEUP").is_empty(), "still woken");
    // A manual request is ignored too.
    send(
        &b,
        Command::SetPhoneScreen {
            phone_key: "phone1".into(),
            off: true,
        },
    )
    .await;
    send(
        &b,
        Command::Stop {
            phone_key: "phone1".into(),
            package: "com.example.app".into(),
        },
    )
    .await;
    until(&mut b, |v| v.active.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    quit(&mut b).await;
    assert!(calls_with(&f, "KEYCODE_SLEEP").is_empty());
    assert!(calls_with(&f, "power-off").is_empty());
    let launch = f
        .calls()
        .into_iter()
        .find(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .unwrap();
    assert!(launch.contains(&"--keep-active".to_string()));
}
#[tokio::test]
async fn usb_phone_on_older_android_does_not_get_turn_screen_off() {
    let f = Fixture::new();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    quit(&mut b).await;
    let launch = f
        .calls()
        .into_iter()
        .find(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .unwrap();
    assert!(!launch.contains(&"--turn-screen-off".to_string()));
    assert!(launch.contains(&"--keep-active".to_string()));
}
#[tokio::test]
async fn moving_to_usb_gives_the_screen_back() {
    let f = Fixture::new();
    set_group0(&f, true);
    let wifi = "192.168.1.5:5555";
    f.set(
        "devices",
        &format!("List of devices attached\n{wifi} device model:Pixel\n"),
    );
    f.set("hwid.192.168.1.5:5555", "HW1\n");
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    f.set("appgroup.none", "yes");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| v.screen_off.contains("HW1")).await;
    assert!(v.screen_controllable.contains("HW1"));
    // The phone moves to USB: the Wi-Fi connection is gone.
    f.set(
        "devices",
        "List of devices attached\nHW1 device model:Pixel\n",
    );
    let v = until(&mut b, |v| {
        !v.screen_off.contains("HW1") && !v.screen_controllable.contains("HW1")
    })
    .await;
    assert!(v.screen_off.is_empty());
    wait_calls(&f, "power-reset", 1).await;
    assert_eq!(
        calls_with(&f, "power-reset").last().unwrap()[1],
        "HW1",
        "sent over the USB connection"
    );
    quit(&mut b).await;
}
async fn wait_calls(f: &Fixture, word: &str, count: usize) {
    for _ in 0..200 {
        if calls_with(f, word).len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "expected {count} `{word}` calls, got {:?}",
        calls_with(f, word)
    );
}
async fn wait_file(f: &Fixture, name: &str) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !f.root.join(name).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn selection_cancels_late_launch_user_probe_without_spawn() {
    let f = Fixture::new();
    f.set("devices", "phone1 device\nphone2 device\n");
    let mut b = f.start();
    until(&mut b, |v| v.devices.len() == 2).await;
    send(&b, Command::Select("phone1".into())).await;
    until(&mut b, |v| v.catalog_current).await;
    fs::remove_file(f.root.join("user.started")).unwrap();
    f.set("user.delay", "10000");
    open(&b, "com.example.app").await;
    wait_file(&f, "user.started").await;
    send(&b, Command::Select("phone2".into())).await;
    until(&mut b, |v| {
        v.selected.as_deref() == Some("phone2") && !v.launching
    })
    .await;
    quit(&mut b).await;
    assert!(!f.calls().iter().any(|a| a.contains(&"--serial".into())));
}

#[tokio::test]
async fn cleanup_failure_is_best_effort_and_does_not_replace_valid_catalog() {
    let f = Fixture::new();
    f.set("cleanup.fail", "yes");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    assert!(f.calls().iter().any(|a| a.contains(&"rm".into())));
    quit(&mut b).await;
}

#[tokio::test]
async fn real_png_cache_loaded_before_refresh_and_settings_survive_restart() {
    use base64::Engine;
    let f = Fixture::new();
    let png = image::DynamicImage::new_rgba8(96, 96);
    let mut encoded = std::io::Cursor::new(Vec::new());
    png.write_to(&mut encoded, image::ImageOutputFormat::Png)
        .unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(encoded.into_inner());
    f.set("catalog", &format!("@@APP {}\n@@DONE {{\"count\":1}}\n", serde_json::json!({"package":"com.example.app", "label":"Example", "version_code":1, "last_update_time":2, "icon_png_b64":b64})));
    let mut b = f.start();
    let v = until(&mut b, |v| v.catalog_current).await;
    assert!(v.catalog.as_ref().unwrap().apps[0].icon_png.is_some());
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.max_fps = "30".into();
    send(&b, Command::Save(Box::new(draft))).await;
    until(&mut b, |v| v.saved_revision == 1).await;
    quit(&mut b).await;
    f.set("catalog.delay", "10000");
    let mut b = f.start();
    let v = until(&mut b, |v| v.loading && v.catalog.is_some()).await;
    assert!(!v.catalog_current);
    assert_eq!(v.settings.max_fps, 30);
    assert!(v.catalog.as_ref().unwrap().apps[0].icon_png.is_some());
    quit(&mut b).await;
}

#[tokio::test]
async fn missing_capabilities_and_unauthorized_devices_do_not_query_or_launch() {
    let f = Fixture::new();
    f.set("help", "--serial=serial");
    let mut b = f.start();
    until(&mut b, |v| problem(v).contains("This scrcpy is too old")).await;
    assert!(!b.views.borrow().ready);
    quit(&mut b).await;
    assert!(!f.calls().iter().any(|a| a.contains(&"devices".into())));
    let f = Fixture::new();
    f.set(
        "devices",
        "phone1 unauthorized model:Pixel\nphone2 offline\n",
    );
    let mut b = f.start();
    until(&mut b, |v| v.devices.len() == 2).await;
    send(&b, Command::Select("phone1".into())).await;
    until(&mut b, |v| v.selected.as_deref() == Some("phone1")).await;
    // No catalog can exist for an unauthorized phone, so the UI offers no
    // Open. Send one anyway: it must be rejected without touching the phone.
    send(
        &b,
        Command::OpenTagged {
            tag: RequestTag {
                serial: "phone1".into(),
                user: UserId(0),
                generation: Generation(0),
            },
            package: "com.example.app".into(),
        },
    )
    .await;
    until(&mut b, |v| !v.problems.is_empty()).await;
    quit(&mut b).await;
    assert!(!f
        .calls()
        .iter()
        .any(|a| a.contains(&"get-current-user".into()) || a.contains(&"push".into())));
}

#[tokio::test]
async fn coordinator_successful_drain_keeps_unrelated_fake_process() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    let mut unrelated = tokio::process::Command::new(&f.programs.scrcpy)
        .arg("unrelated")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    quit(&mut b).await;
    let view = b.views.borrow();
    assert!(view.status.contains("0 streams remaining"));
    assert!(view.stopped);
    assert!(view.shutdown_error.is_none());
    assert!(view.active.is_empty());
    assert!(unrelated.try_wait().unwrap().is_none());
    unrelated.kill().await.unwrap();
    unrelated.wait().await.unwrap();
}

#[tokio::test]
async fn one_shot_timeout_output_bound_and_upload_cancellation_are_owned() {
    use phone_tray::catalog_transport::{run_one_shot, OneShotOutcome};
    let f = Fixture::new();
    f.set("devices.delay", "10000");
    let result = run_one_shot(
        f.programs.adb.as_os_str(),
        &["devices".into(), "-l".into()],
        Duration::from_millis(100),
    )
    .await;
    assert_eq!(result, OneShotOutcome::TimedOut);
    fs::remove_file(f.root.join("devices.delay")).unwrap();
    f.set("devices", &"x".repeat(MAX_RECORD_BYTES + 10));
    let result = run_one_shot(
        f.programs.adb.as_os_str(),
        &["devices".into()],
        Duration::from_secs(2),
    )
    .await;
    assert!(matches!(result, OneShotOutcome::SpawnFailed(_)));
    f.set("devices", "phone1 device\n");
    f.set("push.delay", "10000");
    let mut b = f.start();
    wait_file(&f, "push.started").await;
    quit(&mut b).await;
    assert!(f.calls().iter().any(|a| a.contains(&"rm".into())));
    assert!(!f.calls().iter().any(|a| a.contains(&"app_process".into())));
}

#[tokio::test]
async fn discovery_timeout_and_quit_are_bounded() {
    let f = Fixture::new();
    f.set("devices.delay", "15000");
    let mut b = f.start();
    until(&mut b, |v| v.ready).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let start = std::time::Instant::now();
    quit(&mut b).await;
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn idle_coordinator_publishes_nothing() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    b.views.borrow_and_update();
    // The old 200 ms loop republished a full View clone five times a second.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(
        !b.views.has_changed().unwrap(),
        "an idle coordinator republished an unchanged view"
    );
    quit(&mut b).await;
}

#[tokio::test]
async fn streams_are_keyed_by_the_physical_phone_not_the_connection() {
    let f = Fixture::new();
    f.set("hwid.phone1", "HW1\n");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| !v.active.is_empty()).await;
    assert!(v.active.contains_key("HW1"), "{:?}", v.active);
    assert!(!v.active.contains_key("phone1"));
    assert_eq!(v.history.entries[0].serial, "HW1");
    // Stop addresses the phone, not the connection.
    send(
        &b,
        Command::Stop {
            phone_key: "HW1".into(),
            package: "com.example.app".into(),
        },
    )
    .await;
    until(&mut b, |v| v.active.is_empty()).await;
    quit(&mut b).await;
}

const WIFI: &str = "192.168.1.5:5555";
const LISTED: &str = "List of devices attached\n192.168.1.5:5555 device model:Pixel\n";
/// One Android 15+ phone over Wi-Fi.
fn wifi_fixture() -> Fixture {
    let f = Fixture::new();
    f.set("devices", LISTED);
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    f
}
/// Android 15+, apps without a power group of their own: `power-off` it is.
fn fallback_fixture() -> Fixture {
    let f = wifi_fixture();
    f.set("appgroup.none", "yes");
    f
}
fn stop_app() -> Command {
    Command::Stop {
        phone_key: WIFI.into(),
        package: "com.example.app".into(),
    }
}
/// Make the next launch fail to spawn scrcpy.
fn removable_scrcpy(f: &mut Fixture) -> PathBuf {
    let scrcpy = f.root.join("scrcpy-fake");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fake-phone-tool"), &scrcpy).unwrap();
    f.programs.scrcpy = scrcpy.clone();
    scrcpy
}

#[tokio::test]
async fn close_after_the_switch_off_gives_the_screen_back() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    wait_calls(&f, "power-off", 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    send(&b, stop_app()).await;
    until(&mut b, |v| v.active.is_empty()).await;
    wait_calls(&f, "power-reset", 1).await;
    tokio::time::sleep(Duration::from_millis(3000)).await;
    assert_eq!(calls_with(&f, "power-off").len(), 1, "sent once");
    quit(&mut b).await;
}

#[tokio::test]
async fn quit_after_the_switch_off_gives_the_screen_back() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    quit(&mut b).await;
    assert!(!calls_with(&f, "power-reset").is_empty(), "panel left off");
}

#[tokio::test]
async fn a_failed_switch_off_is_an_error_not_off_and_is_still_restored() {
    let f = fallback_fixture();
    set_group0(&f, true);
    f.set("screen.fail", "yes");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| {
        problem(v).starts_with("Could not switch the phone's screen off")
    })
    .await;
    assert!(v.screen_off.is_empty(), "adb exited 1: not off");
    // The command may still have reached the panel.
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    send(&b, stop_app()).await;
    wait_calls(&f, "power-reset", 1).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn a_give_back_that_failed_offline_is_retried_on_reconnect_without_sleep() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    f.set("screen.fail", "yes");
    f.set("devices", "List of devices attached\n");
    until(&mut b, |v| v.active.is_empty()).await;
    wait_calls(&f, "power-reset", 1).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let failed = calls_with(&f, "power-reset").len();
    let slept = calls_with(&f, "KEYCODE_SLEEP").len();
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    f.set("devices", LISTED);
    wait_calls(&f, "power-reset", failed + 1).await;
    // Given back once: later polls send nothing more.
    tokio::time::sleep(Duration::from_millis(4000)).await;
    assert_eq!(calls_with(&f, "power-reset").len(), failed + 1);
    assert_eq!(
        calls_with(&f, "KEYCODE_SLEEP").len(),
        slept,
        "the user may be holding the phone"
    );
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "power-reset").len(), failed + 1);
}

#[tokio::test]
async fn a_failed_spawn_puts_a_woken_phone_back_to_sleep() {
    let mut f = fallback_fixture();
    set_group0(&f, true);
    let scrcpy = removable_scrcpy(&mut f);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    fs::remove_file(scrcpy).unwrap();
    open(&b, "com.example.app").await;
    until(&mut b, |v| problem(v).contains("Could not start scrcpy")).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "KEYCODE_SLEEP").len(), 1);
}

#[tokio::test]
async fn a_launch_refused_for_a_changed_user_puts_the_phone_back_to_sleep() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    f.set("user", "10\n");
    open(&b, "com.example.app").await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    quit(&mut b).await;
    assert!(!f.calls().iter().any(|a| a.contains(&"--serial".into())));
}

#[tokio::test]
async fn a_cancelled_or_quit_preparation_puts_the_phone_back_to_sleep() {
    for quit_during in [false, true] {
        let f = fallback_fixture();
        set_group0(&f, true);
        f.set("wake.delay", "3000");
        let mut b = f.start();
        until(&mut b, |v| v.catalog_current).await;
        open(&b, "com.example.app").await;
        wait_file(&f, "wake.started").await;
        if !quit_during {
            send(&b, Command::Refresh).await;
            wait_calls(&f, "KEYCODE_SLEEP", 1).await;
        }
        quit(&mut b).await;
        assert_eq!(calls_with(&f, "KEYCODE_SLEEP").len(), 1, "{quit_during}");
        assert!(!f.calls().iter().any(|a| a.contains(&"--serial".into())));
    }
}

#[tokio::test]
async fn an_awake_phone_is_not_put_to_sleep_by_a_failed_launch() {
    let mut f = fallback_fixture();
    let scrcpy = removable_scrcpy(&mut f);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    fs::remove_file(scrcpy).unwrap();
    open(&b, "com.example.app").await;
    until(&mut b, |v| problem(v).contains("Could not start scrcpy")).await;
    quit(&mut b).await;
    assert!(calls_with(&f, "KEYCODE_SLEEP").is_empty());
}

#[tokio::test]
async fn a_give_back_that_keeps_failing_is_not_retried_forever() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    f.set("screen.fail", "yes");
    send(&b, stop_app()).await;
    // The first try, then one per successful poll, up to the bound.
    for _ in 0..8 {
        send(&b, Command::Refresh).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    assert_eq!(calls_with(&f, "power-reset").len(), 5);
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "power-reset").len(), 6, "once more at Quit");
}

#[tokio::test]
async fn a_new_stream_takes_over_a_pending_give_back() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    f.set("screen.fail", "yes");
    send(&b, stop_app()).await;
    wait_calls(&f, "power-reset", 1).await;
    until(&mut b, |v| v.active.is_empty()).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    let given_back = calls_with(&f, "power-reset").len();
    send(&b, Command::Refresh).await;
    tokio::time::sleep(Duration::from_millis(4000)).await;
    assert_eq!(
        calls_with(&f, "power-reset").len(),
        given_back,
        "no give-back under a running stream"
    );
    quit(&mut b).await;
}

#[tokio::test]
async fn a_probe_without_an_answer_is_not_cached_and_leaves_the_screen_alone() {
    let f = fallback_fixture();
    set_group0(&f, true);
    f.set("displayhelp", "");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    send(&b, stop_app()).await;
    until(&mut b, |v| v.active.is_empty()).await;
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    set_group0(&f, true);
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "help").len(), 2, "probed again");
    assert!(!f
        .calls()
        .iter()
        .any(|a| a.contains(&"--turn-screen-off".into())));
}

fn set_screen(b: &Bridge, off: bool) -> impl std::future::Future<Output = ()> + '_ {
    send(
        b,
        Command::SetPhoneScreen {
            phone_key: WIFI.into(),
            off,
        },
    )
}
fn two_apps(f: &Fixture) {
    f.set(
        "catalog",
        &format!(
            "{}{}@@DONE {{\"count\":2}}\n",
            app_record("com.example.app"),
            app_record("com.example.b")
        ),
    );
}
/// The serial the last call with `word` went to.
fn last_serial(f: &Fixture, word: &str) -> String {
    calls_with(f, word).last().unwrap()[1].clone()
}
fn position(calls: &[Vec<String>], word: &str, nth: usize) -> usize {
    calls
        .iter()
        .enumerate()
        .filter(|(_, a)| a.iter().any(|s| s == word))
        .nth(nth)
        .unwrap_or_else(|| panic!("no call {nth} with {word}: {calls:?}"))
        .0
}

#[tokio::test]
async fn a_failed_manual_turn_on_can_be_pressed_again() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    f.set("screen.fail", "yes");
    set_screen(&b, false).await;
    // Still shown as off, so "Turn on" is offered again.
    until(&mut b, |v| {
        problem(v).starts_with("Could not switch the phone's screen on")
            && v.screen_off.contains(WIFI)
    })
    .await;
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    let sent = calls_with(&f, "power-reset").len();
    set_screen(&b, false).await;
    until(&mut b, |v| !v.screen_off.contains(WIFI)).await;
    wait_calls(&f, "power-reset", sent + 1).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn a_reopen_during_a_slow_sleep_wakes_after_it_and_sleeps_again_on_close() {
    let f = fallback_fixture();
    set_group0(&f, true);
    f.set("sleep.delay", "1500");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    send(&b, stop_app()).await;
    wait_file(&f, "sleep.started").await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    let calls = f.calls();
    let slept = calls
        .iter()
        .position(|a| *a == ["done", "sleep"])
        .expect("the sent sleep finishes");
    assert!(slept < position(&calls, "KEYCODE_WAKEUP", 1), "{calls:?}");
    send(&b, stop_app()).await;
    wait_calls(&f, "KEYCODE_SLEEP", 2).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn a_reopen_just_after_close_still_remembers_that_we_woke_it() {
    let f = fallback_fixture();
    set_group0(&f, true);
    f.set("sleep.delay", "800");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    send(&b, stop_app()).await;
    wait_file(&f, "sleep.started").await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    send(&b, stop_app()).await;
    wait_calls(&f, "KEYCODE_SLEEP", 2).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn an_offline_wifi_connection_is_not_used_to_give_the_screen_back() {
    for at_quit in [false, true] {
        let f = fallback_fixture();
        set_group0(&f, true);
        f.set("hwid.192.168.1.5:5555", "HW1\n");
        let mut b = f.start();
        until(&mut b, |v| v.catalog_current).await;
        open(&b, "com.example.app").await;
        until(&mut b, |v| v.screen_off.contains("HW1")).await;
        if at_quit {
            f.set("screen.fail", "yes");
        }
        f.set(
            "devices",
            "List of devices attached\n192.168.1.5:5555 offline\nHW1 device model:Pixel\n",
        );
        until(&mut b, |v| v.active.is_empty()).await;
        wait_calls(&f, "power-reset", 1).await;
        assert_eq!(last_serial(&f, "power-reset"), "HW1", "{at_quit}");
        if at_quit {
            tokio::time::sleep(Duration::from_millis(500)).await;
            fs::remove_file(f.root.join("screen.fail")).unwrap();
        }
        quit(&mut b).await;
        assert_eq!(last_serial(&f, "power-reset"), "HW1", "{at_quit}");
    }
}

#[tokio::test]
async fn a_failed_launch_over_usb_leaves_a_wifi_stream_screen_off() {
    let mut f = fallback_fixture();
    set_group0(&f, true);
    two_apps(&f);
    f.set("hwid.192.168.1.5:5555", "HW1\n");
    let scrcpy = removable_scrcpy(&mut f);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    until(&mut b, |v| v.screen_off.contains("HW1")).await;
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\nHW1 device model:Pixel\n",
    );
    until(&mut b, |v| {
        v.selected.as_deref() == Some("HW1") && v.catalog_current
    })
    .await;
    fs::remove_file(scrcpy).unwrap();
    open(&b, "com.example.b").await;
    until(&mut b, |v| problem(v).contains("Could not start scrcpy")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let v = b.views.borrow().clone();
    assert!(calls_with(&f, "power-reset").is_empty());
    assert!(v.screen_off.contains("HW1") && v.screen_controllable.contains("HW1"));
    quit(&mut b).await;
}

#[tokio::test]
async fn a_hardware_id_learned_mid_stream_keeps_the_phone_state() {
    let f = fallback_fixture();
    set_group0(&f, true);
    f.set("hwid.fail", "yes");
    f.set("hwid.192.168.1.5:5555", "HW1\n");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    fs::remove_file(f.root.join("hwid.fail")).unwrap();
    until(&mut b, |v| v.screen_off.contains("HW1")).await;
    send(
        &b,
        Command::Stop {
            phone_key: "HW1".into(),
            package: "com.example.app".into(),
        },
    )
    .await;
    wait_calls(&f, "power-reset", 1).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn a_failed_switch_off_for_a_second_app_is_reported() {
    let f = fallback_fixture();
    set_group0(&f, true);
    two_apps(&f);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    f.set("screen.fail", "yes");
    // The phone went to sleep: the wake for this app turns the panel on.
    set_group0(&f, true);
    open(&b, "com.example.b").await;
    until(&mut b, |v| {
        problem(v).starts_with("Could not switch the phone's screen off") && v.screen_off.is_empty()
    })
    .await;
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "power-reset").len(), 1, "still given back");
}

#[tokio::test]
async fn an_error_printed_with_success_status_counts_as_a_failure() {
    let f = fallback_fixture();
    set_group0(&f, true);
    f.set("screen", "Error: no such display\n");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| {
        problem(v).starts_with("Could not switch the phone's screen off: Error")
    })
    .await;
    assert!(b.views.borrow().screen_off.is_empty());
    send(&b, stop_app()).await;
    until(&mut b, |v| {
        v.problems
            .get(&About::Screen(ScreenChange::On))
            .is_some_and(|p| {
                p.text
                    .starts_with("Could not switch the phone's screen on: Error")
            })
    })
    .await;
    fs::remove_file(f.root.join("screen")).unwrap();
    let sent = calls_with(&f, "power-reset").len();
    wait_calls(&f, "power-reset", sent + 1).await;
    // The switch that works takes its error away, and only its own.
    until(&mut b, |v| {
        !v.problems.contains_key(&About::Screen(ScreenChange::On))
    })
    .await;
    assert!(b
        .views
        .borrow()
        .problems
        .contains_key(&About::Screen(ScreenChange::Off)));
    quit(&mut b).await;
}

#[tokio::test]
async fn a_failed_second_launch_does_not_sleep_a_phone_in_use() {
    let mut f = fallback_fixture();
    two_apps(&f);
    set_group0(&f, true);
    let scrcpy = removable_scrcpy(&mut f);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    fs::remove_file(scrcpy).unwrap();
    open(&b, "com.example.b").await;
    until(&mut b, |v| problem(v).contains("Could not start scrcpy")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(calls_with(&f, "KEYCODE_SLEEP").is_empty());
    send(&b, stop_app()).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn the_screen_setting_at_app_start_decides_about_the_sleep() {
    for save_mid_stream in [false, true] {
        let f = fallback_fixture();
        set_group0(&f, true);
        let mut b = f.start();
        until(&mut b, |v| v.catalog_current).await;
        let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
        draft.scrcpy.screen_off = false;
        let save = Command::Save(Box::new(draft));
        if !save_mid_stream {
            send(&b, save.clone()).await;
            until(&mut b, |v| v.saved_revision == 1).await;
        }
        open(&b, "com.example.app").await;
        until(&mut b, |v| !v.active.is_empty()).await;
        if save_mid_stream {
            send(&b, save).await;
            until(&mut b, |v| v.saved_revision == 1).await;
        }
        send(&b, stop_app()).await;
        until(&mut b, |v| v.active.is_empty()).await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        quit(&mut b).await;
        let sleeps = usize::from(save_mid_stream);
        assert_eq!(calls_with(&f, "KEYCODE_SLEEP").len(), sleeps);
    }
}

#[tokio::test]
async fn a_new_stream_that_leaves_the_screen_alone_gives_it_back_at_once() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.scrcpy.screen_off = false;
    send(&b, Command::Save(Box::new(draft))).await;
    until(&mut b, |v| v.saved_revision == 1).await;
    f.set("screen.delay", "1500");
    send(&b, stop_app()).await;
    wait_calls(&f, "power-reset", 1).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(calls_with(&f, "power-reset").len(), 1);
    assert!(b.views.borrow().screen_off.is_empty());
    quit(&mut b).await;
}

#[tokio::test]
async fn quit_during_a_slow_sleep_gives_the_screen_back_after_it() {
    let f = fallback_fixture();
    set_group0(&f, true);
    f.set("sleep.delay", "1500");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    send(&b, stop_app()).await;
    wait_file(&f, "sleep.started").await;
    let started = std::time::Instant::now();
    quit(&mut b).await;
    assert!(started.elapsed() < Duration::from_secs(12));
    let calls = f.calls();
    let slept = calls
        .iter()
        .position(|a| *a == ["done", "sleep"])
        .expect("the sent sleep finishes");
    assert!(slept < position(&calls, "power-reset", 0), "{calls:?}");
}

async fn blanked_within(b: &mut Bridge, time: Duration) -> bool {
    tokio::time::timeout(time, until(b, |v| v.catalog.is_none()))
        .await
        .is_ok()
}

#[tokio::test]
async fn a_failed_app_list_load_is_retried_by_itself() {
    let f = Fixture::new();
    f.set("catalog.fail", "yes");
    let mut b = f.start();
    until(&mut b, |v| {
        problem(v).contains("Could not load the app list")
    })
    .await;
    fs::remove_file(f.root.join("catalog.fail")).unwrap();
    until(&mut b, |v| v.catalog_current).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn a_failed_user_check_keeps_the_app_list() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    let pushes = calls_with(&f, "push").len();
    f.set("user.fail", "yes");
    assert!(!blanked_within(&mut b, Duration::from_secs(5)).await);
    // Opening an app checks again: it fails, and the list still stays.
    open(&b, "com.example.app").await;
    until(&mut b, |v| problem(v).contains("(adb reported an error)")).await;
    let v = until(&mut b, |v| !v.launching).await;
    assert!(v.catalog_current && v.active.is_empty());
    quit(&mut b).await;
    assert_eq!(
        calls_with(&f, "push").len(),
        pushes,
        "nothing fetched again"
    );
}

#[tokio::test]
async fn one_failed_device_listing_keeps_the_list() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    let pushes = calls_with(&f, "push").len();
    let before = b.views.borrow_and_update().clone();
    fail_listings(&f, 1).await;
    // Nothing the user can see changed.
    assert!(!b.views.has_changed().unwrap());
    assert_eq!(*b.views.borrow(), before);
    let listed = listings(&f);
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(listings(&f) > listed);
    assert_eq!(*b.views.borrow(), before);
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "push").len(), pushes);
}

#[tokio::test]
async fn two_failed_device_listings_in_a_row_clear_the_list() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    f.set("devices.fail", "yes");
    let v = until(&mut b, |v| v.catalog.is_none()).await;
    assert!(v.devices.is_empty());
    assert!(
        problem(&v).contains("(adb reported an error)"),
        "{}",
        problem(&v)
    );
    quit(&mut b).await;
}

fn user_checks(f: &Fixture) -> usize {
    calls_with(f, "get-current-user").len()
}
fn listings(f: &Fixture) -> usize {
    calls_with(f, "devices").len()
}
/// A loaded phone with the window closed and the poll in flight done.
async fn closed_window(f: &Fixture) -> Bridge {
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    send(&b, Command::SetWindowOpen(false)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    b
}

#[tokio::test]
async fn closed_and_idle_runs_nothing_on_the_phone_and_lists_devices_rarely() {
    let f = Fixture::new();
    let mut b = closed_window(&f).await;
    let before = f.calls().len();
    let listed = listings(&f);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!f.calls()[before..]
        .iter()
        .any(|a| a.contains(&"shell".into())));
    assert_eq!(listings(&f), listed, "nothing for about 15 s");
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(listings(&f), listed + 1);
    assert!(!f.calls()[before..]
        .iter()
        .any(|a| a.contains(&"shell".into()) || a.contains(&"push".into())));
    quit(&mut b).await;
}

#[tokio::test]
async fn opening_the_window_polls_at_once() {
    let f = Fixture::new();
    let mut b = closed_window(&f).await;
    // The Android user changed while nobody was looking.
    f.set("user", "10\n");
    send(&b, Command::SetWindowOpen(true)).await;
    tokio::time::timeout(
        Duration::from_millis(1500),
        until(&mut b, |v| {
            v.catalog.as_ref().is_none_or(|c| c.tag.user == UserId(10))
        }),
    )
    .await
    .unwrap();
    quit(&mut b).await;
}

#[tokio::test]
async fn closed_while_streaming_still_notices_a_lost_phone_quickly() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    send(&b, Command::SetWindowOpen(false)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let checks = user_checks(&f);
    let listed = listings(&f);
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(listings(&f) >= listed + 2);
    assert_eq!(user_checks(&f), checks, "no user check while closed");
    f.set("devices", "List of devices attached\n");
    tokio::time::timeout(
        Duration::from_secs(5),
        until(&mut b, |v| v.active.is_empty()),
    )
    .await
    .unwrap();
    quit(&mut b).await;
}

#[tokio::test]
async fn closed_with_the_screen_still_to_be_given_back_retries_as_fast_as_open() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    send(&b, Command::SetWindowOpen(false)).await;
    f.set("screen.fail", "yes");
    send(&b, stop_app()).await;
    until(&mut b, |v| v.active.is_empty()).await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert!(calls_with(&f, "power-reset").len() >= 3);
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    quit(&mut b).await;
}

#[tokio::test]
async fn a_failed_load_is_not_retried_while_the_window_is_closed() {
    let f = Fixture::new();
    f.set("catalog.fail", "yes");
    let mut b = f.start();
    until(&mut b, |v| {
        problem(v).contains("Could not load the app list")
    })
    .await;
    send(&b, Command::SetWindowOpen(false)).await;
    let pushes = calls_with(&f, "push").len();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(calls_with(&f, "push").len(), pushes);
    fs::remove_file(f.root.join("catalog.fail")).unwrap();
    send(&b, Command::SetWindowOpen(true)).await;
    until(&mut b, |v| v.catalog_current).await;
    quit(&mut b).await;
}

fn on_the_phone(f: &Fixture) -> usize {
    let calls = f.calls();
    calls
        .iter()
        .filter(|a| a.contains(&"shell".into()) || a.contains(&"push".into()))
        .count()
}

#[tokio::test]
async fn a_phone_arriving_while_closed_is_loaded_once_and_then_left_alone() {
    let f = Fixture::new();
    f.set("devices", "List of devices attached\n");
    let mut b = f.start();
    send(&b, Command::SetWindowOpen(false)).await;
    until(&mut b, |v| v.ready).await;
    f.set(
        "devices",
        "List of devices attached\nphone1 device model:Pixel\n",
    );
    // The first listing may miss the phone: the next is an idle interval on.
    until_within(&mut b, Duration::from_secs(20), |v| v.catalog_current).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let ran = on_the_phone(&f);
    let listed = listings(&f);
    tokio::time::sleep(Duration::from_secs(17)).await;
    assert!(listings(&f) > listed, "the idle poll ran");
    assert_eq!(on_the_phone(&f), ran);
    assert_eq!(calls_with(&f, "push").len(), 1);
    quit(&mut b).await;
}

#[tokio::test]
async fn a_phone_without_a_usable_hardware_id_is_asked_once() {
    let f = Fixture::new();
    f.set("hwid.phone1", "");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(calls_with(&f, "ro.serialno").len(), 1);
    assert_eq!(b.views.borrow().devices[0].phone_key(), "phone1");
    quit(&mut b).await;
}

/// Let exactly the next `count` device listings fail.
async fn fail_listings(f: &Fixture, count: usize) {
    let listed = listings(f);
    f.set("devices.fail", "yes");
    for _ in 0..600 {
        if listings(f) >= listed + count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(listings(f) >= listed + count);
    // The last one has read the file by now.
    tokio::time::sleep(Duration::from_millis(500)).await;
    fs::remove_file(f.root.join("devices.fail")).unwrap();
}

#[tokio::test]
async fn a_failed_stream_shows_why() {
    let f = Fixture::new();
    f.set(
        "stream.output",
        "scrcpy 5.0.1 <https://github.com/Genymobile/scrcpy>\n\
         [server] ERROR: Could not create virtual display\n\
         ERROR: Server connection failed\n",
    );
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    let v = until(&mut b, |v| {
        problem(v).starts_with("The app stopped with an error")
    })
    .await;
    assert_eq!(
        problem(&v),
        "The app stopped with an error (scrcpy exited with code 1).\n\
         [server] ERROR: Could not create virtual display\nERROR: Server connection failed"
    );
    quit(&mut b).await;
}

#[tokio::test]
async fn failed_listings_do_not_count_as_the_phone_being_gone() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.screen_off.is_empty()).await;
    f.set("screen.fail", "yes");
    send(&b, stop_app()).await;
    // Every try to give the screen back fails until they are used up.
    let mut tries = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let now = calls_with(&f, "power-reset").len();
        if now == tries {
            break;
        }
        tries = now;
    }
    // The listing fails twice (the list is cleared), then works again with the
    // phone still there: no fresh set of tries.
    fail_listings(&f, 2).await;
    until(&mut b, |v| v.catalog_current).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(calls_with(&f, "power-reset").len(), tries);
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    quit(&mut b).await;
}

/// Pressing the button again is a new request: the same failure is shown again,
/// also after the first was dismissed.
#[tokio::test]
async fn a_manual_screen_switch_that_fails_again_is_reported_again() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    f.set("screen.fail", "yes");
    set_screen(&b, false).await;
    let first = until(&mut b, |v| !v.problems.is_empty())
        .await
        .problem_count;
    set_screen(&b, false).await;
    until_within(&mut b, Duration::from_secs(2), |v| v.problem_count > first).await;
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    quit(&mut b).await;
}

/// The text of the most important problem, or nothing.
fn problem(view: &View) -> &str {
    view.problems
        .values()
        .next()
        .map_or("", |p| p.text.as_str())
}

/// Group answers: the phone's own screen asleep, the app display awake.
const ASLEEP: &str = "mWakefulness=Awake\ngroupId: 0\nmWakefulness=3\ngroupId: 7\nmWakefulness=1\n";
const ASK: &str = "dumpsys power | grep -E 'mWakefulness=|groupId'";

/// A Wi-Fi phone we woke, streaming, its screen switched off by us.
async fn streaming(f: &Fixture) -> Bridge {
    set_group0(f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(f, "power-off", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    b
}
fn power_checks(f: &Fixture) -> usize {
    calls_with(f, ASK).len()
}
/// Wait until the listing poll has asked `more` times again.
async fn asked_again(f: &Fixture, more: usize) {
    let from = power_checks(f);
    tokio::time::timeout(Duration::from_secs(20), async {
        while power_checks(f) < from + more {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("not asked again");
}
fn wakes(f: &Fixture) -> usize {
    calls_with(f, "KEYCODE_WAKEUP").len()
}
/// Watch every view for `time`: the phone is never shown asleep.
async fn never_asleep(b: &mut Bridge, time: Duration) {
    let shown = tokio::time::timeout(time, until(b, |v| !v.asleep.is_empty())).await;
    assert!(shown.is_err(), "shown asleep again");
}
/// Leave one question on its way whose answer comes late.
async fn slow_question(f: &Fixture) {
    let _ = fs::remove_file(f.root.join("power.started"));
    f.set("power.delay", "3000");
    asked_again(f, 1).await;
    wait_file(f, "power.started").await;
    fs::remove_file(f.root.join("power.delay")).unwrap();
}

#[tokio::test]
async fn a_phone_that_sleeps_by_itself_is_shown_asleep_and_turn_on_wakes_it() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    f.set("power", ASLEEP);
    let v = until(&mut b, |v| v.asleep.contains(WIFI)).await;
    assert!(!v.screen_on.contains(WIFI));
    let woken = wakes(&f);
    set_screen(&b, false).await;
    until(&mut b, |v| {
        v.screen_on.contains(WIFI) && !v.asleep.contains(WIFI) && !v.screen_off.contains(WIFI)
    })
    .await;
    assert_eq!(wakes(&f), woken + 1);
    let calls = f.calls();
    assert!(
        position(&calls, "power-reset", 0) < position(&calls, "KEYCODE_WAKEUP", woken),
        "panel given back, then woken"
    );
    // Nothing switches it off again, and closing does not put it to sleep.
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert_eq!(calls_with(&f, "power-off").len(), 1);
    send(&b, stop_app()).await;
    until(&mut b, |v| v.active.is_empty()).await;
    quit(&mut b).await;
    assert!(calls_with(&f, "KEYCODE_SLEEP").is_empty());
}

#[tokio::test]
async fn a_wake_by_turn_on_ends_the_sleep_after_the_last_app() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = streaming(&f).await;
    f.set("power", ASLEEP);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    set_screen(&b, false).await;
    until(&mut b, |v| v.screen_on.contains(WIFI)).await;
    send(&b, stop_app()).await;
    until(&mut b, |v| v.active.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    quit(&mut b).await;
    assert!(calls_with(&f, "KEYCODE_SLEEP").is_empty());
}

#[tokio::test]
async fn turn_on_with_an_awake_phone_sends_no_wake() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    let woken = wakes(&f);
    set_screen(&b, false).await;
    until(&mut b, |v| v.screen_on.contains(WIFI)).await;
    assert_eq!(wakes(&f), woken);
    assert_eq!(calls_with(&f, "power-reset").len(), 1);
    quit(&mut b).await;
}

#[tokio::test]
async fn an_answer_that_fails_keeps_the_last_state_without_a_message() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    f.set("power", ASLEEP);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    f.set("power.fail", "yes");
    asked_again(&f, 2).await;
    let v = b.views.borrow().clone();
    assert!(v.asleep.contains(WIFI) && v.problems.is_empty(), "{v:?}");
    fs::remove_file(f.root.join("power.fail")).unwrap();
    f.set("power", "nonsense\n");
    asked_again(&f, 2).await;
    assert!(b.views.borrow().asleep.contains(WIFI));
    quit(&mut b).await;
}

#[tokio::test]
async fn power_is_not_asked_while_the_window_is_closed_and_old_answers_are_forgotten() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    f.set("power", ASLEEP);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    send(&b, Command::SetWindowOpen(false)).await;
    let v = until(&mut b, |v| v.asleep.is_empty()).await;
    assert!(v.screen_on.is_empty());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let asked = power_checks(&f);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(power_checks(&f), asked);
    send(&b, Command::SetWindowOpen(true)).await;
    tokio::time::timeout(
        Duration::from_millis(1500),
        until(&mut b, |v| v.asleep.contains(WIFI)),
    )
    .await
    .expect("asked at once");
    quit(&mut b).await;
}

#[tokio::test]
async fn a_phone_without_a_running_app_is_not_asked() {
    let f = fallback_fixture();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(power_checks(&f), 0);
    quit(&mut b).await;
}

#[tokio::test]
async fn a_usb_phone_shows_its_state_and_is_never_woken_by_the_button() {
    let f = Fixture::new();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| v.screen_on.contains("phone1")).await;
    f.set("power", ASLEEP);
    let v = until(&mut b, |v| v.asleep.contains("phone1")).await;
    assert!(v.screen_controllable.is_empty());
    let woken = wakes(&f);
    send(
        &b,
        Command::SetPhoneScreen {
            phone_key: "phone1".into(),
            off: false,
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(wakes(&f), woken);
    quit(&mut b).await;
}

#[tokio::test]
async fn two_phones_are_asked_and_shown_independently() {
    const OTHER: &str = "192.168.1.6:5555";
    let f = fallback_fixture();
    f.set("devices", &format!("{LISTED}{OTHER} device model:Other\n"));
    let mut b = f.start();
    until(&mut b, |v| v.devices.len() == 2).await;
    for serial in [WIFI, OTHER] {
        send(&b, Command::Select(serial.into())).await;
        until(&mut b, |v| {
            v.catalog_current && v.catalog.as_ref().is_some_and(|c| c.tag.serial == serial)
        })
        .await;
        open(&b, "com.example.app").await;
        until(&mut b, |v| v.active.contains_key(serial)).await;
    }
    f.set(&format!("power.{OTHER}"), ASLEEP);
    let v = until(&mut b, |v| v.asleep.contains(OTHER)).await;
    assert!(!v.asleep.contains(WIFI), "{v:?}");
    until(&mut b, |v| {
        v.asleep.contains(OTHER) && !v.asleep.contains(WIFI)
    })
    .await;
    quit(&mut b).await;
}

#[tokio::test]
async fn an_answer_older_than_turn_on_is_ignored() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    f.set("power", ASLEEP);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    slow_question(&f).await;
    fs::remove_file(f.root.join("power")).unwrap();
    set_screen(&b, false).await;
    until(&mut b, |v| v.screen_on.contains(WIFI)).await;
    never_asleep(&mut b, Duration::from_secs(4)).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn an_app_opened_on_a_sleeping_phone_still_wakes_it_and_changes_nothing_after() {
    let f = fallback_fixture();
    two_apps(&f);
    let mut b = streaming(&f).await;
    f.set("power", ASLEEP);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    slow_question(&f).await;
    let woken = wakes(&f);
    open(&b, "com.example.b").await;
    until(&mut b, |v| {
        v.active.get(WIFI).is_some_and(|a| a.len() == 2) && !v.asleep.contains(WIFI)
    })
    .await;
    assert_eq!(wakes(&f), woken + 1);
    never_asleep(&mut b, Duration::from_secs(4)).await;
    // The second app woke it, so it goes back to sleep, once.
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "KEYCODE_SLEEP").len(), 1);
}

#[tokio::test]
async fn older_android_does_not_claim_the_screen_scrcpy_switched_off_is_on() {
    let f = Fixture::new();
    set_group0(&f, true);
    f.set("devices", LISTED);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    asked_again(&f, 2).await;
    assert!(b.views.borrow().screen_on.is_empty());
    f.set("power", "mWakefulness=Asleep\n");
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn a_turn_on_answered_after_the_window_closed_is_not_remembered() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    f.set("power", ASLEEP);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    let woken = wakes(&f);
    f.set("screen.delay", "1000");
    set_screen(&b, false).await;
    send(&b, Command::SetWindowOpen(false)).await;
    wait_calls(&f, "KEYCODE_WAKEUP", woken + 1).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    f.set("power.fail", "yes");
    send(&b, Command::SetWindowOpen(true)).await;
    let shown = tokio::time::timeout(
        Duration::from_secs(4),
        until(&mut b, |v| !v.screen_on.is_empty()),
    )
    .await;
    assert!(shown.is_err(), "claimed on from before the window closed");
    quit(&mut b).await;
}

#[tokio::test]
async fn without_the_screen_off_setting_the_button_is_there_and_works() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.scrcpy.screen_off = false;
    send(&b, Command::Save(Box::new(draft))).await;
    until(&mut b, |v| v.saved_revision == 1).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| v.screen_controllable.contains(WIFI)).await;
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert!(calls_with(&f, "power-off").is_empty(), "nothing by itself");
    set_screen(&b, true).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    set_screen(&b, false).await;
    until(&mut b, |v| v.screen_on.contains(WIFI)).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn turn_on_wakes_a_phone_whose_state_cannot_be_read() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    f.set("power.fail", "yes");
    let woken = wakes(&f);
    set_screen(&b, false).await;
    wait_calls(&f, "KEYCODE_WAKEUP", woken + 1).await;
    until(&mut b, |v| !v.screen_off.contains(WIFI)).await;
    let v = b.views.borrow().clone();
    assert!(v.screen_on.is_empty() && v.asleep.is_empty(), "{v:?}");
    assert!(v.problems.is_empty(), "{v:?}");
    quit(&mut b).await;
}

#[tokio::test]
async fn turn_on_that_cannot_reach_the_phone_says_so() {
    let f = fallback_fixture();
    let mut b = streaming(&f).await;
    set_screen(&b, false).await;
    until(&mut b, |v| v.screen_on.contains(WIFI)).await;
    // The panel is Android's already: only the question and the wake are sent.
    f.set("power.fail", "yes");
    f.set("wake.fail", "yes");
    set_screen(&b, false).await;
    until(&mut b, |v| {
        problem(v).starts_with("Could not wake the phone")
    })
    .await;
    quit(&mut b).await;
}

// Exact command counts per case. A sleeping phone's own screen is
// group 0 in the fake; the app's group lives as long as its stream.

/// (wakes, sleeps, power-offs, power-resets)
fn commands(f: &Fixture) -> (usize, usize, usize, usize) {
    let count = |word| calls_with(f, word).len();
    (
        count("KEYCODE_WAKEUP"),
        count("KEYCODE_SLEEP"),
        count("power-off"),
        count("power-reset"),
    )
}
/// The phone's own screen goes to sleep or comes on without Phone Tray.
fn set_group0(f: &Fixture, asleep: bool) {
    let state = if asleep { "asleep" } else { "awake" };
    // The fixtures' phone: on Wi-Fi, or the plain USB one.
    for serial in [WIFI, "phone1", "HW1"] {
        f.set(&format!("group0.{serial}"), state);
    }
}
/// Longer than both automatic delays, with a listing poll after them.
async fn settled() {
    tokio::time::sleep(Duration::from_millis(6000)).await;
}
async fn ready(f: &Fixture) -> Bridge {
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    b
}
async fn open_and_wait(b: &mut Bridge, package: &str, running: usize) {
    open(b, package).await;
    until(b, |v| {
        v.active.get(WIFI).map_or(0, |apps| apps.len()) == running
    })
    .await;
}
async fn close_all(b: &mut Bridge) {
    for package in ["com.example.app", "com.example.b"] {
        send(
            b,
            Command::Stop {
                phone_key: WIFI.into(),
                package: package.into(),
            },
        )
        .await;
    }
    until(b, |v| v.active.is_empty()).await;
}
async fn save_options(b: &mut Bridge, keep_awake: bool, screen_off: bool) {
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.scrcpy.keep_awake = keep_awake;
    draft.scrcpy.screen_off = screen_off;
    let revision = b.views.borrow().saved_revision;
    send(b, Command::Save(Box::new(draft))).await;
    until(b, |v| v.saved_revision == revision + 1).await;
}

#[tokio::test]
async fn a_woken_phone_gets_one_sleep_and_nothing_else() {
    let f = wifi_fixture();
    set_group0(&f, true);
    f.set("panel.stubborn", "yes");
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    settled().await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
    let v = b.views.borrow().clone();
    assert!(v.screen_off.is_empty() && v.screen_on.is_empty(), "{v:?}");
    close_all(&mut b).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn sleeping_phone_gets_one_wake_and_one_sleep() {
    for at_quit in [false, true] {
        let f = wifi_fixture();
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        wait_calls(&f, "KEYCODE_SLEEP", 1).await;
        settled().await;
        if !at_quit {
            close_all(&mut b).await;
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        quit(&mut b).await;
        assert_eq!(commands(&f), (1, 1, 0, 0), "{at_quit}");
    }
}

#[tokio::test]
async fn a_phone_that_fell_asleep_before_the_check_gets_nothing() {
    let f = wifi_fixture();
    set_group0(&f, true);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    set_group0(&f, true);
    settled().await;
    close_all(&mut b).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 0, 0, 0));
}

#[tokio::test]
async fn a_slow_app_group_is_waited_for() {
    let f = wifi_fixture();
    set_group0(&f, true);
    f.set("appgroup.delay", "2800");
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    settled().await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn without_an_app_group_one_power_off_given_back_at_close() {
    let f = wifi_fixture();
    set_group0(&f, true);
    f.set("appgroup.none", "yes");
    f.set("panel.stubborn", "yes");
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    settled().await;
    assert_eq!(commands(&f), (1, 0, 1, 0));
    close_all(&mut b).await;
    wait_calls(&f, "power-reset", 1).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 1, 1));
}

/// The window closed: only launches and switch-offs ask the phone.
async fn unwatched(f: &Fixture) -> Bridge {
    let b = ready(f).await;
    send(&b, Command::SetWindowOpen(false)).await;
    b
}
/// Make the next question slow and wait until it runs.
async fn during_the_question(f: &Fixture) {
    let _ = fs::remove_file(f.root.join("power.started"));
    f.set("power.delay", "2000");
    wait_file(f, "power.started").await;
    fs::remove_file(f.root.join("power.delay")).unwrap();
}

#[tokio::test]
async fn an_unreadable_phone_is_never_put_to_sleep_after_start() {
    let f = wifi_fixture();
    set_group0(&f, true);
    let mut b = unwatched(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    f.set("power.fail", "yes");
    settled().await;
    assert_eq!(commands(&f), (1, 0, 1, 0));
    assert_eq!(power_checks(&f), 3, "before the launch, then twice");
    close_all(&mut b).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 1, 1));
}

#[tokio::test]
async fn one_unreadable_answer_is_asked_again_and_then_sleeps() {
    let f = wifi_fixture();
    set_group0(&f, true);
    let mut b = unwatched(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    f.set("power.fail_once", "yes");
    settled().await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
    assert_eq!(power_checks(&f), 3);
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn nothing_is_sent_after_an_end_while_the_question_runs() {
    for event in ["close", "wifi lost", "usb", "quit"] {
        let f = wifi_fixture();
        set_group0(&f, true);
        f.set("hwid.192.168.1.5:5555", "HW1\n");
        let mut b = unwatched(&f).await;
        open(&b, "com.example.app").await;
        until(&mut b, |v| v.active.contains_key("HW1")).await;
        during_the_question(&f).await;
        match event {
            "close" => {
                send(
                    &b,
                    Command::Stop {
                        phone_key: "HW1".into(),
                        package: "com.example.app".into(),
                    },
                )
                .await
            }
            "wifi lost" => {
                f.set("devices", "List of devices attached\n");
                send(&b, Command::Refresh).await;
            }
            "usb" => {
                f.set(
                    "devices",
                    "List of devices attached\nHW1 device model:Pixel\n",
                );
                send(&b, Command::Refresh).await;
            }
            _ => quit(&mut b).await,
        }
        settled().await;
        let sleeps = usize::from(event != "usb");
        assert_eq!(commands(&f), (1, sleeps, 0, 0), "{event}");
        if event != "quit" {
            quit(&mut b).await;
        }
    }
}

#[tokio::test]
async fn turn_off_after_the_last_app_ended_sends_nothing() {
    let f = fallback_fixture();
    let mut b = ready(&f).await;
    save_options(&mut b, true, false).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    close_all(&mut b).await;
    set_screen(&b, true).await;
    settled().await;
    assert!(b.views.borrow().screen_off.is_empty());
    quit(&mut b).await;
    assert_eq!(commands(&f), (0, 0, 0, 0));
}

#[tokio::test]
async fn a_second_app_opened_during_the_question_gives_one_sleep() {
    let f = wifi_fixture();
    set_group0(&f, true);
    two_apps(&f);
    let mut b = unwatched(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    during_the_question(&f).await;
    open_and_wait(&mut b, "com.example.b", 2).await;
    settled().await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn a_second_app_without_keep_active_during_the_question_means_no_sleep() {
    let f = wifi_fixture();
    set_group0(&f, true);
    two_apps(&f);
    let mut b = unwatched(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    during_the_question(&f).await;
    save_options(&mut b, false, true).await;
    open_and_wait(&mut b, "com.example.b", 2).await;
    settled().await;
    assert_eq!(commands(&f), (1, 0, 1, 0));
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 1, 1));
}

#[tokio::test]
async fn a_second_app_that_fails_during_the_question_leaves_one_sleep() {
    let mut f = wifi_fixture();
    set_group0(&f, true);
    two_apps(&f);
    let scrcpy = removable_scrcpy(&mut f);
    let mut b = unwatched(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_file(&f, "stream.started").await;
    during_the_question(&f).await;
    fs::remove_file(scrcpy).unwrap();
    open(&b, "com.example.b").await;
    until(&mut b, |v| problem(v).contains("Could not start scrcpy")).await;
    settled().await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn a_phone_that_slept_since_we_woke_it_is_left_to_its_user() {
    for (by_us, at_quit) in [(true, false), (true, true), (false, false), (false, true)] {
        let f = wifi_fixture();
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open(&b, "com.example.app").await;
        if by_us {
            wait_calls(&f, "KEYCODE_SLEEP", 1).await;
            until(&mut b, |v| v.asleep.contains(WIFI)).await;
        } else {
            // It fell asleep by itself before the check read it.
            until(&mut b, |v| !v.active.is_empty()).await;
            set_group0(&f, true);
            tokio::time::sleep(Duration::from_millis(3000)).await;
        }
        set_group0(&f, false);
        if !at_quit {
            close_all(&mut b).await;
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        quit(&mut b).await;
        let expected = (1, usize::from(by_us), 0, 0);
        assert_eq!(commands(&f), expected, "{by_us} {at_quit}");
    }
}

#[tokio::test]
async fn a_second_app_that_wakes_it_makes_it_ours_to_put_back() {
    let f = wifi_fixture();
    set_group0(&f, true);
    two_apps(&f);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    open_and_wait(&mut b, "com.example.b", 2).await;
    close_all(&mut b).await;
    wait_calls(&f, "KEYCODE_SLEEP", 2).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (2, 2, 0, 0));
}

#[tokio::test]
async fn turn_off_and_turn_on_by_hand() {
    for groups in [true, false] {
        let f = wifi_fixture();
        if !groups {
            f.set("appgroup.none", "yes");
        }
        let mut b = ready(&f).await;
        save_options(&mut b, true, false).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        wait_file(&f, "stream.started").await;
        settled().await;
        assert_eq!(commands(&f), (0, 0, 0, 0));
        set_screen(&b, true).await;
        if groups {
            // At once, without the start delay.
            tokio::time::timeout(
                Duration::from_millis(1200),
                wait_calls(&f, "KEYCODE_SLEEP", 1),
            )
            .await
            .expect("at once");
            until(&mut b, |v| v.asleep.contains(WIFI)).await;
        } else {
            until(&mut b, |v| v.screen_off.contains(WIFI)).await;
        }
        set_screen(&b, false).await;
        until(&mut b, |v| v.screen_on.contains(WIFI)).await;
        settled().await;
        let expected = if groups { (1, 1, 0, 0) } else { (0, 0, 1, 1) };
        assert_eq!(commands(&f), expected, "{groups}");
        quit(&mut b).await;
        assert_eq!(commands(&f), expected, "{groups}");
    }
}

#[tokio::test]
async fn turn_on_during_the_start_delay_cancels_the_sleep() {
    let f = wifi_fixture();
    set_group0(&f, true);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    set_screen(&b, false).await;
    settled().await;
    assert_eq!(commands(&f), (1, 0, 0, 0));
    quit(&mut b).await;
}

#[tokio::test]
async fn a_screen_woken_by_the_user_is_left_alone() {
    let f = wifi_fixture();
    set_group0(&f, true);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    set_group0(&f, false);
    until(&mut b, |v| v.screen_on.contains(WIFI)).await;
    settled().await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn nothing_is_sent_late_after_close_loss_usb_or_quit() {
    for event in ["close", "wifi lost", "usb", "quit"] {
        let f = wifi_fixture();
        set_group0(&f, true);
        f.set("hwid.192.168.1.5:5555", "HW1\n");
        let mut b = ready(&f).await;
        open(&b, "com.example.app").await;
        until(&mut b, |v| v.active.contains_key("HW1")).await;
        match event {
            "close" => {
                send(
                    &b,
                    Command::Stop {
                        phone_key: "HW1".into(),
                        package: "com.example.app".into(),
                    },
                )
                .await
            }
            "wifi lost" => {
                f.set("devices", "List of devices attached\n");
                send(&b, Command::Refresh).await;
            }
            "usb" => {
                f.set(
                    "devices",
                    "List of devices attached\nHW1 device model:Pixel\n",
                );
                send(&b, Command::Refresh).await;
            }
            _ => quit(&mut b).await,
        }
        settled().await;
        let sleeps = usize::from(event != "usb");
        assert_eq!(commands(&f), (1, sleeps, 0, 0), "{event}");
        if event != "quit" {
            quit(&mut b).await;
        }
    }
}

#[tokio::test]
async fn a_cancelled_launch_on_an_awake_phone_sends_nothing() {
    let f = wifi_fixture();
    f.set("power.delay", "2000");
    let mut b = ready(&f).await;
    open(&b, "com.example.app").await;
    wait_file(&f, "power.started").await;
    send(&b, Command::Refresh).await;
    settled().await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (0, 0, 0, 0));
}

#[tokio::test]
async fn a_second_app_wakes_the_sleeping_phone_and_sleeps_it_once_more() {
    let f = wifi_fixture();
    set_group0(&f, true);
    two_apps(&f);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    open_and_wait(&mut b, "com.example.b", 2).await;
    wait_calls(&f, "KEYCODE_SLEEP", 2).await;
    settled().await;
    close_all(&mut b).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (2, 2, 0, 0));
}

#[tokio::test]
async fn a_second_app_leaves_a_panel_that_is_off_alone() {
    let f = wifi_fixture();
    set_group0(&f, true);
    two_apps(&f);
    f.set("appgroup.none", "yes");
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    open_and_wait(&mut b, "com.example.b", 2).await;
    settled().await;
    assert_eq!(commands(&f), (1, 0, 1, 0));
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 1, 1));
}

#[tokio::test]
async fn two_phones_are_put_to_sleep_independently() {
    const OTHER: &str = "192.168.1.6:5555";
    let f = wifi_fixture();
    set_group0(&f, true);
    f.set("devices", &format!("{LISTED}{OTHER} device model:Other\n"));
    f.set(&format!("group0.{OTHER}"), "asleep");
    let mut b = f.start();
    until(&mut b, |v| v.devices.len() == 2).await;
    for serial in [WIFI, OTHER] {
        send(&b, Command::Select(serial.into())).await;
        until(&mut b, |v| {
            v.catalog_current && v.catalog.as_ref().is_some_and(|c| c.tag.serial == serial)
        })
        .await;
        open(&b, "com.example.app").await;
        until(&mut b, |v| v.active.contains_key(serial)).await;
    }
    settled().await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (2, 2, 0, 0));
    let slept: Vec<String> = calls_with(&f, "KEYCODE_SLEEP")
        .into_iter()
        .map(|a| a[1].clone())
        .collect();
    assert!(slept.contains(&WIFI.to_string()) && slept.contains(&OTHER.to_string()));
}

#[tokio::test]
async fn a_woken_phone_still_awake_at_the_end_sleeps_once() {
    for (unreadable, at_quit) in [(false, false), (false, true), (true, false), (true, true)] {
        let f = fallback_fixture();
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        until(&mut b, |v| v.screen_off.contains(WIFI)).await;
        if unreadable {
            f.set("power.fail", "yes");
        }
        if !at_quit {
            close_all(&mut b).await;
            wait_calls(&f, "KEYCODE_SLEEP", 1).await;
        }
        quit(&mut b).await;
        assert_eq!(commands(&f), (1, 1, 1, 1), "{unreadable} {at_quit}");
    }
}

#[tokio::test]
async fn a_failed_sleep_is_reported_and_not_retried() {
    let f = wifi_fixture();
    set_group0(&f, true);
    f.set("sleep.fail", "yes");
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    until(&mut b, |v| {
        problem(v).starts_with("Could not put the phone to sleep")
    })
    .await;
    settled().await;
    close_all(&mut b).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn without_keep_active_turn_off_is_one_power_off_and_no_sleep() {
    let f = wifi_fixture();
    let mut b = ready(&f).await;
    save_options(&mut b, false, true).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    settled().await;
    assert_eq!(commands(&f), (0, 0, 0, 0), "not woken: nothing by itself");
    set_screen(&b, true).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    assert_eq!(commands(&f), (0, 0, 1, 0));
    close_all(&mut b).await;
    wait_calls(&f, "power-reset", 1).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (0, 0, 1, 1));
}

#[tokio::test]
async fn how_the_app_was_started_decides_not_the_setting_now() {
    let f = wifi_fixture();
    let mut b = ready(&f).await;
    save_options(&mut b, true, false).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_file(&f, "stream.started").await;
    save_options(&mut b, false, false).await;
    set_screen(&b, true).await;
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (0, 1, 0, 0));
}

#[tokio::test]
async fn one_app_without_keep_active_means_no_sleep() {
    let f = wifi_fixture();
    two_apps(&f);
    let mut b = ready(&f).await;
    save_options(&mut b, false, false).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    save_options(&mut b, true, false).await;
    open_and_wait(&mut b, "com.example.b", 2).await;
    wait_calls(&f, "--serial", 2).await;
    set_screen(&b, true).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    settled().await;
    assert_eq!(commands(&f), (0, 0, 1, 0));
    quit(&mut b).await;
    assert_eq!(commands(&f), (0, 0, 1, 1));
}

#[tokio::test]
async fn one_of_something_is_said_in_the_singular() {
    let f = Fixture::new();
    two_apps(&f);
    let mut b = f.start();
    until(&mut b, |v| v.status == "2 apps").await;
    let mut draft = draft_from_settings(&DEFAULT_SETTINGS);
    draft.max_apps_per_phone = "1".into();
    send(&b, Command::Save(Box::new(draft))).await;
    until(&mut b, |v| v.saved_revision == 1).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    open(&b, "com.example.b").await;
    until(&mut b, |v| problem(v).contains("already has 1 app open")).await;
    f.set(
        "catalog",
        &format!("{}@@DONE {{\"count\":1}}\n", app_record("com.example.a")),
    );
    send(&b, Command::Refresh).await;
    until(&mut b, |v| v.status == "1 app").await;
    quit(&mut b).await;
}

// Phone Tray puts a phone to sleep by itself only if it woke it.

/// One Android 14 phone over Wi-Fi: scrcpy is what darkens its screen.
fn older_fixture() -> Fixture {
    let f = Fixture::new();
    f.set("devices", LISTED);
    f
}
fn dark_launches(f: &Fixture) -> usize {
    calls_with(f, "--turn-screen-off").len()
}
async fn close_and_quit(b: &mut Bridge, at_quit: bool) {
    if !at_quit {
        close_all(b).await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
    quit(b).await;
}

#[tokio::test]
async fn an_awake_phone_gets_no_command_at_all() {
    for (groups, at_quit) in [(true, false), (true, true), (false, false), (false, true)] {
        let f = wifi_fixture();
        two_apps(&f);
        if !groups {
            f.set("appgroup.none", "yes");
        }
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        settled().await;
        open_and_wait(&mut b, "com.example.b", 2).await;
        settled().await;
        assert_eq!(commands(&f), (0, 0, 0, 0), "{groups} {at_quit}");
        close_and_quit(&mut b, at_quit).await;
        assert_eq!(commands(&f), (0, 0, 0, 0), "{groups} {at_quit}");
    }
}

#[tokio::test]
async fn a_woken_phone_without_app_groups_is_darkened_then_put_back() {
    for at_quit in [false, true] {
        let f = fallback_fixture();
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        until(&mut b, |v| v.screen_off.contains(WIFI)).await;
        settled().await;
        assert_eq!(commands(&f), (1, 0, 1, 0), "{at_quit}");
        close_and_quit(&mut b, at_quit).await;
        assert_eq!(commands(&f), (1, 1, 1, 1), "{at_quit}");
        let calls = f.calls();
        assert!(
            position(&calls, "KEYCODE_SLEEP", 0) < position(&calls, "power-reset", 0),
            "sleep first, then the give-back"
        );
    }
}

#[tokio::test]
async fn a_second_app_wakes_a_phone_that_slept_by_itself() {
    let f = wifi_fixture();
    two_apps(&f);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    settled().await;
    set_group0(&f, true);
    open_and_wait(&mut b, "com.example.b", 2).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    settled().await;
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn a_second_app_before_the_check_still_gives_one_sleep() {
    let f = wifi_fixture();
    two_apps(&f);
    set_group0(&f, true);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    open_and_wait(&mut b, "com.example.b", 2).await;
    settled().await;
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn an_unreadable_answer_before_the_launch_is_not_a_wake_of_ours() {
    for at_quit in [false, true] {
        let f = wifi_fixture();
        f.set("power.fail_once", "yes");
        let mut b = unwatched(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        settled().await;
        close_and_quit(&mut b, at_quit).await;
        assert_eq!(commands(&f), (1, 0, 0, 0), "{at_quit}");
    }
}

#[tokio::test]
async fn without_an_automatic_check_the_phone_follows_its_own_timeout() {
    for usb in [true, false] {
        for (slept, at_quit) in [(true, false), (true, true), (false, false), (false, true)] {
            let f = fallback_fixture();
            let key = if usb { "phone1" } else { WIFI };
            if usb {
                f.set(
                    "devices",
                    "List of devices attached\nphone1 device model:Pixel\n",
                );
            }
            set_group0(&f, true);
            let mut b = ready(&f).await;
            if !usb {
                save_options(&mut b, true, false).await;
            }
            open(&b, "com.example.app").await;
            until(&mut b, |v| v.active.contains_key(key)).await;
            settled().await;
            if slept {
                // Its own timeout, then the user's power button, unseen.
                send(&b, Command::SetWindowOpen(false)).await;
                set_group0(&f, true);
                tokio::time::sleep(Duration::from_millis(500)).await;
                set_group0(&f, false);
            }
            if !at_quit {
                send(
                    &b,
                    Command::Stop {
                        phone_key: key.into(),
                        package: "com.example.app".into(),
                    },
                )
                .await;
                until(&mut b, |v| v.active.is_empty()).await;
                tokio::time::sleep(Duration::from_millis(1000)).await;
            }
            quit(&mut b).await;
            assert_eq!(commands(&f), (1, 0, 0, 0), "{usb} {slept} {at_quit}");
        }
    }
}

#[tokio::test]
async fn an_app_closed_before_its_check_still_puts_the_phone_back() {
    for at_quit in [false, true] {
        let f = wifi_fixture();
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        close_and_quit(&mut b, at_quit).await;
        assert_eq!(commands(&f), (1, 1, 0, 0), "{at_quit}");
    }
}

#[tokio::test]
async fn turn_on_during_the_delay_keeps_a_woken_phone_awake() {
    for at_quit in [false, true] {
        let f = wifi_fixture();
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        set_screen(&b, false).await;
        settled().await;
        close_and_quit(&mut b, at_quit).await;
        assert_eq!(commands(&f), (1, 0, 0, 0), "{at_quit}");
    }
}

#[tokio::test]
async fn turn_on_while_a_launch_wakes_the_phone_keeps_it_awake() {
    let f = wifi_fixture();
    two_apps(&f);
    set_group0(&f, true);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    let _ = fs::remove_file(f.root.join("wake.started"));
    f.set("wake.delay", "1000");
    open(&b, "com.example.b").await;
    wait_file(&f, "wake.started").await;
    set_screen(&b, false).await;
    settled().await;
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (2, 1, 0, 0));
}

#[tokio::test]
async fn turn_off_on_an_awake_phone_is_one_sleep() {
    let f = wifi_fixture();
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_file(&f, "stream.started").await;
    set_screen(&b, true).await;
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    settled().await;
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (0, 1, 0, 0));
}

#[tokio::test]
async fn a_failed_sleep_of_a_woken_phone_is_not_repeated_at_close() {
    for at_quit in [false, true] {
        let f = wifi_fixture();
        set_group0(&f, true);
        f.set("sleep.fail", "yes");
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        until(&mut b, |v| {
            problem(v).starts_with("Could not put the phone to sleep")
        })
        .await;
        close_and_quit(&mut b, at_quit).await;
        assert_eq!(commands(&f), (1, 1, 0, 0), "{at_quit}");
    }
}

#[tokio::test]
async fn a_sleep_already_sent_at_close_is_not_repeated_after_a_reopen() {
    let f = wifi_fixture();
    set_group0(&f, true);
    f.set("sleep.fail", "yes");
    f.set("sleep.delay", "1500");
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    send(&b, stop_app()).await;
    wait_file(&f, "sleep.started").await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    settled().await;
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn a_phone_read_as_asleep_by_the_poll_is_no_longer_ours() {
    let f = fallback_fixture();
    set_group0(&f, true);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    set_group0(&f, true);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    set_group0(&f, false);
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (1, 0, 1, 1));
}

#[tokio::test]
async fn older_android_darkens_only_a_phone_the_launch_woke() {
    for (asleep, at_quit) in [(true, false), (true, true), (false, false), (false, true)] {
        let f = older_fixture();
        set_group0(&f, asleep);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        settled().await;
        close_and_quit(&mut b, at_quit).await;
        let n = usize::from(asleep);
        assert_eq!(commands(&f), (n, n, 0, 0), "{asleep} {at_quit}");
        assert_eq!(dark_launches(&f), n, "{asleep} {at_quit}");
    }
}

#[tokio::test]
async fn a_woken_older_phone_that_nothing_darkens_follows_its_timeout() {
    // No `--turn-screen-off` in this scrcpy, or no answer from the probe.
    for (file, data) in [
        ("help", "--serial=serial --new-display[=WxH[/DPI]] --start-app=name --max-fps=fps --video-bit-rate=rate --video-codec=codec --no-power-on --no-clipboard-autosync --display-ime-policy=policy --window-title=text --no-audio --keep-active --video-buffer=ms"),
        ("displayhelp", ""),
    ] {
        let f = older_fixture();
        f.set(file, data);
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        settled().await;
        close_and_quit(&mut b, false).await;
        assert_eq!(commands(&f), (1, 0, 0, 0), "{file}");
        assert_eq!(dark_launches(&f), 0, "{file}");
    }
}

#[tokio::test]
async fn a_move_to_usb_before_the_check_leaves_the_phone_alone_at_close() {
    for at_quit in [false, true] {
        let f = wifi_fixture();
        f.set("hwid.192.168.1.5:5555", "HW1\n");
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open(&b, "com.example.app").await;
        until(&mut b, |v| v.active.contains_key("HW1")).await;
        f.set(
            "devices",
            "List of devices attached\nHW1 device model:Pixel\n",
        );
        send(&b, Command::Refresh).await;
        settled().await;
        if !at_quit {
            send(
                &b,
                Command::Stop {
                    phone_key: "HW1".into(),
                    package: "com.example.app".into(),
                },
            )
            .await;
            until(&mut b, |v| v.active.is_empty()).await;
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        quit(&mut b).await;
        assert_eq!(commands(&f), (1, 0, 0, 0), "{at_quit}");
    }
}

// A give-back that succeeded is not sent a second time by the task that
// replaced the one which sent it.

#[tokio::test]
async fn turn_on_pressed_again_while_it_runs_gives_the_screen_back_once() {
    for fail_first in [false, true] {
        let f = fallback_fixture();
        set_group0(&f, true);
        let mut b = streaming(&f).await;
        let _ = fs::remove_file(f.root.join("screen.started"));
        f.set("screen.delay", "1000");
        if fail_first {
            f.set("screen.fail_once", "yes");
        }
        set_screen(&b, false).await;
        wait_file(&f, "screen.started").await;
        set_screen(&b, false).await;
        until(&mut b, |v| !v.screen_off.contains(WIFI)).await;
        settled().await;
        quit(&mut b).await;
        assert_eq!(
            calls_with(&f, "power-reset").len(),
            1 + usize::from(fail_first),
            "{fail_first}"
        );
    }
}

#[tokio::test]
async fn an_owed_give_back_is_not_parked_under_an_app_that_darkens_nothing() {
    let f = fallback_fixture();
    two_apps(&f);
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_file(&f, "stream.started").await;
    set_screen(&b, true).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    f.set("screen.fail", "yes");
    set_screen(&b, false).await;
    until(&mut b, |v| {
        problem(v).starts_with("Could not switch the phone's screen on")
    })
    .await;
    fs::remove_file(f.root.join("screen.fail")).unwrap();
    open_and_wait(&mut b, "com.example.b", 2).await;
    until(&mut b, |v| !v.screen_off.contains(WIFI)).await;
    settled().await;
    assert_eq!(commands(&f), (0, 0, 1, 2));
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (0, 0, 1, 2));
}

#[tokio::test]
async fn a_check_still_waiting_when_the_phone_was_read_asleep_sends_nothing() {
    let f = wifi_fixture();
    set_group0(&f, true);
    // The check's first question finds no app group and waits to ask again.
    f.set("appgroup.delay", "60000");
    let mut b = ready(&f).await;
    open_and_wait(&mut b, "com.example.app", 1).await;
    asked_again(&f, 1).await;
    set_group0(&f, true);
    until(&mut b, |v| v.asleep.contains(WIFI)).await;
    set_group0(&f, false);
    settled().await;
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (1, 0, 0, 0));
}

#[tokio::test]
async fn an_app_that_darkens_nothing_leaves_a_dark_phone_ours() {
    for older in [false, true] {
        let f = if older {
            older_fixture()
        } else {
            fallback_fixture()
        };
        two_apps(&f);
        set_group0(&f, true);
        let mut b = ready(&f).await;
        open_and_wait(&mut b, "com.example.app", 1).await;
        if !older {
            until(&mut b, |v| v.screen_off.contains(WIFI)).await;
        }
        save_options(&mut b, true, false).await;
        open_and_wait(&mut b, "com.example.b", 2).await;
        settled().await;
        close_and_quit(&mut b, false).await;
        let expected = if older { (1, 1, 0, 0) } else { (1, 1, 1, 1) };
        assert_eq!(commands(&f), expected, "{older}");
    }
}

#[tokio::test]
async fn older_android_darkens_a_reopen_that_takes_over_our_unsent_sleep() {
    let mut f = older_fixture();
    set_group0(&f, true);
    let scrcpy = removable_scrcpy(&mut f);
    f.set("wake.delay", "1000");
    let mut b = ready(&f).await;
    open(&b, "com.example.app").await;
    wait_file(&f, "wake.started").await;
    // The launch starts nothing, and the restore's question is slow.
    fs::remove_file(&scrcpy).unwrap();
    let _ = fs::remove_file(f.root.join("power.started"));
    f.set("power.delay", "3000");
    until(&mut b, |v| problem(v).contains("Could not start scrcpy")).await;
    wait_file(&f, "power.started").await;
    fs::remove_file(f.root.join("power.delay")).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fake-phone-tool"), &scrcpy).unwrap();
    open_and_wait(&mut b, "com.example.app", 1).await;
    wait_file(&f, "stream.started").await;
    assert_eq!(dark_launches(&f), 1);
    settled().await;
    close_and_quit(&mut b, false).await;
    assert_eq!(commands(&f), (1, 1, 0, 0));
}

#[tokio::test]
async fn a_move_to_usb_during_the_power_off_keeps_the_phone_ours() {
    let f = fallback_fixture();
    f.set("hwid.192.168.1.5:5555", "HW1\n");
    set_group0(&f, true);
    f.set("screen.delay", "1200");
    let mut b = ready(&f).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    f.set(
        "devices",
        "List of devices attached\nHW1 device model:Pixel\n",
    );
    send(&b, Command::Refresh).await;
    wait_calls(&f, "power-reset", 1).await;
    settled().await;
    send(
        &b,
        Command::Stop {
            phone_key: "HW1".into(),
            package: "com.example.app".into(),
        },
    )
    .await;
    until(&mut b, |v| v.active.is_empty()).await;
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    quit(&mut b).await;
    assert_eq!(commands(&f), (1, 1, 1, 1));
}
