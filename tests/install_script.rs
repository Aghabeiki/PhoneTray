//! `scripts/install.sh` against fake `scrcpy`, `adb`, `flatpak` and KDE tools on
//! a private PATH, HOME and XDG directories: nothing real is installed or
//! changed. The home path has a space, like some users' do.
//!
//! The tests take one lock: they write executables and then run them, which
//! must not overlap with another thread starting a process (`ETXTBSY`).
#[path = "support/scratch.rs"]
mod scratch_guard;
use phone_tray::startup::{acquire_singleton_lock, LockOutcome};
use scratch_guard::Scratch;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, MutexGuard},
};

const ID: &str = "io.gitlab.amin_aghabeiki.PhoneTray";
static SERIAL: Mutex<()> = Mutex::new(());

/// The real commands the scripts may use.
const HOST_TOOLS: [&str; 24] = [
    "awk",
    "mktemp",
    "sort",
    "python3",
    "bash",
    "dirname",
    "basename",
    "sha256sum",
    "mkdir",
    "cp",
    "mv",
    "rm",
    "rmdir",
    "cat",
    "chmod",
    "cmp",
    "date",
    "flock",
    "grep",
    "tr",
    "paste",
    "sed",
    "touch",
    "readlink",
];

const NEW_SCRCPY: &str =
    "--new-display --display-ime-policy=value --keep-active -x, --flex-display";

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// One private computer: a release folder, a home and fake tools.
struct Sandbox {
    scratch: Scratch,
    _serial: MutexGuard<'static, ()>,
}

struct Run {
    ok: bool,
    out: String,
}

impl Sandbox {
    fn new() -> Self {
        Self::with_home("the home")
    }

    fn with_home(home: &str) -> Self {
        let serial = SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let scratch = Scratch::new_in(Path::new(env!("CARGO_TARGET_TMPDIR")), "install");
        let sandbox = Sandbox {
            scratch,
            _serial: serial,
        };
        let bin = sandbox.root("bin");
        fs::create_dir_all(&bin).unwrap();
        for tool in HOST_TOOLS {
            let real = ["/usr/bin", "/bin"]
                .iter()
                .map(|dir| Path::new(dir).join(tool))
                .find(|path| path.exists())
                .unwrap_or_else(|| panic!("{tool} not found"));
            std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
        }
        script(&bin.join("adb"), "exit 0");
        sandbox.scrcpy(Some(NEW_SCRCPY));
        // A flatpak with one user app, present while `flatpak-installed` is.
        let state = sandbox.root("").display().to_string();
        script(
            &bin.join("flatpak"),
            &format!(
                r#"echo "$*" >> '{state}/flatpak.log'
case "$1 $2" in
  "info --user") [ -e '{state}/flatpak-installed' ] ;;
  "info --system") [ -e '{state}/flatpak-system' ] ;;
  "ps --columns=application") [ -e '{state}/flatpak-running' ] && echo {ID}; exit 0 ;;
  "uninstall --user")
    [ -e '{state}/flatpak-uninstall-fails' ] && exit 1
    rm '{state}/flatpak-installed' ;;
