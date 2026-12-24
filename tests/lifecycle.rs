use phone_tray::lifecycle::{
    Lifecycle, TrayMessage, TrayStatus, WindowState, TRAY_ICON_NAME, TRAY_TITLE,
};

#[test]
fn quit_is_requested_once() {
    let mut lc = Lifecycle::new();
    assert!(!lc.quit_requested());
    assert!(lc.request_quit(), "the first request starts shutdown");
    assert!(!lc.request_quit(), "later requests do not start it again");
    lc.on_tray_message(TrayMessage::Quit);
    assert!(lc.quit_requested());
}

#[test]
fn tray_icon_and_title() {
    assert_eq!(TRAY_ICON_NAME, "phone");
    assert_eq!(TRAY_TITLE, "Phone Tray");
}

#[test]
fn no_window_at_startup() {
    let lc = Lifecycle::new();
    assert_eq!(lc.tray, TrayStatus::Unregistered);
    assert_eq!(lc.window, WindowState::Closed);
    assert!(!lc.quitting);
    assert!(!lc.window_is_open());
    assert!(!lc.quit_requested());
    assert!(!lc.fallback_active());

    // Also verify via Default trait
    let lc_def = Lifecycle::default();
    assert_eq!(lc_def, lc);
}

#[test]
fn tray_failure_opens_exactly_one_fallback_and_second_does_not_duplicate() {
    let mut lc = Lifecycle::new();

    // Trigger tray failure
    lc.on_tray_failed();
    assert_eq!(lc.tray, TrayStatus::Failed);
    assert_eq!(lc.window, WindowState::FallbackOpen);
    assert!(lc.window_is_open());
    assert!(lc.fallback_active());
    assert!(!lc.quit_requested());

    // Second failure must be idempotent: does not duplicate or change window state
    lc.on_tray_failed();
    assert_eq!(lc.tray, TrayStatus::Failed);
    assert_eq!(lc.window, WindowState::FallbackOpen);
    assert!(lc.window_is_open());
    assert!(lc.fallback_active());
    assert!(!lc.quit_requested());
}

#[test]
fn open_while_open_does_not_change_state_no_duplicates() {
    let mut lc = Lifecycle::new();
    lc.on_tray_registered();
    assert_eq!(lc.tray, TrayStatus::Registered);
    assert_eq!(lc.window, WindowState::Closed);

    // Open first time
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::Open);
    assert!(lc.window_is_open());
    assert!(!lc.fallback_active());

    // Open second time while already open - state unchanged
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::Open);
    assert!(lc.window_is_open());
    assert!(!lc.fallback_active());

    // Settings while already open - state unchanged
    lc.on_tray_message(TrayMessage::Settings);
    assert_eq!(lc.window, WindowState::Open);
    assert!(lc.window_is_open());
    assert!(!lc.fallback_active());
}

#[test]
fn close_destroys_only_the_window_tray_stays_registered_daemon_not_exiting() {
    let mut lc = Lifecycle::new();
    lc.on_tray_registered();
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::Open);
    assert_eq!(lc.tray, TrayStatus::Registered);

    // Close window
    lc.on_window_closed();
    assert_eq!(lc.window, WindowState::Closed);
    assert!(!lc.window_is_open());
    assert_eq!(lc.tray, TrayStatus::Registered, "tray stays registered");
    assert!(!lc.quit_requested(), "daemon not exiting");
    assert!(!lc.quitting);
}

#[test]
fn reopen_after_close_yields_open_again() {
    let mut lc = Lifecycle::new();
    lc.on_tray_registered();

    // Open -> Close -> Reopen with Open
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::Open);
    lc.on_window_closed();
    assert_eq!(lc.window, WindowState::Closed);
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::Open);
    assert!(lc.window_is_open());

    // Close -> Reopen with Settings
    lc.on_window_closed();
    assert_eq!(lc.window, WindowState::Closed);
    lc.on_tray_message(TrayMessage::Settings);
    assert_eq!(lc.window, WindowState::Open);
    assert!(lc.window_is_open());
}

