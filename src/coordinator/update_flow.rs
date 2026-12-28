//! Newer releases: when to ask GitHub, what to show, and downloading one when
//! the user says so. Checking never downloads or installs anything.

use super::{jobs::Job, About, Coordinator};
use crate::{
    model::{AppPaths, CancelRx},
    process_group::{self, CleanupTracker},
    settings::sanitize_display_text,
    update::{
        self,
        install::{self, ManagedInstall, PendingUpdate},
        run::{run, RunError},
        verify, Release, State, Version,
    },
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;

const SHORT_TIMEOUT: Duration = Duration::from_secs(20);
const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(120);
const TAR_TIMEOUT: Duration = Duration::from_secs(60);
const OPEN_WAIT: Duration = Duration::from_secs(10);
/// A check that failed (offline at login, say) is tried again this soon.
const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);
const ICON: &str = "io.gitlab.amin_aghabeiki.PhoneTray";

/// The tools and addresses of the updater, injected so tests never reach the
/// network or the real home folder.
#[derive(Debug, Clone)]
pub struct UpdatePrograms {
    pub curl: PathBuf,
    pub tar: PathBuf,
    pub xdg_open: PathBuf,
    pub notify_send: PathBuf,
    pub api_url: String,
    /// `None`: this copy is not replaced, only the release page is offered.
    pub managed: Option<ManagedInstall>,
    /// How long after starting the first automatic check waits.
    pub first_check_after: Duration,
    pub check_every: Duration,
}

impl UpdatePrograms {
    pub fn host(managed: Option<ManagedInstall>) -> Self {
        Self {
            curl: "curl".into(),
            tar: "tar".into(),
            xdg_open: "xdg-open".into(),
            notify_send: "notify-send".into(),
            api_url: update::API_URL.into(),
            managed,
            first_check_after: Duration::from_secs(15),
            check_every: Duration::from_secs(24 * 60 * 60),
        }
    }
}

/// How far an asked-for install is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateStep {
    #[default]
    Idle,
    Downloading,
    Verifying,
    /// Verified: Phone Tray is stopping so the installer can run.
    Installing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: String,
    /// Otherwise only the release page is offered.
    pub can_install: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateView {
    pub available: Option<AvailableUpdate>,
    /// The user dismissed the banner for this version.
    pub dismissed: bool,
    pub step: UpdateStep,
    pub checking: bool,
    /// GitHub has answered at some time, so "up to date" may be said.
    pub checked: bool,
    /// Why the last check the user asked for failed.
    pub check_error: Option<String>,
}

pub(super) struct Updater {
    programs: UpdatePrograms,
    state: State,
    /// A release newer than this program.
    release: Option<Release>,
    /// A check is running; true if the user asked for it.
    checking: Option<bool>,
    /// No automatic check before this.
    not_before: Instant,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn newer(release: Option<Release>) -> Option<Release> {
    release.filter(|r| r.version > Version::current())
}

impl Updater {
    pub(super) fn new(programs: UpdatePrograms, paths: &AppPaths, check: bool) -> Self {
        let mut state = State::load(&paths.cache_dir);
        // Right after an update the remembered release is this program.
        if state
            .latest()
            .is_some_and(|r| r.version <= Version::current())
        {
            state.set_latest(None);
            state.save(&paths.cache_dir);
        }
        let release = newer(state.latest()).filter(|_| check);
        let not_before = Instant::now() + programs.first_check_after;
        Self {
            programs,
            state,
            release,
            checking: None,
            not_before,
        }
    }

    /// How long until the next automatic check, by the wall clock (which,
    /// unlike the timer, moves on while the computer sleeps).
    fn wait(&self) -> Duration {
        let now = now_ms();
        let last = self.state.last_checked_ms;
        // A time from the future (a clock set back) is no answer.
        if last > now {
            return Duration::ZERO;
        }
        let every = self.programs.check_every;
        let since = Duration::from_millis(now - last);
        every.saturating_sub(since)
    }
}

impl Coordinator {
    pub(super) fn update_step(&self) -> UpdateStep {
        self.view.update.step
    }

    fn show_update(&mut self) {
        let Some(updater) = &self.update else {
            return;
        };
        let available = updater.release.as_ref().map(|r| AvailableUpdate {
            version: r.version.to_string(),
            can_install: r.assets.is_some() && updater.programs.managed.is_some(),
        });
        self.view.update.dismissed = available
            .as_ref()
            .is_some_and(|a| updater.state.dismissed_version.as_deref() == Some(&a.version));
        self.view.update.available = available;
        self.view.update.checked = updater.state.last_checked_ms > 0;
        self.view.update.checking = updater.checking.is_some();
    }

