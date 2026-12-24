//! Tests for `phone_tray::settings` validation and identifier validators.

use phone_tray::model::{
    Settings, SettingsError, SettingsField, BITRATE_MBPS_MAX, BITRATE_MBPS_MIN, DEFAULT_SETTINGS,
    DPI_MAX, DPI_MIN, FPS_MAX, FPS_MIN, HEIGHT_MAX, HEIGHT_MIN, WIDTH_MAX, WIDTH_MIN,
};
use phone_tray::settings::{is_valid_package, is_valid_serial, sanitize_display_text, validate};

fn with_width(mut s: Settings, v: u32) -> Settings {
    s.phone.width = v;
    s
}
fn with_height(mut s: Settings, v: u32) -> Settings {
    s.phone.height = v;
    s
}
fn with_dpi(mut s: Settings, v: u32) -> Settings {
    s.phone.dpi = v;
    s
}
fn with_fps(mut s: Settings, v: u32) -> Settings {
    s.max_fps = v;
    s
}
fn with_bitrate(mut s: Settings, v: u32) -> Settings {
    s.bitrate_mbps = v;
    s
}

/// (field, min, max, setter)
type FieldSpec = (SettingsField, u32, u32, fn(Settings, u32) -> Settings);

fn all_fields() -> Vec<FieldSpec> {
    vec![
        (SettingsField::Width, WIDTH_MIN, WIDTH_MAX, with_width as _),
        (
            SettingsField::Height,
            HEIGHT_MIN,
            HEIGHT_MAX,
            with_height as _,
        ),
        (SettingsField::Dpi, DPI_MIN, DPI_MAX, with_dpi as _),
        (SettingsField::MaxFps, FPS_MIN, FPS_MAX, with_fps as _),
        (
            SettingsField::BitrateMbps,
            BITRATE_MBPS_MIN,
            BITRATE_MBPS_MAX,
            with_bitrate as _,
        ),
    ]
}

#[test]
fn defaults_are_valid() {
    let valid = validate(DEFAULT_SETTINGS).expect("defaults must validate");
    assert_eq!(valid.get(), &DEFAULT_SETTINGS);
}

#[test]
fn boundaries_inclusive_each_field() {
    for (_field, min, max, set) in all_fields() {
        let at_min = set(DEFAULT_SETTINGS, min);
        assert!(validate(at_min).is_ok(), "min boundary must be valid");
        let at_max = set(DEFAULT_SETTINGS, max);
        assert!(validate(at_max).is_ok(), "max boundary must be valid");
    }
}

#[test]
fn out_of_range_rejected_each_field() {
    for (field, min, max, set) in all_fields() {
        for bad in [0u32, min - 1, max + 1, u32::MAX] {
            // Skip cases where the "bad" value is actually in range
            // (only happens if min == 0, which is not the case here).
            if bad >= min && bad <= max {
                continue;
            }
            let s = set(DEFAULT_SETTINGS, bad);
            match validate(s) {
                Err(SettingsError::OutOfRange {
                    field: f,
                    value,
                    min: emin,
                    max: emax,
                }) => {
                    assert_eq!(f, field, "wrong field reported for {bad}");
                    assert_eq!(value, bad);
                    assert_eq!(emin, min);
                    assert_eq!(emax, max);
                }
                other => panic!("expected OutOfRange for {field:?}={bad}, got {other:?}"),
            }
        }
    }
}

#[test]
fn first_failure_order() {
    // Every field invalid at once; width must be reported first.
    let s = Settings {
        phone: phone_tray::model::DisplaySize {
            width: 0,
            height: 0,
            dpi: 0,
        },
        max_fps: 0,
        bitrate_mbps: 0,
        ..DEFAULT_SETTINGS
    };
    match validate(s) {
        Err(SettingsError::OutOfRange { field, .. }) => {
            assert_eq!(field, SettingsField::Width);
        }
        other => panic!("expected width error first, got {other:?}"),
    }

    // Width valid, height invalid, dpi invalid => height reported.
    let s = Settings {
        phone: phone_tray::model::DisplaySize {
            width: WIDTH_MIN,
            height: 0,
            dpi: 0,
        },
        ..DEFAULT_SETTINGS
    };
    match validate(s) {
        Err(SettingsError::OutOfRange { field, .. }) => {
            assert_eq!(field, SettingsField::Height);
        }
        other => panic!("expected height error, got {other:?}"),
    }

    // Width/height/dpi valid, max_fps invalid, bitrate invalid => max_fps reported.
    let s = Settings {
        max_fps: 0,
        bitrate_mbps: 0,
        ..DEFAULT_SETTINGS
    };
    match validate(s) {
        Err(SettingsError::OutOfRange { field, .. }) => {
            assert_eq!(field, SettingsField::MaxFps);
        }
        other => panic!("expected max_fps error, got {other:?}"),
    }
}

