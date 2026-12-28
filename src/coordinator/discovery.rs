use super::{
    jobs::Job,
    tool::{output, Tool},
    Coordinator,
};
use crate::{model::*, phone, storage::history};
use std::sync::Arc;
use tokio::sync::{watch, Mutex};

impl Coordinator {
    pub(super) fn discover(&mut self) {
        if !self.view.ready || !self.poll.try_begin(tokio::time::Instant::now().into_std()) {
            return;
        }
        let adb = self.tool(&self.programs.adb);
        // Commands on the phone only while its list can be seen.
        let serial = self.view.selected.clone().filter(|_| self.window_open);
        let epoch = self.epoch;
        self.discovery_cancel = watch::channel(false).0;
        let cancel = self.discovery_cancel.subscribe();
        let lock = self.discovery_lock.clone();
        let known: std::collections::HashSet<String> = self.hardware_ids.keys().cloned().collect();
        self.jobs.spawn(async move {
            let devices = discover(&adb, cancel.clone(), lock).await;
            // Learn the hardware serial of new authorized connections, once each.
            let mut ids = Vec::new();
            if let Ok(devices) = &devices {
                for d in devices {
                    if phone::can_query(d) && !known.contains(&d.serial) {
                        if let Some(id) = hardware_id(&adb, &d.serial, cancel.clone()).await {
                            ids.push((d.serial.clone(), id));
                        }
                    }
                }
            }
            let user = if let (Ok(devices), Some(serial)) = (&devices, serial) {
                if devices
                    .iter()
                    .any(|d| d.serial == serial && phone::can_query(d))
                {
                    Some(current_user(&adb, &serial, cancel).await)
                } else {
                    None
                }
            } else {
                None
            };
            Job::Devices(epoch, devices, ids, user)
        });
    }
    /// Keep the selection on the same physical phone. If its connection
    /// changed (USB plugged in or out, Wi-Fi reconnected), select that phone's
    /// current connection. A different phone is never chosen.
    pub(super) fn follow_selected_phone(&mut self) {
        let selected = self.view.selected.clone();
        if let Some(device) = self
            .view
            .devices
            .iter()
            .find(|d| Some(&d.serial) == selected.as_ref())
        {
            self.selected_key = Some(device.phone_key().to_owned());
            return;
        }
        let Some(key) = self.selected_key.clone() else {
            return;
        };
        let moved = self
            .view
            .devices
            .iter()
            .find(|d| {
                d.phone_key() == key || d.connections.iter().any(|c| Some(c) == selected.as_ref())
            })
            .map(|d| (d.serial.clone(), d.phone_key().to_owned()));
        if let Some((serial, phone_key)) = moved {
            self.selected_key = Some(phone_key);
            self.view.selected = Some(serial);
            self.invalidate();
        }
    }

    /// A hardware id was just learned for a connection that streams and recents
    /// were provisionally filed under by serial: move both to the phone key.
    pub(super) fn adopt_hardware_ids(&mut self, ids: &[(String, String)]) {
        let mut history_changed = false;
        for (serial, id) in ids {
            if serial == id {
                continue;
            }
            self.streams.rekey_phone(serial, serial, id);
            self.rekey_screen(serial, id);
            history_changed |= self.view.history.migrate_serial(serial, id);
        }
        if history_changed {
            if let Err(error) = history::save_history(&self.paths, &self.view.history) {
                self.view.report(
                    super::About::Action,
                    format!("Could not save your recent apps. Check free disk space and permissions ({error})."),
                );
            }
        }
    }
    pub(super) fn on_devices(
        &mut self,
        epoch: u64,
        devices: Result<Vec<Device>, String>,
        ids: Vec<(String, String)>,
        user: Option<Result<UserId, String>>,
    ) {
        if epoch != self.epoch {
            // Cancelled by invalidate(): not a probe failure, so no
            // backoff; a fresh poll for the new epoch starts at once.
            self.poll.cancel();
            return;
        }
        self.poll
            .finish(devices.is_ok(), tokio::time::Instant::now().into_std());
        let failed = devices.is_err();
        let devices = match devices {
            Ok(d) => d,
            // One failed listing says nothing about which phones are
            // attached: change nothing. A repeat shows it and clears them.
            Err(_) if self.poll.failures() == 1 => return,
            Err(e) => {
                self.view.report(super::About::Listing, e);
                vec![]
            }
        };
        // A failed probe (timeout, adb restarting, spawn error) says
        // nothing about which phones are attached. Only a successful
        // listing may report an active phone as lost; otherwise one
        // slow `adb devices` would stop every healthy stream.
        if !failed {
            // Checked against every connection (before grouping): a
            // stream on a phone's other connection is not lost.
            for serial in &self.streams.active_serials() {
                if !devices
                    .iter()
                    .any(|d| &d.serial == serial && phone::can_query(d))
                {
                    self.streams.device_lost(serial);
                }
            }
            // Forget hardware serials of connections that are gone.
            self.hardware_ids
                .retain(|serial, _| devices.iter().any(|d| &d.serial == serial));
            // Before grouping, which also keeps unusable connections.
            self.authorized_serials = devices
                .iter()
                .filter(|d| phone::can_query(d))
                .map(|d| d.serial.clone())
                .collect();
        }
        self.adopt_hardware_ids(&ids);
        self.hardware_ids.extend(ids);
        self.view.devices = phone::group_devices(devices, &self.hardware_ids);
        self.follow_selected_phone();
        if !failed {
            self.retry_give_backs();
            self.ask_power();
            self.view.resolve(super::About::Listing);
        }
        // Keep a lost serial selected: a subsequent poll must not silently select another phone.
        if self.view.selected.is_none() {
            if let phone::Selection::Selected(serial) =
                phone::reconcile_selection(&self.view.devices, None)
            {
                self.view.selected = Some(serial);
                self.follow_selected_phone();
                self.invalidate();
            }
        }
        if !self.authorized() {
            if self.view.catalog.is_some() || self.catalog_busy || self.load.failures > 0 {
                self.invalidate();
            }
            // The picker says what to do about the phone.
            if !failed {
                self.view.status.clear();
            }
        } else if epoch == self.epoch {
            // A failed check says nothing about the user.
            if let Some(Ok(user)) = user {
                self.note_user(user);
            }
        }
    }
}

pub(super) async fn discover(
    adb: &Tool,
    cancel: CancelRx,
    lock: Arc<Mutex<()>>,
) -> Result<Vec<Device>, String> {
    let _guard = lock.lock().await;
    output(adb, phone::adb_devices_args(), cancel)
        .await
        .map(|s| phone::parse_devices(&s))
}
/// Hardware serial of one connection, or `None` if the phone did not answer:
/// ask again. An answer without a usable serial files the connection's own, so
/// it is not asked for on every poll.
pub(super) async fn hardware_id(adb: &Tool, serial: &str, cancel: CancelRx) -> Option<String> {
    let args = phone::adb_hardware_id_args(serial).ok()?;
    let text = output(adb, args, cancel).await.ok()?;
    Some(phone::parse_hardware_id(&text).unwrap_or_else(|| serial.to_owned()))
}
pub(super) async fn current_user(
    adb: &Tool,
    serial: &str,
    cancel: CancelRx,
) -> Result<UserId, String> {
    let args = phone::adb_current_user_args(serial).map_err(|e| e.to_string())?;
    let text = output(adb, args, cancel).await?;
    phone::parse_current_user(&text)
        .map(UserId)
        .map_err(|e| e.to_string())
}
