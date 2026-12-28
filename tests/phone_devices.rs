//! Tests for phone discovery parsing, selection, labels, and the poll gate.

use std::time::{Duration, Instant};

use phone_tray::model::{DeviceState, PhoneError, DISCOVERY_INTERVAL, DISCOVERY_MAX_BACKOFF};
use phone_tray::phone::{
    adb_current_user_args, adb_devices_args, device_labels, parse_current_user, parse_devices,
    reconcile_selection, PollGate, Selection,
};

const HEADER: &str = "List of devices attached";

#[test]
fn no_devices() {
    let out = format!("{HEADER}\n");
    assert!(parse_devices(&out).is_empty());
    // With nothing discovered there is no selection to make.
    assert_eq!(reconcile_selection(&[], None), Selection::None);
}

#[test]
fn one_authorized_preselected() {
    let out = format!(
        "{HEADER}\n\
         ABC123 device usb:1-1 product:x model:Pixel_11_Pro device:y transport_id:3\n"
    );
    let devices = parse_devices(&out);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].serial, "ABC123");
    assert_eq!(devices[0].state, DeviceState::Authorized);
    assert_eq!(devices[0].model.as_deref(), Some("Pixel_11_Pro"));
    assert_eq!(devices[0].product.as_deref(), Some("x"));
    assert_eq!(devices[0].device.as_deref(), Some("y"));
    assert_eq!(devices[0].transport_id.as_deref(), Some("3"));

    // Exactly one authorized device and no current selection -> auto select.
    assert_eq!(
        reconcile_selection(&devices, None),
        Selection::Selected("ABC123".to_string())
    );
}

#[test]
fn multiple_require_explicit_selection() {
    let out = format!(
        "{HEADER}\n\
         ABC123 device usb:1-1 product:x model:Pixel_11_Pro device:y transport_id:3\n\
         DEF456 device usb:1-2 product:z model:Galaxy_S24 device:w transport_id:4\n"
    );
    let devices = parse_devices(&out);
    assert_eq!(devices.len(), 2);
    // Two authorized devices -> no auto selection.
    assert_eq!(reconcile_selection(&devices, None), Selection::None);
}

#[test]
fn unauthorized_offline_parsed_not_autoselected() {
    let out = format!(
        "{HEADER}\n\
         ABC123 unauthorized usb:1-1 transport_id:1\n\
         DEF456 offline usb:1-2 transport_id:2\n"
    );
    let devices = parse_devices(&out);
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].state, DeviceState::Unauthorized);
    assert_eq!(devices[1].state, DeviceState::Offline);
    // Unauthorized/offline devices expose no model.
    assert!(devices[0].model.is_none());
    // Never auto-select a non-authorized device.
    assert_eq!(reconcile_selection(&devices, None), Selection::None);
}

#[test]
fn selected_disconnected_never_switches() {
    let out = format!(
        "{HEADER}\n\
         DEF456 device usb:1-2 product:z model:Galaxy_S24 device:w transport_id:4\n"
    );
    let devices = parse_devices(&out);
    // Previously selected ABC123 is gone; must report Lost, not switch to DEF456.
    assert_eq!(
        reconcile_selection(&devices, Some("ABC123")),
        Selection::Lost("ABC123".to_string())
    );
    // A still-present selection stays selected.
    assert_eq!(
        reconcile_selection(&devices, Some("DEF456")),
        Selection::Selected("DEF456".to_string())
    );
}

#[test]
fn header_and_daemon_noise_ignored() {
    let out = format!(
        "* daemon not running; starting now at tcp:5037\n\
         * daemon started successfully\n\
         {HEADER}\n\
         \n\
         ABC123 device usb:1-1 product:x model:Pixel_11_Pro device:y transport_id:3\n"
    );
    let devices = parse_devices(&out);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].serial, "ABC123");
}

#[test]
fn invalid_serial_lines_skipped() {
    let out = format!(
        "{HEADER}\n\
         -bad device usb:1-1 transport_id:1\n\
         bad/serial device usb:1-2 transport_id:2\n\
         ABC123 device usb:1-3 model:Pixel_11_Pro transport_id:3\n"
    );
    let devices = parse_devices(&out);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].serial, "ABC123");
}

#[test]
fn duplicate_serials_first_wins() {
    let out = format!(
        "{HEADER}\n\
         ABC123 device usb:1-1 model:Pixel_11_Pro transport_id:3\n\
         ABC123 offline usb:1-9 transport_id:9\n"
    );
    let devices = parse_devices(&out);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].state, DeviceState::Authorized);
}

