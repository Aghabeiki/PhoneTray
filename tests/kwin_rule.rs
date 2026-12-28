//! `scripts/kwin-rule.sh` against a scratch `kwinrulesrc`, with a private PATH:
//! fake `kwin_wayland` and `dbus-send`, and either a stand-in for the KConfig
//! tools or the host's real ones. The owner's configuration, KWin and session
//! bus are never touched.
//!
//! "KWin loads the file" is modelled after `RuleBookSettings::usrRead`.
#[path = "support/scratch.rs"]
mod scratch_guard;
use scratch_guard::Scratch;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime},
};

/// The tests write programs and then run them (`ETXTBSY`).
static SERIAL: Mutex<()> = Mutex::new(());

const OURS: &str = "phone-tray-popup";
const UUID_A: &str = "1b0e3c52-7a0e-4a53-9a3b-2f7d2c9a1e10";
const UUID_B: &str = "f3a9d8c1-0b2e-4d6f-8a11-5c6e7f809a22";

/// Two rules of the user's, as KConfig writes them.
fn foreign() -> String {
    format!(
        "[{UUID_A}]\nDescription=Files, on the left  (grün, 日本)\nposition=0,0\npositionrule=3\nwmclass=org.kde.dolphin\n\n\
         [{UUID_B}]\nDescription=\\sTerminal: a, b\nabove=true\naboverule=2\nwmclass=konsole\n"
    )
}

fn file(general: &str, groups: &str) -> String {
    format!("[General]\n{general}\n{groups}")
}

/// Order B, A: not the order of the groups in the file.
fn new_format() -> String {
    file(&format!("Order={UUID_B},{UUID_A}\n"), &foreign())
}

fn old_format() -> String {
    file(&format!("count=2\nrules={UUID_B},{UUID_A}\n"), &foreign())
}

type Groups = Vec<(String, Vec<(String, String)>)>;

/// The groups in `KConfig`'s order, each with its entries.
fn parse(text: &str) -> Groups {
    let mut groups: Groups = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[') {
            groups.push((name.trim_end_matches(']').to_owned(), Vec::new()));
        } else {
            let (key, value) = line.split_once('=').unwrap();
            let entries = &mut groups.last_mut().unwrap().1;
            entries.push((key.to_owned(), value.to_owned()));
        }
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    groups
}

fn value(groups: &Groups, group: &str, key: &str) -> Option<String> {
    let entries = &groups.iter().find(|g| g.0 == group)?.1;
    Some(entries.iter().find(|e| e.0 == key)?.1.clone())
}

