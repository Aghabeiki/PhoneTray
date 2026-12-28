//! Updates, offline: `curl`, `xdg-open` and `notify-send` are the fake tool,
//! the "release" is an archive made here, and the installed program and its
//! installer live in the scratch folder. The real `tar` unpacks it.

use super::*;
use phone_tray::{
    coordinator::{UpdatePrograms, UpdateStep},
    process_group,
    startup::{acquire_singleton_lock, LockOutcome},
    update::{
        install::{self, ManagedInstall, PendingUpdate},
        sha256, State,
    },
};
use std::{os::unix::fs::PermissionsExt, path::Path};

const NEW: &str = "99.0.0";
const PAGE: &str = "https://github.com/Aghabeiki/PhoneTray/releases/tag/v99.0.0";

fn name(version: &str) -> String {
    format!("PhoneTray-{version}-x86_64-linux")
}

/// An installer that records how it was run, and whether Phone Tray's lock
/// was free, in the scratch folder.
fn installer(root: &Path, ending: &str) -> String {
    let root = root.display();
    format!(
        "#!/bin/sh\n\
         printf 'args=%s\\n' \"$*\" > '{root}/installed.log'\n\
         if flock -n '{root}/cache/phone-tray.lock' true; then\n\
           echo lock=free >> '{root}/installed.log'\n\
         else echo lock=held >> '{root}/installed.log'; fi\n\
         {ending}\n"
    )
}

/// `tar` the folder `root/build/<folder>` into what `curl` serves, with its
/// checksum and GitHub's answer about it.
fn publish(f: &Fixture, version: &str) {
    let folder = name(version);
    let archive = f.root.join(format!("web.{folder}.tar.gz"));
    let status = std::process::Command::new("tar")
        .arg("-C")
        .arg(f.root.join("build"))
        .arg("-czf")
        .arg(&archive)
        .arg(&folder)
        .status()
        .unwrap();
    assert!(status.success());
    let digest = sha256::hex_of(fs::File::open(&archive).unwrap()).unwrap();
    f.set(
        &format!("web.{folder}.tar.gz.sha256"),
        &format!("{digest}  {folder}.tar.gz\n"),
    );
    answer(f, version);
}

