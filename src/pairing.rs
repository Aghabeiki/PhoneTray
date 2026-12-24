//! Wireless debugging (Android 11+) pairing over Wi-Fi.
//!
//! Pure helpers: no process execution here. The QR flow is the one Android
//! Studio uses:
//!
//! 1. Show a QR code `WIFI:T:ADB;S:<service>;P:<password>;;` with a random
//!    service name and password.
//! 2. The user scans it in Settings > Developer options > Wireless debugging >
//!    Pair device with QR code (a camera app cannot do this).
//! 3. The phone then advertises `_adb-tls-pairing._tcp` under that service
//!    name; `adb mdns services` finds its address, and
//!    `adb pair <ip:port> <password>` pairs this computer.
//! 4. `adb connect` to the phone's `_adb-tls-connect._tcp` address.
//!
//! All device output is untrusted and parsed strictly.

use std::io::Read;
use std::net::{IpAddr, SocketAddr};

/// Prefix of the service names this tool generates.
pub const SERVICE_PREFIX: &str = "phone-tray-";
const SERVICE_SUFFIX_LEN: usize = 10;
const PASSWORD_LEN: usize = 12;
const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// One QR pairing attempt: what the phone must scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrPairing {
    pub service: String,
    pub password: String,
}

impl QrPairing {
    /// A new attempt with a random service name and password from the OS
    /// random source. Fails only if `/dev/urandom` is unreadable.
    pub fn generate() -> std::io::Result<Self> {
        let mut bytes = [0u8; SERVICE_SUFFIX_LEN + PASSWORD_LEN];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(Self::from_random(&bytes))
    }

    /// Deterministic construction from random bytes (used by `generate`, and
    /// by tests). Each byte picks one character, so names and passwords only
    /// contain lowercase letters and digits (no look-alikes).
    pub fn from_random(bytes: &[u8; SERVICE_SUFFIX_LEN + PASSWORD_LEN]) -> Self {
        let pick = |b: &u8| ALPHABET[*b as usize % ALPHABET.len()] as char;
        let (service, password) = bytes.split_at(SERVICE_SUFFIX_LEN);
        Self {
            service: format!(
                "{SERVICE_PREFIX}{}",
                service.iter().map(pick).collect::<String>()
            ),
            password: password.iter().map(pick).collect(),
        }
    }

    /// Text encoded in the QR code, in Android's wireless debugging format.
    pub fn qr_payload(&self) -> String {
        format!("WIFI:T:ADB;S:{};P:{};;", self.service, self.password)
    }
}

/// Kind of adb service advertised over mDNS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdnsKind {
    /// `_adb-tls-pairing._tcp`: a phone waiting to be paired.
    Pairing,
    /// `_adb-tls-connect._tcp`: a phone with wireless debugging on.
    Connect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsService {
    pub instance: String,
    pub kind: MdnsKind,
    pub addr: SocketAddr,
}

/// Parse `adb mdns services` output (`instance<TAB>type<TAB>ip:port` lines).
/// Header lines, other service types, and malformed lines are skipped; IPv4 and IPv6 addresses are accepted.
pub fn parse_mdns_services(text: &str) -> Vec<MdnsService> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let instance = fields.next()?.trim();
            let kind = match fields.next()?.trim().trim_end_matches('.') {
                "_adb-tls-pairing._tcp" => MdnsKind::Pairing,
                "_adb-tls-connect._tcp" => MdnsKind::Connect,
                _ => return None,
            };
            let addr = parse_address(fields.next()?.trim())?;
            if instance.is_empty() || instance.len() > 128 || !instance.bytes().all(is_name_byte) {
                return None;
            }
            Some(MdnsService {
                instance: instance.to_owned(),
                kind,
                addr,
            })
        })
        .collect()
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
}

/// Address of the phone that scanned `pairing`'s QR code, if it is visible.
pub fn find_pairing(services: &[MdnsService], pairing: &QrPairing) -> Option<SocketAddr> {
    services
        .iter()
        .find(|s| s.kind == MdnsKind::Pairing && s.instance == pairing.service)
        .map(|s| s.addr)
}

