//! The startup check that adb and scrcpy can run.
use phone_tray::startup::{missing_tools, missing_tools_message};
use std::path::Path;

#[tokio::test]
async fn tools_that_fail_or_do_not_exist_are_missing() {
    let missing = missing_tools(&[
        ("ok", Path::new("true"), &[]),
        ("fails", Path::new("false"), &[]),
        (
            "absent",
            Path::new("/nonexistent/phone-tray-test-tool"),
            &["--version"],
        ),
    ])
    .await;
    assert_eq!(missing, vec!["fails", "absent"]);
}

#[test]
fn message_names_the_missing_tools_and_how_to_install() {
    let text = missing_tools_message(&["adb", "scrcpy"]);
    assert!(text.contains("Missing: adb and scrcpy."));
    assert!(text.contains("sudo pacman -S android-tools scrcpy"));
    assert!(text.contains("sudo dnf install android-tools\n"));
    assert!(text.contains("4.0 or newer"));
    assert!(missing_tools_message(&["scrcpy"]).contains("Missing: scrcpy."));
}