    /// Show what an earlier run found, or that installing it failed.
    pub(super) fn start_updates(&mut self) {
        if let Some(message) = install::take_error(&self.paths.cache_dir) {
            self.view.report(About::Update, message);
        }
        self.show_update();
    }

    /// The setting was saved: what was found before shows again when turned on.
    pub(super) fn update_setting_changed(&mut self, was_on: bool) {
        let on = self.settings.get().check_for_updates;
        if let Some(updater) = self.update.as_mut().filter(|_| on && !was_on) {
            if updater.release.is_none() {
                updater.release = newer(updater.state.latest());
            }
        }
        self.show_update();
    }

    /// When the run loop should wake for an automatic check.
    pub(super) fn update_due(&self) -> Option<Instant> {
        let updater = self.update.as_ref().filter(|u| {
            u.checking.is_none()
                && self.settings.get().check_for_updates
                && self.update_step() == UpdateStep::Idle
        })?;
        // Looked at again each hour at the latest: the clock may have jumped.
        let wait = updater.wait().min(RETRY_AFTER);
        Some(updater.not_before.max(Instant::now() + wait))
    }

    pub(super) fn check_for_updates_if_due(&mut self) {
        let due = self.update_due().is_some()
            && self
                .update
                .as_ref()
                .is_some_and(|u| Instant::now() >= u.not_before && u.wait().is_zero());
        if due {
            self.start_check(false);
        }
    }

    pub(super) fn check_for_updates_now(&mut self) {
        if self.update_step() != UpdateStep::Idle {
            return;
        }
        self.view.update.check_error = None;
        self.view.resolve(About::Update);
        match self.update.as_mut() {
            // One already running answers the user too.
            Some(updater) if updater.checking.is_some() => updater.checking = Some(true),
            Some(_) => self.start_check(true),
            None => {}
        }
    }

    fn start_check(&mut self, asked: bool) {
        let Some(updater) = self.update.as_mut() else {
            return;
        };
        updater.checking = Some(asked);
        let programs = updater.programs.clone();
        let cancel = self.quit.subscribe();
        let cleanup = self.cleanup.clone();
        self.jobs.spawn(async move {
            let answer = curl(
                &programs,
                &programs.api_url,
                SHORT_TIMEOUT,
                update::MAX_API_BYTES,
                cancel,
                &cleanup,
            )
            .await
            .and_then(|json| update::parse_release(&json));
            Job::UpdateChecked(answer)
        });
        self.show_update();
    }

    pub(super) fn on_update_checked(&mut self, answer: Result<Option<Release>, String>) {
        // An install under way keeps the release it was started for.
        if self.update_step() != UpdateStep::Idle {
            if let Some(updater) = self.update.as_mut() {
                updater.checking = None;
            }
            self.show_update();
            return;
        }
        let Some(updater) = self.update.as_mut() else {
            return;
        };
        let asked = updater.checking.take() == Some(true);
        let mut notify = None;
        match answer {
            Err(error) => {
                updater.not_before = Instant::now() + updater.programs.check_every.min(RETRY_AFTER);
                // Only someone who asked is told: offline is normal.
                if asked {
                    self.view.update.check_error = Some(sanitize_display_text(&error, 200));
                }
            }
            Ok(release) => {
                let release = newer(release);
                updater.state.last_checked_ms = now_ms();
                updater.state.set_latest(release.as_ref());
                if let Some(release) = &release {
                    let version = release.version.to_string();
                    if asked {
                        updater.state.dismissed_version = None;
                    }
                    if updater.state.notified_version.as_ref() != Some(&version) {
                        updater.state.notified_version = Some(version.clone());
                        // Someone who asked is looking at the answer already.
                        notify = (!asked).then_some(version);
                    }
                }
                updater.release = release;
                updater.state.save(&self.paths.cache_dir);
                self.view.update.check_error = None;
            }
        }
        if let Some(version) = notify {
            self.notify(&version);
        }
        self.show_update();
    }

    /// Best effort: without `notify-send` the banner and tray still say it.
    fn notify(&mut self, version: &str) {
        let Some(updater) = &self.update else {
            return;
        };
        let program = updater.programs.notify_send.clone();
        let args = vec![
            "--app-name=Phone Tray".to_owned(),
            format!("--icon={ICON}"),
            format!("Phone Tray v{version} is available"),
            "Open Phone Tray to update.".to_owned(),
        ];
        let cancel = self.quit.subscribe();
        let cleanup = self.cleanup.clone();
        self.jobs.spawn(async move {
            let _ = run(
                program.as_os_str(),
                &args,
                Duration::from_secs(10),
                4096,
                cancel,
                &cleanup,
            )
            .await;
            Job::UpdateQuiet
        });
    }

