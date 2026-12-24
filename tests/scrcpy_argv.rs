//! Tests for `phone_tray::stream::build_scrcpy_args` / `scrcpy_command`:
//! exact, safe, prohibited-flag-free scrcpy argv construction.

use std::path::Path;

use phone_tray::model::{
    ArgvError, Codec, LaunchTarget, ProfileKind, Settings, DEFAULT_SETTINGS,
    PROHIBITED_SCRCPY_FLAGS, REQUIRED_SCRCPY_FLAGS,
};
use phone_tray::settings::validate;
use phone_tray::stream::{build_scrcpy_args, scrcpy_command};

fn target(serial: &str, package: &str, phone: &str, label: &str) -> LaunchTarget {
    LaunchTarget {
        serial: serial.to_string(),
        package: package.to_string(),
        phone_name: phone.to_string(),
        app_label: label.to_string(),
        profile: ProfileKind::Phone,
        history_key: serial.to_string(),
        turn_screen_off: false,
    }
}

fn default_target() -> LaunchTarget {
    target(
        "ABC123",
        "com.google.android.calculator",
        "Pixel",
        "Calculator",
    )
}

#[test]
fn exact_default_argv() {
    let settings = validate(DEFAULT_SETTINGS).expect("defaults are valid");
    let args = build_scrcpy_args(&settings, &default_target()).expect("valid argv");

    let expected: Vec<String> = vec![
        "--serial".to_string(),
        "ABC123".to_string(),
        "--new-display=1080x1920/420".to_string(),
        "--start-app=com.google.android.calculator".to_string(),
        "--max-fps=60".to_string(),
        "--video-bit-rate=8M".to_string(),
        "--video-codec=h264".to_string(),
        "--no-power-on".to_string(),
        "--no-clipboard-autosync".to_string(),
        "--display-ime-policy=local".to_string(),
        "--window-title=Pixel — Calculator".to_string(),
        "--no-audio".to_string(),
        "--keep-active".to_string(),
    ];
    assert_eq!(args, expected);
}

#[test]
fn audio_on_omits_no_audio() {
    let mut s = DEFAULT_SETTINGS;
    s.audio = true;
    let settings = validate(s).expect("valid");
    let args = build_scrcpy_args(&settings, &default_target()).expect("valid argv");
    assert!(
        !args.iter().any(|a| a == "--no-audio"),
        "audio on must omit --no-audio: {args:?}"
    );

    // Audio off keeps it.
    let off = validate(DEFAULT_SETTINGS).expect("valid");
    let off_args = build_scrcpy_args(&off, &default_target()).expect("valid argv");
    assert!(off_args.iter().any(|a| a == "--no-audio"));
}

#[test]
fn h265_codec_value() {
    let mut s = DEFAULT_SETTINGS;
    s.codec = Codec::H265;
    let settings = validate(s).expect("valid");
    let args = build_scrcpy_args(&settings, &default_target()).expect("valid argv");
    assert!(args.iter().any(|a| a == "--video-codec=h265"), "{args:?}");
    assert!(!args.iter().any(|a| a == "--video-codec=h264"));
}

#[test]
fn custom_values_reflected() {
    let s = Settings {
        phone: phone_tray::model::DisplaySize {
            width: 1440,
            height: 3120,
            dpi: 560,
        },
        max_fps: 90,
        bitrate_mbps: 25,
        codec: Codec::H265,
        audio: true,
        max_apps_per_phone: 2,
        ..DEFAULT_SETTINGS
    };
    let settings = validate(s).expect("valid");
    let args = build_scrcpy_args(
        &settings,
        &target("DEV_01:5", "org.example.app", "Phone", "App"),
    )
    .expect("valid argv");

    assert!(
        args.iter().any(|a| a == "--new-display=1440x3120/560"),
        "{args:?}"
    );
    assert!(args.iter().any(|a| a == "--max-fps=90"));
    assert!(args.iter().any(|a| a == "--video-bit-rate=25M"));
    assert!(args.iter().any(|a| a == "--video-codec=h265"));
    assert!(args.iter().any(|a| a == "--start-app=org.example.app"));
    assert_eq!(args[1], "DEV_01:5");
    assert!(!args.iter().any(|a| a == "--no-audio"));
}

#[test]
fn invalid_serial_rejected() {
    let settings = validate(DEFAULT_SETTINGS).expect("valid");
    for bad in ["-x", "a b", ";rm"] {
        let t = target(bad, "com.google.android.calculator", "P", "A");
        assert_eq!(
            build_scrcpy_args(&settings, &t),
            Err(ArgvError::InvalidSerial),
            "serial {bad:?} must be rejected"
        );
    }
}

