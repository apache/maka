//! Debian and RPM packages of a Linux app (`nsh package --target linux
//! --format deb|rpm`), written in Rust without `dpkg-deb` or `rpmbuild`:
//! a `.deb` is an `ar` archive of two gzipped tars, an `.rpm` a lead, two
//! headers and a gzipped `cpio` archive.
//!
//! Both install the packaged directory the way the AppImage lays it out
//! ([`crate::linux_store::install_prefix`]): the app in `/usr/lib/<id>`,
//! its executable linked from `/usr/bin`, the desktop entry, icon and
//! AppStream metainfo under `/usr/share`. Desktops pick those up through
//! the triggers `desktop-file-utils` and `hicolor-icon-theme` install, so
//! neither package runs scripts.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
use md5::Md5;
use sha2::{Digest as _, Sha256};

use crate::linux_store::LinuxApp;

/// What the Linux runner links, by Debian and by Fedora package name.
const GTK: (&str, &str) = ("libgtk-4-1", "gtk4");
/// The oldest GTK the runner starts on: what its crates are built for (the
/// `v4_14` feature of `gtk4`).
const GTK_VERSION: &str = "4.14";
/// The C library, by Debian and by Fedora package name.
const GLIBC: (&str, &str) = ("libc6", "glibc");
/// What the Linux runner opens for its first web view, by Debian package name
/// and by the library as RPM names it, since Fedora (`webkitgtk6.0`) and
/// openSUSE (`libwebkitgtk-6_0-4`) have no package name in common: only an app
/// that may make one depends on it.
const WEBKIT: (&str, &str) = ("libwebkitgtk-6.0-4", "libwebkitgtk-6.0.so.4()(64bit)");

/// A package an app depends on.
struct Dependency {
    deb: &'static str,
    /// A package, or a library one provides.
    rpm: &'static str,
    /// The oldest version that does.
    since: Option<String>,
}

/// The packages the app of `meta` depends on.
fn depends(meta: &Meta<'_>) -> Vec<Dependency> {
    let package = |(deb, rpm), since| Dependency { deb, rpm, since };
    let mut out = vec![package(GTK, Some(GTK_VERSION.to_owned()))];
    if let Some((major, minor)) = meta.glibc {
        out.push(package(GLIBC, Some(format!("{major}.{minor}"))));
    }
    if meta.web_view {
        out.push(package(WEBKIT, None));
    }
    out
}

/// One path a package installs, relative to `/`, without a leading `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    path: String,
    kind: Kind,
    /// The permission bits.
    mode: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Dir,
    File(Vec<u8>),
    Link(String),
}

impl Entry {
    fn size(&self) -> u64 {
        match &self.kind {
            Kind::Dir => 0,
            Kind::File(data) => data.len() as u64,
            Kind::Link(to) => to.len() as u64,
        }
    }

    /// The mode with its file type bits.
    fn full_mode(&self) -> u32 {
        self.mode
            | match self.kind {
                Kind::Dir => 0o040000,
                Kind::File(_) => 0o100000,
                Kind::Link(_) => 0o120000,
            }
    }
}

/// Everything under `root`, sorted by path; `root` itself is not listed.
fn entries(root: &Path) -> anyhow::Result<Vec<Entry>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<Entry>) -> anyhow::Result<()> {
        for item in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
            let item = item?;
            let path = item.path();
            let rel = path
                .strip_prefix(root)?
                .to_str()
                .with_context(|| format!("{} is not UTF-8", path.display()))?
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path)?;
            let kind = if meta.file_type().is_symlink() {
                let to = fs::read_link(&path)?;
                Kind::Link(to.to_string_lossy().replace('\\', "/"))
            } else if meta.is_dir() {
                Kind::Dir
            } else {
                Kind::File(fs::read(&path).with_context(|| format!("read {}", path.display()))?)
            };
            let mode = match kind {
                Kind::Dir | Kind::Link(_) => 0o755,
                Kind::File(_) if executable(&meta) => 0o755,
                Kind::File(_) => 0o644,
            };
            let is_dir = kind == Kind::Dir;
            out.push(Entry {
                path: rel,
                kind,
                mode,
            });
            if is_dir {
                walk(root, &path, out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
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

/// The package name: the app's name in lower case, other characters than
/// letters, digits, `+`, `-` and `.` replaced by `-` (what Debian allows).
fn package_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '+' | '-' | '.') => c,
            _ => '-',
        })
        .collect();
    while out.starts_with(['-', '+', '.']) {
        out.remove(0);
    }
    if out.len() < 2 {
        out.insert_str(0, "app");
    }
    out
}

