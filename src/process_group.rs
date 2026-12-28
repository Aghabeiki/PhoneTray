//! Process-group supervision primitives shared by every child the app spawns.
//!
//! This is the only module that creates processes. Each child leads its own
//! process group; cleanup confirms the group has no live members before it is
//! reported done, and inherited stdout/stderr descriptors are never used as
//! that proof.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::Notify;

/// Maximum time spent confirming group disappearance after SIGKILL.
pub const GROUP_KILL_CONFIRM_TIMEOUT: Duration = Duration::from_secs(1);
/// Maximum time spent waiting for inherited output descriptors to close.
pub const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);

const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How long one re-confirmation waits for SIGKILL to take effect.
const RECONFIRM_KILL_SETTLE: Duration = Duration::from_millis(500);

/// First wait before re-checking an unconfirmed cleanup; doubles up to the max.
const RECONFIRM_INITIAL_DELAY: Duration = Duration::from_millis(250);
const RECONFIRM_MAX_DELAY: Duration = Duration::from_secs(5);

/// Re-run `confirm` (a blocking check, run off the async workers) with
/// doubling backoff from 250 ms up to 5 s, until it returns true. It never
/// gives up on its own: callers own the task, and runtime shutdown ends it.
pub async fn retry_until_confirmed<F>(confirm: F)
where
    F: Fn() -> bool + Clone + Send + 'static,
{
    let mut delay = RECONFIRM_INITIAL_DELAY;
    loop {
        tokio::time::sleep(delay).await;
        let check = confirm.clone();
        if tokio::task::spawn_blocking(check).await.unwrap_or(false) {
            return;
        }
        delay = (delay * 2).min(RECONFIRM_MAX_DELAY);
    }
}

/// Retry confirmation for an owned group whose cleanup was not confirmed.
///
/// While any member is live, the pgid number cannot be reallocated, so a
/// SIGKILL sent after a positive liveness check reaches only our own group;
/// this is the same check-then-signal step `signal_owned_group` already uses.
/// Returns `true` only when the group is proven gone. Any error (for example
/// EPERM) is "not confirmed", never success. SIGKILL delivery is asynchronous,
/// so after signalling it polls briefly; callers retry with backoff anyway.
/// Blocking: call it from `spawn_blocking`.
pub fn reconfirm_owned_group(pgid: u32) -> bool {
    match group_has_live_member(pgid) {
        Ok(false) => return true,
        Ok(true) => {}
        Err(_) => return false,
    }
    let _ = signal_owned_group(pgid, libc::SIGKILL);
    let deadline = Instant::now() + RECONFIRM_KILL_SETTLE;
    loop {
        match group_has_live_member(pgid) {
            Ok(false) => return true,
            Ok(true) if Instant::now() < deadline => std::thread::sleep(GROUP_POLL_INTERVAL),
            _ => return false,
        }
    }
}

/// Whether a failed read of an individual `/proc/<pid>/stat` means that the
/// process disappeared while its entry was being examined.
fn proc_stat_read_is_disappearance(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ESRCH)
}

/// Whether the captured group has a non-zombie member.  `kill(-pgid, 0)` is
/// deliberately checked first: ESRCH proves absence, whereas EPERM is an
/// unconfirmed group, never absence.  `/proc` then excludes zombie-only
/// groups, which do not need signalling.
fn group_has_live_member(pgid: u32) -> io::Result<bool> {
    // SAFETY: `kill` takes plain integers and touches no Rust memory; signal 0 only probes.
    let result = unsafe { libc::kill(-(pgid as i32), 0) };
    if result != 0 {
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(libc::ESRCH) => Ok(false),
            Some(libc::EPERM) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("cannot confirm owned process group {pgid}: {err}"),
            )),
            _ => Err(err),
        };
    }

    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.as_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        let stat_path = entry.path().join("stat");
        let stat = match std::fs::read_to_string(&stat_path) {
            Ok(stat) => stat,
            Err(err) if proc_stat_read_is_disappearance(&err) => continue,
            Err(err) => return Err(err),
        };
        // comm may contain spaces and parentheses; the final ')' starts the
        // fixed fields: state, ppid, pgrp, ...
        let Some((_, fields)) = stat.rsplit_once(") ") else {
            continue;
        };
        let mut fields = fields.split_whitespace();
        let state = fields.next();
        let _ppid = fields.next();
        let member_pgid = fields.next().and_then(|value| value.parse::<u32>().ok());
        if member_pgid == Some(pgid) && state != Some("Z") {
            return Ok(true);
        }
    }
    Ok(false)
}

