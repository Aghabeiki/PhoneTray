use super::*;

pub(super) enum Job {
    /// Startup check; on success, every option name scrcpy advertises.
    Capabilities(Result<std::collections::BTreeSet<String>, String>),
    Devices(
        u64,
        Result<Vec<Device>, String>,
        /// Hardware serials learned in this poll: (connection serial, id).
        Vec<(String, String)>,
        Option<Result<UserId, String>>,
    ),
    User(u64, Result<UserId, String>),
    /// Display-only cached catalog, loaded and validated off the actor.
    Cached(u64, Option<CatalogResult>),
    /// Fresh catalog, validated and written to the cache off the actor. The
    /// string is a cache-write error, which never invalidates the catalog.
    Catalog(u64, Result<(CatalogResult, Option<String>), CatalogError>),
    /// Revalidated launch, plus what its preparation found and did.
    Launch(
        RequestTag,
        LaunchRequest,
        Result<LaunchContext, String>,
        Prepared,
    ),
    /// The delay before a screen task asks the phone passed.
    ScreenDue(u64),
    /// The phone's power answer, if it gave one, and its lock, still held.
    ScreenState(u64, Option<String>, tokio::sync::OwnedMutexGuard<()>),
    /// A screen task's `KEYCODE_SLEEP` was answered.
    Slept(u64, Result<(), String>),
    /// A screen task's `power-off` was answered.
    ScreenOff(u64, Result<(), String>),
    /// One command of a restore task was answered.
    Restored(u64, Result<(), String>),
    /// Every step of a "Turn on" task was answered.
    TurnedOn(u64, TurnedOn),
    /// Whether a phone's own screen sleeps, if it could be read; asked by the
    /// listing poll.
    Power(u64, Option<bool>),
    /// GitHub's answer about the latest release.
    UpdateChecked(Result<Option<crate::update::Release>, String>),
    /// The release's files are in the staging folder, or why not.
    UpdateDownloaded(crate::update::Version, Result<(), String>),
    /// The verified release folder, or why not.
    UpdateStaged(crate::update::Version, Result<std::path::PathBuf, String>),
    ReleaseOpened(Result<(), String>),
    /// An update job with nothing to say.
    UpdateQuiet,
    /// A screen task was replaced or cancelled.
    ScreenCancelled,
    /// Final result of one pairing attempt: the connected address or why not.
    Pairing(u64, Result<String, String>),
    /// Result of Remove Wi-Fi (user-facing message).
    WifiRemoved(Result<String, String>),
}

/// What "Turn on" did and found.
pub(super) struct TurnedOn {
    /// Giving the panel back, if it had to be.
    pub(super) panel: Option<Result<(), String>>,
    /// Whether the phone slept, if it could be read.
    pub(super) asleep: Option<bool>,
    /// The wake, if it slept.
    pub(super) wake: Option<Result<(), String>>,
}

/// What preparing a launch found out about, and did to, the phone.
#[derive(Default)]
pub(super) struct Prepared {
    /// The screen control, if it was probed.
    pub(super) control: Option<crate::phone::ScreenControl>,
    /// It was asleep and a wake was sent.
    pub(super) woke: bool,
    /// A wake was sent, whatever the phone's state.
    pub(super) wake_sent: bool,
}
