//! Installing a verified release: whether this is an install of the release
//! installer, the private staging folder, and the hand-over to the new
//! `install.sh` once Phone Tray has let go of everything.

use super::run::{run, RunError};
use crate::{
    process_group::CleanupTracker,
    settings::sanitize_display_text,
    startup::SingletonLock,
    storage::{ensure_private_dir, read_bounded, write_private_atomic},
};
use std::{
    ffi::OsString,
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Duration,
};

const ID: &str = "io.gitlab.amin_aghabeiki.PhoneTray";
const STAGING_DIR: &str = "update-staging";
/// Why the last install failed, read by the next start.
const ERROR_FILE: &str = "update-error.txt";
const MAX_ERROR_BYTES: usize = 4 * 1024;
const DISPLAY_ERROR_MAX: usize = 300;
const MAX_AUTOSTART_BYTES: usize = 64 * 1024;
pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(60);

/// An install made by the release installer's own copy of the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedInstall {
    /// `~/.local/bin/phone-tray`.
    pub bin: PathBuf,
    pub autostart_file: PathBuf,
}

/// Managed only if the installer says it copied the program there, and that
/// is the program running: a `cargo install` or a development run is not
/// replaced. Reads nothing of the real environment itself.
pub fn managed_install(
    env: impl Fn(&str) -> Option<OsString>,
    current_exe: &Path,
) -> Option<ManagedInstall> {
    let absolute = |key: &str| env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    let home = absolute("HOME")?;
    let data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let record = read_bounded(&data.join("phone-tray/installed"), 64).ok()??;
    if String::from_utf8_lossy(&record).trim() != "copied" {
        return None;
    }
    let bin = home.join(".local/bin/phone-tray");
    if current_exe.canonicalize().ok()? != bin.canonicalize().ok()? {
        return None;
    }
    let config = absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    Some(ManagedInstall {
        bin,
        autostart_file: config.join(format!("autostart/{ID}.desktop")),
    })
}

/// Whether the user starts Phone Tray at login now, so an update keeps that
/// choice: a missing, hidden or disabled entry means no.
pub fn autostart_enabled(file: &Path) -> bool {
    let Ok(Some(bytes)) = read_bounded(file, MAX_AUTOSTART_BYTES) else {
        return false;
    };
    !String::from_utf8_lossy(&bytes).lines().any(|line| {
        line.split_once('=').is_some_and(|(key, value)| {
            matches!(
                (key.trim(), value.trim()),
                ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false")
            )
        })
    })
}

pub fn staging_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join(STAGING_DIR)
}

/// Remove the staging folder; a link there is removed, not followed.
pub fn remove_staging(cache_dir: &Path) {
    let path = staging_dir(cache_dir);
    if std::fs::remove_dir_all(&path).is_err() {
        let _ = std::fs::remove_file(&path);
    }
}

/// A new, empty staging folder only this user can enter.
pub fn new_staging(cache_dir: &Path) -> io::Result<PathBuf> {
    ensure_private_dir(cache_dir).map_err(io::Error::other)?;
    remove_staging(cache_dir);
    let path = staging_dir(cache_dir);
    std::fs::DirBuilder::new().mode(0o700).create(&path)?;
    Ok(path)
}

/// A verified release waiting for Phone Tray to stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUpdate {
    pub version: String,
    /// The unpacked release folder.
    pub staged_dir: PathBuf,
    pub installed_bin: PathBuf,
    pub no_autostart: bool,
}

/// Text of a tool's stderr for people: no terminal colours, one bounded line.
fn tool_text(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let mut plain = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // A colour code: up to its final letter.
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            plain.push(c);
        }
    }
    let lines: Vec<&str> = plain
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let last = lines[lines.len().saturating_sub(3)..].join(" ");
    sanitize_display_text(&last, DISPLAY_ERROR_MAX)
}

fn save_error(cache_dir: &Path, message: &str) {
    let _ = write_private_atomic(&cache_dir.join(ERROR_FILE), message.as_bytes());
}

/// The message a failed install left, once.
pub fn take_error(cache_dir: &Path) -> Option<String> {
    let path = cache_dir.join(ERROR_FILE);
    let read = read_bounded(&path, MAX_ERROR_BYTES);
    if matches!(read, Ok(None)) {
        return None;
    }
    let _ = std::fs::remove_file(&path);
    let text = sanitize_display_text(
        &String::from_utf8_lossy(&read.ok().flatten()?),
        DISPLAY_ERROR_MAX + 100,
    );
    (!text.is_empty()).then_some(text)
}

/// Run the staged `install.sh`, clear the staging folder, and leave a note if
/// it failed.
async fn run_installer(pending: &PendingUpdate, cache_dir: &Path) {
    let script = pending.staged_dir.join("install.sh");
    let args: Vec<String> = pending
        .no_autostart
        .then(|| "--no-autostart".to_owned())
        .into_iter()
        .collect();
    let (_keep, cancel) = tokio::sync::watch::channel(false);
    let outcome = run(
        script.as_os_str(),
        &args,
        INSTALL_TIMEOUT,
        256 * 1024,
        cancel,
        &CleanupTracker::new(),
    )
    .await;
    remove_staging(cache_dir);
    let problem = match outcome {
        Ok(output) if output.success => return,
        Ok(output) => tool_text(&output.stderr),
        Err(RunError::TimedOut) => "The installer did not finish in time.".into(),
        Err(_) => "The installer could not be run.".into(),
    };
    save_error(
        cache_dir,
        &format!(
            "Version {} could not be installed. {problem}",
            sanitize_display_text(&pending.version, 32)
        ),
    );
}