#[test]
fn duplicate_model_labels_get_serial_suffix() {
    let out = format!(
        "{HEADER}\n\
         ABC1234 device usb:1-1 product:x model:Pixel_11_Pro device:y transport_id:3\n\
         ZZZ9876 device usb:1-2 product:z model:Pixel_11_Pro device:w transport_id:4\n\
         SOLO111 device usb:1-3 product:q model:Galaxy_S24 device:e transport_id:5\n"
    );
    let devices = parse_devices(&out);
    let labels = device_labels(&devices);
    assert_eq!(
        labels,
        vec![
            "Pixel_11_Pro (…1234)".to_string(),
            "Pixel_11_Pro (…9876)".to_string(),
            "Galaxy_S24".to_string(),
        ]
    );
}

#[test]
fn label_falls_back_to_serial_without_model() {
    let out = format!(
        "{HEADER}\n\
         ABC123 unauthorized usb:1-1 transport_id:1\n"
    );
    let devices = parse_devices(&out);
    let labels = device_labels(&devices);
    assert_eq!(labels, vec!["ABC123".to_string()]);
}

#[test]
fn current_user_parse_ok_and_rejects_garbage() {
    assert_eq!(parse_current_user("0\n").unwrap(), 0);
    assert_eq!(parse_current_user("10").unwrap(), 10);

    for bad in ["", "abc", "-1", "1 2"] {
        assert_eq!(
            parse_current_user(bad),
            Err(PhoneError::BadUserOutput),
            "expected {bad:?} to be rejected"
        );
    }
}

#[test]
fn current_user_args_include_serial() {
    let args = adb_current_user_args("ABC123").unwrap();
    assert_eq!(
        args,
        vec![
            "-s".to_string(),
            "ABC123".to_string(),
            "shell".to_string(),
            "am".to_string(),
            "get-current-user".to_string(),
        ]
    );
}

#[test]
fn current_user_args_reject_invalid_serial() {
    assert_eq!(
        adb_current_user_args("-bad"),
        Err(PhoneError::InvalidSerial)
    );
    assert_eq!(
        adb_current_user_args("bad serial"),
        Err(PhoneError::InvalidSerial)
    );
}

#[test]
fn devices_args_exact() {
    assert_eq!(
        adb_devices_args(),
        vec!["devices".to_string(), "-l".to_string()]
    );
}

#[test]
fn poll_gate_single_outstanding_and_backoff_capped() {
    let mut gate = PollGate::new();
    let start = Instant::now();

    // Due immediately; begins and marks in flight.
    assert!(gate.try_begin(start));
    assert!(gate.in_flight());
    // Only a single poll may be outstanding.
    assert!(!gate.try_begin(start));

    // Success resets backoff: next delay is one interval.
    gate.finish(true, start);
    assert!(!gate.in_flight());
    assert_eq!(gate.next_delay(), DISCOVERY_INTERVAL);
    // Not yet due before the interval elapses.
    assert!(!gate.try_begin(start));
    assert!(gate.try_begin(start + DISCOVERY_INTERVAL));

    // Failures grow the delay as INTERVAL * 2^failures.
    gate.finish(false, start + DISCOVERY_INTERVAL);
    assert_eq!(gate.next_delay(), DISCOVERY_INTERVAL * 2);
    gate.try_begin(start + DISCOVERY_INTERVAL * 10);
    gate.finish(false, start + DISCOVERY_INTERVAL * 10);
    assert_eq!(gate.next_delay(), DISCOVERY_INTERVAL * 4);

    // Backoff is capped at DISCOVERY_MAX_BACKOFF even after many failures.
    for _ in 0..40 {
        let now = Instant::now();
        gate.try_begin(now + Duration::from_secs(3600));
        gate.finish(false, now + Duration::from_secs(3600));
    }
    assert_eq!(gate.next_delay(), DISCOVERY_MAX_BACKOFF);
}

#[test]
fn poll_gate_default_matches_new() {
    let mut gate = PollGate::default();
    assert!(!gate.in_flight());
    assert!(gate.try_begin(Instant::now()));
}

mod one_row_per_phone {
    use phone_tray::model::DeviceState;
    use phone_tray::phone::{connection_kinds, group_devices, parse_devices, parse_hardware_id};
    use std::collections::HashMap;

