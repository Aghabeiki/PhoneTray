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
    /// The delay before a screen task's next `power-off` passed.
    ScreenDue(u64),
    /// A screen task's `power-off` was answered.
    ScreenOff(u64, Result<(), String>),
    /// One command of a restore task was answered.
    Restored(u64, Result<(), String>),
    /// A screen task was replaced or cancelled.
    ScreenCancelled,
    /// Final result of one pairing attempt: the connected address or why not.
    Pairing(u64, Result<String, String>),
    /// Result of Remove Wi-Fi (user-facing message).
    WifiRemoved(Result<String, String>),
}

/// What preparing a launch found out about, and did to, the phone.
#[derive(Default)]
pub(super) struct Prepared {
    /// The screen control, if it was probed.
    pub(super) control: Option<crate::phone::ScreenControl>,
    /// It was asleep and a wake was sent.
    pub(super) woke: bool,
}
