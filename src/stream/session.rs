//! Streaming session lifecycle and state.
//!
//! [`StreamManager`] allows **one stream per app per phone**, up to the
//! `max_apps_per_phone` setting for each phone. A phone is identified by its
//! physical `phone_key` (`LaunchTarget::history_key`), which is stable across
//! USB and Wi-Fi; each session also remembers the transport `serial` it was
//! launched over, so `device_lost` only stops streams whose own connection
//! dropped. It gates every launch
//! against a freshly re-checked [`LaunchContext`] (device presence, adb
//! authorization, Android user, catalog freshness) and the manager's own
//! quitting flag, in that exact order, and never asks the [`ProcessRunner`] to
//! spawn when a gate rejects the launch. A successful launch records the
//! launch in local [`History`], tracks the owned child, emits
//! [`StreamEvent::Started`], and spawns a watcher task that — when the child
//! finishes with confirmed cleanup — drops the session from the active map and
//! emits [`StreamEvent::Ended`] with the reason recorded for it (Exited by
//! default; Stopped / DeviceLost / Quit when requested). A failed or lost wait
//! outcome still emits its diagnostic `Ended` event, but retains the owned
//! session because cleanup is unconfirmed.
//!
//! All shared state lives behind an `Arc<std::sync::Mutex<..>>`; no lock is
//! ever held across an `.await`. [`StreamManager::launch`] and
//! [`StreamManager::quit`] must be called inside a Tokio runtime (they spawn
//! tasks / use `tokio::time`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use crate::model::{
    DeviceState, EndReason, ExitKind, History, HistoryEntry, LaunchContext, LaunchError,
    LaunchRequest, ProcessLimits, ProcessOutcome, ProcessRunner, SessionId, StreamEvent,
    ValidSettings, QUIT_TIMEOUT,
};

/// How often `quit` re-checks the active map while waiting for streams to end.
const QUIT_POLL_INTERVAL: Duration = Duration::from_millis(20);
/// One live stream owned by the manager.
struct Active {
    // The session id is the map key, so re-keying the phone can never orphan
    // its watcher.
    /// Physical phone identity (`Device::phone_key`).
    phone_key: String,
    /// adb connection serial this stream runs over.
    serial: String,
    package: String,
    /// Stop signal for the owned child. `None` once stop has been requested
    /// (a `oneshot` sender can fire only once).
    stop: Option<oneshot::Sender<()>>,
    /// Reason to report when this stream ends. Defaults to `Exited`; set by
    /// `stop` / `device_lost` / `quit` before the stop signal is sent, and read
    /// by the watcher after the child is gone.
    reason: Arc<Mutex<EndReason>>,
}

/// Mutable manager state guarded by one std mutex.
struct State {
    /// Active streams by session id (at most a handful per phone).
    sessions: HashMap<SessionId, Active>,
    /// Monotonic session id counter.
    next_id: u64,
    /// Once set, every further launch is rejected with `Quitting`.
    quitting: bool,
}

/// Supervises scrcpy streams (one per app per phone, limited per phone) and
/// reports lifecycle events.
pub struct StreamManager<R: ProcessRunner> {
    runner: Arc<R>,
    scrcpy_program: PathBuf,
    events: UnboundedSender<StreamEvent>,
    limits: ProcessLimits,
    state: Arc<Mutex<State>>,
}

impl<R: ProcessRunner> StreamManager<R> {
    /// Create a manager that spawns children with `runner`, builds scrcpy
    /// argv for `scrcpy_program`, applies `limits` to each child, and reports
    /// lifecycle events on `events`.
    pub fn new(
        runner: R,
        scrcpy_program: impl Into<PathBuf>,
        events: UnboundedSender<StreamEvent>,
        limits: ProcessLimits,
    ) -> Self {
        Self {
            runner: Arc::new(runner),
            scrcpy_program: scrcpy_program.into(),
            events,
            limits,
            state: Arc::new(Mutex::new(State {
                sessions: HashMap::new(),
                next_id: 1,
                quitting: false,
            })),
        }
    }

