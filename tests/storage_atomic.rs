//! Storage primitives: XDG path resolution and private atomic file I/O.
//!
//! Every test uses a unique temp directory under `std::env::temp_dir()` and a
//! closure-based environment lookup, so nothing here reads or writes the real
//! process environment, `$HOME`, or any real config location.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use phone_tray::model::{
    AppPaths, StorageError, StorageWarning, APP_DIR_NAME, CONFIG_FILE_NAME, HISTORY_FILE_NAME,
};
use phone_tray::storage::{
    ensure_private_dir, preserve_corrupt, read_bounded, resolve_paths, write_private_atomic,
};

#[path = "support/scratch.rs"]
mod scratch_guard;
use scratch_guard::Scratch;

/// Fresh scratch directory under the system temp dir, removed on drop.
fn scratch() -> Scratch {
    Scratch::new("storage_atomic")
}

fn os(path: &Path) -> OsString {
    path.to_path_buf().into_os_string()
}

#[test]
fn xdg_absolute_env_used() {
    let base = scratch();
    let config = base.join("cfg");
    let state = base.join("state");
    let cache = base.join("cache");

    let env = |key: &str| -> Option<OsString> {
        match key {
            "XDG_CONFIG_HOME" => Some(os(&config)),
            "XDG_STATE_HOME" => Some(os(&state)),
            "XDG_CACHE_HOME" => Some(os(&cache)),
            // HOME deliberately absent: absolute XDG values need no fallback.
            _ => None,
        }
    };

    let paths: AppPaths = resolve_paths(env).unwrap();
    assert_eq!(
        paths.config_file,
        config.join(APP_DIR_NAME).join(CONFIG_FILE_NAME)
    );
    assert_eq!(
        paths.history_file,
        state.join(APP_DIR_NAME).join(HISTORY_FILE_NAME)
    );
    assert_eq!(paths.cache_dir, cache.join(APP_DIR_NAME));
}

#[test]
fn relative_xdg_falls_back_to_home() {
    let home = scratch();
    let home_for_env = home.to_path_buf();

    let env = move |key: &str| -> Option<OsString> {
        match key {
            "HOME" => Some(os(&home_for_env)),
            // Relative and empty XDG values must be ignored.
            "XDG_CONFIG_HOME" => Some(OsString::from("relative/config")),
            "XDG_STATE_HOME" => Some(OsString::from("")),
            // XDG_CACHE_HOME absent entirely.
            _ => None,
        }
    };

    let paths = resolve_paths(env).unwrap();
    assert_eq!(
        paths.config_file,
        home.join(".config")
            .join(APP_DIR_NAME)
            .join(CONFIG_FILE_NAME)
    );
    assert_eq!(
        paths.history_file,
        home.join(".local")
            .join("state")
            .join(APP_DIR_NAME)
            .join(HISTORY_FILE_NAME)
    );
    assert_eq!(paths.cache_dir, home.join(".cache").join(APP_DIR_NAME));
}

#[test]
fn missing_home_is_error() {
    // No HOME and only a relative XDG value: a fallback is needed but absent.
    let env = |key: &str| -> Option<OsString> {
        match key {
            "XDG_CONFIG_HOME" => Some(OsString::from("still/relative")),
            _ => None,
        }
    };

    let err = resolve_paths(env).unwrap_err();
    assert!(
        matches!(err, StorageError::NoHome),
        "expected NoHome, got {err:?}"
    );
}

#[test]
fn atomic_write_private_modes() {
    let base = scratch();
    let dir = base.join("phone-tray");
    let file = dir.join(CONFIG_FILE_NAME);

    write_private_atomic(&file, b"width = 1080\n").unwrap();

    let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "directory must be private 0700");

    let file_mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600, "file must be private 0600");

    assert_eq!(std::fs::read(&file).unwrap(), b"width = 1080\n");
}

#[test]
fn ensure_private_dir_sets_mode() {
    let base = scratch();
    let dir = base.join("nested").join("private");
    ensure_private_dir(&dir).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

#[test]
fn atomic_replace_no_temp_leftovers() {
    let base = scratch();
    let dir = base.join("phone-tray");
    let file = dir.join(HISTORY_FILE_NAME);

    write_private_atomic(&file, b"first").unwrap();
    write_private_atomic(&file, b"second").unwrap();

    assert_eq!(std::fs::read(&file).unwrap(), b"second");

    let names: Vec<OsString> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "no temp files should remain: {names:?}");
    assert_eq!(names[0], OsStr::new(HISTORY_FILE_NAME));
}

#[test]
fn read_bounded_missing_none_and_too_large_err() {
    let base = scratch();

    let missing = base.join("does-not-exist");
    assert!(read_bounded(&missing, 16).unwrap().is_none());

    let file = base.join("data.bin");
    std::fs::write(&file, b"0123456789AB").unwrap(); // 12 bytes

    assert!(matches!(
        read_bounded(&file, 5),
        Err(StorageError::TooLarge(_))
    ));

    // Exact boundary (max == len) and generous bound both succeed.
    assert_eq!(read_bounded(&file, 12).unwrap().unwrap(), b"0123456789AB");
    assert_eq!(read_bounded(&file, 1024).unwrap().unwrap(), b"0123456789AB");
}

#[test]
fn preserve_corrupt_never_overwrites() {
    let base = scratch();
    let file = base.join(CONFIG_FILE_NAME);

    std::fs::write(&file, b"first").unwrap();
    let first_preserved = match preserve_corrupt(&file, "bad toml") {
        StorageWarning::Corrupt {
            preserved_as: Some(p),
            ..
        } => p,
        other => panic!("expected Corrupt with preserved_as, got {other:?}"),
    };
    assert_eq!(std::fs::read(&first_preserved).unwrap(), b"first");
    assert!(!file.exists(), "original must be moved aside");

    std::fs::write(&file, b"second").unwrap();
    let second_preserved = match preserve_corrupt(&file, "bad toml again") {
        StorageWarning::Corrupt {
            preserved_as: Some(p),
            ..
        } => p,
        other => panic!("expected Corrupt with preserved_as, got {other:?}"),
    };

    assert_ne!(first_preserved, second_preserved, "must not reuse a path");
    assert_eq!(std::fs::read(&first_preserved).unwrap(), b"first");
    assert_eq!(std::fs::read(&second_preserved).unwrap(), b"second");
}
