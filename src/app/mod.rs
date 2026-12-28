//! One tray-owned popup window; background coordinator owns all device work.
//!
//! The window behaves like a tray popup: no title bar, always on top, hidden on
//! Escape or when it loses focus. Wayland lets KWin decide
//! where it appears; `scripts/kwin-rule.sh` installs a KWin rule for the
//! `io.gitlab.amin_aghabeiki.PhoneTray` app id that places it under the mouse (at the tray icon) and
//! keeps it above other windows.
use crate::tray::{self, TrayEvent, TrayHandle, TrayReceiver};
use crate::ui;
mod glyph;
mod pairing;
mod picker;
mod popup;
mod settings;
mod updates;
mod widgets;
use widgets::{close_button, dismissible_notice, notice, phone_name};

use iced::{
    widget::{column, container, image, mouse_area, qr_code, text, text_input},
    window, Alignment, Element, Length, Task,
};

/// Wayland app id / X11 class. KWin window rules match on this.
pub const APP_ID: &str = "io.gitlab.amin_aghabeiki.PhoneTray";
use phone_tray::{
    coordinator::{Bridge, Command, Problem, View},
    lifecycle::{Lifecycle, TrayStatus},
    model::{Codec, ProfileKind, ScrcpyOptions, SettingsField},
    picker::{
        devices::device_options,
        settings_form::{draft_from_settings, parse_and_validate, DraftFieldError, SettingsDraft},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

/// Id of the Search box, so it can be focused when the picker shows.
const SEARCH: &str = "search";
/// Id of the app list's scrollable (keyboard selection scrolls it).
const APP_LIST: &str = "app-list";
/// A tray click this soon after the popup hid itself on focus loss is the same
/// click that took focus away (Wayland panel), not a request to reopen.
const FOCUS_CLOSE_DEBOUNCE: Duration = Duration::from_millis(400);
use tokio::sync::{mpsc, watch};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Picker,
    Settings,
    Pairing,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct PhoneChoice {
    serial: String,
    label: String,
}
impl std::fmt::Display for PhoneChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}
pub struct App {
    lifecycle: Lifecycle,
    tray_failure: Option<String>,
    tray_receiver: TrayReceiver,
    tray: TrayHandle,
    /// The newer version the tray menu offers.
    tray_update: Option<String>,
    /// "Update" was pressed while apps run: ask before closing them.
    confirm_update: bool,
    /// The tray item asked for the banner, also a dismissed one.
    show_dismissed_update: bool,
    window: Option<window::Id>,
    tab: Tab,
    search: String,
    settings: SettingsDraft,
    view: Arc<View>,
    commands: mpsc::Sender<Command>,
    views: watch::Receiver<Arc<View>>,
    icons: BTreeMap<String, image::Handle>,
    local_error: Option<String>,
    /// Set once the current window has had focus. A popup is only hidden on
    /// focus loss after it was focused, so a window that the compositor never
    /// focused (focus-stealing prevention) is not hidden immediately.
    had_focus: bool,
    /// QR text and its encoded matrix for the current pairing attempt.
    qr: Option<(String, qr_code::Data)>,
    pair_address: String,
    pair_code: String,
    /// The "Advanced" section of Settings is expanded.
    advanced_open: bool,
    /// The window currently has keyboard focus.
    focused: bool,
    /// What the coordinator was last told about the window being shown.
    told_window_open: Option<bool>,
    /// A close was requested and `WindowClosed` has not arrived yet.
    closing: bool,
    /// When the popup last hid itself because it lost focus.
    focus_close_at: Option<Instant>,
    /// Fields the last Save attempt found invalid (cleared as they are edited).
    field_errors: Vec<DraftFieldError>,
    /// Save was pressed since Settings was opened/edited: show the
    /// coordinator's save error too.
    save_attempted: bool,
    /// Startup warnings the user dismissed.
    dismissed: BTreeSet<String>,
    /// The coordinator's problems (by id) the user dismissed.
    dismissed_problems: BTreeSet<u64>,
    /// Package highlighted by Up/Down (Enter opens it).
    selected_app: Option<String>,
    /// Friendly phone names by serial, so a disconnected phone keeps its name.
    phone_labels: BTreeMap<String, String>,
}
#[derive(Debug, Clone)]
pub enum Message {
    /// Open "Connect over Wi-Fi" and show a fresh QR code.
    ShowPairing,
    /// Generate a new QR code after a failure or timeout.
    NewPairingCode,
    PairAddress(String),
    PairCode(String),
    PairWithCode,
    /// Leave the pairing view (cancels a pairing in progress).
    ClosePairing,
    Tray(TrayEvent),
    WindowOpened(window::Id),
    WindowClosed(window::Id),
    WindowFocus(window::Id, bool),
    /// Escape or the close button: hide the popup (the tray keeps running).
    Hide(window::Id),
    Runtime(Arc<View>),
    SearchChanged(String),
    /// Empty the search box and focus it.
    ClearSearch,
    /// Up (-1) / Down (+1): move the highlighted app.
    NavApp(i32),
    /// Enter: open the highlighted app, else the first openable one.
    LaunchSelected,
    /// Start dragging the borderless window by its header.
    Drag,
    DismissWarning(String),
    DismissLocalError,
    DismissProblem(u64),
    ShowSettings,
    CancelSettings,
    SaveSettings,
    Setting(SettingsField, String),
    Audio(bool),
    Codec(Codec),
    /// The scrcpy options after one change (not saved until Save).
    Scrcpy(ScrcpyOptions),
    /// Expand or collapse the "Advanced" section.
    ToggleAdvanced,
    /// Select the display layout used by the next app you open.
    Profile(ProfileKind),
    Select(String),
    Refresh,
    /// Disconnect the selected phone's Wi-Fi connections.
    RemoveWifi,
    Open(String),
    Stop(String, String),
    /// "Update": install the newer release, asking first if apps run.
    Update,
    /// "Close apps & update".
    ConfirmUpdate,
    CancelUpdate,
    DismissUpdate,
    OpenRelease,
    CheckForUpdates,
    /// The "Check for updates" switch (not saved until Save).
    CheckUpdates(bool),
    /// Switch a streaming phone's own screen off (`true`) or on.
    PhoneScreen(String, bool),
    Quit,
    /// The Quit command reached the coordinator's queue (nothing to do).
    QuitSent,
}
impl App {
    pub fn new(bridge: Bridge) -> (Self, Task<Message>) {
        let (receiver, handle) = tray::start();
        let (mut app, task) = Self::with_tray(bridge, receiver);
        app.tray = handle;
        app.offer_update_in_tray();
        (app, task)
    }

    /// Build the app around an existing tray event receiver, so tests never
    /// start the D-Bus tray thread.
    fn with_tray(bridge: Bridge, tray_receiver: TrayReceiver) -> (Self, Task<Message>) {
        let view = bridge.views.borrow().clone();
        (
            Self {
                lifecycle: Lifecycle::new(),
                tray_failure: None,
                tray_receiver,
                tray: TrayHandle::default(),
                tray_update: None,
                confirm_update: false,
                show_dismissed_update: false,
                window: None,
                tab: Tab::Picker,
                search: String::new(),
                settings: draft_from_settings(&view.settings),
                view,
                commands: bridge.commands,
                views: bridge.views,
                icons: BTreeMap::new(),
                local_error: None,
                had_focus: false,
                qr: None,
                pair_address: String::new(),
                pair_code: String::new(),
                advanced_open: false,
                focused: false,
                closing: false,
                told_window_open: None,
                focus_close_at: None,
                field_errors: Vec::new(),
                save_attempted: false,
                dismissed: BTreeSet::new(),
                dismissed_problems: BTreeSet::new(),
                selected_app: None,
                phone_labels: BTreeMap::new(),
            },
            Task::none(),
        )
    }
    fn send(&mut self, command: Command) {
        if let Err(e) = self.commands.try_send(command) {
            eprintln!("phone-tray: command not delivered: {e}");
            self.local_error = Some("Phone Tray is busy. Try that again.".to_owned());
        }
    }
    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.apply(message);
        self.tell_window_state();
        task
    }
    /// The coordinator polls for what can be seen. Told on every change, and
    /// again after a full queue; until first told it assumes "open".
    fn tell_window_state(&mut self) {
        let open = self.lifecycle.window_is_open();
        // Before the tray answered, a closed window is not yet a fact.
        let known = open || self.lifecycle.tray != TrayStatus::Unregistered;
        if known
            && self.told_window_open != Some(open)
            && self.commands.try_send(Command::SetWindowOpen(open)).is_ok()
        {
            self.told_window_open = Some(open);
        }
    }
    fn apply(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tray(TrayEvent::Registered) => self.lifecycle.on_tray_registered(),
            Message::Tray(TrayEvent::Failed(error)) => {
                self.tray_failure = Some(error);
                let was_open = self.lifecycle.window_is_open();
                self.lifecycle.on_tray_failed();
                if !was_open && self.lifecycle.window_is_open() {
                    return self.open_window();
                }
            }
            Message::Tray(TrayEvent::Message(message)) => return self.on_tray_message(message),
            Message::WindowOpened(id) => {
                self.window = Some(id);
                self.had_focus = false;
                self.focused = false;
                self.closing = false;
                let mut tasks = vec![window::gain_focus(id)];
                if self.tab == Tab::Picker {
                    tasks.push(text_input::focus(SEARCH));
                }
                return Task::batch(tasks);
            }
            Message::WindowFocus(id, focused) if self.window == Some(id) => {
                self.focused = focused;
                if focused {
                    self.had_focus = true;
                } else if self.had_focus
                    && self.tab == Tab::Picker
                    && !self.closing
                    && self.hides_like_a_popup()
                {
                    // Only the picker behaves like a popup: Settings and
                    // Pairing stay up so nothing being edited is lost.
                    self.closing = true;
                    self.focus_close_at = Some(Instant::now());
                    return window::close(id);
                }
            }
            Message::WindowFocus(..) => {}
            Message::Hide(id) => {
                if self.window == Some(id) && self.hides_like_a_popup() {
                    self.closing = true;
                    return window::close(id);
                }
            }
            Message::Drag => {
                if let Some(id) = self.window {
                    return window::drag(id);
                }
            }
            Message::WindowClosed(id) => {
                if self.window == Some(id) {
                    self.window = None;
                    self.closing = false;
                    self.focused = false;
                    self.lifecycle.on_window_closed();
                    if self.lifecycle.window_is_open() {
                        return self.open_window();
                    }
                }
            }
            Message::Runtime(view) => {
                let payload = view.pairing.as_ref().and_then(|p| p.qr_payload.clone());
                if self.qr.as_ref().map(|(text, _)| text) != payload.as_ref() {
                    self.qr = payload.and_then(|text| {
                        qr_code::Data::new(text.as_bytes())
                            .ok()
                            .map(|data| (text, data))
                    });
                }
                // Leave the event loop once the coordinator has finished its
                // shutdown, confirmed or not. An unconfirmed result is reported
                // and turned into a non-zero exit by main; keeping the window on
                // "Stopping…" forever would only leave a dead UI behind.
                if view.stopped
                    || ((self.lifecycle.quit_requested() || view.pending_update.is_some())
                        && view.shutdown_error.is_some())
                {
                    // Kept, so that Quit knows there is nobody left to ask.
                    self.view = view;
                    return iced::exit();
                }
                // Icons were decoded and masked off the UI thread; only wrap the
                // ready pixels, and only when the catalog itself was replaced.
                if !same_catalog(&self.view.catalog, &view.catalog) {
                    self.selected_app = None;
                    self.icons.clear();
                    if let Some(catalog) = &view.catalog {
                        for (package, icon) in &catalog.icons {
                            self.icons.insert(
                                package.clone(),
                                image::Handle::from_rgba(
                                    icon.width,
                                    icon.height,
                                    icon.rgba.clone(),
                                ),
                            );
                        }
                    }
                }
                let mut task = Task::none();
                if view.saved_revision != self.view.saved_revision {
                    self.settings = draft_from_settings(&view.settings);
                    self.tab = Tab::Picker;
                    self.field_errors.clear();
                    self.save_attempted = false;
                    task = text_input::focus(SEARCH);
                }
                if self.tab != Tab::Settings {
                    self.settings = draft_from_settings(&view.settings);
                }
                for (device, option) in view.devices.iter().zip(device_options(&view.devices)) {
                    // A transient offline/unauthorized poll has no model name;
                    // never let it overwrite a friendly name we already know.
                    let name = phone_name(&option.label);
                    if device.model.is_some() {
                        self.phone_labels.insert(device.serial.clone(), name);
                    } else {
                        self.phone_labels
                            .entry(device.serial.clone())
                            .or_insert(name);
                    }
                }
                self.view = view;
                // A question about apps that are gone is not asked later.
                self.confirm_update = self.confirming_update();
                self.offer_update_in_tray();
                return task;
            }
            Message::SearchChanged(value) => {
                self.search = value;
                self.selected_app = None;
            }
            Message::ClearSearch => {
                self.search.clear();
                self.selected_app = None;
                return text_input::focus(SEARCH);
            }
            Message::NavApp(delta) => return self.navigate(delta),
            Message::LaunchSelected => {
                if self.tab == Tab::Picker && !self.lifecycle.quit_requested() {
                    let launchable = self.launchable_packages();
                    let target = self
                        .selected_app
                        .clone()
                        .filter(|package| launchable.contains(package))
                        .or_else(|| launchable.first().cloned());
                    if let Some(package) = target {
                        return self.update(Message::Open(package));
                    }
                }
            }
            Message::DismissWarning(text) => {
                self.dismissed.insert(text);
            }
            Message::DismissLocalError => self.local_error = None,
            Message::DismissProblem(id) => {
                self.dismissed_problems.insert(id);
            }
            Message::ShowPairing => {
                self.pair_address.clear();
                self.pair_code.clear();
                self.tab = Tab::Pairing;
                self.send(Command::StartQrPairing);
            }
            Message::NewPairingCode => self.send(Command::StartQrPairing),
            Message::PairAddress(value) => self.pair_address = value,
            Message::PairCode(value) => self.pair_code = value,
            Message::PairWithCode => self.send(Command::PairWithCode {
                address: self.pair_address.clone(),
                code: self.pair_code.clone(),
            }),
            Message::ClosePairing => {
                self.send(Command::CancelPairing);
                self.tab = Tab::Picker;
                return text_input::focus(SEARCH);
            }
            Message::ShowSettings => {
                self.settings = draft_from_settings(&self.view.settings);
                self.field_errors.clear();
                self.save_attempted = false;
                self.tab = Tab::Settings;
            }
            Message::CancelSettings => {
                self.settings = draft_from_settings(&self.view.settings);
                self.field_errors.clear();
                self.save_attempted = false;
                self.tab = Tab::Picker;
                return text_input::focus(SEARCH);
            }
            Message::SaveSettings => {
                self.save_attempted = true;
                match parse_and_validate(&self.settings) {
                    // Show what is wrong right here; nothing is sent.
                    Err(errors) => self.field_errors = errors,
                    Ok(_) => {
                        self.field_errors.clear();
                        self.send(Command::Save(Box::new(self.settings.clone())));
                    }
                }
            }
            Message::Setting(field, value) => {
                self.field_errors.retain(|e| e.field() != field);
                self.save_attempted = false;
                self.edit_setting(field, value);
            }
            Message::Audio(value) => self.settings.audio = value,
            Message::Profile(profile) => self.send(Command::SetProfile(profile)),
            Message::Codec(codec) => self.settings.codec = codec,
            Message::Scrcpy(options) => self.settings.scrcpy = options,
            Message::ToggleAdvanced => self.advanced_open = !self.advanced_open,
            Message::Select(serial) => self.send(Command::Select(serial)),
            Message::Refresh => self.send(Command::Refresh),
            Message::RemoveWifi => self.send(Command::RemoveWifi),
            // Carry the identity of the catalog the user clicked in. An untagged
            // Open would be resolved against whatever catalog is current when
            // the coordinator reads it, which after a fast device or Android
            // user switch could launch under a different user.
            Message::Open(package) => {
                if let Some(tag) = self.view.catalog.as_ref().map(|c| c.tag.clone()) {
                    self.send(Command::OpenTagged { tag, package });
                }
            }
            Message::Update => self.ask_to_update(),
            Message::ConfirmUpdate => {
                self.confirm_update = false;
                self.send(Command::InstallUpdate);
            }
            Message::CancelUpdate => self.confirm_update = false,
            Message::DismissUpdate => {
                self.show_dismissed_update = false;
                self.confirm_update = false;
                self.send(Command::DismissUpdate);
            }
            Message::OpenRelease => self.send(Command::OpenReleasePage),
            Message::CheckForUpdates => self.send(Command::CheckForUpdates),
            Message::CheckUpdates(value) => self.settings.check_for_updates = value,
            Message::PhoneScreen(phone_key, off) => {
                self.send(Command::SetPhoneScreen { phone_key, off })
            }
            Message::Stop(phone_key, package) => self.send(Command::Stop { phone_key, package }),
            Message::Quit => {
                if self.lifecycle.request_quit() {
                    // Fast path: queue Quit right away when there is room.
                    let command = match self.commands.try_send(Command::Quit) {
                        Ok(()) => return Task::done(Message::QuitSent),
                        Err(mpsc::error::TrySendError::Full(command)) => command,
                        // Nobody left to stop: leave at once.
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            let ended = self.view.stopped || self.view.shutdown_error.is_some();
                            return if ended { iced::exit() } else { Task::none() };
                        }
                    };
                    let sender = self.commands.clone();
                    // Await queue capacity; Quit must never be lost to a full intent queue.
                    return Task::perform(
                        async move {
                            let _ = sender.send(command).await;
                        },
                        |_| Message::QuitSent,
                    );
                }
            }
            Message::QuitSent => {}
        }
        Task::none()
    }

    pub fn view(&self, _id: window::Id) -> Element<'_, Message> {
        if self.lifecycle.quit_requested() {
            return container(
                column![
                    text("Stopping streams\u{2026}").font(ui::SEMIBOLD).size(15),
                    text("Closing app windows and cleaning up on the phone.")
                        .size(12)
                        .color(ui::SECONDARY),
                ]
                .spacing(6)
                .align_x(Alignment::Center),
            )
            .center(Length::Fill)
            .into();
        }
        let body = match self.tab {
            Tab::Picker => self.picker_view(),
            Tab::Settings => self.settings_view(),
            Tab::Pairing => self.pairing_view(),
        };
        let mut content = column![body].spacing(10);
        for warning in &self.view.warnings {
            if !self.dismissed.contains(warning) {
                content = content.push(dismissible_notice(
                    warning,
                    ui::ORANGE,
                    Message::DismissWarning(warning.clone()),
                ));
            }
        }
        // Settings and Pairing show their own errors where they arise.
        if let Some(problem) = self.problem().filter(|_| self.tab == Tab::Picker) {
            content = content.push(dismissible_notice(
                &problem.text,
                ui::RED,
                Message::DismissProblem(problem.id),
            ));
        }
        if let Some(error) = &self.local_error {
            content = content.push(dismissible_notice(
                error,
                ui::RED,
                Message::DismissLocalError,
            ));
        }
        if self.lifecycle.fallback_active() {
            content = content.push(notice(
                self.tray_failure
                    .as_deref()
                    .unwrap_or("No tray icon is available. Use this window."),
                ui::ORANGE,
            ));
        }
        container(content)
            .padding(14)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// The problem to show: the most important one not dismissed.
    fn problem(&self) -> Option<&Problem> {
        self.view
            .problems
            .values()
            .find(|problem| !self.dismissed_problems.contains(&problem.id))
    }

    /// Header row: draggable (buttons keep their clicks) with a hide button
    /// when the tray can bring the window back.
    fn header<'a>(&self, controls: iced::widget::Row<'a, Message>) -> Element<'a, Message> {
        let controls = controls
            .push_maybe(
                self.hides_like_a_popup()
                    .then(|| self.window.map(|id| close_button(Message::Hide(id))))
                    .flatten(),
            )
            .spacing(2)
            .align_y(Alignment::Center);
        mouse_area(controls).on_press(Message::Drag).into()
    }
}

/// Whether both views hold the very same catalog (pointer identity: a
/// replaced catalog is always a new allocation, an unchanged one never is).
fn same_catalog(
    old: &Option<Arc<phone_tray::model::CatalogResult>>,
    new: &Option<Arc<phone_tray::model::CatalogResult>>,
) -> bool {
    match (old, new) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