fn signal_owned_group(pgid: u32, signal: libc::c_int) -> io::Result<bool> {
    if !group_has_live_member(pgid)? {
        return Ok(false);
    }
    // SAFETY: `kill` takes plain integers and touches no Rust memory; the group is one we own.
    if unsafe { libc::kill(-(pgid as i32), signal) } == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        // The group vanished between confirmation and signalling.
        Some(libc::ESRCH) => Ok(false),
        Some(libc::EPERM) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("cannot signal owned process group {pgid}: {err}"),
        )),
        _ => Err(err),
    }
}

/// Join failures (panic/cancel) are errors, never "gone".
fn join_error(error: tokio::task::JoinError) -> io::Error {
    io::Error::other(format!("blocking /proc check failed: {error}"))
}

/// `group_has_live_member` off the async workers: it walks all of `/proc`.
async fn group_has_live_member_blocking(pgid: u32) -> io::Result<bool> {
    tokio::task::spawn_blocking(move || group_has_live_member(pgid))
        .await
        .map_err(join_error)?
}

/// `signal_owned_group` off the async workers. The liveness check and the
/// kill stay in one closure so the check-then-signal pgid-reuse guard holds.
async fn signal_owned_group_blocking(pgid: u32, signal: libc::c_int) -> io::Result<bool> {
    tokio::task::spawn_blocking(move || signal_owned_group(pgid, signal))
        .await
        .map_err(join_error)?
}

async fn reaped_and_group_gone(child: &mut Child, pgid: u32, until: Instant) -> io::Result<bool> {
    let mut reaped = false;
    loop {
        if !reaped && child.try_wait()?.is_some() {
            reaped = true;
        }
        if reaped && !group_has_live_member_blocking(pgid).await? {
            return Ok(true);
        }
        if Instant::now() >= until {
            return Ok(false);
        }
        tokio::time::sleep(GROUP_POLL_INTERVAL).await;
    }
}

/// Terminate only the spawn-captured process group and confirm its cleanup.
///
/// The direct child is always reaped before success.  A false result means
/// TERM sufficed; true means SIGKILL was required.  Any inability to prove
/// cleanup (including EPERM) is an error rather than a successful outcome.
pub async fn cleanup_owned_group(
    child: &mut Child,
    pgid: u32,
    grace: Duration,
) -> io::Result<bool> {
    signal_owned_group_blocking(pgid, libc::SIGTERM).await?;
    if reaped_and_group_gone(child, pgid, Instant::now() + grace).await? {
        return Ok(false);
    }

    // Even if TERM raced with normal exit, a remaining live member is still
    // in the captured group and may be killed.  Never use a post-wait child
    // id here: it is absent after reaping and could name an unrelated group.
    let kill_sent = signal_owned_group_blocking(pgid, libc::SIGKILL).await?;
    if reaped_and_group_gone(child, pgid, Instant::now() + GROUP_KILL_CONFIRM_TIMEOUT).await? {
        return Ok(kill_sent);
    }

    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("owned process group {pgid} was not confirmed clean"),
    ))
}

/// Why [`spawn_owned_group`] failed.
#[derive(Debug)]
pub enum OwnedSpawnError {
    Io(io::Error),
    /// The child exited before its pid (also its group id) could be captured.
    NoPid,
}

/// The only place a child process is created. The child leads a new process
/// group whose id (the pid) is captured here and returned, because `Child::id`
/// is absent once the leader is reaped. stdout is always piped.
pub fn spawn_owned_group(
    program: &OsStr,
    args: &[String],
    stdin: Stdio,
    stderr: Stdio,
) -> Result<(Child, u32), OwnedSpawnError> {
    let child = Command::new(program)
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(stderr)
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(OwnedSpawnError::Io)?;
    let pgid = child.id().ok_or(OwnedSpawnError::NoPid)?;
    Ok((child, pgid))
}

/// Start a program that hands over to something that must outlive us
/// (`xdg-open` starting a browser): its own group, never signalled, reaped by
/// tokio. Fails only if it does not start or exits unsuccessfully within
/// `wait`.
pub async fn run_detached(program: &OsStr, args: &[String], wait: Duration) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(false)
        .spawn()?;
    match tokio::time::timeout(wait, child.wait()).await {
        Ok(status) => match status?.success() {
            true => Ok(()),
            false => Err(io::Error::other("it exited with an error")),
        },
        Err(_) => Ok(()),
    }
}