    const LIST: &str = "List of devices attached\n\
        192.168.1.42:37389 device model:Pixel_11_Pro\n\
        adb-EXAMPLE0SERIAL-AbCdEf._adb-tls-connect._tcp device model:Pixel_11_Pro\n\
        EXAMPLE0SERIAL device model:Pixel_11_Pro\n\
        OTHER1 device model:Tablet\n\
        LOCKED unauthorized\n";

    fn ids(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn connections_of_one_phone_become_one_row_preferring_usb() {
        let phones = group_devices(
            parse_devices(LIST),
            &ids(&[
                ("192.168.1.42:37389", "EXAMPLE0SERIAL"),
                (
                    "adb-EXAMPLE0SERIAL-AbCdEf._adb-tls-connect._tcp",
                    "EXAMPLE0SERIAL",
                ),
                ("EXAMPLE0SERIAL", "EXAMPLE0SERIAL"),
                ("OTHER1", "OTHER1"),
            ]),
        );
        assert_eq!(
            phones.len(),
            3,
            "Pixel (3 connections), tablet, locked phone"
        );
        let pixel = &phones[0];
        assert_eq!(pixel.serial, "EXAMPLE0SERIAL", "USB is preferred");
        assert_eq!(pixel.hardware_id.as_deref(), Some("EXAMPLE0SERIAL"));
        assert_eq!(pixel.connections.len(), 3);
        assert_eq!(pixel.connections[0], "EXAMPLE0SERIAL");
        assert_eq!(connection_kinds(pixel), (true, true));
        assert_eq!(phones[1].serial, "OTHER1");
        // Unknown identity (unauthorized): its own row, never merged.
        assert_eq!(phones[2].serial, "LOCKED");
        assert_eq!(phones[2].state, DeviceState::Unauthorized);
        assert_eq!(phones[2].phone_key(), "LOCKED");
    }

    #[test]
    fn two_wifi_connections_of_one_phone_show_one_row() {
        let list = "192.168.1.42:37389 device model:P\n\
                    adb-X._adb-tls-connect._tcp device model:P\n";
        let phones = group_devices(
            parse_devices(list),
            &ids(&[
                ("192.168.1.42:37389", "HW1"),
                ("adb-X._adb-tls-connect._tcp", "HW1"),
            ]),
        );
        assert_eq!(phones.len(), 1);
        assert_eq!(connection_kinds(&phones[0]), (false, true));
        assert_eq!(phones[0].connections.len(), 2);
    }

    #[test]
    fn without_known_ids_nothing_is_merged() {
        assert_eq!(group_devices(parse_devices(LIST), &HashMap::new()).len(), 5);
    }

    #[test]
    fn hardware_id_is_parsed_strictly() {
        assert_eq!(
            parse_hardware_id("EXAMPLE0SERIAL\r\n").as_deref(),
            Some("EXAMPLE0SERIAL")
        );
        for bad in ["", "  ", "a b", "x;rm -rf /", &"9".repeat(65)] {
            assert_eq!(parse_hardware_id(bad), None, "{bad}");
        }
    }
}

mod state_hints {
    use phone_tray::model::DeviceState;
    use phone_tray::picker::devices::state_hint;

    #[test]
    fn unusable_phones_say_what_to_do() {
        assert_eq!(state_hint(&DeviceState::Authorized, false), None);
        assert_eq!(
            state_hint(&DeviceState::Unauthorized, false),
            Some("allow USB debugging on the phone")
        );
        assert_eq!(
            state_hint(&DeviceState::Unauthorized, true),
            Some("allow debugging on the phone")
        );
        assert_eq!(
            state_hint(&DeviceState::Offline, false),
            Some("offline, reconnect it")
        );
        assert_eq!(
            state_hint(&DeviceState::Other("recovery".into()), false),
            Some("not ready")
        );
    }
}

#[test]
fn hardware_id_with_leading_dash_is_rejected() {
    use phone_tray::phone::parse_hardware_id;
    assert_eq!(parse_hardware_id("-abc"), None);
    assert_eq!(parse_hardware_id("abc-1\n").as_deref(), Some("abc-1"));
}

#[test]
fn poll_gate_reset_due_forgets_backoff() {
    use phone_tray::phone::PollGate;
    use std::time::Instant;
    let mut gate = PollGate::new();
    let now = Instant::now();
    assert!(gate.try_begin(now));
    gate.finish(false, now);
    assert!(!gate.try_begin(now));
    gate.reset_due();
    assert!(gate.try_begin(now));
}

mod screen_control {
    use phone_tray::phone::{
        adb_display_help_args, adb_screen_args, adb_wake_args, parse_screen_control, ScreenControl,
    };

