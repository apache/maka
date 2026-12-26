//! Patches between two versions of an app or of its package
//! ([`crate::Delta`]).
//!
//! A release offers, beside each archive, a zstd patch from the previous
//! version (`nsh update-manifest --previous`). Its reference is the old
//! app's files written by [`base`]: a `.tar` that depends only on paths,
//! file contents and symbolic links, so the publisher (from the old
//! archive) and the installed app (from its directory) write the same
//! bytes. Its result is a `.tar` of the new app, which installs as the
//! archive does. Both ends are checked by hash; a mismatch means the full
//! archive.
//!
//! A package (`.nshpkg`) offers patches from earlier packages the same way
//! (`nsh update-manifest --previous-package`). Their reference and result
//! are the two packages' raw encodings ([`package_base`]), whose SHA-256s
//! are the packages' identities, so either encoding of either package
//! makes the same patch, and the client checks what it rebuilt against the
//! new package's identity before verifying it as a whole download.

use std::io::{self, Read, Write};

use sha2::{Digest as _, Sha256};

#[cfg(any(
    all(target_os = "linux", not(target_env = "ohos")),
    target_os = "macos",
    windows
))]
pub use self::app::{base, tree};
use crate::Error;

/// The level patches are made at: slow (a minute for a 100 MB app, made
/// once in the release's CI), small.
const LEVEL: i32 = 19;
/// The largest window a patch may need, 2 GiB (`--long=31`).
const WINDOW_LOG_MAX: u32 = 31;

/// Writes into `out` the patch that makes `result` from `base`.
pub fn make(base: &[u8], result: &[u8], out: impl Write) -> Result<(), Error> {
    let span = (base.len() + result.len()).max(1) as u64;
    let window_log = (64 - (span - 1).leading_zeros()).clamp(20, WINDOW_LOG_MAX);
    let mut encoder = zstd::stream::write::Encoder::with_ref_prefix(out, LEVEL, base)?;
    encoder.long_distance_matching(true)?;
    encoder.window_log(window_log)?;
    encoder.set_pledged_src_size(Some(result.len() as u64))?;
    encoder.write_all(result)?;
    encoder.finish()?;
    Ok(())
}

/// Applies `patch` to `base` into `out`; fails unless what it wrote has the
/// SHA-256 `result`.
pub fn apply(base: &[u8], patch: impl Read, out: impl Write, result: &str) -> Result<(), Error> {
    let bad = |e: io::Error| Error::Download(format!("the patch does not apply: {e}"));
    let mut decoder = zstd::stream::read::Decoder::with_ref_prefix(io::BufReader::new(patch), base)
        .map_err(bad)?;
    decoder.window_log_max(WINDOW_LOG_MAX).map_err(bad)?;
    let mut out = Hashing::new(out);
    io::copy(&mut decoder, &mut out).map_err(bad)?;
    let actual = out.finish()?;
    if actual != result.to_ascii_lowercase() {
        return Err(Error::Download(format!(
            "what the patch made has SHA-256 {actual}, the manifest says {result}"
        )));
    }
    Ok(())
}

/// The largest package, in its raw encoding, a device patches from or to
/// ([`package_base`]). Both are in memory at once while a patch applies,
/// so larger packages download whole; `nsh update-manifest` writes no patch
/// a device would not use.
pub const PACKAGE_PATCH_LIMIT: u64 = 32 << 20;

/// The identity of `package`, a `.nshpkg` in either encoding: the SHA-256
/// of its raw encoding, the `base` or `result` of a [`crate::Delta`] in
/// [`crate::PackageAsset::deltas`]. A compressed package is hashed as it
/// decompresses, without holding its raw encoding. The package's own
/// signature is checked, not its certificate.
pub fn package_identity(package: &[u8]) -> Result<String, Error> {
    nsh_package::identity(package).map_err(not_a_base)
}

