//! Settings persistence: flat TOML round-trip and corruption handling.
//!
//! Every test uses a unique temp directory under `std::env::temp_dir()`; none
//! of them touches the real `$HOME` or any real config location.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use phone_tray::model::{
    Codec, DisplaySize, ProfileKind, Settings, StorageWarning, ValidSettings, DEFAULT_SETTINGS,
    MAX_CONFIG_BYTES,
};
use phone_tray::settings::validate;
use phone_tray::storage::settings_store::{
    load_settings, save_settings, settings_from_toml, settings_to_toml,
};

#[path = "support/scratch.rs"]
mod scratch_guard;
use scratch_guard::Scratch;

/// Fresh scratch directory under the system temp dir, removed on drop.
fn scratch() -> Scratch {
    Scratch::new("settings_store")
}

fn config_path(dir: &Path) -> PathBuf {
    dir.join("config.toml")
}

fn valid(s: Settings) -> ValidSettings {
    validate(s).expect("settings should validate")
}

#[test]
fn toml_roundtrip() {
    let settings = Settings {
        phone: phone_tray::model::DisplaySize {
            width: 1280,
            height: 720,
            dpi: 240,
        },
        max_fps: 30,
        bitrate_mbps: 12,
        codec: Codec::H265,
        audio: true,
        max_apps_per_phone: 4,
        tablet: DisplaySize {
            width: 1600,
            height: 2560,
            dpi: 280,
        },
        desktop: DisplaySize {
            width: 2560,
            height: 1440,
            dpi: 200,
        },
        profile: ProfileKind::Tablet,
        scrcpy: phone_tray::model::ScrcpyOptions {
            flex_phone: true,
            flex_desktop: false,
            clipboard_sync: true,
            legacy_paste: true,
            wifi_max_fps: 24,
            wifi_bitrate_mbps: 3,
            wifi_buffer_ms: 120,
            fullscreen: true,
            always_on_top: true,
            borderless: true,
            render_fit: phone_tray::model::RenderFit::Stretched,
            aspect_lock: false,
            hide_system_bars: true,
            keyboard: phone_tray::model::InputMode::Physical,
            mouse: phone_tray::model::InputMode::Physical,
            gamepad: true,
            mouse_clicks: phone_tray::model::MouseClicks::App,
            typing: phone_tray::model::Typing::Keys,
            key_repeat: false,
            ..phone_tray::model::DEFAULT_SCRCPY_OPTIONS
        },
        check_for_updates: false,
    };

    let text = settings_to_toml(&settings);
    let parsed = settings_from_toml(&text).expect("round-trip should parse");
    assert_eq!(parsed, settings);

    // Defaults round-trip too.
    let default_text = settings_to_toml(&DEFAULT_SETTINGS);
    assert_eq!(settings_from_toml(&default_text).unwrap(), DEFAULT_SETTINGS);

    // Comments and blank lines are tolerated.
    let annotated = format!("# phone-tray config\n\n{default_text}\n# trailing\n");
    assert_eq!(settings_from_toml(&annotated).unwrap(), DEFAULT_SETTINGS);
}

#[test]
fn missing_file_defaults_no_warning() {
    let dir = scratch();
    let path = config_path(&dir);
    assert!(!path.exists());

    let loaded = load_settings(&path);
    assert!(loaded.warning.is_none());
    assert_eq!(loaded.value, valid(DEFAULT_SETTINGS));
    // Loading must not create the file.
    assert!(!path.exists());
}

#[test]
fn corrupt_file_preserved_with_warning() {
    let dir = scratch();
    let path = config_path(&dir);
    let original = b"this is not valid config at all\n";
    std::fs::write(&path, original).unwrap();

    let loaded = load_settings(&path);
    assert_eq!(loaded.value, valid(DEFAULT_SETTINGS));

    match loaded.warning {
        Some(StorageWarning::Corrupt {
            preserved_as: Some(preserved),
            ..
        }) => {
            // Original path is gone, preserved copy holds the original bytes.
            assert!(
                !path.exists(),
                "original corrupt file should be moved aside"
            );
            let kept = std::fs::read(&preserved).unwrap();
            assert_eq!(kept, original);
        }
        other => panic!("expected Corrupt warning with preserved path, got {other:?}"),
    }
}

