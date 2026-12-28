//! Settings persistence: flat TOML load/save with corruption handling.
//!
//! The on-disk format is flat TOML, one `key = value` line per field, read
//! and written through serde ([`ConfigFile`] lists every key); comments and
//! blank lines are allowed. Reads are bounded by [`MAX_CONFIG_BYTES`]. Loading never fails: a missing file yields validated defaults with
//! no warning, and any unreadable, unparseable or out-of-range file yields
//! defaults plus a visible [`StorageWarning`] (corrupt files are preserved,
//! never deleted). Saving goes through [`write_private_atomic`] so the config
//! is written atomically with private mode 0600.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::{
    Codec, DisplaySize, InputMode, Loaded, MouseClicks, ProfileKind, RenderFit, ScrcpyOptions,
    Settings, StorageError, StorageWarning, Typing, ValidSettings, DEFAULT_SETTINGS,
    MAX_CONFIG_BYTES,
};
use crate::settings::validate;
use crate::storage::{preserve_corrupt, read_bounded, write_private_atomic};

/// The config file, one flat `key = value` per field.
///
/// The first seven keys are required (they were the whole file in the first
/// version). Every later key is optional and falls back to its default, so
/// files written by older versions keep loading. Unknown keys are rejected,
/// TOML itself rejects duplicate keys, and types are strict (a quoted number
/// or an unquoted word is an error). Ranges are `settings::validate`'s job.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    width: u32,
    height: u32,
    dpi: u32,
    max_fps: u32,
    bitrate_mbps: u32,
    codec: Codec,
    audio: bool,
    max_apps_per_phone: Option<u32>,
    tablet_width: Option<u32>,
    tablet_height: Option<u32>,
    tablet_dpi: Option<u32>,
    desktop_width: Option<u32>,
    desktop_height: Option<u32>,
    desktop_dpi: Option<u32>,
    profile: Option<ProfileKind>,
    scrcpy_flex_phone: Option<bool>,
    scrcpy_flex_tablet: Option<bool>,
    scrcpy_flex_desktop: Option<bool>,
    scrcpy_keep_awake: Option<bool>,
    scrcpy_screen_off: Option<bool>,
    scrcpy_clipboard_sync: Option<bool>,
    scrcpy_legacy_paste: Option<bool>,
    scrcpy_fullscreen: Option<bool>,
    scrcpy_always_on_top: Option<bool>,
    scrcpy_borderless: Option<bool>,
    scrcpy_aspect_lock: Option<bool>,
    scrcpy_hide_system_bars: Option<bool>,
    scrcpy_gamepad: Option<bool>,
    scrcpy_key_repeat: Option<bool>,
    scrcpy_wifi_max_fps: Option<u32>,
    scrcpy_wifi_bitrate_mbps: Option<u32>,
    scrcpy_wifi_buffer_ms: Option<u32>,
    scrcpy_render_fit: Option<RenderFit>,
    scrcpy_keyboard: Option<InputMode>,
    scrcpy_mouse: Option<InputMode>,
    scrcpy_mouse_clicks: Option<MouseClicks>,
    scrcpy_typing: Option<Typing>,
    check_for_updates: Option<bool>,
}

impl From<&Settings> for ConfigFile {
    fn from(s: &Settings) -> Self {
        let o = &s.scrcpy;
        ConfigFile {
            width: s.phone.width,
            height: s.phone.height,
            dpi: s.phone.dpi,
            max_fps: s.max_fps,
            bitrate_mbps: s.bitrate_mbps,
            codec: s.codec,
            audio: s.audio,
            max_apps_per_phone: Some(s.max_apps_per_phone),
            tablet_width: Some(s.tablet.width),
            tablet_height: Some(s.tablet.height),
            tablet_dpi: Some(s.tablet.dpi),
            desktop_width: Some(s.desktop.width),
            desktop_height: Some(s.desktop.height),
            desktop_dpi: Some(s.desktop.dpi),
            profile: Some(s.profile),
            scrcpy_flex_phone: Some(o.flex_phone),
            scrcpy_flex_tablet: Some(o.flex_tablet),
            scrcpy_flex_desktop: Some(o.flex_desktop),
            scrcpy_keep_awake: Some(o.keep_awake),
            scrcpy_screen_off: Some(o.screen_off),
            scrcpy_clipboard_sync: Some(o.clipboard_sync),
            scrcpy_legacy_paste: Some(o.legacy_paste),
            scrcpy_fullscreen: Some(o.fullscreen),
            scrcpy_always_on_top: Some(o.always_on_top),
            scrcpy_borderless: Some(o.borderless),
            scrcpy_aspect_lock: Some(o.aspect_lock),
            scrcpy_hide_system_bars: Some(o.hide_system_bars),
            scrcpy_gamepad: Some(o.gamepad),
            scrcpy_key_repeat: Some(o.key_repeat),
            scrcpy_wifi_max_fps: Some(o.wifi_max_fps),
            scrcpy_wifi_bitrate_mbps: Some(o.wifi_bitrate_mbps),
            scrcpy_wifi_buffer_ms: Some(o.wifi_buffer_ms),
            scrcpy_render_fit: Some(o.render_fit),
            scrcpy_keyboard: Some(o.keyboard),
            scrcpy_mouse: Some(o.mouse),
            scrcpy_mouse_clicks: Some(o.mouse_clicks),
            scrcpy_typing: Some(o.typing),
            check_for_updates: Some(s.check_for_updates),
        }
    }
}

