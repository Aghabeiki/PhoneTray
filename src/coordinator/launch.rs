use super::{
    discovery::{current_user, discover},
    jobs::{Job, Prepared},
    screen::{locked, screen_control, send},
    tool::checked,
    About, Coordinator,
};
use crate::{
    model::*,
    pairing, phone,
    storage::{history, settings_store},
};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

const LIST_CHANGED: &str = "The app list changed. Choose the app again.";

impl Coordinator {
    /// Consume an identity-bearing Open synchronously.  Do not make this async:
    /// the validation and creation of the revalidation job are one atomic
    /// coordinator turn, so a queued command cannot be retargeted meanwhile.
    pub(super) fn open_tagged(&mut self, tag: crate::model::RequestTag, package: String) {
        if self.view.launching {
            self.reject_open("Another app is still opening. Try again in a moment.");
            return;
        }
        if !self.view.ready {
            self.reject_open("Phone Tray is not ready yet. Try again in a moment.");
            return;
        }
        if self.view.selected.as_deref() != Some(tag.serial.as_str()) {
            self.reject_open("Another phone is selected now. Choose the app again.");
            return;
        }
        if !self.view.catalog_current {
            self.reject_open("The app list is being updated. Try again in a moment.");
            return;
        }
        if !self.authorized() {
            self.reject_open("The phone is not ready. Unlock it and allow debugging.");
            return;
        }
        let Some(catalog) = self.view.catalog.as_ref() else {
            self.reject_open(LIST_CHANGED);
            return;
        };
        if catalog.tag != tag {
            self.reject_open(LIST_CHANGED);
            return;
        }
        let Some(app) = catalog.apps.iter().find(|app| app.package == package) else {
            self.reject_open(LIST_CHANGED);
            return;
        };
        let profile = self.settings.get().profile;
        if !crate::picker::apps::supports_profile(app, self.settings.get().display(profile)) {
            self.reject_open(&format!(
                "{} can't open in the {} layout ({}). Choose another layout.",
                app.label,
                profile.label(),
                crate::picker::apps::orientation_hint(app).to_lowercase()
            ));
            return;
        }
        let serial = tag.serial.clone();
        // Stream identity is the physical phone, not the connection.
        let device = self.view.devices.iter().find(|d| d.serial == serial);
        let phone_key = device.map_or_else(|| serial.clone(), |d| d.phone_key().to_owned());
        if self.streams.is_app_active(&phone_key, &package) {
            self.reject_open("That app is already open.");
            return;
        }
        let limit = self.settings.get().max_apps_per_phone;
        if self.streams.active_count_for(&phone_key) >= limit as usize {
            self.reject_open(&format!(
                "This phone already has {limit} apps open. Stop one first, or raise the limit in Settings."
            ));
            return;
        }

        // All identity checks above and this job creation occur without await.
        let name = device
            .and_then(|device| device.model.clone())
            .unwrap_or_else(|| serial.clone());
        let req = LaunchRequest {
            user: tag.user,
            target: LaunchTarget {
                serial: serial.clone(),
                package,
                phone_name: name,
                app_label: app.label.clone(),
                profile,
                history_key: phone_key,
                // Decided when the launch is revalidated (needs the probe).
                turn_screen_off: false,
            },
        };
        // An option set in Settings that this scrcpy lacks: refuse
        // with its name rather than letting scrcpy fail after the window opens.
        if let Some(flag) = self.missing_scrcpy_option(&req.target) {
            self.view.report(About::Action, format!(
                "This scrcpy does not support {flag}, which one of your settings needs. Turn that setting off (under Settings, some are in Advanced) or update scrcpy."
            ));
            return;
        }
        self.view.launching = true;
        self.view.launching_label = Some(req.target.app_label.clone());
        self.launch_cancel = watch::channel(false).0;
        let cancel = self.launch_cancel.subscribe();
        let adb = self.tool(&self.programs.adb);
        let lock = self.discovery_lock.clone();
        let options = self.settings.get().scrcpy;
        let key = req.target.history_key.clone();
        // From here until it is put back, Phone Tray holds the phone.
        self.serial_key.insert(serial.clone(), key.clone());
        let phone = self.phone(&key);
        phone.cancel_restore();
        let phone_lock = phone.lock.clone();
        phone.hold.get_or_insert_with(Default::default).preparing = true;
        let probe = options.screen_off && phone.control.is_none();
        // The phone's state before its first app: what to go back to later.
        let first = !self.streams.is_active(&key);
        self.jobs.spawn(async move {
            let mut prepared = Prepared::default();
            let result = async {
                let devices = discover(&adb, cancel.clone(), lock).await?;
                let state = devices
                    .iter()
                    .find(|device| device.serial == serial)
                    .map(|device| device.state.clone());
                let user = if state == Some(DeviceState::Authorized) {
                    Some(current_user(&adb, &serial, cancel.clone()).await?)
                } else {
                    None
                };
                if state == Some(DeviceState::Authorized) {
                    if probe {
                        prepared.control = screen_control(&adb, &serial, cancel.clone()).await;
                    }
                    // An asleep phone shows nothing on the app's display: wake
                    // it (not unlock) first; the screen goes dark again once
                    // the app is open. Best effort: a failure only means the
                    // user may have to wake the phone. Not before a sleep or
                    // screen command still on its way has arrived.
                    let _waking = locked(&phone_lock, &mut cancel.clone())
                        .await
                        .ok_or("Launch cancelled.")?;
                    let mut awake = None;
                    if first {
                        if let Ok(args) = phone::adb_wakefulness_args(&serial) {
                            awake = checked(&adb, &args, DISCOVERY_TIMEOUT, cancel.clone())
                                .await
                                .ok()
                                .and_then(|text| phone::parse_awake(&text));
                        }
                    }
                    if options.keep_awake && !*cancel.borrow() {
                        if let Ok(args) = phone::adb_wake_args(&serial) {
                            prepared.woke = awake == Some(false);
                            let _ = send(&adb, &args, DISCOVERY_TIMEOUT).await;
                        }
                    }
                }
                Ok(LaunchContext {
                    device_state: state,
                    current_user: user,
                    catalog_current: false,
                })
            }
            .await;
            Job::Launch(tag, req, result, prepared)
        });
    }
    pub(super) fn reject_open(&mut self, reason: &str) {
        self.view.report(About::Action, reason);
    }
    /// The first optional scrcpy option the launch of `target` needs that the
    /// installed scrcpy does not advertise.
    pub(super) fn missing_scrcpy_option(&self, target: &LaunchTarget) -> Option<String> {
        let wifi = pairing::is_wireless_serial(&target.serial);
        crate::stream::scrcpy_option_args(&self.settings.get().scrcpy, target, wifi)
            .into_iter()
            .map(|arg| arg.split('=').next().unwrap_or_default().to_owned())
            .find(|flag| !self.scrcpy_flags.contains(flag))
    }