    /// Launch a stream for `req` after re-checking `ctx`.
    ///
    /// Gates are applied in this exact order, and the runner is never asked to
    /// spawn when any of them rejects:
    ///   1. manager quitting → `Quitting`
    ///   2. device not connected → `Disconnected`
    ///   3. device not authorized → `NotAuthorized`
    ///   4. current user != requested user → `UserChanged`
    ///   5. catalog no longer current → `StaleCatalog`
    ///   6. this app already streaming from this phone → `AlreadyStreaming`
    ///   7. the phone already has `max_apps_per_phone` streams → `AppLimit`
    ///   8. invalid serial/package → `Argv`
    ///   9. spawn failed → `Spawn` (history is left untouched)
    ///
    /// On success the launch is recorded in `history` (with `now_ms`), the
    /// session is tracked, `Started` is emitted, and a watcher is spawned.
    /// Must be called inside a Tokio runtime.
    pub fn launch(
        &self,
        req: LaunchRequest,
        ctx: LaunchContext,
        settings: &ValidSettings,
        history: &mut History,
        now_ms: u64,
    ) -> Result<SessionId, LaunchError> {
        let mut st = self.state.lock().unwrap();

        // --- gates (exact order; no runner call on rejection) ---
        if st.quitting {
            return Err(LaunchError::Quitting);
        }
        match ctx.device_state {
            None => return Err(LaunchError::Disconnected),
            Some(DeviceState::Authorized) => {}
            Some(_) => return Err(LaunchError::NotAuthorized),
        }
        if ctx.current_user != Some(req.user) {
            return Err(LaunchError::UserChanged);
        }
        if !ctx.catalog_current {
            return Err(LaunchError::StaleCatalog);
        }
        let phone_key = req.target.history_key.clone();
        if st
            .sessions
            .values()
            .any(|a| a.phone_key == phone_key && a.package == req.target.package)
        {
            return Err(LaunchError::AlreadyStreaming);
        }
        // Checked under the same lock as the insert below, so two launches
        // can never both pass the limit.
        let limit = settings.get().max_apps_per_phone;
        if count_for(&st, &phone_key) >= limit as usize {
            return Err(LaunchError::AppLimit { limit });
        }

        // --- build argv (may reject with Argv), then spawn ---
        let spec = crate::stream::scrcpy_command(&self.scrcpy_program, settings, &req.target)?;
        // Spawn failures must leave history untouched: record only afterwards.
        let running = self.runner.spawn(&spec, self.limits)?;

        history.record_launch(HistoryEntry {
            serial: req.target.history_key.clone(),
            user: req.user,
            package: req.target.package.clone(),
            launched_at_ms: now_ms,
        });

        let id = SessionId(st.next_id);
        st.next_id += 1;

        let reason = Arc::new(Mutex::new(EndReason::Exited));
        let serial = req.target.serial.clone();
        let package = req.target.package.clone();

        st.sessions.insert(
            id,
            Active {
                phone_key,
                serial: serial.clone(),
                package: package.clone(),
                stop: Some(running.stop),
                reason: Arc::clone(&reason),
            },
        );

        let _ = self.events.send(StreamEvent::Started {
            id,
            serial: serial.clone(),
            package: package.clone(),
        });

        tokio::spawn(watch(
            Arc::clone(&self.state),
            self.events.clone(),
            reason,
            running.done,
            Arc::clone(&self.runner),
            running.pid,
            id,
            serial,
            package,
        ));

        Ok(id)
    }

    /// Request a user-initiated Stop of `package` streaming from the phone
    /// `phone_key`.
    ///
    /// Records reason `Stopped` and signals that child only; other apps on the
    /// same phone keep running. Returns `false` if that app is not streaming.
    pub fn stop(&self, phone_key: &str, package: &str) -> bool {
        let mut st = self.state.lock().unwrap();
        let mut any = false;
        for active in st.sessions.values_mut() {
            if active.phone_key == phone_key && active.package == package {
                end(active, EndReason::Stopped);
                any = true;
            }
        }
        any
    }

    /// React to the adb connection `serial` disconnecting / losing
    /// authorization.
    ///
    /// Records reason `DeviceLost` and signals every stream running over that
    /// connection; streams of the same phone over another connection keep
    /// running. Returns `false` if no stream uses that connection.
    pub fn device_lost(&self, serial: &str) -> bool {
        let mut st = self.state.lock().unwrap();
        let mut any = false;
        for active in st.sessions.values_mut() {
            if active.serial == serial {
                end(active, EndReason::DeviceLost);
                any = true;
            }
        }
        any
    }

    /// Begin shutdown: reject every later launch, stop all active streams with
    /// reason `Quit`, then wait (up to [`QUIT_TIMEOUT`]) for them to end.
    ///
    /// Returns the number of streams still active at the deadline (0 on a clean
    /// drain). Must be called inside a Tokio runtime.
    pub async fn quit(&self) -> usize {
        {
            let mut st = self.state.lock().unwrap();
            st.quitting = true;
            for active in st.sessions.values_mut() {
                end(active, EndReason::Quit);
            }
        }

        let deadline = tokio::time::Instant::now() + QUIT_TIMEOUT;
        loop {
            if self.active_count() == 0 {
                return 0;
            }
            if tokio::time::Instant::now() >= deadline {
                return self.active_count();
            }
            tokio::time::sleep(QUIT_POLL_INTERVAL).await;
        }
    }