#[test]
fn serial_validation() {
    // Accepted
    assert!(is_valid_serial("emulator-5554"));
    assert!(is_valid_serial("192.168.1.5:5555"));
    assert!(is_valid_serial("ABC.def_1"));

    // Rejected
    assert!(!is_valid_serial(""));
    assert!(!is_valid_serial("-s"));
    assert!(!is_valid_serial("a b"));
    assert!(!is_valid_serial("a;b"));
    assert!(!is_valid_serial("$(x)"));
    assert!(!is_valid_serial("café"));
    assert!(!is_valid_serial(&"a".repeat(129)));
}

#[test]
fn package_validation() {
    // Accepted
    assert!(is_valid_package("com.google.android.calculator"));

    // Rejected
    assert!(!is_valid_package("calc"));
    assert!(!is_valid_package("+com.x.y"));
    assert!(!is_valid_package("?calc"));
    assert!(!is_valid_package("com..x"));
    assert!(!is_valid_package("com.1x"));
    assert!(!is_valid_package("com.x/y"));
    assert!(!is_valid_package("--no-cleanup"));
    assert!(!is_valid_package(&"a".repeat(256)));
}

#[test]
fn sanitize_strips_control_and_truncates_unicode() {
    // Control chars removed, surrounding whitespace trimmed.
    assert_eq!(sanitize_display_text("  a\tb\nc  ", 100), "abc");
    assert_eq!(sanitize_display_text("\0\u{7}text\r", 100), "text");
    // Bidi overrides/isolates/marks cannot reorder a label.
    assert_eq!(
        sanitize_display_text("\u{202E}gpj.exe\u{202C} \u{2066}x\u{2069}\u{200F}", 100),
        "gpj.exe x"
    );
    // Ordinary right-to-left text is kept.
    assert_eq!(
        sanitize_display_text("\u{05E9}\u{05DC}\u{05D5}\u{05DD}", 100),
        "\u{05E9}\u{05DC}\u{05D5}\u{05DD}"
    );

    // Truncation counts characters, not bytes (multibyte safe).
    let out = sanitize_display_text("áéíóú", 3);
    assert_eq!(out, "áéí");
    assert_eq!(out.chars().count(), 3);

    // Emoji counted as single chars.
    let out = sanitize_display_text("😀😀😀😀", 2);
    assert_eq!(out.chars().count(), 2);
    assert_eq!(out, "😀😀");
}

#[test]
fn max_apps_per_phone_range() {
    use phone_tray::model::{APPS_PER_PHONE_MAX, APPS_PER_PHONE_MIN};
    for ok in [APPS_PER_PHONE_MIN, 3, APPS_PER_PHONE_MAX] {
        let s = Settings {
            max_apps_per_phone: ok,
            ..DEFAULT_SETTINGS
        };
        assert!(validate(s).is_ok(), "{ok} should be valid");
    }
    for bad in [0, APPS_PER_PHONE_MAX + 1] {
        let s = Settings {
            max_apps_per_phone: bad,
            ..DEFAULT_SETTINGS
        };
        match validate(s) {
            Err(SettingsError::OutOfRange { field, .. }) => {
                assert_eq!(field, SettingsField::MaxAppsPerPhone)
            }
            other => panic!("{bad} must be out of range, got {other:?}"),
        }
    }
}

#[test]
fn layout_sizes_are_range_checked() {
    let mut s = DEFAULT_SETTINGS;
    s.tablet.width = WIDTH_MAX + 1;
    match validate(s) {
        Err(SettingsError::OutOfRange { field, .. }) => {
            assert_eq!(field, SettingsField::TabletWidth)
        }
        other => panic!("expected tablet width error, got {other:?}"),
    }
    let mut s = DEFAULT_SETTINGS;
    s.desktop.dpi = DPI_MIN - 1;
    match validate(s) {
        Err(SettingsError::OutOfRange { field, .. }) => {
            assert_eq!(field, SettingsField::DesktopDpi)
        }
        other => panic!("expected desktop dpi error, got {other:?}"),
    }
}
