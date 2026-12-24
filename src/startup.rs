//! Startup checks: the per-user singleton lock taken before any other
//! startup work, and the check that adb and scrcpy are installed.

use crate::catalog_transport::{run_one_shot, OneShotOutcome};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;

/// Held for the whole life of the process. The kernel releases the advisory
/// lock when the descriptor closes, including after a crash or `kill -9`, so a
/// stale lock file never blocks a restart. The file is never unlinked: removing
/// it would let a second instance lock a different inode.
#[derive(Debug)]
pub struct SingletonLock {
    _file: File,
}

#[derive(Debug)]
pub enum LockOutcome {
    Acquired(SingletonLock),
    AlreadyRunning,
}

/// Take an exclusive, non-blocking `flock` on `path`. std opens files with
/// `O_CLOEXEC`, so spawned adb/scrcpy children never inherit the lock.
pub fn acquire_singleton_lock(path: &Path) -> std::io::Result<LockOutcome> {
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    // SAFETY: `flock` only reads the raw fd, which `file` keeps open for this whole call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(LockOutcome::Acquired(SingletonLock { _file: file }));
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::WouldBlock {
        Ok(LockOutcome::AlreadyRunning)
    } else {
        Err(err)
    }
}

/// How long one tool check may take before the tool counts as missing.
const TOOL_CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// The required host tools that cannot be run: each `(name, program, args)`
/// is run once, and counts as missing if it cannot start, exits
/// unsuccessfully or takes longer than [`TOOL_CHECK_TIMEOUT`]. The tools run
/// through the audited process-group runner, like every other process.
pub async fn missing_tools<'a>(tools: &[(&'a str, &Path, &[&str])]) -> Vec<&'a str> {
    let mut missing = Vec::new();
    for (name, program, args) in tools {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let outcome = run_one_shot(program.as_os_str(), &args, TOOL_CHECK_TIMEOUT).await;
        if !matches!(outcome, OneShotOutcome::Completed { exit_ok: true, .. }) {
            missing.push(*name);
        }
    }
    missing
}

/// The text shown when required tools are missing, naming them and how to
/// install them.
pub fn missing_tools_message(missing: &[&str]) -> String {
    format!(
        "Phone Tray needs adb and scrcpy (4.0 or newer) installed on this computer. \
         Missing: {}.\n\n\
         Install them, then start Phone Tray again:\n\
         Arch: sudo pacman -S android-tools scrcpy\n\
         Fedora: sudo dnf install android-tools\n\
         Debian/Ubuntu: sudo apt install adb\n\
         scrcpy for Fedora and Debian/Ubuntu:\n\
         github.com/Genymobile/scrcpy/blob/master/doc/linux.md",
        missing.join(" and ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_lock_is_refused_until_first_is_released() {
        let dir = crate::test_scratch::Scratch::new("phone-tray-lock");
        let path = dir.join("phone-tray.lock");

        let first = acquire_singleton_lock(&path).unwrap();
        assert!(matches!(first, LockOutcome::Acquired(_)));
        // flock is per open file description, so a second open in the same
        // process conflicts exactly like a second instance would.
        assert!(matches!(
            acquire_singleton_lock(&path).unwrap(),
            LockOutcome::AlreadyRunning
        ));

        drop(first);
        assert!(matches!(
            acquire_singleton_lock(&path).unwrap(),
            LockOutcome::Acquired(_)
        ));
    }
}
