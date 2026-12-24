//! Tests for `stream::session::StreamManager` — one stream per phone, launch
//! gating in its exact order, lifecycle events, Stop / device-lost /
//! Quit reasons, and the quit drain timeout.
//!
//! No real adb/scrcpy/device: a `FakeRunner` records every `CommandSpec`, and
//! hands the test control of each child's stop receiver and done sender via a
//! shared `Vec`. It can also be told to fail every spawn, or to auto-complete a
//! child as soon as Stop is requested.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::sync::oneshot;

use phone_tray::model::{
    CommandSpec, DeviceState, EndReason, ExitKind, History, LaunchContext, LaunchError,
    LaunchRequest, LaunchTarget, ProcessLimits, ProcessOutcome, ProcessRunner, ProfileKind,
    RunningProcess, SessionId, Settings, SpawnError, StreamEvent, UserId, ValidSettings,
    DEFAULT_PROCESS_LIMITS, DEFAULT_SETTINGS,
};
use phone_tray::settings;
use phone_tray::stream::session::StreamManager;

const SCRCPY: &str = "/usr/bin/scrcpy";

// ───────────────────────────── Fake runner ─────────────────────────────

/// One owned child the test drives: the stop the manager holds arrives on
/// `stop_rx`; `done_tx` completes the child with an outcome.
struct FakeHandle {
    stop_rx: Option<oneshot::Receiver<()>>,
    done_tx: Option<oneshot::Sender<ProcessOutcome>>,
}

struct FakeInner {
    specs: Vec<CommandSpec>,
    handles: Vec<FakeHandle>,
    fail: Option<SpawnError>,
    /// When set, a child completes itself (ExitKind::Stopped) as soon as Stop
    /// is requested, instead of waiting for the test to drive `done_tx`.
    auto_complete_on_stop: bool,
    next_pid: u32,
    /// Whether `confirm_cleanup` reports an unconfirmed group as gone.
    confirms: bool,
    /// pids passed to `confirm_cleanup`, in call order.
    confirm_calls: Vec<u32>,
}

#[derive(Clone)]
struct FakeRunner {
    inner: Arc<Mutex<FakeInner>>,
}

impl FakeRunner {
    fn new() -> Self {
        Self::build(None, false)
    }

    fn with_failure(err: SpawnError) -> Self {
        Self::build(Some(err), false)
    }

    fn auto_stop() -> Self {
        Self::build(None, true)
    }

    fn build(fail: Option<SpawnError>, auto_complete_on_stop: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeInner {
                specs: Vec::new(),
                handles: Vec::new(),
                fail,
                auto_complete_on_stop,
                next_pid: 1000,
                confirms: false,
                confirm_calls: Vec::new(),
            })),
        }
    }

    fn spec_count(&self) -> usize {
        self.inner.lock().unwrap().specs.len()
    }

    fn spec(&self, idx: usize) -> CommandSpec {
        self.inner.lock().unwrap().specs[idx].clone()
    }

    /// True once the manager has requested Stop for child `idx`.
    fn stop_requested(&self, idx: usize) -> bool {
        let mut inner = self.inner.lock().unwrap();
        match inner.handles[idx].stop_rx.as_mut() {
            Some(rx) => matches!(rx.try_recv(), Ok(())),
            None => false,
        }
    }

    /// Complete child `idx` with `outcome` (simulating the process ending).
    fn complete(&self, idx: usize, outcome: ProcessOutcome) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(tx) = inner.handles[idx].done_tx.take() {
            let _ = tx.send(outcome);
        }
    }

    /// Make later `confirm_cleanup` calls report the group as gone.
    fn confirm_after_retry(&self) {
        self.inner.lock().unwrap().confirms = true;
    }

    fn confirm_calls(&self) -> Vec<u32> {
        self.inner.lock().unwrap().confirm_calls.clone()
    }

    /// Drop child `idx`'s outcome sender (simulating a lost watcher outcome).
    fn lose_outcome(&self, idx: usize) {
        self.inner.lock().unwrap().handles[idx].done_tx.take();
    }
}