/// The reference of a package patch: `package`, a `.nshpkg` in either
/// encoding, in its raw encoding, whose SHA-256 is its
/// [`package_identity`]. Refused when that is larger than `limit` bytes,
/// read from the package's header ([`nsh_package::raw_size`]) before
/// anything is decompressed. The package's own signature is checked, not
/// its certificate: call it on packages the app's trust store accepted, or
/// the publisher's own.
pub fn package_base(package: Vec<u8>, limit: u64) -> Result<Vec<u8>, Error> {
    let size = nsh_package::raw_size(&package).map_err(not_a_base)?;
    if size > limit {
        return Err(Error::Download(format!(
            "the package is {size} bytes uncompressed, over the {limit} a patch applies to"
        )));
    }
    // Not compressed: the raw encoding is the file, once its signature
    // checks out. (A compressed file of the same length has another hash.)
    if size == package.len() as u64 && crate::sha256(&package) == package_identity(&package)? {
        return Ok(package);
    }
    nsh_package::decompress(&package).map_err(not_a_base)
}

fn not_a_base(e: nsh_package::Error) -> Error {
    Error::Download(format!("not a package a patch applies to: {e}"))
}

/// The reference and result of an app's patch: `.tar`s of its files,
/// which only the desktop installs.
#[cfg(any(
    all(target_os = "linux", not(target_env = "ohos")),
    target_os = "macos",
    windows
))]
mod app {
    use std::{
        fs,
        io::{self, Write},
        path::Path,
    };

    use super::Hashing;
    use crate::Error;

    /// Writes `app` (a directory or `.app`) into `out` as a patch's reference
    /// and returns its SHA-256: entries in byte order under `app/`, every mode,
    /// owner and time the same. Skips AppleDouble files (`._<name>`) and what
    /// the updater leaves in an app (`.nsh-updater-…`).
    pub fn base(app: &Path, out: impl Write) -> Result<String, Error> {
        let mut out = Hashing::new(out);
        write_tree(app, "app", false, &mut out)?;
        Ok(out.finish()?)
    }

    /// Writes `app` into `out` as a `.tar` to install, under its own name, with
    /// its executable bits, and returns its SHA-256: the result of a patch
    /// when the new archive is a `.zip`.
    pub fn tree(app: &Path, out: impl Write) -> Result<String, Error> {
        let name = app
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::Install(format!("{}: no file name", app.display())))?;
        let mut out = Hashing::new(out);
        write_tree(app, name, true, &mut out)?;
        Ok(out.finish()?)
    }

    fn write_tree(root: &Path, name: &str, modes: bool, out: impl Write) -> Result<(), Error> {
        let mut tar = tar::Builder::new(out);
        tar.follow_symlinks(false);
        append(&mut tar, root, name, modes)?;
        tar.into_inner()?.flush()?;
        Ok(())
    }

    fn header(kind: tar::EntryType, mode: u32, size: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(size);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header
    }

    fn append<W: Write>(
        tar: &mut tar::Builder<W>,
        path: &Path,
        name: &str,
        modes: bool,
    ) -> Result<(), Error> {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(path)?;
            let mut header = header(tar::EntryType::Symlink, 0o777, 0);
            tar.append_link(&mut header, name, target)?;
        } else if meta.is_dir() {
            let mut header = header(tar::EntryType::Directory, 0o755, 0);
            tar.append_data(&mut header, format!("{name}/"), io::empty())?;
            let mut entries = fs::read_dir(path)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<Result<Vec<_>, _>>()?;
            entries.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
            for entry in entries {
                let Some(child) = entry.to_str() else {
                    return Err(Error::Install(format!(
                        "{}: a file name that is not UTF-8",
                        path.display()
                    )));
                };
                if child.starts_with("._") || child.starts_with(crate::install::STAGING) {
                    continue;
                }
                append(tar, &path.join(child), &format!("{name}/{child}"), modes)?;
            }
        } else {
            let mode = if modes && executable(&meta) {
                0o755
            } else {
                0o644
            };
            let mut header = header(tar::EntryType::Regular, mode, meta.len());
            tar.append_data(&mut header, name, fs::File::open(path)?)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn executable(meta: &fs::Metadata) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }

    #[cfg(not(unix))]
    fn executable(_: &fs::Metadata) -> bool {
        false
    }
}

/// A writer that hashes what it passes on.
struct Hashing<W> {
    inner: W,
    hash: Sha256,
}

impl<W: Write> Hashing<W> {
    fn new(inner: W) -> Self {
        Hashing {
            inner,
            hash: Sha256::new(),
        }
    }

