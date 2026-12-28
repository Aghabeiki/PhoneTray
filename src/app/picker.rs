use super::widgets::{
    close_button, letter_tile, one_line, phone_name, quiet, status_dot, SCROLL_GAP,
};
use super::{App, Message, Tab};
use super::{PhoneChoice, APP_LIST, SEARCH};

/// Space between the picker's parts.
const SPACING: u16 = 8;
/// Room for the card's rows: one phone with three apps and a bit of a fourth.
const CARD_ROWS_HEIGHT: f32 = 108.0;
use crate::ui;
use iced::{
    widget::{
        button, column, container, horizontal_space, image, pick_list, row, scrollable, text,
        text::Wrapping, text_input,
    },
    Alignment, Element, Length, Padding, Task,
};
use phone_tray::{
    coordinator::UpdateStep,
    lifecycle::TRAY_TITLE,
    model::{counted, Device, DeviceState, ProfileKind},
    phone::connection_kinds,
    picker::{
        apps::{matches_query, orientation_hint, supports_profile},
        devices::{device_options, screen_line, state_hint},
    },
    settings::sanitize_display_text,
    storage::history::split_apps,
};

/// The status line under the phone selector, and what the main area says
/// while there is no app list.
pub(super) struct Guidance {
    pub(super) color: iced::Color,
    pub(super) status: String,
    pub(super) title: String,
    pub(super) detail: Option<String>,
    /// Offer "Add phone over Wi-Fi" in the main area.
    pub(super) add_wifi: bool,
}

/// Why `device` can't be used and what to do about it: (short, steps).
fn unusable(device: &Device) -> Option<(String, String)> {
    let wireless = connection_kinds(device) == (false, true);
    match &device.state {
        DeviceState::Authorized => None,
        DeviceState::Unauthorized => Some((
            if wireless {
                "Allow debugging on the phone"
            } else {
                "Allow USB debugging on the phone"
            }
            .into(),
            "Unlock it and tap Allow.".into(),
        )),
        DeviceState::Offline => Some((
            "The phone is offline".into(),
            if wireless {
                "Reconnect it: turn Wireless debugging off and on."
            } else {
                "Reconnect it: unplug the cable\nand plug it in again."
            }
            .into(),
        )),
        DeviceState::Other(token) => Some((
            "The phone is not ready".into(),
            format!(
                "Unlock it, then reconnect it.\nadb reports \u{201c}{}\u{201d}.",
                sanitize_display_text(token, 64)
            ),
        )),
    }
}

fn connection_suffix(device: &Device) -> &'static str {
    match connection_kinds(device) {
        (true, true) => " \u{00b7} USB + Wi-Fi",
        (false, true) => " \u{00b7} Wi-Fi",
        (true, false) => " \u{00b7} USB",
        _ => "",
    }
}

impl App {
    pub(super) fn guidance(&self) -> Guidance {
        let devices = &self.view.devices;
        let selected = self.view.selected.as_ref();
        let listed = devices.iter().find(|d| Some(&d.serial) == selected);
        // An only phone that can't be used is never selected by itself.
        let only = devices.first().filter(|d| {
            selected.is_none() && devices.len() == 1 && d.state != DeviceState::Authorized
        });
        let guidance = |color, status: String, detail: Option<&str>| Guidance {
            color,
            title: status.clone(),
            status,
            detail: detail.map(str::to_owned),
            add_wifi: false,
        };
        if let Some(device) = listed.or(only) {
            if let Some((short, steps)) = unusable(device) {
                return guidance(ui::ORANGE, short, Some(&steps));
            }
            let title = if self.view.loading {
                "Loading apps\u{2026}"
            } else {
                "No app list yet. Press Refresh."
            };
            return Guidance {
                title: title.into(),
                ..guidance(ui::GREEN, "Connected".into(), None)
            };
        }
        let lost = selected.map(|serial| {
            let name = self.phone_labels.get(serial).unwrap_or(serial);
            format!("{name} disconnected")
        });
        if !devices.is_empty() {
            return match lost {
                Some(lost) => guidance(
                    ui::ORANGE,
                    lost,
                    Some("Reconnect it, or choose another phone."),
                ),
                None => guidance(ui::SECONDARY, "Choose a phone".into(), None),
            };
        }
        if !self.view.ready {
            return guidance(ui::SECONDARY, "Starting\u{2026}".into(), None);
        }
        Guidance {
            color: if lost.is_some() {
                ui::ORANGE
            } else {
                ui::SECONDARY
            },
            status: lost.unwrap_or_else(|| "No phone connected".into()),
            title: "Connect a phone".into(),
            detail: Some(
                "Plug it in with a USB cable and turn on\n\
                 USB debugging in Developer options,\n\
                 or add it over Wi-Fi."
                    .into(),
            ),
            add_wifi: true,
        }
    }

