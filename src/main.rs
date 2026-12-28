mod app;
mod missing;
mod tray;
mod ui;

use app::App;
use phone_tray::{
    coordinator::{self, Bridge, Command, Programs},
    process_group,
    startup::{self, LockOutcome},
    storage,
    update::install::{self, PendingUpdate},
};
use std::{
    ffi::OsString,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

const USAGE: &str = "usage: phone-tray";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    run_entrypoint(
        std::env::args_os().skip(1).collect(),
        || eprintln!("{USAGE}"),
        run,
    )
}

/// Reject arguments before doing any startup work. `args_os` deliberately keeps
/// non-UTF-8 arguments from being normalized into an accepted spelling.
fn run_entrypoint<U, F>(
    args: Vec<OsString>,
    usage: U,
    startup: F,
) -> Result<(), Box<dyn std::error::Error>>
where
    U: FnOnce(),
    F: FnOnce() -> Result<(), Box<dyn std::error::Error>>,
{
    if !args.is_empty() {
        usage();
        return Ok(());
    }
    startup()
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let paths = storage::resolve_paths(|key| std::env::var_os(key))?;
    storage::ensure_private_dir(&paths.cache_dir)?;
    // Take the per-user lock before any coordinator, tray or device work. It
    // lives in this frame until `finish_standalone` returns, after the
    // coordinator has finished cleanup (confirmed or reported as failed).
    let lock = match startup::acquire_singleton_lock(&paths.cache_dir.join("phone-tray.lock"))? {
        LockOutcome::Acquired(lock) => lock,
        LockOutcome::AlreadyRunning => {
            eprintln!("Phone Tray is already running; use its tray icon.");
            return Ok(());
        }
    };
    // Left by a run that stopped halfway through an update.
    install::remove_staging(&paths.cache_dir);
    let programs = Programs::bundled(&paths)?;
    let cache_dir = paths.cache_dir.clone();
    let runtime = tokio::runtime::Runtime::new()?;
    // adb and scrcpy are not bundled: without them nothing can work, so say
    // which one is missing and stop instead of starting a tray that can't.
    let missing = runtime.block_on(startup::missing_tools(&[
        ("adb", &programs.adb, &["version"]),
        ("scrcpy", &programs.scrcpy, &["--version"]),
    ]));
    if !missing.is_empty() {
        let message = startup::missing_tools_message(&missing);
        eprintln!("{message}");
        let _ = missing::show(message);
        std::process::exit(1);
    }
    // Coordinator construction uses `tokio::spawn`, so establish this runtime
    // as current before constructing it. The frontend enters it separately.
    let bridge = {
        let _entered = runtime.enter();
        coordinator::spawn(paths, programs)
    };
    let finished = finish_standalone(runtime, bridge, launch_daemon);
    if !matches!(finished, Ok(Some(_))) {
        // Not installing: nothing of a download is kept.
        install::remove_staging(&cache_dir);
    }
    if let Some(pending) = finished? {
        // Shutdown is confirmed: the installer may take the lock, and this
        // process becomes the installed program.
        let error = install::hand_off(lock, &pending, &cache_dir, |program| {
            process_group::exec_program(program, &[])
        });
        return Err(format!("could not start Phone Tray again: {error}").into());
    }
    Ok(())
}

fn launch_daemon(bridge: Bridge) -> Result<(), Box<dyn std::error::Error>> {
    iced::daemon("phone-tray", App::update, App::view)
        .subscription(App::subscription)
        .theme(|_, _| ui::theme())
        .run_with(move || App::new(bridge))
        .map_err(Into::into)
}

/// Run the frontend, then shut the coordinator down. Returns the update to
/// install, if one was verified and the shutdown was confirmed and not asked
/// for by a signal.
fn finish_standalone<F>(
    runtime: tokio::runtime::Runtime,
    bridge: Bridge,
    frontend: F,
) -> Result<Option<PendingUpdate>, Box<dyn std::error::Error>>
where
    F: FnOnce(Bridge) -> Result<(), Box<dyn std::error::Error>>,
{
    finish_unless_signalled(runtime, bridge, frontend, shutdown_signal())
}

