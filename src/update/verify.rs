//! What a download must pass before anything in it is run: its checksum, a
//! listing with nothing but plain files and folders in one folder, and the
//! checksums of the unpacked files.

use super::{is_segment, sha256};
use crate::storage::read_bounded;
use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;

const MAX_ENTRIES: usize = 32;
const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SUMS_BYTES: usize = 8 * 1024;
/// The file in a release folder that lists the checksums of the others.
const SUMS: &str = "SHA256SUMS";
/// What an install cannot do without.
const REQUIRED: [&str; 2] = ["phone-tray", "install.sh"];

fn is_hex_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `<64 hex>  <name>`, as `sha256sum` writes it (`*` for binary mode).
fn sum_line(line: &str) -> Option<(&str, &str)> {
    let (digest, rest) = line.split_at_checked(64)?;
    let name = rest
        .strip_prefix("  ")
        .or_else(|| rest.strip_prefix(" *"))?;
    is_hex_digest(digest).then_some((digest, name))
}

/// The `.sha256` file must name this archive and match its bytes.
pub fn verify_checksum(checksum: &[u8], name: &str, archive: &[u8]) -> Result<(), String> {
    let line = std::str::from_utf8(checksum)
        .ok()
        .map(|text| text.strip_suffix('\n').unwrap_or(text));
    let (digest, named) = line
        .and_then(sum_line)
        .ok_or("The checksum file is not valid")?;
    if named != name {
        return Err("The checksum file is for another file".into());
    }
    let actual = sha256::hex_of(archive).map_err(|e| e.to_string())?;
    if !actual.eq_ignore_ascii_case(digest) {
        return Err("The download does not match its checksum".into());
    }
    Ok(())
}

/// Check the output of `tar --numeric-owner -tvzf` before unpacking: only
/// plain files and folders, all of them inside `root`.
pub fn check_listing(listing: &str, root: &str) -> Result<(), String> {
    const BAD: &str = "The archive holds something unexpected";
    let mut seen = BTreeSet::new();
    let mut total = 0u64;
    for line in listing.lines() {
        // mode, owner, size, date, time, name: a name with spaces, a link
        // (`->`) and another tar's layout all give another count.
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [mode, _, size, _, _, name] = fields[..] else {
            return Err(BAD.into());
        };
        let folder = match mode.chars().next() {
            Some('d') => true,
            Some('-') => false,
            _ => return Err(BAD.into()),
        };
        let name = if folder {
            name.strip_suffix('/').ok_or(BAD)?
        } else {
            name
        };
        let mut parts = name.split('/');
        if parts.next() != Some(root) || (!folder && name == root) || !parts.all(is_segment) {
            return Err(BAD.into());
        }
        total = total.saturating_add(size.parse().map_err(|_| BAD)?);
        if !seen.insert(name) || seen.len() > MAX_ENTRIES || total > MAX_UNPACKED_BYTES {
            return Err(BAD.into());
        }
    }
    if seen.is_empty() {
        return Err("The archive is empty".into());
    }
    Ok(())
}

/// A regular file of bounded size; a link is not followed.
fn plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_UNPACKED_BYTES)
}