impl ProcessRunner for FakeRunner {
    fn spawn(
        &self,
        spec: &CommandSpec,
        _limits: ProcessLimits,
    ) -> Result<RunningProcess, SpawnError> {
        let mut inner = self.inner.lock().unwrap();
        inner.specs.push(spec.clone());
        if let Some(err) = &inner.fail {
            return Err(err.clone());
        }

        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<ProcessOutcome>();
        let pid = inner.next_pid;
        inner.next_pid += 1;

        if inner.auto_complete_on_stop {
            // The child exits by itself the moment Stop is requested.
            tokio::spawn(async move {
                let _ = stop_rx.await;
                let _ = done_tx.send(ProcessOutcome {
                    kind: ExitKind::Stopped,
                    output_tail: String::new(),
                    output_bytes_total: 0,
                });
            });
            inner.handles.push(FakeHandle {
                stop_rx: None,
                done_tx: None,
            });
        } else {
            inner.handles.push(FakeHandle {
                stop_rx: Some(stop_rx),
                done_tx: Some(done_tx),
            });
        }

        Ok(RunningProcess {
            pid,
            stop: stop_tx,
            done: done_rx,
        })
    }

    fn confirm_cleanup(&self, pid: u32) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner.confirm_calls.push(pid);
        inner.confirms
    }
}

// ───────────────────────────── Helpers ─────────────────────────────

fn valid_settings() -> ValidSettings {
    settings::validate(DEFAULT_SETTINGS).expect("default settings are valid")
}

fn target(serial: &str, package: &str) -> LaunchTarget {
    LaunchTarget {
        serial: serial.to_string(),
        package: package.to_string(),
        phone_name: "Pixel 7".to_string(),
        app_label: "Example".to_string(),
        profile: ProfileKind::Phone,
        history_key: serial.to_string(),
        turn_screen_off: false,
    }
}

fn request(serial: &str, package: &str, user: u32) -> LaunchRequest {
    LaunchRequest {
        target: target(serial, package),
        user: UserId(user),
    }
}

fn ok_ctx(user: u32) -> LaunchContext {
    LaunchContext {
        device_state: Some(DeviceState::Authorized),
        current_user: Some(UserId(user)),
        catalog_current: true,
    }
}

fn exited(code: i32) -> ProcessOutcome {
    ProcessOutcome {
        kind: ExitKind::Exited(code),
        output_tail: String::new(),
        output_bytes_total: 0,
    }
}

fn manager(runner: FakeRunner) -> (StreamManager<FakeRunner>, UnboundedReceiver<StreamEvent>) {
    let (tx, rx) = unbounded_channel();
    let mgr = StreamManager::new(runner, PathBuf::from(SCRCPY), tx, DEFAULT_PROCESS_LIMITS);
    (mgr, rx)
}

async fn next_event(rx: &mut UnboundedReceiver<StreamEvent>) -> StreamEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("timed out waiting for a stream event")
        .expect("event channel closed unexpectedly")
}

// ───────────────────────────── Tests ─────────────────────────────

#[tokio::test]
async fn launch_success_records_history_and_started() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    let id = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            1_700_000_000_000,
        )
        .expect("launch should succeed");

    assert_eq!(id, SessionId(1));
    assert!(mgr.is_active("ABC123"));
    assert_eq!(mgr.active_count(), 1);

    // History recorded exactly one launch for this identity.
    assert_eq!(history.entries.len(), 1);
    let entry = &history.entries[0];
    assert_eq!(entry.serial, "ABC123");
    assert_eq!(entry.user, UserId(0));
    assert_eq!(entry.package, "com.example.app");
    assert_eq!(entry.launched_at_ms, 1_700_000_000_000);

    match next_event(&mut rx).await {
        StreamEvent::Started {
            id: ev_id,
            serial,
            package,
        } => {
            assert_eq!(ev_id, id);
            assert_eq!(serial, "ABC123");
            assert_eq!(package, "com.example.app");
        }
        other => panic!("expected Started, got {other:?}"),
    }
}

