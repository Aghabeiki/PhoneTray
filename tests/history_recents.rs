//! Launch history: recents ordering, per-identity bounds, catalog split and
//! JSON persistence (including corruption handling).
//!
//! Every persistence test uses a unique temp directory under the system temp
//! dir and an explicit [`AppPaths`], so nothing here touches the real `$HOME`,
//! config, state or cache locations.

use std::path::Path;

use phone_tray::model::{
    AppEntry, AppPaths, History, HistoryEntry, Orientation, StorageWarning, UserId,
    HISTORY_PER_IDENTITY_MAX, RECENTS_VISIBLE_MAX,
};
use phone_tray::storage::history::{load_history, save_history, split_apps};

// ───────────────────────────── helpers ─────────────────────────────

#[path = "support/scratch.rs"]
mod scratch_guard;
use scratch_guard::Scratch;

fn scratch() -> Scratch {
    Scratch::new("history_recents")
}

fn paths_in(dir: &Path) -> AppPaths {
    AppPaths {
        config_file: dir.join("config.toml"),
        history_file: dir.join("state").join("phone-tray").join("history.json"),
        cache_dir: dir.join("cache"),
    }
}

fn entry(serial: &str, user: u32, package: &str, at: u64) -> HistoryEntry {
    HistoryEntry {
        serial: serial.to_string(),
        user: UserId(user),
        package: package.to_string(),
        launched_at_ms: at,
    }
}

fn app(package: &str, label: &str) -> AppEntry {
    AppEntry {
        package: package.to_string(),
        label: label.to_string(),
        version_code: 1,
        last_update_time: 0,
        icon_png: None,
        orientation: Orientation::Any,
        target_sdk: 0,
        is_game: false,
    }
}

const SERIAL: &str = "ABC12345";

// ───────────────────────────── recents ─────────────────────────────

#[test]
fn recents_newest_first() {
    let mut h = History::default();
    h.record_launch(entry(SERIAL, 0, "com.a.one", 100));
    h.record_launch(entry(SERIAL, 0, "com.a.two", 200));
    h.record_launch(entry(SERIAL, 0, "com.a.three", 300));

    let recents = h.recents(SERIAL, UserId(0), 10);
    let packages: Vec<&str> = recents.iter().map(|e| e.package.as_str()).collect();
    assert_eq!(packages, vec!["com.a.three", "com.a.two", "com.a.one"]);
}

#[test]
fn relaunch_moves_to_front() {
    let mut h = History::default();
    h.record_launch(entry(SERIAL, 0, "com.a.one", 100));
    h.record_launch(entry(SERIAL, 0, "com.a.two", 200));
    h.record_launch(entry(SERIAL, 0, "com.a.three", 300));
    // Relaunch the oldest; it must move to the front with no duplicate.
    h.record_launch(entry(SERIAL, 0, "com.a.one", 400));

    let recents = h.recents(SERIAL, UserId(0), 10);
    let packages: Vec<&str> = recents.iter().map(|e| e.package.as_str()).collect();
    assert_eq!(packages, vec!["com.a.one", "com.a.three", "com.a.two"]);
    // No duplicate entry for the relaunched package.
    let count = h
        .entries
        .iter()
        .filter(|e| e.package == "com.a.one")
        .count();
    assert_eq!(count, 1);
}

#[test]
fn bounded_20_per_identity() {
    let mut h = History::default();
    for i in 0..25u64 {
        h.record_launch(entry(SERIAL, 0, &format!("com.app.n{i:02}"), 1000 + i));
    }
    let identity: Vec<&HistoryEntry> = h
        .entries
        .iter()
        .filter(|e| e.serial == SERIAL && e.user == UserId(0))
        .collect();
    assert_eq!(identity.len(), HISTORY_PER_IDENTITY_MAX);
    assert_eq!(HISTORY_PER_IDENTITY_MAX, 20);

    // The five oldest (n00..n04) are dropped; the newest (n24) is kept.
    let packages: Vec<&str> = h.entries.iter().map(|e| e.package.as_str()).collect();
    assert!(packages.contains(&"com.app.n24"));
    assert!(packages.contains(&"com.app.n05"));
    assert!(!packages.contains(&"com.app.n04"));
    assert!(!packages.contains(&"com.app.n00"));
}

