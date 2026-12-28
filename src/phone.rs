//! Phone discovery and control.
//!
//! Pure, no process execution. These helpers build adb argument vectors,
//! parse adb text output, reconcile the user's phone selection against fresh
//! discovery, and gate how often discovery polls run. Serial validation and
//! display-text sanitization are reused from `crate::settings`.

pub mod catalog;

use std::time::{Duration, Instant};

use crate::model::{
    Device, DeviceState, PhoneError, DISCOVERY_INTERVAL, DISCOVERY_MAX_BACKOFF, MAX_LABEL_CHARS,
};
use crate::settings::{is_valid_serial, sanitize_display_text};

/// Largest current-user id accepted from `am get-current-user`.
const MAX_USER_ID: u32 = 100_000;

/// Result of reconciling the user's selection with fresh discovery.
///
/// A previously selected phone that vanished is reported as `Lost`; discovery
/// never silently substitutes a different phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Nothing selected; explicit user choice required.
    None,
    /// This exact serial is selected and present in the current device list.
    Selected(String),
    /// The previously selected serial is no longer present.
    Lost(String),
}

/// How Phone Tray can switch a phone's own screen off and back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenControl {
    /// Android 15+: `cmd display power-off 0`, restored with `restore`
    /// (`power-reset`, which hands control back to Android, or `power-on`).
    Display { restore: &'static str },
    /// Older Android: scrcpy's `--turn-screen-off` on the phone's first app.
    Scrcpy,
}

fn shell_args(serial: &str, command: &[&str]) -> Result<Vec<String>, PhoneError> {
    if !is_valid_serial(serial) {
        return Err(PhoneError::InvalidSerial);
    }
    let mut args = vec!["-s".to_string(), serial.to_string(), "shell".to_string()];
    args.extend(command.iter().map(|part| part.to_string()));
    Ok(args)
}

/// `adb -s <serial> shell cmd display help`: lists the display commands this
/// phone's Android offers.
pub fn adb_display_help_args(serial: &str) -> Result<Vec<String>, PhoneError> {
    shell_args(serial, &["cmd", "display", "help"])
}

/// Which screen control the phone offers, from `cmd display help` output.
pub fn parse_screen_control(help: &str) -> ScreenControl {
    let has = |command: &str| {
        help.lines()
            .any(|line| line.split_whitespace().next() == Some(command))
    };
    if !has("power-off") {
        return ScreenControl::Scrcpy;
    }
    if has("power-reset") {
        ScreenControl::Display {
            restore: "power-reset",
        }
    } else if has("power-on") {
        ScreenControl::Display {
            restore: "power-on",
        }
    } else {
        ScreenControl::Scrcpy
    }
}

/// Switch the phone's main screen (display 0) off, or give it back to
/// Android (`restore`). Only the panel's power changes, no setting.
pub fn adb_screen_args(
    serial: &str,
    off: bool,
    restore: &'static str,
) -> Result<Vec<String>, PhoneError> {
    let command = if off { "power-off" } else { restore };
    shell_args(serial, &["cmd", "display", command, "0"])
}

/// `input keyevent KEYCODE_WAKEUP`: wakes the phone if it is asleep (like a
/// power-button press, without unlocking); nothing if it is awake.
pub fn adb_wake_args(serial: &str) -> Result<Vec<String>, PhoneError> {
    shell_args(serial, &["input", "keyevent", "KEYCODE_WAKEUP"])
}

/// `Some(true)` awake (screen on, including a screensaver), `Some(false)`
/// asleep or dozing (screen off), `None` if unknown.
pub fn parse_awake(text: &str) -> Option<bool> {
    let state = text
        .split("mWakefulness=")
        .nth(1)?
        .split_whitespace()
        .next()?;
    match state {
        "Awake" | "Dreaming" => Some(true),
        "Asleep" | "Dozing" => Some(false),
        _ => None,
    }
}

/// The question "which power groups sleep": the global `mWakefulness=` line,
/// then per power group a `groupId:` line and its state (a fixed command
/// string, nothing from outside).
pub fn adb_power_args(serial: &str) -> Result<Vec<String>, PhoneError> {
    shell_args(serial, &["dumpsys power | grep -E 'mWakefulness=|groupId'"])
}

/// Lines read of a power answer; a real one has under twenty.
const MAX_POWER_LINES: usize = 500;