#[tokio::test]
async fn exact_spec_passed_to_runner() {
    let runner = FakeRunner::new();
    let (mgr, _rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch should succeed");

    assert_eq!(runner.spec_count(), 1);
    let spec = runner.spec(0);
    // Program path comes straight from the manager's configured scrcpy path.
    assert_eq!(spec.program, PathBuf::from(SCRCPY));
    // Args come from stream::scrcpy_command and carry the serial.
    assert!(spec.args.iter().any(|a| a == "--serial"));
    assert!(spec.args.iter().any(|a| a == "ABC123"));
    assert!(spec.args.iter().any(|a| a == "--start-app=com.example.app"));
    // The scrcpy_command builder never emits a shell or prohibited flags.
    assert!(!spec.args.iter().any(|a| a.starts_with("--no-cleanup")));
}

#[tokio::test]
async fn spawn_failure_not_recorded_not_active() {
    let runner = FakeRunner::with_failure(SpawnError::NotFound);
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    let err = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            1,
        )
        .expect_err("spawn failure must surface as a launch error");

    assert_eq!(err, LaunchError::Spawn(SpawnError::NotFound));
    // The runner was asked to spawn once, but nothing was recorded or tracked.
    assert_eq!(runner.spec_count(), 1);
    assert!(history.entries.is_empty());
    assert!(!mgr.is_active("ABC123"));
    assert_eq!(mgr.active_count(), 0);
    // No Started event was emitted.
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn gating_rejects_without_spawning() {
    let cases = [
        (
            LaunchContext {
                device_state: None,
                current_user: Some(UserId(0)),
                catalog_current: true,
            },
            LaunchError::Disconnected,
        ),
        (
            LaunchContext {
                device_state: Some(DeviceState::Unauthorized),
                current_user: Some(UserId(0)),
                catalog_current: true,
            },
            LaunchError::NotAuthorized,
        ),
        (
            LaunchContext {
                device_state: Some(DeviceState::Authorized),
                current_user: Some(UserId(5)),
                catalog_current: true,
            },
            LaunchError::UserChanged,
        ),
        (
            LaunchContext {
                device_state: Some(DeviceState::Authorized),
                current_user: Some(UserId(0)),
                catalog_current: false,
            },
            LaunchError::StaleCatalog,
        ),
    ];

    for (ctx, expected) in cases {
        let runner = FakeRunner::new();
        let (mgr, mut rx) = manager(runner.clone());
        let mut history = History::default();

        let err = mgr
            .launch(
                request("ABC123", "com.example.app", 0),
                ctx,
                &valid_settings(),
                &mut history,
                1,
            )
            .expect_err("gate must reject the launch");

        assert_eq!(err, expected);
        // Rejected before any runner call: nothing spawned, recorded, tracked.
        assert_eq!(runner.spec_count(), 0, "no spawn for {expected:?}");
        assert!(history.entries.is_empty());
        assert!(!mgr.is_active("ABC123"));
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn same_app_twice_rejected_and_per_phone_limit_enforced() {
    let runner = FakeRunner::new();
    let (mgr, _rx) = manager(runner.clone());
    let mut history = History::default();
    let limit_two = settings::validate(Settings {
        max_apps_per_phone: 2,
        ..DEFAULT_SETTINGS
    })
    .expect("valid settings");

    mgr.launch(
        request("ABC123", "com.example.one", 0),
        ok_ctx(0),
        &limit_two,
        &mut history,
        1,
    )
    .expect("first app");
    // The same app again on the same phone is refused before the runner.
    assert_eq!(
        mgr.launch(
            request("ABC123", "com.example.one", 0),
            ok_ctx(0),
            &limit_two,
            &mut history,
            2
        )
        .expect_err("same app twice"),
        LaunchError::AlreadyStreaming
    );
    // A different app on the same phone is allowed up to the limit.
    mgr.launch(
        request("ABC123", "com.example.two", 0),
        ok_ctx(0),
        &limit_two,
        &mut history,
        3,
    )
    .expect("second app");
    assert_eq!(
        mgr.launch(
            request("ABC123", "com.example.three", 0),
            ok_ctx(0),
            &limit_two,
            &mut history,
            4
        )
        .expect_err("over the limit"),
        LaunchError::AppLimit { limit: 2 }
    );
    // The limit is per phone: another phone is unaffected.
    mgr.launch(
        request("XYZ789", "com.example.one", 0),
        ok_ctx(0),
        &limit_two,
        &mut history,
        5,
    )
    .expect("other phone");

    // Rejected launches never reached the runner.
    assert_eq!(runner.spec_count(), 3);
    assert_eq!(mgr.active_count_for("ABC123"), 2);
    assert!(mgr.is_app_active("ABC123", "com.example.one"));
    assert!(mgr.is_app_active("ABC123", "com.example.two"));
    assert!(!mgr.is_app_active("ABC123", "com.example.three"));
}

#[tokio::test]
async fn stop_one_app_keeps_others_and_device_lost_stops_all_on_that_phone() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();
    let settings = valid_settings();
    for (i, (serial, package)) in [
        ("ABC123", "com.example.one"),
        ("ABC123", "com.example.two"),
        ("XYZ789", "com.example.one"),
    ]
    .into_iter()
    .enumerate()
    {
        mgr.launch(
            request(serial, package, 0),
            ok_ctx(0),
            &settings,
            &mut history,
            i as u64,
        )
        .expect("launch");
        assert!(matches!(
            next_event(&mut rx).await,
            StreamEvent::Started { .. }
        ));
    }

    // Stop exactly one app: only child 0 is asked to stop.
    assert!(mgr.stop("ABC123", "com.example.one"));
    assert!(runner.stop_requested(0));
    assert!(!runner.stop_requested(1));
    assert!(!runner.stop_requested(2));
    runner.complete(0, exited(0));
    match next_event(&mut rx).await {
        StreamEvent::Ended {
            package, reason, ..
        } => {
            assert_eq!(package, "com.example.one");
            assert_eq!(reason, EndReason::Stopped);
        }
        other => panic!("expected Ended, got {other:?}"),
    }
    assert!(mgr.is_app_active("ABC123", "com.example.two"));

    // Losing phone ABC123 stops its remaining app but not the other phone.
    assert!(mgr.device_lost("ABC123"));
    assert!(runner.stop_requested(1));
    assert!(!runner.stop_requested(2));
    runner.complete(1, exited(0));
    match next_event(&mut rx).await {
        StreamEvent::Ended { reason, .. } => assert_eq!(reason, EndReason::DeviceLost),
        other => panic!("expected Ended, got {other:?}"),
    }
    assert!(!mgr.is_active("ABC123"));
    assert!(mgr.is_active("XYZ789"));
}

#[tokio::test]
async fn different_phones_concurrent() {
    let runner = FakeRunner::new();
    let (mgr, _rx) = manager(runner.clone());
    let mut history = History::default();

    let a = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            1,
        )
        .expect("phone A launch");
    let b = mgr
        .launch(
            request("XYZ789", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            2,
        )
        .expect("phone B launch");

    assert_ne!(a, b);
    assert!(mgr.is_active("ABC123"));
    assert!(mgr.is_active("XYZ789"));
    assert_eq!(mgr.active_count(), 2);
    assert_eq!(runner.spec_count(), 2);
}

#[tokio::test]
async fn child_exit_resets_active_and_emits_ended() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    let id = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            1,
        )
        .expect("launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    // The child exits on its own (no Stop requested).
    runner.complete(0, exited(0));

    match next_event(&mut rx).await {
        StreamEvent::Ended {
            id: ev_id,
            serial,
            reason,
            outcome,
            ..
        } => {
            assert_eq!(ev_id, id);
            assert_eq!(serial, "ABC123");
            assert_eq!(reason, EndReason::Exited);
            assert_eq!(outcome.kind, ExitKind::Exited(0));
        }
        other => panic!("expected Ended, got {other:?}"),
    }

    assert!(!mgr.is_active("ABC123"));
    assert_eq!(mgr.active_count(), 0);
}

#[tokio::test]
async fn stop_reason_stopped() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    assert!(mgr.stop("ABC123", "com.example.app"));
    // The fake child observes the Stop request before it completes.
    assert!(runner.stop_requested(0));
    runner.complete(0, exited(143));

    match next_event(&mut rx).await {
        StreamEvent::Ended { reason, .. } => assert_eq!(reason, EndReason::Stopped),
        other => panic!("expected Ended, got {other:?}"),
    }
    assert!(!mgr.is_active("ABC123"));

    // Stopping an idle phone reports nothing to stop.
    assert!(!mgr.stop("ABC123", "com.example.app"));
}