    pub(super) fn dismiss_update(&mut self) {
        let Some(updater) = self.update.as_mut() else {
            return;
        };
        if let Some(release) = &updater.release {
            updater.state.dismissed_version = Some(release.version.to_string());
            updater.state.save(&self.paths.cache_dir);
        }
        self.show_update();
    }

    pub(super) fn open_release_page(&mut self) {
        let Some(updater) = &self.update else {
            return;
        };
        let Some(release) = &updater.release else {
            return;
        };
        self.view.resolve(About::Update);
        let program = updater.programs.xdg_open.clone();
        let url = release.page_url.clone();
        let mut cancel = self.quit.subscribe();
        self.jobs.spawn(async move {
            let args = [url.clone()];
            let opened = tokio::select! {
                result = process_group::run_detached(program.as_os_str(), &args, OPEN_WAIT) => result,
                _ = crate::catalog_transport::cancelled(&mut cancel) => Ok(()),
            };
            Job::ReleaseOpened(opened.map_err(|_| {
                format!("Could not open a browser. The release is at {url}")
            }))
        });
    }

    /// Only on the user's word: download, then verify, then stop so that the
    /// installer can run.
    pub(super) fn install_update(&mut self) {
        if self.update_step() != UpdateStep::Idle {
            return;
        }
        let Some(updater) = &self.update else {
            return;
        };
        let Some(release) = updater
            .release
            .clone()
            .filter(|r| r.assets.is_some() && updater.programs.managed.is_some())
        else {
            return;
        };
        let programs = updater.programs.clone();
        let cache = self.paths.cache_dir.clone();
        let cancel = self.quit.subscribe();
        let cleanup = self.cleanup.clone();
        self.view.resolve(About::Update);
        self.view.update.step = UpdateStep::Downloading;
        self.jobs.spawn(async move {
            let done = download(&programs, &release, &cache, cancel, &cleanup).await;
            Job::UpdateDownloaded(release.version, done)
        });
    }

    fn update_failed(&mut self, version: Version, error: &str) {
        install::remove_staging(&self.paths.cache_dir);
        self.view.update.step = UpdateStep::Idle;
        let error = sanitize_display_text(error, 200);
        self.view.report(
            About::Update,
            format!("Could not update to version {version}. {error}."),
        );
    }

    pub(super) fn on_update_downloaded(&mut self, version: Version, done: Result<(), String>) {
        if let Err(error) = done {
            return self.update_failed(version, &error);
        }
        let Some(updater) = &self.update else {
            return;
        };
        let tar = updater.programs.tar.clone();
        let cache = self.paths.cache_dir.clone();
        let cancel = self.quit.subscribe();
        let cleanup = self.cleanup.clone();
        self.view.update.step = UpdateStep::Verifying;
        self.jobs.spawn(async move {
            let staged = unpack(&tar, version, &cache, cancel, &cleanup).await;
            Job::UpdateStaged(version, staged)
        });
    }