/// [`finish_standalone`] with the signal to wait for, so a test can raise it.
fn finish_unless_signalled<F, S>(
    runtime: tokio::runtime::Runtime,
    bridge: Bridge,
    frontend: F,
    signal: S,
) -> Result<Option<PendingUpdate>, Box<dyn std::error::Error>>
where
    F: FnOnce(Bridge) -> Result<(), Box<dyn std::error::Error>>,
    S: std::future::Future<Output = std::io::Result<()>> + Send + 'static,
{
    // iced owns the main thread, but this entered multi-thread runtime keeps
    // coordinator work and the signal waiter live while its event loop runs.
    let entered = runtime.enter();
    let mut cleanup_bridge = bridge.clone();
    let mut signal_bridge = bridge.clone();
    // A signal means the user or the session is ending: nothing is restarted.
    // Noted as it arrives, which may be before the shutdown it starts ends.
    let signalled = Arc::new(AtomicBool::new(false));
    let noted = signalled.clone();
    let mut signal_task = runtime.spawn(async move {
        signal.await?;
        noted.store(true, Ordering::SeqCst);
        shutdown_bridge(&mut signal_bridge).await
    });
    let frontend_result = frontend(bridge);

    // If a signal won the race, it already used the same confirmed shutdown
    // path. Otherwise cancel only the waiter and drain for the frontend exit.
    let outcome = if signal_task.is_finished() {
        match runtime.block_on(&mut signal_task) {
            Ok(Ok(())) => ShutdownOutcome::Confirmed(frontend_result),
            Ok(Err(error)) => ShutdownOutcome::Unconfirmed(error),
            Err(error) => ShutdownOutcome::Unconfirmed(std::io::Error::other(error)),
        }
    } else {
        signal_task.abort();
        match runtime.block_on(async {
            let _ = signal_task.await;
            shutdown_bridge(&mut cleanup_bridge).await
        }) {
            Ok(()) => ShutdownOutcome::Confirmed(frontend_result),
            Err(error) => ShutdownOutcome::Unconfirmed(error),
        }
    };
    let pending = match outcome {
        ShutdownOutcome::Confirmed(_) if !signalled.load(Ordering::SeqCst) => {
            cleanup_bridge.views.borrow().pending_update.clone()
        }
        _ => None,
    };
    drop(entered);
    finish_shutdown(runtime, outcome).map(|()| pending)
}

/// Request coordinator termination and verify its final publication. The one
/// deadline covers both the command handoff and every watch notification.
async fn shutdown_bridge(bridge: &mut Bridge) -> std::io::Result<()> {
    let deadline = tokio::time::Instant::now() + SHUTDOWN_TIMEOUT;

    let initial_view = bridge.views.borrow_and_update().clone();
    if initial_view.stopped || initial_view.shutdown_error.is_some() {
        return confirmed_shutdown(&initial_view);
    }

    tokio::time::timeout_at(deadline, bridge.commands.send(Command::Quit))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out sending quit"))?
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "coordinator command channel closed",
            )
        })?;

    loop {
        let view = bridge.views.borrow_and_update().clone();
        // A terminal publication is either `stopped` or carries the real
        // shutdown error; the coordinator publishes neither again afterwards.
        if view.stopped || view.shutdown_error.is_some() {
            return confirmed_shutdown(&view);
        }
        tokio::time::timeout_at(deadline, bridge.views.changed())
            .await
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out waiting for shutdown",
                )
            })?
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "coordinator view channel closed",
                )
            })?;
    }
}

fn confirmed_shutdown(view: &coordinator::View) -> std::io::Result<()> {
    match &view.shutdown_error {
        Some(error) => Err(std::io::Error::other(format!(
            "coordinator shutdown failed: {error}"
        ))),
        None => Ok(()),
    }
}

enum ShutdownOutcome {
    Confirmed(Result<(), Box<dyn std::error::Error>>),
    Unconfirmed(std::io::Error),
}

fn finish_shutdown(
    runtime: tokio::runtime::Runtime,
    outcome: ShutdownOutcome,
) -> Result<(), Box<dyn std::error::Error>> {
    match outcome {
        ShutdownOutcome::Confirmed(result) => {
            runtime.shutdown_timeout(Duration::from_secs(7));
            result
        }
        ShutdownOutcome::Unconfirmed(error) => {
            // Every owned group has already been sent SIGKILL and re-checked
            // until the shared deadline. Keeping a headless process alive
            // forever cannot make a stuck process die; it only leaves a dead
            // tray behind. Report the failure loudly and exit non-zero.
            eprintln!("Phone Tray quit without confirming cleanup: {error}");
            runtime.shutdown_timeout(Duration::from_secs(2));
            Err(Box::new(error))
        }
    }
}