/// Check every file `SHA256SUMS` lists in the unpacked release folder.
pub fn verify_sums(folder: &Path) -> Result<(), String> {
    if !std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        return Err("The release folder is missing".into());
    }
    let path = folder.join(SUMS);
    let bytes = plain_file(&path)
        .then(|| read_bounded(&path, MAX_SUMS_BYTES).ok().flatten())
        .flatten()
        .ok_or("SHA256SUMS is missing or not a file")?;
    let text = String::from_utf8(bytes).map_err(|_| "SHA256SUMS is not text")?;
    let mut listed = BTreeSet::new();
    for line in text.lines() {
        let (digest, name) = sum_line(line).ok_or("SHA256SUMS has a bad line")?;
        // Plain names only: nothing outside the folder is read.
        if !is_segment(name) {
            return Err("SHA256SUMS names a file outside the release".into());
        }
        let path = folder.join(name);
        if !plain_file(&path) {
            return Err(format!("{name} is missing or not a file"));
        }
        let actual = File::open(&path)
            .and_then(sha256::hex_of)
            .map_err(|e| format!("Could not read {name} ({e})"))?;
        if !actual.eq_ignore_ascii_case(digest) {
            return Err(format!("{name} does not match its checksum"));
        }
        listed.insert(name);
    }
    if let Some(missing) = REQUIRED.iter().find(|name| !listed.contains(**name)) {
        return Err(format!("SHA256SUMS does not list {missing}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_scratch::Scratch;

    fn digest(data: &[u8]) -> String {
        sha256::hex_of(data).unwrap()
    }

    #[test]
    fn the_checksum_must_be_of_this_file() {
        let data = b"archive";
        let good = format!("{}  a.tar.gz\n", digest(data));
        assert_eq!(verify_checksum(good.as_bytes(), "a.tar.gz", data), Ok(()));
        let binary = format!("{} *a.tar.gz", digest(data).to_uppercase());
        assert_eq!(verify_checksum(binary.as_bytes(), "a.tar.gz", data), Ok(()));
        for bad in [
            format!("{}  a.tar.gz\n", digest(b"other")),
            format!("{}  b.tar.gz\n", digest(data)),
            format!("{}  ../a.tar.gz\n", digest(data)),
            format!("{}  a.tar.gz\n{}  b\n", digest(data), digest(data)),
            format!("{}  a.tar.gz", &digest(data)[1..]),
            format!("{} a.tar.gz", digest(data)),
            "a.tar.gz".into(),
            String::new(),
        ] {
            assert!(
                verify_checksum(bad.as_bytes(), "a.tar.gz", data).is_err(),
                "{bad:?}"
            );
        }
    }

    fn line(mode: &str, name: &str) -> String {
        format!("{mode} 0/0 12 2026-12-30 10:00 {name}\n")
    }

    fn listing(extra: &str) -> String {
        line("drwxr-xr-x", "R/") + &line("-rwxr-xr-x", "R/phone-tray") + extra
    }

    #[test]
    fn only_plain_files_and_folders_in_the_release_folder_pass() {
        assert_eq!(check_listing(&listing(""), "R"), Ok(()));
        for (mode, name) in [
            ("lrwxrwxrwx", "R/link -> /etc/passwd"),
            ("hrw-r--r--", "R/link link to R/phone-tray"),
            ("crw-r--r--", "R/device"),
            ("prw-r--r--", "R/fifo"),
            ("-rw-r--r--", "R/../escape"),
            ("-rw-r--r--", "/R/absolute"),
            ("-rw-r--r--", "/etc/passwd"),
            ("-rw-r--r--", "other/file"),
            ("-rw-r--r--", "Rx/file"),
            ("-rw-r--r--", "R"),
            ("-rw-r--r--", "R//file"),
            ("-rw-r--r--", "R/./file"),
            ("-rw-r--r--", "R/a b"),
            ("-rw-r--r--", "R/a\\nb"),
            ("-rw-r--r--", "R/phone-tray"),
            ("drwxr-xr-x", "R/no-slash"),
        ] {
            assert!(
                check_listing(&listing(&line(mode, name)), "R").is_err(),
                "{mode} {name}"
            );
        }
        assert!(check_listing("", "R").is_err());
        assert!(check_listing("R/phone-tray\n", "R").is_err());
        let many: String = (0..MAX_ENTRIES)
            .map(|i| line("-rw-r--r--", &format!("R/f{i}")))
            .collect();
        assert!(check_listing(&listing(&many), "R").is_err());
        let huge = format!("-rw-r--r-- 0/0 {} d t R/big\n", MAX_UNPACKED_BYTES + 1);
        assert!(check_listing(&listing(&huge), "R").is_err());
    }

    fn release_folder() -> (Scratch, String) {
        let dir = Scratch::new("update-sums");
        let mut sums = String::new();
        for name in ["phone-tray", "install.sh", "LICENSE"] {
            std::fs::write(dir.join(name), name).unwrap();
            sums += &format!("{}  {name}\n", digest(name.as_bytes()));
        }
        std::fs::write(dir.join(SUMS), &sums).unwrap();
        (dir, sums)
    }

    #[test]
    fn every_listed_file_must_match() {
        let (dir, _) = release_folder();
        assert_eq!(verify_sums(&dir), Ok(()));
        std::fs::write(dir.join("LICENSE"), "changed").unwrap();
        assert!(verify_sums(&dir).unwrap_err().contains("LICENSE"));
    }

    #[test]
    fn the_program_and_the_installer_must_be_listed() {
        for missing in REQUIRED {
            let (dir, sums) = release_folder();
            let mut rest = sums.clone();
            let start = rest.find(&format!("  {missing}\n")).unwrap() - 64;
            rest.replace_range(start..start + 64 + 3 + missing.len(), "");
            std::fs::write(dir.join(SUMS), rest).unwrap();
            assert!(verify_sums(&dir).unwrap_err().contains(missing));
        }
    }

    #[test]
    fn links_and_names_outside_the_folder_are_refused() {
        let (dir, sums) = release_folder();
        let outside = format!("{}  ../passwd\n", digest(b""));
        std::fs::write(dir.join(SUMS), sums.clone() + &outside).unwrap();
        assert!(verify_sums(&dir).is_err());

        // A link to a file with the right content is still a link.
        std::fs::write(dir.join(SUMS), &sums).unwrap();
        std::fs::rename(dir.join("LICENSE"), dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("LICENSE")).unwrap();
        assert!(verify_sums(&dir).is_err());

        let (dir, sums) = release_folder();
        std::fs::rename(dir.join(SUMS), dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join(SUMS)).unwrap();
        assert!(verify_sums(&dir).is_err(), "{sums}");
    }
}
