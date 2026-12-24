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