fn list(groups: &Groups, key: &str) -> Vec<String> {
    value(groups, "General", key)
        .unwrap_or_default()
        .split(',')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn rule_groups(groups: &Groups) -> Vec<String> {
    groups
        .iter()
        .map(|g| g.0.clone())
        .filter(|name| name != "General" && !name.starts_with('$'))
        .collect()
}

/// The rules KWin 6.8 has after loading the file, in their order.
fn kwin_6_8(text: &str) -> Vec<String> {
    let groups = parse(text);
    let mut present = rule_groups(&groups);
    let rules = list(&groups, "rules");
    let mut order = list(&groups, "Order");
    if !rules.is_empty() {
        present.retain(|name| rules.contains(name));
        order = rules;
    }
    order.retain(|name| present.contains(name));
    for name in &present {
        if !order.contains(name) {
            order.insert(0, name.clone());
        }
    }
    order
}

/// The rules KWin 6.0 to 6.7 uses, in their order.
fn kwin_6_7(text: &str) -> Vec<String> {
    let groups = parse(text);
    let mut rules = list(&groups, "rules");
    if rules.is_empty() {
        let count = value(&groups, "General", "count").and_then(|c| c.parse().ok());
        rules = (1..=count.unwrap_or(0))
            .map(|n: u32| n.to_string())
            .collect();
    }
    rules
}

/// The lines of one group, to compare byte for byte.
fn block(text: &str, group: &str) -> String {
    let start = text
        .find(&format!("[{group}]\n"))
        .unwrap_or_else(|| panic!("[{group}] is gone:\n{text}"));
    let rest = &text[start..];
    let end = rest.find("\n\n[").map_or(rest.len(), |end| end + 1);
    rest[..end].to_owned()
}

#[derive(Clone, Copy, Debug)]
enum Tools {
    StandIn,
    Host,
}

struct Run {
    code: i32,
    out: String,
}

struct Sandbox {
    scratch: Scratch,
    tools: Tools,
    _serial: MutexGuard<'static, ()>,
}

fn script(path: &Path, body: &str) {
    let _ = fs::remove_file(path);
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// The stand-in always; the host's tools too where it has them.
fn toolsets() -> Vec<Tools> {
    let mut all = vec![Tools::StandIn];
    if Path::new("/usr/bin/kwriteconfig6").exists() && Path::new("/usr/bin/kreadconfig6").exists() {
        all.push(Tools::Host);
    }
    all
}

impl Sandbox {
    /// KWin `version` installed and not running.
    fn new(tools: Tools, version: &str) -> Self {
        let serial = SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let scratch = Scratch::new_in(Path::new(env!("CARGO_TARGET_TMPDIR")), "kwin rule");
        let sandbox = Sandbox {
            scratch,
            tools,
            _serial: serial,
        };
        let bin = sandbox.path("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(sandbox.path("home")).unwrap();
        fs::create_dir_all(sandbox.path("config")).unwrap();
        for tool in [
            "bash",
            "awk",
            "cat",
            "cmp",
            "cp",
            "dirname",
            "grep",
            "mkdir",
            "mktemp",
            "mv",
            "paste",
            "readlink",
            "rm",
            "sed",
            "sha256sum",
            "sort",
            "tr",
        ] {
            let real = Path::new("/usr/bin").join(tool);
            std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
        }
        for tool in ["kwriteconfig6", "kreadconfig6"] {
            match tools {
                Tools::StandIn => {
                    let to = bin.join(tool);
                    fs::copy(repo("tests/support/kconfig_stand_in.py"), &to).unwrap();
                    fs::set_permissions(&to, fs::Permissions::from_mode(0o755)).unwrap();
                }
                Tools::Host => {
                    let real = Path::new("/usr/bin").join(tool);
                    std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
                }
            }
        }
        let state = sandbox.scratch.path().display().to_string();
        script(
            &bin.join("dbus-send"),
            &format!(
                r#"case "$*" in
  *NameHasOwner*)
    [ -e '{state}/silent' ] || exit 1
    echo '   boolean true' ;;
  *supportInformation*)
    [ -e '{state}/running' ] || exit 1
    printf '   string "Version\nKWin version: %s\n"\n' "$(cat '{state}/running')" ;;
  *) echo "$*" >> '{state}/reload.log' ;;
esac"#
            ),
        );
        sandbox.installed(Some(version));
        sandbox
    }

    fn path(&self, path: &str) -> PathBuf {
        self.scratch.path().join(path)
    }

    /// What `kwin_wayland --version` prints after `kwin `; `None` removes it.
    fn installed(&self, version: Option<&str>) {
        let path = self.path("bin/kwin_wayland");
        match version {
            Some(version) => script(&path, &format!("echo 'kwin {version}'")),
            None => {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn running(&self, version: &str) {
        fs::write(self.path("running"), version).unwrap();
    }

    fn rules_file(&self) -> PathBuf {
        self.path("config/kwinrulesrc")
    }

    fn backup(&self) -> PathBuf {
        self.path("config/kwinrulesrc.before-phone-tray")
    }

    fn put(&self, text: &str) {
        fs::write(self.rules_file(), text).unwrap();
    }

    fn read(&self) -> String {
        fs::read_to_string(self.rules_file()).unwrap()
    }

    fn reloads(&self) -> usize {
        fs::read_to_string(self.path("reload.log"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn run(&self, command: &str) -> Run {
        self.run_env(command, &[("PHONE_TRAY_NO_RECONFIGURE", "1")])
    }

    fn run_env(&self, command: &str, env: &[(&str, &str)]) -> Run {
        let output = Command::new(self.path("bin/bash"))
            .arg(repo("scripts/kwin-rule.sh"))
            .arg(command)
            .current_dir(self.scratch.path())
            .env_clear()
            .env("PATH", self.path("bin"))
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .envs(env.iter().copied())
            .output()
            .unwrap();
        Run {
            code: output.status.code().unwrap(),
            out: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        }
    }

    fn ok(&self, command: &str) -> String {
        let run = self.run(command);
        assert_eq!(run.code, 0, "{command} {:?}: {}", self.tools, run.out);
        run.out
    }

    /// Our rule is in the file, once, with what it needs.
    fn has_our_rule(&self) {
        let text = self.read();
        assert_eq!(text.matches(&format!("[{OURS}]")).count(), 1, "{text}");
        let groups = parse(&text);
        for (key, wanted) in [
            ("wmclass", "io.gitlab.amin_aghabeiki.PhoneTray"),
            ("placementrule", "2"),
            ("noborder", "true"),
            ("skiptaskbarrule", "2"),
        ] {
            assert_eq!(value(&groups, OURS, key).as_deref(), Some(wanted), "{text}");
        }
    }

    fn keeps_foreign(&self) {
        let text = self.read();
        for group in [UUID_A, UUID_B] {
            assert_eq!(block(&text, group), block(&foreign(), group), "{text}");
        }
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn the_new_format_keeps_every_rule_through_install_update_and_remove() {
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.8.4");
        sandbox.put(&new_format());
        sandbox.ok("install");
        let text = sandbox.read();
        assert_eq!(kwin_6_8(&text), names(&[UUID_B, UUID_A, OURS]), "{text}");
        assert_eq!(value(&parse(&text), "General", "rules"), None, "{text}");
        assert_eq!(value(&parse(&text), "General", "count"), None, "{text}");
        sandbox.keeps_foreign();
        sandbox.has_our_rule();
        sandbox.ok("install");
        assert_eq!(sandbox.read(), text);
        sandbox.ok("remove");
        // KConfig may have moved [General]; the groups' bytes are checked above.
        sandbox.keeps_foreign();
        assert_eq!(parse(&sandbox.read()), parse(&new_format()), "{tools:?}");
    }
}

#[test]
fn the_old_format_keeps_every_rule_and_survives_the_6_8_load() {
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.7.0");
        sandbox.put(&old_format());
        sandbox.ok("install");
        let text = sandbox.read();
        let all = names(&[UUID_B, UUID_A, OURS]);
        assert_eq!(kwin_6_7(&text), all, "{text}");
        assert_eq!(kwin_6_8(&text), all, "{text}");
        assert_eq!(
            value(&parse(&text), "General", "count").as_deref(),
            Some("3")
        );
        sandbox.keeps_foreign();
        sandbox.has_our_rule();
        sandbox.ok("install");
        assert_eq!(sandbox.read(), text);
        sandbox.ok("remove");
        // KConfig may have moved [General]; the groups' bytes are checked above.
        sandbox.keeps_foreign();
        assert_eq!(parse(&sandbox.read()), parse(&old_format()), "{tools:?}");
    }
}

#[test]
fn an_empty_or_missing_file_gets_only_our_rule() {
    for tools in toolsets() {
        for (version, key) in [("6.0.0", "rules"), ("6.7.0", "rules"), ("6.8.4", "Order")] {
            for empty in [false, true] {
                let sandbox = Sandbox::new(tools, version);
                if empty {
                    sandbox.put("");
                }
                sandbox.ok("remove");
                assert_eq!(sandbox.rules_file().exists(), empty);
                sandbox.ok("install");
                let text = sandbox.read();
                sandbox.has_our_rule();
                assert_eq!(kwin_6_8(&text), names(&[OURS]), "{text}");
                let groups = parse(&text);
                assert_eq!(value(&groups, "General", key).as_deref(), Some(OURS));
                if key == "Order" {
                    assert_eq!(value(&groups, "General", "rules"), None, "{text}");
                } else {
                    assert_eq!(kwin_6_7(&text), names(&[OURS]), "{text}");
                }
                assert!(!sandbox.backup().exists());
                sandbox.ok("remove");
                assert_eq!(sandbox.read().trim(), "", "{version}");
            }
        }
    }
}

#[test]
fn with_both_keys_every_rule_of_either_list_stays() {
    // An older Phone Tray wrote `rules` on 6.8, and KWin has not reloaded.
    let both = file(
        &format!("Order={UUID_B},{UUID_A}\ncount=1\nrules={OURS}\n"),
        &format!("{}\n[{OURS}]\nwmclass=phone-tray\n", foreign()),
    );
    for tools in toolsets() {
        for version in ["6.7.0", "6.8.4"] {
            let sandbox = Sandbox::new(tools, version);
            sandbox.put(&both);
            sandbox.ok("install");
            let kept = kwin_6_8(&sandbox.read());
            assert_eq!(kept, names(&[OURS, UUID_B, UUID_A]), "{}", sandbox.read());
            sandbox.keeps_foreign();
            sandbox.has_our_rule();
            sandbox.ok("remove");
            sandbox.keeps_foreign();
            assert_eq!(kwin_6_8(&sandbox.read()), names(&[UUID_B, UUID_A]));

            // Removing straight from such a file loses nothing either.
            sandbox.put(&both);
            sandbox.ok("remove");
            sandbox.keeps_foreign();
            assert_eq!(kwin_6_8(&sandbox.read()), names(&[UUID_B, UUID_A]));
        }
        // Each list names a rule the other does not.
        let sandbox = Sandbox::new(tools, "6.8.4");
        sandbox.put(&file(
            &format!("Order={UUID_B}\ncount=1\nrules={UUID_A}\n"),
            &foreign(),
        ));
        sandbox.ok("install");
        assert_eq!(kwin_6_8(&sandbox.read()), names(&[UUID_A, UUID_B, OURS]));
        sandbox.keeps_foreign();
    }
}

#[test]
fn without_a_list_the_version_decides() {
    let neither = foreign();
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.8.4");
        sandbox.put(&neither);
        let before = kwin_6_8(&neither);
        sandbox.ok("install");
        let kept = kwin_6_8(&sandbox.read());
        assert_eq!(kept[..2], before[..], "{}", sandbox.read());
        assert_eq!(kept[2], OURS);
        assert_eq!(value(&parse(&sandbox.read()), "General", "rules"), None);
        sandbox.keeps_foreign();

        // Before 6.8 a `rules` with only our name would make a later 6.8
        // delete the others.
        drop(sandbox);
        let sandbox = Sandbox::new(tools, "6.7.0");
        sandbox.put(&neither);
        let run = sandbox.run("install");
        assert_eq!(run.code, 1, "{}", run.out);
        assert!(run.out.contains("Window Rules"), "{}", run.out);
        assert_eq!(sandbox.read(), neither);
        assert!(!sandbox.backup().exists());
    }
}

#[test]
fn a_file_with_only_a_count_keeps_its_numbered_rules() {
    let numbered = file(
        "count=2\n",
        "[1]\nDescription=one\n\n[2]\nDescription=two\n",
    );
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.4.0");
        sandbox.put(&numbered);
        sandbox.ok("install");
        assert_eq!(kwin_6_7(&sandbox.read()), names(&["1", "2", OURS]));
        sandbox.ok("remove");
        assert_eq!(kwin_6_7(&sandbox.read()), names(&["1", "2"]));
    }
}

#[test]
fn a_rule_kwin_already_migrated_is_updated_and_removed_whole() {
    let migrated = file(
        &format!("Order={UUID_B},{OURS},{UUID_A}\n"),
        &format!(
            "{}\n[{OURS}]\nEnabled=false\ndecorationpolicy=1\ndecorationpolicyrule=2\nwmclass=phone-tray\n",
            foreign()
        ),
    );
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.8.4");
        sandbox.put(&migrated);
        sandbox.ok("install");
        sandbox.has_our_rule();
        assert_eq!(kwin_6_8(&sandbox.read()), names(&[UUID_B, OURS, UUID_A]));
        sandbox.keeps_foreign();
        sandbox.ok("remove");
        let text = sandbox.read();
        assert!(!text.contains(OURS), "{text}");
        assert_eq!(kwin_6_8(&text), names(&[UUID_B, UUID_A]));
    }
}

#[test]
fn a_downgraded_kwin_gets_a_list_with_every_rule() {
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.7.0");
        sandbox.put(&new_format());
        sandbox.ok("install");
        let all = names(&[UUID_B, UUID_A, OURS]);
        assert_eq!(kwin_6_7(&sandbox.read()), all, "{}", sandbox.read());
        assert_eq!(kwin_6_8(&sandbox.read()), all);
        sandbox.keeps_foreign();
    }
}

#[test]
fn an_upgrade_that_has_not_restarted_kwin_gets_a_file_right_for_both() {
    for tools in toolsets() {
        for start in [old_format(), String::new()] {
            let sandbox = Sandbox::new(tools, "6.8.4");
            sandbox.running("6.7.0");
            sandbox.put(&start);
            sandbox.ok("install");
            let text = sandbox.read();
            assert_eq!(kwin_6_7(&text), kwin_6_8(&text), "{text}");
            assert!(kwin_6_7(&text).contains(&OURS.to_owned()), "{text}");
        }
    }
}

#[test]
fn an_unsupported_or_unknown_kwin_is_never_written_to() {
    // (installed, running, what the message names)
    let cases: [(Option<&str>, Option<&str>, &str); 11] = [
        (Some("5.27.11"), None, "5.27.11"),
        (Some("6.9.0"), None, "6.9.0"),
        (Some("7.0.0"), None, "7.0.0"),
        (Some("6.8.90"), None, "6.8.90"),
        (None, None, "no KWin version"),
        (Some("nonsense"), None, "could not be read"),
        (Some("6.8.4"), Some("5.27.11"), "5.27.11"),
        (Some("5.27.11"), Some("6.8.4"), "5.27.11"),
        (Some("6.8.4"), Some("6.9.0"), "6.9.0"),
        (Some("6.9.0"), Some("6.8.4"), "6.9.0"),
        (Some("6.8.4"), Some("garbage"), "could not be read"),
    ];
    for (installed, running, named) in cases {
        let sandbox = Sandbox::new(Tools::StandIn, "6.8.4");
        sandbox.installed(installed);
        if let Some(running) = running {
            sandbox.running(running);
        }
        let installed_rule = format!("{}\n[{OURS}]\nwmclass=x\n", new_format());
        sandbox.put(&installed_rule);
        let old = SystemTime::now() - Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(sandbox.rules_file())
            .unwrap()
            .set_modified(old)
            .unwrap();
        for command in ["install", "remove"] {
            let run = sandbox.run_env(command, &[]);
            assert_eq!(run.code, 3, "{installed:?} {running:?}: {}", run.out);
            for words in [named, "6.0 to 6.8", "not touched"] {
                assert!(run.out.contains(words), "{words}: {}", run.out);
            }
        }
        // Also where the KDE tools are missing, as on Plasma 5.
        fs::remove_file(sandbox.path("bin/kreadconfig6")).unwrap();
        assert!(sandbox.ok("status").contains("wmclass=x"));
        assert_eq!(sandbox.read(), installed_rule, "{installed:?} {running:?}");
        let time = fs::metadata(sandbox.rules_file()).unwrap().modified();
        assert_eq!(time.unwrap(), old);
        assert_eq!(fs::read_dir(sandbox.path("config")).unwrap().count(), 1);
        assert_eq!(sandbox.reloads(), 0);
    }
}

#[test]
fn a_running_kwin_alone_says_its_version() {
    let sandbox = Sandbox::new(Tools::StandIn, "6.8.4");
    sandbox.installed(None);
    sandbox.running("6.8.4");
    sandbox.ok("install");
    sandbox.has_our_rule();
}

#[test]
fn the_first_change_keeps_one_private_backup() {
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.8.4");
        sandbox.put(&new_format());
        fs::set_permissions(sandbox.rules_file(), fs::Permissions::from_mode(0o644)).unwrap();
        sandbox.ok("install");
        assert_eq!(fs::read_to_string(sandbox.backup()).unwrap(), new_format());
        let mode = fs::metadata(sandbox.backup()).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
        let mode = fs::metadata(sandbox.rules_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        sandbox.ok("remove");
        sandbox.ok("install");
        assert_eq!(fs::read_to_string(sandbox.backup()).unwrap(), new_format());
        sandbox.ok("remove");
        assert!(sandbox.backup().exists());
        assert_eq!(fs::read_dir(sandbox.path("config")).unwrap().count(), 2);
    }
}

#[test]
fn kwin_is_reloaded_only_when_the_file_changed() {
    let sandbox = Sandbox::new(Tools::StandIn, "6.8.4");
    sandbox.put(&new_format());
    // The only dbus-send on this PATH is the fake one.
    for (command, reloads) in [("install", 1), ("install", 1), ("remove", 2), ("remove", 2)] {
        assert_eq!(sandbox.run_env(command, &[]).code, 0);
        assert_eq!(sandbox.reloads(), reloads, "{command}");
    }
}

#[test]
fn a_write_that_damages_or_stops_leaves_the_file_as_it_was() {
    let damage = r#"for last; do :; done
[ "$1" = --file ] && sed -i 's/konsole/broken/; s/^Order=.*/Order=x/' "$2"
"#;
    for body in [damage, "exit 1"] {
        for command in ["install", "remove"] {
            let sandbox = Sandbox::new(Tools::StandIn, "6.8.4");
            let start = format!("{}\n[{OURS}]\nwmclass=x\n", new_format());
            sandbox.put(&start);
            script(&sandbox.path("bin/kwriteconfig6"), body);
            let run = sandbox.run_env(command, &[]);
            assert_ne!(run.code, 0, "{}", run.out);
            assert_eq!(sandbox.read(), start);
            assert_eq!(sandbox.reloads(), 0);
            let left: Vec<_> = fs::read_dir(sandbox.path("config"))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|name| !name.ends_with(".before-phone-tray"))
                .collect();
            assert_eq!(left, ["kwinrulesrc"]);
        }
    }
}

#[test]
fn a_linked_rules_file_stays_a_link() {
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.8.4");
        let real = sandbox.path("dotfiles rules");
        fs::write(&real, new_format()).unwrap();
        std::os::unix::fs::symlink(&real, sandbox.rules_file()).unwrap();
        sandbox.ok("install");
        assert_eq!(fs::read_link(sandbox.rules_file()).unwrap(), real);
        sandbox.has_our_rule();
        sandbox.keeps_foreign();
    }
}

