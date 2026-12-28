//! Shared core types and constants.
//!
//! Types and constants ONLY. Behaviour lives in `settings.rs`, `phone.rs`,
//! `phone/catalog.rs`, `storage.rs` (+ `storage/*`), `stream.rs` (+ `stream/*`).

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

// ───────────────────────────── Settings ─────────────────────────────

pub const WIDTH_MIN: u32 = 240;
pub const WIDTH_MAX: u32 = 3840;
pub const HEIGHT_MIN: u32 = 240;
pub const HEIGHT_MAX: u32 = 3840;
pub const DPI_MIN: u32 = 72;
pub const DPI_MAX: u32 = 640;
pub const FPS_MIN: u32 = 1;
pub const FPS_MAX: u32 = 120;
pub const BITRATE_MBPS_MIN: u32 = 1;
pub const BITRATE_MBPS_MAX: u32 = 50;
/// How many apps may stream from one phone at the same time. Each app is its
/// own scrcpy window and virtual display, and each costs one hardware video
/// encoder on the phone, so the range is kept small.
pub const APPS_PER_PHONE_MIN: u32 = 1;
pub const APPS_PER_PHONE_MAX: u32 = 5;
/// scrcpy `--video-buffer` used over Wi-Fi, in milliseconds.
pub const VIDEO_BUFFER_MS_MIN: u32 = 0;
pub const VIDEO_BUFFER_MS_MAX: u32 = 1000;

/// Allowlisted video codecs. Serialized lowercase: "h264" / "h265" / "av1"
/// (these are also the exact scrcpy `--video-codec=` values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    H264,
    H265,
    Av1,
}

impl Codec {
    pub const ALL: [Codec; 3] = [Codec::H264, Codec::H265, Codec::Av1];

    /// The exact scrcpy `--video-codec=` value, also used in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::H265 => "h265",
            Codec::Av1 => "av1",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::H265 => "H.265",
            Codec::Av1 => "AV1",
        }
    }
}

/// How the picture fits the scrcpy window (`--render-fit`). `Auto` passes
/// nothing, so scrcpy picks (letterbox, or unscaled for resizable windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderFit {
    #[default]
    Auto,
    Letterbox,
    Stretched,
    Unscaled,
}

/// How keyboard or mouse input reaches the phone (`--keyboard` / `--mouse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputMode {
    /// scrcpy's default: Android's input API (`sdk`).
    #[default]
    Standard,
    /// A simulated physical device (`uhid`). A uhid mouse is captured by the
    /// window (relative mode); a uhid keyboard uses the phone's physical
    /// keyboard layout.
    Physical,
}

/// What right, middle, 4th and 5th clicks do (`--mouse-bind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseClicks {
    /// Back, Home, App switch, notifications; Shift+click goes to the app.
    #[default]
    Shortcuts,
    /// Every click goes to the app; Shift+click for the shortcuts.
    App,
}

/// How typed text is sent (`--prefer-text` / `--raw-key-events`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Typing {
    /// scrcpy's default mix of key and text events.
    #[default]
    Auto,
    /// Letters as text: best for accents and other languages, bad for games.
    Text,
    /// Every key as a key press: best for games and shortcuts.
    Keys,
}

