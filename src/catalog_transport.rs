//! Bounded, shell-free adb transport for the catalog helper.

use crate::{
    model::{self, CatalogError, PhoneError, RequestTag, UserId},
    phone::{self, catalog::collect_catalog},
    process_group::{
        cleanup_owned_group, drain_limited, join_drain, spawn_owned_group, CleanupTracker,
        OwnedSpawnError, OUTPUT_DRAIN_TIMEOUT,
    },
};
use std::{ffi::OsStr, path::Path, process::Stdio, time::Duration};
use tokio::{process::Child, time::Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OneShotOutcome {
    Completed { exit_ok: bool, stdout: String },
    TimedOut,
    SpawnFailed(String),
}

/// One-shot run with its own private [`CleanupTracker`]. Tests and callers
/// with no shutdown to coordinate use this; the coordinator passes its own
/// tracker to [`run_cancellable`] so unconfirmed cleanups block shutdown.
pub async fn run_one_shot(program: &OsStr, args: &[String], timeout: Duration) -> OneShotOutcome {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    run_cancellable(program, args, timeout, rx, &CleanupTracker::new()).await
}

pub async fn cancelled(rx: &mut model::CancelRx) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            break;
        }
    }
}

/// Join a pipe reader only for the bounded inherited-descriptor drain period.
async fn bounded_output(
    reader: &mut tokio::task::JoinHandle<Result<Vec<u8>, std::io::Error>>,
) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + OUTPUT_DRAIN_TIMEOUT;
    match join_drain(reader, deadline).await {
        Some(Ok(Ok(bytes))) => Ok(bytes),
        Some(Ok(Err(error))) => Err(error.to_string()),
        Some(Err(error)) => Err(error.to_string()),
        None => Err("command output drain timed out".into()),
    }
}

async fn cleanup_local_child(
    child: &mut Child,
    pgid: u32,
    cleanup: &CleanupTracker,
) -> Result<(), String> {
    match cleanup_owned_group(child, pgid, Duration::from_millis(250)).await {
        Ok(_) => Ok(()),
        Err(error) => {
            cleanup.note_failure(pgid, &error);
            Err(format!("local process cleanup was not confirmed: {error}"))
        }
    }
}

