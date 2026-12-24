//! Persistent launch history: recents tracking, catalog split, JSON persistence.
//!
//! The on-disk form is a private versioned wrapper `{ "version": 1, "entries":
//! [...] }` written atomically with mode 0600 via [`crate::storage`]. Loading is
//! total: a missing file yields an empty history with no warning, while bad
//! JSON or an unknown version moves the file aside (never deletes it) and
//! returns an empty history plus a [`StorageWarning::Corrupt`]. Entries whose
//! serial or package fail validation are dropped on load, the remainder are
//! ordered newest-first and capped per `(serial, user)` identity.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::model::{
    AppEntry, AppPaths, History, HistoryEntry, Loaded, StorageError, StorageWarning, UserId,
    HISTORY_PER_IDENTITY_MAX, MAX_HISTORY_BYTES, RECENTS_VISIBLE_MAX,
};
use crate::settings::{is_valid_package, is_valid_serial};

/// On-disk history schema version. Anything else loads as corrupt.
const HISTORY_VERSION: u32 = 1;

/// Private on-disk wrapper around the history entries.
#[derive(Debug, Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    entries: Vec<HistoryEntry>,
}

impl History {
    /// Record a launch, moving its `(serial, user, package)` to the front.
    ///
    /// Any earlier entry for the same identity+package is removed first, so a
    /// relaunch never duplicates. Afterwards the per-identity cap of
    /// [`HISTORY_PER_IDENTITY_MAX`] is enforced, dropping that identity's
    /// oldest entries; other identities are untouched.
    pub fn record_launch(&mut self, entry: HistoryEntry) {
        self.entries.retain(|e| {
            !(e.serial == entry.serial && e.user == entry.user && e.package == entry.package)
        });
        self.entries.insert(0, entry);
        cap_per_identity(&mut self.entries);
    }

    /// Re-key every entry recorded under connection serial `from` to the
    /// physical phone key `to` (learned after the first launches). Duplicates
    /// of the same `(to, user, package)` keep only the newest, order stays
    /// newest-first and the per-identity cap applies. Returns whether anything
    /// changed.
    pub fn migrate_serial(&mut self, from: &str, to: &str) -> bool {
        if from == to || !self.entries.iter().any(|e| e.serial == from) {
            return false;
        }
        for entry in self.entries.iter_mut().filter(|e| e.serial == from) {
            entry.serial = to.to_owned();
        }
        self.entries
            .sort_by_key(|e| std::cmp::Reverse(e.launched_at_ms));
        let mut seen = HashSet::new();
        self.entries
            .retain(|e| seen.insert((e.serial.clone(), e.user, e.package.clone())));
        cap_per_identity(&mut self.entries);
        true
    }

    /// The most recent launches for one `(serial, user)` identity, newest
    /// first, at most `limit` of them. Entries for other identities are never
    /// returned.
    pub fn recents(&self, serial: &str, user: UserId, limit: usize) -> Vec<&HistoryEntry> {
        let mut found: Vec<&HistoryEntry> = self
            .entries
            .iter()
            .filter(|e| e.serial == serial && e.user == user)
            .collect();
        // Stable sort keeps insertion order for equal timestamps.
        found.sort_by(|a, b| b.launched_at_ms.cmp(&a.launched_at_ms));
        found.truncate(limit);
        found
    }
}

/// Catalog apps split into a recents row and the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitApps<'a> {
    /// Recently launched apps present in the catalog, newest first, at most
    /// [`RECENTS_VISIBLE_MAX`]; never duplicated into `rest`.
    pub recents: Vec<&'a AppEntry>,
    /// Every other catalog app, sorted by lowercase label then package.
    pub rest: Vec<&'a AppEntry>,
}