impl From<ConfigFile> for Settings {
    fn from(f: ConfigFile) -> Self {
        let d = &DEFAULT_SETTINGS;
        let o = &d.scrcpy;
        Settings {
            phone: DisplaySize {
                width: f.width,
                height: f.height,
                dpi: f.dpi,
            },
            max_fps: f.max_fps,
            bitrate_mbps: f.bitrate_mbps,
            codec: f.codec,
            audio: f.audio,
            max_apps_per_phone: f.max_apps_per_phone.unwrap_or(d.max_apps_per_phone),
            tablet: DisplaySize {
                width: f.tablet_width.unwrap_or(d.tablet.width),
                height: f.tablet_height.unwrap_or(d.tablet.height),
                dpi: f.tablet_dpi.unwrap_or(d.tablet.dpi),
            },
            desktop: DisplaySize {
                width: f.desktop_width.unwrap_or(d.desktop.width),
                height: f.desktop_height.unwrap_or(d.desktop.height),
                dpi: f.desktop_dpi.unwrap_or(d.desktop.dpi),
            },
            profile: f.profile.unwrap_or(d.profile),
            scrcpy: ScrcpyOptions {
                flex_phone: f.scrcpy_flex_phone.unwrap_or(o.flex_phone),
                flex_tablet: f.scrcpy_flex_tablet.unwrap_or(o.flex_tablet),
                flex_desktop: f.scrcpy_flex_desktop.unwrap_or(o.flex_desktop),
                keep_awake: f.scrcpy_keep_awake.unwrap_or(o.keep_awake),
                screen_off: f.scrcpy_screen_off.unwrap_or(o.screen_off),
                clipboard_sync: f.scrcpy_clipboard_sync.unwrap_or(o.clipboard_sync),
                legacy_paste: f.scrcpy_legacy_paste.unwrap_or(o.legacy_paste),
                fullscreen: f.scrcpy_fullscreen.unwrap_or(o.fullscreen),
                always_on_top: f.scrcpy_always_on_top.unwrap_or(o.always_on_top),
                borderless: f.scrcpy_borderless.unwrap_or(o.borderless),
                aspect_lock: f.scrcpy_aspect_lock.unwrap_or(o.aspect_lock),
                hide_system_bars: f.scrcpy_hide_system_bars.unwrap_or(o.hide_system_bars),
                gamepad: f.scrcpy_gamepad.unwrap_or(o.gamepad),
                key_repeat: f.scrcpy_key_repeat.unwrap_or(o.key_repeat),
                wifi_max_fps: f.scrcpy_wifi_max_fps.unwrap_or(o.wifi_max_fps),
                wifi_bitrate_mbps: f.scrcpy_wifi_bitrate_mbps.unwrap_or(o.wifi_bitrate_mbps),
                wifi_buffer_ms: f.scrcpy_wifi_buffer_ms.unwrap_or(o.wifi_buffer_ms),
                render_fit: f.scrcpy_render_fit.unwrap_or(o.render_fit),
                keyboard: f.scrcpy_keyboard.unwrap_or(o.keyboard),
                mouse: f.scrcpy_mouse.unwrap_or(o.mouse),
                mouse_clicks: f.scrcpy_mouse_clicks.unwrap_or(o.mouse_clicks),
                typing: f.scrcpy_typing.unwrap_or(o.typing),
            },
            check_for_updates: f.check_for_updates.unwrap_or(d.check_for_updates),
        }
    }
}

/// Serialize settings to the flat TOML form, every key written.
pub fn settings_to_toml(s: &Settings) -> String {
    toml::to_string(&ConfigFile::from(s)).expect("flat settings always serialize")
}

/// Parse the flat TOML form into raw (not yet range-checked) [`Settings`].
pub fn settings_from_toml(text: &str) -> Result<Settings, String> {
    toml::from_str::<ConfigFile>(text)
        .map(Settings::from)
        .map_err(|e| e.message().to_owned())
}

/// The validated default settings, used whenever the stored config is absent,
/// unreadable or corrupt.
fn default_valid() -> ValidSettings {
    validate(DEFAULT_SETTINGS).expect("DEFAULT_SETTINGS must validate")
}

/// Load settings from `path`, always returning a usable value.
///
/// - Missing file: validated defaults, no warning.
/// - Parse failure or out-of-range values: the file is preserved via
///   [`preserve_corrupt`], a [`StorageWarning::Corrupt`] is returned and
///   defaults are used.
/// - Read error or file too large: a [`StorageWarning::Unreadable`] is
///   returned, defaults are used and the file is left untouched.
pub fn load_settings(path: &Path) -> Loaded<ValidSettings> {
    let bytes = match read_bounded(path, MAX_CONFIG_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return Loaded {
                value: default_valid(),
                warning: None,
            };
        }
        Err(err) => {
            // Read failure (I/O or too large): do not touch the file.
            return Loaded {
                value: default_valid(),
                warning: Some(StorageWarning::Unreadable {
                    path: path.to_path_buf(),
                    reason: err.to_string(),
                }),
            };
        }
    };

    let corrupt = |reason: String| Loaded {
        value: default_valid(),
        warning: Some(preserve_corrupt(path, &reason)),
    };

    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(err) => return corrupt(format!("config is not valid UTF-8: {err}")),
    };

    let raw = match settings_from_toml(text) {
        Ok(raw) => raw,
        Err(reason) => return corrupt(format!("could not parse config: {reason}")),
    };

    match validate(raw) {
        Ok(valid) => Loaded {
            value: valid,
            warning: None,
        },
        Err(err) => corrupt(format!("config has invalid settings: {err}")),
    }
}

/// Atomically write validated settings to `path` with private mode 0600.
pub fn save_settings(path: &Path, settings: &ValidSettings) -> Result<(), StorageError> {
    let toml = settings_to_toml(settings.get());
    write_private_atomic(path, toml.as_bytes())
}