    /// Whether any stream is currently active (Running or Stopping) on the
    /// phone `phone_key`.
    pub fn is_active(&self, phone_key: &str) -> bool {
        count_for(&self.state.lock().unwrap(), phone_key) > 0
    }

    /// Whether `package` is currently streaming (Running or Stopping) from
    /// the phone `phone_key`.
    pub fn is_app_active(&self, phone_key: &str, package: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .sessions
            .values()
            .any(|a| a.phone_key == phone_key && a.package == package)
    }

    /// Number of active streams from the phone `phone_key`.
    pub fn active_count_for(&self, phone_key: &str) -> usize {
        count_for(&self.state.lock().unwrap(), phone_key)
    }

    /// Number of active streams across all phones.
    pub fn active_count(&self) -> usize {
        self.state.lock().unwrap().sessions.len()
    }

    /// The distinct adb connection serials that currently carry a stream.
    pub fn active_serials(&self) -> std::collections::BTreeSet<String> {
        let st = self.state.lock().unwrap();
        st.sessions.values().map(|a| a.serial.clone()).collect()
    }

    /// Active apps per phone: `phone_key` -> packages. This is the single
    /// source of truth for what the UI shows as running.
    pub fn snapshot(
        &self,
    ) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
        let st = self.state.lock().unwrap();
        let mut out: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
            Default::default();
        for a in st.sessions.values() {
            out.entry(a.phone_key.clone())
                .or_default()
                .insert(a.package.clone());
        }
        out
    }

    /// The hardware id of the phone behind connection `serial` became known:
    /// streams launched under the provisional key `from` over that connection
    /// now belong to phone `to`.
    pub fn rekey_phone(&self, serial: &str, from: &str, to: &str) {
        let mut st = self.state.lock().unwrap();
        for a in st.sessions.values_mut() {
            if a.serial == serial && a.phone_key == from {
                a.phone_key = to.to_owned();
            }
        }
    }
}

fn count_for(st: &State, phone_key: &str) -> usize {
    st.sessions
        .values()
        .filter(|a| a.phone_key == phone_key)
        .count()
}

/// Record why a stream ends and signal its child (a `oneshot` fires once).
fn end(active: &mut Active, reason: EndReason) {
    *active.reason.lock().unwrap() = reason;
    if let Some(tx) = active.stop.take() {
        let _ = tx.send(());
    }
}

/// Await one child's outcome and emit `Ended`.
///
/// A dropped outcome channel is reported as `WaitFailed("lost")`. Failed waits
/// leave the matching owned session active: emitting diagnostics is not cleanup
/// confirmation. The watcher then keeps asking the runner to re-confirm the
/// group with backoff; once it is proven gone, the session is released and a
/// second `Ended` reports the confirmed end. All other outcomes remove the
/// session by its unique id (so a relaunch of the same app is never removed). The end reason is whatever was last
/// recorded for it (Exited unless stop/device_lost/quit changed it).
#[allow(clippy::too_many_arguments)]
async fn watch<R: ProcessRunner>(
    state: Arc<Mutex<State>>,
    events: UnboundedSender<StreamEvent>,
    reason: Arc<Mutex<EndReason>>,
    done: oneshot::Receiver<ProcessOutcome>,
    runner: Arc<R>,
    pid: u32,
    id: SessionId,
    serial: String,
    package: String,
) {
    let outcome = match done.await {
        Ok(outcome) => outcome,
        Err(_) => ProcessOutcome {
            kind: ExitKind::WaitFailed("lost".into()),
            output_tail: String::new(),
            output_bytes_total: 0,
        },
    };

    {
        let mut st = state.lock().unwrap();
        if !matches!(&outcome.kind, ExitKind::WaitFailed(_)) {
            st.sessions.remove(&id);
        }
    }

    let unconfirmed = matches!(&outcome.kind, ExitKind::WaitFailed(_));
    let _ = events.send(StreamEvent::Ended {
        id,
        serial: serial.clone(),
        package: package.clone(),
        reason: *reason.lock().unwrap(),
        outcome,
    });
    if !unconfirmed {
        return;
    }

    // Cleanup was not confirmed. Keep the phone reserved, but do not keep it
    // reserved forever: retry confirmation until the group is proven gone.
    crate::stream::process::retry_until_confirmed(move || runner.confirm_cleanup(pid)).await;

    let released = {
        let mut st = state.lock().unwrap();
        st.sessions.remove(&id).is_some()
    };
    if released {
        let _ = events.send(StreamEvent::Ended {
            id,
            serial,
            package,
            reason: *reason.lock().unwrap(),
            outcome: ProcessOutcome {
                kind: ExitKind::Killed,
                output_tail: "cleanup confirmed after retry".into(),
                output_bytes_total: 0,
            },
        });
    }
}
