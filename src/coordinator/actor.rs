use super::{
    capabilities::capabilities, catalog_flow, jobs::Job, tool::Tool, About, Command, Coordinator,
    PairingStatus, Programs, ScreenChange, View, COORDINATOR_CLEANUP_TIMEOUT,
};
use crate::{
    model::*,
    phone,
    picker::settings_form,
    process_group::CleanupTracker,
    storage::{history, settings_store},
    stream::{process::TokioRunner, session::StreamManager},
};
use std::sync::Arc;
use tokio::{
    sync::{mpsc, watch, Mutex},
    task::JoinSet,
};

impl Coordinator {
    pub(super) fn new(
        paths: AppPaths,
        programs: Programs,
        views: watch::Sender<Arc<View>>,
    ) -> Self {
        let settings = settings_store::load_settings(&paths.config_file);
        let history = history::load_history(&paths);
        let mut view = View {
            settings: *settings.value.get(),
            history: history.value,
            ..View::default()
        };
        for warning in [settings.warning, history.warning].into_iter().flatten() {
            view.warnings.push(warning.to_string());
        }
        let update = programs.update.clone().map(|programs| {
            super::update_flow::Updater::new(
                programs,
                &paths,
                settings.value.get().check_for_updates,
            )
        });
        let (events, stream_rx) = mpsc::unbounded_channel();
        let streams = StreamManager::new(
            TokioRunner,
            &programs.scrcpy,
            events,
            DEFAULT_PROCESS_LIMITS,
        );
        let mut coordinator = Self {
            update,
            paths,
            programs,
            view,
            settings: settings.value,
            views,
            streams,
            stream_rx,
            jobs: JoinSet::new(),
            epoch: 0,
            poll: phone::PollGate::new(),
            window_open: true,
            discovery_lock: Arc::new(Mutex::new(())),
            quit: watch::channel(false).0,
            discovery_cancel: watch::channel(false).0,
            catalog_cancel: watch::channel(false).0,
            launch_cancel: watch::channel(false).0,
            pairing_cancel: watch::channel(false).0,
            hardware_ids: std::collections::HashMap::new(),
            scrcpy_flags: std::collections::BTreeSet::new(),
            authorized_serials: Default::default(),
            phones: std::collections::BTreeMap::new(),
            screen_seq: 0,
            serial_key: std::collections::HashMap::new(),
            selected_key: None,
            pairing_attempt: 0,
            catalog_busy: false,
            load: Default::default(),
            job_failures: Vec::new(),
            cleanup: CleanupTracker::new(),
        };
        coordinator.start_updates();
        coordinator
    }
    /// Publish the view only if it differs from the last published one, so an
    /// idle coordinator neither allocates nor wakes the UI. Catalogs are
    /// `Arc`s, so the comparison short-circuits on pointer equality and a
    /// clone never copies icon data.
    pub(super) fn publish(&self) {
        self.views.send_if_modified(|current| {
            if **current == self.view {
                false
            } else {
                *current = Arc::new(self.view.clone());
                true
            }
        });
    }
    pub(super) fn invalidate(&mut self) {
        self.epoch += 1;
        self.discovery_cancel.send_replace(true);
        self.catalog_cancel.send_replace(true);
        self.launch_cancel.send_replace(true);
        self.view.catalog = None;
        self.view.loading = false;
        self.view.catalog_current = false;
        self.load = catalog_flow::Load::now();
        self.view.resolve(About::Apps);
    }
    pub(super) fn authorized(&self) -> bool {
        self.view
            .devices
            .iter()
            .any(|d| Some(&d.serial) == self.view.selected.as_ref() && phone::can_query(d))
    }
    pub(super) fn tool(&self, path: &std::path::Path) -> Tool {
        Tool::new(path, &self.cleanup)
    }
    /// Returns true when the coordinator must stop. Keeping this synchronous is
    /// also what lets unit tests exercise the same consumption path as run().
    pub(super) fn consume_command(&mut self, command: Command) -> bool {
        // A new request: what went wrong with the last one is old news.
        if matches!(
            command,
            Command::OpenTagged { .. }
                | Command::Select(_)
                | Command::SetProfile(_)
                | Command::Refresh
                | Command::Save(_)
                | Command::RemoveWifi
                | Command::SetPhoneScreen { .. }
        ) {
            self.view.resolve(About::Action);
        }
        // Also the screen's: asked by hand, failing again is news.
        if matches!(command, Command::SetPhoneScreen { .. }) {
            self.view.resolve(About::Screen(ScreenChange::Off));
            self.view.resolve(About::Screen(ScreenChange::On));
        }
        match command {
            Command::Quit => true,
            Command::SetWindowOpen(open) => {
                // What is about to be seen must not be stale.
                if open && !self.window_open {
                    self.poll.due_now();
                }
                self.window_open = open;
                if !open {
                    self.forget_power();
                }
                false
            }
            Command::Select(serial) => {
                if self
                    .view
                    .devices
                    .iter()
                    .any(|device| device.serial == serial)
                {
                    self.selected_key = self
                        .view
                        .devices
                        .iter()
                        .find(|d| d.serial == serial)
                        .map(|d| d.phone_key().to_owned());
                    self.view.selected = Some(serial);
                    self.invalidate();
                }
                false
            }
            Command::Refresh => {
                self.poll.reset_due();
                self.invalidate();
                false
            }
            Command::OpenTagged { tag, package } => {
                self.open_tagged(tag, package);
                false
            }
            Command::Stop { phone_key, package } => {
                self.streams.stop(&phone_key, &package);
                false
            }
            Command::SetProfile(profile) => {
                self.set_profile(profile);
                false
            }
            Command::StartQrPairing => {
                self.start_qr_pairing();
                false
            }
            Command::PairWithCode { address, code } => {
                self.pair_with_code(&address, &code);
                false
            }
            Command::SetPhoneScreen { phone_key, off } => {
                self.set_phone_screen(&phone_key, off);
                false
            }
            Command::RemoveWifi => {
                self.remove_wifi();
                false
            }
            Command::CancelPairing => {
                self.pairing_cancel.send_replace(true);
                self.pairing_attempt += 1;
                self.view.pairing = None;
                false
            }
            Command::CheckForUpdates => {
                self.check_for_updates_now();
                false
            }
            Command::DismissUpdate => {
                self.dismiss_update();
                false
            }
            Command::OpenReleasePage => {
                self.open_release_page();
                false
            }
            Command::InstallUpdate => {
                self.install_update();
                false
            }
            Command::Save(draft) => {
                self.view.settings_error = None;
                match settings_form::parse_and_validate(&draft) {
                    Err(errors) => {
                        let message = settings_form::describe_errors(&errors);
                        self.view.settings_error = Some(message);
                    }
                    Ok(settings) => {
                        match settings_store::save_settings(&self.paths.config_file, &settings) {
                            Err(error) => {
                                let message = format!(
                                    "Could not save settings. Check free disk space and permissions ({error})."
                                );
                                self.view.settings_error = Some(message);
                            }
                            Ok(()) => {
                                let checked = self.settings.get().check_for_updates;
                                self.settings = settings;
                                self.view.settings = *settings.get();
                                self.view.saved_revision += 1;
                                self.view.status =
                                    "Saved. Applies to the next app you open.".into();
                                self.update_setting_changed(checked);
                            }
                        }
                    }
                }
                false
            }
        }
    }
    /// How often the phones are needed: often while someone is looking or
    /// something depends on them.
    fn poll_interval(&self) -> std::time::Duration {
        let pairing = self.view.pairing.as_ref().is_some_and(|p| {
            matches!(
                p.status,
                PairingStatus::WaitingForScan | PairingStatus::Pairing
            )
        });
        if self.window_open
            || self.view.launching
            || pairing
            || self.streams.active_count() > 0
            || self.owes_give_back()
        {
            DISCOVERY_INTERVAL
        } else {
            DISCOVERY_IDLE_INTERVAL
        }
    }
    pub(super) fn retain_job_failure(&mut self, error: tokio::task::JoinError) {
        self.job_failures.push(error.to_string());
    }