#[test]
fn status_shows_the_list_in_use() {
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.8.4");
        sandbox.put(&new_format());
        sandbox.ok("install");
        let out = sandbox.ok("status");
        let wanted = format!("Order: {UUID_B},{UUID_A},{OURS}");
        assert!(out.contains(&wanted), "{out}");
        assert!(!out.contains("rules:"), "{out}");
        sandbox.put(&old_format());
        let out = sandbox.ok("status");
        assert!(out.contains(&format!("rules: {UUID_B},{UUID_A}")), "{out}");
    }
}

#[test]
fn a_name_that_cannot_be_listed_stops_instead_of_splitting_it() {
    let start = file("Order=a\n", "[a]\nk=v\n\n[b,c]\nk=v\n");
    for command in ["install", "remove"] {
        let sandbox = Sandbox::new(Tools::StandIn, "6.7.0");
        let start = match command {
            "remove" => format!(
                "{}\n[{OURS}]\nk=v\n",
                start.replace("Order=a\n", "Order=a\ncount=2\nrules=a,x\n")
            ),
            _ => start.clone(),
        };
        sandbox.put(&start);
        let run = sandbox.run(command);
        assert_eq!(run.code, 1, "{}", run.out);
        assert_eq!(sandbox.read(), start);
    }
}