#[test]
fn out_of_range_values_treated_corrupt() {
    let dir = scratch();
    let path = config_path(&dir);
    // Parses as a u32 but 99999 is outside the allowed width range.
    let text = "width = 99999\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
                bitrate_mbps = 8\ncodec = \"h264\"\naudio = false\n";
    std::fs::write(&path, text).unwrap();

    let loaded = load_settings(&path);
    assert_eq!(loaded.value, valid(DEFAULT_SETTINGS));
    assert!(
        matches!(loaded.warning, Some(StorageWarning::Corrupt { .. })),
        "out-of-range values must be treated as corrupt, got {:?}",
        loaded.warning
    );
    assert!(
        !path.exists(),
        "out-of-range file should be preserved aside"
    );
}

#[test]
fn unknown_duplicate_missing_keys_rejected() {
    // Unknown key.
    let unknown = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
                   bitrate_mbps = 8\ncodec = \"h264\"\naudio = false\nextra = 1\n";
    assert!(
        settings_from_toml(unknown).is_err(),
        "unknown key must fail"
    );

    // Duplicate key.
    let duplicate = "width = 1080\nwidth = 1081\nheight = 1920\ndpi = 420\n\
                     max_fps = 60\nbitrate_mbps = 8\ncodec = \"h264\"\naudio = false\n";
    assert!(
        settings_from_toml(duplicate).is_err(),
        "duplicate key must fail"
    );

    // Missing key (no audio).
    let missing = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
                   bitrate_mbps = 8\ncodec = \"h264\"\n";
    assert!(
        settings_from_toml(missing).is_err(),
        "missing key must fail"
    );

    // Bad value types.
    let bad_codec = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
                     bitrate_mbps = 8\ncodec = h264\naudio = false\n";
    assert!(
        settings_from_toml(bad_codec).is_err(),
        "unquoted codec must fail"
    );
    let bad_bool = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
                    bitrate_mbps = 8\ncodec = \"h264\"\naudio = yes\n";
    assert!(
        settings_from_toml(bad_bool).is_err(),
        "non-boolean audio must fail"
    );
    let bad_int = "width = wide\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
                   bitrate_mbps = 8\ncodec = \"h264\"\naudio = false\n";
    assert!(
        settings_from_toml(bad_int).is_err(),
        "non-integer width must fail"
    );

    // A fully valid document still parses.
    let ok = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
              bitrate_mbps = 8\ncodec = \"h265\"\naudio = true\n";
    let parsed = settings_from_toml(ok).unwrap();
    assert_eq!(parsed.codec, Codec::H265);
    assert!(parsed.audio);
}

#[test]
fn save_is_private() {
    let dir = scratch();
    let path = config_path(&dir);

    let settings = valid(Settings {
        codec: Codec::H265,
        audio: true,
        ..DEFAULT_SETTINGS
    });
    save_settings(&path, &settings).expect("save should succeed");

    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "config file must be private (0600)");

    // What was saved loads back identically.
    let loaded = load_settings(&path);
    assert!(loaded.warning.is_none());
    assert_eq!(loaded.value, settings);
}

#[test]
fn oversized_file_unreadable_untouched() {
    let dir = scratch();
    let path = config_path(&dir);

    let big = vec![b'#'; MAX_CONFIG_BYTES + 1];
    std::fs::write(&path, &big).unwrap();

    let loaded = load_settings(&path);
    assert_eq!(loaded.value, valid(DEFAULT_SETTINGS));
    assert!(
        matches!(loaded.warning, Some(StorageWarning::Unreadable { .. })),
        "oversized file must be Unreadable, got {:?}",
        loaded.warning
    );
    // File is left exactly where it was, with its original bytes.
    assert!(path.exists(), "oversized file must be left untouched");
    assert_eq!(std::fs::read(&path).unwrap(), big);
}

#[test]
fn config_from_older_version_without_app_limit_loads_with_default() {
    // Written before max_apps_per_phone existed: must not be treated as corrupt.
    let old = "width = 1280\nheight = 720\ndpi = 240\nmax_fps = 30\n\
               bitrate_mbps = 12\ncodec = \"h264\"\naudio = false\n";
    let parsed = settings_from_toml(old).expect("old config parses");
    assert_eq!(parsed.phone.width, 1280);
    assert_eq!(
        parsed.max_apps_per_phone,
        DEFAULT_SETTINGS.max_apps_per_phone
    );
    // A duplicate of the new key is still rejected.
    let dup = format!("{old}max_apps_per_phone = 2\nmax_apps_per_phone = 3\n");
    assert!(settings_from_toml(&dup).is_err());
    // And it round-trips once written.
    let written = settings_to_toml(&Settings {
        max_apps_per_phone: 5,
        ..parsed
    });
    assert_eq!(settings_from_toml(&written).unwrap().max_apps_per_phone, 5);
}