esac"#
            ),
        );
        // The KConfig tools, logged and then stood in for.
        let kconfig = sandbox.root("kconfig");
        fs::create_dir_all(&kconfig).unwrap();
        for tool in ["kwriteconfig6", "kreadconfig6"] {
            let stand_in = kconfig.join(tool);
            fs::copy(repo("tests/support/kconfig_stand_in.py"), &stand_in).unwrap();
            fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o755)).unwrap();
            let stand_in = stand_in.display();
            script(
                &bin.join(tool),
                &format!("echo \"$*\" >> '{state}/{tool}.log'\nexec '{stand_in}' \"$@\""),
            );
        }
        sandbox.kwin("6.8.4");
        // No KWin is running; a reload has nothing to reach either.
        script(&bin.join("dbus-send"), "exit 1");
        fs::create_dir_all(sandbox.root(home)).unwrap();
        fs::write(sandbox.root("home-name"), home).unwrap();
        sandbox.release();
        sandbox
    }

    fn root(&self, path: &str) -> PathBuf {
        self.scratch.path().join(path)
    }

    fn home(&self) -> PathBuf {
        self.root(&fs::read_to_string(self.root("home-name")).unwrap())
    }

    fn kwin(&self, version: &str) {
        script(
            &self.root("bin/kwin_wayland"),
            &format!("echo 'kwin {version}'"),
        );
    }

    fn scrcpy(&self, options: Option<&str>) {
        let path = self.root("bin/scrcpy");
        let _ = fs::remove_file(&path);
        if let Some(options) = options {
            script(&path, &format!("echo '{options}'"));
        }
    }

    /// The release folder as `scripts/build-release.sh` lays it out.
    fn release(&self) {
        let dir = self.root("release folder");
        fs::create_dir_all(&dir).unwrap();
        let files = [
            ("scripts/install.sh", "install.sh".to_owned()),
            ("scripts/kwin-rule.sh", "kwin-rule.sh".to_owned()),
            (
                "packaging/io.gitlab.amin_aghabeiki.PhoneTray.desktop",
                format!("{ID}.desktop"),
            ),
            (
                "packaging/io.gitlab.amin_aghabeiki.PhoneTray.metainfo.xml",
                format!("{ID}.metainfo.xml"),
            ),
            ("assets/phone-tray.png", format!("{ID}.png")),
            ("LICENSE", "LICENSE".to_owned()),
            ("THIRD-PARTY-LICENSES", "THIRD-PARTY-LICENSES".to_owned()),
        ];
        for (from, to) in &files {
            fs::copy(repo(from), dir.join(to)).unwrap();
        }
        fs::write(dir.join("phone-tray"), "the new binary\n").unwrap();
        let mut names: Vec<String> = files.iter().map(|(_, to)| to.clone()).collect();
        names.push("phone-tray".to_owned());
        let sums = Command::new("sha256sum")
            .args(&names)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(sums.status.success());
        fs::write(dir.join("SHA256SUMS"), sums.stdout).unwrap();
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_script(&self.root("release folder/install.sh"), args)
    }

    fn run_script(&self, installer: &Path, args: &[&str]) -> Run {
        self.run_env(installer, args, &[])
    }

    fn run_env(&self, installer: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
        let output = Command::new(self.root("bin/bash"))
            .arg(installer)
            .args(args)
            .current_dir(self.scratch.path())
            .env_clear()
            .env("PATH", self.root("bin"))
            .env("HOME", self.home())
            .env("PHONE_TRAY_NO_RECONFIGURE", "1")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        Run {
            ok: output.status.success(),
            out: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        }
    }

    fn installs(&self, args: &[&str]) -> Run {
        let run = self.run(args);
        assert!(run.ok, "{}", run.out);
        run
    }

    fn refuses(&self, args: &[&str], why: &str) {
        let before = self.snapshot();
        let run = self.run(args);
        assert!(!run.ok && run.out.contains(why), "{why}: {}", run.out);
        assert_eq!(self.snapshot(), before, "nothing may change: {}", run.out);
    }

    /// Every file under the home, with its contents.
    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    out.push((path.clone(), Vec::new()));
                    walk(&path, out);
                } else {
                    out.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.home(), &mut out);
        out.sort();
        out
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.root(name)).unwrap_or_default()
    }

    fn at(&self, path: &str) -> PathBuf {
        self.home().join(path)
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.at(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// The Flatpak installed, with its data and its autostart entry.
    fn flatpak(&self) {
        fs::write(self.root("flatpak-installed"), "").unwrap();
        self.put(&flat("config/phone-tray/config.toml"), "flatpak settings\n");
        self.put(
            &flat(".local/state/phone-tray/history.json"),
            "flatpak recents\n",
        );
        self.put(
            AUTOSTART,
            &format!("[Desktop Entry]\nExec=flatpak run {ID}\n"),
        );
    }

    /// Backups of `path` made by the migration.
    fn backups(&self, path: &str) -> Vec<String> {
        let path = self.at(path);
        let prefix = format!(
            "{}.before-flatpak-",
            path.file_name().unwrap().to_str().unwrap()
        );
        let Ok(entries) = fs::read_dir(path.parent().unwrap()) else {
            return Vec::new();
        };
        entries
            .map(|e| e.unwrap())
            .filter(|e| e.file_name().to_str().unwrap().starts_with(&prefix))
            .map(|e| fs::read_to_string(e.path()).unwrap())
            .collect()
    }
}

fn flat(path: &str) -> String {
    format!(".var/app/{ID}/{path}")
}

const BINARY: &str = ".local/bin/phone-tray";
const CONFIG: &str = ".config/phone-tray/config.toml";
const HISTORY: &str = ".local/state/phone-tray/history.json";
const AUTOSTART: &str = ".config/autostart/io.gitlab.amin_aghabeiki.PhoneTray.desktop";
const MENU: &str = ".local/share/applications/io.gitlab.amin_aghabeiki.PhoneTray.desktop";
const INSTALLED: [&str; 7] = [
    BINARY,
    MENU,
    AUTOSTART,
    ".local/share/icons/hicolor/64x64/apps/io.gitlab.amin_aghabeiki.PhoneTray.png",
    ".local/share/metainfo/io.gitlab.amin_aghabeiki.PhoneTray.metainfo.xml",
    ".local/share/licenses/io.gitlab.amin_aghabeiki.PhoneTray/LICENSE",
    ".local/share/licenses/io.gitlab.amin_aghabeiki.PhoneTray/THIRD-PARTY-LICENSES",
];

/// What a desktop entry's `Exec` starts: the string escapes, then the quoting
/// rules of the Desktop Entry Specification, then `%%`.
fn exec_program(entry: &str) -> String {
    let value = entry
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))
        .expect("an Exec line");
    let mut unescaped = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        unescaped.push(if c == '\\' { chars.next().unwrap() } else { c });
    }
    let inner = unescaped
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .expect("a quoted program");
    let mut program = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => program.push(chars.next().unwrap()),
            '"' | '`' | '$' => panic!("unescaped {c} in {value}"),
            '%' => assert_eq!(chars.next(), Some('%'), "{value}"),
            _ => {}
        }
        if !matches!(c, '\\') {
            program.push(c);
        }
    }
    program
}