#[test]
fn removing_a_rule_that_is_not_there_changes_nothing() {
    let both = file(
        &format!("Order={UUID_B}\ncount=1\nrules={UUID_A}\n"),
        &foreign(),
    );
    let sandbox = Sandbox::new(Tools::StandIn, "6.8.4");
    sandbox.put(&both);
    sandbox.ok("remove");
    assert_eq!(sandbox.read(), both);
    assert!(!sandbox.backup().exists());
}

#[test]
fn removing_on_an_old_kwin_lists_every_remaining_rule() {
    // KWin 6.8's Window Rules page migrated the file; 6.7 may still be running.
    let ours = format!("{}\n[{OURS}]\nwmclass=x\n", foreign());
    let order = format!("Order={UUID_B},{UUID_A},{OURS}\n");
    let both = format!("Order={UUID_B},{UUID_A}\ncount=1\nrules={OURS}\n");
    for tools in toolsets() {
        for general in [&order, &both] {
            for (installed, running) in [("6.7.0", None), ("6.8.4", Some("6.7.0"))] {
                let sandbox = Sandbox::new(tools, installed);
                if let Some(running) = running {
                    sandbox.running(running);
                }
                sandbox.put(&file(general, &ours));
                sandbox.ok("remove");
                let text = sandbox.read();
                assert!(!text.contains(OURS), "{text}");
                assert_eq!(kwin_6_7(&text), names(&[UUID_B, UUID_A]), "{text}");
                assert_eq!(kwin_6_8(&text), names(&[UUID_B, UUID_A]), "{text}");
                sandbox.keeps_foreign();
            }
        }
        // With no other rule left, no `rules` is made.
        let sandbox = Sandbox::new(tools, "6.7.0");
        sandbox.put(&file(
            &format!("Order={OURS}\n"),
            &format!("[{OURS}]\nwmclass=x\n"),
        ));
        sandbox.ok("remove");
        assert!(!sandbox.read().contains("rules="), "{}", sandbox.read());
    }
}