#[test]
fn layouts_default_when_absent_and_unknown_profile_is_rejected() {
    use phone_tray::model::ProfileKind;
    let old = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
               bitrate_mbps = 8\ncodec = \"h264\"\naudio = false\n";
    let parsed = settings_from_toml(old).expect("older config parses");
    assert_eq!(parsed.tablet, DEFAULT_SETTINGS.tablet);
    assert_eq!(parsed.desktop, DEFAULT_SETTINGS.desktop);
    assert_eq!(parsed.profile, ProfileKind::Phone);

    let partial = format!("{old}desktop_width = 2560\nprofile = \"desktop\"\n");
    let parsed = settings_from_toml(&partial).expect("partial layouts parse");
    assert_eq!(parsed.desktop.width, 2560);
    assert_eq!(parsed.desktop.height, DEFAULT_SETTINGS.desktop.height);
    assert_eq!(parsed.profile, ProfileKind::Desktop);

    assert!(settings_from_toml(&format!("{old}profile = \"watch\"\n")).is_err());
    assert!(settings_from_toml(&format!("{old}profile = desktop\n")).is_err());
    assert!(settings_from_toml(&format!("{old}tablet_dpi = 1\ntablet_dpi = 2\n")).is_err());
}

#[test]
fn update_checks_are_on_unless_turned_off() {
    let old = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\n\
               bitrate_mbps = 8\ncodec = \"h264\"\naudio = false\n";
    assert!(settings_from_toml(old).unwrap().check_for_updates);
    let off = settings_from_toml(&format!("{old}check_for_updates = false\n")).unwrap();
    assert!(!off.check_for_updates);
    assert_eq!(settings_from_toml(&settings_to_toml(&off)).unwrap(), off);
    for bad in ["check_for_updates = \"no\"\n", "check_for_update = false\n"] {
        assert!(settings_from_toml(&format!("{old}{bad}")).is_err(), "{bad}");
    }
}

mod scrcpy_keys {
    use super::*;
    use phone_tray::model::{InputMode, DEFAULT_SCRCPY_OPTIONS};

    const OLD: &str = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\nbitrate_mbps = 8\ncodec = \"h264\"\naudio = false\n";

    #[test]
    fn config_without_scrcpy_keys_uses_defaults() {
        let parsed = settings_from_toml(OLD).expect("old config loads");
        assert_eq!(parsed.scrcpy, DEFAULT_SCRCPY_OPTIONS);
    }

    #[test]
    fn some_scrcpy_keys_and_av1_parse() {
        let text = format!("{OLD}scrcpy_keyboard = \"physical\"\nscrcpy_wifi_buffer_ms = 0\n")
            .replace("\"h264\"", "\"av1\"");
        let parsed = settings_from_toml(&text).unwrap();
        assert_eq!(parsed.codec, Codec::Av1);
        assert_eq!(parsed.scrcpy.keyboard, InputMode::Physical);
        assert_eq!(parsed.scrcpy.wifi_buffer_ms, 0);
        assert_eq!(parsed.scrcpy.mouse, InputMode::Standard);
    }

    #[test]
    fn bad_scrcpy_keys_are_rejected() {
        for extra in [
            "scrcpy_keyboard = \"uhid\"\n",
            "scrcpy_keyboard = physical\n",
            "scrcpy_fullscreen = yes\n",
            "scrcpy_wifi_max_fps = -1\n",
            "scrcpy_unknown = true\n",
            "scrcpy_gamepad = true\nscrcpy_gamepad = false\n",
        ] {
            assert!(
                settings_from_toml(&format!("{OLD}{extra}")).is_err(),
                "{extra}"
            );
        }
    }

    #[test]
    fn out_of_range_wifi_values_are_invalid() {
        for extra in [
            "scrcpy_wifi_max_fps = 0\n",
            "scrcpy_wifi_bitrate_mbps = 51\n",
            "scrcpy_wifi_buffer_ms = 1001\n",
        ] {
            let parsed = settings_from_toml(&format!("{OLD}{extra}")).unwrap();
            assert!(phone_tray::settings::validate(parsed).is_err(), "{extra}");
        }
    }
}

/// Files written by earlier versions (hand-written flat format) must keep
/// loading after the switch to the `toml` crate, and the same rules apply.
mod compatibility {
    use super::*;
    use phone_tray::model::{InputMode, MouseClicks, ProfileKind, RenderFit, Typing};

