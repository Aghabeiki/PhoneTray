//! One update tool run to completion, with bounded output, in an owned
//! process group that is cleaned up on timeout and at Quit.

use crate::{
    catalog_transport::cancelled,
    model::CancelRx,
    process_group::{
        cleanup_owned_group, join_drain, spawn_owned_group, CleanupTracker, OwnedSpawnError,
        OUTPUT_DRAIN_TIMEOUT,
    },
};
use std::{ffi::OsStr, process::Stdio, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt};

/// How much of stderr is kept: the end says what went wrong.
const STDERR_TAIL: usize = 4 * 1024;

pub struct Output {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    Spawn,
    TimedOut,
    Cancelled,
    TooLarge,
    Cleanup,
}

/// Keep the last `max` bytes, reading to the end so the writer never blocks.
async fn tail(mut reader: impl AsyncRead + Unpin, max: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buffer = [0; 1024];
    while let Ok(n @ 1..) = reader.read(&mut buffer).await {
        kept.extend_from_slice(&buffer[..n]);
        let extra = kept.len().saturating_sub(max);
        kept.drain(..extra);
    }
    kept
}

/// Run `program`. More than `max` bytes of stdout is an error; the reader is
/// then dropped, so the program's next write fails and it ends.
pub async fn run(
    program: &OsStr,
    args: &[String],
    timeout: Duration,
    max: usize,
    mut cancel: CancelRx,
    cleanup: &CleanupTracker,
) -> Result<Output, RunError> {
    if *cancel.borrow() {
        return Err(RunError::Cancelled);
    }
    let (mut child, pgid) = spawn_owned_group(program, args, Stdio::null(), Stdio::piped())
        .map_err(|error| match error {
            OwnedSpawnError::Io(_) | OwnedSpawnError::NoPid => RunError::Spawn,
        })?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let mut out = tokio::spawn(crate::process_group::drain_limited(stdout, max));
    let mut err = tokio::spawn(tail(stderr, STDERR_TAIL));
    let status = tokio::select! {
        _ = cancelled(&mut cancel) => Err(RunError::Cancelled),
        _ = tokio::time::sleep(timeout) => Err(RunError::TimedOut),
        status = child.wait() => status.map_err(|_| RunError::Cleanup),
    };
    if let Err(error) = cleanup_owned_group(&mut child, pgid, Duration::from_millis(250)).await {
        cleanup.note_failure(pgid, &error);
        out.abort();
        err.abort();
        return Err(RunError::Cleanup);
    }
    let deadline = tokio::time::Instant::now() + OUTPUT_DRAIN_TIMEOUT;
    let stdout = join_drain(&mut out, deadline).await;
    let stderr = join_drain(&mut err, deadline).await;
    let status = status?;
    let stdout = match stdout {
        Some(Ok(Ok(bytes))) => bytes,
        _ => return Err(RunError::TooLarge),
    };
    Ok(Output {
        success: status.success(),
        stdout,
        stderr: stderr.and_then(Result::ok).unwrap_or_default(),
    })
}
