use phone_tray::catalog_transport::*;
use phone_tray::model::{CatalogError, Generation, RequestTag, UserId};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[path = "support/scratch.rs"]
mod scratch;
use scratch::Scratch;

#[tokio::test]
async fn fake_absolute_program_runs_without_adb_or_network() {
    let result = run_one_shot(OsStr::new("/bin/true"), &[], Duration::from_secs(1)).await;
    assert_eq!(
        result,
        OneShotOutcome::Completed {
            exit_ok: true,
            stdout: String::new()
        }
    );
}

#[test]
fn helper_args_are_serial_and_user_targeted() {
    let paths = helper_remote_paths("abc12345").unwrap();
    assert_eq!(
        adb_push_args("SERIAL1", Path::new("/tmp/helper.jar"), &paths).unwrap()[0..2],
        ["-s", "SERIAL1"]
    );
    let run = adb_run_helper_args("SERIAL1", &paths, UserId(12)).unwrap();
    assert_eq!(run[0..2], ["-s", "SERIAL1"]);
    assert_eq!(run.last().unwrap(), "12");
    let cleanup = adb_cleanup_args("SERIAL1", &paths).unwrap();
    assert!(cleanup.contains(&paths.remote_dir));
}

#[test]
fn helper_path_rejects_untrusted_suffix() {
    assert!(helper_remote_paths("../escape").is_none());
    assert!(helper_remote_paths("short").is_none());
    assert!(helper_remote_paths("abc12345").is_some());
}

fn fixture_dir(name: &str) -> Scratch {
    // The container mounts /tmp noexec; target is the test item's private,
    // executable scratch filesystem. The guard removes it even on panic.
    let base = std::env::current_dir().unwrap().join("target");
    std::fs::create_dir_all(&base).unwrap();
    Scratch::new_in(&base, &format!("phone-tray-catalog-{name}"))
}

fn write_program(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("fake-adb");
    std::fs::write(
        &path,
        format!("#!/bin/sh\nset -eu\n[ \"${{1:-}}\" = __probe__ ] && exit 0\n{body}\n"),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    wait_until_executable(&path);
    path
}

/// Tests run in parallel. A process another test forks while this script is
/// still open for writing inherits that write handle until it execs, and
/// running the script in that window fails with ETXTBSY ("Text file busy").
/// The handle is already closed here, so once one exec succeeds no stale
/// writer can remain: probe until it does.
fn wait_until_executable(path: &Path) {
    for _ in 0..200 {
        match std::process::Command::new(path).arg("__probe__").status() {
            Ok(status) if status.success() => return,
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => {
                std::thread::sleep(Duration::from_millis(5))
            }
            other => panic!("fake program probe failed: {other:?}"),
        }
    }
    panic!("fake program stayed busy");
}

async fn wait_for(path: &Path) -> bool {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

fn live(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat.rsplit_once(") ")
        .and_then(|(_, fields)| fields.split_whitespace().next())
        != Some("Z")
}

#[tokio::test]
async fn oneshot_leader_exit_cleans_group() {
    let dir = fixture_dir("oneshot-group");
    let ready = dir.join("ready");
    let pid = dir.join("descendant.pid");
    let program = write_program(dir.path(), &format!(
        "( trap '' TERM; while :; do sleep 1; done ) &\ndescendant=$!\necho \"$descendant\" > '{pid}'\necho ready > '{ready}'\nexit 0",
        pid = pid.display(), ready = ready.display(),
    ));
    let task = tokio::spawn(async move {
        run_one_shot(program.as_os_str(), &[], Duration::from_secs(5)).await
    });
    if !wait_for(&ready).await {
        panic!(
            "fixture readiness handshake; outcome: {:?}",
            task.await.unwrap()
        );
    }
    let descendant: u32 = std::fs::read_to_string(&pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let result = task.await.unwrap();
    assert!(matches!(
        result,
        OneShotOutcome::Completed { exit_ok: true, .. }
    ));
    assert!(
        !live(descendant),
        "owned TERM-resistant descendant remains live"
    );
}

#[tokio::test]
async fn catalog_cancel_cleans_group() {
    let dir = fixture_dir("catalog-group");
    let ready = dir.join("ready");
    let pid = dir.join("descendant.pid");
    let program = write_program(dir.path(), &format!(
        "case \"$*\" in\n  *app_process*)\n    ( trap '' TERM; while :; do sleep 1; done ) &\n    descendant=$!\n    echo \"$descendant\" > '{pid}'\n    echo ready > '{ready}'\n    while :; do sleep 1; done ;;\n  *) exit 0 ;;\nesac",
        pid = pid.display(), ready = ready.display(),
    ));
    let jar = dir.join("catalog-helper.jar");
    std::fs::write(&jar, b"fixture").unwrap();
    let (cancel_tx, cancel) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        load_catalog_via_program(
            program.as_os_str(),
            "SERIAL1",
            &jar,
            RequestTag {
                serial: "SERIAL1".into(),
                user: UserId(0),
                generation: Generation(1),
            },
            cancel,
            &phone_tray::process_group::CleanupTracker::new(),
        )
        .await
    });
    assert!(wait_for(&ready).await, "fixture readiness handshake");
    let descendant: u32 = std::fs::read_to_string(&pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    cancel_tx.send(true).unwrap();
    assert_eq!(task.await.unwrap(), Err(CatalogError::Cancelled));
    assert!(
        !live(descendant),
        "owned helper descendant remains live after cancellation"
    );
}

#[test]
fn stale_sweep_only_targets_our_old_folders() {
    let args = adb_sweep_stale_args("ABC123").unwrap();
    let pattern = format!("'phone-tray-{}'", "?".repeat(32));
    assert_eq!(
        args,
        [
            "-s",
            "ABC123",
            "shell",
            "find",
            "/data/local/tmp",
            "-maxdepth",
            "1",
            "-type",
            "d",
            "-name",
            pattern.as_str(),
            "-mtime",
            "+10m",
            "-exec",
            "rm",
            "-rf",
            "{}",
            "+",
        ]
    );
    // The pattern matches exactly the folders this tool creates.
    let ours = helper_remote_paths(&"0".repeat(32)).unwrap();
    let name = ours.remote_dir.rsplit('/').next().unwrap();
    assert_eq!(name.len(), "phone-tray-".len() + 32);
    assert!(adb_sweep_stale_args("-x").is_err());
}
