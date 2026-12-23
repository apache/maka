//! Android APK validation and staging for self-updates (`docs/dev/updater.md`).
//!
//! An APK is a signed ZIP archive that Android's system package installer
//! installs from a `content:` URI served by the narrow `UpdateApkProvider`.
//! This module keeps the platform-independent rules in Rust: rejecting
//! symlinks, verifying ZIP/APK structure and manifest SHA-256/size on the
//! staged bytes inside app-private storage, marking the staged APK read-only
//! before atomic rename into place, and pruning stale managed files.

use std::{
    fs,
    io::{self, Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{Download, Error};

/// Local file header signature (`PK\x03\x04`) at the start of every non-empty
/// APK / ZIP archive.
const ZIP_LOCAL_HEADER: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
/// End of Central Directory signature (`PK\x05\x06`).
const ZIP_EOCD_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
/// Minimum size of a ZIP End of Central Directory record.
const ZIP_EOCD_MIN_LEN: usize = 22;
/// Maximum distance from EOF where the EOCD signature can appear:
/// 22-byte record plus the maximum 65,535-byte ZIP comment.
const ZIP_EOCD_MAX_TAIL: u64 = (ZIP_EOCD_MIN_LEN + u16::MAX as usize) as u64;
/// Prefix of files managed in the APK staging directory.
const STAGED_PREFIX: &str = "update-";

static NEXT_PART_SEQ: AtomicU64 = AtomicU64::new(1);

/// Validates that `path` is a non-empty regular file (not a symbolic link)
/// with a valid ZIP/APK header and End of Central Directory record.
pub fn validate_apk(path: &Path) -> Result<(), Error> {
    let link_meta = fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err(Error::Install(
            "the downloaded APK must not be a symbolic link".into(),
        ));
    }
    if !link_meta.file_type().is_file() {
        return Err(Error::Install(
            "the downloaded APK is not a regular file".into(),
        ));
    }
    let mut file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(Error::Install(
            "the downloaded APK is not a regular file".into(),
        ));
    }
    validate_open_zip(&mut file, meta.len())
}

/// Validates ZIP local header and End of Central Directory on an already-open
/// regular file handle.
fn validate_open_zip(file: &mut fs::File, len: u64) -> Result<(), Error> {
    if len == 0 {
        return Err(Error::Install("the downloaded APK is empty".into()));
    }
    if len < ZIP_EOCD_MIN_LEN as u64 {
        return Err(Error::Install(
            "the downloaded APK is truncated (too small to be a valid ZIP archive)".into(),
        ));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .map_err(|e| Error::Install(format!("cannot read the downloaded APK header: {e}")))?;
    if magic != ZIP_LOCAL_HEADER {
        return Err(Error::Install(
            "the downloaded APK does not have a valid ZIP header".into(),
        ));
    }
    let tail_start = len.saturating_sub(ZIP_EOCD_MAX_TAIL);
    let tail_len = (len - tail_start) as usize;
    file.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;
    if !has_valid_eocd(&tail) {
        return Err(Error::Install(
            "the downloaded APK is truncated or missing its ZIP central directory".into(),
        ));
    }
    Ok(())
}

/// Checks whether `tail` ends with a well-formed ZIP End of Central Directory
/// record whose declared comment length reaches the end of `tail`.
fn has_valid_eocd(tail: &[u8]) -> bool {
    if tail.len() < ZIP_EOCD_MIN_LEN {
        return false;
    }
    let max_start = tail.len() - ZIP_EOCD_MIN_LEN;
    for pos in (0..=max_start).rev() {
        if tail[pos..pos + 4] == ZIP_EOCD_SIGNATURE {
            let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
            if pos + ZIP_EOCD_MIN_LEN + comment_len == tail.len() {
                return true;
            }
        }
    }
    false
}

/// Validates a 64-character hexadecimal SHA-256 digest and returns its
/// lowercase canonical form.
fn normalize_sha256(expected_sha256: &str) -> Result<String, Error> {
    let trimmed = expected_sha256.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(trimmed.to_ascii_lowercase())
    } else {
        Err(Error::Download(
            "expected a 64-character hexadecimal SHA-256 digest for the APK".into(),
        ))
    }
}