#[test]
fn quit_requested_true_even_with_window_open() {
    let mut lc = Lifecycle::new();
    lc.on_tray_registered();
    lc.on_tray_message(TrayMessage::Open);
    assert!(lc.window_is_open());
    assert!(!lc.quit_requested());

    // Quit while window is open
    lc.on_tray_message(TrayMessage::Quit);
    assert!(lc.quitting);
    assert!(
        lc.quit_requested(),
        "quit_requested must be true after Quit even with window open"
    );
    assert!(
        lc.window_is_open(),
        "window remains open until closed by UI"
    );

    // Also test Quit with FallbackOpen window
    let mut lc_fallback = Lifecycle::new();
    lc_fallback.on_tray_failed();
    assert!(lc_fallback.fallback_active());
    lc_fallback.on_tray_message(TrayMessage::Quit);
    assert!(lc_fallback.quit_requested());
    assert!(lc_fallback.window_is_open());
}

#[test]
fn quit_then_open_does_not_reopen_quitting_wins() {
    let mut lc = Lifecycle::new();
    lc.on_tray_registered();

    // Quit sent
    lc.on_tray_message(TrayMessage::Quit);
    assert!(lc.quit_requested());
    assert_eq!(lc.window, WindowState::Closed);

    // Attempting Open after Quit must not open window
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::Closed);
    assert!(!lc.window_is_open());
    assert!(lc.quit_requested());

    // Attempting Settings after Quit must not open window
    lc.on_tray_message(TrayMessage::Settings);
    assert_eq!(lc.window, WindowState::Closed);
    assert!(!lc.window_is_open());
    assert!(lc.quit_requested());

    // Attempting on_tray_failed after Quit must not open fallback window
    lc.on_tray_failed();
    assert_eq!(lc.window, WindowState::Closed);
    assert!(!lc.window_is_open());
    assert!(lc.quit_requested());
}

#[test]
fn tray_failed_when_window_already_open() {
    let mut lc = Lifecycle::new();
    lc.on_tray_registered();
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::Open);

    // The open window becomes the fallback: without a tray it must not hide.
    lc.on_tray_failed();
    assert_eq!(lc.tray, TrayStatus::Failed);
    assert_eq!(lc.window, WindowState::FallbackOpen);
    assert!(lc.fallback_active());
}

#[test]
fn a_late_tray_ends_the_fallback_and_a_lost_one_brings_it_back() {
    let mut lc = Lifecycle::new();
    lc.on_tray_failed();
    lc.on_tray_registered();
    assert_eq!(lc.window, WindowState::Open);
    assert!(!lc.fallback_active());
    lc.on_window_closed();
    lc.on_tray_registered();
    assert_eq!(lc.window, WindowState::Closed);
    lc.on_tray_failed();
    lc.on_window_closed();
    lc.on_tray_message(TrayMessage::Open);
    assert_eq!(lc.window, WindowState::FallbackOpen, "still no tray");
}

#[test]
fn fallback_window_closed() {
    let mut lc = Lifecycle::new();
    lc.on_tray_failed();
    assert_eq!(lc.window, WindowState::FallbackOpen);
    assert!(lc.fallback_active());

    // Without a tray it cannot stay closed: it is the only way in.
    lc.on_window_closed();
    assert_eq!(lc.window, WindowState::FallbackOpen);
    assert!(lc.window_is_open());
    assert!(lc.fallback_active());
    assert_eq!(lc.tray, TrayStatus::Failed);
    assert!(!lc.quit_requested());
}

#[test]
fn without_a_tray_a_closed_window_is_still_owed_until_quit() {
    let mut lc = Lifecycle::new();
    lc.on_tray_failed();
    lc.on_window_closed();
    assert_eq!(lc.window, WindowState::FallbackOpen);
    lc.request_quit();
    lc.on_window_closed();
    assert_eq!(lc.window, WindowState::Closed);
}
