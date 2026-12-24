//! What the user is shown of a failed stream's output (scrcpy 5.0.1).
use phone_tray::stream::error_reason;

const STARTUP: &str = "scrcpy 5.0.1 <https://github.com/Genymobile/scrcpy>\n\
INFO: ADB device found:\n\
INFO:     --> (tcpip)  192.168.1.5:5555                device  Pixel_11_Pro\n\
/usr/share/scrcpy/scrcpy-server: 1 file pushed, 0 skipped. 210.4 MB/s (90980 bytes in 0.000s)\n\
[server] INFO: Device: [Google] google Pixel 11 Pro (Android 16)\n";

#[test]
fn the_error_lines_are_shown_not_the_start_of_the_output() {
    let tail = format!(
        "{STARTUP}[server] ERROR: Could not create virtual display\n\
         java.lang.SecurityException: Requires ADD_TRUSTED_DISPLAY\n\
         \tat android.os.Parcel.createExceptionOrNull(Parcel.java:3263)\n\
         ERROR: Server connection failed\n"
    );
    assert_eq!(
        error_reason(&tail),
        "[server] ERROR: Could not create virtual display\nERROR: Server connection failed"
    );
}

#[test]
fn only_the_last_three_error_lines_are_shown() {
    let tail =
        "ERROR: number 1\nERROR: number 2\nERROR: number 3\nERROR: number 4\nERROR: number 5\n";
    assert_eq!(
        error_reason(tail),
        "ERROR: number 3\nERROR: number 4\nERROR: number 5"
    );
}

#[test]
fn without_an_error_line_the_last_line_is_shown() {
    let tail = format!("{STARTUP}WARN: Device disconnected\r\n\n  \n");
    assert_eq!(error_reason(&tail), "WARN: Device disconnected");
}

#[test]
fn no_output_is_said_plainly() {
    for tail in ["", "\n \r\n"] {
        assert_eq!(error_reason(tail), "scrcpy printed nothing about why.");
    }
}

#[test]
fn lines_are_sanitized_and_bounded() {
    let tail = format!("ERROR: a\u{1b}[31m\u{202e}b\nERROR: {}\n", "x".repeat(5000));
    let shown = error_reason(&tail);
    assert!(shown.starts_with("ERROR: a[31mb\nERROR: xxx"), "{shown:?}");
    assert_eq!(shown.lines().nth(1).unwrap().chars().count(), 160);
}