/// Options passed to scrcpy, edited in Settings.
/// Defaults keep scrcpy's own behaviour except where noted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrcpyOptions {
    /// `--flex-display` per layout: the phone display resizes with the window.
    pub flex_phone: bool,
    pub flex_tablet: bool,
    pub flex_desktop: bool,
    /// `--keep-active`: keep the app's virtual display awake (scrcpy reports
    /// user activity for that display only; no phone setting changes). The
    /// phone's own screen still follows its timeout: the app display is in a
    /// power group of its own. Without it the app display times out with the
    /// phone and the window goes black. Phone Tray also wakes a sleeping phone
    /// (without unlocking it) before opening an app when this is on.
    pub keep_awake: bool,
    /// Darken the own screen of a phone Phone Tray woke while it streams; the
    /// app keeps running on its own display. An awake phone is left alone. On
    /// Android 15+ Phone Tray puts the woken phone to sleep once after an app
    /// opens (it locks as usual). Where that is not known to leave the app
    /// running it sends `cmd display power-off` once instead, and
    /// `power-reset` after the last app closes. Older Android: scrcpy's
    /// `--turn-screen-off` on the first app, while our wake still counts. No
    /// setting on the phone changes.
    /// Wi-Fi streams only; over USB nothing is darkened.
    pub screen_off: bool,
    /// Copy and paste between computer and phone. Off by default: we pass
    /// `--no-clipboard-autosync` unless this is on.
    pub clipboard_sync: bool,
    /// `--legacy-paste`: paste by typing, for phones where pasting fails.
    pub legacy_paste: bool,
    /// Used instead of `max_fps` / `bitrate_mbps` over Wi-Fi.
    pub wifi_max_fps: u32,
    pub wifi_bitrate_mbps: u32,
    /// `--video-buffer` over Wi-Fi (0 = none): smoother, adds this much delay.
    pub wifi_buffer_ms: u32,
    pub fullscreen: bool,
    pub always_on_top: bool,
    pub borderless: bool,
    pub render_fit: RenderFit,
    /// Keep the window's aspect ratio when resizing (scrcpy default).
    pub aspect_lock: bool,
    /// `--no-vd-system-decorations`: no status or navigation bar.
    pub hide_system_bars: bool,
    pub keyboard: InputMode,
    pub mouse: InputMode,
    /// `--gamepad=uhid`: forward the computer's game controllers.
    pub gamepad: bool,
    pub mouse_clicks: MouseClicks,
    pub typing: Typing,
    /// Repeat a held key (scrcpy default). Off = `--no-key-repeat`.
    pub key_repeat: bool,
}

impl ScrcpyOptions {
    /// Whether the display of `kind` resizes with its window.
    pub fn flex(&self, kind: ProfileKind) -> bool {
        match kind {
            ProfileKind::Phone => self.flex_phone,
            ProfileKind::Tablet => self.flex_tablet,
            ProfileKind::Desktop => self.flex_desktop,
        }
    }

    pub fn set_flex(&mut self, kind: ProfileKind, on: bool) {
        match kind {
            ProfileKind::Phone => self.flex_phone = on,
            ProfileKind::Tablet => self.flex_tablet = on,
            ProfileKind::Desktop => self.flex_desktop = on,
        }
    }
}

pub const DEFAULT_SCRCPY_OPTIONS: ScrcpyOptions = ScrcpyOptions {
    flex_phone: false,
    flex_tablet: true,
    flex_desktop: true,
    keep_awake: true,
    screen_off: true,
    clipboard_sync: false,
    legacy_paste: false,
    wifi_max_fps: 30,
    wifi_bitrate_mbps: 8,
    wifi_buffer_ms: 50,
    fullscreen: false,
    always_on_top: false,
    borderless: false,
    render_fit: RenderFit::Auto,
    aspect_lock: true,
    hide_system_bars: false,
    keyboard: InputMode::Standard,
    mouse: InputMode::Standard,
    gamepad: false,
    mouse_clicks: MouseClicks::Shortcuts,
    typing: Typing::Auto,
    key_repeat: true,
};

/// Virtual display layout an app is opened with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileKind {
    #[default]
    Phone,
    Tablet,
    Desktop,
}

impl ProfileKind {
    pub const ALL: [ProfileKind; 3] = [
        ProfileKind::Phone,
        ProfileKind::Tablet,
        ProfileKind::Desktop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProfileKind::Phone => "Phone",
            ProfileKind::Tablet => "Tablet",
            ProfileKind::Desktop => "Desktop",
        }
    }

    /// Lowercase key used in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            ProfileKind::Phone => "phone",
            ProfileKind::Tablet => "tablet",
            ProfileKind::Desktop => "desktop",
        }
    }
}