#[test]
fn a_fresh_install_puts_everything_in_the_home_and_twice_is_the_same() {
    let sandbox = Sandbox::new();
    let run = sandbox.installs(&[]);
    for path in INSTALLED {
        assert!(sandbox.at(path).is_file(), "{path}: {}", run.out);
    }
    assert_eq!(sandbox.read(BINARY), "the new binary\n");
    let mode = fs::metadata(sandbox.at(BINARY)).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o755);
    let program = sandbox.at(BINARY).display().to_string();
    for entry in [MENU, AUTOSTART] {
        assert_eq!(exec_program(&sandbox.read(entry)), program);
        if Path::new("/usr/bin/desktop-file-validate").exists() {
            let check = Command::new("/usr/bin/desktop-file-validate")
                .arg(sandbox.at(entry))
                .output()
                .unwrap();
            assert!(check.status.success(), "{check:?}");
        }
    }
    assert!(run.out.contains("not in your PATH"), "{}", run.out);
    assert!(sandbox
        .log("kwriteconfig6.log")
        .contains("phone-tray-popup"));
    assert!(!sandbox.log("flatpak.log").contains("uninstall"));

    let before = sandbox.snapshot();
    sandbox.installs(&[]);
    assert_eq!(sandbox.snapshot(), before);
}

