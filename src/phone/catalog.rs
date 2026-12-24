//! Catalog parser, async collector, and generation tracker.
//!
//! Parses the newline-delimited, prefixed-JSON catalog produced by the Android
//! helper: one `@@APP {json}` record per launchable
//! app, a final `@@DONE {"count":N}` record.
//!
//! Safety: untrusted device output. Enforces the protective byte / record /
//! app-count bounds, validates every package and icon, and NEVER logs raw
//! lines (which can contain arbitrary attacker-controlled bytes).

use std::collections::HashSet;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::model::{
    AppEntry, CatalogError, CatalogResult, Generation, Orientation, RequestTag, UserId,
    CATALOG_APP_PREFIX, CATALOG_DONE_PREFIX, CATALOG_ERROR_PREFIX, CATALOG_INCOMPLETE_PREFIX,
    ICON_SIZE_PX, MAX_APPS, MAX_ICON_PNG_BYTES, MAX_LABEL_CHARS, MAX_RECORD_BYTES, MAX_TOTAL_BYTES,
};
use crate::settings::{is_valid_package, sanitize_display_text};

/// The 8-byte PNG signature.
const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// Decode a base64 icon string and validate it is a 96x96 PNG.
///
/// Uses the standard base64 alphabet. Returns `None` (generic icon) for an
/// empty string, invalid base64, decoded size over `MAX_ICON_PNG_BYTES`, a
/// buffer shorter than the PNG signature + IHDR dimensions (24 bytes), a wrong
/// PNG signature, a missing `IHDR` chunk type, or dimensions other than
/// `ICON_SIZE_PX` x `ICON_SIZE_PX`. A bad icon must never lose the app.
pub fn decode_icon(b64: &str) -> Option<Vec<u8>> {
    if b64.is_empty() {
        return None;
    }
    validate_icon_png(STANDARD.decode(b64.as_bytes()).ok()?)
}

