//! Single runtime owner. UI sends intent; tagged jobs never mutate UI or launch processes.
//! Every executable (including probes and cleanup) is injected through Programs.
use crate::{
    model::*,
    phone,
    picker::settings_form::SettingsDraft,
    process_group::CleanupTracker,
    storage,
    stream::{process::TokioRunner, session::StreamManager},
    update::install::{self, PendingUpdate},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch, Mutex},
    task::JoinSet,
};

mod actor;
mod capabilities;
mod catalog_flow;
mod discovery;
mod jobs;
mod launch;
mod pairing_flow;
mod screen;
#[cfg(test)]
mod tests;
mod tool;
mod update_flow;

pub use capabilities::scrcpy_help_flags;
use jobs::Job;
pub use pairing_flow::PAIRING_SCAN_TIMEOUT;
pub use update_flow::{AvailableUpdate, UpdatePrograms, UpdateStep, UpdateView};

#[derive(Debug, Clone)]
pub struct Programs {
    pub adb: PathBuf,
    pub scrcpy: PathBuf,
    pub helper: PathBuf,
    /// `None` leaves updates out entirely.
    pub update: Option<UpdatePrograms>,
}
impl Programs {
    /// Extract the compile-time bundle, never search the working directory or PATH for a JAR.
    pub fn bundled(paths: &AppPaths) -> Result<Self, StorageError> {
        let bytes = include_bytes!("../../assets/catalog-helper.jar");
        if !bytes.starts_with(b"PK") {
            return Err(StorageError::Serialize(
                "bundled helper is absent or invalid".into(),
            ));
        }
        let helper = paths.cache_dir.join("bundled/catalog-helper.jar");
        storage::write_private_atomic(&helper, bytes)?;
        Ok(Self {
            adb: "adb".into(),
            scrcpy: "scrcpy".into(),
            helper,
            update: Some(UpdatePrograms::host(std::env::current_exe().ok().and_then(
                |exe| install::managed_install(|key| std::env::var_os(key), &exe),
            ))),
        })
    }
}
#[derive(Debug, Clone)]
pub enum Command {
    Select(String),
    Refresh,
    /// Open `package` from the catalog identified by `tag`. The tag is the
    /// catalog the user clicked in, so a queued intent can never be resolved
    /// against a catalog that replaced it (device or Android user switch).
    OpenTagged {
        tag: crate::model::RequestTag,
        package: String,
    },
    /// Stop one app streaming from one phone (`Device::phone_key`); other
    /// apps keep running.
    Stop {
        phone_key: String,
        package: String,
    },
    Save(Box<SettingsDraft>),
    /// Select the display profile used by later launches (persisted).
    SetProfile(ProfileKind),
    /// Ask GitHub for a newer release now.
    CheckForUpdates,
    /// Hide the banner for the version shown (also after a restart).
    DismissUpdate,
    /// Open the newer release's page in the browser.
    OpenReleasePage,
    /// Download, verify and install the newer release, then start it.
    InstallUpdate,
    /// Show a fresh Wi-Fi pairing QR code and wait for the phone to scan it.
    StartQrPairing,
    /// Pair using the IP:port and 6-digit code shown on the phone.
    PairWithCode {
        address: String,
        code: String,
    },
    /// Stop any pairing in progress and hide the pairing state.
    CancelPairing,
    /// Disconnect every Wi-Fi connection of the selected phone. Does not
    /// unpair it (pairing lives on the phone).
    RemoveWifi,
    /// Darken a streaming phone's own screen (`off`: put it to sleep, or
    /// switch the panel off) or give it back and wake it. `phone_key` is
    /// `Device::phone_key`.
    SetPhoneScreen {
        phone_key: String,
        off: bool,
    },
    /// The window was shown or closed. Until told, it counts as open.
    SetWindowOpen(bool),
    Quit,
}

/// Wi-Fi pairing progress shown by the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingStatus {
    /// QR shown; waiting for the phone to scan it.
    WaitingForScan,
    /// Pairing with a code (or after the scan) and connecting.
    Pairing,
    /// Connected over Wi-Fi at this address.
    Connected(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingView {
    /// QR text for the current attempt (`None` for code pairing only).
    pub qr_payload: Option<String>,
    pub status: PairingStatus,
}
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub devices: Vec<Device>,
    pub selected: Option<String>,
    pub catalog: Option<Arc<CatalogResult>>,
    pub history: History,
    pub settings: Settings,
    /// Streaming apps per physical phone: `Device::phone_key` -> packages.
    /// Always a snapshot of the stream manager, never separately maintained.
    pub active: BTreeMap<String, BTreeSet<String>>,
    pub loading: bool,
    pub launching: bool,
    pub catalog_current: bool,
    pub ready: bool,
    /// Routine progress and results. Never carries a problem.
    pub status: String,
    /// What went wrong and is not put right yet, one per kind, the most
    /// important first. Routine status never replaces any of it.
    pub problems: BTreeMap<About, Problem>,
    /// How many problems were reported; each gets the next number.
    pub problem_count: u64,
    pub warnings: Vec<String>,
    /// Why the last Save failed (shown inside Settings); cleared by the next Save.
    pub settings_error: Option<String>,
    /// Label of the app whose launch is being prepared (while `launching`).
    pub launching_label: Option<String>,
    pub saved_revision: u64,
    pub stopped: bool,
    /// Why cleanup at Quit could not be confirmed.
    pub shutdown_error: Option<String>,
    /// Wi-Fi pairing in progress or just finished; `None` when not pairing.
    pub pairing: Option<PairingView>,
    /// Phones (`Device::phone_key`) whose screen Phone Tray can switch
    /// (Android 15+).
    pub screen_controllable: BTreeSet<String>,
    /// Phones whose screen Phone Tray has switched off.
    pub screen_off: BTreeSet<String>,
    /// Phones with a running app whose own screen sleeps or dozes.
    pub asleep: BTreeSet<String>,
    /// What is known about newer releases.
    pub update: UpdateView,
    /// A verified release to install once shutdown is confirmed.
    pub pending_update: Option<PendingUpdate>,
    /// Phones with a running app known to be awake with the screen Android's.
    /// A phone in none of these three sets has no known state.
    pub screen_on: BTreeSet<String>,
}