#[test]
fn a_home_with_characters_special_to_desktop_files_is_quoted() {
    let sandbox = Sandbox::with_home(r#"a $b "c" `d` \e 100% ;&'f"#);
    sandbox.installs(&[]);
    assert_eq!(
        exec_program(&sandbox.read(MENU)),
        sandbox.at(BINARY).display().to_string()
    );
}

#[test]
fn the_installer_accepts_only_a_scrcpy_the_app_works_with() {
    let sandbox = Sandbox::new();
    // What scrcpy 3.1 and 3.3 list, as far as it matters here.
    for options in ["--new-display", "--new-display --display-ime-policy=value"] {
        sandbox.scrcpy(Some(options));
        sandbox.refuses(&[], "needs scrcpy 4.0 or newer");
    }
    sandbox.scrcpy(None);
    sandbox.refuses(&[], "Missing: scrcpy");
    sandbox.scrcpy(Some(NEW_SCRCPY));
    fs::remove_file(sandbox.root("bin/adb")).unwrap();
    sandbox.refuses(&[], "Missing: adb");
}

#[test]
fn a_checksum_mismatch_or_a_missing_list_leaves_nothing_behind() {
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    fs::write(sandbox.root("release folder/phone-tray"), "damaged").unwrap();
    sandbox.refuses(&[], "Checksum mismatch");
    fs::remove_file(sandbox.root("release folder/SHA256SUMS")).unwrap();
    sandbox.refuses(&[], "SHA256SUMS");
    assert!(!sandbox.log("flatpak.log").contains("uninstall"));
}

#[test]
fn a_running_phone_tray_is_never_touched() {
    for cache in [".cache/phone-tray".to_owned(), flat("cache/phone-tray")] {
        let sandbox = Sandbox::new();
        sandbox.flatpak();
        sandbox.put(&format!("{cache}/phone-tray.lock"), "");
        let lock = sandbox.at(&format!("{cache}/phone-tray.lock"));
        // The lock the app itself holds while it runs.
        let held = acquire_singleton_lock(&lock).unwrap();
        assert!(matches!(held, LockOutcome::Acquired(_)));
        sandbox.refuses(&[], "Choose Quit");
        sandbox.refuses(&["--uninstall"], "Choose Quit");
        drop(held);
        // A lock file left behind does not count.
        sandbox.installs(&[]);
    }
    let sandbox = Sandbox::new();
    fs::write(sandbox.root("flatpak-running"), "").unwrap();
    sandbox.refuses(&[], "Choose Quit");
}

#[test]
fn uninstall_removes_what_was_installed_and_keeps_the_settings() {
    let sandbox = Sandbox::new();
    sandbox.installs(&[]);
    sandbox.put(CONFIG, "mine\n");
    sandbox.installs(&["--uninstall"]);
    for path in INSTALLED {
        assert!(!sandbox.at(path).exists(), "{path}");
    }
    assert_eq!(sandbox.read(CONFIG), "mine\n");
    assert!(sandbox.log("kwriteconfig6.log").contains("--delete"));
    sandbox.installs(&["--uninstall"]);
}

#[test]
fn bin_uses_that_binary_and_uninstall_leaves_it() {
    let sandbox = Sandbox::new();
    sandbox.put(".cargo/bin/phone-tray", "from cargo\n");
    let cargo_bin = sandbox.at(".cargo/bin/phone-tray");
    fs::set_permissions(&cargo_bin, fs::Permissions::from_mode(0o755)).unwrap();
    sandbox.refuses(&["--bin", "nowhere"], "nowhere");
    // From a checkout there is no release folder around the script.
    let run = sandbox.run_script(
        &repo("scripts/install.sh"),
        &["--bin", cargo_bin.to_str().unwrap()],
    );
    assert!(run.ok, "{}", run.out);
    assert!(!sandbox.at(BINARY).exists());
    for entry in [MENU, AUTOSTART] {
        assert_eq!(
            exec_program(&sandbox.read(entry)),
            cargo_bin.display().to_string()
        );
    }
    sandbox.installs(&["--uninstall"]);
    assert!(!sandbox.at(MENU).exists());
    assert_eq!(sandbox.read(".cargo/bin/phone-tray"), "from cargo\n");

    // Even where the release would have put its own.
    sandbox.put(BINARY, "cargo --root\n");
    fs::set_permissions(sandbox.at(BINARY), fs::Permissions::from_mode(0o755)).unwrap();
    sandbox.installs(&["--bin", sandbox.at(BINARY).to_str().unwrap()]);
    sandbox.installs(&["--uninstall"]);
    assert_eq!(sandbox.read(BINARY), "cargo --root\n");
}

#[test]
fn a_checkout_without_bin_says_what_to_do() {
    let sandbox = Sandbox::new();
    let run = sandbox.run_script(&repo("scripts/install.sh"), &[]);
    assert!(!run.ok && run.out.contains("--bin"), "{}", run.out);
    assert!(sandbox.snapshot().is_empty());
}

#[test]
fn autostart_and_the_kde_rule_can_be_left_out() {
    let sandbox = Sandbox::new();
    sandbox.installs(&["--no-autostart", "--no-kwin-rule"]);
    assert!(!sandbox.at(AUTOSTART).exists());
    assert!(sandbox.at(MENU).exists());
    assert_eq!(sandbox.log("kwriteconfig6.log"), "");
}

#[test]
fn moving_from_the_flatpak_brings_its_data_and_then_removes_it() {
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    let run = sandbox.installs(&[]);
    assert_eq!(sandbox.read(CONFIG), "flatpak settings\n");
    assert_eq!(sandbox.read(HISTORY), "flatpak recents\n");
    assert!(sandbox.backups(CONFIG).is_empty());
    assert!(!sandbox.root("flatpak-installed").exists());
    assert!(sandbox
        .log("flatpak.log")
        .contains(&format!("uninstall --user -y {ID}")));
    assert!(!sandbox.log("flatpak.log").contains("--delete-data"));
    assert_eq!(
        exec_program(&sandbox.read(AUTOSTART)),
        sandbox.at(BINARY).display().to_string()
    );
    // The old data stays, and the user learns it can go.
    assert_eq!(
        sandbox.read(&flat("config/phone-tray/config.toml")),
        "flatpak settings\n"
    );
    assert!(run.out.contains("delete"), "{}", run.out);
}

#[test]
fn native_files_are_backed_up_not_lost_and_a_second_run_keeps_the_new_ones() {
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    sandbox.put(CONFIG, "native settings\n");
    sandbox.put(HISTORY, "native recents\n");
    let run = sandbox.installs(&[]);
    assert_eq!(sandbox.read(CONFIG), "flatpak settings\n");
    assert_eq!(sandbox.read(HISTORY), "flatpak recents\n");
    assert_eq!(sandbox.backups(CONFIG), ["native settings\n"]);
    assert_eq!(sandbox.backups(HISTORY), ["native recents\n"]);
    assert!(run.out.contains("before-flatpak-"), "{}", run.out);

    // The app now writes the native files; the old ones must not come back.
    sandbox.put(CONFIG, "changed since\n");
    sandbox.installs(&[]);
    assert_eq!(sandbox.read(CONFIG), "changed since\n");
    assert_eq!(sandbox.backups(CONFIG).len(), 1);
}

#[test]
fn a_flatpak_that_cannot_be_removed_does_not_bring_old_settings_back() {
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    fs::write(sandbox.root("flatpak-uninstall-fails"), "").unwrap();
    let run = sandbox.installs(&[]);
    assert!(run.out.contains("flatpak uninstall --user"), "{}", run.out);
    sandbox.put(CONFIG, "changed since\n");
    sandbox.installs(&[]);
    assert_eq!(sandbox.read(CONFIG), "changed since\n");

    // Used again as a Flatpak: what it wrote is the newer one.
    sandbox.put(&flat("config/phone-tray/config.toml"), "used again\n");
    sandbox.installs(&[]);
    assert_eq!(sandbox.read(CONFIG), "used again\n");
    assert_eq!(sandbox.backups(CONFIG), ["changed since\n"]);
}

#[test]
fn leftover_data_of_a_removed_flatpak_does_not_replace_newer_settings() {
    let sandbox = Sandbox::new();
    sandbox.put(&flat("config/phone-tray/config.toml"), "left over\n");
    sandbox.put(&flat(".local/state/phone-tray/history.json"), "only copy\n");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::open(sandbox.at(&flat("config/phone-tray/config.toml")))
        .unwrap()
        .set_modified(old)
        .unwrap();
    sandbox.put(CONFIG, "newer\n");
    sandbox.installs(&[]);
    assert_eq!(sandbox.read(CONFIG), "newer\n");
    assert_eq!(sandbox.read(HISTORY), "only copy\n");
}

#[test]
fn without_autostart_the_entry_of_the_removed_flatpak_goes() {
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    sandbox.installs(&["--no-autostart"]);
    assert!(!sandbox.at(AUTOSTART).exists());
}

#[test]
fn xdg_directories_are_honoured_however_they_are_spelled() {
    let sandbox = Sandbox::new();
    let home = sandbox.home().display().to_string();
    let link = sandbox.root("link to home");
    std::os::unix::fs::symlink(sandbox.home(), &link).unwrap();
    let installer = sandbox.root("release folder/install.sh");
    for cache in [
        format!("{home}/.cache/"),
        format!("{}/.cache", link.display()),
        "relative".to_owned(),
    ] {
        let _ = fs::remove_dir_all(sandbox.at(".cache"));
        fs::create_dir_all(sandbox.at(".cache")).unwrap();
        for args in [&[][..], &["--uninstall"]] {
            let run = sandbox.run_env(&installer, args, &[("XDG_CACHE_HOME", &cache)]);
            assert!(run.ok, "{cache} {args:?}: {}", run.out);
        }
    }
    let (data, config, state) = (
        format!("{home}/data/"),
        format!("{home}/conf"),
        format!("{home}/state"),
    );
    sandbox.flatpak();
    let run = sandbox.run_env(
        &installer,
        &[],
        &[
            ("XDG_DATA_HOME", &data),
            ("XDG_CONFIG_HOME", &config),
            ("XDG_STATE_HOME", &state),
        ],
    );
    assert!(run.ok, "{}", run.out);
    for path in [
        "data/applications/io.gitlab.amin_aghabeiki.PhoneTray.desktop",
        "conf/autostart/io.gitlab.amin_aghabeiki.PhoneTray.desktop",
        "conf/phone-tray/config.toml",
        "state/phone-tray/history.json",
    ] {
        assert!(sandbox.at(path).is_file(), "{path}: {}", run.out);
    }
    assert!(!sandbox.at(MENU).exists());
}

#[test]
fn bin_needs_a_path() {
    let sandbox = Sandbox::new();
    sandbox.refuses(&["--bin="], "--bin needs");
    sandbox.refuses(&["--bin", ""], "--bin needs");
    sandbox.refuses(&["--bin"], "--bin needs");
}

#[test]
fn cdpath_and_a_leading_dash_do_not_confuse_the_paths() {
    let sandbox = Sandbox::new();
    let odd = sandbox.scratch.path().join("-odd");
    fs::create_dir_all(&odd).unwrap();
    fs::write(odd.join("-tray"), "x").unwrap();
    fs::set_permissions(odd.join("-tray"), fs::Permissions::from_mode(0o755)).unwrap();
    // The run starts in the scratch folder, so both paths are relative.
    let run = sandbox.run_env(
        Path::new("release folder/install.sh"),
        &["--bin", "-odd/-tray"],
        &[("CDPATH", ".")],
    );
    assert!(run.ok, "{}", run.out);
    assert_eq!(
        exec_program(&sandbox.read(MENU)),
        odd.join("-tray").display().to_string()
    );
}

#[test]
fn a_program_path_with_an_equals_sign_is_refused_and_says_why() {
    let sandbox = Sandbox::with_home("a=b");
    sandbox.refuses(&[], "must not contain =");
}

#[test]
fn the_flatpak_is_removed_only_after_every_other_change() {
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    let folder = sandbox.at(".config/autostart");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    let run = sandbox.run(&[]);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!run.ok, "{}", run.out);
    assert!(sandbox.root("flatpak-installed").exists(), "{}", run.out);
    assert_eq!(
        sandbox.read(&flat("config/phone-tray/config.toml")),
        "flatpak settings\n"
    );
    sandbox.installs(&[]);
    assert!(!sandbox.root("flatpak-installed").exists());
    assert_eq!(sandbox.read(CONFIG), "flatpak settings\n");
}

