use super::{
    jobs::Job,
    tool::{adb_text, output, Tool},
    Coordinator, PairingStatus, PairingView,
};
use crate::{
    catalog_transport as transport,
    model::*,
    pairing::{self, QrPairing},
    phone,
};
use std::time::Duration;
use tokio::sync::watch;

impl Coordinator {
    /// Start a new QR pairing attempt (replacing any previous one).
    pub(super) fn start_qr_pairing(&mut self) {
        let pairing = match QrPairing::generate() {
            Ok(pairing) => pairing,
            Err(error) => {
                self.view.pairing = Some(PairingView {
                    qr_payload: None,
                    status: PairingStatus::Failed(format!(
                        "Could not create a pairing code: {error}"
                    )),
                });
                return;
            }
        };
        let attempt = self.begin_pairing(Some(pairing.qr_payload()), PairingStatus::WaitingForScan);
        let adb = self.tool(&self.programs.adb);
        let cancel = self.pairing_cancel.subscribe();
        self.jobs
            .spawn(async move { Job::Pairing(attempt, qr_pairing(&adb, &pairing, cancel).await) });
    }

    /// Pair with the address and 6-digit code shown on the phone.
    pub(super) fn pair_with_code(&mut self, address: &str, code: &str) {
        let qr_payload = self
            .view
            .pairing
            .as_ref()
            .and_then(|p| p.qr_payload.clone());
        let Some(addr) = pairing::parse_address(address) else {
            self.view.pairing = Some(PairingView {
                qr_payload,
                status: PairingStatus::Failed(
                    "Enter the IP address and port shown on the phone, like 192.168.1.20:41234."
                        .into(),
                ),
            });
            return;
        };
        if !pairing::valid_pairing_code(code) {
            self.view.pairing = Some(PairingView {
                qr_payload,
                status: PairingStatus::Failed("The pairing code is 6 digits.".into()),
            });
            return;
        }
        let attempt = self.begin_pairing(qr_payload, PairingStatus::Pairing);
        let adb = self.tool(&self.programs.adb);
        let cancel = self.pairing_cancel.subscribe();
        let code = code.trim().to_owned();
        self.jobs.spawn(async move {
            Job::Pairing(attempt, pair_and_connect(&adb, addr, &code, cancel).await)
        });
    }

    /// Disconnect the selected phone's Wi-Fi connections (USB is untouched).
    pub(super) fn remove_wifi(&mut self) {
        let Some(device) = self
            .view
            .devices
            .iter()
            .find(|d| Some(&d.serial) == self.view.selected.as_ref())
        else {
            return;
        };
        let commands: Vec<Vec<String>> = device
            .connections
            .iter()
            .filter_map(|c| pairing::adb_disconnect_args(c))
            .collect();
        if commands.is_empty() {
            self.view.report(
                super::About::Action,
                "The selected phone has no Wi-Fi connection.",
            );
            return;
        }
        let name = device
            .model
            .clone()
            .unwrap_or_else(|| device.serial.clone())
            .replace('_', " ");
        let adb = self.tool(&self.programs.adb);
        let cancel = self.quit.subscribe();
        self.jobs.spawn(async move {
            let mut failed = 0;
            for args in &commands {
                if adb_text(&adb, args, DISCOVERY_TIMEOUT, cancel.clone()).await.is_err() {
                    failed += 1;
                }
            }
            Job::WifiRemoved(if failed == 0 {
                Ok(format!("Removed Wi-Fi connection to {name}. Use Add phone to connect over Wi-Fi again."))
            } else {
                Err(format!("Could not remove every Wi-Fi connection to {name}. Press Refresh and try again."))
            })
        });
    }

    /// Cancel the previous attempt and start a new one; returns its number.
    pub(super) fn begin_pairing(
        &mut self,
        qr_payload: Option<String>,
        status: PairingStatus,
    ) -> u64 {
        self.pairing_cancel.send_replace(true);
        self.pairing_cancel = watch::channel(false).0;
        self.pairing_attempt += 1;
        self.view.pairing = Some(PairingView { qr_payload, status });
        self.pairing_attempt
    }

    pub(super) fn on_pairing(&mut self, attempt: u64, result: Result<String, String>) {
        if attempt != self.pairing_attempt {
            return;
        }
        let qr_payload = self
            .view
            .pairing
            .as_ref()
            .and_then(|p| p.qr_payload.clone());
        self.view.pairing = Some(PairingView {
            qr_payload,
            status: match result {
                Ok(address) => PairingStatus::Connected(address),
                Err(reason) => PairingStatus::Failed(reason),
            },
        });
    }
}