    /// `cmd display help` excerpt from a Pixel on Android 17.
    const ANDROID_17: &str = "  power-reset DISPLAY_ID\n    Turn the DISPLAY_ID power to a state the display supposed to have.\n  power-off DISPLAY_ID\n    Turn the display DISPLAY_ID power off.\n  get-hdr-conversion-mode\n";

    #[test]
    fn display_commands_decide_the_method() {
        assert_eq!(
            parse_screen_control(ANDROID_17),
            ScreenControl::Display {
                restore: "power-reset"
            }
        );
        assert_eq!(
            parse_screen_control("  power-on DISPLAY_ID\n  power-off DISPLAY_ID\n"),
            ScreenControl::Display {
                restore: "power-on"
            }
        );
        // Older Android, no way back, or only mentioned in a description.
        for help in [
            "",
            "  power-off DISPLAY_ID\n",
            "  dock\n    see power-off and power-reset\n",
        ] {
            assert_eq!(
                parse_screen_control(help),
                ScreenControl::Scrcpy,
                "{help:?}"
            );
        }
    }

    #[test]
    fn awake_state_is_read_strictly() {
        use phone_tray::phone::parse_awake;
        assert_eq!(parse_awake("  mWakefulness=Awake\n"), Some(true));
        assert_eq!(parse_awake("  mWakefulness=Dreaming\n"), Some(true));
        assert_eq!(parse_awake("  mWakefulness=Asleep\n"), Some(false));
        assert_eq!(parse_awake("  mWakefulness=Dozing\n"), Some(false));
        assert_eq!(parse_awake(""), None);
        assert_eq!(parse_awake("mWakefulness=Weird"), None);
    }

    #[test]
    fn commands_are_exact_and_reject_bad_serials() {
        use phone_tray::phone::adb_sleep_args;
        assert_eq!(
            adb_sleep_args("SER1").unwrap(),
            ["-s", "SER1", "shell", "input", "keyevent", "KEYCODE_SLEEP"]
        );
        assert!(adb_sleep_args("-x").is_err());
        assert_eq!(
            adb_screen_args("SER1", true, "power-reset").unwrap(),
            ["-s", "SER1", "shell", "cmd", "display", "power-off", "0"]
        );
        assert_eq!(
            adb_screen_args("SER1", false, "power-reset").unwrap(),
            ["-s", "SER1", "shell", "cmd", "display", "power-reset", "0"]
        );
        assert_eq!(
            adb_wake_args("SER1").unwrap(),
            ["-s", "SER1", "shell", "input", "keyevent", "KEYCODE_WAKEUP"]
        );
        assert_eq!(
            adb_display_help_args("SER1").unwrap(),
            ["-s", "SER1", "shell", "cmd", "display", "help"]
        );
        assert!(adb_screen_args("-x", true, "power-reset").is_err());
        assert!(adb_wake_args("a b").is_err());
    }
}

mod poll_gate_now_and_interval {
    use phone_tray::model::DISCOVERY_INTERVAL;
    use phone_tray::phone::PollGate;
    use std::time::{Duration, Instant};

    #[test]
    fn a_new_interval_moves_the_poll_being_waited_for() {
        let mut gate = PollGate::new();
        let start = Instant::now();
        assert!(gate.try_begin(start));
        gate.finish(true, start);
        gate.set_interval(Duration::from_secs(15));
        assert_eq!(gate.next_due(), Some(start + Duration::from_secs(15)));
        gate.set_interval(DISCOVERY_INTERVAL);
        assert_eq!(gate.next_due(), Some(start + DISCOVERY_INTERVAL));
    }

    #[test]
    fn due_now_polls_at_once_or_right_after_the_one_in_flight() {
        let mut gate = PollGate::new();
        let start = Instant::now();
        assert!(gate.try_begin(start));
        gate.finish(true, start);
        gate.due_now();
        assert!(gate.try_begin(start));
        gate.due_now();
        assert!(!gate.try_begin(start), "one at a time");
        gate.finish(true, start);
        assert!(gate.try_begin(start));
        gate.finish(true, start);
        assert!(!gate.try_begin(start), "only once");
    }

    #[test]
    fn a_failed_poll_waits_its_backoff_even_when_one_was_asked_for() {
        let mut gate = PollGate::new();
        let start = Instant::now();
        assert!(gate.try_begin(start));
        gate.due_now();
        gate.finish(false, start);
        assert_eq!(gate.failures(), 1);
        assert_eq!(gate.next_due(), Some(start + DISCOVERY_INTERVAL * 2));
    }