/// Size and density of one virtual display profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySize {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
}

impl DisplaySize {
    pub fn is_landscape(self) -> bool {
        self.width > self.height
    }

    /// Android's smallest width in dp (`sw`): the short side at 160 dpi.
    pub fn smallest_width_dp(self) -> u32 {
        (u64::from(self.width.min(self.height)) * 160 / u64::from(self.dpi.max(1))) as u32
    }
}

/// Raw (unvalidated) global stream settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Phone profile size.
    pub phone: DisplaySize,
    /// "Frame rate limit" (scrcpy `--max-fps`), a cap, not a refresh rate.
    pub max_fps: u32,
    pub bitrate_mbps: u32,
    pub codec: Codec,
    /// Phone audio forwarding; explicit opt-in. Never selects the microphone.
    pub audio: bool,
    /// Maximum number of different apps streaming from one phone at once.
    pub max_apps_per_phone: u32,
    /// Tablet profile.
    pub tablet: DisplaySize,
    pub desktop: DisplaySize,
    /// Profile selected in the picker; new launches use it.
    pub profile: ProfileKind,
    /// Options passed to scrcpy.
    pub scrcpy: ScrcpyOptions,
    /// Look for a newer release once a day; nothing is installed unasked.
    pub check_for_updates: bool,
}

impl Settings {
    /// Display size for `kind`.
    pub fn display(&self, kind: ProfileKind) -> DisplaySize {
        match kind {
            ProfileKind::Phone => self.phone,
            ProfileKind::Tablet => self.tablet,
            ProfileKind::Desktop => self.desktop,
        }
    }
}

pub const DEFAULT_SETTINGS: Settings = Settings {
    phone: DisplaySize {
        width: 1080,
        height: 1920,
        dpi: 420,
    },
    max_fps: 60,
    bitrate_mbps: 8,
    codec: Codec::H264,
    audio: false,
    max_apps_per_phone: 3,
    tablet: DisplaySize {
        width: 2560,
        height: 1600,
        dpi: 320,
    },
    desktop: DisplaySize {
        width: 1920,
        height: 1080,
        dpi: 160,
    },
    profile: ProfileKind::Phone,
    scrcpy: DEFAULT_SCRCPY_OPTIONS,
    check_for_updates: true,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsField {
    Width,
    Height,
    Dpi,
    MaxFps,
    BitrateMbps,
    MaxAppsPerPhone,
    TabletWidth,
    TabletHeight,
    TabletDpi,
    DesktopWidth,
    DesktopHeight,
    DesktopDpi,
    WifiMaxFps,
    WifiBitrateMbps,
    WifiBufferMs,
}

impl SettingsField {
    /// Human-readable name shown in Settings messages.
    pub fn label(self) -> &'static str {
        crate::settings::descriptor(self).label
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingsError {
    #[error("{} must be between {min} and {max} (got {value})", field.label())]
    OutOfRange {
        field: SettingsField,
        value: u32,
        min: u32,
        max: u32,
    },
}

/// Settings that passed validation. Only `settings::validate` constructs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidSettings(pub(crate) Settings);

impl ValidSettings {
    pub fn get(&self) -> &Settings {
        &self.0
    }
}

/// Max chars kept from untrusted display text (labels, models).
pub const MAX_LABEL_CHARS: usize = 256;
/// Max chars of the scrcpy window title value.
pub const MAX_WINDOW_TITLE_CHARS: usize = 200;
pub const MAX_SERIAL_LEN: usize = 128;
pub const MAX_PACKAGE_LEN: usize = 255;

// ───────────────────────────── Devices ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DeviceState {
    /// adb state "device".
    Authorized,
    /// adb state "unauthorized": tell the user to authorize on the phone.
    Unauthorized,
    /// adb state "offline".
    Offline,
    /// Any other adb state token (e.g. "recovery", "no permissions").
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// adb serial of the connection to use (`adb -s`). For a phone connected
    /// several ways, the preferred one (USB before Wi-Fi).
    pub serial: String,
    pub state: DeviceState,
    /// `model:` field from `adb devices -l`, if present.
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
    /// Hardware serial (`ro.serialno`) once known: the same for every
    /// connection to one phone.
    pub hardware_id: Option<String>,
    /// Every adb serial of this phone, `serial` first.
    pub connections: Vec<String>,
}

impl Device {
    /// Stable identity of the physical phone: its hardware serial when known,
    /// otherwise the connection serial.
    pub fn phone_key(&self) -> &str {
        self.hardware_id.as_deref().unwrap_or(&self.serial)
    }
}

/// Android user id (current foreground user).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UserId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PhoneError {
    #[error("The phone reported an unusable serial number. Reconnect it.")]
    InvalidSerial,
    #[error("Could not read the phone's current user. Reconnect it and press Refresh.")]
    BadUserOutput,
}

