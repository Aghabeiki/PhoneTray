use phone_tray::{
    coordinator::{self, About, Bridge, Command, PairingStatus, Programs, ScreenChange, View},
    model::*,
    picker::settings_form::draft_from_settings,
};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
#[path = "support/scratch.rs"]
mod scratch_guard;
use scratch_guard::Scratch;

struct Fixture {
    _scratch: Scratch,
    root: PathBuf,
    paths: AppPaths,
    programs: Programs,
}
impl Fixture {
    fn new() -> Self {
        let scratch = Scratch::new("coordinator");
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
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;

    // First app: the phone is woken before scrcpy starts, then its screen off.
    open(&b, "com.example.a").await;
    until(&mut b, |v| v.screen_off.contains("192.168.1.5:5555")).await;
    let calls = f.calls();
    let wake = calls
        .iter()
        .position(|a| a.iter().any(|s| s == "KEYCODE_WAKEUP"))
        .expect("woken");
    let stream = calls
        .iter()
        .position(|a| a.iter().any(|s| s.starts_with("--new-display=")))
        .expect("streamed");
    assert!(wake < stream, "wake before the stream starts");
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
    assert!(
        calls_with(&f, "KEYCODE_SLEEP").is_empty(),
        "it was awake: stays awake"
    );

    // By hand from the picker.
    send(
        &b,
        Command::SetPhoneScreen {
            phone_key: "192.168.1.5:5555".into(),
            off: true,
        },
    )
    .await;
    until(&mut b, |v| v.screen_off.contains("192.168.1.5:5555")).await;
    // Quit gives it back.
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "power-reset").len(), 2);
}
#[tokio::test]
async fn older_android_uses_scrcpy_for_the_first_app_only() {
    let f = Fixture::new();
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
    f.set("wakefulness", "  mWakefulness=Dozing\n");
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
    until(&mut b, |v| v.screen_off.contains("192.168.1.5:5555")).await;
    // The phone is awake now (woken, kept awake); that must not count.
    f.set("wakefulness", "  mWakefulness=Awake\n");
    open(&b, "com.example.b").await;
    until(&mut b, |v| {
        v.active
            .get("192.168.1.5:5555")
            .is_some_and(|a| a.len() == 2)
    })
    .await;
    assert_eq!(
        calls_with(&f, "dumpsys power | grep -m1 mWakefulness=").len(),
        1,
        "first app only"
    );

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
    f.set("wakefulness", "  mWakefulness=Asleep\n");
    open(&b, "com.example.a").await;
    until(&mut b, |v| v.screen_off.contains("192.168.1.5:5555")).await;
    quit(&mut b).await;
    assert_eq!(calls_with(&f, "KEYCODE_SLEEP").len(), 2);
    assert_eq!(calls_with(&f, "power-reset").len(), 2);
}
#[tokio::test]
async fn screen_off_waits_for_the_wake_and_is_cancelled_by_a_quick_close() {
    let f = Fixture::new();
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\n",
    );
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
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
    f.set(
        "devices",
        "List of devices attached\n192.168.1.5:5555 device model:Pixel\n",
    );
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    f.set("hwid.192.168.1.5:5555", "HW1\n");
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
    // Android 15+ and asleep before: woken, kept running, never switched off,
    // and put back to sleep when its last app closes.
    f.set(
        "displayhelp",
        "  power-reset DISPLAY_ID\n  power-off DISPLAY_ID\n",
    );
    f.set("wakefulness", "  mWakefulness=Dozing\n");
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
    wait_calls(&f, "KEYCODE_SLEEP", 1).await;
    quit(&mut b).await;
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
async fn close_between_the_two_switch_offs_gives_the_screen_back() {
    let f = wifi_fixture();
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
    assert_eq!(
        calls_with(&f, "power-off").len(),
        1,
        "cancelled by the close"
    );
    quit(&mut b).await;
}

#[tokio::test]
async fn quit_between_the_two_switch_offs_gives_the_screen_back() {
    let f = wifi_fixture();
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
    let f = wifi_fixture();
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
    let f = wifi_fixture();
    f.set("wakefulness", "  mWakefulness=Asleep\n");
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
    let mut f = wifi_fixture();
    f.set("wakefulness", "  mWakefulness=Asleep\n");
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
    let f = wifi_fixture();
    f.set("wakefulness", "  mWakefulness=Asleep\n");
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
        let f = wifi_fixture();
        f.set("wakefulness", "  mWakefulness=Asleep\n");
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
    let mut f = wifi_fixture();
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
    let f = wifi_fixture();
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
    let f = wifi_fixture();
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
    let f = wifi_fixture();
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
    let f = wifi_fixture();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 2).await;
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
    let f = wifi_fixture();
    f.set("wakefulness", "  mWakefulness=Asleep\n");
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
    let f = wifi_fixture();
    f.set("wakefulness", "  mWakefulness=Asleep\n");
    f.set("sleep.delay", "800");
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    send(&b, stop_app()).await;
    wait_file(&f, "sleep.started").await;
    // The phone still says awake: the sleep has not arrived yet.
    f.set("wakefulness", "  mWakefulness=Awake\n");
    open(&b, "com.example.app").await;
    until(&mut b, |v| !v.active.is_empty()).await;
    send(&b, stop_app()).await;
    wait_calls(&f, "KEYCODE_SLEEP", 2).await;
    quit(&mut b).await;
}

#[tokio::test]
async fn an_offline_wifi_connection_is_not_used_to_give_the_screen_back() {
    for at_quit in [false, true] {
        let f = wifi_fixture();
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
    let mut f = wifi_fixture();
    two_apps(&f);
    f.set("hwid.192.168.1.5:5555", "HW1\n");
    let scrcpy = removable_scrcpy(&mut f);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 2).await;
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
    let f = wifi_fixture();
    f.set("wakefulness", "  mWakefulness=Asleep\n");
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
    let f = wifi_fixture();
    two_apps(&f);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 2).await;
    until(&mut b, |v| v.screen_off.contains(WIFI)).await;
    f.set("screen.fail", "yes");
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
    let f = wifi_fixture();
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
    let mut f = wifi_fixture();
    two_apps(&f);
    f.set("wakefulness", "  mWakefulness=Asleep\n");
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
async fn a_woken_phone_goes_back_to_sleep_whatever_the_screen_setting() {
    for save_mid_stream in [false, true] {
        let f = wifi_fixture();
        f.set("wakefulness", "  mWakefulness=Asleep\n");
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
        wait_calls(&f, "KEYCODE_SLEEP", 1).await;
        quit(&mut b).await;
    }
}

#[tokio::test]
async fn a_new_stream_that_leaves_the_screen_alone_gives_it_back_at_once() {
    let f = wifi_fixture();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 2).await;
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
    assert_eq!(calls_with(&f, "power-reset").len(), 2);
    quit(&mut b).await;
}

#[tokio::test]
async fn quit_during_a_slow_sleep_gives_the_screen_back_after_it() {
    let f = wifi_fixture();
    f.set("wakefulness", "  mWakefulness=Asleep\n");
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
    let f = wifi_fixture();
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
    let f = wifi_fixture();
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
    let f = wifi_fixture();
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 2).await;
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