#[tokio::test]
async fn device_lost_reason() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    assert!(mgr.device_lost("ABC123"));
    assert!(runner.stop_requested(0));
    runner.complete(0, exited(0));

    match next_event(&mut rx).await {
        StreamEvent::Ended { reason, .. } => assert_eq!(reason, EndReason::DeviceLost),
        other => panic!("expected Ended, got {other:?}"),
    }
    assert!(!mgr.is_active("ABC123"));
    assert!(!mgr.device_lost("ABC123"));
}

#[tokio::test]
async fn relaunch_after_end_allowed() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    let first = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            1,
        )
        .expect("first launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    runner.complete(0, exited(0));
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Ended { .. }
    ));
    assert!(!mgr.is_active("ABC123"));

    // Same phone can stream again once the previous session ended.
    let second = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            2,
        )
        .expect("relaunch after end");
    assert_ne!(first, second);
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));
    assert!(mgr.is_active("ABC123"));
    assert_eq!(runner.spec_count(), 2);
}

#[tokio::test]
async fn quit_stops_all_and_refuses_new() {
    // Children end themselves as soon as Quit requests their Stop.
    let runner = FakeRunner::auto_stop();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch A");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));
    mgr.launch(
        request("XYZ789", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        2,
    )
    .expect("launch B");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));
    assert_eq!(mgr.active_count(), 2);

    let remaining = mgr.quit().await;
    assert_eq!(remaining, 0);
    assert_eq!(mgr.active_count(), 0);

    // Both streams ended with reason Quit.
    for _ in 0..2 {
        match next_event(&mut rx).await {
            StreamEvent::Ended { reason, .. } => assert_eq!(reason, EndReason::Quit),
            other => panic!("expected Ended, got {other:?}"),
        }
    }

    // New launches are refused after Quit.
    let err = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            3,
        )
        .expect_err("launch after quit must be refused");
    assert_eq!(err, LaunchError::Quitting);
    assert!(!mgr.is_active("ABC123"));
}