#[test]
fn a_link_to_nothing_at_a_settings_path_is_kept_as_the_backup() {
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    fs::create_dir_all(sandbox.at(".config/phone-tray")).unwrap();
    std::os::unix::fs::symlink("/not/there", sandbox.at(CONFIG)).unwrap();
    sandbox.installs(&[]);
    assert_eq!(sandbox.read(CONFIG), "flatpak settings\n");
    let backup = fs::read_dir(sandbox.at(".config/phone-tray"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_str().unwrap().contains(".before-flatpak-"))
        .expect("a backup");
    assert_eq!(fs::read_link(backup).unwrap(), Path::new("/not/there"));
}

#[test]
fn a_folder_in_the_way_stops_before_anything_is_written() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(
        sandbox.at(".local/share/licenses/io.gitlab.amin_aghabeiki.PhoneTray/LICENSE"),
    )
    .unwrap();
    sandbox.refuses(&[], "is a folder");
}

#[test]
fn a_failed_write_leaves_no_half_file_and_files_are_not_writable_by_others() {
    let sandbox = Sandbox::new();
    // A `cp` that fails after starting to write the icon.
    let cp = sandbox.root("bin/cp");
    fs::remove_file(&cp).unwrap();
    script(
        &cp,
        r#"for last; do :; done
case "$last" in *.png.new.*) echo half > "$last"; exit 1 ;; esac
exec /usr/bin/cp "$@""#,
    );
    assert!(!sandbox.run(&[]).ok);
    let halves: Vec<_> = sandbox
        .snapshot()
        .into_iter()
        .filter(|(path, _)| path.to_str().unwrap().contains(".new."))
        .collect();
    assert!(halves.is_empty(), "{halves:?}");

    fs::remove_file(&cp).unwrap();
    std::os::unix::fs::symlink("/usr/bin/cp", &cp).unwrap();
    let installer = sandbox.root("release folder/install.sh");
    let output = Command::new(sandbox.root("bin/bash"))
        .args(["-c", "umask 000; exec bash \"$0\""])
        .arg(&installer)
        .env_clear()
        .env("PATH", sandbox.root("bin"))
        .env("HOME", sandbox.home())
        .env("PHONE_TRAY_NO_RECONFIGURE", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    for path in INSTALLED {
        let mode = fs::metadata(sandbox.at(path)).unwrap().permissions().mode();
        assert_eq!(mode & 0o022, 0, "{path}");
    }
}

