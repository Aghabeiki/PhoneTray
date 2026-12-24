//! Wiring tests: module exports, default settings, and tokio test-util.

#[test]
fn all_modules_exported() {
    #[allow(unused_imports)]
    use phone_tray::{
        model, phone, phone::catalog, settings, storage, storage::history, storage::icon_cache,
        storage::settings_store, stream, stream::process, stream::session,
    };
}

#[test]
fn default_values() {
    use phone_tray::model::{Codec, DEFAULT_SETTINGS};

    assert_eq!(DEFAULT_SETTINGS.phone.width, 1080);
    assert_eq!(DEFAULT_SETTINGS.phone.height, 1920);
    assert_eq!(DEFAULT_SETTINGS.phone.dpi, 420);
    assert_eq!(DEFAULT_SETTINGS.max_fps, 60);
    assert_eq!(DEFAULT_SETTINGS.bitrate_mbps, 8);
    assert_eq!(DEFAULT_SETTINGS.codec, Codec::H264);
    let audio = DEFAULT_SETTINGS.audio;
    assert!(!audio);

    assert_eq!(phone_tray::model::MAX_RECORD_BYTES, 131072);
    assert_eq!(phone_tray::model::MAX_TOTAL_BYTES, 33554432);
    assert_eq!(phone_tray::model::MAX_APPS, 2048);
    assert_eq!(phone_tray::model::MAX_CATALOG_SECS, 30);
    assert_eq!(phone_tray::model::ICON_SIZE_PX, 96);
}

#[tokio::test(start_paused = true)]
async fn paused_time_available() {
    use std::time::Duration;

    tokio::time::sleep(Duration::from_secs(3600)).await;
    // Reaching here under start_paused=true proves virtual time advanced.
}