/// Strict `a.b.c.d:port` or `[v6addr]:port` (port 1..=65535, specified IP),
/// e.g. typed by the user from the phone's "Pair device with pairing code"
/// screen. IPv6 scope ids (`%eth0`) are not accepted.
pub fn parse_address(input: &str) -> Option<SocketAddr> {
    let addr: SocketAddr = input.trim().parse().ok()?;
    if matches!(addr, SocketAddr::V6(v6) if v6.scope_id() != 0) {
        return None;
    }
    (addr.port() != 0 && !addr.ip().is_unspecified()).then_some(addr)
}

/// The 6-digit Wi-Fi pairing code shown by the phone.
pub fn valid_pairing_code(code: &str) -> bool {
    let code = code.trim();
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

pub fn adb_mdns_services_args() -> Vec<String> {
    vec!["mdns".into(), "services".into()]
}

/// `adb pair <ip:port> <secret>`. The secret is short-lived and only valid
/// for this one pairing.
pub fn adb_pair_args(addr: SocketAddr, secret: &str) -> Vec<String> {
    vec!["pair".into(), addr.to_string(), secret.trim().to_owned()]
}

pub fn adb_connect_args(addr: SocketAddr) -> Vec<String> {
    vec!["connect".into(), addr.to_string()]
}

/// Whether `adb pair` output reports success.
pub fn pair_succeeded(output: &str) -> bool {
    output.contains("Successfully paired")
}

/// Whether `adb connect` output reports a connection (new or existing).
/// `adb connect` can exit 0 even on failure, so the text is what counts.
pub fn connect_succeeded(output: &str) -> bool {
    output.lines().any(|line| {
        let line = line.trim();
        line.starts_with("connected to ") || line.starts_with("already connected to ")
    })
}

/// Whether a device serial is a Wi-Fi (network) connection rather than USB.
pub fn is_wireless_serial(serial: &str) -> bool {
    serial.contains("._adb-tls-connect._tcp") || parse_address(serial).is_some()
}

/// The `[guid=...]` adb prints on `Successfully paired to <addr> [guid=<id>]`.
/// The guid is the phone's mDNS instance name, so it identifies the exact
/// phone that was paired. Strictly validated; `None` if absent or hostile.
pub fn parse_pair_guid(output: &str) -> Option<String> {
    let start = output.find("[guid=")? + "[guid=".len();
    let rest = &output[start..];
    let guid = &rest[..rest.find(']')?];
    (!guid.is_empty() && guid.len() <= 128 && guid.bytes().all(is_name_byte))
        .then(|| guid.to_owned())
}

/// The wireless debugging service of the phone that was just paired: the
/// service whose instance equals the pairing `guid` wins; otherwise the one
/// advertised from the same IP.
pub fn find_connect_service<'a>(
    services: &'a [MdnsService],
    guid: Option<&str>,
    ip: IpAddr,
) -> Option<&'a MdnsService> {
    let connect = || services.iter().filter(|s| s.kind == MdnsKind::Connect);
    guid.and_then(|guid| connect().find(|s| s.instance == guid))
        .or_else(|| connect().find(|s| s.addr.ip() == ip))
}

/// The adb serial adb gives a connection it made automatically from an
/// mDNS `_adb-tls-connect` service (adb connects paired phones by itself).
pub fn auto_connect_serial(instance: &str) -> String {
    format!("{instance}._adb-tls-connect._tcp")
}

/// `adb disconnect <serial>` for a Wi-Fi connection. USB serials are refused:
/// only network connections can be disconnected this way.
pub fn adb_disconnect_args(serial: &str) -> Option<Vec<String>> {
    (crate::settings::is_valid_serial(serial) && is_wireless_serial(serial))
        .then(|| vec!["disconnect".into(), serial.into()])
}