/// Split `apps` for one `(serial, user)` identity into recents and the rest.
///
/// `recents` are this identity's recent launches that still appear in the
/// catalog, newest first and bounded by [`RECENTS_VISIBLE_MAX`]; history
/// packages absent from the catalog are skipped. `rest` is every remaining app
/// (no duplicates of `recents`) sorted by `label.to_lowercase()` then
/// `package`.
pub fn split_apps<'a>(
    history: &History,
    serial: &str,
    user: UserId,
    apps: &'a [AppEntry],
) -> SplitApps<'a> {
    // First occurrence of each package wins (catalogs are deduplicated).
    let mut by_package: HashMap<&str, &AppEntry> = HashMap::new();
    for app in apps {
        by_package.entry(app.package.as_str()).or_insert(app);
    }

    let mut recents: Vec<&AppEntry> = Vec::new();
    let mut recent_packages: HashSet<&str> = HashSet::new();
    for entry in history.recents(serial, user, RECENTS_VISIBLE_MAX) {
        if let Some(app) = by_package.get(entry.package.as_str()) {
            if recent_packages.insert(app.package.as_str()) {
                recents.push(*app);
            }
        }
    }

    let mut rest: Vec<&AppEntry> = apps
        .iter()
        .filter(|app| !recent_packages.contains(app.package.as_str()))
        .collect();
    rest.sort_by(|a, b| {
        a.label
            .to_lowercase()
            .cmp(&b.label.to_lowercase())
            .then_with(|| a.package.cmp(&b.package))
    });

    SplitApps { recents, rest }
}

/// Load launch history from `paths.history_file`.
///
/// Missing file => empty history, no warning. Bad JSON or an unknown version =>
/// the file is preserved (moved aside) and an empty history is returned with a
/// [`StorageWarning::Corrupt`]. A file that cannot be read (too large / I/O)
/// yields an empty history with [`StorageWarning::Unreadable`]. Surviving
/// entries with an invalid serial or package are dropped, the rest ordered
/// newest-first and capped per identity.
pub fn load_history(paths: &AppPaths) -> Loaded<History> {
    let path = &paths.history_file;
    let bytes = match crate::storage::read_bounded(path, MAX_HISTORY_BYTES) {
        Ok(None) => {
            return Loaded {
                value: History::default(),
                warning: None,
            };
        }
        Ok(Some(bytes)) => bytes,
        Err(StorageError::TooLarge(p)) => {
            return Loaded {
                value: History::default(),
                warning: Some(StorageWarning::Unreadable {
                    path: p,
                    reason: "history file exceeds the maximum size".to_string(),
                }),
            };
        }
        Err(err) => {
            return Loaded {
                value: History::default(),
                warning: Some(StorageWarning::Unreadable {
                    path: path.clone(),
                    reason: err.to_string(),
                }),
            };
        }
    };

    let file: HistoryFile = match serde_json::from_slice(&bytes) {
        Ok(file) => file,
        Err(err) => {
            let warning =
                crate::storage::preserve_corrupt(path, &format!("invalid history JSON: {err}"));
            return Loaded {
                value: History::default(),
                warning: Some(warning),
            };
        }
    };

    if file.version != HISTORY_VERSION {
        let warning = crate::storage::preserve_corrupt(
            path,
            &format!("unsupported history version {}", file.version),
        );
        return Loaded {
            value: History::default(),
            warning: Some(warning),
        };
    }

    let mut entries: Vec<HistoryEntry> = file
        .entries
        .into_iter()
        .filter(|e| is_valid_serial(&e.serial) && is_valid_package(&e.package))
        .collect();
    // Stable sort newest-first, then enforce the per-identity cap.
    entries.sort_by(|a, b| b.launched_at_ms.cmp(&a.launched_at_ms));
    cap_per_identity(&mut entries);

    Loaded {
        value: History { entries },
        warning: None,
    }
}

/// Persist `history` atomically with private permissions.
pub fn save_history(paths: &AppPaths, history: &History) -> Result<(), StorageError> {
    let file = HistoryFile {
        version: HISTORY_VERSION,
        entries: history.entries.clone(),
    };
    let bytes = serde_json::to_vec(&file).map_err(|e| StorageError::Serialize(e.to_string()))?;
    crate::storage::write_private_atomic(&paths.history_file, &bytes)
}

/// Keep at most [`HISTORY_PER_IDENTITY_MAX`] entries per `(serial, user)`,
/// preserving order (so when the slice is newest-first the oldest are dropped).
fn cap_per_identity(entries: &mut Vec<HistoryEntry>) {
    let mut counts: HashMap<(&str, u32), usize> = HashMap::new();
    let mut keep: Vec<bool> = Vec::with_capacity(entries.len());
    for e in entries.iter() {
        let count = counts.entry((e.serial.as_str(), e.user.0)).or_insert(0);
        if *count < HISTORY_PER_IDENTITY_MAX {
            *count += 1;
            keep.push(true);
        } else {
            keep.push(false);
        }
    }
    let mut iter = keep.into_iter();
    entries.retain(|_| iter.next().unwrap_or(false));
}