pub const DISCOVERY_INTERVAL: Duration = Duration::from_secs(3);
/// Time between device listings while nobody is looking and nothing runs.
pub const DISCOVERY_IDLE_INTERVAL: Duration = Duration::from_secs(15);
pub const DISCOVERY_MAX_BACKOFF: Duration = Duration::from_secs(30);
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

// ───────────────────────────── Catalog ─────────────────────────────

pub const CATALOG_APP_PREFIX: &str = "@@APP ";
pub const CATALOG_DONE_PREFIX: &str = "@@DONE ";
pub const CATALOG_INCOMPLETE_PREFIX: &str = "@@INCOMPLETE ";
pub const CATALOG_ERROR_PREFIX: &str = "@@ERROR ";
pub const ICON_SIZE_PX: u32 = 96;
pub const MAX_RECORD_BYTES: usize = 128 * 1024;
pub const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_APPS: usize = 2048;
pub const MAX_CATALOG_SECS: u64 = 30;
/// Max decoded PNG bytes accepted for one icon.
pub const MAX_ICON_PNG_BYTES: usize = 96 * 1024;

/// Monotonic catalog request generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Generation(pub u64);

/// Tag carried by every asynchronous catalog result.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequestTag {
    pub serial: String,
    pub user: UserId,
    pub generation: Generation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Validated exact package name (dedup key).
    pub package: String,
    /// Sanitized label (control chars removed, <= MAX_LABEL_CHARS).
    pub label: String,
    pub version_code: i64,
    pub last_update_time: i64,
    /// Validated 96x96 PNG bytes, or None (generic icon) if missing/bad.
    pub icon_png: Option<Vec<u8>>,
    /// Orientation the launcher activity is locked to, if any.
    pub orientation: Orientation,
    /// The app's targetSdkVersion (0 if unknown).
    pub target_sdk: u32,
    /// Whether the app declares itself a game (exempt from Android's
    /// large-screen orientation override).
    pub is_game: bool,
}