/// The version as both formats order it: a semver pre-release
/// (`1.2.0-beta.1`) sorts before its release with `~`; a hyphen would end
/// the version (rpm) or start the revision (Debian).
fn package_version(version: &str) -> String {
    version.replacen('-', "~", 1).replace('-', ".")
}

/// Debian's and RPM's names of the processor the executable `exe` is built
/// for, read from its ELF header; `data` is what the file holds.
fn arch(exe: &Path, data: &[u8]) -> anyhow::Result<(&'static str, &'static str)> {
    let mut header = [0; 20];
    if data.len() >= 20 {
        header.copy_from_slice(&data[..20]);
    }
    match crate::linux_store::elf_arch(&header) {
        Some("x86_64") => Ok(("amd64", "x86_64")),
        Some("aarch64") => Ok(("arm64", "aarch64")),
        _ => bail!(
            "{} is not an x86_64 or aarch64 ELF executable",
            exe.display()
        ),
    }
}

/// The time packages stamp their files with: `SOURCE_DATE_EPOCH` (for
/// reproducible builds), else now.
fn timestamp() -> u64 {
    std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
        })
}

/// What both packages say of the app.
struct Meta<'a> {
    name: String,
    version: String,
    summary: &'a str,
    description: Option<&'a str>,
    homepage: Option<&'a str>,
    license: Option<&'a str>,
    maintainer: &'a str,
    mtime: u64,
    /// It may make a web view.
    web_view: bool,
    /// The oldest glibc its executable starts on ([`crate::elf::glibc_needed`]).
    glibc: Option<(u32, u32)>,
}

impl<'a> Meta<'a> {
    fn of(app: &'a LinuxApp<'a>, web_view: bool, glibc: Option<(u32, u32)>) -> Self {
        Self {
            name: package_name(app.name),
            version: package_version(app.version),
            summary: app.store.summary.as_deref().unwrap_or(app.name),
            description: app.store.description.as_deref(),
            homepage: app.store.homepage.as_deref(),
            license: app.store.license.as_deref(),
            maintainer: app.store.developer.as_deref().unwrap_or(app.name),
            mtime: timestamp(),
            web_view,
            glibc,
        }
    }
}

/// Lays out the packaged directory `dir` as the packages install it, in
/// `<out>/<stem>.pkgroot` ([`crate::package::output_stem`]), and reads it
/// back.
fn stage(dir: &Path, out: &Path, app: &LinuxApp<'_>) -> anyhow::Result<Vec<Entry>> {
    let root = out.join(format!("{}.pkgroot", crate::package::output_stem(app.name)));
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    crate::linux_store::install_prefix(dir, &root.join("usr"), app)?;
    let files = entries(&root);
    let _ = fs::remove_dir_all(&root);
    files
}