#[tokio::test(start_paused = true)]
async fn lost_outcome_keeps_cleanup_unconfirmed() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    runner.lose_outcome(0);
    match next_event(&mut rx).await {
        StreamEvent::Ended { outcome, .. } => {
            assert_eq!(outcome.kind, ExitKind::WaitFailed("lost".into()));
        }
        other => panic!("expected Ended, got {other:?}"),
    }
    assert!(mgr.is_active("ABC123"));
    assert_eq!(mgr.active_count(), 1);

    let err = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            2,
        )
        .expect_err("unconfirmed cleanup must block relaunch");
    assert_eq!(err, LaunchError::AlreadyStreaming);
    assert_eq!(mgr.quit().await, 1);
    assert_eq!(mgr.active_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn wait_failed_keeps_cleanup_unconfirmed() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    runner.complete(
        0,
        ProcessOutcome {
            kind: ExitKind::WaitFailed("wait failed".into()),
            output_tail: String::new(),
            output_bytes_total: 0,
        },
    );
    match next_event(&mut rx).await {
        StreamEvent::Ended { outcome, .. } => {
            assert_eq!(outcome.kind, ExitKind::WaitFailed("wait failed".into()));
        }
        other => panic!("expected Ended, got {other:?}"),
    }
    assert!(mgr.is_active("ABC123"));
    assert_eq!(mgr.active_count(), 1);

    let err = mgr
        .launch(
            request("ABC123", "com.example.app", 0),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            2,
        )
        .expect_err("unconfirmed cleanup must block relaunch");
    assert_eq!(err, LaunchError::AlreadyStreaming);
    assert_eq!(mgr.quit().await, 1);
    assert_eq!(mgr.active_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn quit_timeout_returns_remaining() {
    // A child that never completes, even after Stop, must not hang Quit.
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    // The fake ignores Stop (never completes done); Quit must time out.
    let remaining = mgr.quit().await;
    assert_eq!(remaining, 1);
    // The child was still asked to stop.
    assert!(runner.stop_requested(0));
}

#[tokio::test(start_paused = true)]
async fn wait_failed_session_is_released_once_cleanup_is_reconfirmed() {
    let runner = FakeRunner::new();
    let (mgr, mut rx) = manager(runner.clone());
    let mut history = History::default();

    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .expect("launch");
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Started { .. }
    ));

    runner.complete(
        0,
        ProcessOutcome {
            kind: ExitKind::WaitFailed("wait failed".into()),
            output_tail: String::new(),
            output_bytes_total: 0,
        },
    );
    match next_event(&mut rx).await {
        StreamEvent::Ended { outcome, .. } => {
            assert_eq!(outcome.kind, ExitKind::WaitFailed("wait failed".into()));
        }
        other => panic!("expected Ended, got {other:?}"),
    }
    // Still unconfirmed: the phone stays reserved while re-checks fail.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(mgr.is_active("ABC123"));
    let calls = runner.confirm_calls();
    assert!(!calls.is_empty(), "no re-confirmation was attempted");
    assert!(
        calls.iter().all(|pid| *pid == 1000),
        "re-checked a foreign pid"
    );

    // The group is now proven gone: the session is released and reported.
    runner.confirm_after_retry();
    match next_event(&mut rx).await {
        StreamEvent::Ended {
            outcome, serial, ..
        } => {
            assert_eq!(serial, "ABC123");
            assert_eq!(outcome.kind, ExitKind::Killed);
        }
        other => panic!("expected confirmed Ended, got {other:?}"),
    }
    assert!(!mgr.is_active("ABC123"));
    mgr.launch(
        request("ABC123", "com.example.app", 0),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        2,
    )
    .expect("a released phone can be launched again");
}

