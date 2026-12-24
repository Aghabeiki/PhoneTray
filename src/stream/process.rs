//! Process supervision for streaming sessions.
//!
//! `TokioRunner` spawns each child in a process group owned by the runner.
//! Cleanup always confirms that group has no live members before publishing an
//! outcome; inherited stdout/stderr descriptors are not used as that proof.

use std::collections::VecDeque;
use std::future::pending;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;
use tokio::sync::{oneshot, Mutex};

pub use crate::process_group::{
    cleanup_owned_group, reconfirm_owned_group, retry_until_confirmed, GROUP_KILL_CONFIRM_TIMEOUT,
    OUTPUT_DRAIN_TIMEOUT,
};
use crate::process_group::{join_drain, spawn_owned_group, OwnedSpawnError};

use crate::model::{
    CommandSpec, ExitKind, ProcessLimits, ProcessOutcome, ProcessRunner, RunningProcess, SpawnError,
};

/// Fixed-size read chunk for draining child output.
const DRAIN_CHUNK: usize = 8192;

/// Real [`ProcessRunner`]: owns children in their own process group.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokioRunner;

impl ProcessRunner for TokioRunner {
    fn spawn(
        &self,
        spec: &CommandSpec,
        limits: ProcessLimits,
    ) -> Result<RunningProcess, SpawnError> {
        let (child, pgid) = spawn_owned_group(
            spec.program.as_os_str(),
            &spec.args,
            Stdio::null(),
            Stdio::piped(),
        )
        .map_err(|err| match err {
            OwnedSpawnError::Io(err) if err.kind() == io::ErrorKind::NotFound => {
                SpawnError::NotFound
            }
            OwnedSpawnError::Io(err) => SpawnError::Other(err.to_string()),
            OwnedSpawnError::NoPid => SpawnError::Other("child exited before pid was known".into()),
        })?;

        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<ProcessOutcome>();
        tokio::spawn(supervise(child, pgid, limits, stop_rx, done_tx));

        Ok(RunningProcess {
            pid: pgid,
            stop: stop_tx,
            done: done_rx,
        })
    }

    fn confirm_cleanup(&self, pid: u32) -> bool {
        reconfirm_owned_group(pid)
    }
}

/// Bounded ring that keeps only the last `cap` bytes while counting the total.
struct TailRing {
    cap: usize,
    buf: VecDeque<u8>,
    total: u64,
}

impl TailRing {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            buf: VecDeque::with_capacity(cap.min(DRAIN_CHUNK)),
            total: 0,
        }
    }

    fn push(&mut self, data: &[u8]) {
        self.total = self.total.saturating_add(data.len() as u64);
        if self.cap == 0 {
            return;
        }
        if data.len() >= self.cap {
            self.buf.clear();
            self.buf.extend(&data[data.len() - self.cap..]);
            return;
        }
        while self.buf.len() + data.len() > self.cap {
            self.buf.pop_front();
        }
        self.buf.extend(data);
    }

    fn tail_bytes(&self) -> Vec<u8> {
        self.buf.iter().copied().collect()
    }
}

async fn drain<R: AsyncRead + Unpin>(reader: Option<R>, ring: Arc<Mutex<TailRing>>) {
    let mut reader = match reader {
        Some(reader) => reader,
        None => return,
    };
    let mut buf = [0u8; DRAIN_CHUNK];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => ring.lock().await.push(&buf[..n]),
            Err(_) => break,
        }
    }
}

fn own_exit_kind(status: ExitStatus) -> ExitKind {
    if let Some(code) = status.code() {
        ExitKind::Exited(code)
    } else if let Some(sig) = status.signal() {
        ExitKind::Signaled(sig)
    } else {
        ExitKind::WaitFailed("child exited without a code or signal".into())
    }
}

async fn supervise(
    mut child: Child,
    pgid: u32,
    limits: ProcessLimits,
    stop_rx: oneshot::Receiver<()>,
    done_tx: oneshot::Sender<ProcessOutcome>,
) {
    let ring = Arc::new(Mutex::new(TailRing::new(limits.output_tail_bytes)));
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // Start draining before waiting for any lifecycle event.  In particular,
    // a child which fills both pipes before exiting must never block in wait.
    let mut drain_out = tokio::spawn(drain(stdout, ring.clone()));
    let mut drain_err = tokio::spawn(drain(stderr, ring.clone()));

    let stop_fut = async {
        if stop_rx.await.is_err() {
            pending::<()>().await;
        }
    };
    let timeout_fut = async {
        match limits.max_runtime {
            Some(d) => tokio::time::sleep(d).await,
            None => pending::<()>().await,
        }
    };
    tokio::pin!(stop_fut);
    tokio::pin!(timeout_fut);

    let (kind, requested_kind) = tokio::select! {
        status = child.wait() => match status {
            Ok(status) => (own_exit_kind(status), None),
            Err(err) => (ExitKind::WaitFailed(err.to_string()), None),
        },
        _ = &mut stop_fut => (ExitKind::Stopped, Some(ExitKind::Stopped)),
        _ = &mut timeout_fut => (ExitKind::TimedOut, Some(ExitKind::TimedOut)),
    };

    let kind = match cleanup_owned_group(&mut child, pgid, limits.stop_grace).await {
        Ok(escalated) => match requested_kind {
            Some(_) if escalated => ExitKind::Killed,
            Some(requested) => requested,
            None => kind,
        },
        Err(err) => ExitKind::WaitFailed(err.to_string()),
    };

    // Inherited descriptors can remain open after confirmed group cleanup.
    // Use one deadline for both readers.  A completed handle is awaited only
    // once; only handles still pending at expiry are aborted and then joined.
    let deadline = tokio::time::Instant::now() + OUTPUT_DRAIN_TIMEOUT;
    join_drain(&mut drain_out, deadline).await;
    join_drain(&mut drain_err, deadline).await;

    let ring = ring.lock().await;
    let outcome = ProcessOutcome {
        kind,
        output_tail: String::from_utf8_lossy(&ring.tail_bytes()).into_owned(),
        output_bytes_total: ring.total,
    };
    let _ = done_tx.send(outcome);
}
