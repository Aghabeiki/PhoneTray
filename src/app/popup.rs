use super::{App, Message, Tab};
use super::{APP_ID, FOCUS_CLOSE_DEBOUNCE};
use iced::{event, keyboard, window, Event, Subscription, Task};
use phone_tray::{
    coordinator::Command, lifecycle::TrayMessage, picker::settings_form::draft_from_settings,
};

impl App {
    pub(super) fn on_tray_message(&mut self, message: TrayMessage) -> Task<Message> {
        if message == TrayMessage::Quit {
            return self.update(Message::Quit);
        }
        let was_open = self.lifecycle.window_is_open();
        if message == TrayMessage::Open {
            if was_open {
                if self.closing {
                    // Already on its way out; reopening now would flash it.
                    return Task::none();
                }
                // Primary activation toggles an open, focused popup closed.
                if self.focused && self.hides_like_a_popup() {
                    if let Some(id) = self.window {
                        self.closing = true;
                        return window::close(id);
                    }
                }
            } else if self
                .focus_close_at
                .is_some_and(|at| at.elapsed() < FOCUS_CLOSE_DEBOUNCE)
            {
                // The click that took focus away from the popup also reached
                // the tray: it hid itself already, do not bring it back.
                self.focus_close_at = None;
                return Task::none();
            }
            // Reopening keeps Settings (with its unsaved draft) and Pairing.
        }
        if message == TrayMessage::Settings && self.tab != Tab::Settings {
            if self.tab == Tab::Pairing {
                self.send(Command::CancelPairing);
            }
            self.settings = draft_from_settings(&self.view.settings);
            self.field_errors.clear();
            self.save_attempted = false;
            self.tab = Tab::Settings;
        }
        if message == TrayMessage::ShowUpdate {
            self.show_dismissed_update = true;
            // Settings shows the release itself, and keeps its draft.
            if self.tab == Tab::Pairing {
                self.send(Command::CancelPairing);
                self.tab = Tab::Picker;
            }
        }
        self.lifecycle.on_tray_message(message);
        if !was_open && self.lifecycle.window_is_open() {
            return self.open_window();
        }
        self.window.map_or_else(Task::none, window::gain_focus)
    }
    /// Hiding is only safe when the tray can bring the window back, and never
    /// while the quit screen is showing.
    pub(super) fn hides_like_a_popup(&self) -> bool {
        !self.lifecycle.quit_requested() && !self.lifecycle.fallback_active()
    }
    pub(super) fn open_window(&self) -> Task<Message> {
        let (_, open) = window::open(window_settings());
        open.map(Message::WindowOpened)
    }
    pub fn subscription(&self) -> Subscription<Message> {
        let tray = Subscription::run_with_id(
            "phone-tray-events",
            iced::futures::stream::unfold(self.tray_receiver.clone(), |receiver| async move {
                let event = receiver.lock().await.recv().await?;
                Some((Message::Tray(event), receiver))
            }),
        );
        let runtime = Subscription::run_with_id(
            "phone-tray-runtime",
            iced::futures::stream::unfold(
                (self.views.clone(), true),
                |(mut rx, first)| async move {
                    if !first {
                        rx.changed().await.ok()?;
                    }
                    let view = rx.borrow_and_update().clone();
                    Some((Message::Runtime(view), (rx, false)))
                },
            ),
        );
        Subscription::batch(vec![
            tray,
            runtime,
            window::close_events().map(Message::WindowClosed),
            window::close_requests().map(Message::Hide),
            event::listen_with(popup_event),
        ])
    }
}

pub(super) fn window_settings() -> window::Settings {
    window::Settings {
        size: iced::Size::new(400.0, 620.0),
        resizable: false,
        decorations: false,
        // Honoured on X11; on Wayland the KWin rule provides keep-above.
        level: window::Level::AlwaysOnTop,
        platform_specific: window::settings::PlatformSpecific {
            application_id: APP_ID.to_owned(),
            ..Default::default()
        },
        // Alt+F4 and the like ask first, and are answered like Escape.
        exit_on_close_request: false,
        ..window::Settings::default()
    }
}

/// Window focus changes and Escape, for popup behaviour. A plain fn: iced's
/// `listen_with` takes no captures.
pub(super) fn popup_event(event: Event, status: event::Status, id: window::Id) -> Option<Message> {
    match event {
        Event::Window(window::Event::Focused) => Some(Message::WindowFocus(id, true)),
        Event::Window(window::Event::Unfocused) => Some(Message::WindowFocus(id, false)),
        // Escape hides even when the focused search box consumed it.
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            ..
        }) => Some(Message::Hide(id)),
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(named),
            ..
        // The search box passes Up/Down through and submits Enter itself, so
        // only keys no widget handled (e.g. list focused) arrive here.
        }) if status == event::Status::Ignored => match named {
            keyboard::key::Named::ArrowDown => Some(Message::NavApp(1)),
            keyboard::key::Named::ArrowUp => Some(Message::NavApp(-1)),
            keyboard::key::Named::Enter => Some(Message::LaunchSelected),
            _ => None,
        },
        _ => None,
    }
}