async fn shutdown_signal() -> std::io::Result<()> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn headless_bridge(runtime: &tokio::runtime::Runtime) -> Bridge {
        let (commands, mut receiver) = tokio::sync::mpsc::channel(1);
        let (sender, views) = tokio::sync::watch::channel(Arc::new(coordinator::View::default()));
        runtime.spawn(async move {
            while let Some(command) = receiver.recv().await {
                if matches!(command, Command::Quit) {
                    let _ = sender.send(Arc::new(coordinator::View {
                        stopped: true,
                        ..Default::default()
                    }));
                    return;
                }
            }
        });
        Bridge { commands, views }
    }

    #[test]
    fn no_arguments_select_tray() {
        let started = AtomicBool::new(false);
        run_entrypoint(
            vec![],
            || panic!("usage should not be printed"),
            || {
                started.store(true, Ordering::Relaxed);
                Ok(())
            },
        )
        .unwrap();
        assert!(started.load(Ordering::Relaxed));
    }

    #[test]
    fn any_arguments_print_usage_without_startup() {
        for args in [
            vec![OsString::from("--bridge")],
            vec![OsString::from("--help")],
            vec![OsString::from("--bridge"), OsString::from("--bridge")],
            #[cfg(unix)]
            vec![std::os::unix::ffi::OsStringExt::from_vec(vec![0xff])],
        ] {
            let started = AtomicBool::new(false);
            let usage = AtomicBool::new(false);
            run_entrypoint(
                args,
                || usage.store(true, Ordering::Relaxed),
                || {
                    started.store(true, Ordering::Relaxed);
                    Ok(())
                },
            )
            .unwrap();
            assert!(usage.load(Ordering::Relaxed));
            assert!(!started.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn standalone_frontend_failure_drains() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let bridge = headless_bridge(&runtime);
        let result = finish_standalone(runtime, bridge, |_| {
            Err(std::io::Error::other("frontend failure").into())
        });
        assert!(result.is_err());
    }

    #[test]
    fn an_update_is_handed_over_only_after_a_confirmed_shutdown() {
        let pending = PendingUpdate {
            version: "9.0.0".into(),
            staged_dir: "/staged".into(),
            installed_bin: "/bin/phone-tray".into(),
            no_autostart: false,
        };
        for confirmed in [true, false] {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let (commands, _receiver) = tokio::sync::mpsc::channel(1);
            let (_sender, views) = tokio::sync::watch::channel(Arc::new(coordinator::View {
                stopped: confirmed,
                shutdown_error: (!confirmed).then(|| "a stream is left".into()),
                pending_update: Some(pending.clone()),
                ..Default::default()
            }));
            let result = finish_standalone(runtime, Bridge { commands, views }, |_| Ok(()));
            match confirmed {
                true => assert_eq!(result.unwrap(), Some(pending.clone())),
                false => assert!(result.is_err()),
            }
        }
    }

    #[test]
    fn a_signal_stops_the_update_even_if_the_window_left_first() {
        let pending = PendingUpdate {
            version: "9.0.0".into(),
            staged_dir: "/staged".into(),
            installed_bin: "/bin/phone-tray".into(),
            no_autostart: false,
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (commands, mut receiver) = tokio::sync::mpsc::channel(4);
        let (sender, views) = tokio::sync::watch::channel(Arc::new(coordinator::View::default()));
        let terminal = coordinator::View {
            stopped: true,
            pending_update: Some(pending),
            ..Default::default()
        };
        runtime.spawn(async move {
            assert!(matches!(receiver.recv().await, Some(Command::Quit)));
            // Still putting the phones back when the frontend returns.
            tokio::time::sleep(Duration::from_millis(300)).await;
            sender.send(Arc::new(terminal)).unwrap();
        });
        let result = finish_unless_signalled(
            runtime,
            Bridge { commands, views },
            |_| {
                std::thread::sleep(Duration::from_millis(100));
                Ok(())
            },
            std::future::ready(Ok(())),
        );
        assert_eq!(result.unwrap(), None);
    }

    #[test]
    fn standalone_shutdown_waits_for_confirmation() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (commands, mut receiver) = tokio::sync::mpsc::channel(1);
        let (sender, views) = tokio::sync::watch::channel(Arc::new(coordinator::View::default()));
        runtime.spawn(async move {
            assert!(matches!(receiver.recv().await, Some(Command::Quit)));
            tokio::time::sleep(Duration::from_millis(25)).await;
            sender
                .send(Arc::new(coordinator::View {
                    stopped: true,
                    ..Default::default()
                }))
                .unwrap();
        });
        let mut bridge = Bridge { commands, views };
        let started = Instant::now();
        runtime.block_on(shutdown_bridge(&mut bridge)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(20));
    }

    fn quit_bridge(
        runtime: &tokio::runtime::Runtime,
        terminal: coordinator::View,
    ) -> std::io::Result<()> {
        let (commands, mut receiver) = tokio::sync::mpsc::channel(1);
        let (sender, views) = tokio::sync::watch::channel(Arc::new(coordinator::View::default()));
        runtime.spawn(async move {
            assert!(matches!(receiver.recv().await, Some(Command::Quit)));
            sender.send(Arc::new(terminal)).unwrap();
            // The coordinator drops its sender after the terminal publication.
        });
        let mut bridge = Bridge { commands, views };
        runtime.block_on(shutdown_bridge(&mut bridge))
    }

    #[test]
    fn shutdown_bridge_reports_confirmed_outcome() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = quit_bridge(
            &runtime,
            coordinator::View {
                stopped: true,
                ..Default::default()
            },
        );
        assert!(result.is_ok());
    }

    #[test]
    fn shutdown_bridge_returns_real_unconfirmed_error() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = quit_bridge(
            &runtime,
            coordinator::View {
                stopped: false,
                shutdown_error: Some("2 streams remain after cleanup".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_ne!(error.kind(), std::io::ErrorKind::BrokenPipe);
        assert!(error.to_string().contains("2 streams remain after cleanup"));
    }

    #[test]
    fn shutdown_bridge_reports_already_failed_view() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (commands, _receiver) = tokio::sync::mpsc::channel(1);
        let (_sender, views) = tokio::sync::watch::channel(Arc::new(coordinator::View {
            shutdown_error: Some("boom".into()),
            ..Default::default()
        }));
        let mut bridge = Bridge { commands, views };
        let error = runtime.block_on(shutdown_bridge(&mut bridge)).unwrap_err();
        assert!(error.to_string().contains("boom"));
    }
}