/// Whether the phone's own screen is asleep or dozing, `None` if unknown.
///
/// Android gives every display group its own wakefulness, and the global line
/// says awake while any group is (an app's virtual display). Group 0 is the
/// phone's own screen. Without group blocks (older Android) the global line
/// is the phone.
pub fn parse_asleep(text: &str) -> Option<bool> {
    let mut grouped = false;
    let mut own = false;
    for line in text.lines().take(MAX_POWER_LINES).map(str::trim) {
        if let Some(id) = line.strip_prefix("groupId:") {
            grouped = true;
            own = id.trim() == "0";
        } else if let Some(state) = line.strip_prefix("mWakefulness=").filter(|_| own) {
            return match state {
                "0" | "3" => Some(true),
                "1" | "2" => Some(false),
                _ => None,
            };
        }
    }
    if grouped {
        return None;
    }
    let global = text
        .lines()
        .take(MAX_POWER_LINES)
        .find(|line| line.trim().starts_with("mWakefulness="))?;
    parse_awake(global).map(|awake| !awake)
}

/// Whether a power group other than the phone's own screen (group 0) is awake
/// or dreaming: an app's virtual display has one of its own.
pub fn parse_other_awake(text: &str) -> bool {
    let mut other = false;
    for line in text.lines().take(MAX_POWER_LINES).map(str::trim) {
        if let Some(id) = line.strip_prefix("groupId:") {
            other = id.trim().parse::<u32>().is_ok_and(|id| id != 0);
        } else if let Some(state) = line.strip_prefix("mWakefulness=") {
            // Only the line right after a group's id is that group's.
            if std::mem::take(&mut other) && matches!(state, "1" | "2") {
                return true;
            }
        }
    }
    false
}

/// `input keyevent KEYCODE_SLEEP`: puts the phone's own screen to sleep, like
/// a power-button press (it locks; nothing else changes).
pub fn adb_sleep_args(serial: &str) -> Result<Vec<String>, PhoneError> {
    shell_args(serial, &["input", "keyevent", "KEYCODE_SLEEP"])
}

/// Arguments for `adb devices -l` (program not included).
pub fn adb_devices_args() -> Vec<String> {
    vec!["devices".to_string(), "-l".to_string()]
}

/// Arguments for `adb -s <serial> shell am get-current-user`.
///
/// Returns `InvalidSerial` if `serial` is not a valid device serial, so an
/// untrusted serial can never be turned into an adb flag.
pub fn adb_current_user_args(serial: &str) -> Result<Vec<String>, PhoneError> {
    if !is_valid_serial(serial) {
        return Err(PhoneError::InvalidSerial);
    }
    Ok(vec![
        "-s".to_string(),
        serial.to_string(),
        "shell".to_string(),
        "am".to_string(),
        "get-current-user".to_string(),
    ])
}

/// Arguments for `adb -s <serial> shell getprop ro.serialno`: the hardware
/// serial, the same over USB and every Wi-Fi connection of one phone.
pub fn adb_hardware_id_args(serial: &str) -> Result<Vec<String>, PhoneError> {
    if !is_valid_serial(serial) {
        return Err(PhoneError::InvalidSerial);
    }
    Ok(vec![
        "-s".to_string(),
        serial.to_string(),
        "shell".to_string(),
        "getprop".to_string(),
        "ro.serialno".to_string(),
    ])
}

