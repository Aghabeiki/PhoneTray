//! Bounded cache index. Cache content passes through the same untrusted parser as adb.
use crate::{
    model::*,
    phone::catalog::{validate_icon_png, CatalogParser},
    storage::{self, icon_cache},
};
use std::path::PathBuf;

fn key(tag: &RequestTag, app: &AppEntry) -> IconKey {
    IconKey {
        serial: tag.serial.clone(),
        user: tag.user,
        package: app.package.clone(),
        version_code: app.version_code,
        last_update_time: app.last_update_time,
    }
}
/// Index file of one `(serial, user)` catalog: `<fnv1a(b"catalog", serial,
/// user)>.jsonl`. Hostile serial text never reaches the file system.
fn index(paths: &AppPaths, tag: &RequestTag) -> PathBuf {
    let user = tag.user.0.to_le_bytes();
    let hash = icon_cache::fnv1a_128(&[b"catalog", tag.serial.as_bytes(), &user]);
    paths
        .cache_dir
        .join("catalogs")
        .join(format!("{hash:032x}.jsonl"))
}

/// Parse the stored index of `tag` without touching any icon file.
fn load_index(paths: &AppPaths, tag: &RequestTag) -> Option<CatalogResult> {
    let bytes = storage::read_bounded(&index(paths, tag), MAX_TOTAL_BYTES).ok()??;
    let mut parser = CatalogParser::new(tag.clone());
    for line in bytes.split(|b| *b == b'\n') {
        parser.push_line(line).ok()?;
    }
    parser.finish().ok()
}
pub fn store(paths: &AppPaths, catalog: &CatalogResult) -> Result<(), StorageError> {
    // Icons the previous complete catalog of this (serial, user) referenced.
    // An unreadable previous index just means nothing is evicted.
    let previous = load_index(paths, &catalog.tag);
    let mut data = String::new();
    for app in &catalog.apps {
        if let Some(png) = &app.icon_png {
            icon_cache::store_icon(paths, &key(&catalog.tag, app), png)?;
        }
        data.push_str("@@APP ");
        let orientation = match app.orientation {
            Orientation::Any => "any",
            Orientation::Portrait => "portrait",
            Orientation::Landscape => "landscape",
        };
        data.push_str(
            &serde_json::json!({
                "package": app.package,
                "label": app.label,
                "version_code": app.version_code,
                "last_update_time": app.last_update_time,
                "icon_png_b64": "",
                "orientation": orientation,
                "target_sdk": app.target_sdk,
                "is_game": app.is_game,
            })
            .to_string(),
        );
        data.push('\n');
    }
    data.push_str(&format!("@@DONE {{\"count\":{}}}\n", catalog.apps.len()));
    storage::write_private_atomic(&index(paths, &catalog.tag), data.as_bytes())?;
    // Only after the new index is durable: drop icons it no longer references
    // (updated or uninstalled apps), so the cache cannot grow without bound.
    if let Some(previous) = previous {
        let kept: std::collections::HashSet<IconKey> = catalog
            .apps
            .iter()
            .filter(|app| app.icon_png.is_some())
            .map(|app| key(&catalog.tag, app))
            .collect();
        for app in &previous.apps {
            let old = key(&previous.tag, app);
            if !kept.contains(&old) {
                // Eviction is best effort; a stuck file must not fail the store.
                let _ = icon_cache::remove_icon(paths, &old);
            }
        }
    }
    Ok(())
}
pub fn load(paths: &AppPaths, tag: RequestTag) -> Option<CatalogResult> {
    let mut catalog = load_index(paths, &tag)?;
    for app in &mut catalog.apps {
        app.icon_png =
            icon_cache::load_icon(paths, &key(&catalog.tag, app)).and_then(validate_icon_png);
    }
    Some(catalog)
}