    fn finish(mut self) -> io::Result<String> {
        self.inner.flush()?;
        Ok(crate::hex(&self.hash.finalize()))
    }
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        windows
    ))]
    use std::{fs, path::Path};

    use super::*;

    #[cfg(any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        windows
    ))]
    fn app(dir: &Path, main: &[u8], extra: Option<&[u8]>) -> std::path::PathBuf {
        let root = dir.join("Pal");
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("pal"), main).unwrap();
        fs::write(root.join("assets/app.js"), b"console.log(1)").unwrap();
        if let Some(extra) = extra {
            fs::write(root.join("assets/new.txt"), extra).unwrap();
        }
        root
    }

    #[cfg(any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        windows
    ))]
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nsh-delta-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A package of build `build` whose bundle is `source`, in format 2
    /// (compressed when that is smaller) or, with `format_1`, as packages
    /// for older runtimes are.
    fn package(build: u64, source: &str, format_1: bool) -> Vec<u8> {
        let root = nsh_package::SecretKey::generate().unwrap();
        let release = nsh_package::SecretKey::from_base64(RELEASE).unwrap();
        let cert = nsh_package::certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        let app = nsh_package::App {
            id: "com.example.app".into(),
            name: "App".into(),
            version: format!("1.0.{build}"),
            build,
        };
        let contents = nsh_package::Contents::new(app, source).min_runtime("0.1.0");
        if format_1 {
            nsh_package::build(&contents, &release, &cert).unwrap()
        } else {
            nsh_package::build_format_2(&contents, &release, &cert).unwrap()
        }
    }

    /// The release key of [`package`]: the seed `[1; 32]`, so a test can
    /// sign a package again as a newer `nsh` would ([`with_newer_kind`]).
    const RELEASE: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

    /// `package` (format 2, signed with [`RELEASE`]) as an `nsh` newer than
    /// this runtime writes it: its last file of a kind this runtime does not
    /// know, which it leaves unused; compressed.
    fn with_newer_kind(package: &[u8]) -> Vec<u8> {
        use ed25519_dalek::Signer as _;
        use sha2::Digest as _;
        let raw = nsh_package::decompress(package).unwrap();
        // Magic, format, flags, then the header's length and the header.
        let len = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
        let mut header: serde_json::Value = serde_json::from_slice(&raw[12..12 + len]).unwrap();
        let files = header["files"].as_array_mut().unwrap();
        files.last_mut().unwrap()["kind"] = "newerKind".into();
        let header = serde_json::to_vec(&header).unwrap();
        let mut out = raw[..8].to_vec();
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(&raw[12 + len..raw.len() - 64]);
        // Format 2's signature: over its context and the SHA-256 of the raw
        // encoding before the signature.
        let mut message = b"nsh-package-v2\0".to_vec();
        message.extend_from_slice(&sha2::Sha256::digest(&out));
        let key = ed25519_dalek::SigningKey::from_bytes(&[1; 32]);
        out.extend_from_slice(&key.sign(&message).to_bytes());
        nsh_package::compress(&out).unwrap()
    }

    fn bundle(lines: u32, edit: &str) -> String {
        (0..lines)
            .map(|i| {
                format!(
                    "export const label{i} = \"item {i}: {}\";\n",
                    i * 7919 % 1013
                )
            })
            .collect::<String>()
            + edit
    }

    #[test]
    fn a_package_patch_rebuilds_the_new_package_from_either_encoding() {
        for (old_format_1, new_format_1) in [(false, false), (true, false), (true, true)] {
            let old = package(4, &bundle(20_000, ""), old_format_1);
            let new = package(
                5,
                &bundle(20_000, "export const added = 1;\n"),
                new_format_1,
            );
            let base = package_base(old.clone(), PACKAGE_PATCH_LIMIT).unwrap();
            let result = package_base(new.clone(), PACKAGE_PATCH_LIMIT).unwrap();
            // The references are the packages' identities.
            assert_eq!(crate::sha256(&base), nsh_package::identity(&old).unwrap());
            let identity = package_identity(&new).unwrap();
            assert_eq!(crate::sha256(&result), identity);
            // Either encoding is refused over the limit, before it is
            // decompressed: the raw encoding of both is over 500 KB.
            assert!(base.len() > 500_000 && result.len() > 500_000);
            assert!(package_base(old.clone(), 500_000).is_err());
            assert!(package_base(new.clone(), 500_000).is_err());
            assert_eq!(
                package_base(new.clone(), result.len() as u64).unwrap(),
                result
            );
            let mut patch = Vec::new();
            make(&base, &result, &mut patch).unwrap();
            assert!(
                patch.len() * 20 < new.len(),
                "patch {} bytes, package {}",
                patch.len(),
                new.len()
            );
            let mut out = Vec::new();
            apply(&base, &patch[..], &mut out, &identity).unwrap();
            assert_eq!(out, result);
            assert_eq!(nsh_package::identity(&out).unwrap(), identity);
            // Another package as the reference does not make it.
            assert!(apply(&result, &patch[..], io::sink(), &identity).is_err());
        }
        assert!(package_base(b"NSHP not a package".to_vec(), PACKAGE_PATCH_LIMIT).is_err());
        assert!(package_identity(b"NSHP not a package").is_err());
    }

    /// A package a newer `nsh` wrote, with a file kind this runtime does not
    /// know, is a base as any other: its size is read, not its files.
    #[test]
    fn a_package_of_a_newer_nsh_is_a_base() {
        let old = with_newer_kind(&package(4, &bundle(20_000, ""), false));
        let new = package(5, &bundle(20_000, "export const added = 1;\n"), false);
        let base = package_base(old.clone(), PACKAGE_PATCH_LIMIT).unwrap();
        assert!(old.len() < base.len());
        assert_eq!(base.len() as u64, nsh_package::raw_size(&old).unwrap());
        assert_eq!(crate::sha256(&base), package_identity(&old).unwrap());
        assert!(package_base(old.clone(), base.len() as u64 - 1).is_err());
        let result = package_base(new, PACKAGE_PATCH_LIMIT).unwrap();
        let mut patch = Vec::new();
        make(&base, &result, &mut patch).unwrap();
        let mut out = Vec::new();
        apply(&base, &patch[..], &mut out, &crate::sha256(&result)).unwrap();
        assert_eq!(out, result);
    }

    #[cfg(any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        windows
    ))]
    #[test]
    fn a_base_depends_only_on_contents() {
        let dir = scratch("base");
        let one = app(&dir.join("one"), b"main v1", None);
        let two = app(&dir.join("two"), b"main v1", None);
        fs::rename(&two, dir.join("two/Renamed")).unwrap();
        let two = dir.join("two/Renamed");
        // What the updater and macOS leave in an app does not count.
        fs::write(two.join(".nsh-updater-old-pal"), b"x").unwrap();
        fs::write(two.join("assets/._app.js"), b"x").unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        assert_eq!(base(&one, &mut a).unwrap(), base(&two, &mut b).unwrap());
        assert_eq!(a, b);
        fs::write(two.join("pal"), b"main v2").unwrap();
        assert_ne!(
            base(&one, io::sink()).unwrap(),
            base(&two, io::sink()).unwrap()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        windows
    ))]
    #[test]
    fn a_patch_rebuilds_the_new_app_or_fails() {
        let dir = scratch("patch");
        let big: Vec<u8> = (0..200_000u32)
            .flat_map(|i| (i * 7919).to_le_bytes())
            .collect();
        let old = app(&dir.join("old"), &big, None);
        let mut newer = big.clone();
        newer[1000..1010].copy_from_slice(b"0123456789");
        let new = app(&dir.join("new"), &newer, Some(b"added"));
        let mut reference = Vec::new();
        base(&old, &mut reference).unwrap();
        let mut result = Vec::new();
        let result_sha = tree(&new, &mut result).unwrap();
        let mut patch = Vec::new();
        make(&reference, &result, &mut patch).unwrap();
        assert!(
            patch.len() * 20 < result.len(),
            "patch {} bytes",
            patch.len()
        );

        let mut out = Vec::new();
        apply(&reference, &patch[..], &mut out, &result_sha).unwrap();
        assert_eq!(out, result);
        let mut entries = tar::Archive::new(&out[..]);
        let names: Vec<String> = entries
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.contains(&"Pal/assets/new.txt".to_owned()),
            "{names:?}"
        );

        // Another reference, or another result, is refused.
        let mut other = Vec::new();
        base(&new, &mut other).unwrap();
        assert!(apply(&other, &patch[..], io::sink(), &result_sha).is_err());
        assert!(apply(&reference, &patch[..], io::sink(), "00").is_err());
        let _ = fs::remove_dir_all(dir);
    }
}
