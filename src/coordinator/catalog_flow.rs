use super::{discovery::current_user, jobs::Job, About, Coordinator};
use crate::{catalog_transport as transport, model::*, storage::catalog_cache};
use std::{sync::Arc, time::Duration};
use tokio::{sync::watch, time::Instant};

/// How long after each failed load of the app list to try again. After the
/// last, only something new (Refresh, another phone or user) loads it.
const LOAD_RETRIES: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(30),
];

/// The app-list load still to be started.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Load {
    /// When to start it; `None` when nothing is to be loaded.
    pub(super) due: Option<Instant>,
    /// Loads that failed in a row.
    pub(super) failures: usize,
    /// The Android user being loaded or loaded, once the phone named it.
    pub(super) user: Option<UserId>,
}

impl Load {
    /// A fresh load, at once.
    pub(super) fn now() -> Self {
        Load {
            due: Some(Instant::now()),
            failures: 0,
            user: None,
        }
    }
}

impl Coordinator {
    /// When the next load may start, if the phone is there for it.
    pub(super) fn load_due(&self) -> Option<Instant> {
        // A new phone or user is loaded once even with the window closed, so
        // the list is usable as soon as it opens (and a load already running
        // may finish). Trying again waits for someone to be looking.
        let wanted = self.load.failures == 0 || self.window_open;
        self.load
            .due
            .filter(|_| wanted && !self.catalog_busy && self.view.ready && self.authorized())
    }
    fn load_failed(&mut self) {
        let delay = LOAD_RETRIES.get(self.load.failures);
        self.load.failures += 1;
        self.load.due = delay.map(|delay| Instant::now() + *delay);
    }
    /// The phone named its current user: another one than the load's replaces
    /// the list and the load. True if it did.
    pub(super) fn note_user(&mut self, user: UserId) -> bool {
        let another = self.load.user.is_some_and(|known| known != user);
        if another {
            self.invalidate();
        }
        another
    }
    pub(super) fn start_catalog(&mut self) {
        if self.load_due().is_none_or(|due| due > Instant::now()) {
            return;
        }
        self.load.due = None;
        self.catalog_busy = true;
        self.view.loading = true;
        self.view.status = "Loading apps…".into();
        self.catalog_cancel = watch::channel(false).0;
        let cancel = self.catalog_cancel.subscribe();
        let adb = self.tool(&self.programs.adb);
        let serial = self.view.selected.clone().unwrap();
        let epoch = self.epoch;
        self.jobs
            .spawn(async move { Job::User(epoch, current_user(&adb, &serial, cancel).await) });
    }
    pub(super) fn on_user(&mut self, epoch: u64, result: Result<UserId, String>) {
        self.catalog_busy = false;
        if epoch != self.epoch {
            return;
        }
        match result {
            Err(e) => {
                self.view.loading = false;
                self.view.status.clear();
                self.view.report(About::Apps, e);
                self.load_failed();
            }
            Ok(user) => {
                if self.note_user(user) {
                    return;
                }
                self.load.user = Some(user);
                let tag = RequestTag {
                    serial: self.view.selected.clone().unwrap(),
                    user,
                    generation: Generation(epoch),
                };
                if self.view.catalog.is_none() {
                    // Reading every cached icon and decoding every PNG is
                    // disk and CPU work; keep it off the actor so Stop and
                    // Quit are never queued behind it.
                    let paths = self.paths.clone();
                    let cached_tag = tag.clone();
                    self.jobs.spawn(async move {
                        let cached = tokio::task::spawn_blocking(move || {
                            catalog_cache::load(&paths, cached_tag).map(validated_icons)
                        })
                        .await
                        .ok()
                        .flatten();
                        Job::Cached(epoch, cached)
                    });
                }
                let programs = self.programs.clone();
                let cleanup = self.cleanup.clone();
                let paths = self.paths.clone();
                let cancel = self.catalog_cancel.subscribe();
                self.catalog_busy = true;
                self.jobs.spawn(async move {
                    let fetched = transport::load_catalog_via_program(
                        programs.adb.as_os_str(),
                        &tag.serial.clone(),
                        &programs.helper,
                        tag,
                        cancel,
                        &cleanup,
                    )
                    .await;
                    let result = match fetched {
                        Err(error) => Err(error),
                        Ok(catalog) => tokio::task::spawn_blocking(move || {
                            let catalog = validated_icons(catalog);
                            let cache_error = catalog_cache::store(&paths, &catalog)
                                .err()
                                .map(|e| e.to_string());
                            (catalog, cache_error)
                        })
                        .await
                        .map_err(|e| {
                            CatalogError::Io(format!("catalog post-processing failed: {e}"))
                        }),
                    };
                    Job::Catalog(epoch, result)
                });
            }
        }
    }
    pub(super) fn on_cached(&mut self, epoch: u64, cached: Option<CatalogResult>) {
        // Cached rows are display-only and never authorize a launch.
        // A fresh catalog that already arrived must not be replaced.
        if epoch == self.epoch && !self.view.catalog_current && cached.is_some() {
            self.view.catalog = cached.map(Arc::new);
        }
    }
    pub(super) fn on_catalog(
        &mut self,
        epoch: u64,
        result: Result<(CatalogResult, Option<String>), CatalogError>,
    ) {
        self.catalog_busy = false;
        if epoch != self.epoch {
            return;
        }
        self.view.loading = false;
        match result {
            Err(e) => {
                self.view.catalog_current = false;
                let reason = crate::picker::apps::catalog_error_reason(&e);
                self.view.status.clear();
                self.view.report(
                    About::Apps,
                    format!("Could not load the app list. {reason}"),
                );
                self.load_failed();
            }
            Ok((catalog, cache_error)) => {
                self.load = Load {
                    user: self.load.user,
                    ..Load::default()
                };
                // Routine success stays short; details only when something
                // was actually skipped.
                let mut status = format!("{} apps", catalog.apps.len());
                if catalog.skipped_records > 0 {
                    status.push_str(&format!(
                        " \u{00b7} {} could not be read",
                        catalog.skipped_records
                    ));
                }
                self.view.status = status;
                self.view.resolve(About::Apps);
                if let Some(e) = cache_error {
                    self.view.report(
                        About::Action,
                        format!("Could not keep a copy of the app list; it will load again next time ({e})."),
                    );
                }
                self.view.catalog = Some(Arc::new(catalog));
                self.view.catalog_current = true;
            }
        }
    }
}

/// Validate every icon and prepare its circle-masked RGBA pixels. Each PNG is
/// decoded exactly once, here, on a blocking thread; an invalid icon is dropped
/// so the app shows the generic tile.
pub(super) fn validated_icons(mut catalog: CatalogResult) -> CatalogResult {
    catalog.icons.clear();
    for app in &mut catalog.apps {
        let Some(bytes) = &app.icon_png else { continue };
        match crate::icons::prepare_icon(bytes) {
            Some(icon) => {
                catalog.icons.insert(app.package.clone(), icon);
            }
            None => app.icon_png = None,
        }
    }
    catalog
}