/// Keep `bytes` only if it is a bounded PNG whose header says 96x96. Used for
/// icons from the phone (after base64) and icons read back from the cache.
pub fn validate_icon_png(bytes: Vec<u8>) -> Option<Vec<u8>> {
    if bytes.len() > MAX_ICON_PNG_BYTES {
        return None;
    }
    if bytes.len() < 24 {
        return None;
    }
    if bytes[0..8] != PNG_SIGNATURE {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width != ICON_SIZE_PX || height != ICON_SIZE_PX {
        return None;
    }
    Some(bytes)
}

/// One `@@APP` record as it appears on the wire.
#[derive(Debug, Deserialize)]
struct AppRecord {
    package: String,
    label: String,
    version_code: i64,
    last_update_time: i64,
    icon_png_b64: String,
    // Added later; absent from older helpers and cached catalogs.
    #[serde(default)]
    orientation: Option<String>,
    #[serde(default)]
    target_sdk: u32,
    #[serde(default)]
    is_game: bool,
}

/// The `@@DONE` completion record.
#[derive(Debug, Deserialize)]
struct DoneRecord {
    count: u64,
}

#[derive(Debug, Deserialize)]
struct IncompleteRecord {
    reason: String,
    // Required by the wire format: a record without a count is malformed.
    // Parsed only to enforce that; the value itself is not used.
    #[allow(dead_code)]
    count: u64,
}

/// Incremental, bounded catalog parser.
///
/// Feed it one line at a time (without the trailing `\n`) via [`push_line`];
/// call [`finish`] once the stream ends. Lines without a known prefix are
/// ignored. `@@APP` records that are oversized, malformed, carry an invalid
/// package, or duplicate an earlier package are counted in
/// `skipped_records`; the first record for a package wins.
///
/// [`push_line`]: CatalogParser::push_line
/// [`finish`]: CatalogParser::finish
pub struct CatalogParser {
    tag: RequestTag,
    apps: Vec<AppEntry>,
    seen_packages: HashSet<String>,
    skipped_records: usize,
    /// Number of `@@APP` lines seen (including skipped and duplicate ones).
    app_lines: u64,
    /// Running total of raw bytes fed (each line counts `len + 1`).
    total_bytes: usize,
    /// Payload of the `@@DONE` record, parsed in `finish`.
    done_payload: Option<Vec<u8>>,
    /// Explicit helper termination before complete enumeration.
    incomplete_reason: Option<String>,
}

impl CatalogParser {
    /// Create a parser for one catalog request identified by `tag`.
    pub fn new(tag: RequestTag) -> Self {
        Self {
            tag,
            apps: Vec::new(),
            seen_packages: HashSet::new(),
            skipped_records: 0,
            app_lines: 0,
            total_bytes: 0,
            done_payload: None,
            incomplete_reason: None,
        }
    }

    /// True once a `@@DONE` record has been seen; further lines are ignored.
    pub fn is_done(&self) -> bool {
        self.done_payload.is_some() || self.incomplete_reason.is_some()
    }

    /// Feed one line (excluding the trailing `\n`).
    ///
    /// Counts `line.len() + 1` toward the total byte budget.
    pub fn push_line(&mut self, line: &[u8]) -> Result<(), CatalogError> {
        let raw_len = line.len();
        self.feed(line, raw_len)
    }

    /// Internal feed that separates the bytes available for parsing (`line`,
    /// possibly truncated by the collector) from the true number of bytes the
    /// line occupied on the wire (`raw_len`, used for byte accounting).
    fn feed(&mut self, line: &[u8], raw_len: usize) -> Result<(), CatalogError> {
        self.total_bytes = self.total_bytes.saturating_add(raw_len.saturating_add(1));
        if self.total_bytes > MAX_TOTAL_BYTES {
            return Err(CatalogError::TotalTooLarge);
        }
        if self.is_done() {
            if line.starts_with(b"@@") {
                return Err(CatalogError::Incomplete {
                    reason: "record_after_completion".into(),
                });
            }
            return Ok(());
        }

        if let Some(rest) = strip_prefix(line, CATALOG_APP_PREFIX.as_bytes()) {
            self.app_lines += 1;
            if self.app_lines > MAX_APPS as u64 {
                return Err(CatalogError::TooManyApps);
            }
            // Oversized records are skipped without being parsed.
            if raw_len > MAX_RECORD_BYTES {
                self.skipped_records += 1;
                return Ok(());
            }
            self.handle_app_record(rest);
            Ok(())
        } else if let Some(rest) = strip_prefix(line, CATALOG_DONE_PREFIX.as_bytes()) {
            self.done_payload = Some(rest.to_vec());
            Ok(())
        } else if let Some(rest) = strip_prefix(line, CATALOG_INCOMPLETE_PREFIX.as_bytes()) {
            let record: IncompleteRecord =
                serde_json::from_slice(rest).map_err(|_| CatalogError::MalformedDone)?;
            self.incomplete_reason = Some(record.reason);
            Ok(())
        } else if line.starts_with(CATALOG_ERROR_PREFIX.as_bytes()) {
            return Err(CatalogError::Incomplete {
                reason: "helper_error".to_string(),
            });
        } else {
            // Noise line with no known prefix: ignored, never stored.
            Ok(())
        }
    }

    fn handle_app_record(&mut self, json: &[u8]) {
        let record: AppRecord = match serde_json::from_slice(json) {
            Ok(record) => record,
            Err(_) => {
                self.skipped_records += 1;
                return;
            }
        };
        if !is_valid_package(&record.package) {
            self.skipped_records += 1;
            return;
        }
        if !self.seen_packages.insert(record.package.clone()) {
            // Duplicate package: first wins, this one is skipped.
            self.skipped_records += 1;
            return;
        }
        let mut label = sanitize_display_text(&record.label, MAX_LABEL_CHARS);
        if label.is_empty() {
            label = record.package.clone();
        }
        let icon_png = decode_icon(&record.icon_png_b64);
        // Unknown or missing values mean "not locked": never hide an app
        // because of data we do not understand.
        let orientation = match record.orientation.as_deref() {
            Some("portrait") => Orientation::Portrait,
            Some("landscape") => Orientation::Landscape,
            _ => Orientation::Any,
        };
        self.apps.push(AppEntry {
            package: record.package,
            label,
            version_code: record.version_code,
            last_update_time: record.last_update_time,
            icon_png,
            orientation,
            target_sdk: record.target_sdk,
            is_game: record.is_game,
        });
    }

    /// Finish parsing and produce the catalog result.
    ///
    /// Errors: `Truncated` if no `@@DONE` was seen, `MalformedDone` if its JSON
    /// is invalid, `CountMismatch` if the declared count differs from the
    /// number of `@@APP` lines seen (including skipped ones).
    pub fn finish(self) -> Result<CatalogResult, CatalogError> {
        if let Some(reason) = self.incomplete_reason {
            return Err(CatalogError::Incomplete { reason });
        }
        let payload = self.done_payload.ok_or(CatalogError::Truncated)?;
        let done: DoneRecord =
            serde_json::from_slice(&payload).map_err(|_| CatalogError::MalformedDone)?;
        if done.count != self.app_lines {
            return Err(CatalogError::CountMismatch {
                expected: done.count,
                seen: self.app_lines,
            });
        }
        Ok(CatalogResult {
            tag: self.tag,
            apps: self.apps,
            skipped_records: self.skipped_records,
            icons: Default::default(),
        })
    }
}

impl Default for CatalogParser {
    fn default() -> Self {
        Self::new(RequestTag {
            serial: String::new(),
            user: UserId(0),
            generation: Generation(0),
        })
    }
}

fn strip_prefix<'a>(line: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if line.len() >= prefix.len() && &line[..prefix.len()] == prefix {
        Some(&line[prefix.len()..])
    } else {
        None
    }
}

