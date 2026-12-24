//! Typed settings validation.
//!
//! Pure, no I/O.

use crate::model::{
    Settings, SettingsError, SettingsField, ValidSettings, APPS_PER_PHONE_MAX, APPS_PER_PHONE_MIN,
    BITRATE_MBPS_MAX, BITRATE_MBPS_MIN, DPI_MAX, DPI_MIN, FPS_MAX, FPS_MIN, HEIGHT_MAX, HEIGHT_MIN,
    MAX_PACKAGE_LEN, MAX_SERIAL_LEN, VIDEO_BUFFER_MS_MAX, VIDEO_BUFFER_MS_MIN, WIDTH_MAX,
    WIDTH_MIN,
};

/// Validate raw settings, checking each field in the fixed order
/// width, height, dpi, max_fps, bitrate_mbps, max_apps_per_phone, then the
/// tablet and desktop sizes, then the Wi-Fi frame rate, bitrate and buffer,
/// each against its inclusive range.
/// Returns the first `OutOfRange` error, or a `ValidSettings` wrapping `s`.
pub fn validate(s: Settings) -> Result<ValidSettings, SettingsError> {
    match validate_all(&s).into_iter().next() {
        Some(error) => Err(error),
        None => Ok(ValidSettings(s)),
    }
}

/// One numeric settings field: everything the validator, the form and the
/// error messages need to know about it.
pub struct NumericField {
    pub field: SettingsField,
    pub label: &'static str,
    pub min: u32,
    pub max: u32,
    pub get: fn(&Settings) -> u32,
    pub set: fn(&mut Settings, u32),
}

/// Every numeric field, in the fixed order validation and the form check them:
/// width, height, dpi, max_fps, bitrate_mbps, max_apps_per_phone, then the
/// tablet and desktop sizes, then the Wi-Fi frame rate, bitrate and buffer.
pub const NUMERIC_FIELDS: [NumericField; 15] = [
    NumericField {
        field: SettingsField::Width,
        label: "Phone width",
        min: WIDTH_MIN,
        max: WIDTH_MAX,
        get: |s| s.phone.width,
        set: |s, v| s.phone.width = v,
    },
    NumericField {
        field: SettingsField::Height,
        label: "Phone height",
        min: HEIGHT_MIN,
        max: HEIGHT_MAX,
        get: |s| s.phone.height,
        set: |s, v| s.phone.height = v,
    },
    NumericField {
        field: SettingsField::Dpi,
        label: "Phone density (DPI)",
        min: DPI_MIN,
        max: DPI_MAX,
        get: |s| s.phone.dpi,
        set: |s, v| s.phone.dpi = v,
    },
    NumericField {
        field: SettingsField::MaxFps,
        label: "Frame rate limit",
        min: FPS_MIN,
        max: FPS_MAX,
        get: |s| s.max_fps,
        set: |s, v| s.max_fps = v,
    },
    NumericField {
        field: SettingsField::BitrateMbps,
        label: "Bitrate (Mbps)",
        min: BITRATE_MBPS_MIN,
        max: BITRATE_MBPS_MAX,
        get: |s| s.bitrate_mbps,
        set: |s, v| s.bitrate_mbps = v,
    },
    NumericField {
        field: SettingsField::MaxAppsPerPhone,
        label: "Max apps per phone",
        min: APPS_PER_PHONE_MIN,
        max: APPS_PER_PHONE_MAX,
        get: |s| s.max_apps_per_phone,
        set: |s, v| s.max_apps_per_phone = v,
    },
    NumericField {
        field: SettingsField::TabletWidth,
        label: "Tablet width",
        min: WIDTH_MIN,
        max: WIDTH_MAX,
        get: |s| s.tablet.width,
        set: |s, v| s.tablet.width = v,
    },
    NumericField {
        field: SettingsField::TabletHeight,
        label: "Tablet height",
        min: HEIGHT_MIN,
        max: HEIGHT_MAX,
        get: |s| s.tablet.height,
        set: |s, v| s.tablet.height = v,
    },
    NumericField {
        field: SettingsField::TabletDpi,
        label: "Tablet density (DPI)",
        min: DPI_MIN,
        max: DPI_MAX,
        get: |s| s.tablet.dpi,
        set: |s, v| s.tablet.dpi = v,
    },
    NumericField {
        field: SettingsField::DesktopWidth,
        label: "Desktop width",
        min: WIDTH_MIN,
        max: WIDTH_MAX,
        get: |s| s.desktop.width,
        set: |s, v| s.desktop.width = v,
    },
    NumericField {
        field: SettingsField::DesktopHeight,
        label: "Desktop height",
        min: HEIGHT_MIN,
        max: HEIGHT_MAX,
        get: |s| s.desktop.height,
        set: |s, v| s.desktop.height = v,
    },
    NumericField {
        field: SettingsField::DesktopDpi,
        label: "Desktop density (DPI)",
        min: DPI_MIN,
        max: DPI_MAX,
        get: |s| s.desktop.dpi,
        set: |s, v| s.desktop.dpi = v,
    },
    NumericField {
        field: SettingsField::WifiMaxFps,
        label: "Wi-Fi frame rate limit",
        min: FPS_MIN,
        max: FPS_MAX,
        get: |s| s.scrcpy.wifi_max_fps,
        set: |s, v| s.scrcpy.wifi_max_fps = v,
    },
    NumericField {
        field: SettingsField::WifiBitrateMbps,
        label: "Wi-Fi bitrate (Mbps)",
        min: BITRATE_MBPS_MIN,
        max: BITRATE_MBPS_MAX,
        get: |s| s.scrcpy.wifi_bitrate_mbps,
        set: |s, v| s.scrcpy.wifi_bitrate_mbps = v,
    },
    NumericField {
        field: SettingsField::WifiBufferMs,
        label: "Wi-Fi smoothing (ms)",
        min: VIDEO_BUFFER_MS_MIN,
        max: VIDEO_BUFFER_MS_MAX,
        get: |s| s.scrcpy.wifi_buffer_ms,
        set: |s, v| s.scrcpy.wifi_buffer_ms = v,
    },
];

