//! Settings draft: the form's free text and its validation.
//!
//! Pure, no I/O. Range validation itself is `crate::settings::validate`; this
//! module adds the free-text draft layer, so the form can hold in-progress
//! invalid text. Save is the coordinator's `Command::Save`, Cancel resets the
//! draft in the UI. "Next-launch semantics" needs no extra state here: `ValidSettings` is read fresh by `StreamManager::launch` at call
//! time, so a save between launches affects only the next one; an in-flight
//! stream already has its argv built and is unaffected.

use crate::model::{
    Codec, ProfileKind, ScrcpyOptions, Settings, SettingsField, ValidSettings, DEFAULT_SETTINGS,
};
use crate::settings::NUMERIC_FIELDS;

/// Free-text mirror of `crate::model::Settings`, one field per text input
/// plus the discrete fields (codec, audio, selected profile).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsDraft {
    /// Phone profile size.
    pub width: String,
    pub height: String,
    pub dpi: String,
    pub max_fps: String,
    pub bitrate_mbps: String,
    pub max_apps_per_phone: String,
    pub tablet_width: String,
    pub tablet_height: String,
    pub tablet_dpi: String,
    pub desktop_width: String,
    pub desktop_height: String,
    pub desktop_dpi: String,
    pub wifi_max_fps: String,
    pub wifi_bitrate_mbps: String,
    pub wifi_buffer_ms: String,
    pub codec: Codec,
    pub audio: bool,
    /// Not edited in the form; carried through so Save keeps the picker's
    /// current profile.
    pub profile: ProfileKind,
    /// The scrcpy options. Their number fields are edited as the
    /// `wifi_*` text above and replaced from them on Save.
    pub scrcpy: ScrcpyOptions,
    pub check_for_updates: bool,
}

impl SettingsDraft {
    /// The text input of one numeric field.
    pub fn text(&self, field: SettingsField) -> &str {
        use SettingsField as F;
        match field {
            F::Width => &self.width,
            F::Height => &self.height,
            F::Dpi => &self.dpi,
            F::MaxFps => &self.max_fps,
            F::BitrateMbps => &self.bitrate_mbps,
            F::MaxAppsPerPhone => &self.max_apps_per_phone,
            F::TabletWidth => &self.tablet_width,
            F::TabletHeight => &self.tablet_height,
            F::TabletDpi => &self.tablet_dpi,
            F::DesktopWidth => &self.desktop_width,
            F::DesktopHeight => &self.desktop_height,
            F::DesktopDpi => &self.desktop_dpi,
            F::WifiMaxFps => &self.wifi_max_fps,
            F::WifiBitrateMbps => &self.wifi_bitrate_mbps,
            F::WifiBufferMs => &self.wifi_buffer_ms,
        }
    }

    /// Replace the text input of one numeric field.
    pub fn set_text(&mut self, field: SettingsField, value: String) {
        use SettingsField as F;
        let slot = match field {
            F::Width => &mut self.width,
            F::Height => &mut self.height,
            F::Dpi => &mut self.dpi,
            F::MaxFps => &mut self.max_fps,
            F::BitrateMbps => &mut self.bitrate_mbps,
            F::MaxAppsPerPhone => &mut self.max_apps_per_phone,
            F::TabletWidth => &mut self.tablet_width,
            F::TabletHeight => &mut self.tablet_height,
            F::TabletDpi => &mut self.tablet_dpi,
            F::DesktopWidth => &mut self.desktop_width,
            F::DesktopHeight => &mut self.desktop_height,
            F::DesktopDpi => &mut self.desktop_dpi,
            F::WifiMaxFps => &mut self.wifi_max_fps,
            F::WifiBitrateMbps => &mut self.wifi_bitrate_mbps,
            F::WifiBufferMs => &mut self.wifi_buffer_ms,
        };
        *slot = value;
    }
}