#[test]
fn invalid_package_rejected() {
    let settings = validate(DEFAULT_SETTINGS).expect("valid");
    for bad in ["+com.a.b", "?calc", "a b"] {
        let t = target("ABC123", bad, "P", "A");
        assert_eq!(
            build_scrcpy_args(&settings, &t),
            Err(ArgvError::InvalidPackage),
            "package {bad:?} must be rejected"
        );
    }
}

#[test]
fn hostile_title_single_literal_arg() {
    let settings = validate(DEFAULT_SETTINGS).expect("valid");
    let t = target(
        "ABC123",
        "com.google.android.calculator",
        "$(rm -rf ~)\n--no-cleanup",
        "App",
    );
    let args = build_scrcpy_args(&settings, &t).expect("valid argv");

    let titles: Vec<&String> = args
        .iter()
        .filter(|a| a.starts_with("--window-title="))
        .collect();
    assert_eq!(
        titles.len(),
        1,
        "exactly one --window-title element: {args:?}"
    );
    assert!(
        !titles[0].contains('\n'),
        "no newline in the title: {:?}",
        titles[0]
    );
    // The injected newline must not have become a standalone argument.
    assert!(
        !args.iter().any(|a| a == "--no-cleanup"),
        "no standalone --no-cleanup: {args:?}"
    );
}

#[test]
fn never_prohibited_always_required() {
    for codec in [Codec::H264, Codec::H265] {
        for audio in [true, false] {
            let mut s = DEFAULT_SETTINGS;
            s.codec = codec;
            s.audio = audio;
            let settings = validate(s).expect("valid");
            let args = build_scrcpy_args(&settings, &default_target()).expect("valid argv");

            for arg in &args {
                for prohibited in PROHIBITED_SCRCPY_FLAGS {
                    assert!(
                        !arg.starts_with(prohibited),
                        "prohibited flag {prohibited:?} present in {arg:?} (codec {codec:?}, audio {audio})"
                    );
                }
            }
            for required in REQUIRED_SCRCPY_FLAGS {
                assert!(
                    args.iter().any(|a| a == required),
                    "required flag {required:?} missing (codec {codec:?}, audio {audio}): {args:?}"
                );
            }
            assert!(
                args.iter().any(|a| a.starts_with("--new-display=")),
                "--new-display= present: {args:?}"
            );
            assert!(
                args.iter().any(|a| a.starts_with("--start-app=")),
                "--start-app= present: {args:?}"
            );
        }
    }
}

#[test]
fn scrcpy_command_sets_program() {
    let settings = validate(DEFAULT_SETTINGS).expect("valid");
    let program = Path::new("/usr/bin/scrcpy");
    let spec = scrcpy_command(program, &settings, &default_target()).expect("valid spec");
    assert_eq!(spec.program, program.to_path_buf());
    assert_eq!(
        spec.args,
        build_scrcpy_args(&settings, &default_target()).expect("valid argv")
    );
}

/// The startup capability check and the argv builder must agree. Every option
/// the builder can emit is required at startup, and every required option is
/// actually emitted by some settings combination.
#[test]
fn capability_flags_match_generated_argv() {
    use phone_tray::model::SCRCPY_CAPABILITY_FLAGS;
    use std::collections::BTreeSet;

    let mut emitted = BTreeSet::new();
    for audio in [false, true] {
        let mut s = DEFAULT_SETTINGS;
        s.audio = audio;
        let settings = validate(s).expect("valid settings");
        let args = build_scrcpy_args(
            &settings,
            &target("ABC123", "com.example.app", "Pixel", "Example"),
        )
        .expect("argv");
        for arg in args.iter().filter(|a| a.starts_with("--")) {
            emitted.insert(arg.split('=').next().unwrap().to_string());
        }
    }
    // Options from the scrcpy section are checked per launch, not at startup.
    for optional in phone_tray::model::SCRCPY_OPTIONAL_FLAGS {
        emitted.remove(*optional);
    }
    let required: BTreeSet<String> = SCRCPY_CAPABILITY_FLAGS
        .iter()
        .map(|f| f.to_string())
        .collect();
    assert_eq!(emitted, required);
}

#[test]
fn profile_selects_the_virtual_display_size() {
    let settings = validate(DEFAULT_SETTINGS).expect("defaults are valid");
    for (profile, expected) in [
        (ProfileKind::Phone, "--new-display=1080x1920/420"),
        (ProfileKind::Tablet, "--new-display=2560x1600/320"),
        (ProfileKind::Desktop, "--new-display=1920x1080/160"),
    ] {
        let mut t = default_target();
        t.profile = profile;
        let args = build_scrcpy_args(&settings, &t).expect("argv");
        assert_eq!(args[2], expected, "{profile:?}");
    }
}

