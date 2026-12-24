//! Offline executable only. Its sibling files supply all responses; never forwards commands.
use std::{fs, io::Write, path::PathBuf, time::Duration};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(&args[0]).parent().unwrap().to_path_buf();
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("calls"))
        .unwrap();
    // One write per line: several fake processes can log at the same time,
    // and an O_APPEND write is placed atomically, whereas writeln! may split
    // a line into several writes that interleave with another process.
    let line = format!("{}\n", serde_json::to_string(&args[1..]).unwrap());
    log.write_all(line.as_bytes()).unwrap();
    let has = |value: &str| args.iter().any(|a| a == value);
    let action = if has("--help") {
        "help"
    } else if has("version") {
        "version"
    } else if has("devices") {
        "devices"
    } else if has("get-current-user") {
        "user"
    } else if has("mkdir") {
        "mkdir"
    } else if has("push") {
        "push"
    } else if has("display") && has("help") {
        "displayhelp"
    } else if has("display") {
        "screen"
    } else if args.iter().any(|a| a.contains("mWakefulness")) {
        "wakefulness"
    } else if has("KEYCODE_SLEEP") {
        "sleep"
    } else if has("KEYCODE_WAKEUP") {
        "wake"
    } else if has("disconnect") {
        "disconnect"
    } else if has("ro.serialno") {
        "hwid"
    } else if has("mdns") {
        "mdns"
    } else if has("pair") {
        "pair"
    } else if has("connect") {
        "connect"
    } else if has("find") {
        // Checked before "rm": the sweep runs `find ... -exec rm -rf`.
        "sweep"
    } else if has("app_process") {
        "catalog"
    } else if has("rm") {
        "cleanup"
    } else {
        "stream"
    };
    fs::write(root.join(format!("{action}.started")), "yes").unwrap();
    if let Ok(delay) = fs::read_to_string(root.join(format!("{action}.delay"))) {
        std::thread::sleep(Duration::from_millis(delay.trim().parse().unwrap()));
        // Says when a delayed command finished (one that was killed never does).
        let done = format!("{}\n", serde_json::to_string(&["done", action]).unwrap());
        log.write_all(done.as_bytes()).unwrap();
    }
    if root.join(format!("{action}.fail")).exists() {
        std::process::exit(1);
    }
    match action {
        // A stream that prints `stream.output` and fails, if there is one.
        "stream" if root.join("stream.output").exists() => {
            eprint!("{}", fs::read_to_string(root.join("stream.output")).unwrap());
            std::process::exit(1);
        }
        "help" => println!("{}", fs::read_to_string(root.join("help")).unwrap_or_else(|_| "--serial=serial --new-display[=WxH[/DPI]] --start-app=name --max-fps=fps --video-bit-rate=rate --video-codec=codec --no-power-on --no-clipboard-autosync --display-ime-policy=policy --window-title=text --no-audio -x, --flex-display --keep-active -S, --turn-screen-off --legacy-paste --video-buffer=ms -f, --fullscreen --always-on-top --window-borderless --render-fit=mode --no-window-aspect-ratio-lock --no-vd-system-decorations --keyboard=mode --mouse=mode --gamepad=mode --mouse-bind=xxxx[:xxxx] --prefer-text --raw-key-events --no-key-repeat".into())),
        "version" => println!("Fake adb 1"),
        "devices" | "user" | "catalog" => print!("{}", fs::read_to_string(root.join(action)).unwrap()),
        "wakefulness" => print!("{}", fs::read_to_string(root.join("wakefulness")).unwrap_or_else(|_| "  mWakefulness=Awake\n".into())),
        // As on Android: the help is printed and the command then "fails"
        // (`handleDefaultCommands` returns -1). Default: no power-off.
        "displayhelp" => {
            print!("{}", fs::read_to_string(root.join("displayhelp")).unwrap_or_else(|_| "Display manager commands:\n  help\n    Print this help text.\n  set-brightness BRIGHTNESS\n".into()));
            std::io::stdout().flush().unwrap();
            std::process::exit(255);
        }
        // `cmd display` can also report a failure as text only.
        "screen" => print!("{}", fs::read_to_string(root.join("screen")).unwrap_or_default()),
        "disconnect" => println!("disconnected {}", args.last().unwrap()),
        "mdns" | "pair" | "connect" => print!("{}", fs::read_to_string(root.join(action)).unwrap_or_default()),
        // Hardware serial: `hwid.<connection>` if set, else the connection
        // serial itself (each connection then looks like its own phone).
        "hwid" => {
            let serial = args
                .iter()
                .position(|a| a == "-s")
                .and_then(|i| args.get(i + 1))
                .cloned()
                .unwrap_or_default();
            let id = fs::read_to_string(root.join(format!("hwid.{serial}"))).unwrap_or(serial);
            println!("{}", id.trim());
        }
        "stream" => loop { std::thread::sleep(Duration::from_millis(50)); },
        _ => {}
    }
}