#[test]
fn a_write_that_would_make_kwin_delete_rules_is_thrown_away() {
    // `rules` with only our name, instead of what was asked for.
    let damage =
        r#"grep -q '^rules=' "$2" || printf '\n[General]\nrules=phone-tray-popup\n' >> "$2""#;
    for start in [new_format(), foreign()] {
        let sandbox = Sandbox::new(Tools::StandIn, "6.8.4");
        sandbox.put(&start);
        script(&sandbox.path("bin/kwriteconfig6"), damage);
        let run = sandbox.run_env("install", &[]);
        assert_eq!(run.code, 1, "{}", run.out);
        assert!(run.out.contains("lost or altered"), "{}", run.out);
        assert_eq!(sandbox.read(), start);
        assert_eq!(sandbox.reloads(), 0);
    }
}

#[test]
fn a_running_kwin_that_does_not_say_its_version_is_not_written_to() {
    let sandbox = Sandbox::new(Tools::StandIn, "6.8.4");
    fs::write(sandbox.path("silent"), "").unwrap();
    sandbox.put(&new_format());
    for command in ["install", "remove"] {
        let run = sandbox.run_env(command, &[]);
        assert_eq!(run.code, 3, "{}", run.out);
        assert!(run.out.contains("could not be read"), "{}", run.out);
    }
    assert_eq!(sandbox.read(), new_format());
    assert_eq!(sandbox.reloads(), 0);
}

#[test]
fn a_rule_named_like_an_option_is_written_as_a_name() {
    let start = file(
        &format!("count=2\nrules=-h,{OURS}\n"),
        &format!("[-h]\nwmclass=konsole\n\n[{OURS}]\nwmclass=x\n"),
    );
    for tools in toolsets() {
        let sandbox = Sandbox::new(tools, "6.7.0");
        sandbox.put(&start);
        sandbox.ok("remove");
        let text = sandbox.read();
        assert_eq!(kwin_6_7(&text), names(&["-h"]), "{tools:?}: {text}");
        assert!(!text.contains(OURS), "{text}");
        sandbox.ok("install");
        assert_eq!(kwin_6_7(&sandbox.read()), names(&["-h", OURS]));
    }
}