/// The "scrcpy" section of Settings.
mod scrcpy_options {
    use super::*;
    use phone_tray::model::{
        InputMode, MouseClicks, RenderFit, ScrcpyOptions, Typing, DEFAULT_SCRCPY_OPTIONS,
        SCRCPY_OPTIONAL_FLAGS,
    };
    use phone_tray::stream::scrcpy_option_args;
    use std::collections::BTreeSet;

    fn args_with(o: ScrcpyOptions, t: &LaunchTarget) -> Vec<String> {
        let settings = validate(Settings {
            scrcpy: o,
            ..DEFAULT_SETTINGS
        })
        .expect("valid");
        build_scrcpy_args(&settings, t).expect("argv")
    }

    fn all_on() -> ScrcpyOptions {
        ScrcpyOptions {
            flex_phone: true,
            clipboard_sync: true,
            legacy_paste: true,
            fullscreen: true,
            always_on_top: true,
            borderless: true,
            render_fit: RenderFit::Stretched,
            aspect_lock: false,
            hide_system_bars: true,
            keyboard: InputMode::Physical,
            mouse: InputMode::Physical,
            gamepad: true,
            typing: Typing::Keys,
            key_repeat: false,
            ..DEFAULT_SCRCPY_OPTIONS
        }
    }

    #[test]
    fn defaults_resize_tablet_and_desktop_only() {
        for (profile, flex) in [
            (ProfileKind::Phone, false),
            (ProfileKind::Tablet, true),
            (ProfileKind::Desktop, true),
        ] {
            let mut t = default_target();
            t.profile = profile;
            let args = args_with(DEFAULT_SCRCPY_OPTIONS, &t);
            assert_eq!(
                args.contains(&"--flex-display".to_string()),
                flex,
                "{profile:?}"
            );
            // The app display stays awake when the phone sleeps, by default.
            assert!(args.contains(&"--keep-active".to_string()));
            // The screen is switched off by Phone Tray, not scrcpy, unless
            // the launch asks for scrcpy's option (older Android).
            assert!(!args.contains(&"--turn-screen-off".to_string()));
            // Nothing else is added by default.
            assert_eq!(args.len(), 13 + usize::from(flex), "{profile:?}: {args:?}");
        }
    }

    #[test]
    fn every_option_maps_to_its_flag_in_order() {
        let mut t = default_target();
        t.serial = "192.168.1.42:37389".into();
        t.turn_screen_off = true;
        let args = args_with(all_on(), &t);
        let tail: Vec<&str> = args[args.len() - 17..].iter().map(String::as_str).collect();
        assert_eq!(
            tail,
            [
                "--flex-display",
                "--keep-active",
                "--turn-screen-off",
                "--legacy-paste",
                "--video-buffer=50",
                "--fullscreen",
                "--always-on-top",
                "--window-borderless",
                "--render-fit=stretched",
                "--no-window-aspect-ratio-lock",
                "--no-vd-system-decorations",
                "--keyboard=uhid",
                "--mouse=uhid",
                "--gamepad=uhid",
                "--mouse-bind=bhsn:++++",
                "--raw-key-events",
                "--no-key-repeat",
            ]
        );
        // Clipboard sync is on, so the default no-sync flag is gone.
        assert!(!args.contains(&"--no-clipboard-autosync".to_string()));
    }

    #[test]
    fn clipboard_sync_drops_the_no_autosync_flag_and_gates_legacy_paste() {
        let t = default_target();
        let off = args_with(
            ScrcpyOptions {
                legacy_paste: true,
                ..DEFAULT_SCRCPY_OPTIONS
            },
            &t,
        );
        assert!(off.contains(&"--no-clipboard-autosync".to_string()));
        assert!(
            !off.contains(&"--legacy-paste".to_string()),
            "paste needs sync"
        );
        let on = args_with(
            ScrcpyOptions {
                clipboard_sync: true,
                ..DEFAULT_SCRCPY_OPTIONS
            },
            &t,
        );
        assert!(!on.contains(&"--no-clipboard-autosync".to_string()));
    }

