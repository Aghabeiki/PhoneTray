//! Tests for the bounded catalog parser, async collector, and generation
//! tracker (`phone::catalog`).
//!
//! No real device: every line is fixture text built in-process. PNG icons are
//! hand-built header bytes (signature + IHDR length/type + big-endian
//! dimensions + padding) so no image crate or real asset is needed.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;

use phone_tray::model::{
    CatalogError, Generation, RequestTag, UserId, MAX_APPS, MAX_RECORD_BYTES, MAX_TOTAL_BYTES,
};
use phone_tray::phone::catalog::{collect_catalog, decode_icon, CatalogParser};

// ───────────────────────────── helpers ─────────────────────────────

fn tag() -> RequestTag {
    RequestTag {
        serial: "ABC123".to_string(),
        user: UserId(0),
        generation: Generation(1),
    }
}

/// Hand-built PNG header: signature, IHDR length (13) + type, big-endian
/// width/height, then the remaining IHDR bytes + a fake CRC as padding.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut v = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend_from_slice(&[0, 0, 0, 13]); // IHDR data length
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&width.to_be_bytes());
    v.extend_from_slice(&height.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0]); // bit depth, color, compression, filter, interlace
    v.extend_from_slice(&[0, 0, 0, 0]); // fake CRC / padding
    v
}

fn icon_b64(width: u32, height: u32) -> String {
    STANDARD.encode(png_header(width, height))
}

fn app_line(package: &str, label: &str, icon_b64: &str) -> Vec<u8> {
    let json = format!(
        r#"{{"package":{},"label":{},"version_code":7,"last_update_time":123,"icon_png_b64":{}}}"#,
        serde_json_string(package),
        serde_json_string(label),
        serde_json_string(icon_b64),
    );
    format!("@@APP {json}").into_bytes()
}

fn done_line(count: u64) -> Vec<u8> {
    format!("@@DONE {{\"count\":{count}}}").into_bytes()
}

/// Minimal JSON string encoder sufficient for the ASCII/Unicode test inputs.
fn serde_json_string(s: &str) -> String {
    serde_json::to_string(s).expect("encode json string")
}

// ───────────────────────────── parser ─────────────────────────────

#[test]
fn parses_valid_records_unicode_labels() {
    let icon = icon_b64(96, 96);
    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("com.example.one", "Café ☕ Über", &icon))
        .unwrap();
    p.push_line(&app_line("com.example.two", "日本語アプリ", &icon))
        .unwrap();
    p.push_line(&done_line(2)).unwrap();
    let result = p.finish().expect("valid catalog");

    assert_eq!(result.tag, tag());
    assert_eq!(result.skipped_records, 0);
    assert_eq!(result.apps.len(), 2);
    assert_eq!(result.apps[0].package, "com.example.one");
    assert_eq!(result.apps[0].label, "Café ☕ Über");
    assert_eq!(result.apps[1].label, "日本語アプリ");
    assert!(result.apps[0].icon_png.is_some());
    assert!(result.apps[1].icon_png.is_some());
}

#[test]
fn empty_icon_is_none() {
    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("com.example.app", "App", ""))
        .unwrap();
    p.push_line(&done_line(1)).unwrap();
    let result = p.finish().unwrap();
    assert_eq!(result.apps.len(), 1);
    assert!(result.apps[0].icon_png.is_none());
    assert_eq!(result.skipped_records, 0);
}

#[test]
fn malformed_icon_is_none_catalog_kept() {
    // Valid base64 of bytes that are not a PNG at all.
    let bad = STANDARD.encode(b"this is definitely not a png header buffer");
    assert!(decode_icon(&bad).is_none());

    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("com.example.app", "App", &bad))
        .unwrap();
    p.push_line(&done_line(1)).unwrap();
    let result = p.finish().unwrap();
    assert_eq!(result.apps.len(), 1, "app kept despite bad icon");
    assert!(result.apps[0].icon_png.is_none());
    assert_eq!(result.skipped_records, 0);
}

#[test]
fn wrong_icon_size_is_none() {
    assert!(decode_icon(&icon_b64(48, 48)).is_none());
    assert!(decode_icon(&icon_b64(96, 48)).is_none());
    assert!(decode_icon(&icon_b64(256, 256)).is_none());
    assert!(decode_icon(&icon_b64(96, 96)).is_some());

    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("com.example.app", "App", &icon_b64(48, 48)))
        .unwrap();
    p.push_line(&done_line(1)).unwrap();
    let result = p.finish().unwrap();
    assert_eq!(result.apps.len(), 1);
    assert!(result.apps[0].icon_png.is_none());
}

#[test]
fn malformed_json_record_skipped_and_counted() {
    let mut p = CatalogParser::new(tag());
    p.push_line(b"@@APP {not valid json").unwrap();
    p.push_line(&app_line("com.example.ok", "Ok", "")).unwrap();
    // Two @@APP lines seen, so DONE count must be 2.
    p.push_line(&done_line(2)).unwrap();
    let result = p.finish().unwrap();
    assert_eq!(result.apps.len(), 1);
    assert_eq!(result.apps[0].package, "com.example.ok");
    assert_eq!(result.skipped_records, 1);
}

