//! Device selector options for the picker.

use crate::model::{Device, DeviceState};
use crate::phone::device_labels;

/// Short reason shown in the phone list when a phone can't be used yet, with
/// what to do about it. `None` for a usable (authorized) phone.
pub fn state_hint(state: &DeviceState, wireless: bool) -> Option<&'static str> {
    match state {
        DeviceState::Authorized => None,
        DeviceState::Unauthorized if wireless => Some("allow debugging on the phone"),
        DeviceState::Unauthorized => Some("allow USB debugging on the phone"),
        DeviceState::Offline => Some("offline, reconnect it"),
        DeviceState::Other(_) => Some("not ready"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceOption {
    pub serial: String,
    pub label: String,
}

pub fn device_options(devices: &[Device]) -> Vec<DeviceOption> {
    let labels = device_labels(devices);
    devices
        .iter()
        .zip(labels)
        .map(|(d, label)| DeviceOption {
            serial: d.serial.clone(),
            label,
        })
        .collect()
}

/// A streaming phone's own screen, as its card shows it: the state after the
/// name, and the button's label with whether it switches the screen off.
pub fn screen_line(
    asleep: bool,
    off: bool,
    on: bool,
    controllable: bool,
) -> (Option<&'static str>, Option<(&'static str, bool)>) {
    // A sleeping phone is dark whatever was done to its panel.
    let state = if asleep {
        Some("asleep")
    } else if off {
        Some("screen off")
    } else {
        on.then_some("screen on")
    };
    let button = if asleep || off {
        ("Turn on", false)
    } else {
        ("Turn off", true)
    };
    (state, controllable.then_some(button))
}

#[cfg(test)]
mod tests {
    use super::screen_line;

    const ON: Option<(&str, bool)> = Some(("Turn on", false));
    const OFF: Option<(&str, bool)> = Some(("Turn off", true));

    #[test]
    fn each_screen_state_has_its_text_and_button() {
        assert_eq!(
            screen_line(false, false, true, true),
            (Some("screen on"), OFF)
        );
        assert_eq!(
            screen_line(false, true, false, true),
            (Some("screen off"), ON)
        );
        assert_eq!(screen_line(true, false, false, true), (Some("asleep"), ON));
        // Asleep after we switched the panel off: it is asleep.
        assert_eq!(screen_line(true, true, false, true), (Some("asleep"), ON));
    }

    #[test]
    fn an_unknown_screen_is_not_claimed_to_be_on() {
        assert_eq!(screen_line(false, false, false, true), (None, OFF));
    }

    #[test]
    fn a_phone_over_usb_shows_its_state_without_a_button() {
        assert_eq!(
            screen_line(false, false, true, false),
            (Some("screen on"), None)
        );
        assert_eq!(
            screen_line(true, false, false, false),
            (Some("asleep"), None)
        );
        assert_eq!(screen_line(false, false, false, false), (None, None));
    }
}