#[test]
fn recents_visible_max_8() {
    let mut h = History::default();
    for i in 0..12u64 {
        h.record_launch(entry(SERIAL, 0, &format!("com.app.n{i:02}"), 1000 + i));
    }
    let recents = h.recents(SERIAL, UserId(0), RECENTS_VISIBLE_MAX);
    assert_eq!(recents.len(), RECENTS_VISIBLE_MAX);
    assert_eq!(RECENTS_VISIBLE_MAX, 8);
    // Newest first.
    assert_eq!(recents[0].package, "com.app.n11");
}

#[test]
fn isolation_across_serials_and_users() {
    let mut h = History::default();
    h.record_launch(entry("SERIALAAA", 0, "com.shared.app", 100));
    h.record_launch(entry("SERIALBBB", 0, "com.shared.app", 200));
    h.record_launch(entry("SERIALAAA", 1, "com.shared.app", 300));

    // Same package launched on another serial / user does not leak across.
    let a0 = h.recents("SERIALAAA", UserId(0), 10);
    assert_eq!(a0.len(), 1);
    assert_eq!(a0[0].launched_at_ms, 100);

    let b0 = h.recents("SERIALBBB", UserId(0), 10);
    assert_eq!(b0.len(), 1);
    assert_eq!(b0[0].launched_at_ms, 200);

    let a1 = h.recents("SERIALAAA", UserId(1), 10);
    assert_eq!(a1.len(), 1);
    assert_eq!(a1[0].launched_at_ms, 300);

    // Capping is per identity, so three identities keep three entries total.
    assert_eq!(h.entries.len(), 3);
}

// ───────────────────────────── split_apps ──────────────────────────

#[test]
fn split_apps_no_duplicates_sorted() {
    let mut h = History::default();
    // "com.ghost.app" is in history but NOT in the catalog -> must be skipped.
    h.record_launch(entry(SERIAL, 0, "com.ghost.app", 50));
    h.record_launch(entry(SERIAL, 0, "com.recent.one", 100));
    h.record_launch(entry(SERIAL, 0, "com.recent.two", 200));

    let apps = vec![
        app("com.recent.one", "Recent One"),
        app("com.recent.two", "Recent Two"),
        // Equal labels: must be ordered by package.
        app("com.beta.pkg", "Same Label"),
        app("com.alpha.pkg", "Same Label"),
        app("com.mid.pkg", "banana"),
        app("com.cap.pkg", "Apple"),
    ];

    let split = split_apps(&h, SERIAL, UserId(0), &apps);

    // Recents newest first, only those present in the catalog.
    let recent_pkgs: Vec<&str> = split.recents.iter().map(|a| a.package.as_str()).collect();
    assert_eq!(recent_pkgs, vec!["com.recent.two", "com.recent.one"]);

    // The ghost history package is not surfaced anywhere.
    assert!(!recent_pkgs.contains(&"com.ghost.app"));

    // Rest excludes recents and is sorted by lowercase label, then package.
    let rest_pkgs: Vec<&str> = split.rest.iter().map(|a| a.package.as_str()).collect();
    assert_eq!(
        rest_pkgs,
        vec![
            "com.cap.pkg",
            "com.mid.pkg",
            "com.alpha.pkg",
            "com.beta.pkg"
        ]
    );

    // Recents never duplicated into rest.
    for p in &recent_pkgs {
        assert!(!rest_pkgs.contains(p));
    }
}

// ───────────────────────────── persistence ─────────────────────────