#[test]
fn uninstall_does_not_break_a_flatpak_that_was_never_replaced() {
    for (marker, command) in [
        ("flatpak-installed", "flatpak uninstall --user"),
        ("flatpak-system", "flatpak uninstall --system"),
    ] {
        let sandbox = Sandbox::new();
        sandbox.flatpak();
        fs::remove_file(sandbox.root("flatpak-installed")).unwrap();
        fs::write(sandbox.root(marker), "").unwrap();
        sandbox.refuses(&["--uninstall"], command);
        assert_eq!(sandbox.log("kwriteconfig6.log"), "");
    }
}

#[test]
fn uninstall_beside_a_flatpak_keeps_what_the_flatpak_uses() {
    let sandbox = Sandbox::new();
    sandbox.installs(&[]);
    sandbox.flatpak();
    fs::remove_file(sandbox.root("kwriteconfig6.log")).unwrap();
    let run = sandbox.installs(&["--uninstall"]);
    assert!(
        run.out.contains("Flatpak is still installed"),
        "{}",
        run.out
    );
    assert!(!sandbox.at(BINARY).exists() && !sandbox.at(MENU).exists());
    assert!(sandbox.read(AUTOSTART).contains("flatpak run"));
    assert_eq!(sandbox.log("kwriteconfig6.log"), "");

    drop(sandbox);
    // Our own entry, left when the Flatpak could not be removed, goes.
    let sandbox = Sandbox::new();
    sandbox.flatpak();
    fs::write(sandbox.root("flatpak-uninstall-fails"), "").unwrap();
    sandbox.installs(&[]);
    sandbox.installs(&["--uninstall"]);
    assert!(!sandbox.at(AUTOSTART).exists());
}