#[test]
fn duplicate_package_first_wins_duplicate_labels_kept() {
    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("com.dup.app", "First", "")).unwrap();
    p.push_line(&app_line("com.dup.app", "Second", "")).unwrap();
    p.push_line(&app_line("com.other.app", "First", ""))
        .unwrap();
    p.push_line(&done_line(3)).unwrap();
    let result = p.finish().unwrap();

    assert_eq!(result.apps.len(), 2);
    assert_eq!(result.apps[0].package, "com.dup.app");
    assert_eq!(
        result.apps[0].label, "First",
        "first record for a package wins"
    );
    assert_eq!(result.apps[1].package, "com.other.app");
    assert_eq!(
        result.apps[1].label, "First",
        "duplicate labels across packages kept"
    );
    assert_eq!(
        result.skipped_records, 1,
        "the duplicate package is skipped"
    );
}

#[test]
fn invalid_package_skipped() {
    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("--no-cleanup", "Flag", "")).unwrap();
    p.push_line(&app_line("+com.a.b", "Force", "")).unwrap();
    p.push_line(&app_line("com.valid.app", "Valid", ""))
        .unwrap();
    p.push_line(&done_line(3)).unwrap();
    let result = p.finish().unwrap();

    assert_eq!(result.apps.len(), 1);
    assert_eq!(result.apps[0].package, "com.valid.app");
    assert_eq!(result.skipped_records, 2);
}

#[test]
fn noise_lines_ignored() {
    let mut p = CatalogParser::new(tag());
    p.push_line(b"").unwrap();
    p.push_line(b"warning: adb server starting").unwrap();
    p.push_line(b"some random stderr noise").unwrap();
    p.push_line(&app_line("com.example.app", "App", ""))
        .unwrap();
    p.push_line(b"@@UNKNOWN garbage prefix").unwrap();
    p.push_line(&done_line(1)).unwrap();
    let result = p.finish().unwrap();

    assert_eq!(result.apps.len(), 1);
    assert_eq!(result.skipped_records, 0, "noise is ignored, not skipped");
}

#[test]
fn truncated_without_done() {
    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("com.example.app", "App", ""))
        .unwrap();
    let err = p.finish().unwrap_err();
    assert_eq!(err, CatalogError::Truncated);
}

#[test]
fn count_mismatch() {
    let mut p = CatalogParser::new(tag());
    p.push_line(&app_line("com.example.app", "App", ""))
        .unwrap();
    p.push_line(&done_line(5)).unwrap();
    let err = p.finish().unwrap_err();
    assert_eq!(
        err,
        CatalogError::CountMismatch {
            expected: 5,
            seen: 1
        }
    );
}