/// Build a draft whose text fields are the decimal string of each field of
/// `s` (e.g. `width: "1080"`).
pub fn draft_from_settings(s: &Settings) -> SettingsDraft {
    let mut draft = SettingsDraft {
        width: String::new(),
        height: String::new(),
        dpi: String::new(),
        max_fps: String::new(),
        bitrate_mbps: String::new(),
        max_apps_per_phone: String::new(),
        tablet_width: String::new(),
        tablet_height: String::new(),
        tablet_dpi: String::new(),
        desktop_width: String::new(),
        desktop_height: String::new(),
        desktop_dpi: String::new(),
        wifi_max_fps: String::new(),
        wifi_bitrate_mbps: String::new(),
        wifi_buffer_ms: String::new(),
        codec: s.codec,
        audio: s.audio,
        profile: s.profile,
        scrcpy: s.scrcpy,
        check_for_updates: s.check_for_updates,
    };
    for d in &NUMERIC_FIELDS {
        draft.set_text(d.field, (d.get)(s).to_string());
    }
    draft
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftFieldError {
    /// Text was not a plain non-negative integer.
    NotANumber(SettingsField),
    /// Parsed but out of the allowed range (from `crate::settings::validate`).
    OutOfRange(crate::model::SettingsError),
}

impl DraftFieldError {
    /// The form field this error is about.
    pub fn field(&self) -> SettingsField {
        match self {
            Self::NotANumber(field) => *field,
            Self::OutOfRange(crate::model::SettingsError::OutOfRange { field, .. }) => *field,
        }
    }
}

impl std::fmt::Display for DraftFieldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotANumber(field) => write!(f, "{} must be a whole number", field.label()),
            Self::OutOfRange(error) => write!(f, "{error}"),
        }
    }
}

/// Every error, one per line.
pub fn describe_errors(errors: &[DraftFieldError]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Digits-only `u32` parse after trimming surrounding whitespace: no sign, no
/// leading `+`, no inner whitespace.
fn parse_u32_field(text: &str) -> Option<u32> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok()
}

/// Parse every text field as `u32` (strict digits-only), build a raw
/// `Settings`, then run it through `crate::settings::validate`. On success
/// returns `Ok(ValidSettings)`; on any parse failure returns every
/// `DraftFieldError::NotANumber` found (checking fields in declaration order:
/// width, height, dpi, max_fps, bitrate_mbps, max_apps_per_phone, then the
/// tablet and desktop width, height, dpi, then the Wi-Fi frame rate, bitrate
/// and buffer) without range checking;
/// if all fields parse, every out-of-range field is reported as
/// `Err(vec![DraftFieldError::OutOfRange(_), ..])`. Invalid input must never reach
/// `Settings`/CLI argv construction.
pub fn parse_and_validate(draft: &SettingsDraft) -> Result<ValidSettings, Vec<DraftFieldError>> {
    let mut s = Settings {
        codec: draft.codec,
        audio: draft.audio,
        profile: draft.profile,
        scrcpy: draft.scrcpy,
        check_for_updates: draft.check_for_updates,
        ..DEFAULT_SETTINGS
    };
    let mut errors: Vec<DraftFieldError> = Vec::new();
    for d in &NUMERIC_FIELDS {
        match parse_u32_field(draft.text(d.field)) {
            Some(v) => {
                (d.set)(&mut s, v);
                // Report range problems together with unreadable fields, so
                // one Save shows everything that needs fixing.
                if v < d.min || v > d.max {
                    errors.push(DraftFieldError::OutOfRange(
                        crate::model::SettingsError::OutOfRange {
                            field: d.field,
                            value: v,
                            min: d.min,
                            max: d.max,
                        },
                    ));
                }
            }
            None => errors.push(DraftFieldError::NotANumber(d.field)),
        }
    }

    // Any unreadable or out-of-range field short-circuits: report every bad
    // field together, so one Save shows everything that needs fixing.
    if !errors.is_empty() {
        return Err(errors);
    }

    crate::settings::validate(s).map_err(|e| vec![DraftFieldError::OutOfRange(e)])
}