#[test]
fn uninstall_with_nothing_installed_says_so_and_still_cleans_up() {
    let sandbox = Sandbox::new();
    let run = sandbox.installs(&["--uninstall"]);
    assert!(
        run.out.contains("Nothing was installed by this script"),
        "{}",
        run.out
    );
    assert!(!run.out.contains("Phone Tray removed"), "{}", run.out);
    sandbox.put(MENU, "left over");
    let run = sandbox.installs(&["--uninstall"]);
    assert!(run.out.contains("Phone Tray removed"), "{}", run.out);
    assert!(!sandbox.at(MENU).exists());
}

#[test]
fn tools_outside_the_system_folders_are_pointed_out() {
    let sandbox = Sandbox::new();
    let run = sandbox.installs(&[]);
    let folder = sandbox.root("bin").display().to_string();
    let notes: Vec<&str> = run
        .out
        .lines()
        .filter(|line| line.contains("login session"))
        .collect();
    assert_eq!(notes.len(), 1, "{}", run.out);
    assert!(notes[0].contains(&folder), "{}", run.out);
}

#[test]
fn a_program_this_script_did_not_put_there_is_kept_aside() {
    let backups = |sandbox: &Sandbox| -> Vec<PathBuf> {
        fs::read_dir(sandbox.at(".local/bin"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_str().unwrap().contains("phone-tray.before-install-"))
            .collect()
    };

    // A file of the user's: kept, not runnable, and uninstall leaves it.
    let sandbox = Sandbox::new();
    sandbox.put(BINARY, "an older build\n");
    fs::set_permissions(sandbox.at(BINARY), fs::Permissions::from_mode(0o755)).unwrap();
    let run = sandbox.installs(&[]);
    assert_eq!(sandbox.read(BINARY), "the new binary\n");
    let kept = backups(&sandbox);
    assert_eq!(kept.len(), 1, "{}", run.out);
    assert_eq!(fs::read_to_string(&kept[0]).unwrap(), "an older build\n");
    assert_eq!(
        fs::metadata(&kept[0]).unwrap().permissions().mode() & 0o111,
        0
    );
    assert!(run.out.contains(kept[0].to_str().unwrap()), "{}", run.out);
    sandbox.installs(&[]);
    sandbox.installs(&["--uninstall"]);
    assert_eq!(backups(&sandbox), kept);

    drop(sandbox);
    // A link to nothing stays a link.
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.at(".local/bin")).unwrap();
    std::os::unix::fs::symlink("/not/there", sandbox.at(BINARY)).unwrap();
    sandbox.installs(&[]);
    assert_eq!(sandbox.read(BINARY), "the new binary\n");
    let kept = backups(&sandbox);
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read_link(&kept[0]).unwrap(), Path::new("/not/there"));

    drop(sandbox);
    // The same program is simply taken over.
    let sandbox = Sandbox::new();
    sandbox.put(BINARY, "the new binary\n");
    sandbox.installs(&[]);
    assert!(backups(&sandbox).is_empty());
    sandbox.installs(&["--uninstall"]);
    assert!(!sandbox.at(BINARY).exists());

    drop(sandbox);
    // `--bin` naming it uses it as it is.
    let sandbox = Sandbox::new();
    sandbox.put(BINARY, "mine\n");
    fs::set_permissions(sandbox.at(BINARY), fs::Permissions::from_mode(0o755)).unwrap();
    sandbox.installs(&["--bin", sandbox.at(BINARY).to_str().unwrap()]);
    assert_eq!(sandbox.read(BINARY), "mine\n");
    assert!(backups(&sandbox).is_empty());
}