#[test]
fn explicit_incomplete_helper_result_is_rejected() {
    let mut p = CatalogParser::new(tag());
    p.push_line(br#"@@INCOMPLETE {"reason":"time","count":7}"#)
        .unwrap();
    let err = p.finish().unwrap_err();
    assert_eq!(
        err,
        CatalogError::Incomplete {
            reason: "time".to_string()
        }
    );
}

#[test]
fn helper_user_mismatch_result_is_rejected() {
    let mut p = CatalogParser::new(tag());
    let err = p
        .push_line(br#"@@ERROR {"code":"user_mismatch","message":"requested user 10 does not match current user 0"}"#)
        .unwrap_err();
    assert_eq!(
        err,
        CatalogError::Incomplete {
            reason: "helper_error".to_string()
        }
    );
}

#[test]
fn oversized_record_skipped() {
    let big_label = "x".repeat(MAX_RECORD_BYTES + 64);
    let line = app_line("com.example.big", &big_label, "");
    assert!(line.len() > MAX_RECORD_BYTES);

    let mut p = CatalogParser::new(tag());
    p.push_line(&line).unwrap();
    // The oversized line still counts as one @@APP record.
    p.push_line(&done_line(1)).unwrap();
    let result = p.finish().unwrap();
    assert!(result.apps.is_empty());
    assert_eq!(result.skipped_records, 1);
}

#[test]
fn total_bytes_limit() {
    let mut p = CatalogParser::new(tag());
    // Each noise line is just under the per-record cap; feeding enough of them
    // must trip the total-byte budget before any completion record.
    let noise = vec![b'x'; MAX_RECORD_BYTES];
    let mut tripped = false;
    for _ in 0..((MAX_TOTAL_BYTES / MAX_RECORD_BYTES) + 4) {
        if let Err(e) = p.push_line(&noise) {
            assert_eq!(e, CatalogError::TotalTooLarge);
            tripped = true;
            break;
        }
    }
    assert!(tripped, "total byte budget must be enforced");
}

#[test]
fn too_many_apps() {
    let mut p = CatalogParser::new(tag());
    let mut err = None;
    for i in 0..(MAX_APPS + 1) {
        let line = app_line(&format!("com.pkg.a{i}"), "App", "");
        if let Err(e) = p.push_line(&line) {
            err = Some(e);
            break;
        }
    }
    assert_eq!(err, Some(CatalogError::TooManyApps));
}

// ───────────────────────────── collector ─────────────────────────────

fn far_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + std::time::Duration::from_secs(3600)
}

#[tokio::test]
async fn collect_from_chunked_reader() {
    use tokio::io::AsyncWriteExt;

    let icon = icon_b64(96, 96);
    let mut stream: Vec<u8> = Vec::new();
    stream.extend_from_slice(&app_line("com.example.one", "One", &icon));
    stream.push(b'\n');
    stream.extend_from_slice(&app_line("com.example.two", "Two", ""));
    stream.push(b'\n');
    stream.extend_from_slice(&done_line(2));
    stream.push(b'\n');

    let (mut w, r) = tokio::io::duplex(16);
    let writer = tokio::spawn(async move {
        // Write in small chunks that split lines mid-record.
        for chunk in stream.chunks(7) {
            w.write_all(chunk).await.unwrap();
            tokio::task::yield_now().await;
        }
        w.shutdown().await.unwrap();
    });

    let (_tx, rx) = tokio::sync::watch::channel(false);
    let result = collect_catalog(r, tag(), far_deadline(), rx)
        .await
        .expect("collect ok");
    writer.await.unwrap();

    assert_eq!(result.apps.len(), 2);
    assert_eq!(result.apps[0].package, "com.example.one");
    assert!(result.apps[0].icon_png.is_some());
    assert_eq!(result.apps[1].package, "com.example.two");
    assert_eq!(result.skipped_records, 0);
}

#[tokio::test]
async fn collect_eof_truncated() {
    use tokio::io::AsyncWriteExt;

    let (mut w, r) = tokio::io::duplex(64);
    tokio::spawn(async move {
        w.write_all(&app_line("com.example.app", "App", ""))
            .await
            .unwrap();
        w.write_all(b"\n").await.unwrap();
        w.shutdown().await.unwrap(); // no @@DONE
    });

    let (_tx, rx) = tokio::sync::watch::channel(false);
    let err = collect_catalog(r, tag(), far_deadline(), rx)
        .await
        .expect_err("must be truncated");
    assert_eq!(err, CatalogError::Truncated);
}

#[tokio::test(start_paused = true)]
async fn collect_timeout() {
    // Writer is kept open and never writes, so the reader never EOFs; the
    // deadline must fire. start_paused auto-advances virtual time when idle.
    let (_w, r) = tokio::io::duplex(64);
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);

    let err = collect_catalog(r, tag(), deadline, rx)
        .await
        .expect_err("must time out");
    assert_eq!(err, CatalogError::Timeout);
}

#[tokio::test]
async fn collect_cancelled() {
    // Reader stays open with no data; a mid-stream cancel must stop collection.
    let (_w, r) = tokio::io::duplex(64);
    let (tx, rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(collect_catalog(r, tag(), far_deadline(), rx));

    tokio::task::yield_now().await;
    tx.send(true).unwrap();

    let err = handle.await.unwrap().expect_err("must be cancelled");
    assert_eq!(err, CatalogError::Cancelled);
}

#[test]
fn parser_default_is_usable() {
    let mut p = CatalogParser::default();
    assert!(!p.is_done());
    p.push_line(b"@@DONE {\"count\":0}").unwrap();
    assert!(p.is_done());
    let result = p.finish().unwrap();
    assert!(result.apps.is_empty());
}

#[test]
fn layout_fields_parsed_with_safe_defaults() {
    use phone_tray::model::Orientation;
    let record = |extra: &str| {
        format!(
            "@@APP {{\"package\":\"com.example.{extra_name}\",\"label\":\"A\",\"version_code\":1,\"last_update_time\":0,\"icon_png_b64\":\"\"{extra}}}",
            extra_name = if extra.is_empty() { "old".to_string() } else { format!("n{}", extra.len()) },
        )
        .into_bytes()
    };
    let mut p = CatalogParser::new(tag());
    // From an older helper or cache: no layout fields at all.
    p.push_line(&record("")).unwrap();
    p.push_line(&record(
        ",\"orientation\":\"portrait\",\"target_sdk\":37,\"is_game\":false",
    ))
    .unwrap();
    p.push_line(&record(",\"orientation\":\"landscape\",\"is_game\":true"))
        .unwrap();
    // Unknown values never hide an app: treated as unlocked.
    p.push_line(&record(",\"orientation\":\"sideways\""))
        .unwrap();
    p.push_line(&done_line(4)).unwrap();
    let apps = p.finish().expect("valid catalog").apps;
    assert_eq!(apps.len(), 4);
    assert_eq!(
        (apps[0].orientation, apps[0].target_sdk, apps[0].is_game),
        (Orientation::Any, 0, false)
    );
    assert_eq!(
        (apps[1].orientation, apps[1].target_sdk, apps[1].is_game),
        (Orientation::Portrait, 37, false)
    );
    assert_eq!(
        (apps[2].orientation, apps[2].is_game),
        (Orientation::Landscape, true)
    );
    assert_eq!(apps[3].orientation, Orientation::Any);
}
