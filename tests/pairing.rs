//! Wi-Fi pairing helpers: QR payload, mDNS parsing, strict input checks.

use phone_tray::pairing::*;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// `adb mdns services` output in the real format, with made-up names.
const MDNS: &str = "List of discovered mdns services\n\
adb-0000000000000\t_adb._tcp\t192.168.1.9:5555\n\
adb-EXAMPLE0SERIAL-AbCdEf\t_adb-tls-connect._tcp\t192.168.1.42:37389\n";

#[test]
fn qr_payload_uses_android_format_with_safe_characters() {
    let qr = QrPairing::from_random(&[7u8; 22]);
    assert!(qr.service.starts_with("phone-tray-"));
    assert_eq!(qr.service.len(), "phone-tray-".len() + 10);
    assert_eq!(qr.password.len(), 12);
    assert!(qr
        .service
        .bytes()
        .chain(qr.password.bytes())
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    assert_eq!(
        qr.qr_payload(),
        format!("WIFI:T:ADB;S:{};P:{};;", qr.service, qr.password)
    );
    let a = QrPairing::generate().unwrap();
    let b = QrPairing::generate().unwrap();
    assert_ne!(a, b, "each attempt is random");
}

#[test]
fn parses_mdns_output_and_ignores_other_services() {
    let services = parse_mdns_services(MDNS);
    assert_eq!(
        services.len(),
        1,
        "legacy _adb._tcp and the header are skipped"
    );
    assert_eq!(services[0].kind, MdnsKind::Connect);
    assert_eq!(services[0].addr, "192.168.1.42:37389".parse().unwrap());
}

#[test]
fn finds_the_phone_that_scanned_our_code_and_its_connect_port() {
    let qr = QrPairing::from_random(&[3u8; 22]);
    let text = format!(
        "{MDNS}someone-else\t_adb-tls-pairing._tcp\t192.168.1.50:40001\n\
         {}\t_adb-tls-pairing._tcp\t192.168.1.42:41234\n",
        qr.service
    );
    let services = parse_mdns_services(&text);
    assert_eq!(
        find_pairing(&services, &qr),
        Some("192.168.1.42:41234".parse().unwrap())
    );
    let ip = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
    assert_eq!(
        find_connect_service(&services, None, ip(192, 168, 1, 42)).map(|s| s.addr),
        Some("192.168.1.42:37389".parse().unwrap())
    );
    assert!(find_connect_service(&services, None, ip(192, 168, 1, 50)).is_none());
    // A different QR attempt never matches another phone's pairing request.
    assert_eq!(
        find_pairing(&services, &QrPairing::from_random(&[9u8; 22])),
        None
    );
}

#[test]
fn hostile_or_malformed_mdns_lines_are_skipped() {
    for line in [
        "x;rm -rf /\t_adb-tls-pairing._tcp\t192.168.1.2:4000",
        "ok\t_adb-tls-pairing._tcp\t192.168.1.2",
        "ok\t_adb-tls-pairing._tcp\t192.168.1.2:0",
        "ok\t_adb-tls-pairing._tcp\t[::]:4000",
        "ok\t_adb-tls-pairing._tcp\t[fe80::1%eth0]:4000",
        "ok\t_adb-tls-pairing._tcp\t999.1.1.1:4000",
        "\t_adb-tls-pairing._tcp\t192.168.1.2:4000",
        "ok _adb-tls-pairing._tcp 192.168.1.2:4000",
    ] {
        assert!(parse_mdns_services(line).is_empty(), "{line}");
    }
}

#[test]
fn user_input_is_checked_strictly() {
    assert_eq!(
        parse_address(" 192.168.1.20:41234 "),
        Some(SocketAddr::new(ip4(192, 168, 1, 20), 41234))
    );
    for bad in [
        "",
        "192.168.1.20",
        "192.168.1.20:",
        "192.168.1.20:0",
        "0.0.0.0:5555",
        "[::]:5555",
        "[fe80::1]:0",
        "[fe80::1%2]:5555",
        "fe80::1:5555",
        "phone:5555",
        "1.2.3.4:99999",
        "1.2.3.4:55 55",
    ] {
        assert_eq!(parse_address(bad), None, "{bad}");
    }
    assert!(valid_pairing_code("123456"));
    assert!(valid_pairing_code(" 654321 "));
    for bad in ["12345", "1234567", "12345a", "", "12 456"] {
        assert!(!valid_pairing_code(bad), "{bad}");
    }
}

#[test]
fn adb_arguments_and_results() {
    let addr: SocketAddr = "192.168.1.20:41234".parse().unwrap();
    assert_eq!(
        adb_pair_args(addr, " 123456 "),
        ["pair", "192.168.1.20:41234", "123456"]
    );
    assert_eq!(adb_connect_args(addr), ["connect", "192.168.1.20:41234"]);
    assert_eq!(adb_mdns_services_args(), ["mdns", "services"]);
    assert!(pair_succeeded(
        "Successfully paired to 192.168.1.20:41234 [guid=adb-X]"
    ));
    assert!(!pair_succeeded(
        "Failed: Wrong password or connection was dropped."
    ));
    assert!(connect_succeeded("connected to 192.168.1.20:37389\n"));
    assert!(connect_succeeded("already connected to 192.168.1.20:37389"));
    assert!(!connect_succeeded(
        "failed to connect to 192.168.1.20:37389"
    ));
    assert!(!connect_succeeded(
        "cannot connect to 192.168.1.20:37389: Connection refused"
    ));
}

#[test]
fn wireless_serials_are_recognised() {
    assert!(is_wireless_serial("192.168.1.42:37389"));
    assert!(is_wireless_serial(
        "adb-EXAMPLE0SERIAL-AbCdEf._adb-tls-connect._tcp"
    ));
    assert!(!is_wireless_serial("EXAMPLE0SERIAL"));
}

fn ip4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

#[test]
fn ipv6_addresses_are_supported_end_to_end() {
    let addr = parse_address(" [fd00::1234]:41234 ").unwrap();
    assert_eq!(addr.to_string(), "[fd00::1234]:41234");
    assert_eq!(
        adb_pair_args(addr, "123456"),
        ["pair", "[fd00::1234]:41234", "123456"]
    );
    assert_eq!(adb_connect_args(addr), ["connect", "[fd00::1234]:41234"]);
    assert!(is_wireless_serial("[fd00::1234]:37389"));
    assert!(phone_tray::settings::is_valid_serial("[fd00::1234]:37389"));
    let services = parse_mdns_services("adb-X-abc\t_adb-tls-connect._tcp\t[fd00::1234]:37389\n");
    assert_eq!(services.len(), 1);
    assert_eq!(
        find_connect_service(&services, None, addr.ip()).map(|s| s.addr.port()),
        Some(37389)
    );
}

#[test]
fn guid_from_adb_pair_output_selects_the_exact_phone() {
    let out = "Successfully paired to 192.168.1.20:41234 [guid=adb-SERIAL2-xyz]";
    assert_eq!(parse_pair_guid(out).as_deref(), Some("adb-SERIAL2-xyz"));
    for bad in [
        "Successfully paired to 1.2.3.4:5",
        "[guid=]",
        "[guid=a b]",
        "[guid=a;b]",
        "[guid=unterminated",
    ] {
        assert_eq!(parse_pair_guid(bad), None, "{bad}");
    }
    // Two phones behind one IP (e.g. NAT/bridge): the guid wins over the IP.
    let services = parse_mdns_services(
        "adb-OTHER-1\t_adb-tls-connect._tcp\t192.168.1.20:30001\n\
         adb-SERIAL2-xyz\t_adb-tls-connect._tcp\t192.168.1.21:30002\n",
    );
    let ip = ip4(192, 168, 1, 20);
    let found = find_connect_service(&services, Some("adb-SERIAL2-xyz"), ip).unwrap();
    assert_eq!(found.instance, "adb-SERIAL2-xyz");
    // Unknown guid falls back to IP matching.
    let found = find_connect_service(&services, Some("adb-nope"), ip).unwrap();
    assert_eq!(found.instance, "adb-OTHER-1");
}