/// Orientation lock of an app's launcher activity, as reported by the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Orientation {
    /// Not locked (or unknown).
    #[default]
    Any,
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogResult {
    pub tag: RequestTag,
    pub apps: Vec<AppEntry>,
    /// @@APP records that were seen but skipped (malformed, oversized,
    /// invalid package, duplicate package).
    pub skipped_records: usize,
    /// Circle-masked RGBA icons by package, prepared once off the UI thread
    /// (see `icons::prepare_icon`). Empty until the coordinator validates the
    /// catalog; the UI never decodes PNG bytes itself.
    pub icons: std::collections::BTreeMap<String, crate::icons::PreparedIcon>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CatalogError {
    #[error("catalog output exceeded the total byte limit")]
    TotalTooLarge,
    #[error("catalog exceeded the app count limit")]
    TooManyApps,
    #[error("catalog output ended without a completion record")]
    Truncated,
    #[error("catalog helper reported incomplete output: {reason}")]
    Incomplete { reason: String },
    #[error("completion record is malformed")]
    MalformedDone,
    #[error("completion count {expected} does not match {seen} records")]
    CountMismatch { expected: u64, seen: u64 },
    #[error("catalog timed out")]
    Timeout,
    #[error("catalog request cancelled")]
    Cancelled,
    #[error("catalog read failed: {0}")]
    Io(String),
    #[error("stale catalog result (device/user/generation changed)")]
    Stale,
}

// ───────────────────────────── Storage ─────────────────────────────

pub const APP_DIR_NAME: &str = "phone-tray";
pub const CONFIG_FILE_NAME: &str = "config.toml";
pub const HISTORY_FILE_NAME: &str = "history.json";
pub const ICON_CACHE_SUBDIR: &str = "icons";
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;
pub const MAX_HISTORY_BYTES: usize = 1024 * 1024;
pub const HISTORY_PER_IDENTITY_MAX: usize = 20;
pub const RECENTS_VISIBLE_MAX: usize = 8;
pub const PRIVATE_DIR_MODE: u32 = 0o700;
pub const PRIVATE_FILE_MODE: u32 = 0o600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// `$XDG_CONFIG_HOME/phone-tray/config.toml`
    pub config_file: PathBuf,
    /// `$XDG_STATE_HOME/phone-tray/history.json`
    pub history_file: PathBuf,
    /// `$XDG_CACHE_HOME/phone-tray/`
    pub cache_dir: PathBuf,
}

/// One local launch-history entry. Identity key: (serial, user, package).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub serial: String,
    pub user: UserId,
    pub package: String,
    pub launched_at_ms: u64,
}

/// Local launch history; `entries` kept newest-first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
}

/// Identity of one cached icon.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IconKey {
    pub serial: String,
    pub user: UserId,
    pub package: String,
    pub version_code: i64,
    pub last_update_time: i64,
}

/// Visible warning for missing/corrupt local files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageWarning {
    /// Bad content; original preserved (renamed) at `preserved_as` if possible.
    Corrupt {
        path: PathBuf,
        preserved_as: Option<PathBuf>,
        reason: String,
    },
    /// File exists but could not be read (I/O error, too large).
    Unreadable { path: PathBuf, reason: String },
}

impl std::fmt::Display for StorageWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupt {
                path,
                preserved_as,
                reason,
            } => {
                write!(
                    f,
                    "{} was damaged ({reason}); defaults are used.",
                    path.display()
                )?;
                match preserved_as {
                    Some(copy) => write!(f, " The old file was kept as {}.", copy.display()),
                    None => Ok(()),
                }
            }
            Self::Unreadable { path, reason } => write!(
                f,
                "{} could not be read ({reason}); defaults are used.",
                path.display()
            ),
        }
    }
}

/// Load result: always a usable value plus an optional visible warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded<T> {
    pub value: T,
    pub warning: Option<StorageWarning>,
}

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("no usable HOME or XDG directory")]
    NoHome,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid settings: {0}")]
    Invalid(#[from] SettingsError),
    #[error("serialization failed: {0}")]
    Serialize(String),
    #[error("file too large: {0}")]
    TooLarge(PathBuf),
}

// ───────────────────────────── Streams ─────────────────────────────

/// Flags that must NEVER appear in a generated scrcpy argv.
pub const PROHIBITED_SCRCPY_FLAGS: &[&str] = &[
    "--no-cleanup",
    "--no-vd-destroy-content",
    "--audio-source=mic",
    "--display-id",
    "--otg",
    "--power-off-on-close",
    "--stay-awake",
    "--tcpip",
    "--record",
];