/// Copies `source` into a private, read-only file under `staging_dir` named
/// `update-<sha256>.apk`, verifying its SHA-256 digest, optional byte size,
/// and ZIP/APK structure on the staged bytes before atomically moving it into
/// place and pruning stale staged APK files.
///
/// Rejects symbolic links at `source`, `staging_dir`, or the destination path.
pub fn stage_apk(
    source: &Path,
    staging_dir: &Path,
    expected_sha256: &str,
    expected_size: Option<u64>,
) -> Result<PathBuf, Error> {
    let digest = normalize_sha256(expected_sha256)?;
    let source_meta = fs::symlink_metadata(source)?;
    if source_meta.file_type().is_symlink() {
        return Err(Error::Install(
            "the downloaded APK must not be a symbolic link".into(),
        ));
    }
    if !source_meta.file_type().is_file() {
        return Err(Error::Install(
            "the downloaded APK is not a regular file".into(),
        ));
    }
    ensure_real_directory(staging_dir)?;

    let dest = staging_dir.join(format!("{STAGED_PREFIX}{digest}.apk"));
    if let Ok(dest_meta) = fs::symlink_metadata(&dest)
        && dest_meta.file_type().is_symlink()
    {
        return Err(Error::Install(
            "the APK staging destination must not be a symbolic link".into(),
        ));
    }

    let seq = NEXT_PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let part = staging_dir.join(format!(
        "{STAGED_PREFIX}{digest}.{}.{seq}.apk.part",
        std::process::id()
    ));
    let mut input = fs::File::open(source)?;
    if !input.metadata()?.is_file() {
        return Err(Error::Install(
            "the downloaded APK is not a regular file".into(),
        ));
    }
    let mut output = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&part)?;

    let staged = (|| -> Result<(), Error> {
        let mut download = Download::new(&digest, expected_size);
        let mut written = 0u64;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = match input.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            download.update(&buf[..n])?;
            output.write_all(&buf[..n])?;
            written += n as u64;
        }
        download.finish()?;
        output.flush()?;
        validate_open_zip(&mut output, written)?;
        output.sync_all()?;
        set_readonly(&output)?;
        Ok(())
    })();
    drop(output);
    if let Err(err) = staged {
        let _ = remove_managed_file(&part);
        return Err(err);
    }
    if let Err(err) = replace_file(&part, &dest) {
        let _ = remove_managed_file(&part);
        return Err(err.into());
    }
    prune_staged_apks(staging_dir, Some(&dest));
    Ok(dest)
}

/// Ensures `dir` exists as a real directory (not a symlink).
fn ensure_real_directory(dir: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(Error::Install(
                    "the APK staging directory must not be a symbolic link".into(),
                ));
            }
            if !meta.file_type().is_dir() {
                return Err(Error::Install(
                    "the APK staging path is not a directory".into(),
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            let meta = fs::symlink_metadata(dir)?;
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(Error::Install(
                    "the APK staging path is not a real directory".into(),
                ));
            }
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

/// Marks the staged APK read-only on its open file descriptor before publish.
fn set_readonly(file: &fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o444))
    }
    #[cfg(not(unix))]
    {
        let mut perms = file.metadata()?.permissions();
        perms.set_readonly(true);
        file.set_permissions(perms)
    }
}

/// Atomically replaces `dest` with `part` on Unix; clears read-only before
/// replacing on Windows.
fn replace_file(part: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::rename(part, dest)
    }
    #[cfg(not(unix))]
    {
        if dest.exists() {
            remove_managed_file(dest)?;
        }
        fs::rename(part, dest)
    }
}

/// Windows refuses to unlink files with the read-only attribute set, so clear
/// it before removing or replacing a staged APK.
#[cfg(not(unix))]
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

/// Removes a managed file, clearing read-only first where required.
fn remove_managed_file(path: &Path) -> io::Result<()> {
    #[cfg(not(unix))]
    clear_readonly(path);
    fs::remove_file(path)
}

