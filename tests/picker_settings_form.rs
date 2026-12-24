//! Offline unit tests for `src/picker/settings_form.rs`: draft
//! construction, strict parse + range validation, and Save/Cancel
//! semantics.
//!
//! Everything here is pure — no I/O, no device, no process.

use phone_tray::model::{Codec, Settings, SettingsError, SettingsField, DEFAULT_SETTINGS};
use phone_tray::picker::settings_form::{
    draft_from_settings, parse_and_validate, DraftFieldError, SettingsDraft,
};

fn valid_current() -> phone_tray::model::ValidSettings {
    phone_tray::settings::validate(DEFAULT_SETTINGS).expect("DEFAULT_SETTINGS must validate")
}

/// A draft with all text fields valid and in range; `f` overrides one field.
fn good_draft(f: impl Fn(&mut SettingsDraft)) -> SettingsDraft {
    let mut d = draft_from_settings(&DEFAULT_SETTINGS);
    f(&mut d);
    d
}

#[test]
fn draft_from_settings_round_trips_default_numeric_fields_as_decimal_strings() {
    let d = draft_from_settings(&DEFAULT_SETTINGS);
    assert_eq!(d.width, "1080");
    assert_eq!(d.height, "1920");
    assert_eq!(d.dpi, "420");
    assert_eq!(d.max_fps, "60");
    assert_eq!(d.bitrate_mbps, "8");
    assert_eq!(d.codec, DEFAULT_SETTINGS.codec);
    assert_eq!(d.audio, DEFAULT_SETTINGS.audio);
}

#[test]
fn parse_and_validate_accepts_a_valid_draft() {
    let d = good_draft(|d| {
        d.width = "720".to_owned();
        d.height = "1280".to_owned();
        d.dpi = "320".to_owned();
        d.max_fps = "30".to_owned();
        d.bitrate_mbps = "4".to_owned();
        d.codec = Codec::H265;
        d.audio = true;
    });
    let valid = parse_and_validate(&d).expect("valid draft must parse and validate");
    let s = valid.get();
    assert_eq!(s.phone.width, 720);
    assert_eq!(s.phone.height, 1280);
    assert_eq!(s.phone.dpi, 320);
    assert_eq!(s.max_fps, 30);
    assert_eq!(s.bitrate_mbps, 4);
    assert_eq!(s.codec, Codec::H265);
    assert!(s.audio);
}

/// Each of the bad-text shapes must be rejected per field with
/// `NotANumber(field)` — never silently accepted, never a range error.
fn check_bad_shape(shape: &str, field: SettingsField, mutator: impl Fn(&mut SettingsDraft, &str)) {
    let d = good_draft(|d| mutator(d, shape));
    let err = parse_and_validate(&d).unwrap_err();
    assert_eq!(
        err,
        vec![DraftFieldError::NotANumber(field)],
        "shape `{shape}` on {field:?} must be a single NotANumber"
    );
}

#[test]
fn each_field_rejects_empty_non_digit_and_plus_prefix() {
    // Empty string, on every field.
    check_bad_shape("", SettingsField::Width, |d, v| d.width = v.to_owned());
    check_bad_shape("", SettingsField::Height, |d, v| d.height = v.to_owned());
    check_bad_shape("", SettingsField::Dpi, |d, v| d.dpi = v.to_owned());
    check_bad_shape("", SettingsField::MaxFps, |d, v| d.max_fps = v.to_owned());
    check_bad_shape("", SettingsField::BitrateMbps, |d, v| {
        d.bitrate_mbps = v.to_owned()
    });

    // Non-digit text, on every field.
    check_bad_shape("abc", SettingsField::Width, |d, v| d.width = v.to_owned());
    check_bad_shape("12.5", SettingsField::Height, |d, v| {
        d.height = v.to_owned()
    });
    check_bad_shape("4 2", SettingsField::Dpi, |d, v| d.dpi = v.to_owned());
    check_bad_shape("60x", SettingsField::MaxFps, |d, v| {
        d.max_fps = v.to_owned()
    });
    check_bad_shape("8.0", SettingsField::BitrateMbps, |d, v| {
        d.bitrate_mbps = v.to_owned()
    });

    // Leading '+', on every field.
    check_bad_shape("+8", SettingsField::Width, |d, v| d.width = v.to_owned());
    check_bad_shape("+1080", SettingsField::Height, |d, v| {
        d.height = v.to_owned()
    });
    check_bad_shape("+420", SettingsField::Dpi, |d, v| d.dpi = v.to_owned());
    check_bad_shape("+60", SettingsField::MaxFps, |d, v| {
        d.max_fps = v.to_owned()
    });
    check_bad_shape("+8", SettingsField::BitrateMbps, |d, v| {
        d.bitrate_mbps = v.to_owned()
    });
}

