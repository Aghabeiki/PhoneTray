//! Storage subsystem: XDG path resolution and private atomic file primitives.
//!
//! Pure std (libc is optional and unused here). These primitives are the
//! foundation the submodules build on: they never read the process environment
//! themselves (callers pass an `env` lookup), create directories and files with
//! private Unix modes, replace files atomically, read with an explicit byte
//! bound, and move corrupt files aside instead of deleting them.
pub mod catalog_cache;
pub mod history;
pub mod icon_cache;
pub mod settings_store;

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{
    AppPaths, StorageError, StorageWarning, APP_DIR_NAME, CONFIG_FILE_NAME, HISTORY_FILE_NAME,
    PRIVATE_DIR_MODE, PRIVATE_FILE_MODE,
};

/// Infix used when moving a corrupt file aside: `<name>.corrupt-<unix_secs>`.
const CORRUPT_INFIX: &str = ".corrupt-";

/// Monotonic counter making temp file names unique within this process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Resolve the application's config, state and cache paths from an environment
/// lookup, without ever touching the real process environment directly.
///
/// `XDG_CONFIG_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME` are honoured only
/// when present and absolute; otherwise they fall back to `$HOME/.config`,
/// `$HOME/.local/state` and `$HOME/.cache` respectively. A missing or relative
/// `$HOME` is only an error (`NoHome`) when a fallback is actually needed.
pub fn resolve_paths<F: Fn(&str) -> Option<OsString>>(env: F) -> Result<AppPaths, StorageError> {
    let home = env("HOME").map(PathBuf::from).filter(|p| p.is_absolute());

    let config_base = base_dir(env("XDG_CONFIG_HOME"), &home, &[".config"])?;
    let state_base = base_dir(env("XDG_STATE_HOME"), &home, &[".local", "state"])?;
    let cache_base = base_dir(env("XDG_CACHE_HOME"), &home, &[".cache"])?;

    Ok(AppPaths {
        config_file: config_base.join(APP_DIR_NAME).join(CONFIG_FILE_NAME),
        history_file: state_base.join(APP_DIR_NAME).join(HISTORY_FILE_NAME),
        cache_dir: cache_base.join(APP_DIR_NAME),
    })
}

/// Pick an absolute XDG base directory, or fall back to `$HOME/<rel...>`.
fn base_dir(
    xdg: Option<OsString>,
    home: &Option<PathBuf>,
    rel: &[&str],
) -> Result<PathBuf, StorageError> {
    if let Some(value) = xdg {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Ok(path);
        }
    }
    match home {
        Some(home) => {
            let mut path = home.clone();
            for component in rel {
                path.push(component);
            }
            Ok(path)
        }
        None => Err(StorageError::NoHome),
    }
}

/// Create `dir` (and any missing parents) and restrict it to mode 0700.
pub fn ensure_private_dir(dir: &Path) -> Result<(), StorageError> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(PRIVATE_DIR_MODE))?;
    Ok(())
}

/// Atomically write `bytes` to `path` with private mode 0600.
///
/// The bytes are first written to a uniquely named temp file in the same
/// directory (created with `O_CREAT | O_EXCL` and mode 0600), flushed to disk,
/// then renamed over the target; the parent directory is fsynced so the rename
/// is durable. The temp file is removed if anything fails before the rename.
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    let parent = path.parent().ok_or_else(|| {
        StorageError::Io(std::io::Error::new(
            ErrorKind::InvalidInput,
            "target path has no parent directory",
        ))
    })?;
    ensure_private_dir(parent)?;

    let file_name = path.file_name().ok_or_else(|| {
        StorageError::Io(std::io::Error::new(
            ErrorKind::InvalidInput,
            "target path has no file name",
        ))
    })?;

    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut temp_name = OsString::from(".");
    temp_name.push(file_name);
    temp_name.push(format!(".tmp-{}-{}", std::process::id(), counter));
    let temp_path = parent.join(&temp_name);

    // Perform the write, syncs and rename; clean up the temp file on any error.
    match write_temp_then_rename(&temp_path, path, parent, bytes) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&temp_path);
            Err(err)
        }
    }
}

fn write_temp_then_rename(
    temp_path: &Path,
    target: &Path,
    parent: &Path,
    bytes: &[u8],
) -> Result<(), StorageError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE_MODE)
        .open(temp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    std::fs::rename(temp_path, target)?;

    // fsync the directory so the rename itself survives a crash.
    let dir = File::open(parent)?;
    dir.sync_all()?;
    Ok(())
}

/// Read a whole file, failing with `TooLarge` if it exceeds `max` bytes.
///
/// Returns `Ok(None)` when the file does not exist. The length is checked both
/// via metadata and via a bounded `take(max + 1)` read, so a file that grows
/// between the two is still rejected rather than read unbounded.
pub fn read_bounded(path: &Path, max: usize) -> Result<Option<Vec<u8>>, StorageError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(StorageError::Io(err)),
    };

    if file.metadata()?.len() > max as u64 {
        return Err(StorageError::TooLarge(path.to_path_buf()));
    }

    let mut buf = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > max {
        return Err(StorageError::TooLarge(path.to_path_buf()));
    }
    Ok(Some(buf))
}

/// Move a corrupt file aside instead of deleting it, so nothing is ever lost.
///
/// The file is renamed to `<name>.corrupt-<unix_secs>`, with a `-<n>` suffix
/// appended until an unused path is found, so repeated preserves never
/// overwrite an earlier one.
pub fn preserve_corrupt(path: &Path, reason: &str) -> StorageWarning {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let base_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());

    let mut target = parent.join(format!("{}{}{}", base_name, CORRUPT_INFIX, secs));
    let mut n: u64 = 1;
    while target.exists() {
        target = parent.join(format!("{}{}{}-{}", base_name, CORRUPT_INFIX, secs, n));
        n += 1;
    }

    match std::fs::rename(path, &target) {
        Ok(()) => StorageWarning::Corrupt {
            path: path.to_path_buf(),
            preserved_as: Some(target),
            reason: reason.to_string(),
        },
        Err(err) => StorageWarning::Corrupt {
            path: path.to_path_buf(),
            preserved_as: None,
            reason: format!("{reason} (could not preserve: {err})"),
        },
    }
}
