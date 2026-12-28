//! Pure tray/window lifecycle state machine.
//! No iced, tokio, or I/O in this module.

/// Registration state of the KDE/freedesktop tray item (ksni).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStatus {
    /// ksni item not yet registered (startup).
    Unregistered,
    /// ksni item registered on the session bus.
    Registered,
    /// No tray host (now): exactly one fallback window must be open.
    Failed,
}

/// State of the single picker window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    /// No window exists (daemon may still be alive).
    Closed,
    /// Normal window opened from tray "Open"/"Settings".
    Open,
    /// The window while there is no tray: shows why and cannot be hidden.
    FallbackOpen,
}

/// Typed tray menu messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMessage {
    Open,
    Settings,
    /// Show the window with the newer release, even if it was dismissed.
    ShowUpdate,
    Quit,
}

/// Pure lifecycle state machine. No iced, no tokio, no I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifecycle {
    pub tray: TrayStatus,
    pub window: WindowState,
    pub quitting: bool,
}

/// ksni tray icon: a theme icon name (the bundled PNG is only used by the desktop entry).
pub const TRAY_ICON_NAME: &str = "phone";
/// Tray item title.
pub const TRAY_TITLE: &str = "Phone Tray";

/// Tray/window lifecycle transitions.
///
/// - `new()`: tray = Unregistered, window = Closed, quitting = false.
/// - `on_tray_failed()`: if not quitting, set window = FallbackOpen (an open
///   window becomes the fallback). Never opens a second window.
/// - `on_tray_registered()`: a fallback window becomes a normal one.
/// - `on_tray_message(Open | Settings)`: if not quitting and window is
///   Closed, open it. If a window is already open, state is
///   unchanged (the UI layer focuses the existing window: no duplicates).
/// - `on_tray_message(Quit)` / `request_quit()`: quitting = true. This only
///   records that shutdown was requested; the process exits after the
///   coordinator reports cleanup finished, not here.
/// - `on_window_closed()`: window = Closed. Only the window is destroyed;
///   tray state and daemon liveness are untouched. Without a tray (and not
///   quitting) nothing else could bring the app back, so it stays
///   FallbackOpen: the UI opens a new window.
impl Lifecycle {
    /// Initial state: tray unregistered, no window, not quitting.
    pub fn new() -> Self {
        Self {
            tray: TrayStatus::Unregistered,
            window: WindowState::Closed,
            quitting: false,
        }
    }

    /// ksni registration succeeded.
    pub fn on_tray_registered(&mut self) {
        self.tray = TrayStatus::Registered;
        if self.window == WindowState::FallbackOpen {
            self.window = WindowState::Open;
        }
    }

    /// No tray host: the one window is the fallback.
    pub fn on_tray_failed(&mut self) {
        self.tray = TrayStatus::Failed;
        if !self.quitting {
            self.window = WindowState::FallbackOpen;
        }
    }

    /// Handle a typed tray message (see above).
    pub fn on_tray_message(&mut self, msg: TrayMessage) {
        match msg {
            TrayMessage::Open | TrayMessage::Settings | TrayMessage::ShowUpdate => {
                if !self.quitting && self.window == WindowState::Closed {
                    self.window = if self.tray == TrayStatus::Failed {
                        WindowState::FallbackOpen
                    } else {
                        WindowState::Open
                    };
                }
            }
            TrayMessage::Quit => {
                self.request_quit();
            }
        }
    }

    /// Record a Quit request. Returns true only for the first request, so the
    /// caller starts shutdown exactly once.
    pub fn request_quit(&mut self) -> bool {
        !std::mem::replace(&mut self.quitting, true)
    }

    /// True once Quit was requested (shutdown may still be in progress).
    pub fn quit_requested(&self) -> bool {
        self.quitting
    }

    /// The window is gone; see above for what the state is then.
    pub fn on_window_closed(&mut self) {
        self.window = if self.tray == TrayStatus::Failed && !self.quitting {
            WindowState::FallbackOpen
        } else {
            WindowState::Closed
        };
    }

    /// True if any window (Open or FallbackOpen) is currently open.
    pub fn window_is_open(&self) -> bool {
        matches!(self.window, WindowState::Open | WindowState::FallbackOpen)
    }

    /// True while the fallback (tray-failed) window is the open one.
    pub fn fallback_active(&self) -> bool {
        self.window == WindowState::FallbackOpen
    }
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::new()
    }
}