/// Strictly parse `getprop ro.serialno` output (untrusted).
pub fn parse_hardware_id(output: &str) -> Option<String> {
    let id = output.trim();
    (!id.is_empty()
        && !id.starts_with('-')
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    .then(|| id.to_owned())
}

/// Merge connections of the same physical phone into one device.
///
/// Connections whose hardware serial is known (`ids`: connection serial ->
/// hardware serial) and equal become one entry; others stay separate. The
/// entry uses the best connection: authorized USB, then authorized Wi-Fi,
/// then any other; ties keep `adb devices` order. Phones keep the order in
/// which they first appear.
pub fn group_devices(
    devices: Vec<Device>,
    ids: &std::collections::HashMap<String, String>,
) -> Vec<Device> {
    fn rank(d: &Device) -> u8 {
        match (&d.state, crate::pairing::is_wireless_serial(&d.serial)) {
            (DeviceState::Authorized, false) => 0,
            (DeviceState::Authorized, true) => 1,
            _ => 2,
        }
    }
    let mut phones: Vec<(String, Vec<Device>)> = Vec::new();
    for mut device in devices {
        let id = ids.get(&device.serial).cloned();
        let key = id.clone().unwrap_or_else(|| device.serial.clone());
        device.hardware_id = id;
        match phones.iter_mut().find(|(k, _)| *k == key) {
            Some((_, group)) => group.push(device),
            None => phones.push((key, vec![device])),
        }
    }
    phones
        .into_iter()
        .map(|(_, mut group)| {
            group.sort_by_key(rank);
            let connections = group.iter().map(|d| d.serial.clone()).collect();
            let mut best = group.swap_remove(0);
            best.connections = connections;
            best
        })
        .collect()
}

/// How a phone is connected: (USB, Wi-Fi).
pub fn connection_kinds(device: &Device) -> (bool, bool) {
    let wifi = device
        .connections
        .iter()
        .any(|s| crate::pairing::is_wireless_serial(s));
    let usb = device
        .connections
        .iter()
        .any(|s| !crate::pairing::is_wireless_serial(s));
    (usb, wifi)
}

/// Parse the text of `adb devices -l` into devices.
///
/// Skips the `List of devices attached` header, `* daemon ...` noise lines,
/// blank lines, lines with an invalid serial, and duplicate serials
/// (first occurrence wins).
pub fn parse_devices(output: &str) -> Vec<Device> {
    let mut devices: Vec<Device> = Vec::new();

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // adb daemon progress / error noise.
        if line.starts_with('*') {
            continue;
        }
        if line == "List of devices attached" {
            continue;
        }

        let mut tokens = line.split_whitespace();
        let serial = match tokens.next() {
            Some(s) => s,
            None => continue,
        };
        // A header-like continuation without a state token is not a device.
        let state_token = match tokens.next() {
            Some(s) => s,
            None => continue,
        };
        if !is_valid_serial(serial) {
            continue;
        }
        if devices.iter().any(|d| d.serial == serial) {
            continue;
        }

        let state = match state_token {
            "device" => DeviceState::Authorized,
            "unauthorized" => DeviceState::Unauthorized,
            "offline" => DeviceState::Offline,
            other => DeviceState::Other(other.to_string()),
        };

        let mut model = None;
        let mut product = None;
        let mut device_field = None;
        let mut transport_id = None;
        for token in tokens {
            if let Some((key, value)) = token.split_once(':') {
                if value.is_empty() {
                    continue;
                }
                match key {
                    "model" => model = Some(value.to_string()),
                    "product" => product = Some(value.to_string()),
                    "device" => device_field = Some(value.to_string()),
                    "transport_id" => transport_id = Some(value.to_string()),
                    _ => {}
                }
            }
        }

        devices.push(Device {
            serial: serial.to_string(),
            state,
            model,
            product,
            device: device_field,
            transport_id,
            hardware_id: None,
            connections: vec![serial.to_string()],
        });
    }

    devices
}

/// Parse the output of `am get-current-user`.
///
/// The trimmed output must be ASCII digits only and no greater than
/// `MAX_USER_ID`; anything else is `BadUserOutput`.
pub fn parse_current_user(output: &str) -> Result<u32, PhoneError> {
    let trimmed = output.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PhoneError::BadUserOutput);
    }
    let value: u32 = trimmed.parse().map_err(|_| PhoneError::BadUserOutput)?;
    if value > MAX_USER_ID {
        return Err(PhoneError::BadUserOutput);
    }
    Ok(value)
}

/// Whether a device can be queried (catalog, current user). Authorized only.
pub fn can_query(device: &Device) -> bool {
    device.state == DeviceState::Authorized
}

/// Human-readable labels for each device, in the same order.
///
/// A device's base label is its sanitized `model`, or its serial when the
/// model is absent. When two or more devices would share the same base label,
/// each colliding label is disambiguated with ` (…<last 4 serial chars>)`.
pub fn device_labels(devices: &[Device]) -> Vec<String> {
    let bases: Vec<String> = devices
        .iter()
        .map(|d| match &d.model {
            Some(model) => {
                let label = sanitize_display_text(model, MAX_LABEL_CHARS);
                if label.is_empty() {
                    d.serial.clone()
                } else {
                    label
                }
            }
            None => d.serial.clone(),
        })
        .collect();

    devices
        .iter()
        .zip(bases.iter())
        .map(|(device, base)| {
            let collides = bases.iter().filter(|b| *b == base).count() > 1;
            if collides {
                format!("{base} (…{})", last4(&device.serial))
            } else {
                base.clone()
            }
        })
        .collect()
}

