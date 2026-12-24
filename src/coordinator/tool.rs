use crate::{
    catalog_transport::{self as transport, OneShotOutcome},
    model::*,
    process_group::CleanupTracker,
};
use std::{path::PathBuf, time::Duration};

/// An external program plus the tracker that owns its unconfirmed cleanups.
#[derive(Debug, Clone)]
pub(super) struct Tool {
    pub(super) path: PathBuf,
    pub(super) cleanup: CleanupTracker,
}

impl Tool {
    pub(super) fn new(path: &std::path::Path, cleanup: &CleanupTracker) -> Self {
        Self {
            path: path.to_path_buf(),
            cleanup: cleanup.clone(),
        }
    }
}

pub(super) async fn output(
    tool: &Tool,
    args: Vec<String>,
    cancel: CancelRx,
) -> Result<String, String> {
    checked(tool, &args, DISCOVERY_TIMEOUT, cancel).await
}

/// stdout of a command that exited successfully.
pub(super) async fn checked(
    tool: &Tool,
    args: &[String],
    timeout: Duration,
    cancel: CancelRx,
) -> Result<String, String> {
    match transport::run_cancellable(tool.path.as_os_str(), args, timeout, cancel, &tool.cleanup)
        .await
    {
        OneShotOutcome::Completed {
            exit_ok: true,
            stdout,
        } => Ok(stdout),
        OneShotOutcome::Completed { .. } => Err(
            "Could not talk to the phone (adb reported an error). Check its connection, then press Refresh."
                .into(),
        ),
        OneShotOutcome::TimedOut => Err(
            "The phone did not answer in time. Check its connection, then press Refresh.".into(),
        ),
        OneShotOutcome::SpawnFailed(_) => {
            Err("Could not run adb. Check that it is installed.".into())
        }
    }
}

/// stdout of an adb command regardless of its exit status (`adb pair` and
/// `adb connect` report failures as text).
pub(super) async fn adb_text(
    adb: &Tool,
    args: &[String],
    timeout: Duration,
    cancel: CancelRx,
) -> Result<String, String> {
    match transport::run_cancellable(adb.path.as_os_str(), args, timeout, cancel, &adb.cleanup)
        .await
    {
        OneShotOutcome::Completed { stdout, .. } => Ok(stdout),
        OneShotOutcome::TimedOut => Err("The phone did not answer in time. Try again.".into()),
        OneShotOutcome::SpawnFailed(_) => {
            Err("Could not run adb. Check that it is installed.".into())
        }
    }
}