/// The table row of `field`.
pub fn descriptor(field: SettingsField) -> &'static NumericField {
    NUMERIC_FIELDS
        .iter()
        .find(|d| d.field == field)
        .expect("every SettingsField has a NUMERIC_FIELDS row")
}

/// Every out-of-range field of `s`, in the order `validate` checks them.
pub fn validate_all(s: &Settings) -> Vec<SettingsError> {
    NUMERIC_FIELDS
        .iter()
        .filter_map(|d| check_field(d.field, (d.get)(s), d.min, d.max).err())
        .collect()
}

fn check_field(field: SettingsField, value: u32, min: u32, max: u32) -> Result<(), SettingsError> {
    if value < min || value > max {
        Err(SettingsError::OutOfRange {
            field,
            value,
            min,
            max,
        })
    } else {
        Ok(())
    }
}

/// A valid device serial: 1..=MAX_SERIAL_LEN bytes, ASCII alphanumeric or one
/// of `.`, `_`, `:`, `-`, or `[`/`]` (bracketed IPv6 Wi-Fi serials), and must not start with `-` (which would look like a flag).
pub fn is_valid_serial(s: &str) -> bool {
    let len = s.len();
    if len == 0 || len > MAX_SERIAL_LEN {
        return false;
    }
    if s.starts_with('-') {
        return false;
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-' | b'[' | b']'))
}

/// A valid Android package name: <= MAX_PACKAGE_LEN bytes, at least two
/// dot-separated segments, each segment matching `[A-Za-z][A-Za-z0-9_]*`.
pub fn is_valid_package(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_PACKAGE_LEN {
        return false;
    }
    let mut segments = 0usize;
    for segment in s.split('.') {
        segments += 1;
        let mut chars = segment.chars();
        match chars.next() {
            Some(c) if c.is_ascii_alphabetic() => {}
            _ => return false,
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
    }
    segments >= 2
}

/// Bidirectional formatting characters. They are not `is_control()`, but an
/// app label containing them can visually reorder the surrounding text.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Sanitize untrusted display text: drop control and bidirectional formatting
/// characters, trim surrounding whitespace, then truncate to at most `max`
/// characters.
pub fn sanitize_display_text(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .collect::<String>()
        .trim()
        .chars()
        .take(max)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_covers_every_field_once_in_declaration_order() {
        use SettingsField as F;
        // Exhaustive match: adding a variant breaks the build until it is listed.
        let all = [
            F::Width,
            F::Height,
            F::Dpi,
            F::MaxFps,
            F::BitrateMbps,
            F::MaxAppsPerPhone,
            F::TabletWidth,
            F::TabletHeight,
            F::TabletDpi,
            F::DesktopWidth,
            F::DesktopHeight,
            F::DesktopDpi,
            F::WifiMaxFps,
            F::WifiBitrateMbps,
            F::WifiBufferMs,
        ];
        for f in all {
            match f {
                F::Width | F::Height | F::Dpi | F::MaxFps | F::BitrateMbps => {}
                F::MaxAppsPerPhone | F::TabletWidth | F::TabletHeight | F::TabletDpi => {}
                F::DesktopWidth | F::DesktopHeight | F::DesktopDpi => {}
                F::WifiMaxFps | F::WifiBitrateMbps | F::WifiBufferMs => {}
            }
        }
        let table: Vec<_> = NUMERIC_FIELDS.iter().map(|d| d.field).collect();
        assert_eq!(table, all);
    }

    #[test]
    fn getters_and_setters_round_trip_distinct_values() {
        let mut s = crate::model::DEFAULT_SETTINGS;
        for (i, d) in NUMERIC_FIELDS.iter().enumerate() {
            (d.set)(&mut s, 1000 + i as u32);
        }
        for (i, d) in NUMERIC_FIELDS.iter().enumerate() {
            assert_eq!((d.get)(&s), 1000 + i as u32, "{:?}", d.field);
        }
    }
}