/// Every scrcpy option name the generated argv can use. The startup check
/// requires scrcpy to advertise each of these, and a test keeps this list and
/// `stream::build_scrcpy_args` in sync, so an older scrcpy is rejected at
/// startup instead of failing on the first launch.
pub const SCRCPY_CAPABILITY_FLAGS: &[&str] = &[
    "--serial",
    "--new-display",
    "--start-app",
    "--max-fps",
    "--video-bit-rate",
    "--video-codec",
    "--no-power-on",
    "--no-clipboard-autosync",
    "--display-ime-policy",
    "--window-title",
    "--no-audio",
];

/// Option names only used when a "scrcpy" setting asks for them. Unlike
/// [`SCRCPY_CAPABILITY_FLAGS`] they are not required at startup: an older
/// scrcpy still works, and only a launch that needs a missing option is
/// refused, naming it.
pub const SCRCPY_OPTIONAL_FLAGS: &[&str] = &[
    "--flex-display",
    "--keep-active",
    "--turn-screen-off",
    "--legacy-paste",
    "--video-buffer",
    "--fullscreen",
    "--always-on-top",
    "--window-borderless",
    "--render-fit",
    "--no-window-aspect-ratio-lock",
    "--no-vd-system-decorations",
    "--keyboard",
    "--mouse",
    "--gamepad",
    "--mouse-bind",
    "--prefer-text",
    "--raw-key-events",
    "--no-key-repeat",
];

/// Flags that must ALWAYS appear in a generated scrcpy argv.
/// (`--no-clipboard-autosync` is also passed unless clipboard sync is on.)
pub const REQUIRED_SCRCPY_FLAGS: &[&str] = &["--no-power-on", "--display-ime-policy=local"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchTarget {
    pub serial: String,
    /// Exact catalog package (no `+`/`?` scrcpy prefixes).
    pub package: String,
    /// Phone model/name for the window title (untrusted display text).
    pub phone_name: String,
    /// App label for the window title (untrusted display text).
    pub app_label: String,
    /// Virtual display profile to open the app with.
    pub profile: ProfileKind,
    /// Identity the launch is recorded under in recents: the physical phone
    /// (`Device::phone_key`), so recents are shared by USB and Wi-Fi.
    pub history_key: String,
    /// Pass scrcpy's `--turn-screen-off` (phones without
    /// `cmd display power-off`, for their first app only).
    pub turn_screen_off: bool,
}

/// Program plus separate arguments. Never passed through a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ArgvError {
    #[error("The phone reported an unusable serial number. Reconnect it.")]
    InvalidSerial,
    #[error("The phone reported an unusable app name. Press Refresh.")]
    InvalidPackage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessLimits {
    /// Max bytes of combined stdout/stderr tail retained (rest discarded).
    pub output_tail_bytes: usize,
    /// Wait after SIGTERM to the process group before SIGKILL.
    pub stop_grace: Duration,
    /// Optional overall runtime limit; on expiry the group is terminated.
    pub max_runtime: Option<Duration>,
}

pub const DEFAULT_PROCESS_LIMITS: ProcessLimits = ProcessLimits {
    output_tail_bytes: 4096,
    stop_grace: Duration::from_secs(3),
    max_runtime: None,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitKind {
    /// Exited on its own with this status code.
    Exited(i32),
    /// Died from a signal not sent by us.
    Signaled(i32),
    /// Ended within the grace period after a Stop request.
    Stopped,
    /// `max_runtime` elapsed; group terminated.
    TimedOut,
    /// Had to be SIGKILLed after the grace period.
    Killed,
    /// Waiting on the child failed.
    WaitFailed(String),
}

impl std::fmt::Display for ExitKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exited(code) => write!(f, "exited with code {code}"),
            Self::Signaled(signal) => write!(f, "was ended by signal {signal}"),
            Self::Stopped => f.write_str("was stopped"),
            Self::TimedOut => f.write_str("ran out of time"),
            Self::Killed => f.write_str("had to be force-closed"),
            Self::WaitFailed(error) => write!(f, "could not be monitored ({error})"),
        }
    }
}

