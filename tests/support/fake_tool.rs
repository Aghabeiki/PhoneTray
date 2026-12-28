//! Offline executable only. Its sibling files supply all responses; never forwards commands.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
/// The updater's tools, told apart by the name they are linked under. Each
/// call is logged to `updates`. `curl` answers a URL with the file
/// `web.<last part of the URL>`; `<name>.fail` and `<name>.delay` as below.
fn update_tool(name: &str, root: &Path, args: &[String]) -> ! {
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("updates"))
        .unwrap();
    let mut line = vec![name.to_owned()];
    line.extend_from_slice(&args[1..]);
    let line = format!("{}\n", serde_json::to_string(&line).unwrap());
    log.write_all(line.as_bytes()).unwrap();
    if let Ok(delay) = fs::read_to_string(root.join(format!("{name}.delay"))) {
        std::thread::sleep(Duration::from_millis(delay.trim().parse().unwrap()));
        // Says that a delayed call was not killed.
        fs::write(root.join(format!("{name}.done")), "yes").unwrap();
    }
    if root.join(format!("{name}.fail")).exists() {
        std::process::exit(22);
    }
    if name == "curl" {
        let file = args.last().unwrap().rsplit('/').next().unwrap();
        let Ok(body) = fs::read(root.join(format!("web.{file}"))) else {
            std::process::exit(22);
        };
        std::io::stdout().write_all(&body).unwrap();
        std::io::stdout().flush().unwrap();
    }
    std::process::exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(&args[0]).parent().unwrap().to_path_buf();
    let name = Path::new(&args[0]).file_name().unwrap().to_str().unwrap();
    if ["curl", "xdg-open", "notify-send"].contains(&name) {
        update_tool(name, &root, &args);
    }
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
    } else if args.iter().any(|a| a.contains("groupId")) {
        "power"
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
    let serial = args
        .iter()
        .position(|a| a == "-s")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_default();
    // The phone behind this connection: `hwid.<connection>`, so USB and Wi-Fi
    // of one phone share its state.
    let id = phone_id(&root, &serial);
    let group0 = root.join(format!("group0.{id}"));
    // As it is when asked, however late the answer.
    let power = fs::read_to_string(root.join(format!("power.{serial}")))
        .or_else(|_| fs::read_to_string(root.join("power")))
        .unwrap_or_else(|_| power_groups(&root, &id));
    fs::write(root.join(format!("{action}.started")), "yes").unwrap();
    if let Ok(delay) = fs::read_to_string(root.join(format!("{action}.delay"))) {
        std::thread::sleep(Duration::from_millis(delay.trim().parse().unwrap()));
        // Says when a delayed command finished (one that was killed never does).
        let done = format!("{}\n", serde_json::to_string(&["done", action]).unwrap());
        log.write_all(done.as_bytes()).unwrap();
    }
    let once = fs::remove_file(root.join(format!("{action}.fail_once"))).is_ok();
    if once || root.join(format!("{action}.fail")).exists() {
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
        "power" => print!("{power}"),
        // Wake and sleep change the phone's own screen only, as measured; a
        // scripted `power` answer is stale from then on.
        "wake" | "sleep" => {
            let _ = fs::remove_file(root.join(format!("power.{serial}")));
            let _ = fs::remove_file(root.join("power"));
            let state = if action == "wake" { "awake" } else { "asleep" };
            fs::write(&group0, state).unwrap();
            if action == "wake" {
                fs::write(root.join(format!("panel.{id}")), "on").unwrap();
            }
        }
        // As on Android: the help is printed and the command then "fails"
        // (`handleDefaultCommands` returns -1). Default: no power-off.
        "displayhelp" => {
            print!("{}", fs::read_to_string(root.join("displayhelp")).unwrap_or_else(|_| "Display manager commands:\n  help\n    Print this help text.\n  set-brightness BRIGHTNESS\n".into()));
            std::io::stdout().flush().unwrap();
            std::process::exit(255);
        }
        // `cmd display` can also report a failure as text only.
        // With `panel.stubborn` the panel comes back on by itself, as on the
        // Pixel: nothing but the command count can tell.
        "screen" => {
            let off = has("power-off") && !root.join("panel.stubborn").exists();
            let panel = if off { "off" } else { "on" };
            fs::write(root.join(format!("panel.{id}")), panel).unwrap();
            print!("{}", fs::read_to_string(root.join("screen")).unwrap_or_default());
        }
        "disconnect" => println!("disconnected {}", args.last().unwrap()),
        "mdns" | "pair" | "connect" => print!("{}", fs::read_to_string(root.join(action)).unwrap_or_default()),
        // Hardware serial: `hwid.<connection>` if set, else the connection
        // serial itself (each connection then looks like its own phone).
        "hwid" => {
            let id = fs::read_to_string(root.join(format!("hwid.{serial}"))).unwrap_or(serial);
            println!("{}", id.trim());
        }
        "stream" => {
            let serial = args
                .iter()
                .position(|a| a == "--serial")
                .and_then(|i| args.get(i + 1))
                .cloned()
                .unwrap_or_default();
            let id = phone_id(&root, &serial);
            let mut streams = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("streams"))
                .unwrap();
            let line = format!("{id} {} {}\n", std::process::id(), now_ms());
            streams.write_all(line.as_bytes()).unwrap();
            loop {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        _ => {}
    }
}

fn phone_id(root: &Path, serial: &str) -> String {
    fs::read_to_string(root.join(format!("hwid.{serial}")))
        .map_or_else(|_| serial.to_owned(), |id| id.trim().to_owned())
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
}

/// The app's virtual display has a power group of its own while a stream
/// runs: after `appgroup.delay` ms, or never with `appgroup.none`.
fn app_group_awake(root: &Path, id: &str) -> bool {
    if root.join("appgroup.none").exists() {
        return false;
    }
    let delay: u128 =
        fs::read_to_string(root.join("appgroup.delay")).map_or(0, |ms| ms.trim().parse().unwrap());
    fs::read_to_string(root.join("streams"))
        .unwrap_or_default()
        .lines()
        .any(|line| {
            let mut parts = line.split(' ');
            let (Some(phone), Some(pid), Some(started)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return false;
            };
            phone == id
                && Path::new("/proc").join(pid).exists()
                && now_ms() >= started.parse::<u128>().unwrap() + delay
        })
}

/// The filtered `dumpsys power` of Android 16.
fn power_groups(root: &Path, id: &str) -> String {
    let asleep = fs::read_to_string(root.join(format!("group0.{id}")))
        .is_ok_and(|state| state.trim() == "asleep");
    let app = app_group_awake(root, id);
    let global = if asleep && !app { "Asleep" } else { "Awake" };
    let own = if asleep { 3 } else { 1 };
    let mut text = format!("  mWakefulness={global}\n    groupId: 0\n      mWakefulness={own}\n");
    if app {
        text.push_str("    groupId: 7\n      mWakefulness=1\n");
    }
    text
}