fn answer(f: &Fixture, version: &str) {
    let archive = format!("{}.tar.gz", name(version));
    let base = "https://github.com/Aghabeiki/PhoneTray/releases";
    let asset = |file: &str| {
        format!(r#"{{"name":"{file}","browser_download_url":"{base}/download/v{version}/{file}"}}"#)
    };
    f.set(
        "web.latest",
        &format!(
            r#"{{"tag_name":"v{version}","html_url":"{base}/tag/v{version}","assets":[{},{}]}}"#,
            asset(&archive),
            asset(&format!("{archive}.sha256"))
        ),
    );
}

/// The release folder, its `SHA256SUMS` and what GitHub serves.
fn release(f: &Fixture, version: &str, installer_ending: &str) {
    let folder = f.root.join("build").join(name(version));
    fs::create_dir_all(&folder).unwrap();
    let mut sums = String::new();
    for (file, text) in [
        ("phone-tray", "the new program".to_owned()),
        ("install.sh", installer(&f.root, installer_ending)),
    ] {
        fs::write(folder.join(file), &text).unwrap();
        fs::set_permissions(folder.join(file), fs::Permissions::from_mode(0o755)).unwrap();
        sums += &format!("{}  {file}\n", sha256::hex_of(text.as_bytes()).unwrap());
    }
    fs::write(folder.join("SHA256SUMS"), sums).unwrap();
    publish(f, version);
}

fn programs(f: &Fixture, managed: bool) -> UpdatePrograms {
    let tool = |name: &str| {
        let path = f.root.join(name);
        if fs::symlink_metadata(&path).is_err() {
            std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fake-phone-tool"), &path).unwrap();
        }
        path
    };
    UpdatePrograms {
        curl: tool("curl"),
        tar: "tar".into(),
        xdg_open: tool("xdg-open"),
        notify_send: tool("notify-send"),
        api_url: "https://api.invalid/latest".into(),
        managed: managed.then(|| ManagedInstall {
            bin: f.root.join("home/phone-tray"),
            autostart_file: f.root.join("home/autostart.desktop"),
        }),
        first_check_after: Duration::from_millis(50),
        check_every: Duration::from_secs(24 * 60 * 60),
    }
}

/// The plain fixture with an updater and a newer release to find.
fn updating(mut f: Fixture, managed: bool) -> Fixture {
    f.programs.update = Some(programs(&f, managed));
    release(&f, NEW, "exit 0");
    f
}

fn update_calls(f: &Fixture, tool: &str) -> Vec<Vec<String>> {
    fs::read_to_string(f.root.join("updates"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        .filter(|call| call[0] == tool)
        .collect()
}

fn downloads(f: &Fixture) -> usize {
    update_calls(f, "curl")
        .iter()
        .filter(|c| c.last().unwrap().contains("/releases/download/"))
        .count()
}

async fn found(b: &mut Bridge) -> Arc<View> {
    until(b, |v| v.update.available.is_some()).await
}

fn update_problem(view: &View) -> &str {
    view.problems
        .get(&About::Update)
        .map_or("", |p| p.text.as_str())
}

/// Wait for the coordinator to stop for the update.
async fn handed_over(b: &mut Bridge) -> PendingUpdate {
    let view = until(b, |v| v.stopped).await;
    view.pending_update.clone().expect("an update to install")
}

#[tokio::test]
async fn a_check_only_tells_and_tells_once() {
    let f = updating(Fixture::new(), true);
    let mut b = f.start();
    let v = found(&mut b).await;
    let available = v.update.available.clone().unwrap();
    assert_eq!(
        (available.version.as_str(), available.can_install),
        (NEW, true)
    );
    wait_file(&f, "updates").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(update_calls(&f, "notify-send").len(), 1);
    assert_eq!(downloads(&f), 0, "nothing is downloaded unasked");
    assert_eq!(b.views.borrow().update.step, UpdateStep::Idle);
    assert_eq!(b.views.borrow().pending_update, None);
    assert!(!f.paths.cache_dir.join("update-staging").exists());
    let notice = &update_calls(&f, "notify-send")[0];
    assert!(notice.iter().any(|a| a.contains("v99.0.0")), "{notice:?}");
    quit(&mut b).await;

    // After a restart within a day: still shown, not asked or told again.
    let mut b = f.start();
    found(&mut b).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(update_calls(&f, "curl").len(), 1);
    assert_eq!(update_calls(&f, "notify-send").len(), 1);

    // Asked by hand: asked again at once.
    send(&b, Command::CheckForUpdates).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while update_calls(&f, "curl").len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    until(&mut b, |v| !v.update.checking).await;
    assert_eq!(update_calls(&f, "notify-send").len(), 1);
    quit(&mut b).await;
}

#[tokio::test]
async fn it_checks_again_after_the_interval() {
    let mut f = updating(Fixture::new(), true);
    f.programs.update.as_mut().unwrap().check_every = Duration::from_millis(300);
    let mut b = f.start();
    found(&mut b).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let checks = update_calls(&f, "curl").len();
    assert!((3..=7).contains(&checks), "{checks}");
    assert_eq!(update_calls(&f, "notify-send").len(), 1);
    quit(&mut b).await;
}

#[tokio::test]
async fn with_checks_off_only_a_manual_one_runs() {
    let f = updating(Fixture::new(), true);
    fs::create_dir_all(f.paths.config_file.parent().unwrap()).unwrap();
    let settings = Settings {
        check_for_updates: false,
        ..DEFAULT_SETTINGS
    };
    fs::write(
        &f.paths.config_file,
        phone_tray::storage::settings_store::settings_to_toml(&settings),
    )
    .unwrap();
    let mut b = f.start();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(update_calls(&f, "curl").is_empty());
    send(&b, Command::CheckForUpdates).await;
    found(&mut b).await;
    assert_eq!(update_calls(&f, "curl").len(), 1);
    assert!(update_calls(&f, "notify-send").is_empty());
    quit(&mut b).await;
}

#[tokio::test]
async fn an_old_or_equal_release_is_not_an_update() {
    for version in [env!("CARGO_PKG_VERSION"), "0.9.0"] {
        let f = updating(Fixture::new(), true);
        answer(&f, version);
        let mut b = f.start();
        let v = until(&mut b, |v| v.update.checked).await;
        assert_eq!(v.update.available, None, "{version}");
        assert!(update_calls(&f, "notify-send").is_empty());
        quit(&mut b).await;
    }
}

#[tokio::test]
async fn a_remembered_release_that_is_now_installed_is_forgotten() {
    let f = updating(Fixture::new(), true);
    let current = env!("CARGO_PKG_VERSION");
    fs::create_dir_all(&f.paths.cache_dir).unwrap();
    let base = "https://github.com/Aghabeiki/PhoneTray/releases";
    let path = f.paths.cache_dir.join("update-state.json");
    // Checked just now, so nothing asks GitHub again.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    fs::write(
        &path,
        format!(
            r#"{{"last_checked_ms":{now},"latest":{{"version":"{current}","page_url":"{base}/tag/v{current}","assets":null}}}}"#
        ),
    )
    .unwrap();
    let mut b = f.start();
    let v = until(&mut b, |v| v.update.checked).await;
    assert_eq!(v.update.available, None);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("\"latest\":null"));
    quit(&mut b).await;
    assert!(update_calls(&f, "curl").is_empty());
}

#[tokio::test]
async fn a_missing_browser_opener_is_reported() {
    let mut f = updating(Fixture::new(), false);
    f.programs.update.as_mut().unwrap().xdg_open = f.root.join("no-such-xdg-open");
    let mut b = f.start();
    found(&mut b).await;
    send(&b, Command::OpenReleasePage).await;
    let v = until(&mut b, |v| !update_problem(v).is_empty()).await;
    assert!(update_problem(&v).contains(PAGE));
    quit(&mut b).await;
}

#[tokio::test]
async fn a_failed_check_says_so_only_when_asked() {
    let f = updating(Fixture::new(), true);
    f.set("curl.fail", "yes");
    let mut b = f.start();
    wait_file(&f, "updates").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let v = b.views.borrow().clone();
    assert_eq!(v.update.check_error, None);
    assert_eq!(update_problem(&v), "");
    assert_eq!(update_calls(&f, "curl").len(), 1, "not hammered");
    send(&b, Command::CheckForUpdates).await;
    let v = until(&mut b, |v| v.update.check_error.is_some()).await;
    assert!(v.update.check_error.as_ref().unwrap().contains("GitHub"));
    assert!(!v.update.checked);
    fs::remove_file(f.root.join("curl.fail")).unwrap();
    send(&b, Command::CheckForUpdates).await;
    let v = found(&mut b).await;
    assert_eq!(v.update.check_error, None);
    quit(&mut b).await;
}

#[tokio::test]
async fn dismissing_hides_that_version_across_restarts_but_not_a_newer_one() {
    let f = updating(Fixture::new(), true);
    let mut b = f.start();
    found(&mut b).await;
    send(&b, Command::DismissUpdate).await;
    let v = until(&mut b, |v| v.update.dismissed).await;
    assert!(v.update.available.is_some(), "Settings still shows it");
    quit(&mut b).await;

    let mut b = f.start();
    assert!(found(&mut b).await.update.dismissed);
    // A manual check that finds it brings the banner back.
    send(&b, Command::CheckForUpdates).await;
    until(&mut b, |v| !v.update.dismissed).await;
    send(&b, Command::DismissUpdate).await;
    until(&mut b, |v| v.update.dismissed).await;
    quit(&mut b).await;

    // The next automatic check finds a newer one.
    answer(&f, "99.1.0");
    let mut state = State::load(&f.paths.cache_dir);
    state.last_checked_ms = 1;
    state.save(&f.paths.cache_dir);
    let mut b = f.start();
    let v = until(&mut b, |v| {
        v.update
            .available
            .as_ref()
            .is_some_and(|a| a.version == "99.1.0")
    })
    .await;
    assert!(!v.update.dismissed);
    quit(&mut b).await;
}

#[tokio::test]
async fn a_bad_download_is_cleared_away_and_reported() {
    type Break = fn(&Fixture);
    let cases: [(&str, Break); 6] = [
        ("Could not reach GitHub", |f| {
            fs::remove_file(f.root.join(format!("web.{}.tar.gz", name(NEW)))).unwrap()
        }),
        ("does not match its checksum", |f| {
            f.set(&format!("web.{}.tar.gz", name(NEW)), "something else")
        }),
        ("checksum file is not valid", |f| {
            f.set(&format!("web.{}.tar.gz.sha256", name(NEW)), "<html>")
        }),
        ("something unexpected", |f| {
            std::os::unix::fs::symlink(
                "/etc/passwd",
                f.root.join("build").join(name(NEW)).join("x"),
            )
            .unwrap();
            publish(f, NEW);
        }),
        ("does not match its checksum", |f| {
            fs::write(
                f.root.join("build").join(name(NEW)).join("phone-tray"),
                "other",
            )
            .unwrap();
            publish(f, NEW);
        }),
        ("unpacked", |f| {
            let file = format!("{}.tar.gz", name(NEW));
            f.set(&format!("web.{file}"), "not an archive");
            let digest = sha256::hex_of("not an archive".as_bytes()).unwrap();
            f.set(
                &format!("web.{file}.sha256"),
                &format!("{digest}  {file}\n"),
            );
        }),
    ];
    for (expected, spoil) in cases {
        let f = updating(Fixture::new(), true);
        spoil(&f);
        let mut b = f.start();
        found(&mut b).await;
        send(&b, Command::InstallUpdate).await;
        let v = until(&mut b, |v| !update_problem(v).is_empty()).await;
        assert!(update_problem(&v).contains(expected), "{expected}: {v:?}");
        assert_eq!(v.update.step, UpdateStep::Idle, "{expected}");
        assert!(v.pending_update.is_none() && !v.stopped, "{expected}");
        assert!(
            !f.paths.cache_dir.join("update-staging").exists(),
            "{expected}"
        );
        assert!(!f.root.join("installed.log").exists(), "{expected}");
        quit(&mut b).await;
    }
}

/// Run the hand-over as `main` does, with the lock held until then and `exec`
/// replaced by a note of what would have been started.
fn hand_over(f: &Fixture, pending: &PendingUpdate) -> PathBuf {
    let lock = f.paths.cache_dir.join("phone-tray.lock");
    let LockOutcome::Acquired(lock) = acquire_singleton_lock(&lock).unwrap() else {
        panic!("locked")
    };
    let mut started = PathBuf::new();
    let pending = pending.clone();
    let cache = f.paths.cache_dir.clone();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            install::hand_off(lock, &pending, &cache, |program| {
                started = program.to_path_buf();
                std::io::Error::other("not replaced in a test")
            })
        });
    });
    started
}