impl std::fmt::Display for EndReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Exited => "The app window was closed",
            Self::Stopped => "You stopped the app",
            Self::DeviceLost => "The phone disconnected",
            Self::Quit => "Phone Tray is quitting",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutcome {
    pub kind: ExitKind,
    /// Lossy UTF-8 of the last <= `output_tail_bytes` bytes of output.
    pub output_tail: String,
    /// Total output bytes drained (including discarded bytes).
    pub output_bytes_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpawnError {
    #[error("Could not start scrcpy. Check that it is installed.")]
    NotFound,
    #[error("Could not start scrcpy ({0}).")]
    Other(String),
}

/// Handle to one owned child in its own process group.
///
/// - `stop.send(())` requests Stop (SIGTERM to the group, wait
///   `stop_grace`, then SIGKILL the group). Dropping `stop` without sending
///   does NOT stop the process.
/// - `done` resolves exactly once with the final outcome.
#[derive(Debug)]
pub struct RunningProcess {
    pub pid: u32,
    pub stop: tokio::sync::oneshot::Sender<()>,
    pub done: tokio::sync::oneshot::Receiver<ProcessOutcome>,
}

/// Spawns owned children. Must be called inside a Tokio runtime.
/// Real impl: `stream::process::TokioRunner`; tests use fakes.
pub trait ProcessRunner: Send + Sync + 'static {
    fn spawn(
        &self,
        spec: &CommandSpec,
        limits: ProcessLimits,
    ) -> Result<RunningProcess, SpawnError>;

    /// Re-check a child whose first cleanup could not be confirmed (its outcome
    /// was `WaitFailed`). Return `true` only when its owned process group is
    /// proven gone; the caller then releases the session. Called repeatedly
    /// with backoff. The default never confirms, which keeps the conservative
    /// "retain the session" behaviour for runners that cannot inspect real
    /// process groups (for example test fakes with synthetic pids).
    fn confirm_cleanup(&self, _pid: u32) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    pub target: LaunchTarget,
    /// Android user the catalog/selection was loaded for.
    pub user: UserId,
}

/// Freshly re-checked state used to gate a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchContext {
    /// Current adb state of the target serial; None = not connected.
    pub device_state: Option<DeviceState>,
    /// Current Android user re-read before launch; None = unknown.
    pub current_user: Option<UserId>,
    /// True if the catalog/selection tag is still current.
    pub catalog_current: bool,
}

/// A count with its noun: "1 app", "2 apps".
pub fn counted(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LaunchError {
    #[error("That app is already open.")]
    AlreadyStreaming,
    #[error(
        "This phone already has {} open. Stop one first, or raise the limit in Settings.",
        counted(*limit as usize, "app")
    )]
    AppLimit { limit: u32 },
    #[error("The phone is not connected. Reconnect it and try again.")]
    Disconnected,
    #[error("The phone has not allowed this computer. Unlock it and tap Allow.")]
    NotAuthorized,
    #[error("The phone switched to another user. Choose the app again.")]
    UserChanged,
    #[error("The app list changed. Choose the app again.")]
    StaleCatalog,
    #[error("Phone Tray is quitting.")]
    Quitting,
    #[error(transparent)]
    Argv(#[from] ArgvError),
    #[error(transparent)]
    Spawn(#[from] SpawnError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// Child exited on its own (e.g. user closed the scrcpy window).
    Exited,
    /// User pressed Stop.
    Stopped,
    /// Device disconnected.
    DeviceLost,
    /// App Quit.
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    Started {
        id: SessionId,
        serial: String,
        package: String,
    },
    Ended {
        id: SessionId,
        serial: String,
        package: String,
        reason: EndReason,
        outcome: ProcessOutcome,
    },
}

pub const QUIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Cancellation signal: `true` (or sender dropped) means cancel.
pub type CancelRx = tokio::sync::watch::Receiver<bool>;
