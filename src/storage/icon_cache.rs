//! Icon cache: content-addressed PNG storage keyed by app identity.
//!
//! Each cached icon lives in one private file under
//! `cache_dir/ICON_CACHE_SUBDIR/`, named by a stable 128-bit FNV-1a hash of the
//! app's identity ([`IconKey`]). The hash folds in every identity field with an
//! explicit length prefix, so hostile text in a serial or package name (e.g.
//! `../../etc`, or a package containing `/`) can never escape the cache
//! directory or collide across fields — the on-disk name is always exactly 32
//! lowercase hex digits plus `.png`.
//!
//! Stored bytes must carry the PNG signature and stay within
//! [`MAX_ICON_PNG_BYTES`]; writes go through [`write_private_atomic`] (mode
//! 0600 in a 0700 directory) and reads through [`read_bounded`]. Loading never
//! panics: any missing file, I/O error, oversized file or missing signature
//! yields `None`.

use std::path::PathBuf;

use crate::model::{AppPaths, IconKey, StorageError, ICON_CACHE_SUBDIR, MAX_ICON_PNG_BYTES};
use crate::storage::{read_bounded, write_private_atomic};

/// 8-byte PNG file signature every stored/loaded icon must begin with.
const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// FNV-1a 128-bit offset basis.
const FNV_OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
/// FNV-1a 128-bit prime.
const FNV_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013B;

/// FNV-1a over a sequence of byte parts, each part prefixed by its length as
/// 8 little-endian bytes. The length prefix makes the concatenation injective,
/// so distinct field tuples never hash the same way regardless of their bytes.
pub(crate) fn fnv1a_128(parts: &[&[u8]]) -> u128 {
    let mut hash = FNV_OFFSET_BASIS;
    let mut fold = |byte: u8| {
        hash ^= byte as u128;
        hash = hash.wrapping_mul(FNV_PRIME);
    };
    for part in parts {
        for b in (part.len() as u64).to_le_bytes() {
            fold(b);
        }
        for &b in *part {
            fold(b);
        }
    }
    hash
}

/// Stable cache file name for an icon: 32 lowercase hex digits plus `.png`.
///
/// The name is derived purely from the hash of the identity, so it never
/// contains any bytes from the (untrusted) serial or package name.
pub fn icon_file_name(key: &IconKey) -> String {
    let user = key.user.0.to_le_bytes();
    let version_code = key.version_code.to_le_bytes();
    let last_update_time = key.last_update_time.to_le_bytes();
    let hash = fnv1a_128(&[
        key.serial.as_bytes(),
        &user,
        key.package.as_bytes(),
        &version_code,
        &last_update_time,
    ]);
    format!("{:032x}.png", hash)
}

/// Absolute path of the cache file for `key`: `cache_dir/ICON_CACHE_SUBDIR/<name>`.
pub fn icon_path(paths: &AppPaths, key: &IconKey) -> PathBuf {
    paths
        .cache_dir
        .join(ICON_CACHE_SUBDIR)
        .join(icon_file_name(key))
}

/// Whether `bytes` begins with the 8-byte PNG signature.
fn has_png_signature(bytes: &[u8]) -> bool {
    bytes.len() >= PNG_SIGNATURE.len() && bytes[..PNG_SIGNATURE.len()] == PNG_SIGNATURE
}

/// Atomically store `png` for `key`, returning the written path.
///
/// Rejects content that is not a PNG (missing signature) or larger than
/// [`MAX_ICON_PNG_BYTES`] with [`StorageError::Serialize`], before touching the
/// filesystem. The write itself uses [`write_private_atomic`] (private mode,
/// atomic rename), creating the icon directory with private permissions.
pub fn store_icon(paths: &AppPaths, key: &IconKey, png: &[u8]) -> Result<PathBuf, StorageError> {
    if png.len() > MAX_ICON_PNG_BYTES {
        return Err(StorageError::Serialize(format!(
            "icon PNG is {} bytes, exceeds limit of {}",
            png.len(),
            MAX_ICON_PNG_BYTES
        )));
    }
    if !has_png_signature(png) {
        return Err(StorageError::Serialize(
            "icon data is missing the PNG signature".to_string(),
        ));
    }

    let path = icon_path(paths, key);
    write_private_atomic(&path, png)?;
    Ok(path)
}

/// Load the cached icon for `key`, or `None`.
///
/// Returns `None` when the file is missing, cannot be read, exceeds
/// [`MAX_ICON_PNG_BYTES`], or does not carry the PNG signature. Never panics or
/// surfaces an error: a corrupt cache entry is simply treated as absent.
pub fn load_icon(paths: &AppPaths, key: &IconKey) -> Option<Vec<u8>> {
    let path = icon_path(paths, key);
    let bytes = read_bounded(&path, MAX_ICON_PNG_BYTES).ok()??;
    if has_png_signature(&bytes) {
        Some(bytes)
    } else {
        None
    }
}

/// Remove the cached icon for `key`. A missing file is not an error.
pub fn remove_icon(paths: &AppPaths, key: &IconKey) -> std::io::Result<()> {
    match std::fs::remove_file(icon_path(paths, key)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}