/// Read a catalog from an async byte stream with a deadline and cancellation.
///
/// Reads fixed 8 KiB chunks. Each line keeps at most `MAX_RECORD_BYTES + 1`
/// bytes for parsing; any excess is discarded but still counted toward the
/// total byte budget. A trailing `\r` is stripped. A completion record is
/// required, but only EOF completes the read; trailing protocol records fail.
/// EOF calls [`CatalogParser::finish`]. Returns `Timeout` when
/// `deadline` elapses and `Cancelled` when `cancel` is already set, becomes
/// set, or its sender is dropped.
pub async fn collect_catalog<R: AsyncRead + Unpin>(
    mut reader: R,
    tag: RequestTag,
    deadline: tokio::time::Instant,
    mut cancel: CancelRx,
) -> Result<CatalogResult, CatalogError> {
    if *cancel.borrow() {
        return Err(CatalogError::Cancelled);
    }

    let mut parser = CatalogParser::new(tag);
    let mut line: Vec<u8> = Vec::new();
    let mut raw_len: usize = 0;
    let mut buf = [0u8; 8192];
    let mut total_read = 0usize;

    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                return Err(CatalogError::Timeout);
            }
            changed = cancel.changed() => {
                match changed {
                    Ok(()) => {
                        if *cancel.borrow() {
                            return Err(CatalogError::Cancelled);
                        }
                    }
                    // Sender dropped: treat as cancellation.
                    Err(_) => return Err(CatalogError::Cancelled),
                }
            }
            read = reader.read(&mut buf) => {
                let n = match read {
                    Ok(0) => {
                        // EOF: flush any trailing partial line, then finish.
                        if raw_len > 0 {
                            strip_trailing_cr(&mut line);
                            parser.feed(&line, raw_len)?;
                        }
                        return parser.finish();
                    }
                    Ok(n) => n,
                    Err(e) => return Err(CatalogError::Io(e.to_string())),
                };
                total_read = total_read.saturating_add(n);
                if total_read > MAX_TOTAL_BYTES { return Err(CatalogError::TotalTooLarge); }
                for &b in &buf[..n] {
                    if b == b'\n' {
                        strip_trailing_cr(&mut line);
                        parser.feed(&line, raw_len)?;
                        line.clear();
                        raw_len = 0;
                    } else {
                        raw_len += 1;
                        if line.len() < MAX_RECORD_BYTES + 1 {
                            line.push(b);
                        }
                    }
                }
            }
        }
    }
}

fn strip_trailing_cr(line: &mut Vec<u8>) {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
}

/// Cancellation receiver for [`collect_catalog`]: `true` (or a dropped sender)
/// means cancel.
pub type CancelRx = tokio::sync::watch::Receiver<bool>;
