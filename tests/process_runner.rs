//! Tests for the owned child runner (`stream::process::TokioRunner`).
//!
//! Real time, multi-thread runtime, harmless binaries only, never a shell.
//! Every `.await` on a process future is wrapped in a 10s timeout so a bug
//! can never hang the suite, and no `yes`/`sleep` process is allowed to leak.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use phone_tray::model::{
    CommandSpec, ExitKind, ProcessLimits, ProcessOutcome, ProcessRunner, RunningProcess,
};
use phone_tray::stream::process::{TokioRunner, OUTPUT_DRAIN_TIMEOUT};

#[path = "support/scratch.rs"]
mod scratch;
use scratch::Scratch;

const GUARD: Duration = Duration::from_secs(10);

fn spec(program: &str, args: &[&str]) -> CommandSpec {
    CommandSpec {
        program: PathBuf::from(program),
        args: args.iter().map(|s| s.to_string()).collect(),
    }
}

fn limits(tail: usize, grace_ms: u64, max_runtime: Option<Duration>) -> ProcessLimits {
    ProcessLimits {
        output_tail_bytes: tail,
        stop_grace: Duration::from_millis(grace_ms),
        max_runtime,
    }
}

/// Await `done` under the 10s guard timeout.
async fn outcome(done: tokio::sync::oneshot::Receiver<ProcessOutcome>) -> ProcessOutcome {
    tokio::time::timeout(GUARD, done)
        .await
        .expect("done channel timed out")
        .expect("done sender dropped without an outcome")
}

fn live(pid: u32) -> bool {
    let state = fs::read_to_string(format!("/proc/{pid}/status"));
    matches!(state, Ok(status) if status.lines().any(|line| line == "State:\tR (running)" || !line.starts_with("State:\tZ" ) && line.starts_with("State:")))
}

async fn wait_for_file(path: &std::path::Path) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("resistant descendant never reported readiness");
}

/// A self-contained group fixture: its leader either exits on TERM or exits
/// naturally, while its ready descendant ignores TERM and retains the pipes.
fn resistant_fixture(natural_exit: bool) -> (CommandSpec, PathBuf, PathBuf, Scratch) {
    let dir = Scratch::new("phone-tray-process");
    let descendant = dir.join("descendant.pid");
    let ready = dir.join("ready");
    let script = if natural_exit {
        "(trap '' TERM; while :; do sleep 1; done) & d=$!; printf '%s' \"$d\" > \"$1\"; : > \"$2\"; exit 0"
    } else {
        "trap 'exit 0' TERM; (trap '' TERM; while :; do sleep 1; done) & d=$!; printf '%s' \"$d\" > \"$1\"; : > \"$2\"; wait \"$d\""
    };
    (
        spec(
            "/bin/sh",
            &[
                "-c",
                script,
                "fixture",
                descendant.to_str().unwrap(),
                ready.to_str().unwrap(),
            ],
        ),
        descendant,
        ready,
        dir,
    )
}

fn independent_sentinel() -> std::process::Child {
    std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .expect("spawn independent sentinel")
}

fn stop_sentinel(sentinel: &mut std::process::Child) {
    let _ = sentinel.kill();
    let _ = sentinel.wait();
}

/// A process outside the runner's captured group that deliberately inherits
/// exactly one output descriptor after the owned leader exits.
fn retained_descriptor_fixture(hold_stdout: bool) -> (CommandSpec, PathBuf, PathBuf, Scratch) {
    let dir = Scratch::new("phone-tray-retained");
    let ready = dir.join("ready");
    let pid = dir.join("holder.pid");
    let held_stream = if hold_stdout { "stdout" } else { "stderr" };
    let script = "setsid /bin/sh -c 'if [ \"$1\" = stdout ]; then exec 2>&-; else exec 1>&-; fi; printf \"%s\" \"$$\" > \"$2\"; : > \"$3\"; sleep 30' holder \"$1\" \"$2\" \"$3\" & while [ ! -f \"$3\" ]; do sleep 0.01; done; exit 0";
    (
        spec(
            "/bin/sh",
            &[
                "-c",
                script,
                "fixture",
                held_stream,
                pid.to_str().unwrap(),
                ready.to_str().unwrap(),
            ],
        ),
        ready,
        pid,
        dir,
    )
}

fn reap_retained_holder(pid_file: &PathBuf) {
    let pid: i32 = fs::read_to_string(pid_file)
        .expect("read retained holder pid")
        .parse()
        .expect("parse retained holder pid");
    // SAFETY: `kill` takes plain integers and touches no Rust memory.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    for _ in 0..100 {
        if !live(pid as u32) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("retained descriptor holder did not terminate");
}