    #[test]
    fn cancel_and_reset_forget_the_extra_poll() {
        for reset in [false, true] {
            let mut gate = PollGate::new();
            let start = Instant::now();
            assert!(gate.try_begin(start));
            gate.due_now();
            if reset {
                gate.reset_due();
            }
            gate.cancel();
            assert!(gate.try_begin(start));
            gate.finish(true, start);
            assert!(!gate.try_begin(start), "reset={reset}");
        }
    }
}

mod power_groups {
    use phone_tray::phone::{adb_power_args, parse_asleep, parse_other_awake};

    /// The shape measured on Android 16, filtered as the phone's `grep` does.
    fn groups(phone: u8, app: u8, app_first: bool) -> String {
        let own = format!("    groupId: 0\n      mWakefulness={phone}\n");
        let display = format!("    groupId: 7\n      mWakefulness={app}\n");
        let (a, b) = if app_first {
            (display, own)
        } else {
            (own, display)
        };
        // The global line says awake if any group is.
        format!("  mWakefulness=Awake\n    powerGroupId=0\n{a}{b}    powerGroupId: 0\n")
    }

    #[test]
    fn the_phones_own_group_decides_whatever_the_order() {
        for app_first in [false, true] {
            for (number, asleep) in [(0, true), (1, false), (2, false), (3, true)] {
                let app = if asleep { 1 } else { 0 };
                assert_eq!(
                    parse_asleep(&groups(number, app, app_first)),
                    Some(asleep),
                    "{number} {app_first}"
                );
            }
        }
    }

    #[test]
    fn older_android_without_group_blocks_uses_the_global_line() {
        assert_eq!(parse_asleep("  mWakefulness=Awake\n"), Some(false));
        assert_eq!(parse_asleep("  mWakefulness=Asleep\n"), Some(true));
        assert_eq!(parse_asleep("  mWakefulness=Dozing\n"), Some(true));
        assert_eq!(
            parse_asleep("  mWakefulness=Asleep\n    powerGroupId: 0\n"),
            Some(true)
        );
    }

    #[test]
    fn what_cannot_be_read_is_unknown() {
        for text in [
            "",
            "mWakefulness=Weird\n",
            // Groups are listed, but not the phone's own or not its state.
            "mWakefulness=Awake\ngroupId: 7\nmWakefulness=1\n",
            "mWakefulness=Awake\ngroupId: 0\n",
            "mWakefulness=Awake\ngroupId: 0\ngroupId: 7\nmWakefulness=1\n",
            "mWakefulness=Awake\ngroupId: 0\nmWakefulness=9\n",
        ] {
            assert_eq!(parse_asleep(text), None, "{text:?}");
        }
        // Bounded: what follows a flood of lines is not read.
        let flood = "x\n".repeat(10_000) + "groupId: 0\nmWakefulness=0\n";
        assert_eq!(parse_asleep(&flood), None);
    }

    #[test]
    fn another_awake_group_is_told_from_the_phones_own() {
        // Measured shape: the phone's own screen asleep, the app's awake.
        let asleep = "mWakefulness=Awake\ngroupId: 0\nmWakefulness=3\ngroupId: 7\nmWakefulness=1\n";
        assert!(parse_other_awake(asleep));
        for app_first in [false, true] {
            assert!(parse_other_awake(&groups(1, 1, app_first)));
            assert!(parse_other_awake(&groups(1, 2, app_first)));
            assert!(!parse_other_awake(&groups(1, 0, app_first)));
            assert!(!parse_other_awake(&groups(1, 3, app_first)));
        }
        for text in [
            "",
            "mWakefulness=Awake\n",
            "mWakefulness=Awake\ngroupId: 0\nmWakefulness=1\n",
            "groupId: 7\n",
            "groupId: x\nmWakefulness=1\n",
            // A later line is not the group's state.
            "groupId: 7\nmWakefulness=0\nmWakefulness=1\n",
        ] {
            assert!(!parse_other_awake(text), "{text:?}");
        }
        let flood = "x\n".repeat(10_000) + "groupId: 7\nmWakefulness=1\n";
        assert!(!parse_other_awake(&flood));
    }

    #[test]
    fn the_question_is_a_fixed_string() {
        assert_eq!(
            adb_power_args("phone1").unwrap(),
            [
                "-s",
                "phone1",
                "shell",
                "dumpsys power | grep -E 'mWakefulness=|groupId'"
            ]
        );
        assert!(adb_power_args("-x").is_err());
    }
}