    /// Test-only JoinSet fault injection.  This is intentionally private and
    /// compiled out of production rather than being an environment fault path.
    #[cfg(test)]
    pub(super) fn inject_test_join_failure(&mut self, panic: bool) {
        if panic {
            self.jobs.spawn(async {
                panic!("injected coordinator job panic");
                #[allow(unreachable_code)]
                Job::Capabilities(Ok(Default::default()))
            });
        } else {
            let task = self.jobs.spawn(std::future::pending::<Job>());
            task.abort();
        }
    }

    #[cfg(test)]
    pub(super) fn inject_test_hanging_job(&mut self) {
        self.jobs.spawn(std::future::pending::<Job>());
    }

    pub(super) async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let programs = self.programs.clone();
        let cleanup = self.cleanup.clone();
        let cancel = self.quit.subscribe();
        self.jobs.spawn(async move {
            Job::Capabilities(capabilities(&programs, &cleanup, cancel).await)
        });
        self.views.send_replace(Arc::new(self.view.clone()));
        loop {
            self.poll.set_interval(self.poll_interval());
            // Sleep until the discovery gate is next due; with discovery in
            // flight, not ready, or due now (started below) there is no timer.
            // The gate runs on the tokio clock so paused-time tests agree.
            let wake = (self.view.ready && !self.poll.in_flight())
                .then(|| self.poll.next_due())
                .flatten()
                .map(tokio::time::Instant::from_std);
            // Or until a failed app-list load is to be tried again.
            let wake = wake
                .into_iter()
                .chain(self.load_due())
                .chain(self.update_due())
                .min();
            tokio::select! {
                command = commands.recv() => match command {
                    None => break,
                    Some(command) => {
                        if self.consume_command(command) {
                            break;
                        }
                    }
                },
                Some(event) = self.stream_rx.recv() => match event {
                    // `view.active` is derived from the manager below. Each
                    // start: darken a phone we woke once, unless it sleeps by
                    // then.
                    StreamEvent::Started { serial, .. } => {
                        let key = self.phone_key_of(&serial);
                        self.phone(&key).serial = Some(serial);
                        // It may have ended already.
                        if self.settings.get().scrcpy.screen_off && self.streams.is_active(&key) {
                            self.switch_off_after_start(&key);
                        }
                    }
                    StreamEvent::Ended { outcome, reason, .. } => {
                        match outcome.kind {
                            ExitKind::Exited(0) | ExitKind::Stopped => {
                                self.view.status = format!("{reason}.");
                            }
                            _ => self.view.report(
                                About::Action,
                                format!(
                                    "The app stopped with an error (scrcpy {}).\n{}",
                                    outcome.kind,
                                    crate::stream::error_reason(&outcome.output_tail)
                                ),
                            ),
                        }
                    }
                },
                Some(result) = self.jobs.join_next(), if !self.jobs.is_empty() => match result {
                    Ok(job) => self.complete(job),
                    Err(e) => {
                        self.retain_job_failure(e);
                        let detail = self.job_failures.last().cloned().unwrap_or_default();
                        self.view.report(About::Startup, format!("Something went wrong inside Phone Tray. Quit it and start it again ({detail})."));
                        self.view.ready = false;
                    }
                },
                _ = tokio::time::sleep_until(wake.unwrap_or_else(tokio::time::Instant::now)), if wake.is_some() => {}
            }
            self.discover();
            // WaitFailed deliberately retains its StreamManager session, so it
            // stays visible here: hiding unconfirmed cleanup would permit a
            // false stopped report.
            self.view.active = self.streams.snapshot();
            self.release_idle_phones();
            self.reconcile_screens();
            self.start_catalog();
            self.check_for_updates_if_due();
            self.publish();
            // A verified update stops Phone Tray exactly as Quit does.
            if self.view.pending_update.is_some() {
                break;
            }
        }
        let screen_adb = self.tool(&self.programs.adb);
        self.quit.send_replace(true);
        self.pairing_cancel.send_replace(true);
        self.discovery_cancel.send_replace(true);
        self.catalog_cancel.send_replace(true);
        self.launch_cancel.send_replace(true);
        for phone in self.phones.values_mut() {
            phone.cancel_switch_off();
        }