async fn assert_fixture_cleanup(
    done: tokio::sync::oneshot::Receiver<ProcessOutcome>,
    leader: u32,
    descendant_file: PathBuf,
    ready: PathBuf,
    sentinel: &mut std::process::Child,
) -> ProcessOutcome {
    wait_for_file(&ready).await;
    let started = Instant::now();
    let out = outcome(done).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "output drain was not bounded"
    );
    let descendant: u32 = fs::read_to_string(&descendant_file)
        .expect("read descendant pid")
        .parse()
        .expect("parse descendant pid");
    assert!(!live(descendant), "resistant descendant remained live");
    assert!(!live(leader), "leader was not reaped");
    assert!(live(sentinel.id()), "independent sentinel was affected");
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_program_not_found() {
    let runner = TokioRunner;
    let err = runner
        .spawn(&spec("/nonexistent/x", &[]), limits(4096, 200, None))
        .expect_err("spawning a missing program must fail");
    assert_eq!(err, phone_tray::model::SpawnError::NotFound);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_code_reported() {
    let runner = TokioRunner;

    let RunningProcess { done, .. } = runner
        .spawn(&spec("/bin/false", &[]), limits(4096, 200, None))
        .expect("spawn /bin/false");
    assert_eq!(outcome(done).await.kind, ExitKind::Exited(1));

    let RunningProcess { done, .. } = runner
        .spawn(&spec("/bin/true", &[]), limits(4096, 200, None))
        .expect("spawn /bin/true");
    assert_eq!(outcome(done).await.kind, ExitKind::Exited(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn output_drains_concurrently_without_runtime_limit() {
    let runner = TokioRunner;
    let RunningProcess { done, .. } = runner
        .spawn(
            &spec(
                "/bin/sh",
                &[
                    "-c",
                    "head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2",
                ],
            ),
            limits(128, 200, None),
        )
        .expect("spawn high-output child");
    let out = outcome(done).await;
    assert_eq!(out.kind, ExitKind::Exited(0));
    assert_eq!(out.output_bytes_total, 2 * 1024 * 1024);
    assert!(out.output_tail.len() <= 128);
}

async fn assert_partial_output_completion(hold_stdout: bool) {
    let runner = TokioRunner;
    let (fixture, ready, holder, _scratch) = retained_descriptor_fixture(hold_stdout);
    let mut sentinel = independent_sentinel();
    // The drain deadline starts only after the leader saw `ready` and exited,
    // so measuring from spawn gives a lower bound that scheduling delay can
    // only lengthen, never shorten.
    let spawned = Instant::now();
    let RunningProcess { done, .. } = runner
        .spawn(&fixture, limits(4096, 50, None))
        .expect("spawn retained descriptor fixture");
    wait_for_file(&ready).await;
    let started = Instant::now();
    let out = outcome(done).await;
    assert!(
        spawned.elapsed() >= OUTPUT_DRAIN_TIMEOUT,
        "held descriptor was not retained"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "final drain was not bounded"
    );
    assert_eq!(out.kind, ExitKind::Exited(0));
    assert!(live(sentinel.id()), "independent sentinel was affected");
    reap_retained_holder(&holder);
    stop_sentinel(&mut sentinel);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn output_drain_partial_completion_publishes_outcome() {
    assert_partial_output_completion(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn output_drain_partial_completion_publishes_outcome_stdout_held() {
    assert_partial_output_completion(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn output_tail_bounded() {
    let runner = TokioRunner;
    let RunningProcess { done, .. } = runner
        .spawn(
            &spec("/usr/bin/yes", &[]),
            limits(64, 200, Some(Duration::from_millis(300))),
        )
        .expect("spawn /usr/bin/yes");

    let out = outcome(done).await;
    assert_eq!(out.kind, ExitKind::TimedOut);
    assert!(
        out.output_tail.len() <= 64,
        "tail len {}",
        out.output_tail.len()
    );
    assert!(
        out.output_bytes_total > 64,
        "total {}",
        out.output_bytes_total
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_terminates_group() {
    let runner = TokioRunner;
    let RunningProcess { stop, done, .. } = runner
        .spawn(&spec("/bin/sleep", &["30"]), limits(4096, 2000, None))
        .expect("spawn /bin/sleep 30");

    stop.send(()).expect("send stop");

    let out = tokio::time::timeout(Duration::from_secs(2), done)
        .await
        .expect("stop did not terminate within 2s")
        .expect("done sender dropped");
    assert_eq!(out.kind, ExitKind::Stopped);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_escalates_to_sigkill() {
    let runner = TokioRunner;
    let RunningProcess { pid, stop, done } = runner
        .spawn(&spec("/bin/sleep", &["30"]), limits(4096, 200, None))
        .expect("spawn /bin/sleep 30");

    // Signal delivery is asynchronous: wait for the kernel's stopped state
    // before asking the runner to send SIGTERM. Otherwise TERM can win the race.
    // SAFETY: `kill` takes plain integers and touches no Rust memory.
    let signal_result = unsafe { libc::kill(pid as i32, libc::SIGSTOP) };
    let stopped = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
            if status.lines().any(|line| {
                line.strip_prefix("State:")
                    .is_some_and(|state| state.trim_start().starts_with('T'))
            }) {
                return Ok::<_, std::io::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;

    // Always clean up the owned child, including readiness failures.
    stop.send(()).expect("send stop");
    let out = outcome(done).await;
    assert_eq!(signal_result, 0, "SIGSTOP failed");
    stopped
        .expect("child did not stop")
        .expect("read child state");
    assert_eq!(out.kind, ExitKind::Killed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_runtime_times_out() {
    let runner = TokioRunner;
    let RunningProcess { done, .. } = runner
        .spawn(
            &spec("/bin/sleep", &["30"]),
            limits(4096, 200, Some(Duration::from_millis(200))),
        )
        .expect("spawn /bin/sleep 30");

    let out = outcome(done).await;
    assert_eq!(out.kind, ExitKind::TimedOut);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_stop_sender_does_not_kill() {
    let runner = TokioRunner;
    let RunningProcess { stop, done, .. } = runner
        .spawn(&spec("/bin/sleep", &["0.3"]), limits(4096, 200, None))
        .expect("spawn /bin/sleep 0.3");

    // Dropping the stop sender must NOT terminate the child.
    drop(stop);

    let out = outcome(done).await;
    assert_eq!(out.kind, ExitKind::Exited(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_reaps_resistant_descendant() {
    let runner = TokioRunner;
    let (fixture, descendant, ready, _scratch) = resistant_fixture(false);
    let RunningProcess { pid, stop, done } = runner
        .spawn(&fixture, limits(4096, 50, None))
        .expect("spawn TERM-exiting fixture");
    let mut sentinel = independent_sentinel();
    wait_for_file(&ready).await;
    stop.send(()).expect("send stop");
    let out = assert_fixture_cleanup(done, pid, descendant, ready, &mut sentinel).await;
    stop_sentinel(&mut sentinel);
    assert_eq!(out.kind, ExitKind::Killed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeout_reaps_resistant_descendant() {
    let runner = TokioRunner;
    let (fixture, descendant, ready, _scratch) = resistant_fixture(false);
    let RunningProcess { pid, done, .. } = runner
        .spawn(&fixture, limits(4096, 50, Some(Duration::from_millis(300))))
        .expect("spawn timeout fixture");
    let mut sentinel = independent_sentinel();
    let out = assert_fixture_cleanup(done, pid, descendant, ready, &mut sentinel).await;
    stop_sentinel(&mut sentinel);
    assert_eq!(out.kind, ExitKind::Killed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leader_exit_reaps_resistant_descendant() {
    let runner = TokioRunner;
    let (fixture, descendant, ready, _scratch) = resistant_fixture(true);
    let RunningProcess { pid, done, .. } = runner
        .spawn(&fixture, limits(4096, 50, None))
        .expect("spawn natural-exit fixture");
    let mut sentinel = independent_sentinel();
    let out = assert_fixture_cleanup(done, pid, descendant, ready, &mut sentinel).await;
    stop_sentinel(&mut sentinel);
    assert_eq!(out.kind, ExitKind::Exited(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_has_own_process_group() {
    let runner = TokioRunner;
    let RunningProcess { pid, stop, done } = runner
        .spawn(&spec("/bin/sleep", &["30"]), limits(4096, 2000, None))
        .expect("spawn /bin/sleep 30");

    // SAFETY: `getpgid` takes a plain integer and touches no Rust memory.
    let pgid = unsafe { libc::getpgid(pid as i32) };
    assert_eq!(pgid, pid as i32, "child must lead its own process group");

    // Clean up: stop the child and wait for it to end.
    stop.send(()).expect("send stop");
    let out = tokio::time::timeout(Duration::from_secs(2), done)
        .await
        .expect("cleanup stop timed out")
        .expect("done sender dropped");
    assert_eq!(out.kind, ExitKind::Stopped);
}

#[test]
fn reconfirm_kills_live_owned_group_and_reports_it_gone() {
    use std::os::unix::process::CommandExt;
    let mut sentinel = independent_sentinel();
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .expect("spawn owned group");
    let pgid = child.id();
    assert!(live(pgid));

    // Production retries with backoff; mirror that with a bounded retry so a
    // heavily loaded machine cannot fail this on scheduling alone.
    let confirmed = (0..20).any(|_| phone_tray::stream::process::reconfirm_owned_group(pgid));
    assert!(
        confirmed,
        "a live owned group must be killed and confirmed gone"
    );
    let _ = child.wait();
    assert!(!live(pgid));
    // Only the owned group was signalled.
    assert!(live(sentinel.id()), "independent sentinel was affected");
    // An already-gone group is confirmed without signalling anything.
    assert!(phone_tray::stream::process::reconfirm_owned_group(pgid));
    stop_sentinel(&mut sentinel);
}