const KWIN_RULES: &str = ".config/kwinrulesrc";

#[test]
fn an_unsupported_kwin_skips_only_the_rule_and_says_so() {
    let sandbox = Sandbox::new();
    sandbox.kwin("6.9.0");
    sandbox.put(KWIN_RULES, "[General]\nOrder=a\n\n[a]\nk=v\n");
    let run = sandbox.installs(&[]);
    for path in INSTALLED {
        assert!(sandbox.at(path).is_file(), "{path}: {}", run.out);
    }
    for words in ["found KWin 6.9.0", "normal window", "not touched"] {
        assert!(run.out.contains(words), "{words}: {}", run.out);
    }
    assert!(!run.out.contains("Could not"), "{}", run.out);

    let run = sandbox.installs(&["--uninstall"]);
    assert!(
        run.out.contains("Phone Tray popup") && run.out.contains("Window Rules"),
        "{}",
        run.out
    );
    assert!(!run.out.contains("Could not"), "{}", run.out);
    assert!(!sandbox.at(BINARY).exists());
    assert_eq!(sandbox.read(KWIN_RULES), "[General]\nOrder=a\n\n[a]\nk=v\n");
    assert_eq!(sandbox.log("kwriteconfig6.log"), "");
}

#[test]
fn plasma_5_is_told_that_the_rule_is_skipped() {
    let sandbox = Sandbox::new();
    for tool in ["kwin_wayland", "kwriteconfig6", "kreadconfig6"] {
        fs::remove_file(sandbox.root(&format!("bin/{tool}"))).unwrap();
    }
    script(&sandbox.root("bin/kwin_x11"), "echo 'kwin 5.27.11'");
    let run = sandbox.installs(&[]);
    assert!(run.out.contains("found KWin 5.27.11"), "{}", run.out);
    assert!(!sandbox.at(KWIN_RULES).exists());
    assert!(sandbox.at(BINARY).is_file());
}