fn request_via(serial: &str, phone_key: &str, package: &str) -> LaunchRequest {
    let mut req = request(serial, package, 0);
    req.target.history_key = phone_key.to_string();
    req
}

#[tokio::test]
async fn one_app_per_physical_phone_across_usb_and_wifi() {
    let (mgr, _rx) = manager(FakeRunner::new());
    let mut history = History::default();
    mgr.launch(
        request_via("USB1", "HW1", "com.example.app"),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .unwrap();
    // The same app over the phone's Wi-Fi connection is the same stream slot.
    assert_eq!(
        mgr.launch(
            request_via("192.168.1.9:5555", "HW1", "com.example.app"),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            2,
        )
        .unwrap_err(),
        LaunchError::AlreadyStreaming
    );
    assert!(mgr.is_app_active("HW1", "com.example.app"));
    assert!(!mgr.is_app_active("USB1", "com.example.app"));
}

#[tokio::test]
async fn app_limit_counts_every_connection_of_one_phone() {
    let (mgr, _rx) = manager(FakeRunner::new());
    let mut history = History::default();
    let limit_one = settings::validate(Settings {
        max_apps_per_phone: 1,
        ..DEFAULT_SETTINGS
    })
    .unwrap();
    mgr.launch(
        request_via("USB1", "HW1", "com.example.one"),
        ok_ctx(0),
        &limit_one,
        &mut history,
        1,
    )
    .unwrap();
    assert_eq!(
        mgr.launch(
            request_via("192.168.1.9:5555", "HW1", "com.example.two"),
            ok_ctx(0),
            &limit_one,
            &mut history,
            2,
        )
        .unwrap_err(),
        LaunchError::AppLimit { limit: 1 }
    );
    assert_eq!(mgr.active_count_for("HW1"), 1);
}

#[tokio::test]
async fn device_lost_stops_only_streams_on_the_dropped_connection() {
    let (mgr, mut rx) = manager(FakeRunner::auto_stop());
    let mut history = History::default();
    for (serial, package) in [("USB1", "com.example.one"), ("WIFI1", "com.example.two")] {
        mgr.launch(
            request_via(serial, "HW1", package),
            ok_ctx(0),
            &valid_settings(),
            &mut history,
            1,
        )
        .unwrap();
        assert!(matches!(
            next_event(&mut rx).await,
            StreamEvent::Started { .. }
        ));
    }
    assert_eq!(mgr.active_serials().len(), 2);
    assert!(mgr.device_lost("USB1"));
    match next_event(&mut rx).await {
        StreamEvent::Ended { reason, .. } => assert_eq!(reason, EndReason::DeviceLost),
        other => panic!("{other:?}"),
    }
    // The Wi-Fi stream of the same phone survives the USB unplug.
    assert!(mgr.is_app_active("HW1", "com.example.two"));
    assert!(!mgr.is_app_active("HW1", "com.example.one"));
    assert_eq!(
        mgr.snapshot()["HW1"].iter().collect::<Vec<_>>(),
        ["com.example.two"]
    );
    assert!(mgr.stop("HW1", "com.example.two"));
}

#[tokio::test]
async fn rekeyed_session_is_still_removed_by_its_watcher() {
    let (mgr, mut rx) = manager(FakeRunner::auto_stop());
    let mut history = History::default();
    mgr.launch(
        request_via("S1", "S1", "com.example.app"),
        ok_ctx(0),
        &valid_settings(),
        &mut history,
        1,
    )
    .unwrap();
    next_event(&mut rx).await;
    // The hardware id of S1 is learned after launch.
    mgr.rekey_phone("S1", "S1", "HW1");
    assert!(mgr.is_app_active("HW1", "com.example.app"));
    assert!(!mgr.is_app_active("S1", "com.example.app"));
    assert!(mgr.stop("HW1", "com.example.app"));
    assert!(matches!(
        next_event(&mut rx).await,
        StreamEvent::Ended { .. }
    ));
    assert_eq!(mgr.active_count(), 0, "no orphaned session after rekey");
}