/// Replace this process with `program`. Returns only if that failed.
pub fn exec_program(program: &Path, args: &[String]) -> io::Error {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(program).args(args).exec()
}

/// Read at most `max` bytes; more than that is an error, never truncation.
pub async fn drain_limited<R>(reader: R, max: usize) -> io::Result<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut bytes = Vec::new();
    reader.take(max as u64 + 1).read_to_end(&mut bytes).await?;
    if bytes.len() > max {
        return Err(io::Error::other("command output exceeded limit"));
    }
    Ok(bytes)
}

/// Join a pipe-reader task until `deadline`. Returns its result, or `None` if
/// it was still pending at the deadline (it is then aborted and joined).
pub async fn join_drain<T>(
    handle: &mut tokio::task::JoinHandle<T>,
    deadline: tokio::time::Instant,
) -> Option<Result<T, tokio::task::JoinError>> {
    if let Ok(result) = tokio::time::timeout_at(deadline, &mut *handle).await {
        return Some(result);
    }
    handle.abort();
    let _ = handle.await;
    None
}

#[derive(Default)]
struct TrackerInner {
    failures: Mutex<BTreeMap<u32, String>>,
    cleared: Notify,
}

/// Unconfirmed local process groups, keyed by pgid, owned by one coordinator.
/// An entry stays until its group is proven gone, so shutdown is never
/// reported as confirmed while one may still be alive, but one transient
/// failure does not poison later shutdowns. Clones share the same state.
#[derive(Clone, Default)]
pub struct CleanupTracker {
    inner: Arc<TrackerInner>,
}

impl std::fmt::Debug for CleanupTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CleanupTracker")
            .field("pending", &self.first_failure())
            .finish()
    }
}

impl CleanupTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an unconfirmed group and keep re-checking it in the background
    /// until it is proven gone. Must be called from within a tokio runtime.
    pub fn note_failure(&self, pgid: u32, error: &io::Error) {
        self.note_failure_with(pgid, error, move || reconfirm_owned_group(pgid));
    }

    pub(crate) fn note_failure_with<F>(&self, pgid: u32, error: &io::Error, confirm: F)
    where
        F: Fn() -> bool + Clone + Send + 'static,
    {
        self.inner
            .failures
            .lock()
            .expect("cleanup failure mutex poisoned")
            .insert(pgid, error.to_string());
        let inner = self.inner.clone();
        tokio::spawn(async move {
            retry_until_confirmed(confirm).await;
            inner
                .failures
                .lock()
                .expect("cleanup failure mutex poisoned")
                .remove(&pgid);
            inner.cleared.notify_waiters();
        });
    }

    /// The first (lowest pgid) still-unconfirmed failure, if any.
    pub fn first_failure(&self) -> Option<String> {
        self.inner
            .failures
            .lock()
            .ok()
            .and_then(|failures| failures.values().next().cloned())
    }

    /// Resolve once no failure is pending.
    pub async fn wait_clear(&self) {
        loop {
            // Created before the check, so a removal in between is not lost.
            let notified = self.inner.cleared.notified();
            if self.first_failure().is_none() {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_read_esrch_is_disappearance() {
        let err = io::Error::from_raw_os_error(libc::ESRCH);

        assert!(proc_stat_read_is_disappearance(&err));
    }

    #[test]
    fn proc_stat_read_not_found_is_disappearance() {
        let err = io::Error::from(io::ErrorKind::NotFound);

        assert!(proc_stat_read_is_disappearance(&err));
    }

    #[test]
    fn proc_stat_read_other_errors_are_not_disappearance() {
        for errno in [libc::EPERM, libc::EACCES, libc::EIO] {
            let err = io::Error::from_raw_os_error(errno);

            assert!(!proc_stat_read_is_disappearance(&err), "errno {errno}");
        }
    }
}

#[cfg(test)]
mod tracker_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn trackers_are_isolated_and_wait_clear_wakes() {
        let a = CleanupTracker::new();
        let b = CleanupTracker::new();
        let gone = Arc::new(AtomicBool::new(false));
        let flag = gone.clone();
        // The confirm closure is injected: no real process group is signalled.
        a.note_failure_with(1, &io::Error::other("boom"), move || {
            flag.load(Ordering::SeqCst)
        });
        assert_eq!(a.first_failure().as_deref(), Some("boom"));
        assert_eq!(b.first_failure(), None);
        b.wait_clear().await;
        gone.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(5), a.wait_clear())
            .await
            .expect("wait_clear wakes once the group is confirmed gone");
        assert_eq!(a.first_failure(), None);
    }
}