    /// What the phone selector says while nothing is selected. An only phone
    /// that can't be used is never selected, so name it here.
    pub(super) fn selector_placeholder(&self) -> String {
        let devices = &self.view.devices;
        match (self.view.selected.as_ref(), devices.as_slice()) {
            (None, [only]) if only.state != DeviceState::Authorized => {
                let name = device_options(devices)
                    .first()
                    .map_or_else(|| only.serial.clone(), |d| phone_name(&d.label));
                format!("{name}{}", connection_suffix(only))
            }
            (Some(serial), _) if devices.iter().all(|d| &d.serial != serial) => {
                "Phone disconnected".into()
            }
            _ => "Select a phone".into(),
        }
    }

    /// Said above the list while the phone can't take another app.
    pub(super) fn limit_line(&self) -> Option<String> {
        let (phone_key, _) = self.open_context()?;
        let open = self.view.active.get(&phone_key).map_or(0, |a| a.len());
        let limit = self.view.settings.max_apps_per_phone as usize;
        (open >= limit).then(|| {
            if open == limit {
                let apps = counted(limit, "app");
                format!("{open} of {apps} open. Stop one to open another.")
            } else {
                let apps = counted(open, "app");
                format!("{apps} open, the limit is {limit}. Stop some to open another.")
            }
        })
    }

    /// Said instead of the list when it has no row to show.
    pub(super) fn empty_list_message(&self, phone_key: &str) -> String {
        let query = self.search.trim();
        let running = self.view.active.get(phone_key);
        let running_match = self.view.catalog.iter().any(|c| {
            c.apps.iter().any(|app| {
                running.is_some_and(|r| r.contains(&app.package)) && matches_query(app, query)
            })
        });
        if running_match {
            "Already open. See Now streaming below.".into()
        } else if query.is_empty() {
            "No apps found on this phone.".into()
        } else {
            format!("No apps match \u{201c}{query}\u{201d}.")
        }
    }

    /// The phone the catalog belongs to and whether one more app may be opened.
    pub(super) fn open_context(&self) -> Option<(String, bool)> {
        let catalog = self.view.catalog.as_ref()?;
        let serial = &catalog.tag.serial;
        let phone_key = self
            .view
            .devices
            .iter()
            .find(|d| d.connections.contains(serial))
            .map_or(serial.as_str(), |d| d.phone_key())
            .to_owned();
        let open_count = self.view.active.get(&phone_key).map_or(0, |a| a.len());
        let can_open = open_count < self.view.settings.max_apps_per_phone as usize
            && self.view.catalog_current
            && !self.view.launching
            && self.view.update.step == UpdateStep::Idle
            && self.view.ready;
        Some((phone_key, can_open))
    }
    /// Listed apps in display order: recents first, then the rest. A running
    /// app is shown in the Now streaming card instead.
    pub(super) fn visible_apps(&self, phone_key: &str) -> Vec<&phone_tray::model::AppEntry> {
        let Some(catalog) = &self.view.catalog else {
            return Vec::new();
        };
        let split = split_apps(
            &self.view.history,
            phone_key,
            catalog.tag.user,
            &catalog.apps,
        );
        split
            .recents
            .into_iter()
            .chain(split.rest)
            .filter(|app| matches_query(app, &self.search))
            .filter(|app| {
                !self
                    .view
                    .active
                    .get(phone_key)
                    .is_some_and(|apps| apps.contains(&app.package))
            })
            .collect()
    }
    /// Packages Up/Down/Enter may pick: listed, supported by the
    /// selected layout, and only while another app can be opened.
    pub(super) fn launchable_packages(&self) -> Vec<String> {
        let Some((phone_key, can_open)) = self.open_context() else {
            return Vec::new();
        };
        if !can_open {
            return Vec::new();
        }
        let settings = &self.view.settings;
        let layout = settings.display(settings.profile);
        self.visible_apps(&phone_key)
            .into_iter()
            .filter(|app| supports_profile(app, layout))
            .map(|app| app.package.clone())
            .collect()
    }
    pub(super) fn navigate(&mut self, delta: i32) -> Task<Message> {
        if self.tab != Tab::Picker || self.lifecycle.quit_requested() {
            return Task::none();
        }
        let launchable = self.launchable_packages();
        if launchable.is_empty() {
            self.selected_app = None;
            return Task::none();
        }
        let current = self
            .selected_app
            .as_ref()
            .and_then(|p| launchable.iter().position(|q| q == p));
        let next = match current {
            None if delta >= 0 => 0,
            None => launchable.len() - 1,
            Some(i) => (i as i64 + i64::from(delta)).clamp(0, launchable.len() as i64 - 1) as usize,
        };
        let package = launchable[next].clone();
        // Best-effort scroll: position among all visible rows.
        let rows = self
            .open_context()
            .map(|(key, _)| self.visible_apps(&key))
            .unwrap_or_default();
        let at = rows.iter().position(|a| a.package == package).unwrap_or(0);
        let y = if rows.len() > 1 {
            at as f32 / (rows.len() - 1) as f32
        } else {
            0.0
        };
        self.selected_app = Some(package);
        iced::widget::scrollable::snap_to(
            iced::widget::scrollable::Id::new(APP_LIST),
            iced::widget::scrollable::RelativeOffset { x: 0.0, y },
        )
    }
    pub(super) fn picker_view(&self) -> Element<'_, Message> {
        let header = self.header(row![
            text(TRAY_TITLE).font(ui::SEMIBOLD).size(17),
            horizontal_space(),
            quiet("Add phone", Message::ShowPairing),
            quiet("Settings", Message::ShowSettings),
            quiet("Quit", Message::Quit),
        ]);