#[test]
fn persistence_roundtrip() {
    let dir = scratch();
    let paths = paths_in(&dir);

    let mut h = History::default();
    h.record_launch(entry(SERIAL, 0, "com.a.one", 100));
    h.record_launch(entry(SERIAL, 1, "com.b.two", 200));

    save_history(&paths, &h).unwrap();
    let loaded = load_history(&paths);

    assert!(loaded.warning.is_none());
    assert_eq!(loaded.value.entries, h.entries);
}

#[test]
fn corrupt_history_preserved_with_warning() {
    let dir = scratch();
    let paths = paths_in(&dir);
    std::fs::create_dir_all(paths.history_file.parent().unwrap()).unwrap();
    std::fs::write(&paths.history_file, b"{ this is not valid json ]").unwrap();

    let loaded = load_history(&paths);
    assert!(loaded.value.entries.is_empty());

    match loaded.warning {
        Some(StorageWarning::Corrupt {
            preserved_as: Some(preserved),
            ..
        }) => {
            assert!(preserved.exists(), "corrupt file must be preserved aside");
            assert!(
                !paths.history_file.exists(),
                "corrupt file must be moved, not left in place"
            );
        }
        other => panic!("expected Corrupt warning with preserved file, got {other:?}"),
    }
}

#[test]
fn unknown_version_corrupt() {
    let dir = scratch();
    let paths = paths_in(&dir);
    std::fs::create_dir_all(paths.history_file.parent().unwrap()).unwrap();
    // Valid JSON, but a version this build does not understand.
    std::fs::write(
        &paths.history_file,
        br#"{"version":99,"entries":[{"serial":"ABC12345","user":0,"package":"com.a.one","launched_at_ms":1}]}"#,
    )
    .unwrap();

    let loaded = load_history(&paths);
    assert!(loaded.value.entries.is_empty());
    assert!(
        matches!(loaded.warning, Some(StorageWarning::Corrupt { .. })),
        "unknown version must be treated as corrupt"
    );
}

#[test]
fn invalid_entries_dropped_on_load() {
    let dir = scratch();
    let paths = paths_in(&dir);
    std::fs::create_dir_all(paths.history_file.parent().unwrap()).unwrap();
    // One valid entry, one with an invalid serial, one with an invalid package.
    std::fs::write(
        &paths.history_file,
        br#"{"version":1,"entries":[
            {"serial":"ABC12345","user":0,"package":"com.good.app","launched_at_ms":300},
            {"serial":"-badserial","user":0,"package":"com.bad.serial","launched_at_ms":200},
            {"serial":"ABC12345","user":0,"package":"nodots","launched_at_ms":100}
        ]}"#,
    )
    .unwrap();

    let loaded = load_history(&paths);
    assert!(
        loaded.warning.is_none(),
        "dropping invalid entries is not a corruption warning"
    );
    let packages: Vec<&str> = loaded
        .value
        .entries
        .iter()
        .map(|e| e.package.as_str())
        .collect();
    assert_eq!(packages, vec!["com.good.app"]);
}

#[test]
fn migrate_serial_moves_entries_dedupes_and_keeps_newest_first() {
    let mut history = History::default();
    history.record_launch(entry("S1", 0, "com.a", 10));
    history.record_launch(entry("HW1", 0, "com.a", 20));
    history.record_launch(entry("S1", 0, "com.b", 30));
    history.record_launch(entry("OTHER", 0, "com.c", 40));
    assert!(history.migrate_serial("S1", "HW1"));
    let hw: Vec<_> = history
        .recents("HW1", UserId(0), 10)
        .iter()
        .map(|e| (e.package.as_str(), e.launched_at_ms))
        .collect();
    assert_eq!(hw, [("com.b", 30), ("com.a", 20)]);
    assert!(history.recents("S1", UserId(0), 10).is_empty());
    assert_eq!(history.recents("OTHER", UserId(0), 10).len(), 1);
    // Nothing left to migrate, or same key: no change reported.
    assert!(!history.migrate_serial("S1", "HW1"));
    assert!(!history.migrate_serial("HW1", "HW1"));
}