#[tokio::test]
async fn one_click_gives_the_phone_back_then_installs_and_restarts() {
    let f = updating(fallback_fixture(), true);
    // Phone Tray woke it and switched its screen off: both are owed.
    set_group0(&f, true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    found(&mut b).await;
    open(&b, "com.example.app").await;
    wait_calls(&f, "power-off", 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    fs::create_dir_all(f.root.join("home")).unwrap();
    f.set("home/autostart.desktop", "[Desktop Entry]\nExec=x\n");
    send(&b, Command::InstallUpdate).await;
    let pending = handed_over(&mut b).await;
    // Stopped as Quit stops: the app closed and the screen given back.
    assert!(!calls_with(&f, "power-reset").is_empty(), "panel left off");
    assert!(b.views.borrow().active.is_empty());
    assert!(!f.root.join("installed.log").exists(), "not before main");
    assert_eq!(pending.version, NEW);
    assert!(!pending.no_autostart);
    assert!(pending.staged_dir.join("install.sh").is_file());

    let started = hand_over(&f, &pending);
    assert_eq!(started, f.root.join("home/phone-tray"));
    let log = fs::read_to_string(f.root.join("installed.log")).unwrap();
    assert_eq!(log, "args=\nlock=free\n");
    assert!(!f.paths.cache_dir.join("update-staging").exists());
    assert_eq!(install::take_error(&f.paths.cache_dir), None);
}

#[tokio::test]
async fn autostart_stays_off_and_a_failed_installer_is_shown_at_the_next_start() {
    let f = updating(Fixture::new(), true);
    release(
        &f,
        NEW,
        "printf '\\033[1;33mWarning:\\033[0m No space left\\n' >&2; exit 1",
    );
    let mut b = f.start();
    found(&mut b).await;
    // No autostart entry: the user does not start it at login.
    send(&b, Command::InstallUpdate).await;
    let pending = handed_over(&mut b).await;
    assert!(pending.no_autostart);
    let started = hand_over(&f, &pending);
    // The program is started again even so: the old one is untouched.
    assert_eq!(started, f.root.join("home/phone-tray"));
    let log = fs::read_to_string(f.root.join("installed.log")).unwrap();
    assert_eq!(log, "args=--no-autostart\nlock=free\n");
    assert!(!f.paths.cache_dir.join("update-staging").exists());

    let mut b = f.start();
    let v = until(&mut b, |v| !update_problem(v).is_empty()).await;
    assert_eq!(
        update_problem(&v),
        "Version 99.0.0 could not be installed. Warning: No space left"
    );
    assert!(!f.paths.cache_dir.join("update-error.txt").exists());
    quit(&mut b).await;
}

#[tokio::test]
async fn quitting_during_a_download_leaves_nothing_behind() {
    let f = updating(Fixture::new(), true);
    let mut b = f.start();
    found(&mut b).await;
    f.set("curl.delay", "20000");
    send(&b, Command::InstallUpdate).await;
    until(&mut b, |v| v.update.step == UpdateStep::Downloading).await;
    quit(&mut b).await;
    assert_eq!(b.views.borrow().pending_update, None);
    assert!(!f.paths.cache_dir.join("update-staging").exists());
}

#[tokio::test]
async fn no_app_opens_while_an_update_is_under_way() {
    let f = updating(Fixture::new(), true);
    let mut b = f.start();
    until(&mut b, |v| v.catalog_current).await;
    found(&mut b).await;
    f.set("curl.delay", "3000");
    send(&b, Command::InstallUpdate).await;
    until(&mut b, |v| v.update.step == UpdateStep::Downloading).await;
    open(&b, "com.example.app").await;
    until(&mut b, |v| problem(v).contains("is updating")).await;
    assert!(b.views.borrow().active.is_empty());
    quit(&mut b).await;
}

#[tokio::test]
async fn an_unmanaged_install_only_opens_the_release_page() {
    let f = updating(Fixture::new(), false);
    let mut b = f.start();
    let v = found(&mut b).await;
    assert!(!v.update.available.as_ref().unwrap().can_install);
    send(&b, Command::InstallUpdate).await;
    send(&b, Command::OpenReleasePage).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while update_calls(&f, "xdg-open").is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(update_calls(&f, "xdg-open"), [["xdg-open", PAGE]]);
    assert_eq!(downloads(&f), 0);
    assert_eq!(b.views.borrow().update.step, UpdateStep::Idle);

    f.set("xdg-open.fail", "yes");
    send(&b, Command::OpenReleasePage).await;
    let v = until(&mut b, |v| !update_problem(v).is_empty()).await;
    assert!(update_problem(&v).contains(PAGE));
    quit(&mut b).await;
}

#[tokio::test]
async fn the_opener_is_not_killed_when_phone_tray_stops() {
    // `xdg-open` may become the browser: it must outlive the call.
    let f = Fixture::new();
    let opener = programs(&f, false).xdg_open;
    f.set("xdg-open.delay", "800");
    process_group::run_detached(opener.as_os_str(), &[], Duration::from_millis(100))
        .await
        .unwrap();
    assert!(!f.root.join("xdg-open.done").exists(), "returned early");
    wait_file(&f, "xdg-open.done").await;
}

#[tokio::test]
async fn a_check_that_ends_during_an_install_changes_nothing() {
    let f = updating(Fixture::new(), true);
    let mut b = f.start();
    found(&mut b).await;
    // A slow check whose answer no longer has the release.
    f.set("curl.delay", "1500");
    send(&b, Command::CheckForUpdates).await;
    wait_curl(&f, 2).await;
    f.set("web.latest", "{\"tag_name\":\"v0.0.1\",\"html_url\":\"https://github.com/Aghabeiki/PhoneTray/releases/tag/v0.0.1\"}");
    f.set("curl.delay", "6000");
    send(&b, Command::InstallUpdate).await;
    until(&mut b, |v| v.update.step == UpdateStep::Downloading).await;
    let v = until(&mut b, |v| !v.update.checking).await;
    assert_eq!(v.update.step, UpdateStep::Downloading);
    assert_eq!(v.update.available.as_ref().unwrap().version, NEW);
    assert_eq!(State::load(&f.paths.cache_dir).dismissed_version, None);
    quit(&mut b).await;
}

#[tokio::test]
async fn check_now_clears_an_old_update_error() {
    let f = updating(Fixture::new(), false);
    fs::create_dir_all(&f.paths.cache_dir).unwrap();
    fs::write(f.paths.cache_dir.join("update-error.txt"), "It broke.").unwrap();
    let mut b = f.start();
    let v = until(&mut b, |v| !update_problem(v).is_empty()).await;
    assert_eq!(update_problem(&v), "It broke.");
    send(&b, Command::CheckForUpdates).await;
    until(&mut b, |v| update_problem(v).is_empty()).await;
    quit(&mut b).await;
}

async fn wait_curl(f: &Fixture, count: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while update_calls(f, "curl").len() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