/// Whether `name` is an APK or in-flight `.apk.part` file managed by
/// [`stage_apk`].
fn is_managed_staged_file(name: &str) -> bool {
    name.starts_with(STAGED_PREFIX) && (name.ends_with(".apk") || name.ends_with(".apk.part"))
}

/// Removes managed `update-*.apk` and `update-*.apk.part` regular files in
/// `staging_dir` other than `keep`.
pub fn prune_staged_apks(staging_dir: &Path, keep: Option<&Path>) {
    let keep_name = keep.and_then(|p| p.file_name());
    let Ok(entries) = fs::read_dir(staging_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        if keep_name.is_some_and(|keep| keep == file_name.as_os_str()) {
            continue;
        }
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if is_managed_staged_file(name) && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = remove_managed_file(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "nsh-updater-apk-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Minimal syntactically valid ZIP bytes: a local file header followed by
    /// an End of Central Directory record with an optional comment.
    fn minimal_apk_bytes(comment: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&ZIP_LOCAL_HEADER);
        bytes.extend_from_slice(&[0u8; 26]);
        bytes.extend_from_slice(&ZIP_EOCD_SIGNATURE);
        bytes.extend_from_slice(&[0u8; 16]);
        let comment_len = u16::try_from(comment.len()).unwrap();
        bytes.extend_from_slice(&comment_len.to_le_bytes());
        bytes.extend_from_slice(comment);
        bytes
    }

    #[test]
    fn validates_complete_apk_and_rejects_corrupt_or_truncated_files() {
        let dir = TempDir::new("validate");

        let valid = dir.path().join("valid.apk");
        fs::write(&valid, minimal_apk_bytes(b"")).unwrap();
        assert!(validate_apk(&valid).is_ok());

        let commented = dir.path().join("commented.apk");
        fs::write(&commented, minimal_apk_bytes(b"signed-apk")).unwrap();
        assert!(validate_apk(&commented).is_ok());

        let empty = dir.path().join("empty.apk");
        fs::write(&empty, b"").unwrap();
        assert!(validate_apk(&empty).is_err());

        let not_zip = dir.path().join("html.apk");
        fs::write(&not_zip, b"<html>404 Not Found</html>").unwrap();
        assert!(validate_apk(&not_zip).is_err());

        let truncated = dir.path().join("truncated.apk");
        let mut cut = minimal_apk_bytes(b"");
        cut.truncate(cut.len() - 4);
        fs::write(&truncated, cut).unwrap();
        assert!(validate_apk(&truncated).is_err());

        let trailing_garbage = dir.path().join("trailing.apk");
        let mut bad = minimal_apk_bytes(b"");
        bad.extend_from_slice(b"extra");
        fs::write(&trailing_garbage, bad).unwrap();
        assert!(validate_apk(&trailing_garbage).is_err());

        assert!(validate_apk(dir.path()).is_err());
        assert!(validate_apk(&dir.path().join("missing.apk")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_source_and_symlink_staging_dir() {
        let dir = TempDir::new("symlink");
        let real = dir.path().join("real.apk");
        let payload = minimal_apk_bytes(b"real");
        let digest = crate::sha256(&payload);
        fs::write(&real, &payload).unwrap();

        let link = dir.path().join("link.apk");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(validate_apk(&link).is_err());

        let staging = dir.path().join("staging");
        assert!(stage_apk(&link, &staging, &digest, Some(payload.len() as u64)).is_err());

        let real_dir = dir.path().join("real-staging");
        fs::create_dir_all(&real_dir).unwrap();
        let link_dir = dir.path().join("link-staging");
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
        assert!(stage_apk(&real, &link_dir, &digest, Some(payload.len() as u64)).is_err());

        // A symlink planted at the destination name is also rejected.
        fs::create_dir_all(&staging).unwrap();
        let dest_link = staging.join(format!("update-{digest}.apk"));
        std::os::unix::fs::symlink(&real, &dest_link).unwrap();
        assert!(stage_apk(&real, &staging, &digest, Some(payload.len() as u64)).is_err());
    }

    #[test]
    fn stages_verified_readonly_apk_atomically_and_prunes_precisely() {
        let dir = TempDir::new("stage");
        let src = dir.path().join("download-v2.apk");
        let staging = dir.path().join("cache/nsh-updater-apks");
        let payload = minimal_apk_bytes(b"v2");
        let digest = crate::sha256(&payload);
        fs::write(&src, &payload).unwrap();

        fs::create_dir_all(&staging).unwrap();
        let stale_apk = staging.join("update-old.apk");
        let stale_apk_part = staging.join("update-old.apk.part");
        let non_apk_part = staging.join("update-notes.txt.part");
        let unrelated = staging.join("keep-me.txt");
        fs::write(&stale_apk, b"old").unwrap();
        fs::write(&stale_apk_part, b"part").unwrap();
        fs::write(&non_apk_part, b"not an apk part").unwrap();
        fs::write(&unrelated, b"unrelated").unwrap();

        let staged = stage_apk(
            &src,
            &staging,
            &digest.to_ascii_uppercase(),
            Some(payload.len() as u64),
        )
        .unwrap();
        assert_eq!(staged, staging.join(format!("update-{digest}.apk")));
        assert_eq!(fs::read(&staged).unwrap(), payload);
        assert!(fs::metadata(&staged).unwrap().permissions().readonly());
        assert!(!stale_apk.exists());
        assert!(!stale_apk_part.exists());
        // Precise pruning keeps non-`.apk.part` and unrelated files untouched.
        assert!(non_apk_part.exists());
        assert!(unrelated.exists());

        // Re-staging the same digest atomically replaces the existing read-only file.
        let restaged = stage_apk(&src, &staging, &digest, Some(payload.len() as u64)).unwrap();
        assert_eq!(restaged, staged);
        assert_eq!(fs::read(&restaged).unwrap(), payload);
        assert!(fs::metadata(&restaged).unwrap().permissions().readonly());

        // Pruning with `None` removes managed `.apk` files even when read-only.
        prune_staged_apks(&staging, None);
        assert!(!restaged.exists());
        assert!(non_apk_part.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn rejects_tampered_digest_wrong_size_and_invalid_apk_without_disturbing_existing_stage() {
        let dir = TempDir::new("stage-invalid");
        let staging = dir.path().join("staging");
        let good_payload = minimal_apk_bytes(b"good");
        let good_digest = crate::sha256(&good_payload);
        let good_src = dir.path().join("good.apk");
        fs::write(&good_src, &good_payload).unwrap();
        let existing = stage_apk(
            &good_src,
            &staging,
            &good_digest,
            Some(good_payload.len() as u64),
        )
        .unwrap();

        // Tampered file fails digest check against the manifest's SHA-256.
        let tampered_src = dir.path().join("tampered.apk");
        fs::write(&tampered_src, minimal_apk_bytes(b"tampered")).unwrap();
        assert!(
            stage_apk(
                &tampered_src,
                &staging,
                &good_digest,
                Some(good_payload.len() as u64),
            )
            .is_err()
        );
        // Wrong size fails.
        assert!(
            stage_apk(
                &good_src,
                &staging,
                &good_digest,
                Some(good_payload.len() as u64 + 1),
            )
            .is_err()
        );
        // Malformed digest (traversal / short key) is rejected.
        assert!(stage_apk(&good_src, &staging, "../../evil", None).is_err());

        // Non-ZIP payload whose SHA-256 matches still fails ZIP/EOCD validation.
        let bogus_bytes = b"not a zip archive at all";
        let bogus_digest = crate::sha256(bogus_bytes);
        let bogus_src = dir.path().join("bogus.apk");
        fs::write(&bogus_src, bogus_bytes).unwrap();
        assert!(
            stage_apk(
                &bogus_src,
                &staging,
                &bogus_digest,
                Some(bogus_bytes.len() as u64),
            )
            .is_err()
        );

        // Existing valid staged APK stays intact and no `.apk.part` lingers.
        assert!(existing.exists());
        assert_eq!(fs::read(&existing).unwrap(), good_payload);
        let left_parts: Vec<_> = fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(left_parts.is_empty(), "{left_parts:?}");
    }
}
