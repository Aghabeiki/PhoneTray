//! Streaming subsystem: process supervision and session wiring.
pub mod process;
pub mod session;

use std::path::Path;

use crate::model::{
    ArgvError, CommandSpec, InputMode, LaunchTarget, MouseClicks, RenderFit, ScrcpyOptions, Typing,
    ValidSettings, MAX_LABEL_CHARS, MAX_WINDOW_TITLE_CHARS,
};
use crate::pairing::is_wireless_serial;
use crate::settings::{is_valid_package, is_valid_serial, sanitize_display_text};

/// Build the scrcpy window title from the (untrusted) phone name and app label.
///
/// `sanitize_display_text(phone_name, MAX_LABEL_CHARS)` + " — " (U+2014) +
/// `sanitize_display_text(app_label, MAX_LABEL_CHARS)`, then truncated to at
/// most `MAX_WINDOW_TITLE_CHARS` characters. Control characters (including the
/// newline that would split an argv element) are removed by the sanitizer, so
/// the result is always a single safe literal string.
fn window_title(phone_name: &str, app_label: &str) -> String {
    let name = sanitize_display_text(phone_name, MAX_LABEL_CHARS);
    let label = sanitize_display_text(app_label, MAX_LABEL_CHARS);
    let combined = format!("{name} — {label}");
    combined.chars().take(MAX_WINDOW_TITLE_CHARS).collect()
}

/// Build the exact, safe scrcpy argument vector (program NOT included).
///
/// Serial and package are validated with `settings::is_valid_serial` /
/// `settings::is_valid_package`; invalid values are rejected before any
/// argument is emitted. No argument is ever passed through a shell, and no
/// prohibited scrcpy flag is ever produced.
///
/// Exact order:
///   "--serial", <serial>, "--new-display=<w>x<h>/<dpi>" (from the target's
///   profile), "--start-app=<package>",
///   "--max-fps=<fps>", "--video-bit-rate=<n>M" (the Wi-Fi values for a Wi-Fi
///   serial), "--video-codec=h264|h265|av1", "--no-power-on",
///   "--no-clipboard-autosync" (unless clipboard sync is on),
///   "--display-ime-policy=local", "--window-title=<title>", "--no-audio"
///   iff audio is off, then the options of [`scrcpy_option_args`].
pub fn build_scrcpy_args(
    settings: &ValidSettings,
    target: &LaunchTarget,
) -> Result<Vec<String>, ArgvError> {
    if !is_valid_serial(&target.serial) {
        return Err(ArgvError::InvalidSerial);
    }
    if !is_valid_package(&target.package) {
        return Err(ArgvError::InvalidPackage);
    }

    let s = settings.get();
    let title = window_title(&target.phone_name, &target.app_label);

    let mut args = Vec::with_capacity(16);
    args.push("--serial".to_string());
    args.push(target.serial.clone());
    let display = s.display(target.profile);
    args.push(format!(
        "--new-display={}x{}/{}",
        display.width, display.height, display.dpi
    ));
    args.push(format!("--start-app={}", target.package));
    let wifi = is_wireless_serial(&target.serial);
    let (fps, bitrate) = if wifi {
        (s.scrcpy.wifi_max_fps, s.scrcpy.wifi_bitrate_mbps)
    } else {
        (s.max_fps, s.bitrate_mbps)
    };
    args.push(format!("--max-fps={fps}"));
    args.push(format!("--video-bit-rate={bitrate}M"));
    args.push(format!("--video-codec={}", s.codec.key()));
    args.push("--no-power-on".to_string());
    if !s.scrcpy.clipboard_sync {
        args.push("--no-clipboard-autosync".to_string());
    }
    args.push("--display-ime-policy=local".to_string());
    args.push(format!("--window-title={title}"));
    if !s.audio {
        args.push("--no-audio".to_string());
    }
    args.extend(scrcpy_option_args(&s.scrcpy, target, wifi));
    Ok(args)
}

/// Arguments for the scrcpy options of Settings, in a fixed order. Options
/// left at scrcpy's own default add nothing, so the default launch is
/// unchanged.
pub fn scrcpy_option_args(o: &ScrcpyOptions, target: &LaunchTarget, wifi: bool) -> Vec<String> {
    let mut args = Vec::new();
    let mut push = |arg: &str| args.push(arg.to_string());
    if o.flex(target.profile) {
        push("--flex-display");
    }
    if o.keep_awake {
        push("--keep-active");
    }
    if target.turn_screen_off {
        push("--turn-screen-off");
    }
    if o.clipboard_sync && o.legacy_paste {
        push("--legacy-paste");
    }
    if wifi && o.wifi_buffer_ms > 0 {
        push(&format!("--video-buffer={}", o.wifi_buffer_ms));
    }
    if o.fullscreen {
        push("--fullscreen");
    }
    if o.always_on_top {
        push("--always-on-top");
    }
    if o.borderless {
        push("--window-borderless");
    }
    match o.render_fit {
        RenderFit::Auto => {}
        RenderFit::Letterbox => push("--render-fit=letterbox"),
        RenderFit::Stretched => push("--render-fit=stretched"),
        RenderFit::Unscaled => push("--render-fit=unscaled"),
    }
    if !o.aspect_lock {
        push("--no-window-aspect-ratio-lock");
    }
    if o.hide_system_bars {
        push("--no-vd-system-decorations");
    }
    if o.keyboard == InputMode::Physical {
        push("--keyboard=uhid");
    }
    if o.mouse == InputMode::Physical {
        push("--mouse=uhid");
    }
    if o.gamepad {
        push("--gamepad=uhid");
    }
    // scrcpy's default bindings depend on the mouse mode: shortcuts first for
    // the standard mouse, clicks to the app first for a physical one. Only
    // pass bindings that differ from that default.
    match (o.mouse_clicks, o.mouse) {
        (MouseClicks::App, InputMode::Standard) => push("--mouse-bind=++++:bhsn"),
        (MouseClicks::Shortcuts, InputMode::Physical) => push("--mouse-bind=bhsn:++++"),
        _ => {}
    }
    match o.typing {
        Typing::Auto => {}
        Typing::Text => push("--prefer-text"),
        Typing::Keys => push("--raw-key-events"),
    }
    if !o.key_repeat {
        push("--no-key-repeat");
    }
    args
}

/// Build a full `CommandSpec` (program + safe arguments) for scrcpy.
pub fn scrcpy_command(
    program: &Path,
    settings: &ValidSettings,
    target: &LaunchTarget,
) -> Result<CommandSpec, ArgvError> {
    let args = build_scrcpy_args(settings, target)?;
    Ok(CommandSpec {
        program: program.to_path_buf(),
        args,
    })
}

/// Lines of a failed stream's output shown to the user, and characters per line.
const ERROR_LINES: usize = 3;
const ERROR_LINE_CHARS: usize = 160;

/// What to show of a failed stream's output: scrcpy's last `ERROR` lines,
/// else its last line.
pub fn error_reason(output_tail: &str) -> String {
    let lines: Vec<String> = output_tail
        .lines()
        .map(|line| sanitize_display_text(line, ERROR_LINE_CHARS))
        .filter(|line| !line.is_empty())
        .collect();
    let mut shown: Vec<&str> = lines
        .iter()
        .rev()
        .filter(|line| line.contains("ERROR:"))
        .take(ERROR_LINES)
        .map(String::as_str)
        .collect();
    shown.reverse();
    if shown.is_empty() {
        shown.extend(lines.last().map(String::as_str));
    }
    if shown.is_empty() {
        return "scrcpy printed nothing about why.".into();
    }
    shown.join("\n")
}
