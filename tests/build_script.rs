//! The release build's library check, run on made-up listings (never a build).
use std::{
    io::Write,
    process::{Command, Stdio},
};

/// True if `check-linkage.sh` accepts this `objdump -p -T` listing.
fn accepts(listing: &str) -> bool {
    let mut child = Command::new("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/check-linkage.sh"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(listing.as_bytes())
        .unwrap();
    child.wait().unwrap().success()
}

fn listing(library: &str, version: &str) -> String {
    format!(
        "  NEEDED               libc.so.6\n  NEEDED               {library}\n\
         0000 DF *UND* 0000 (GLIBC_2.2.5) read\n0000 DF *UND* 0000 (GLIBC_{version}) stat\n"
    )
}

#[test]
fn glibc_and_libgcc_up_to_2_35_are_accepted() {
    assert!(accepts(&listing("libgcc_s.so.1", "2.35")));
    assert!(accepts(&listing("libm.so.6", "2.4")));
}

#[test]
fn another_library_or_a_newer_glibc_stops_the_release() {
    assert!(!accepts(&listing("libxkbcommon.so.0", "2.34")));
    assert!(!accepts(&listing("libm.so.6", "2.36")));
    assert!(!accepts(&listing("libm.so.6", "ABI_DT_RELR")));
    assert!(!accepts(""));
}