        // Phone selector with a one-line connection status underneath.
        let options = device_options(&self.view.devices);
        let choices: Vec<_> = options
            .iter()
            .map(|d| {
                // One row per physical phone, saying how it is connected.
                let suffix = self
                    .view
                    .devices
                    .iter()
                    .find(|device| device.serial == d.serial)
                    .map_or("", connection_suffix);
                // Say why a phone can't be used yet (e.g. USB debugging not
                // allowed: adb then hides its model, so the label is the serial).
                let hint = self
                    .view
                    .devices
                    .iter()
                    .find(|device| device.serial == d.serial)
                    .and_then(|device| {
                        state_hint(&device.state, connection_kinds(device) == (false, true))
                    })
                    .map(|hint| format!(" \u{00b7} {hint}"))
                    .unwrap_or_default();
                PhoneChoice {
                    serial: d.serial.clone(),
                    label: format!("{}{suffix}{hint}", phone_name(&d.label)),
                }
            })
            .collect();
        let selected_has_wifi = self
            .view
            .devices
            .iter()
            .find(|d| Some(&d.serial) == self.view.selected.as_ref())
            .is_some_and(|d| connection_kinds(d).1);
        let selected = choices
            .iter()
            .find(|d| Some(&d.serial) == self.view.selected.as_ref())
            .cloned();
        let guidance = self.guidance();
        let placeholder = self.selector_placeholder();
        let phone = column![
            row![
                pick_list(choices, selected, |choice| Message::Select(choice.serial))
                    .placeholder(placeholder)
                    .text_size(14)
                    .padding([7, 10])
                    .width(Length::Fill)
                    .style(ui::picker)
                    .menu_style(ui::picker_menu),
                quiet("Refresh", Message::Refresh),
            ]
            .push_maybe(selected_has_wifi.then(|| quiet("Remove Wi-Fi", Message::RemoveWifi)))
            .spacing(6)
            .align_y(Alignment::Center),
            row![
                status_dot(guidance.color),
                text(guidance.status).size(12).color(ui::SECONDARY),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .padding([0, 4]),
        ]
        .spacing(6);

        let search_box = text_input("Search", &self.search)
            .id(SEARCH)
            .on_input(Message::SearchChanged)
            .on_submit(Message::LaunchSelected)
            .size(14)
            .padding([7, 10])
            .style(ui::search_field);
        let search = row![search_box]
            .push_maybe((!self.search.is_empty()).then(|| close_button(Message::ClearSearch)))
            .spacing(4)
            .align_y(Alignment::Center);

        let mut picker = column![header]
            .push_maybe(self.update_banner())
            .push(phone)
            .push(search)
            .push(self.profile_switch())
            .spacing(SPACING);
        if let Some(line) = self.limit_line() {
            picker = picker.push(container(text(line).size(12).color(ui::ORANGE)).padding([0, 4]));
        }
        picker = picker.push(self.app_list());
        if let Some(card) = self.now_streaming() {
            picker = picker.push(card);
        }
        // Routine progress and results; problems have their own banner.
        let footer = if self.view.launching {
            let what = self.view.launching_label.as_deref().unwrap_or("app");
            Some((format!("Opening {what}\u{2026}"), ui::ACCENT_TEXT))
        } else if self.view.loading {
            self.view
                .catalog
                .as_ref()
                .map(|_| ("Refreshing app list\u{2026}".to_owned(), ui::SECONDARY))
        } else {
            (!self.view.status.is_empty()).then(|| (self.view.status.clone(), ui::SECONDARY))
        };
        if let Some((line, color)) = footer {
            picker = picker.push(one_line(text(line).color(color), 11));
        }
        picker.into()
    }
    /// Phone | Tablet | Desktop segmented control for the next launch.
    pub(super) fn profile_switch(&self) -> Element<'_, Message> {
        let current = self.view.settings.profile;
        let segments = ProfileKind::ALL.into_iter().map(|kind| {
            button(
                text(kind.label())
                    .size(12)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([4, 8])
            .style(ui::segment(kind == current))
            .on_press(Message::Profile(kind))
            .into()
        });
        container(iced::widget::Row::with_children(segments).spacing(2))
            .padding(2)
            .style(ui::card)
            .into()
    }
    pub(super) fn app_list(&self) -> Element<'_, Message> {
        let Some(catalog) = &self.view.catalog else {
            return self.no_list_view();
        };
        // Streams and recents belong to the physical phone, whichever
        // connection (USB or Wi-Fi) the catalog was fetched over.
        let (phone_key, can_open) = self.open_context().unwrap_or_default();
        let phone_key = phone_key.as_str();
        let listed = self.visible_apps(phone_key);
        let split = split_apps(
            &self.view.history,
            phone_key,
            catalog.tag.user,
            &catalog.apps,
        );