/// How long a QR code waits to be scanned.
pub const PAIRING_SCAN_TIMEOUT: Duration = Duration::from_secs(120);
/// How long to wait for the phone's connect address after pairing.
const PAIRING_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const PAIRING_POLL: Duration = Duration::from_secs(1);
const PAIR_COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// How long to wait for adb's own automatic connection after pairing.
const AUTO_CONNECT_WAIT: Duration = Duration::from_secs(6);

pub(super) async fn mdns_services(adb: &Tool, cancel: CancelRx) -> Vec<pairing::MdnsService> {
    adb_text(
        adb,
        &pairing::adb_mdns_services_args(),
        DISCOVERY_TIMEOUT,
        cancel,
    )
    .await
    .map(|text| pairing::parse_mdns_services(&text))
    .unwrap_or_default()
}

/// Sleep for `delay`; `false` if cancelled first.
pub(super) async fn wait_or_cancel(delay: Duration, cancel: &mut CancelRx) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => true,
        _ = transport::cancelled(cancel) => false,
    }
}

/// Wait for the phone that scanned `qr` to appear, then pair and connect.
pub(super) async fn qr_pairing(
    adb: &Tool,
    qr: &QrPairing,
    mut cancel: CancelRx,
) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + PAIRING_SCAN_TIMEOUT;
    let addr = loop {
        if let Some(addr) = pairing::find_pairing(&mdns_services(adb, cancel.clone()).await, qr) {
            break addr;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("No phone scanned the code within 2 minutes. Try again.".into());
        }
        if !wait_or_cancel(PAIRING_POLL, &mut cancel).await {
            return Err("Pairing cancelled.".into());
        }
    };
    pair_and_connect(adb, addr, &qr.password, cancel).await
}

/// `adb pair`, then find the phone's wireless debugging address and connect.
pub(super) async fn pair_and_connect(
    adb: &Tool,
    pair_addr: std::net::SocketAddr,
    secret: &str,
    mut cancel: CancelRx,
) -> Result<String, String> {
    let pair_output = adb_text(
        adb,
        &pairing::adb_pair_args(pair_addr, secret),
        PAIR_COMMAND_TIMEOUT,
        cancel.clone(),
    )
    .await?;
    let guid = pairing::parse_pair_guid(&pair_output);
    if !pairing::pair_succeeded(&pair_output) {
        return Err(
            "Pairing failed. Check the code, and that the phone and this computer are on the same Wi-Fi."
                .into(),
        );
    }
    // The connect port differs from the pairing port; the phone announces it.
    let deadline = tokio::time::Instant::now() + PAIRING_CONNECT_TIMEOUT;
    let service = loop {
        if let Some(service) = pairing::find_connect_service(
            &mdns_services(adb, cancel.clone()).await,
            guid.as_deref(),
            pair_addr.ip(),
        ) {
            break service.clone();
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(
                "Paired, but the phone did not announce its Wi-Fi debugging address. Turn Wireless debugging off and on, then press Refresh."
                    .into(),
            );
        }
        if !wait_or_cancel(PAIRING_POLL, &mut cancel).await {
            return Err("Pairing cancelled.".into());
        }
    };
    // adb connects paired phones by itself as soon as it sees them. Running
    // `adb connect` as well would create a second connection to the same
    // phone, so wait for adb's own connection first.
    let auto_serial = pairing::auto_connect_serial(&service.instance);
    let address = service.addr.to_string();
    let deadline = tokio::time::Instant::now() + AUTO_CONNECT_WAIT;
    loop {
        if let Ok(text) = output(adb, phone::adb_devices_args(), cancel.clone()).await {
            if phone::parse_devices(&text)
                .iter()
                .any(|d| d.serial == auto_serial || d.serial == address)
            {
                return Ok(address);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        if !wait_or_cancel(PAIRING_POLL, &mut cancel).await {
            return Err("Pairing cancelled.".into());
        }
    }
    let connect_output = adb_text(
        adb,
        &pairing::adb_connect_args(service.addr),
        PAIR_COMMAND_TIMEOUT,
        cancel,
    )
    .await?;
    if pairing::connect_succeeded(&connect_output) {
        Ok(address)
    } else {
        Err(format!(
            "Paired, but could not connect to {address}. Press Refresh to retry."
        ))
    }
}
