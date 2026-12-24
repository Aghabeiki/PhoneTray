//! Hashed private icon cache: stable hashed file names, hostile-identity
//! containment, and private atomic round-trips.
//!
//! Every test uses a unique scratch directory under `std::env::temp_dir()` and
//! builds [`AppPaths`] by hand, so nothing here reads or writes the real
//! process environment, `$HOME`, or any real cache location.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use phone_tray::model::{
    AppPaths, IconKey, StorageError, UserId, ICON_CACHE_SUBDIR, MAX_ICON_PNG_BYTES,
};
use phone_tray::storage::icon_cache::{icon_file_name, icon_path, load_icon, store_icon};

#[path = "support/scratch.rs"]
mod scratch_guard;
use scratch_guard::Scratch;

/// Fresh scratch directory under the system temp dir, removed on drop.
fn scratch() -> Scratch {
    Scratch::new("icon_cache")
}

/// AppPaths rooted at a scratch cache dir; config/history are unused here.
fn paths() -> (Scratch, AppPaths) {
    let base = scratch();
    let paths = AppPaths {
        config_file: base.join("config.toml"),
        history_file: base.join("history.json"),
        cache_dir: base.join("cache"),
    };
    (base, paths)
}

fn key() -> IconKey {
    IconKey {
        serial: "ABC123".to_string(),
        user: UserId(0),
        package: "com.example.app".to_string(),
        version_code: 42,
        last_update_time: 1_700_000_000_000,
    }
}

