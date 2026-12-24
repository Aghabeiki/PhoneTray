//! Static safety audit of the `src/` tree.
//!
//! These tests never run a device, a shell, adb, or scrcpy. They walk the
//! crate's own source files on disk (rooted at `CARGO_MANIFEST_DIR`) and assert
//! textual safety invariants the app relies on:
//!
//!   * no host-shell invocation (`sh`/`bash`/`/bin/sh`/`-c`);
//!   * every `PROHIBITED_SCRCPY_FLAGS` literal is confined to `src/model.rs`
//!     (its single declaration site) and leaks into no other module;
//!   * no device-security / privilege operations (`locksettings`, adb `"root"`,
//!     `pm grant`, `settings put`).
//!
//! This file lives in `tests/`, so its own search-string literals are never
//! scanned — only files under `src/` are read.

use std::fs;
use std::path::{Path, PathBuf};

use phone_tray::model::PROHIBITED_SCRCPY_FLAGS;

/// Absolute path to the crate's `src/` directory.
fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// One source file: its path relative to `src/` and its full textual contents.
struct SrcFile {
    /// Path relative to `src/`, using `/` separators (e.g. `stream/process.rs`).
    rel: String,
    text: String,
}

impl SrcFile {
    /// True when this is `src/model.rs`, the sole declaration site allowed to
    /// mention every prohibited flag literal.
    fn is_model(&self) -> bool {
        self.rel == "model.rs"
    }
}

/// Recursively collect every `.rs` file under `src/` (via `std::fs` only).
fn collect_src_files() -> Vec<SrcFile> {
    let root = src_dir();
    let mut out = Vec::new();
    walk(&root, &root, &mut out);
    assert!(
        !out.is_empty(),
        "no .rs files found under {} — test wiring is broken",
        root.display()
    );
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<SrcFile>) {
    let entries =
        fs::read_dir(dir).unwrap_or_else(|e| panic!("failed to read dir {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.expect("failed to read directory entry");
        let path = entry.path();
        let file_type = entry.file_type().expect("failed to stat directory entry");
        if file_type.is_dir() {
            walk(root, &path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let text = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            let rel = path
                .strip_prefix(root)
                .expect("src file not under src root")
                .to_string_lossy()
                .replace('\\', "/");
            out.push(SrcFile { rel, text });
        }
    }
}

#[test]
fn no_shell_invocation_in_src() {
    // Each needle is spelled so the forbidden pattern is never a contiguous
    // substring of THIS file; it is reassembled at runtime.
    let needles: &[(&str, String)] = &[
        (
            "spawn \"sh\" via Command",
            ["Command::new(\"", "sh\")"].concat(),
        ),
        (
            "spawn \"bash\" via Command",
            ["Command::new(\"", "bash\")"].concat(),
        ),
        ("hardcoded /bin/sh path", ["\"/bin", "/sh\""].concat()),
        ("shell -c argument literal", ["\"", "-c\""].concat()),
    ];

    let mut violations = Vec::new();
    for file in collect_src_files() {
        for (label, needle) in needles {
            if file.text.contains(needle) {
                violations.push(format!("{}: contains {label} ({needle})", file.rel));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "host-shell invocation found in src/:\n{}",
        violations.join("\n")
    );
}

#[test]
fn prohibited_flags_only_in_model() {
    assert!(
        !PROHIBITED_SCRCPY_FLAGS.is_empty(),
        "PROHIBITED_SCRCPY_FLAGS is empty — nothing to enforce"
    );

    let files = collect_src_files();

    // Sanity: the declaration site must actually mention every flag, otherwise
    // the test would pass vacuously after a refactor moved the constant.
    let model = files
        .iter()
        .find(|f| f.is_model())
        .expect("src/model.rs not found");
    for flag in PROHIBITED_SCRCPY_FLAGS {
        assert!(
            model.text.contains(flag),
            "src/model.rs no longer declares prohibited flag {flag}; update this test"
        );
    }

    let mut violations = Vec::new();
    for file in &files {
        if file.is_model() {
            continue;
        }
        for flag in PROHIBITED_SCRCPY_FLAGS {
            if file.text.contains(flag) {
                violations.push(format!("{}: mentions prohibited flag {flag}", file.rel));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "prohibited scrcpy flag literal leaked outside src/model.rs:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_security_operations() {
    // Reassembled needles so none appears literally in this test file.
    let needles: &[(&str, String)] = &[
        ("lock-settings command", ["lock", "settings"].concat()),
        ("adb \"root\" arg", ["\"", "root\""].concat()),
        ("pm grant permission", ["pm ", "grant"].concat()),
        ("settings put mutation", ["settings ", "put"].concat()),
    ];

    let mut violations = Vec::new();
    for file in collect_src_files() {
        for (label, needle) in needles {
            if file.text.contains(needle) {
                violations.push(format!("{}: contains {label} ({needle})", file.rel));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "device-security / privilege operation found in src/:\n{}",
        violations.join("\n")
    );
}

/// The per-user singleton lock must be taken by the real entry point before
/// any coordinator or tray work. Without it a second instance runs its own
/// `StreamManager` and can open a second stream on the same phone. This guard
/// exists because a cleanup once removed the call while keeping everything
/// else compiling and every behavioural test green.
#[test]
fn main_takes_singleton_lock_before_coordinator() {
    let main = fs::read_to_string(src_dir().join("main.rs")).expect("read src/main.rs");
    let lock = main
        .find("acquire_singleton_lock(")
        .expect("src/main.rs must call startup::acquire_singleton_lock");
    let spawn = main
        .find("coordinator::spawn(")
        .expect("src/main.rs must spawn the coordinator");
    assert!(
        lock < spawn,
        "the singleton lock must be acquired before coordinator::spawn"
    );
    assert!(
        main.contains("LockOutcome::AlreadyRunning"),
        "a second instance must stop when the lock is already held"
    );
}

/// Process spawning is confined to one audited module, so every child
/// process goes through its process-group, cancellation and cleanup rules.
#[test]
fn process_spawning_only_in_authorized_modules() {
    let needle = ["Command", "::new"].concat();
    let allowed = ["process_group.rs"];
    let files = collect_src_files();
    for rel in allowed {
        let file = files
            .iter()
            .find(|f| f.rel == rel)
            .unwrap_or_else(|| panic!("authorized module src/{rel} not found"));
        assert!(
            file.text.contains(&needle),
            "src/{rel} no longer spawns processes; update this test"
        );
    }
    let violations: Vec<_> = files
        .iter()
        .filter(|f| !allowed.contains(&f.rel.as_str()) && f.text.contains(&needle))
        .map(|f| format!("{}: spawns a process", f.rel))
        .collect();
    assert!(
        violations.is_empty(),
        "process spawning outside the authorized modules:\n{}",
        violations.join("\n")
    );
}

#[test]
fn power_and_recording_flags_are_prohibited() {
    for flag in [
        "--power-off-on-close",
        "--stay-awake",
        "--tcpip",
        "--record",
    ] {
        assert!(
            PROHIBITED_SCRCPY_FLAGS.contains(&flag),
            "{flag} must be prohibited"
        );
    }
}