pub async fn run_cancellable(
    program: &OsStr,
    args: &[String],
    timeout: Duration,
    mut cancel: model::CancelRx,
    cleanup: &CleanupTracker,
) -> OneShotOutcome {
    if *cancel.borrow() {
        return OneShotOutcome::TimedOut;
    }
    let (mut child, pgid) = match spawn_owned_group(program, args, Stdio::inherit(), Stdio::null())
    {
        Ok(spawned) => spawned,
        Err(OwnedSpawnError::Io(e)) => return OneShotOutcome::SpawnFailed(e.to_string()),
        Err(OwnedSpawnError::NoPid) => {
            return OneShotOutcome::SpawnFailed("child exited before pid was known".into())
        }
    };
    let stdout = child.stdout.take().expect("piped stdout");
    let mut output = tokio::spawn(drain_limited(stdout, model::MAX_RECORD_BYTES));
    let event = tokio::select! {
        _ = cancelled(&mut cancel) => OneShotOutcome::TimedOut,
        _ = tokio::time::sleep(timeout) => OneShotOutcome::TimedOut,
        status = child.wait() => match status {
            Ok(status) => OneShotOutcome::Completed { exit_ok: status.success(), stdout: String::new() },
            Err(error) => OneShotOutcome::SpawnFailed(error.to_string()),
        },
    };

    if let Err(error) = cleanup_local_child(&mut child, pgid, cleanup).await {
        output.abort();
        let _ = output.await;
        return OneShotOutcome::SpawnFailed(error);
    }
    let bytes = match bounded_output(&mut output).await {
        Ok(bytes) => bytes,
        Err(error) => return OneShotOutcome::SpawnFailed(error),
    };
    match event {
        OneShotOutcome::Completed { exit_ok, .. } => OneShotOutcome::Completed {
            exit_ok,
            stdout: String::from_utf8_lossy(&bytes).into_owned(),
        },
        outcome => outcome,
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperPaths {
    pub remote_dir: String,
    pub remote_jar: String,
}
pub fn helper_remote_paths(suffix: &str) -> Option<HelperPaths> {
    if !(8..=32).contains(&suffix.len())
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return None;
    }
    let dir = format!("/data/local/tmp/phone-tray-{suffix}");
    Some(HelperPaths {
        remote_jar: format!("{dir}/catalog-helper.jar"),
        remote_dir: dir,
    })
}
pub fn adb_push_args(
    serial: &str,
    local: &Path,
    paths: &HelperPaths,
) -> Result<Vec<String>, PhoneError> {
    phone::adb_current_user_args(serial).map(|_| {
        vec![
            "-s".into(),
            serial.into(),
            "push".into(),
            local.to_string_lossy().into_owned(),
            paths.remote_jar.clone(),
        ]
    })
}
pub fn adb_run_helper_args(
    serial: &str,
    paths: &HelperPaths,
    user: UserId,
) -> Result<Vec<String>, PhoneError> {
    phone::adb_current_user_args(serial).map(|_| {
        vec![
            "-s".into(),
            serial.into(),
            "shell".into(),
            "app_process".into(),
            format!("-Djava.class.path={}", paths.remote_jar),
            "/system/bin".into(),
            "CatalogHelper".into(),
            user.0.to_string(),
        ]
    })
}
pub fn adb_cleanup_args(serial: &str, paths: &HelperPaths) -> Result<Vec<String>, PhoneError> {
    phone::adb_current_user_args(serial).map(|_| {
        vec![
            "-s".into(),
            serial.into(),
            "shell".into(),
            "rm".into(),
            "-rf".into(),
            paths.remote_dir.clone(),
        ]
    })
}

/// Helper folders older than this are leftovers (an interrupted load, a
/// killed app, or a `mkdir` that timed out after it ran). A live load never
/// takes this long: the catalog itself is bounded to `MAX_CATALOG_SECS`.
pub const STALE_HELPER_MINUTES: u32 = 10;

/// Arguments that remove stale helper folders left on the phone:
/// `adb -s <serial> shell find /data/local/tmp -maxdepth 1 -type d -name
/// 'phone-tray-<32 chars>' -mtime +10m -exec rm -rf {} +`.
///
/// Only folders matching our exact naming (`helper_remote_paths`: the prefix
/// plus a 32-character suffix) directly inside `/data/local/tmp` and older
/// than `STALE_HELPER_MINUTES` are removed, so another tool's files and a load
/// in progress (even one from another computer) are never touched. The
/// pattern is single-quoted because `adb shell` runs it through the phone's
/// shell. `-mtime +Nm` is toybox's minutes form.
pub fn adb_sweep_stale_args(serial: &str) -> Result<Vec<String>, PhoneError> {
    phone::adb_current_user_args(serial).map(|_| {
        vec![
            "-s".into(),
            serial.into(),
            "shell".into(),
            "find".into(),
            "/data/local/tmp".into(),
            "-maxdepth".into(),
            "1".into(),
            "-type".into(),
            "d".into(),
            "-name".into(),
            format!("'phone-tray-{}'", "?".repeat(32)),
            "-mtime".into(),
            format!("+{STALE_HELPER_MINUTES}m"),
            "-exec".into(),
            "rm".into(),
            "-rf".into(),
            "{}".into(),
            "+".into(),
        ]
    })
}

async fn cleanup_with_program(
    program: &OsStr,
    serial: &str,
    paths: &HelperPaths,
    cleanup: &CleanupTracker,
) {
    // The phone may be disconnected.  This remote deletion is best effort and
    // cannot turn a local cleanup failure into success.
    if let Ok(args) = adb_cleanup_args(serial, paths) {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let _ = run_cancellable(program, &args, Duration::from_secs(5), rx, cleanup).await;
    }
}

async fn helper_child(
    program: &OsStr,
    serial: &str,
    paths: &HelperPaths,
    user: UserId,
) -> Result<(Child, u32), CatalogError> {
    let args =
        adb_run_helper_args(serial, paths, user).map_err(|e| CatalogError::Io(e.to_string()))?;
    spawn_owned_group(program, &args, Stdio::inherit(), Stdio::null()).map_err(|e| match e {
        OwnedSpawnError::Io(e) => CatalogError::Io(e.to_string()),
        OwnedSpawnError::NoPid => CatalogError::Io("helper exited before pid was known".into()),
    })
}

pub async fn load_catalog_via_program(
    program: &OsStr,
    serial: &str,
    local_jar: &Path,
    tag: RequestTag,
    cancel: phone::catalog::CancelRx,
    cleanup: &CleanupTracker,
) -> Result<model::CatalogResult, CatalogError> {
    if tag.serial != serial {
        return Err(CatalogError::Stale);
    }
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let suffix = format!(
        "{:08x}{:08x}{:08x}{:08x}",
        now.as_secs() as u32,
        now.subsec_nanos(),
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let paths = helper_remote_paths(&suffix)
        .ok_or_else(|| CatalogError::Io("could not allocate helper path".into()))?;
    if !local_jar.is_file() {
        return Err(CatalogError::Io("bundled catalog helper is absent".into()));
    }
    phone::adb_current_user_args(serial).map_err(|e| CatalogError::Io(e.to_string()))?;
    // Best effort: remove our own leftovers before creating a new folder.
    // A failure here never blocks loading the catalog.
    if let Ok(args) = adb_sweep_stale_args(serial) {
        let _ = run_cancellable(
            program,
            &args,
            Duration::from_secs(5),
            cancel.clone(),
            cleanup,
        )
        .await;
    }
    let mkdir = vec![
        "-s".into(),
        serial.into(),
        "shell".into(),
        "mkdir".into(),
        paths.remote_dir.clone(),
    ];
    let created = run_cancellable(
        program,
        &mkdir,
        Duration::from_secs(5),
        cancel.clone(),
        cleanup,
    )
    .await;
    if !matches!(created, OneShotOutcome::Completed { exit_ok: true, .. }) {
        return Err(CatalogError::Io("helper directory creation failed".into()));
    }
    let push =
        adb_push_args(serial, local_jar, &paths).map_err(|e| CatalogError::Io(e.to_string()))?;
    let pushed = run_cancellable(
        program,
        &push,
        Duration::from_secs(10),
        cancel.clone(),
        cleanup,
    )
    .await;
    if !matches!(pushed, OneShotOutcome::Completed { exit_ok: true, .. }) {
        cleanup_with_program(program, serial, &paths, cleanup).await;
        return Err(match pushed {
            OneShotOutcome::TimedOut => CatalogError::Timeout,
            OneShotOutcome::SpawnFailed(e) => CatalogError::Io(e),
            OneShotOutcome::Completed { .. } => CatalogError::Io("helper upload failed".into()),
        });
    }
    let result = match helper_child(program, serial, &paths, tag.user).await {
        Ok((mut child, pgid)) => {
            let deadline = Instant::now() + Duration::from_secs(model::MAX_CATALOG_SECS);
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| CatalogError::Io("helper stdout unavailable".into()))?;
            let mut collect = Box::pin(collect_catalog(stdout, tag, deadline, cancel.clone()));
            let mut wait_cancel = cancel.clone();
            // A leader exit is observed independently of EOF held by one of its
            // descendants.  Cleanup below closes owned inherited descriptors.
            enum Event<T> {
                Collected(T),
                Cancelled,
                TimedOut,
                Leader(std::io::Result<std::process::ExitStatus>),
            }
            let event = tokio::select! {
                result = &mut collect => Event::Collected(result),
                _ = cancelled(&mut wait_cancel) => Event::Cancelled,
                _ = tokio::time::sleep_until(deadline) => Event::TimedOut,
                status = child.wait() => Event::Leader(status),
            };
            let cleanup_result = cleanup_local_child(&mut child, pgid, cleanup).await;
            match cleanup_result {
                Err(error) => Err(CatalogError::Io(error)),
                Ok(()) => match event {
                    Event::Collected(result) => result,
                    Event::Cancelled => Err(CatalogError::Cancelled),
                    Event::TimedOut => Err(CatalogError::Timeout),
                    // A successful leader may race EOF.  Its descendants were
                    // already killed above, so only give their inherited pipe
                    // the bounded drain interval, never the catalog deadline.
                    Event::Leader(Ok(status)) if status.success() => {
                        match tokio::time::timeout(OUTPUT_DRAIN_TIMEOUT, &mut collect).await {
                            Ok(result) => result,
                            Err(_) => Err(CatalogError::Truncated),
                        }
                    }
                    Event::Leader(Ok(_)) => Err(CatalogError::Io("catalog helper failed".into())),
                    Event::Leader(Err(error)) => Err(CatalogError::Io(error.to_string())),
                },
            }
        }
        Err(error) => Err(error),
    };
    cleanup_with_program(program, serial, &paths, cleanup).await;
    result
}