/// True if `name` matches `^[0-9a-f]{32}\.png$`.
fn is_32_hex_png(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    stem.len() == 32
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Minimal valid PNG byte stream (signature plus trailing filler).
fn png_bytes(filler: &[u8]) -> Vec<u8> {
    let mut v = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend_from_slice(filler);
    v
}

#[test]
fn file_name_is_32_hex_png_stable() {
    let k = key();
    let a = icon_file_name(&k);
    let b = icon_file_name(&k);
    assert_eq!(a, b, "same key must yield the same name");
    assert!(
        is_32_hex_png(&a),
        "name {a:?} must match ^[0-9a-f]{{32}}\\.png$"
    );
}

#[test]
fn differs_per_identity_and_version() {
    let base = key();
    let name = icon_file_name(&base);

    let mut serial = base.clone();
    serial.serial = "ZZZ999".to_string();

    let mut user = base.clone();
    user.user = UserId(10);

    let mut package = base.clone();
    package.package = "com.example.other".to_string();

    let mut version = base.clone();
    version.version_code = 43;

    let mut updated = base.clone();
    updated.last_update_time = 1_700_000_000_001;

    for (field, variant) in [
        ("serial", &serial),
        ("user", &user),
        ("package", &package),
        ("version_code", &version),
        ("last_update_time", &updated),
    ] {
        assert_ne!(
            name,
            icon_file_name(variant),
            "changing {field} must change the icon file name"
        );
    }
}

#[test]
fn hostile_identity_never_in_name() {
    let (_base, paths) = paths();
    let k = IconKey {
        serial: "../../etc".to_string(),
        user: UserId(0),
        package: "../evil/../pkg".to_string(),
        version_code: 1,
        last_update_time: 2,
    };

    let name = icon_file_name(&k);
    assert!(
        is_32_hex_png(&name),
        "hostile identity must still yield 32 hex .png, got {name:?}"
    );
    assert!(!name.contains('/'), "name must not contain path separators");
    assert!(
        !name.contains(".."),
        "name must not contain parent references"
    );

    let path = icon_path(&paths, &k);
    let icons_dir = paths.cache_dir.join(ICON_CACHE_SUBDIR);
    assert_eq!(
        path.parent(),
        Some(icons_dir.as_path()),
        "icon must live directly in cache_dir/icons"
    );
    assert!(
        path.starts_with(&icons_dir),
        "icon path must stay under cache_dir/icons"
    );
    // The resolved name component is exactly the hashed name.
    assert_eq!(path.file_name().unwrap().to_str().unwrap(), name);
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn store_load_roundtrip_private() {
    let (_base, paths) = paths();
    let k = key();
    let png = png_bytes(b"icon-payload-bytes");

    let written = store_icon(&paths, &k, &png).expect("store_icon should succeed for valid PNG");
    assert_eq!(written, icon_path(&paths, &k));

    let loaded = load_icon(&paths, &k).expect("icon should load back");
    assert_eq!(loaded, png, "round-tripped bytes must be identical");

    assert_eq!(mode(&written), 0o600, "icon file must be private (0600)");
    let icons_dir = paths.cache_dir.join(ICON_CACHE_SUBDIR);
    assert_eq!(
        mode(&icons_dir),
        0o700,
        "icon directory must be private (0700)"
    );
}

#[test]
fn rejects_non_png() {
    let (_base, paths) = paths();
    let k = key();

    // Missing PNG signature.
    let err = store_icon(&paths, &k, b"not a png at all").unwrap_err();
    assert!(
        matches!(err, StorageError::Serialize(_)),
        "non-PNG must be rejected with Serialize"
    );
    assert!(
        load_icon(&paths, &k).is_none(),
        "nothing should have been written"
    );

    // Oversized, even with a valid signature.
    let too_big = png_bytes(&vec![0u8; MAX_ICON_PNG_BYTES + 1]);
    let err = store_icon(&paths, &k, &too_big).unwrap_err();
    assert!(
        matches!(err, StorageError::Serialize(_)),
        "oversized icon must be rejected with Serialize"
    );
    assert!(
        load_icon(&paths, &k).is_none(),
        "oversized icon must not be written"
    );
}

#[test]
fn corrupt_cached_file_returns_none() {
    let (_base, paths) = paths();
    let k = key();

    // Write a file at the icon path whose bytes are not a PNG.
    let path = icon_path(&paths, &k);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"corrupt contents, no signature").unwrap();

    assert!(
        load_icon(&paths, &k).is_none(),
        "corrupt cached file must load as None"
    );
}

fn catalog_of(apps: &[(&str, i64, Option<Vec<u8>>)]) -> phone_tray::model::CatalogResult {
    use phone_tray::model::{AppEntry, CatalogResult, Generation, Orientation, RequestTag};
    CatalogResult {
        tag: RequestTag {
            serial: "ABC123".into(),
            user: UserId(0),
            generation: Generation(1),
        },
        apps: apps
            .iter()
            .map(|(package, version, icon)| AppEntry {
                package: (*package).into(),
                label: (*package).into(),
                version_code: *version,
                last_update_time: 5,
                icon_png: icon.clone(),
                orientation: Orientation::Any,
                target_sdk: 0,
                is_game: false,
            })
            .collect(),
        skipped_records: 0,
        icons: Default::default(),
    }
}

fn png_files(paths: &AppPaths) -> usize {
    std::fs::read_dir(paths.cache_dir.join(ICON_CACHE_SUBDIR))
        .map(|dir| dir.count())
        .unwrap_or(0)
}

#[test]
fn storing_a_fresh_catalog_evicts_superseded_and_removed_icons() {
    use phone_tray::storage::catalog_cache;
    let (_base, paths) = paths();
    let icon = png_bytes(b"a");
    let first = catalog_of(&[
        ("com.a.app", 1, Some(icon.clone())),
        ("com.b.app", 1, Some(icon.clone())),
        ("com.c.app", 1, Some(icon.clone())),
    ]);
    catalog_cache::store(&paths, &first).unwrap();
    assert_eq!(png_files(&paths), 3);

    // a updated (new version), b unchanged, c uninstalled.
    let second = catalog_of(&[
        ("com.a.app", 2, Some(icon.clone())),
        ("com.b.app", 1, Some(icon.clone())),
    ]);
    catalog_cache::store(&paths, &second).unwrap();
    assert_eq!(png_files(&paths), 2, "old a and removed c are evicted");

    // Storing the same catalog again keeps everything it references.
    catalog_cache::store(&paths, &second).unwrap();
    assert_eq!(png_files(&paths), 2);

    // An app that loses its icon drops the cached file too.
    let third = catalog_of(&[("com.a.app", 2, Some(icon)), ("com.b.app", 1, None)]);
    catalog_cache::store(&paths, &third).unwrap();
    assert_eq!(png_files(&paths), 1);
}

#[test]
fn catalog_index_name_is_a_clean_hash_per_serial_and_user() {
    use phone_tray::storage::catalog_cache;
    let (_base, paths) = paths();
    let mut catalog = catalog_of(&[("com.a.app", 1, None)]);
    catalog_cache::store(&paths, &catalog).unwrap();
    catalog.tag.serial = "../../etc".into();
    catalog_cache::store(&paths, &catalog).unwrap();
    let names: Vec<String> = std::fs::read_dir(paths.cache_dir.join("catalogs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 2);
    for name in names {
        let stem = name.strip_suffix(".jsonl").expect(&name);
        assert_eq!(stem.len(), 32);
        assert!(stem.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