/// What a problem is about, which decides when it is over. In order of
/// importance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum About {
    /// The tools Phone Tray needs: over only by a restart.
    Startup,
    /// Something the user asked for: over at their next request.
    Action,
    /// Installing or showing an update: over at the next try.
    Update,
    /// Phone Tray's own care for a phone's screen: over once that works.
    Screen(ScreenChange),
    /// Listing the phones: over once a listing works again.
    Listing,
    /// Loading the app list: over once it loads, or with another phone.
    Apps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScreenChange {
    Off,
    On,
    Sleep,
}

/// A message about something that went wrong, with what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Tells a new problem from one the user already dismissed.
    pub id: u64,
    pub text: String,
}

impl View {
    pub fn report(&mut self, about: About, text: impl Into<String>) {
        let text = text.into();
        // Failing the same way again is not news, except to someone who asked.
        if about != About::Action && self.problems.get(&about).is_some_and(|p| p.text == text) {
            return;
        }
        self.problem_count += 1;
        self.problems.insert(
            about,
            Problem {
                id: self.problem_count,
                text,
            },
        );
    }
    /// Drop the problem about `about`.
    pub fn resolve(&mut self, about: About) {
        self.problems.remove(&about);
    }
}

/// One deadline for cancellation, job joins, and owned-stream confirmation.
pub const COORDINATOR_CLEANUP_TIMEOUT: Duration = Duration::from_secs(12);
impl Default for View {
    fn default() -> Self {
        Self {
            devices: vec![],
            selected: None,
            catalog: None,
            history: History::default(),
            settings: DEFAULT_SETTINGS,
            active: BTreeMap::new(),
            loading: false,
            launching: false,
            catalog_current: false,
            ready: false,
            status: "Checking adb and scrcpy…".into(),
            problems: BTreeMap::new(),
            problem_count: 0,
            warnings: vec![],
            settings_error: None,
            launching_label: None,
            saved_revision: 0,
            stopped: false,
            shutdown_error: None,
            pairing: None,
            screen_controllable: BTreeSet::new(),
            screen_off: BTreeSet::new(),
            asleep: BTreeSet::new(),
            screen_on: BTreeSet::new(),
            update: UpdateView::default(),
            pending_update: None,
        }
    }
}
#[derive(Clone)]
pub struct Bridge {
    pub commands: mpsc::Sender<Command>,
    pub views: watch::Receiver<Arc<View>>,
}
pub fn spawn(paths: AppPaths, programs: Programs) -> Bridge {
    let (commands, rx) = mpsc::channel(32);
    let (tx, views) = watch::channel(Arc::new(View::default()));
    tokio::spawn(Coordinator::new(paths, programs, tx).run(rx));
    Bridge { commands, views }
}
struct Coordinator {
    paths: AppPaths,
    programs: Programs,
    view: View,
    settings: ValidSettings,
    views: watch::Sender<Arc<View>>,
    streams: StreamManager<TokioRunner>,
    stream_rx: mpsc::UnboundedReceiver<StreamEvent>,
    jobs: JoinSet<Job>,
    epoch: u64,
    poll: phone::PollGate,
    /// Whether the window is shown; open until the UI says otherwise.
    window_open: bool,
    discovery_lock: Arc<Mutex<()>>,
    quit: watch::Sender<bool>,
    discovery_cancel: watch::Sender<bool>,
    catalog_cancel: watch::Sender<bool>,
    launch_cancel: watch::Sender<bool>,
    pairing_cancel: watch::Sender<bool>,
    /// Hardware serial per connection serial, for connections seen so far.
    hardware_ids: std::collections::HashMap<String, String>,
    /// Option names the installed scrcpy advertises (from `scrcpy --help`).
    scrcpy_flags: std::collections::BTreeSet<String>,
    /// Connections usable in the last successful device listing.
    authorized_serials: BTreeSet<String>,
    /// Everything known about each phone, by `Device::phone_key`.
    phones: BTreeMap<String, screen::Phone>,
    /// Numbers screen tasks, so results of replaced ones are ignored.
    screen_seq: u64,
    /// Phone key each launched connection streams under.
    serial_key: std::collections::HashMap<String, String>,
    /// Physical phone the user selected (`Device::phone_key`); the selection
    /// follows it across USB and Wi-Fi connections.
    selected_key: Option<String>,
    /// Incremented per pairing attempt; results of older attempts are ignored.
    pairing_attempt: u64,
    catalog_busy: bool,
    update: Option<update_flow::Updater>,
    /// The app-list load that is due.
    load: catalog_flow::Load,
    /// Join failures are retained until shutdown: a runtime whose task panicked
    /// or was cancelled cannot later claim a confirmed clean stop.
    job_failures: Vec<String>,
    /// Unconfirmed local process groups owned by this coordinator only.
    cleanup: CleanupTracker,
}