        // A single deadline covers both halves of shutdown.  In particular, do
        // not wait forever for a cancellation-unaware job after stream cleanup
        // has completed (or vice versa).
        let drained = tokio::time::timeout(COORDINATOR_CLEANUP_TIMEOUT, async {
            // A launch or restore still in flight says how its phone is now
            // (it may have just woken it), so jobs are read before putting
            // phones back. A job that hangs gets only part of the deadline,
            // so it cannot keep the phones from being restored.
            let mut failures = Vec::new();
            let mut finished = Vec::new();
            let jobs = &mut self.jobs;
            let (_, remaining) = tokio::join!(
                tokio::time::timeout(COORDINATOR_CLEANUP_TIMEOUT / 2, async {
                    while let Some(result) = jobs.join_next().await {
                        match result {
                            // Dropped at once: it holds a phone's lock.
                            Ok(Job::ScreenState(..)) => {}
                            Ok(job) => finished.push(job),
                            Err(error) => failures.push(error.to_string()),
                        }
                    }
                }),
                self.streams.quit(),
            );
            for job in finished {
                self.settle(job);
            }
            // Phones in parallel; each phone's commands in order.
            let mut restores = JoinSet::new();
            for restore in self.release_all_phones() {
                restores.spawn(restore.run(screen_adb.clone()));
            }
            let jobs = &mut self.jobs;
            tokio::join!(
                async { while restores.join_next().await.is_some() {} },
                async {
                    while let Some(result) = jobs.join_next().await {
                        if let Err(error) = result {
                            failures.push(error.to_string());
                        }
                    }
                },
                // Background re-checks may still confirm an earlier one-shot
                // cleanup; give them the same deadline instead of failing now.
                self.cleanup.wait_clear(),
            );
            (failures, remaining)
        })
        .await;

