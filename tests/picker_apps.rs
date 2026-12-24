//! Offline unit tests for `src/picker/apps.rs` search
//! filtering and catalog error text.
//!
//! Everything here is pure — no I/O, no device, no real catalog.

use phone_tray::model::{AppEntry, CatalogError, Orientation};
use phone_tray::picker::apps::{catalog_error_reason, matches_query};

fn entry(package: &str, label: &str) -> AppEntry {
    AppEntry {
        package: package.to_owned(),
        label: label.to_owned(),
        version_code: 1,
        last_update_time: 0,
        icon_png: None,
        orientation: Orientation::Any,
        target_sdk: 0,
        is_game: false,
    }
}

/// The apps the query matches, in input order.
fn filter_apps<'a>(apps: &'a [AppEntry], query: &str) -> Vec<&'a AppEntry> {
    apps.iter().filter(|a| matches_query(a, query)).collect()
}

#[test]
fn filter_matches_by_label_substring_case_insensitively() {
    let apps = vec![
        entry("com.example.one", "Alpha Notes"),
        entry("com.example.two", "beta"),
        entry("com.example.three", "Gamma"),
    ];
    let got = filter_apps(&apps, "ALPH");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].label, "Alpha Notes");
    assert_eq!(got[0].package, "com.example.one");

    // Case-insensitive both directions.
    let got = filter_apps(&apps, "beTa");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].package, "com.example.two");
}

#[test]
fn filter_matches_by_package_substring() {
    let apps = vec![
        entry("com.example.one", "Alpha"),
        entry("org.other.app", "Beta"),
    ];
    let got = filter_apps(&apps, "org.other");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].package, "org.other.app");

    let got = filter_apps(&apps, "COM.EXAMPLE");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].package, "com.example.one");
}

#[test]
fn filter_empty_or_whitespace_query_returns_all_in_order() {
    let apps = vec![
        entry("com.a", "A"),
        entry("com.b", "B"),
        entry("com.c", "C"),
    ];
    for query in ["", "   ", "\t\n"] {
        let got = filter_apps(&apps, query);
        assert_eq!(got.len(), 3, "query {query:?} should return all");
        assert_eq!(
            got.iter().map(|a| a.package.as_str()).collect::<Vec<_>>(),
            ["com.a", "com.b", "com.c"]
        );
    }
}

#[test]
fn filter_no_match_returns_empty() {
    let apps = vec![entry("com.example.one", "Alpha"), entry("com.b", "Beta")];
    assert!(filter_apps(&apps, "zzz-no-such-thing").is_empty());
}

/// Catalog failures become fixed, short text that never carries device output.
#[test]
fn catalog_error_reason_is_short_fixed_text() {
    let raw = "line1 @@APP com.evil.pkg LABEL with raw device text\nline2 garbage";
    for err in [
        CatalogError::Timeout,
        CatalogError::Incomplete {
            reason: raw.to_owned(),
        },
    ] {
        let reason = catalog_error_reason(&err);
        assert!(!reason.is_empty());
        assert!(reason.len() <= 120);
        assert!(!reason.contains('\n'));
        assert!(!reason.contains("com.evil.pkg"));
        assert!(!reason.contains("raw device text"));
    }
}

mod profiles {
    use super::entry;
    use phone_tray::model::{DisplaySize, Orientation, DEFAULT_SETTINGS};
    use phone_tray::picker::apps::supports_profile;

    const PHONE: DisplaySize = DisplaySize {
        width: 1080,
        height: 1920,
        dpi: 420,
    };

    fn app(
        orientation: Orientation,
        target_sdk: u32,
        is_game: bool,
    ) -> phone_tray::model::AppEntry {
        let mut app = entry("com.example.app", "Example");
        app.orientation = orientation;
        app.target_sdk = target_sdk;
        app.is_game = is_game;
        app
    }

    #[test]
    fn unlocked_apps_fit_every_profile() {
        let any = app(Orientation::Any, 30, false);
        for size in [PHONE, DEFAULT_SETTINGS.tablet, DEFAULT_SETTINGS.desktop] {
            assert!(supports_profile(&any, size));
        }
    }

    #[test]
    fn locked_apps_fit_only_matching_shapes() {
        let portrait = app(Orientation::Portrait, 34, false);
        assert!(supports_profile(&portrait, PHONE));
        assert!(!supports_profile(&portrait, DEFAULT_SETTINGS.desktop));
        assert!(!supports_profile(&portrait, DEFAULT_SETTINGS.tablet));

        let landscape = app(Orientation::Landscape, 34, false);
        assert!(!supports_profile(&landscape, PHONE));
        assert!(supports_profile(&landscape, DEFAULT_SETTINGS.desktop));
    }

    #[test]
    fn android_17_overrides_locks_on_large_screens_except_for_games() {
        let modern = app(Orientation::Portrait, 37, false);
        // Desktop 1920x1080@160 is 1080dp wide: a large screen.
        assert!(supports_profile(&modern, DEFAULT_SETTINGS.desktop));
        // Games are exempt from the override.
        assert!(!supports_profile(
            &app(Orientation::Portrait, 37, true),
            DEFAULT_SETTINGS.desktop
        ));
        // API 36 apps may opt out, so their lock is respected.
        assert!(!supports_profile(
            &app(Orientation::Portrait, 36, false),
            DEFAULT_SETTINGS.desktop
        ));
        // A landscape display under 600dp is not a large screen.
        let small_landscape = DisplaySize {
            width: 1920,
            height: 1080,
            dpi: 320,
        };
        assert_eq!(small_landscape.smallest_width_dp(), 540);
        assert!(!supports_profile(&modern, small_landscape));
    }
}
