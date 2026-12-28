//! The update banner of the picker and the Updates group of Settings.

use super::settings::{hinted_row, setting_row, settings_group};
use super::widgets::quiet;
use super::{App, Message};
use crate::ui;
use iced::{
    widget::{button, column, container, horizontal_space, row, text, text::Wrapping, toggler},
    Alignment, Element, Length,
};
use phone_tray::coordinator::{About, AvailableUpdate, UpdateStep};

/// What an install under way is doing.
pub(super) fn progress(step: UpdateStep, version: &str) -> Option<String> {
    match step {
        UpdateStep::Idle => None,
        UpdateStep::Downloading => Some(format!("Downloading v{version}\u{2026}")),
        UpdateStep::Verifying => Some("Verifying update\u{2026}".into()),
        UpdateStep::Installing => Some("Installing update\u{2026}".into()),
    }
}

/// The primary button of an update; disabled while one is under way.
fn action(label: &str, message: Option<Message>) -> Element<'_, Message> {
    button(text(label).size(13))
        .padding([5, 12])
        .style(ui::accent_button)
        .on_press_maybe(message)
        .into()
}

impl App {
    /// The newer version, told to the tray menu when it changes.
    pub(super) fn offer_update_in_tray(&mut self) {
        let version = self
            .view
            .update
            .available
            .as_ref()
            .map(|a| a.version.clone());
        if version != self.tray_update {
            self.tray.set_update(version.clone());
            self.tray_update = version;
        }
    }

    /// Whether an update would close something the user has open.
    fn apps_would_close(&self) -> bool {
        !self.view.active.is_empty() || self.view.launching
    }

    pub(super) fn ask_to_update(&mut self) {
        if self.apps_would_close() {
            self.confirm_update = true;
        } else {
            self.send(phone_tray::coordinator::Command::InstallUpdate);
        }
    }

    /// The question before closing apps, while it still matters.
    pub(super) fn confirming_update(&self) -> bool {
        self.confirm_update && self.apps_would_close() && self.view.update.step == UpdateStep::Idle
    }

    fn confirm_rows(&self) -> Element<'_, Message> {
        column![
            text("Updating closes running apps").size(13),
            row![
                horizontal_space(),
                quiet("Cancel", Message::CancelUpdate),
                action("Close apps & update", Some(Message::ConfirmUpdate)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(6)
        .into()
    }

    /// Update, or Open release where this copy can't be replaced.
    fn update_button(&self, update: &AvailableUpdate) -> Element<'_, Message> {
        let idle = self.view.update.step == UpdateStep::Idle;
        if update.can_install {
            action("Update", idle.then_some(Message::Update))
        } else {
            action("Open release", idle.then_some(Message::OpenRelease))
        }
    }

    /// The banner's title, if there is a banner.
    pub(super) fn update_title(&self) -> Option<String> {
        let update = &self.view.update;
        let available = update.available.as_ref()?;
        if let Some(line) = progress(update.step, &available.version) {
            return Some(line);
        }
        (!update.dismissed || self.show_dismissed_update)
            .then(|| format!("Update available: v{}", available.version))
    }

    pub(super) fn update_banner(&self) -> Option<Element<'_, Message>> {
        let title = self.update_title()?;
        let available = self.view.update.available.as_ref()?;
        let content = if self.confirming_update() {
            self.confirm_rows()
        } else {
            let idle = self.view.update.step == UpdateStep::Idle;
            row![text(title)
                .size(13)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill)]
            .push_maybe(idle.then(|| quiet("Dismiss", Message::DismissUpdate)))
            .push(self.update_button(available))
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        };
        Some(
            container(content)
                .padding([8, 10])
                .width(Length::Fill)
                .style(ui::banner(ui::ACCENT_TEXT))
                .into(),
        )
    }

    /// What Settings says about updates.
    pub(super) fn update_status(&self) -> Option<String> {
        let update = &self.view.update;
        let version = update.available.as_ref().map(|a| a.version.as_str());
        if let Some(line) = progress(update.step, version.unwrap_or_default()) {
            return Some(line);
        }
        if update.checking {
            return Some("Checking\u{2026}".into());
        }
        if let Some(problem) = self.view.problems.get(&About::Update) {
            return Some(problem.text.clone());
        }
        if let Some(error) = &update.check_error {
            return Some(error.clone());
        }
        match version {
            Some(version) => Some(format!("Update available: v{version}")),
            None => update.checked.then(|| "Up to date".into()),
        }
    }

    pub(super) fn updates_group(&self) -> Element<'_, Message> {
        let update = &self.view.update;
        let busy = update.checking || update.step != UpdateStep::Idle;
        let switch = toggler(self.settings.check_for_updates)
            .on_toggle(Message::CheckUpdates)
            .size(20)
            .style(ui::switch);
        let check = button(text("Check now").size(12))
            .padding([3, 10])
            .style(ui::card_button)
            .on_press_maybe((!busy).then_some(Message::CheckForUpdates));
        let mut rows = vec![
            hinted_row(
                "Check for updates",
                "Checks GitHub Releases daily. Never installs without asking.",
                switch.into(),
            ),
            setting_row(concat!("Version ", env!("CARGO_PKG_VERSION")), check.into()),
        ];
        if let Some(status) = self.update_status() {
            rows.push(
                text(status)
                    .size(12)
                    .color(ui::SECONDARY)
                    .wrapping(Wrapping::WordOrGlyph)
                    .into(),
            );
        }
        if let Some(available) = &update.available {
            rows.push(if self.confirming_update() {
                self.confirm_rows()
            } else {
                row![horizontal_space(), self.update_button(available)].into()
            });
        }
        settings_group("UPDATES", rows, None)
    }
}