        // A download cut short by Quit leaves nothing behind.
        if self.update.is_some() && self.view.pending_update.is_none() {
            crate::update::install::remove_staging(&self.paths.cache_dir);
        }

        let mut errors = std::mem::take(&mut self.job_failures);
        match drained {
            Ok((join_failures, remaining)) => {
                errors.extend(join_failures);
                if remaining != 0 {
                    let streams = counted(remaining, "stream");
                    errors.push(format!("cleanup left {streams} running"));
                } else {
                    // `quit` returning zero is the stream manager's explicit
                    // confirmation boundary.  This is not used on WaitFailed,
                    // because that leaves `remaining` non-zero.
                }
                self.view.active = self.streams.snapshot();
            }
            Err(_) => {
                self.jobs.abort_all();
                errors.push(format!(
                    "cleanup timed out after {} seconds",
                    COORDINATOR_CLEANUP_TIMEOUT.as_secs()
                ));
            }
        }
        if let Some(error) = self.cleanup.first_failure() {
            errors.push(format!("local process cleanup was not confirmed: {error}"));
        }

        if errors.is_empty() {
            self.view.stopped = true;
            self.view.shutdown_error = None;
            self.view.status = "Quit cleanup confirmed (0 streams remaining)".into();
        } else {
            self.view.stopped = false;
            let error = errors.join("; ");
            self.view.status = format!("Quit cleanup not confirmed: {error}");
            self.view.shutdown_error = Some(error);
        }
        self.views.send_replace(Arc::new(self.view.clone()));
    }
    pub(super) fn complete(&mut self, job: Job) {
        match job {
            Job::Capabilities(result) => self.on_capabilities(result),
            Job::Devices(epoch, devices, ids, user) => self.on_devices(epoch, devices, ids, user),
            Job::User(epoch, result) => self.on_user(epoch, result),
            Job::Cached(epoch, cached) => self.on_cached(epoch, cached),
            Job::Catalog(epoch, result) => self.on_catalog(epoch, result),
            Job::WifiRemoved(Ok(message)) => self.view.status = message,
            Job::WifiRemoved(Err(message)) => self.view.report(About::Action, message),
            Job::Pairing(attempt, result) => self.on_pairing(attempt, result),
            Job::Launch(tag, req, result, prepared) => self.on_launch(tag, req, result, prepared),
            Job::ScreenDue(seq) => self.on_screen_due(seq),
            Job::ScreenState(seq, answer, held) => self.on_screen_state(seq, answer, held),
            Job::Slept(seq, result) => self.on_slept(seq, result),
            Job::ScreenOff(seq, result) => self.on_screen_off(seq, result),
            Job::Restored(seq, result) => self.carry_on_restore(seq, result),
            Job::TurnedOn(seq, done) => self.on_turned_on(seq, done),
            Job::Power(seq, answer) => self.on_power(seq, answer),
            Job::ScreenCancelled | Job::UpdateQuiet => {}
            Job::UpdateChecked(answer) => self.on_update_checked(answer),
            Job::UpdateDownloaded(version, done) => self.on_update_downloaded(version, done),
            Job::UpdateStaged(version, staged) => self.on_update_staged(version, staged),
            Job::ReleaseOpened(Ok(())) => {}
            Job::ReleaseOpened(Err(message)) => self.view.report(About::Update, message),
        }
    }

    /// A job that finished during shutdown: record what it did to a phone,
    /// start nothing.
    fn settle(&mut self, job: Job) {
        match job {
            Job::Launch(_, req, _, prepared) => {
                self.note_prepared(&req.target.serial, &req.target.history_key, prepared);
            }
            Job::Restored(seq, result) => {
                self.on_restored(seq, result);
            }
            _ => {}
        }
    }
}