    /// Byte-for-byte what the previous writer produced, plus a comment and
    /// blank lines a user might add.
    const WRITTEN_BY_PREVIOUS_VERSION: &str = "# my phone settings\n\
        width = 1080\nheight = 2400\ndpi = 420\nmax_fps = 60\nbitrate_mbps = 12\n\
        codec = \"av1\"\naudio = true\nmax_apps_per_phone = 4\n\n\
        tablet_width = 2560\ntablet_height = 1600\ntablet_dpi = 320\n\
        desktop_width = 1920\ndesktop_height = 1080\ndesktop_dpi = 160\n\
        profile = \"desktop\"\n\
        scrcpy_flex_phone = false\nscrcpy_flex_tablet = true\nscrcpy_flex_desktop = true\n\
        scrcpy_clipboard_sync = true\nscrcpy_legacy_paste = false\nscrcpy_fullscreen = false\n\
        scrcpy_always_on_top = true\nscrcpy_borderless = false\nscrcpy_aspect_lock = true\n\
        scrcpy_hide_system_bars = false\nscrcpy_gamepad = true\nscrcpy_key_repeat = true\n\
        scrcpy_wifi_max_fps = 30\nscrcpy_wifi_bitrate_mbps = 8\nscrcpy_wifi_buffer_ms = 50\n\
        scrcpy_render_fit = \"letterbox\"\nscrcpy_keyboard = \"physical\"\n\
        scrcpy_mouse = \"standard\"\nscrcpy_mouse_clicks = \"app\"\nscrcpy_typing = \"keys\"\n";

    #[test]
    fn previous_version_file_loads_unchanged() {
        let s = settings_from_toml(WRITTEN_BY_PREVIOUS_VERSION).expect("loads");
        assert_eq!(
            (s.phone.width, s.phone.height, s.phone.dpi),
            (1080, 2400, 420)
        );
        assert_eq!((s.max_fps, s.bitrate_mbps), (60, 12));
        assert_eq!(s.codec, Codec::Av1);
        assert!(s.audio);
        assert_eq!(s.max_apps_per_phone, 4);
        assert_eq!(s.profile, ProfileKind::Desktop);
        let o = s.scrcpy;
        assert!(o.clipboard_sync && o.always_on_top && o.gamepad);
        assert_eq!(o.render_fit, RenderFit::Letterbox);
        assert_eq!(o.keyboard, InputMode::Physical);
        assert_eq!(o.mouse_clicks, MouseClicks::App);
        assert_eq!(o.typing, Typing::Keys);
        // Writing it back and reading again gives the same settings.
        assert_eq!(settings_from_toml(&settings_to_toml(&s)).unwrap(), s);
    }

    #[test]
    fn written_file_is_flat_key_value_lines() {
        let text = settings_to_toml(&DEFAULT_SETTINGS);
        for line in text.lines() {
            assert!(
                line.contains(" = ") && !line.starts_with('['),
                "not a flat key = value line: {line}"
            );
        }
        assert!(text.contains("codec = \"h264\"\n"));
        assert!(text.contains("audio = false\n"));
        assert!(text.contains("scrcpy_typing = \"auto\"\n"));
        assert_eq!(text.lines().count(), 38, "every key written");
    }

    #[test]
    fn same_rejection_rules() {
        let base = "width = 1080\nheight = 1920\ndpi = 420\nmax_fps = 60\nbitrate_mbps = 8\n\
                    codec = \"h264\"\naudio = false\n";
        assert!(settings_from_toml(base).is_ok());
        for (why, text) in [
            ("negative number", base.replace("dpi = 420", "dpi = -420")),
            ("decimal number", base.replace("dpi = 420", "dpi = 420.5")),
            ("quoted number", base.replace("dpi = 420", "dpi = \"420\"")),
            (
                "number too big",
                base.replace("dpi = 420", "dpi = 4294967296"),
            ),
            (
                "quoted bool",
                base.replace("audio = false", "audio = \"false\""),
            ),
            ("unknown codec", base.replace("\"h264\"", "\"vp9\"")),
            ("upper-case codec", base.replace("\"h264\"", "\"H264\"")),
            ("section header", format!("{base}[extra]\nx = 1\n")),
            ("missing required key", base.replace("max_fps = 60\n", "")),
            (
                "duplicate optional key",
                format!("{base}profile = \"phone\"\nprofile = \"tablet\"\n"),
            ),
            ("unknown key", format!("{base}colour = \"red\"\n")),
            ("not key = value", format!("{base}just words\n")),
        ] {
            assert!(settings_from_toml(&text).is_err(), "{why} must be rejected");
        }
    }
}