        let settings = &self.view.settings;
        let layout = settings.display(settings.profile);
        let mut list = column![].spacing(1);
        let mut shown = 0usize;
        for (title, entries) in [("RECENT", split.recents), ("ALL APPS", split.rest)] {
            let entries: Vec<_> = entries
                .into_iter()
                .filter(|app| listed.iter().any(|l| l.package == app.package))
                .collect();
            if entries.is_empty() {
                continue;
            }
            list = list.push(
                container(text(title).size(11).font(ui::SEMIBOLD).color(ui::SECONDARY)).padding(
                    Padding {
                        top: if shown == 0 { 2.0 } else { 8.0 },
                        bottom: 4.0,
                        left: 8.0,
                        right: 0.0,
                    },
                ),
            );
            for app in entries {
                shown += 1;
                let supported = supports_profile(app, layout);
                let picked = self.selected_app.as_deref() == Some(app.package.as_str());
                list = list.push(self.app_row(app, can_open, supported, picked));
            }
        }
        if shown == 0 {
            let message = self.empty_list_message(phone_key);
            return container(text(message).size(13).color(ui::SECONDARY))
                .padding([0, 16])
                .center(Length::Fill)
                .into();
        }
        scrollable(container(list).padding(Padding {
            right: SCROLL_GAP,
            ..Padding::ZERO
        }))
        .id(iced::widget::scrollable::Id::new(APP_LIST))
        .style(ui::scroller)
        .height(Length::Fill)
        .into()
    }
    /// The main area while there is no app list: what to do about it.
    fn no_list_view(&self) -> Element<'_, Message> {
        let guidance = self.guidance();
        // Each line is centred by the layout: iced's centred text alignment
        // leaves stale pixels behind with the software renderer.
        let centered = |line: &str, size: u16, color: iced::Color| {
            container(
                text(line.to_owned())
                    .size(size)
                    .color(color)
                    .wrapping(Wrapping::WordOrGlyph),
            )
            .center_x(Length::Fill)
        };
        let mut lines = column![centered(&guidance.title, 14, ui::TEXT)]
            .spacing(2)
            .align_x(Alignment::Center);
        for line in guidance.detail.iter().flat_map(|detail| detail.lines()) {
            lines = lines.push(centered(line, 12, ui::SECONDARY));
        }
        let mut content = column![lines].spacing(10).align_x(Alignment::Center);
        if guidance.add_wifi {
            content = content.push(
                button(text("Add phone over Wi-Fi").size(13))
                    .padding([6, 14])
                    .style(ui::accent_button)
                    .on_press(Message::ShowPairing),
            );
        }
        container(content)
            .padding([0, 24])
            .center(Length::Fill)
            .into()
    }
    pub(super) fn app_row<'a>(
        &'a self,
        app: &'a phone_tray::model::AppEntry,
        can_open: bool,
        supported: bool,
        picked: bool,
    ) -> Element<'a, Message> {
        let openable = can_open && supported;
        // A row that can't be opened is dimmed: its icon as well as its name.
        let icon = self.app_icon(Some(&app.package), &app.label, 28, !openable);
        let mut content = row![icon, one_line(text(&app.label), 14)]
            .spacing(10)
            .align_y(Alignment::Center);
        if !supported {
            content = content.push(text(orientation_hint(app)).size(11).color(ui::TERTIARY));
        }
        let style: fn(&iced::Theme, button::Status) -> button::Style = if picked && openable {
            ui::row_button_selected
        } else {
            ui::row_button
        };
        button(content)
            .width(Length::Fill)
            .padding([4, 8])
            .style(style)
            .on_press_maybe(openable.then(|| Message::Open(app.package.clone())))
            .into()
    }
    /// The app's icon, or its letter. `package` is `None` for an app of
    /// another phone than the listed one.
    fn app_icon<'a>(
        &self,
        package: Option<&str>,
        label: &str,
        size: u16,
        dim: bool,
    ) -> Element<'a, Message> {
        match package.and_then(|p| self.icons.get(p)) {
            Some(handle) => image(handle.clone())
                .width(size)
                .height(size)
                .opacity(if dim { 0.4_f32 } else { 1.0 })
                .into(),
            None => letter_tile(label, size, dim),
        }
    }
    /// "Now Streaming" card: the one place for running apps and their Stop,
    /// also after a disconnect or a refresh.
    pub(super) fn now_streaming(&self) -> Option<Element<'_, Message>> {
        if self.view.active.is_empty() {
            return None;
        }
        let phones = device_options(&self.view.devices);
        let phone_key_of = |serial: &str| {
            self.view
                .devices
                .iter()
                .find(|d| d.connections.iter().any(|c| c == serial))
                .map_or_else(|| serial.to_owned(), |d| d.phone_key().to_owned())
        };
        let catalog_key = self
            .view
            .catalog
            .as_ref()
            .map(|c| phone_key_of(&c.tag.serial));
        let mut rows = column![].spacing(4);
        for (key, packages) in &self.view.active {
            // Friendly name of the phone, whichever of its connections is listed.
            let phone = self
                .view
                .devices
                .iter()
                .position(|d| d.phone_key() == key)
                .and_then(|i| phones.get(i))
                .map(|d| phone_name(&d.label))
                .or_else(|| self.phone_labels.get(key).cloned())
                .unwrap_or_else(|| key.clone());
            // One line per phone, with its own screen where that is known.
            let (state, action) = screen_line(
                self.view.asleep.contains(key),
                self.view.screen_off.contains(key),
                self.view.screen_on.contains(key),
                self.view.screen_controllable.contains(key),
            );
            let title = match state {
                Some(state) => format!("{phone} \u{00b7} {state}"),
                None => phone,
            };
            rows = rows.push(
                row![one_line(text(title).color(ui::SECONDARY), 11)]
                    .push_maybe(action.map(|(label, off)| {
                        button(text(label).size(12))
                            .padding([1, 8])
                            .style(ui::card_button)
                            .on_press(Message::PhoneScreen(key.clone(), off))
                    }))
                    .align_y(Alignment::Center),
            );
            let listed = catalog_key.as_deref() == Some(key.as_str());
            for package in packages {
                let label = self
                    .view
                    .catalog
                    .as_ref()
                    .filter(|_| listed)
                    .and_then(|c| c.apps.iter().find(|a| &a.package == package))
                    .map_or(package.as_str(), |a| a.label.as_str());
                rows = rows.push(
                    row![
                        self.app_icon(listed.then_some(package.as_str()), label, 20, false),
                        one_line(text(label), 13),
                        button(text("Stop").size(12))
                            .padding([2, 10])
                            .style(ui::stop_pill)
                            .on_press(Message::Stop(key.clone(), package.clone())),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                );
            }
        }
        // Many apps scroll inside the card; the list above keeps its room.
        let rows = container(
            scrollable(container(rows).padding(Padding {
                right: SCROLL_GAP,
                ..Padding::ZERO
            }))
            .style(ui::scroller),
        )
        .max_height(CARD_ROWS_HEIGHT);
        Some(
            container(
                column![
                    text("NOW STREAMING")
                        .size(11)
                        .font(ui::SEMIBOLD)
                        .color(ui::SECONDARY),
                    rows,
                ]
                .spacing(4),
            )
            .padding(Padding {
                top: 8.0,
                bottom: 8.0,
                left: 12.0,
                right: 6.0,
            })
            .width(Length::Fill)
            .style(ui::card)
            .into(),
        )
    }
}