    #[test]
    fn wifi_uses_its_own_quality_and_buffer() {
        let o = ScrcpyOptions {
            wifi_max_fps: 24,
            wifi_bitrate_mbps: 3,
            wifi_buffer_ms: 80,
            ..DEFAULT_SCRCPY_OPTIONS
        };
        let usb = args_with(o, &default_target());
        assert!(usb.contains(&"--max-fps=60".to_string()));
        assert!(usb.contains(&"--video-bit-rate=8M".to_string()));
        assert!(!usb.iter().any(|a| a.starts_with("--video-buffer")));
        for serial in ["192.168.1.42:37389", "adb-X._adb-tls-connect._tcp"] {
            let mut t = default_target();
            t.serial = serial.into();
            let wifi = args_with(o, &t);
            assert!(wifi.contains(&"--max-fps=24".to_string()), "{serial}");
            assert!(
                wifi.contains(&"--video-bit-rate=3M".to_string()),
                "{serial}"
            );
            assert!(wifi.contains(&"--video-buffer=80".to_string()), "{serial}");
        }
        let mut t = default_target();
        t.serial = "192.168.1.42:37389".into();
        let no_buffer = args_with(
            ScrcpyOptions {
                wifi_buffer_ms: 0,
                ..o
            },
            &t,
        );
        assert!(!no_buffer.iter().any(|a| a.starts_with("--video-buffer")));
    }

    #[test]
    fn mouse_bindings_are_only_passed_when_they_differ_from_scrcpy_default() {
        let t = default_target();
        for (mouse, clicks, expected) in [
            (InputMode::Standard, MouseClicks::Shortcuts, None),
            (
                InputMode::Standard,
                MouseClicks::App,
                Some("--mouse-bind=++++:bhsn"),
            ),
            (InputMode::Physical, MouseClicks::App, None),
            (
                InputMode::Physical,
                MouseClicks::Shortcuts,
                Some("--mouse-bind=bhsn:++++"),
            ),
        ] {
            let o = ScrcpyOptions {
                mouse,
                mouse_clicks: clicks,
                ..DEFAULT_SCRCPY_OPTIONS
            };
            let bind = scrcpy_option_args(&o, &t, false)
                .into_iter()
                .find(|a| a.starts_with("--mouse-bind"));
            assert_eq!(bind.as_deref(), expected, "{mouse:?} {clicks:?}");
        }
    }

    #[test]
    fn typing_and_key_repeat() {
        let t = default_target();
        for (typing, flag) in [
            (Typing::Auto, None),
            (Typing::Text, Some("--prefer-text")),
            (Typing::Keys, Some("--raw-key-events")),
        ] {
            let args = scrcpy_option_args(
                &ScrcpyOptions {
                    typing,
                    key_repeat: false,
                    keep_awake: false,
                    screen_off: false,
                    ..DEFAULT_SCRCPY_OPTIONS
                },
                &t,
                false,
            );
            let expected: Vec<&str> = flag.into_iter().chain(["--no-key-repeat"]).collect();
            assert_eq!(args, expected, "{typing:?}");
        }
    }

    #[test]
    fn av1_codec() {
        let settings = validate(Settings {
            codec: Codec::Av1,
            ..DEFAULT_SETTINGS
        })
        .unwrap();
        let args = build_scrcpy_args(&settings, &default_target()).unwrap();
        assert!(args.contains(&"--video-codec=av1".to_string()));
    }

    /// Every option the scrcpy section can emit is listed as optional (so a
    /// missing one is named at launch), and none is prohibited.
    #[test]
    fn optional_flags_match_the_options() {
        let mut emitted = BTreeSet::new();
        let variants = [
            all_on(),
            ScrcpyOptions {
                typing: Typing::Text,
                key_repeat: false,
                render_fit: RenderFit::Letterbox,
                ..all_on()
            },
            ScrcpyOptions {
                render_fit: RenderFit::Unscaled,
                mouse: InputMode::Standard,
                mouse_clicks: MouseClicks::App,
                ..all_on()
            },
        ];
        for o in variants {
            for profile in ProfileKind::ALL {
                let mut t = default_target();
                t.profile = profile;
                t.turn_screen_off = true;
                for arg in scrcpy_option_args(&o, &t, true) {
                    for prohibited in PROHIBITED_SCRCPY_FLAGS {
                        assert!(!arg.starts_with(prohibited), "{arg}");
                    }
                    emitted.insert(arg.split('=').next().unwrap().to_string());
                }
            }
        }
        let optional: BTreeSet<String> = SCRCPY_OPTIONAL_FLAGS
            .iter()
            .map(|f| f.to_string())
            .collect();
        assert_eq!(emitted, optional);
    }
}

#[test]
fn power_and_recording_flags_are_prohibited_and_never_generated() {
    for flag in [
        "--power-off-on-close",
        "--stay-awake",
        "--tcpip",
        "--record",
    ] {
        assert!(PROHIBITED_SCRCPY_FLAGS.contains(&flag), "{flag}");
    }
    let settings = validate(DEFAULT_SETTINGS).expect("valid");
    let args = build_scrcpy_args(&settings, &default_target()).expect("valid argv");
    for arg in &args {
        for flag in [
            "--power-off-on-close",
            "--stay-awake",
            "--tcpip",
            "--record",
        ] {
            assert!(!arg.starts_with(flag), "{arg}");
        }
    }
}