fn last4(serial: &str) -> String {
    let chars: Vec<char> = serial.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

/// Reconcile the user's current selection with the freshly discovered devices.
///
/// - If a serial is currently selected and still present, it stays selected.
/// - If it is selected but gone, the result is `Lost` (never substituted).
/// - With no current selection and exactly one authorized device, that device
///   is auto-selected; otherwise the user must choose explicitly.
pub fn reconcile_selection(devices: &[Device], current: Option<&str>) -> Selection {
    if let Some(serial) = current {
        if devices.iter().any(|d| d.serial == serial) {
            return Selection::Selected(serial.to_string());
        }
        return Selection::Lost(serial.to_string());
    }

    let mut authorized = devices.iter().filter(|d| can_query(d));
    match (authorized.next(), authorized.next()) {
        (Some(only), None) => Selection::Selected(only.serial.clone()),
        _ => Selection::None,
    }
}

/// Rate limiter that keeps a single discovery poll outstanding and applies
/// exponential backoff after consecutive failures.
#[derive(Debug, Clone)]
pub struct PollGate {
    /// Consecutive failures since the last success.
    failures: u32,
    /// True while a poll is in flight.
    in_flight: bool,
    /// When the last poll finished; `None` means due immediately.
    finished: Option<Instant>,
    /// Time between successful polls.
    interval: Duration,
    /// Poll again right after the one in flight.
    again: bool,
}

impl PollGate {
    /// A new gate that is due immediately with no failures recorded.
    pub fn new() -> Self {
        PollGate {
            failures: 0,
            in_flight: false,
            finished: None,
            interval: DISCOVERY_INTERVAL,
            again: false,
        }
    }

    /// Try to begin a poll at `now`. Returns `true` only if nothing is in
    /// flight and the gate is due; on `true` the poll is marked in flight.
    pub fn try_begin(&mut self, now: Instant) -> bool {
        if self.in_flight {
            return false;
        }
        if let Some(due) = self.next_due() {
            if now < due {
                return false;
            }
        }
        self.in_flight = true;
        true
    }

    /// Finish the in-flight poll at `now`. On success the failure count resets;
    /// on failure it increments. The next due time is `now + next_delay()`.
    pub fn finish(&mut self, ok: bool, now: Instant) {
        self.in_flight = false;
        if ok {
            self.failures = 0;
        } else {
            self.failures = self.failures.saturating_add(1);
        }
        // A failed poll waits out its backoff, whatever was asked meanwhile.
        let again = std::mem::take(&mut self.again);
        self.finished = (!(ok && again)).then_some(now);
    }

    /// When the next poll becomes due; `None` means due immediately.
    pub fn next_due(&self) -> Option<Instant> {
        self.finished.map(|at| at + self.next_delay())
    }

    /// How often to poll from now on. Also moves the poll being waited for.
    pub fn set_interval(&mut self, interval: Duration) {
        self.interval = interval;
    }

    /// Poll at once, or right after the one in flight. Keeps the backoff.
    pub fn due_now(&mut self) {
        self.finished = None;
        self.again = self.in_flight;
    }

    /// Consecutive failed polls.
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Make the next poll due immediately and forget backoff (user Refresh).
    pub fn reset_due(&mut self) {
        self.failures = 0;
        self.finished = None;
        self.again = false;
    }

    /// Clear the in-flight flag without recording success or failure.
    pub fn cancel(&mut self) {
        self.in_flight = false;
        self.again = false;
    }

    /// Whether a poll is currently in flight.
    pub fn in_flight(&self) -> bool {
        self.in_flight
    }

    /// The delay before the next poll: the interval `* 2^failures`,
    /// saturating and capped at `DISCOVERY_MAX_BACKOFF`.
    pub fn next_delay(&self) -> Duration {
        let factor = 2u32.saturating_pow(self.failures);
        let delay = self.interval.saturating_mul(factor);
        if delay > DISCOVERY_MAX_BACKOFF {
            DISCOVERY_MAX_BACKOFF
        } else {
            delay
        }
    }
}

impl Default for PollGate {
    fn default() -> Self {
        PollGate::new()
    }
}