/// The last thing a Phone Tray does before an update: after a confirmed
/// shutdown, let go of the lock (the installer takes it), install, and start
/// the installed program again with `exec`, the old one if installing failed.
/// Only returns, with the reason, if that start failed.
pub fn hand_off(
    lock: SingletonLock,
    pending: &PendingUpdate,
    cache_dir: &Path,
    exec: impl FnOnce(&Path) -> io::Error,
) -> io::Error {
    drop(lock);
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(run_installer(pending, cache_dir)),
        Err(error) => {
            remove_staging(cache_dir);
            save_error(cache_dir, &format!("The update could not start ({error})."));
        }
    }
    exec(&pending.installed_bin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_scratch::Scratch;

    fn home(record: Option<&str>) -> (Scratch, PathBuf) {
        let dir = Scratch::new("update-home");
        std::fs::create_dir_all(dir.join(".local/bin")).unwrap();
        std::fs::create_dir_all(dir.join(".local/share/phone-tray")).unwrap();
        let bin = dir.join(".local/bin/phone-tray");
        std::fs::write(&bin, "program").unwrap();
        if let Some(record) = record {
            std::fs::write(dir.join(".local/share/phone-tray/installed"), record).unwrap();
        }
        (dir, bin)
    }

    fn env(home: &Path) -> impl Fn(&str) -> Option<OsString> + '_ {
        |key| (key == "HOME").then(|| home.into())
    }

    #[test]
    fn only_the_installers_own_copy_is_managed() {
        let (dir, bin) = home(Some("copied\n"));
        let managed = managed_install(env(&dir), &bin).expect("managed");
        assert_eq!(managed.bin, bin);
        assert_eq!(
            managed.autostart_file,
            dir.join(".config/autostart/io.gitlab.amin_aghabeiki.PhoneTray.desktop")
        );

        // Another program than the installed one, such as a development run.
        let other = dir.join("phone-tray");
        std::fs::write(&other, "program").unwrap();
        assert_eq!(managed_install(env(&dir), &other), None);
        assert_eq!(managed_install(env(&dir), &dir.join("gone")), None);

        for record in [Some("external\n"), Some(""), None] {
            let (dir, bin) = home(record);
            assert_eq!(managed_install(env(&dir), &bin), None, "{record:?}");
        }
        assert_eq!(managed_install(|_| None, &bin), None);
    }

    #[test]
    fn the_xdg_folders_are_used_when_set() {
        let (dir, bin) = home(None);
        std::fs::create_dir_all(dir.join("data/phone-tray")).unwrap();
        std::fs::write(dir.join("data/phone-tray/installed"), "copied").unwrap();
        let managed = managed_install(
            |key| match key {
                "HOME" => Some(dir.path().into()),
                "XDG_DATA_HOME" => Some(dir.join("data").into()),
                "XDG_CONFIG_HOME" => Some(dir.join("conf").into()),
                _ => None,
            },
            &bin,
        )
        .expect("managed");
        assert!(managed.autostart_file.starts_with(dir.join("conf")));
    }

    #[test]
    fn autostart_is_kept_only_while_it_is_on() {
        let dir = Scratch::new("update-autostart");
        let file = dir.join("entry.desktop");
        assert!(!autostart_enabled(&file));
        for (text, on) in [
            ("[Desktop Entry]\nX-GNOME-Autostart-enabled=true\n", true),
            ("[Desktop Entry]\nExec=x\n", true),
            ("[Desktop Entry]\nHidden=true\n", false),
            ("[Desktop Entry]\nHidden = true\n", false),
            ("[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n", false),
        ] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(autostart_enabled(&file), on, "{text:?}");
        }
    }

    #[test]
    fn staging_is_private_and_empty_and_a_link_is_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Scratch::new("update-staging");
        std::fs::create_dir_all(dir.join("elsewhere")).unwrap();
        std::fs::write(dir.join("elsewhere/keep"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("elsewhere"), staging_dir(&dir)).unwrap();
        let staging = new_staging(&dir).unwrap();
        assert!(dir.join("elsewhere/keep").exists());
        let meta = std::fs::symlink_metadata(&staging).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        std::fs::write(staging.join("old"), "x").unwrap();
        assert!(!new_staging(&dir).unwrap().join("old").exists());
        remove_staging(&dir);
        assert!(!staging.exists());
    }

    #[test]
    fn an_error_note_is_read_once() {
        let dir = Scratch::new("update-error");
        assert_eq!(take_error(&dir), None);
        save_error(&dir, "broke\n\u{202e}here");
        assert_eq!(take_error(&dir).as_deref(), Some("brokehere"));
        assert_eq!(take_error(&dir), None);
    }

    #[test]
    fn tool_text_has_no_colour_codes() {
        let text = tool_text(b"one\n\x1b[1;33mWarning:\x1b[0m no disk\n\ntry again\n");
        assert_eq!(text, "one Warning: no disk try again");
    }
}