#[test]
fn each_field_rejects_in_range_looking_but_out_of_range_value() {
    // Values that look perfectly numeric and in-range-ish but violate the
    // field's allowed range: must come back as a single OutOfRange.
    #[allow(clippy::type_complexity)]
    let cases: [(SettingsField, &str, fn(&mut SettingsDraft, &str)); 5] = [
        (SettingsField::Width, "100", |d, v| d.width = v.to_owned()), // < WIDTH_MIN (240)
        (SettingsField::Height, "99999", |d, v| {
            d.height = v.to_owned()
        }), // > HEIGHT_MAX (3840)
        (SettingsField::Dpi, "9999", |d, v| d.dpi = v.to_owned()),    // > DPI_MAX (640)
        (SettingsField::MaxFps, "0", |d, v| d.max_fps = v.to_owned()), // < FPS_MIN (1)
        (SettingsField::BitrateMbps, "999", |d, v| {
            d.bitrate_mbps = v.to_owned()
        }), // > BITRATE_MBPS_MAX (50)
    ];
    for (field, value, set) in cases {
        let d = good_draft(|d| set(d, value));
        let err = parse_and_validate(&d).unwrap_err();
        assert_eq!(err.len(), 1, "{field:?} = `{value}` must be one error");
        match &err[0] {
            DraftFieldError::OutOfRange(e) => match e {
                SettingsError::OutOfRange { field: f, .. } => {
                    assert_eq!(*f, field, "wrong field reported for `{value}`")
                }
            },
            other => panic!("{field:?} = `{value}` must be OutOfRange, got {other:?}"),
        }
    }
}

#[test]
fn multiple_bad_numeric_fields_all_reported_as_not_a_number() {
    let d = good_draft(|d| {
        d.width = "".to_owned();
        d.dpi = "forty-two".to_owned();
        d.bitrate_mbps = "+8".to_owned();
    });
    let err = parse_and_validate(&d).unwrap_err();
    assert_eq!(
        err,
        vec![
            DraftFieldError::NotANumber(SettingsField::Width),
            DraftFieldError::NotANumber(SettingsField::Dpi),
            DraftFieldError::NotANumber(SettingsField::BitrateMbps),
        ],
        "every bad field reported, in declaration order, no validate call"
    );
}

#[test]
fn valid_draft_matches_validating_the_same_values() {
    let current = valid_current();
    let mut draft = draft_from_settings(current.get());
    draft.width = "720".to_owned();
    draft.height = "1280".to_owned();
    let expected = phone_tray::settings::validate(Settings {
        phone: phone_tray::model::DisplaySize {
            width: 720,
            height: 1280,
            dpi: DEFAULT_SETTINGS.phone.dpi,
        },
        ..*current.get()
    })
    .expect("reference settings must validate");
    assert_eq!(parse_and_validate(&draft), Ok(expected));
}

#[test]
fn surrounding_whitespace_is_trimmed() {
    let d = good_draft(|d| d.dpi = "  320\t".to_owned());
    assert_eq!(parse_and_validate(&d).unwrap().get().phone.dpi, 320);
}

#[test]
fn every_out_of_range_field_is_reported_in_plain_words() {
    let d = good_draft(|d| {
        d.max_fps = "500".to_owned();
        d.tablet_dpi = "1".to_owned();
    });
    let errors = parse_and_validate(&d).unwrap_err();
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].field(), SettingsField::MaxFps);
    let text = phone_tray::picker::settings_form::describe_errors(&errors);
    assert!(
        text.contains("Frame rate limit must be between 1 and 120 (got 500)"),
        "{text}"
    );
    assert!(
        text.contains("Tablet density (DPI) must be between 72 and 640"),
        "{text}"
    );
    assert!(!text.contains("MaxFps") && !text.contains('{'), "{text}");
}

#[test]
fn range_errors_are_reported_alongside_unreadable_fields() {
    let d = good_draft(|d| {
        d.width = "abc".to_owned();
        d.max_fps = "500".to_owned();
    });
    let errors = parse_and_validate(&d).unwrap_err();
    let fields: Vec<_> = errors.iter().map(|e| e.field()).collect();
    assert_eq!(fields, [SettingsField::Width, SettingsField::MaxFps]);
}