    pub(super) fn on_update_staged(&mut self, version: Version, staged: Result<PathBuf, String>) {
        let staged_dir = match staged {
            Ok(dir) => dir,
            Err(error) => return self.update_failed(version, &error),
        };
        let Some(managed) = self
            .update
            .as_ref()
            .and_then(|u| u.programs.managed.clone())
        else {
            return;
        };
        self.view.update.step = UpdateStep::Installing;
        self.view.pending_update = Some(PendingUpdate {
            version: version.to_string(),
            staged_dir,
            no_autostart: !install::autostart_enabled(&managed.autostart_file),
            installed_bin: managed.bin,
        });
    }
}

/// HTTPS only, redirects too, with time and size bounds. `-q` first: a
/// `.curlrc` must not change any of it.
fn curl_args(url: &str, timeout: Duration, max: usize) -> Vec<String> {
    [
        "-q",
        "--proto",
        "=https",
        "--tlsv1.2",
        "--proto-redir",
        "=https",
        "-fsSL",
        "--max-redirs",
        "5",
        "--connect-timeout",
        "15",
        "--max-time",
        &timeout.as_secs().to_string(),
        "--max-filesize",
        &max.to_string(),
        "-H",
        "Accept: application/vnd.github+json",
        "-A",
        &format!("PhoneTray/{}", update::CURRENT_VERSION),
        url,
    ]
    .map(str::to_owned)
    .to_vec()
}

async fn curl(
    programs: &UpdatePrograms,
    url: &str,
    timeout: Duration,
    max: usize,
    cancel: CancelRx,
    cleanup: &CleanupTracker,
) -> Result<Vec<u8>, String> {
    const UNREACHABLE: &str = "Could not reach GitHub. Check your internet connection";
    // A little longer than curl's own limit, which gives the better error.
    let limit = timeout + Duration::from_secs(5);
    let args = curl_args(url, timeout, max);
    match run(
        programs.curl.as_os_str(),
        &args,
        limit,
        max,
        cancel,
        cleanup,
    )
    .await
    {
        Ok(output) if output.success => Ok(output.stdout),
        Ok(_) => Err(UNREACHABLE.into()),
        Err(RunError::Spawn) => Err("Could not run curl. Check that it is installed".into()),
        Err(RunError::TooLarge) => Err("The download is larger than expected".into()),
        Err(_) => Err(UNREACHABLE.into()),
    }
}

/// Fetch the checksum and the archive into a new staging folder.
async fn download(
    programs: &UpdatePrograms,
    release: &Release,
    cache: &Path,
    cancel: CancelRx,
    cleanup: &CleanupTracker,
) -> Result<(), String> {
    let assets = release
        .assets
        .as_ref()
        .ok_or("There is nothing to download")?;
    let staging = install::new_staging(cache)
        .map_err(|e| format!("Could not make a folder for the download ({e})"))?;
    let name = update::archive_name(release.version);
    for (url, file, timeout, max) in [
        (
            &assets.checksum_url,
            format!("{name}.sha256"),
            SHORT_TIMEOUT,
            update::MAX_CHECKSUM_BYTES,
        ),
        (
            &assets.archive_url,
            name.clone(),
            ARCHIVE_TIMEOUT,
            update::MAX_ARCHIVE_BYTES,
        ),
    ] {
        let bytes = curl(programs, url, timeout, max, cancel.clone(), cleanup).await?;
        crate::storage::write_private_atomic(&staging.join(file), &bytes)
            .map_err(|e| format!("Could not save the download ({e})"))?;
    }
    Ok(())
}

/// Check the archive, unpack it and check what came out. Returns the release
/// folder.
async fn unpack(
    tar: &Path,
    version: Version,
    cache: &Path,
    cancel: CancelRx,
    cleanup: &CleanupTracker,
) -> Result<PathBuf, String> {
    let staging = install::staging_dir(cache);
    let name = update::archive_name(version);
    let archive = staging.join(&name);
    let read = |path: &Path, max| {
        crate::storage::read_bounded(path, max)
            .ok()
            .flatten()
            .ok_or_else(|| "The download could not be read".to_owned())
    };
    verify::verify_checksum(
        &read(
            &staging.join(format!("{name}.sha256")),
            update::MAX_CHECKSUM_BYTES,
        )?,
        &name,
        &read(&archive, update::MAX_ARCHIVE_BYTES)?,
    )?;

    let (Some(archive), Some(folder)) = (archive.to_str(), staging.to_str()) else {
        return Err("The cache folder's path is not text".into());
    };
    let tar_run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let cancel = cancel.clone();
        async move {
            match run(
                tar.as_os_str(),
                &args,
                TAR_TIMEOUT,
                64 * 1024,
                cancel,
                cleanup,
            )
            .await
            {
                Ok(output) if output.success => Ok(output.stdout),
                _ => Err("The archive could not be unpacked".to_owned()),
            }
        }
    };
    let listing = tar_run(&["--numeric-owner", "-tvzf", archive]).await?;
    let root = update::release_name(version);
    verify::check_listing(&String::from_utf8_lossy(&listing), &root)?;
    tar_run(&["--no-same-owner", "-xzf", archive, "-C", folder]).await?;
    let release = staging.join(root);
    verify::verify_sums(&release)?;
    Ok(release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_only_speaks_https_and_is_bounded() {
        let args = curl_args("https://api.github.com/x", SHORT_TIMEOUT, 7);
        assert_eq!(args[0], "-q");
        for pair in [
            ["--proto", "=https"],
            ["--proto-redir", "=https"],
            ["--max-redirs", "5"],
            ["--connect-timeout", "15"],
            ["--max-time", "20"],
            ["--max-filesize", "7"],
        ] {
            assert!(args.windows(2).any(|w| w == pair), "{pair:?} {args:?}");
        }
        assert!(args.contains(&"--tlsv1.2".to_owned()));
        assert!(!args.iter().any(|a| a == "-k" || a == "--insecure"));
        assert_eq!(args.last().unwrap(), "https://api.github.com/x");
    }
}