    /// Remember the picker's profile and persist it, so it survives restarts.
    pub(super) fn set_profile(&mut self, profile: ProfileKind) {
        if self.settings.get().profile == profile {
            return;
        }
        let updated = Settings {
            profile,
            ..*self.settings.get()
        };
        // Changing only the profile cannot make valid settings invalid.
        let Ok(updated) = crate::settings::validate(updated) else {
            return;
        };
        if let Err(error) = settings_store::save_settings(&self.paths.config_file, &updated) {
            // Still apply it for this session; only persistence failed.
            self.view.report(
                About::Action,
                format!("Could not save the selected layout. Check free disk space and permissions ({error})."),
            );
        }
        self.settings = updated;
        self.view.settings = *updated.get();
    }
    /// File what a launch preparation found and did under its phone. Returns
    /// the phone's key.
    pub(super) fn note_prepared(&mut self, serial: &str, key: &str, found: Prepared) -> String {
        // A hardware id learned while this launch was being revalidated wins
        // over the key snapshotted when it started.
        let key = self
            .hardware_ids
            .get(serial)
            .or_else(|| self.serial_key.get(serial))
            .cloned()
            .unwrap_or_else(|| key.to_owned());
        self.serial_key.insert(serial.to_owned(), key.clone());
        let phone = self.phone(&key);
        // The connection of a running stream is not changed by a launch that
        // may start nothing.
        phone.serial.get_or_insert_with(|| serial.to_owned());
        phone.control = found.control.or(phone.control);
        let hold = phone.hold.get_or_insert_with(Default::default);
        hold.preparing = false;
        hold.woke |= found.woke;
        key
    }

    /// A launch that starts no app needs no handling of its own here: its
    /// phone is put back at the end of the turn (`release_idle_phones`).
    pub(super) fn on_launch(
        &mut self,
        tag: RequestTag,
        mut req: LaunchRequest,
        result: Result<LaunchContext, String>,
        prepared: Prepared,
    ) {
        self.view.launching = false;
        self.view.launching_label = None;
        let key = self.note_prepared(&req.target.serial, &req.target.history_key, prepared);
        req.target.history_key = key.clone();
        // Phones without `cmd display power-off`: scrcpy switches the screen
        // off with the phone's first app (when this scrcpy has the option).
        // Only over Wi-Fi.
        req.target.turn_screen_off = self.settings.get().scrcpy.screen_off
            && pairing::is_wireless_serial(&req.target.serial)
            && self.phone(&key).control == Some(phone::ScreenControl::Scrcpy)
            && self.scrcpy_flags.contains("--turn-screen-off")
            && !self.streams.is_active(&key);
        if tag.generation.0 != self.epoch || self.view.selected.as_deref() != Some(&tag.serial) {
            return;
        }
        let mut ctx = match result {
            Ok(ctx) => ctx,
            // Nothing was learned about the phone: the list stays.
            Err(e) => {
                self.view.report(About::Action, e);
                return;
            }
        };
        ctx.catalog_current =
            self.view.catalog_current && self.view.catalog.as_ref().is_some_and(|c| c.tag == tag);
        let changed =
            ctx.current_user != Some(req.user) || ctx.device_state != Some(DeviceState::Authorized);
        let serial = req.target.serial.clone();
        // No await between this fresh context and process construction/spawn.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        match self
            .streams
            .launch(req, ctx, &self.settings, &mut self.view.history, now)
        {
            Ok(_) => {
                self.phone(&key).serial = Some(serial);
                self.take_over_screen(&key);
                if let Err(e) = history::save_history(&self.paths, &self.view.history) {
                    self.view.report(
                        About::Action,
                        format!("Could not save your recent apps. Check free disk space and permissions ({e})."),
                    );
                }
            }
            Err(e) => self.view.report(About::Action, e.to_string()),
        }
        if changed {
            self.invalidate();
        }
    }
}
