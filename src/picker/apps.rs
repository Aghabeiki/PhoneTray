//! App search, layout support and the catalog error text shown to the user.
//!
//! Pure view-derivation only: recents/rest splitting, dedup and the
//! 8-visible cap stay in `crate::storage::history::split_apps`, and icon
//! cache I/O stays in `crate::storage::icon_cache`. This module does no I/O.

use crate::model::{counted, AppEntry, CatalogError, DisplaySize, Orientation};

/// Case-insensitive label OR package substring match. An empty `query`
/// (after trim) matches every app. This is the matcher the picker UI uses.
pub fn matches_query(app: &AppEntry, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    needle.is_empty()
        || app.label.to_lowercase().contains(&needle)
        || app.package.to_lowercase().contains(&needle)
}

/// Lowest targetSdk whose orientation lock Android ignores on large screens
/// with no opt-out (Android 17, API 37). API 36 apps can still opt out, so
/// they are treated as respecting their lock.
pub const LARGE_SCREEN_OVERRIDE_SDK: u32 = 37;
/// Smallest width (dp) from which Android counts a display as a large screen.
pub const LARGE_SCREEN_MIN_DP: u32 = 600;

/// Whether `app` can be opened in a display of `size`.
///
/// An unlocked app fits any profile. A portrait- or landscape-locked app fits
/// a profile of the same shape. Otherwise it still fits when Android itself
/// overrides the lock: the app targets API 37 or newer, is not a game, and
/// the display is a large screen (smallest width at least 600dp).
pub fn supports_profile(app: &AppEntry, size: DisplaySize) -> bool {
    let shape_matches = match app.orientation {
        Orientation::Any => true,
        Orientation::Portrait => !size.is_landscape(),
        Orientation::Landscape => size.is_landscape(),
    };
    shape_matches
        || (app.target_sdk >= LARGE_SCREEN_OVERRIDE_SDK
            && !app.is_game
            && size.smallest_width_dp() >= LARGE_SCREEN_MIN_DP)
}

/// Short reason shown on an app the selected profile cannot open.
pub fn orientation_hint(app: &AppEntry) -> &'static str {
    match app.orientation {
        Orientation::Portrait => "Portrait only",
        Orientation::Landscape => "Landscape only",
        Orientation::Any => "Not supported",
    }
}

/// Fixed, user-facing text per catalog failure. Deliberately does NOT embed
/// any `Display` text of the error: variants like `Incomplete`/`Io` carry
/// untrusted device/catalog content that must never reach the banner.
pub fn catalog_error_reason(err: &CatalogError) -> String {
    match err {
        CatalogError::TotalTooLarge => "The phone sent too much data.".to_owned(),
        CatalogError::TooManyApps => "The phone reported too many apps.".to_owned(),
        CatalogError::Truncated => "The list was cut off. Press Refresh.".to_owned(),
        CatalogError::Incomplete { .. } => "The list was incomplete. Press Refresh.".to_owned(),
        CatalogError::MalformedDone => "The list ended unexpectedly. Press Refresh.".to_owned(),
        CatalogError::CountMismatch { expected, seen } => {
            let apps = counted(*expected as usize, "app");
            format!("Only {seen} of {apps} arrived. Press Refresh.")
        }
        CatalogError::Timeout => "The phone took too long. Unlock it and press Refresh.".to_owned(),
        CatalogError::Cancelled => "Loading was cancelled. Press Refresh.".to_owned(),
        CatalogError::Io(_) => {
            "The connection to the phone failed. Check it and press Refresh.".to_owned()
        }
        CatalogError::Stale => "The list is out of date and will reload.".to_owned(),
    }
}