/// `<out>/<name>_<version>_<arch>.deb` from the packaged directory `dir`, of
/// an app that may make a web view or not.
pub(crate) fn deb(
    dir: &Path,
    out: &Path,
    app: &LinuxApp<'_>,
    web_view: bool,
) -> anyhow::Result<PathBuf> {
    let exe = dir.join(app.executable);
    let data = fs::read(&exe).with_context(|| format!("read {}", exe.display()))?;
    let (arch, _) = arch(&exe, &data)?;
    let meta = Meta::of(app, web_view, crate::elf::glibc_needed(&data));
    let files = stage(dir, out, app)?;
    let path = out.join(format!("{}_{}_{arch}.deb", meta.name, meta.version));
    fs::write(&path, deb_bytes(&meta, arch, &files)?)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

/// `<out>/<name>-<version>-1.<arch>.rpm` from the packaged directory `dir`,
/// of an app that may make a web view or not.
pub(crate) fn rpm(
    dir: &Path,
    out: &Path,
    app: &LinuxApp<'_>,
    web_view: bool,
) -> anyhow::Result<PathBuf> {
    let exe = dir.join(app.executable);
    let data = fs::read(&exe).with_context(|| format!("read {}", exe.display()))?;
    let (_, arch) = arch(&exe, &data)?;
    let meta = Meta::of(app, web_view, crate::elf::glibc_needed(&data));
    let files = stage(dir, out, app)?;
    let path = out.join(format!("{}-{}-1.{arch}.rpm", meta.name, meta.version));
    fs::write(&path, rpm_bytes(&meta, arch, app.id, &files)?)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

// Debian

fn deb_control(meta: &Meta<'_>, arch: &str, files: &[Entry]) -> String {
    let kib: u64 = files.iter().map(|f| f.size().div_ceil(1024).max(1)).sum();
    let mut out = format!(
        "Package: {}\nVersion: {}\nArchitecture: {arch}\nMaintainer: {}\nInstalled-Size: {kib}\nDepends: {}\nSection: misc\nPriority: optional\n",
        meta.name,
        meta.version,
        one_line(meta.maintainer),
        depends(meta)
            .into_iter()
            .map(|d| match d.since {
                Some(since) => format!("{} (>= {since})", d.deb),
                None => d.deb.to_owned(),
            })
            .collect::<Vec<_>>()
            .join(", "),
    );
    if let Some(homepage) = meta.homepage {
        out.push_str(&format!("Homepage: {}\n", one_line(homepage)));
    }
    out.push_str(&format!("Description: {}\n", one_line(meta.summary)));
    for line in meta.description.unwrap_or_default().trim().lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            out.push_str(" .\n");
        } else {
            out.push_str(&format!(" {line}\n"));
        }
    }
    out
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn deb_bytes(meta: &Meta<'_>, arch: &str, files: &[Entry]) -> anyhow::Result<Vec<u8>> {
    let md5sums: String = files
        .iter()
        .filter_map(|f| match &f.kind {
            Kind::File(data) => Some(format!("{}  {}\n", crate::hex(&Md5::digest(data)), f.path)),
            _ => None,
        })
        .collect();
    let control = tar_gz(
        meta.mtime,
        &[
            Entry {
                path: "control".into(),
                kind: Kind::File(deb_control(meta, arch, files).into_bytes()),
                mode: 0o644,
            },
            Entry {
                path: "md5sums".into(),
                kind: Kind::File(md5sums.into_bytes()),
                mode: 0o644,
            },
        ],
    )?;
    let data = tar_gz(meta.mtime, files)?;
    let mut out = b"!<arch>\n".to_vec();
    for (name, body) in [
        ("debian-binary", &b"2.0\n"[..]),
        ("control.tar.gz", &control),
        ("data.tar.gz", &data),
    ] {
        writeln!(
            out,
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`",
            name,
            meta.mtime,
            0,
            0,
            "100644",
            body.len()
        )?;
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    Ok(out)
}

/// A gzipped tar of `files`, owned by root.
fn tar_gz(mtime: u64, files: &[Entry]) -> anyhow::Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let mut tar = tar::Builder::new(gz);
    for f in files {
        let mut header = tar::Header::new_gnu();
        header.set_mode(f.mode);
        header.set_mtime(mtime);
        header.set_uid(0);
        header.set_gid(0);
        header.set_username("root")?;
        header.set_groupname("root")?;
        let path = &f.path;
        match &f.kind {
            Kind::Dir => {
                header.set_entry_type(tar::EntryType::Directory);
                header.set_size(0);
                tar.append_data(&mut header, format!("{path}/"), std::io::empty())?;
            }
            Kind::File(data) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(data.len() as u64);
                tar.append_data(&mut header, path, data.as_slice())?;
            }
            Kind::Link(to) => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                tar.append_link(&mut header, path, to)?;
            }
        }
    }
    Ok(tar.into_inner()?.finish()?)
}

// RPM

const RPM_INT16: u32 = 3;
const RPM_INT32: u32 = 4;
const RPM_STRING: u32 = 6;
const RPM_BIN: u32 = 7;
const RPM_STRING_ARRAY: u32 = 8;
const RPM_I18NSTRING: u32 = 9;

/// `rpmlib(...)` and versioned dependencies: `<=`, `=`.
const SENSE_LESS_EQUAL_RPMLIB: u32 = 0x02 | 0x08 | 0x0100_0000;
const SENSE_EQUAL: u32 = 0x08;
const SENSE_GREATER_EQUAL: u32 = 0x04 | 0x08;

enum Value {
    Int16(Vec<u16>),
    Int32(Vec<u32>),
    String(String),
    I18n(String),
    Bin(Vec<u8>),
    Strings(Vec<String>),
}

/// An RPM header: `(tag, value)` pairs, written sorted by tag inside an
/// immutable region (`region` is `HEADERIMMUTABLE`, or
/// `HEADERSIGNATURES` for the signature header).
fn rpm_header(region: u32, mut tags: Vec<(u32, Value)>) -> Vec<u8> {
    tags.sort_by_key(|(tag, _)| *tag);
    let mut index = Vec::new();
    let mut data = Vec::new();
    let entry = |index: &mut Vec<u8>, tag: u32, kind: u32, offset: usize, count: usize| {
        for n in [tag, kind, offset as u32, count as u32] {
            index.extend_from_slice(&n.to_be_bytes());
        }
    };
    for (tag, value) in &tags {
        let align = match value {
            Value::Int16(_) => 2,
            Value::Int32(_) => 4,
            _ => 1,
        };
        while !data.len().is_multiple_of(align) {
            data.push(0);
        }
        let offset = data.len();
        let (kind, count) = match value {
            Value::Int16(v) => {
                v.iter()
                    .for_each(|n| data.extend_from_slice(&n.to_be_bytes()));
                (RPM_INT16, v.len())
            }
            Value::Int32(v) => {
                v.iter()
                    .for_each(|n| data.extend_from_slice(&n.to_be_bytes()));
                (RPM_INT32, v.len())
            }
            Value::String(s) | Value::I18n(s) => {
                data.extend_from_slice(s.as_bytes());
                data.push(0);
                let kind = if matches!(value, Value::I18n(_)) {
                    RPM_I18NSTRING
                } else {
                    RPM_STRING
                };
                (kind, 1)
            }
            Value::Bin(b) => {
                data.extend_from_slice(b);
                (RPM_BIN, b.len())
            }
            Value::Strings(v) => {
                for s in v {
                    data.extend_from_slice(s.as_bytes());
                    data.push(0);
                }
                (RPM_STRING_ARRAY, v.len())
            }
        };
        entry(&mut index, *tag, kind, offset, count);
    }
    // The region: its entry first, its trailer (an entry whose offset is
    // minus the size of the region's index) last in the data.
    let entries = tags.len() + 1;
    let trailer = data.len();
    let mut region_entry = Vec::new();
    entry(&mut region_entry, region, RPM_BIN, trailer, 16);
    let mut trailer_entry = Vec::new();
    entry(
        &mut trailer_entry,
        region,
        RPM_BIN,
        (-(entries as i32 * 16)) as u32 as usize,
        16,
    );
    data.extend_from_slice(&trailer_entry);
    let mut out = vec![0x8e, 0xad, 0xe8, 0x01, 0, 0, 0, 0];
    out.extend_from_slice(&(entries as u32).to_be_bytes());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&region_entry);
    out.extend_from_slice(&index);
    out.extend_from_slice(&data);
    out
}

/// Write `./<path>` entries to the compressor in `newc` format. The RPM signature
/// needs its uncompressed size, including padding and the trailer.
fn write_cpio(mut out: impl Write, files: &[&Entry], mtime: u64) -> io::Result<usize> {
    let mut size = 0;
    let mut header = Vec::new();
    let mut put = |ino: usize, mode: u32, nlink: u32, name: &str, data: &[u8]| -> io::Result<()> {
        header.clear();
        header.extend_from_slice(b"070701");
        for n in [
            ino as u32,
            mode,
            0,
            0,
            nlink,
            mtime as u32,
            data.len() as u32,
            0,
            0,
            0,
            0,
            name.len() as u32 + 1,
            0,
        ] {
            write!(&mut header, "{n:08x}")?;
        }
        header.extend_from_slice(name.as_bytes());
        header.push(0);
        header.resize(header.len().next_multiple_of(4), 0);
        out.write_all(&header)?;
        out.write_all(data)?;
        let padded = data.len().next_multiple_of(4);
        out.write_all(&[0; 3][..padded - data.len()])?;
        size += header.len() + padded;
        Ok(())
    };
    for (i, f) in files.iter().enumerate() {
        let data: &[u8] = match &f.kind {
            Kind::Dir => &[],
            Kind::File(data) => data,
            Kind::Link(to) => to.as_bytes(),
        };
        let nlink = if f.kind == Kind::Dir { 2 } else { 1 };
        put(i + 1, f.full_mode(), nlink, &format!("./{}", f.path), data)?;
    }
    put(0, 0, 1, "TRAILER!!!", &[])?;
    Ok(size)
}

fn rpm_bytes(meta: &Meta<'_>, arch: &str, id: &str, all: &[Entry]) -> anyhow::Result<Vec<u8>> {
    // The package owns its own directory and what is in it, and only the
    // files elsewhere: `/usr/bin` and `/usr/share/...` belong to the
    // system.
    let own = format!("usr/lib/{id}");
    let prefix = format!("{own}/");
    let owned: Vec<&Entry> = all
        .iter()
        .filter(|f| f.kind != Kind::Dir || f.path == own || f.path.starts_with(&prefix))
        .collect();
    let release = "1";
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let raw_size = write_cpio(&mut gz, &owned, meta.mtime)?;
    let payload = gz.finish()?;

    let mut dirnames: Vec<String> = Vec::new();
    let mut dirindexes = Vec::new();
    let mut basenames = Vec::new();
    for f in &owned {
        let (dir, base) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
        let dir = if dir.is_empty() {
            "/".to_owned()
        } else {
            format!("/{dir}/")
        };
        let i = dirnames.iter().position(|d| *d == dir).unwrap_or_else(|| {
            dirnames.push(dir);
            dirnames.len() - 1
        });
        dirindexes.push(i as u32);
        basenames.push(base.to_owned());
    }
    let n = owned.len();
    let strings = |s: &str| Value::Strings(vec![s.to_owned(); n]);
    let full_version = format!("{}-{release}", meta.version);
    // Name, version, and how the version compares.
    let mut requires: Vec<(&str, String, u32)> = [
        ("rpmlib(CompressedFileNames)", "3.0.4-1"),
        ("rpmlib(FileDigests)", "4.6.0-1"),
        ("rpmlib(PayloadFilesHavePrefix)", "4.0-1"),
    ]
    .map(|(name, version)| (name, version.to_owned(), SENSE_LESS_EQUAL_RPMLIB))
    .into();
    requires.extend(depends(meta).into_iter().map(|d| match d.since {
        Some(since) => (d.rpm, since, SENSE_GREATER_EQUAL),
        None => (d.rpm, String::new(), 0),
    }));
    let size: u64 = owned.iter().map(|f| f.size()).sum();
    let mut tags = vec![
        (100, Value::Strings(vec!["C".into()])),
        (1000, Value::String(meta.name.clone())),
        (1001, Value::String(meta.version.clone())),
        (1002, Value::String(release.into())),
        (1004, Value::I18n(one_line(meta.summary))),
        (
            1005,
            Value::I18n(
                meta.description
                    .map_or_else(|| one_line(meta.summary), |d| d.trim().to_owned()),
            ),
        ),
        (1006, Value::Int32(vec![meta.mtime as u32])),
        (1007, Value::String("localhost".into())),
        (1009, Value::Int32(vec![size as u32])),
        (
            1014,
            Value::String(meta.license.unwrap_or("Unspecified").into()),
        ),
        (1016, Value::I18n("Unspecified".into())),
        (1021, Value::String("linux".into())),
        (1022, Value::String(arch.into())),
        (
            1028,
            Value::Int32(owned.iter().map(|f| f.size() as u32).collect()),
        ),
        (
            1030,
            Value::Int16(owned.iter().map(|f| f.full_mode() as u16).collect()),
        ),
        (1033, Value::Int16(vec![0; n])),
        (1034, Value::Int32(vec![meta.mtime as u32; n])),
        (
            1035,
            Value::Strings(
                owned
                    .iter()
                    .map(|f| match &f.kind {
                        Kind::File(data) => crate::hex(&Sha256::digest(data)),
                        _ => String::new(),
                    })
                    .collect(),
            ),
        ),
        (
            1036,
            Value::Strings(
                owned
                    .iter()
                    .map(|f| match &f.kind {
                        Kind::Link(to) => to.clone(),
                        _ => String::new(),
                    })
                    .collect(),
            ),
        ),
        (1037, Value::Int32(vec![0; n])),
        (1039, strings("root")),
        (1040, strings("root")),
        (
            1044,
            Value::String(format!("{}-{full_version}.src.rpm", meta.name)),
        ),
        (1047, Value::Strings(vec![meta.name.clone()])),
        (1048, Value::Int32(requires.iter().map(|r| r.2).collect())),
        (
            1049,
            Value::Strings(requires.iter().map(|r| r.0.to_owned()).collect()),
        ),
        (
            1050,
            Value::Strings(requires.iter().map(|r| r.1.clone()).collect()),
        ),
        (1064, Value::String("4.16.0".into())),
        (1095, Value::Int32(vec![1; n])),
        (1096, Value::Int32((1..=n as u32).collect())),
        (1097, strings("")),
        (1112, Value::Int32(vec![SENSE_EQUAL])),
        (1113, Value::Strings(vec![full_version.clone()])),
        (1116, Value::Int32(dirindexes)),
        (1117, Value::Strings(basenames)),
        (1118, Value::Strings(dirnames)),
        (1124, Value::String("cpio".into())),
        (1125, Value::String("gzip".into())),
        (1126, Value::String("9".into())),
        // SHA-256 file digests.
        (5011, Value::Int32(vec![8])),
        (
            5092,
            Value::Strings(vec![crate::hex(&Sha256::digest(&payload))]),
        ),
        (5093, Value::Int32(vec![8])),
    ];
    if let Some(homepage) = meta.homepage {
        tags.push((1020, Value::String(homepage.into())));
    }
    let header = rpm_header(63, tags);

    let signed_len = header.len() + payload.len();
    let mut digest = Md5::new();
    digest.update(&header);
    digest.update(&payload);
    let signature = rpm_header(
        62,
        vec![
            (273, Value::String(crate::hex(&Sha256::digest(&header)))),
            (1000, Value::Int32(vec![signed_len as u32])),
            (1004, Value::Bin(digest.finalize().to_vec())),
            (1007, Value::Int32(vec![raw_size as u32])),
        ],
    );

    let mut out = Vec::with_capacity(96 + signature.len() + 8 + signed_len);
    out.extend_from_slice(&[0xed, 0xab, 0xee, 0xdb, 3, 0]);
    out.extend_from_slice(&0u16.to_be_bytes()); // binary
    out.extend_from_slice(&(if arch == "x86_64" { 1u16 } else { 19 }).to_be_bytes());
    let mut lead_name = [0u8; 66];
    let full_name = format!("{}-{full_version}", meta.name);
    let len = full_name.len().min(65);
    lead_name[..len].copy_from_slice(&full_name.as_bytes()[..len]);
    out.extend_from_slice(&lead_name);
    out.extend_from_slice(&1u16.to_be_bytes()); // Linux
    out.extend_from_slice(&5u16.to_be_bytes()); // a header signature
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(&signature);
    while !out.len().is_multiple_of(8) {
        out.push(0);
    }
    out.extend_from_slice(&header);
    out.extend_from_slice(&payload);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> Meta<'static> {
        Meta {
            name: package_name("My Notes"),
            version: package_version("1.2.0-beta.1"),
            summary: "Notes, quickly",
            description: Some("Write notes.\n\nFind them again."),
            homepage: Some("https://example.com"),
            license: Some("MIT"),
            maintainer: "Example",
            mtime: 1_700_000_000,
            web_view: true,
            glibc: Some((2, 35)),
        }
    }

    /// An app that makes no web view asks for no WebKitGTK, which its
    /// runner never opens (#7525).
    #[test]
    fn only_an_app_with_web_views_depends_on_webkit() {
        for web_view in [true, false] {
            let meta = Meta { web_view, ..meta() };
            let control = deb_control(&meta, "amd64", &files());
            let depends = control
                .lines()
                .find_map(|l| l.strip_prefix("Depends: "))
                .unwrap();
            let rpm = rpm_bytes(&meta, "x86_64", "com.example.notes", &files()).unwrap();
            let requires = |name: &[u8]| rpm.windows(name.len()).any(|w| w == name);
            assert!(requires(b"\0gtk4\0"));
            assert_eq!(requires(b"\0libwebkitgtk-6.0.so.4()(64bit)\0"), web_view);
            assert_eq!(
                depends,
                if web_view {
                    "libgtk-4-1 (>= 4.14), libc6 (>= 2.35), libwebkitgtk-6.0-4"
                } else {
                    "libgtk-4-1 (>= 4.14), libc6 (>= 2.35)"
                }
            );
        }
    }

    fn files() -> Vec<Entry> {
        let file = |path: &str, data: &str, mode| Entry {
            path: path.into(),
            kind: Kind::File(data.as_bytes().to_vec()),
            mode,
        };
        let dir = |path: &str| Entry {
            path: path.into(),
            kind: Kind::Dir,
            mode: 0o755,
        };
        vec![
            dir("usr"),
            dir("usr/bin"),
            Entry {
                path: "usr/bin/Notes".into(),
                kind: Kind::Link("../lib/com.example.notes/Notes".into()),
                mode: 0o755,
            },
            dir("usr/lib"),
            dir("usr/lib/com.example.notes"),
            file("usr/lib/com.example.notes/Notes", "\x7fELF", 0o755),
            dir("usr/lib/com.example.notes/nsh"),
            file("usr/lib/com.example.notes/nsh/app.json", "{}", 0o644),
            dir("usr/share"),
            dir("usr/share/applications"),
            file(
                "usr/share/applications/com.example.notes.desktop",
                "[Desktop Entry]\n",
                0o644,
            ),
        ]
    }

    #[test]
    fn names_and_versions_are_what_dpkg_and_rpm_take() {
        assert_eq!(package_name("My Notes"), "my-notes");
        assert_eq!(package_name("Counter"), "counter");
        assert_eq!(package_name("_X"), "appx");
        assert_eq!(package_version("1.2.0"), "1.2.0");
        assert_eq!(package_version("1.2.0-beta.1"), "1.2.0~beta.1");
        assert_eq!(package_version("1.2.0-rc-2+b3"), "1.2.0~rc.2+b3");
    }

    #[test]
    fn the_deb_is_an_ar_archive_of_control_and_data() {
        let bytes = deb_bytes(&meta(), "amd64", &files()).unwrap();
        assert!(bytes.starts_with(b"!<arch>\n"));
        let mut members = Vec::new();
        let mut at = 8;
        while at < bytes.len() {
            let header = std::str::from_utf8(&bytes[at..at + 60]).unwrap();
            assert!(header.ends_with("`\n"));
            let name = header[..16].trim_end().to_owned();
            let size: usize = header[48..58].trim().parse().unwrap();
            members.push((name, bytes[at + 60..at + 60 + size].to_vec()));
            at += 60 + size + size % 2;
        }
        assert_eq!(at, bytes.len());
        let names: Vec<_> = members.iter().map(|m| m.0.as_str()).collect();
        assert_eq!(names, ["debian-binary", "control.tar.gz", "data.tar.gz"]);
        assert_eq!(members[0].1, b"2.0\n");

        let read = |gz: &[u8]| {
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(gz));
            tar.entries()
                .unwrap()
                .map(|e| {
                    let mut e = e.unwrap();
                    let path = e.path().unwrap().to_string_lossy().into_owned();
                    let mut text = String::new();
                    std::io::Read::read_to_string(&mut e, &mut text).unwrap();
                    let link = e
                        .link_name()
                        .unwrap()
                        .map(|l| l.to_string_lossy().into_owned());
                    (path, e.header().mode().unwrap(), text, link)
                })
                .collect::<Vec<_>>()
        };
        let control = read(&members[1].1);
        assert_eq!(control[0].0, "control");
        let text = &control[0].2;
        assert!(
            text.starts_with("Package: my-notes\nVersion: 1.2.0~beta.1\nArchitecture: amd64\n")
        );
        assert!(
            text.contains("Depends: libgtk-4-1 (>= 4.14), libc6 (>= 2.35), libwebkitgtk-6.0-4\n")
        );
        assert!(
            text.ends_with("Description: Notes, quickly\n Write notes.\n .\n Find them again.\n")
        );
        assert_eq!(control[1].0, "md5sums");
        assert!(
            control[1]
                .2
                .contains("  usr/lib/com.example.notes/nsh/app.json\n")
        );

        let data = read(&members[2].1);
        let exe = data
            .iter()
            .find(|e| e.0 == "usr/lib/com.example.notes/Notes")
            .unwrap();
        assert_eq!(exe.1, 0o755);
        let link = data.iter().find(|e| e.0 == "usr/bin/Notes").unwrap();
        assert_eq!(link.3.as_deref(), Some("../lib/com.example.notes/Notes"));
        assert!(
            data.iter()
                .any(|e| e.0.trim_end_matches('/') == "usr/share/applications")
        );
    }

    /// Reads an RPM header at `at`: its `(tag, type, offset, count)`
    /// entries, its data, and where it ends.
    fn read_header(bytes: &[u8], at: usize) -> (Vec<[u32; 4]>, &[u8], usize) {
        assert_eq!(&bytes[at..at + 4], [0x8e, 0xad, 0xe8, 0x01]);
        let be = |i: usize| u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap());
        let (count, size) = (be(at + 8) as usize, be(at + 12) as usize);
        let index = (0..count)
            .map(|i| {
                let e = at + 16 + i * 16;
                [be(e), be(e + 4), be(e + 8), be(e + 12)]
            })
            .collect();
        let data = at + 16 + count * 16;
        (index, &bytes[data..data + size], data + size)
    }

    fn string_at(data: &[u8], offset: u32) -> String {
        let rest = &data[offset as usize..];
        String::from_utf8(rest[..rest.iter().position(|b| *b == 0).unwrap()].to_vec()).unwrap()
    }

    #[test]
    fn cpio_aligns_names_and_data_and_reports_write_errors() {
        let files: Vec<_> = (0..4)
            .map(|n| Entry {
                path: format!("界{}", "x".repeat(n)),
                kind: Kind::File(vec![0xff; n]),
                mode: 0o644,
            })
            .collect();
        let refs: Vec<_> = files.iter().collect();
        let mut bytes = Vec::new();
        assert_eq!(write_cpio(&mut bytes, &refs, 0).unwrap(), bytes.len());
        let mut at = 0;
        for (n, f) in files.iter().enumerate() {
            assert_eq!(&bytes[at..at + 6], b"070701");
            let name = format!("./{}\0", f.path);
            at += 110;
            assert!(bytes[at..].starts_with(name.as_bytes()));
            at = (at + name.len()).next_multiple_of(4);
            assert_eq!(bytes[at..at + n], vec![0xff; n]);
            at = (at + n).next_multiple_of(4);
        }
        assert_eq!(&bytes[at + 110..], b"TRAILER!!!\0\0\0\0");
        let mut short = [0; 111];
        assert!(write_cpio(&mut short[..], &refs, 0).is_err());
    }

    #[test]
    #[ignore]
    fn bench_rpm_large_file() {
        let files = [Entry {
            path: "usr/lib/com.example.notes/Notes".into(),
            kind: Kind::File(vec![0x41; 64 * 1024 * 1024]),
            mode: 0o755,
        }];
        let bytes = rpm_bytes(&meta(), "x86_64", "com.example.notes", &files).unwrap();
        eprintln!("64 MiB RPM: {} bytes", bytes.len());
        assert!(bytes.starts_with(&[0xed, 0xab, 0xee, 0xdb]));
    }

    #[test]
    fn the_rpm_has_a_lead_signed_headers_and_a_cpio_payload() {
        let bytes = rpm_bytes(&meta(), "x86_64", "com.example.notes", &files()).unwrap();
        assert_eq!(&bytes[..4], [0xed, 0xab, 0xee, 0xdb]);
        assert!(bytes[10..].starts_with(b"my-notes-1.2.0~beta.1-1\0"));

        let (sig, sig_data, end) = read_header(&bytes, 96);
        // The region comes first, and its trailer points back at the index.
        assert_eq!(sig[0][0], 62);
        let trailer = &sig_data[sig[0][2] as usize..];
        assert_eq!(
            i32::from_be_bytes(trailer[8..12].try_into().unwrap()),
            -(sig.len() as i32 * 16)
        );
        let header_at = end.div_ceil(8) * 8;
        let (index, data, header_end) = read_header(&bytes, header_at);
        assert_eq!(index[0][0], 63);
        let tags: Vec<u32> = index.iter().map(|e| e[0]).collect();
        let mut sorted = tags[1..].to_vec();
        sorted.sort();
        assert_eq!(tags[1..], sorted);
        let get = |tag| *index.iter().find(|e| e[0] == tag).unwrap();
        assert_eq!(string_at(data, get(1000)[2]), "my-notes");
        assert_eq!(string_at(data, get(1022)[2]), "x86_64");
        assert_eq!(
            string_at(data, get(1044)[2]),
            "my-notes-1.2.0~beta.1-1.src.rpm"
        );

        // The header's digest is in the signature, the payload's in the
        // header.
        let sha = get_sig_string(&sig, sig_data, 273);
        assert_eq!(
            sha,
            crate::hex(&Sha256::digest(&bytes[header_at..header_end]))
        );
        let payload = &bytes[header_end..];
        assert_eq!(
            string_at(data, get(5092)[2]),
            crate::hex(&Sha256::digest(payload))
        );

        // Only the app's own directories are listed: not /usr or /usr/bin.
        assert_eq!(get(1117)[3], 6);
        let mut cpio = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(payload), &mut cpio).unwrap();
        let signature = |tag| sig.iter().find(|e| e[0] == tag).unwrap()[2] as usize;
        let size = signature(1007);
        assert_eq!(
            &sig_data[size..size + 4],
            &(cpio.len() as u32).to_be_bytes()
        );
        let signed = &bytes[header_at..];
        let len = signature(1000);
        assert_eq!(
            &sig_data[len..len + 4],
            &(signed.len() as u32).to_be_bytes()
        );
        let md5 = signature(1004);
        assert_eq!(&sig_data[md5..md5 + 16], &Md5::digest(signed)[..]);
        let text = String::from_utf8_lossy(&cpio);
        assert!(text.contains("./usr/bin/Notes\0"));
        assert!(text.contains("./usr/lib/com.example.notes/nsh/app.json\0"));
        assert!(!text.contains("./usr/share\0"));
        assert!(text.contains("TRAILER!!!\0"));
    }

    fn get_sig_string(index: &[[u32; 4]], data: &[u8], tag: u32) -> String {
        string_at(data, index.iter().find(|e| e[0] == tag).unwrap()[2])
    }

    #[test]
    fn staged_files_keep_their_modes_and_links() {
        let root = std::env::temp_dir().join(format!("nsh-linux-pkg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("usr/lib/x")).unwrap();
        fs::write(root.join("usr/lib/x/run"), "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(
                root.join("usr/lib/x/run"),
                fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            fs::create_dir_all(root.join("usr/bin")).unwrap();
            std::os::unix::fs::symlink("../lib/x/run", root.join("usr/bin/run")).unwrap();
        }
        let found = entries(&root).unwrap();
        let _ = fs::remove_dir_all(&root);
        let run = found.iter().find(|e| e.path == "usr/lib/x/run").unwrap();
        assert_eq!(run.kind, Kind::File(b"x".to_vec()));
        #[cfg(unix)]
        {
            assert_eq!(run.mode, 0o755);
            let link = found.iter().find(|e| e.path == "usr/bin/run").unwrap();
            assert_eq!(link.kind, Kind::Link("../lib/x/run".into()));
        }
        let paths: Vec<_> = found.iter().map(|e| e.path.as_str()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
    }
}
