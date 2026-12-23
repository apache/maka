//! `.nshpkg`: building and verifying packages.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read as _,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{
    Error,
    host::{NshmRequirement, Requirements},
    keys::{PublicKey, SecretKey, hex},
    trust::Certificate,
};

const MAGIC: &[u8; 4] = b"NSHP";
const FORMAT: u16 = 1;
const PREFIX: usize = 12;
const SIGNATURE: usize = 64;
const MAX_HEADER: usize = 16 << 20;
const PACKAGE: &str = "nsh-package-v1";

/// The app a package holds (from its `nsh.json`). Fields a newer signer
/// added are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    /// Reverse-DNS id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Version string (`1.2.0`).
    pub version: String,
    /// Build number: increases with every release; older builds are refused
    /// once a newer one was accepted.
    pub build: u64,
}

/// The version of the extension API a host app offers, or an extension was
/// built for: `MAJOR.MINOR` (`"1.4"` in JSON). A minor adds to the API, a
/// major changes or removes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct ApiVersion {
    /// Changes or removals.
    pub major: u32,
    /// Additions.
    pub minor: u32,
}

impl ApiVersion {
    /// `major.minor`.
    pub fn new(major: u32, minor: u32) -> ApiVersion {
        ApiVersion { major, minor }
    }

    /// Whether a host offering this API runs an extension built for
    /// `built_for`: the same major, and at least its minor.
    pub fn accepts(&self, built_for: ApiVersion) -> bool {
        self.major == built_for.major && self.minor >= built_for.minor
    }
}

impl std::fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl std::str::FromStr for ApiVersion {
    type Err = String;

    fn from_str(s: &str) -> Result<ApiVersion, String> {
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u32>().ok())
                .flatten()
        };
        match s.split_once('.') {
            Some((major, minor)) => match (number(major), number(minor)) {
                (Some(major), Some(minor)) => Ok(ApiVersion { major, minor }),
                _ => Err(format!("API version `{s}` is not MAJOR.MINOR (e.g. 1.4)")),
            },
            None => Err(format!("API version `{s}` is not MAJOR.MINOR (e.g. 1.4)")),
        }
    }
}

impl Serialize for ApiVersion {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ApiVersion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<ApiVersion, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// What makes a package an extension: an add-on that runs in its host
/// app's engine, beside the app's own code, rather than the app itself.
/// The package's `app` is then the extension (its id, version, build). A
/// header with it names `extension` in `critical`, so runtimes that do not
/// know extensions refuse the package instead of running it as an app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Extension {
    /// The id of the app it runs in.
    pub host: String,
    /// The host API it was built for.
    pub api: ApiVersion,
}

impl Extension {
    /// An extension of app `host`, built for its API `api`.
    pub fn new(host: impl Into<String>, api: ApiVersion) -> Extension {
        Extension {
            host: host.into(),
            api,
        }
    }
}

/// The header field an extension is in (and its name in `critical`).
const EXTENSION: &str = "extension";
/// The header field that declares payload compression (and its name in `critical`).
const COMPRESSION: &str = "compression";
/// The zstd codec name written to `Header::compression` and `FileEntry::compression`.
const COMPRESSION_ZSTD: &str = "zstd";
/// First runtime version whose `nsh-package` reads zstd-compressed payloads.
/// Packages explicitly targeting an older `minRuntime` stay uncompressed so
/// those runtimes can still load them.
///
/// Matches `Cargo.toml`'s current `0.10.0` on `main` (so `open()` and
/// `check_min_runtime()` accept it before a release bump); pre-PR `0.10.0` /
/// `0.10.1` runtimes still refuse compressed packages via `header.critical`.
/// Bump this to the first release version that ships zstd support (e.g.
/// `0.10.2` or `0.11.0`) when cutting that release so `HostProfile::check`
/// filters out older `0.10.x` hosts before download.
const COMPRESSION_MIN_RUNTIME: &str = "0.10.0";
/// Zstd compression level used when assembling packages. Packages are built
/// once and downloaded many times, and zstd decompression speed is independent
/// of compression level.
const ZSTD_LEVEL: i32 = 19;
/// Cap on any single decompressed file (256 MiB) to guard against compression bombs.
const MAX_DECOMPRESSED_FILE: usize = 256 << 20;
/// Cap on the initial pre-allocated decode buffer (16 MiB) so a forged zstd
/// frame header cannot trigger a 256 MiB allocation before decoding fails.
const MAX_INITIAL_DECOMPRESS_CAP: usize = 16 << 20;

/// What a file in a package is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileKind {
    /// The bundle's JS source.
    Source,
    /// The bundle as QuickJS bytecode.
    Bytecode,
    /// The source map.
    SourceMap,
    /// An asset (`asset:/<path>`).
    Asset,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileEntry {
    path: String,
    /// `None`: a kind of a newer runtime.
    #[serde(with = "file_kind")]
    kind: Option<FileKind>,
    offset: u64,
    size: u64,
    sha256: String,
    /// Codec applied to this file's stored bytes (`"zstd"`), omitted when raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compression: Option<String>,
    /// Fields of a newer runtime, which may change what the bytes are.
    #[serde(flatten, skip_serializing)]
    unknown: BTreeMap<String, serde_json::Value>,
}

impl FileEntry {
    /// What the file is, if this runtime knows how to read it: a newer
    /// kind, an unknown compression codec, or a field that may change what
    /// its bytes are leaves it unused (it is still hashed).
    fn known_kind(&self) -> Option<FileKind> {
        let codec_ok = self
            .compression
            .as_deref()
            .is_none_or(|c| c == COMPRESSION_ZSTD);
        self.kind.filter(|_| self.unknown.is_empty() && codec_ok)
    }
}

/// [`FileKind`] or, for a kind this runtime does not know, `None`.
mod file_kind {
    use serde::{Deserialize as _, Deserializer, Serialize as _, Serializer};

    use super::FileKind;

    pub(super) fn serialize<S: Serializer>(
        kind: &Option<FileKind>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        kind.expect("packages are written with known kinds")
            .serialize(s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<FileKind>, D::Error> {
        let kind = String::deserialize(d)?;
        Ok(serde_json::from_value(serde_json::Value::String(kind)).ok())
    }
}

/// A package's header (JSON). Nothing in it is believed before the
/// signature checks out. Fields a newer signer added are ignored, unless
/// `critical` names them (see the crate's "Format evolution").
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
    app: App,
    /// What the app declares it may reach (`nsh.json` `capabilities`).
    capabilities: Option<serde_json::Value>,
    /// The `BYTECODE_VERSION` its bytecode was compiled for.
    bytecode_version: String,
    /// The lowest runtime that runs it.
    min_runtime: String,
    /// Unix seconds when it was signed.
    created_at: u64,
    /// The release key's certificate.
    certificate: Certificate,
    files: Vec<FileEntry>,
    /// Set for an extension package (see [`Extension`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extension: Option<Extension>,
    /// Payload compression used by one or more entries in `files` (`"zstd"`).
    /// Always named in `critical` when set, so older runtimes that do not know
    /// `compression` refuse the package cleanly instead of ignoring compressed
    /// files and failing mid-load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compression: Option<String>,
    /// The Rust nshm it calls into, by crate name. Not critical: a runtime
    /// that does not know it runs the package as before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    requires: BTreeMap<String, NshmRequirement>,
    /// The optional runtime parts it does not load without. Not critical.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    parts: BTreeSet<String>,
    /// Fields a runtime must understand to run the package: a runtime that
    /// does not know one of them refuses it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    critical: Vec<String>,
    /// Fields of a newer runtime.
    #[serde(flatten, skip_serializing)]
    unknown: BTreeMap<String, serde_json::Value>,
}

/// What goes into a package: [`Contents::new`], then the builder methods
/// for what it has besides the app and its source.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Contents {
    /// The app.
    pub app: App,
    /// Its declared capabilities (JSON form), if any.
    pub capabilities: Option<serde_json::Value>,
    /// The bundle's JS source.
    pub source: String,
    /// The bundle as bytecode, and the `BYTECODE_VERSION` it was compiled for.
    pub bytecode: Option<(Vec<u8>, String)>,
    /// The source map.
    pub source_map: Option<String>,
    /// Assets: path (as in `asset:/<path>`) and bytes.
    pub assets: Vec<(String, Vec<u8>)>,
    /// The lowest runtime that runs it, `MAJOR.MINOR.PATCH` (default: this
    /// one, [`crate::RUNTIME_VERSION`]). Older runtimes refuse the package;
    /// it must not be newer than this runtime.
    pub min_runtime: Option<String>,
    /// Set to build an extension package rather than an app's: `app` is
    /// then the extension.
    pub extension: Option<Extension>,
    /// The Rust nshm it calls into, by crate name (see [`NshmRequirement`]);
    /// versions are `MAJOR.MINOR.PATCH`. Hosts that link none of a required
    /// one, or an incompatible version, do not run the package.
    pub requires: BTreeMap<String, NshmRequirement>,
    /// The optional runtime parts it does not load without (`plot`).
    pub parts: BTreeSet<String>,
}

impl Contents {
    /// A package of `app` whose bundle is `source`, with nothing else.
    pub fn new(app: App, source: impl Into<String>) -> Contents {
        Contents {
            app,
            capabilities: None,
            source: source.into(),
            bytecode: None,
            source_map: None,
            assets: Vec::new(),
            min_runtime: None,
            extension: None,
            requires: BTreeMap::new(),
            parts: BTreeSet::new(),
        }
    }

    /// Declares `capabilities` (JSON form).
    pub fn capabilities(mut self, capabilities: serde_json::Value) -> Contents {
        self.capabilities = Some(capabilities);
        self
    }

    /// Adds the bundle as bytecode compiled for `version`.
    pub fn bytecode(mut self, bytecode: Vec<u8>, version: impl Into<String>) -> Contents {
        self.bytecode = Some((bytecode, version.into()));
        self
    }

    /// Adds the source map.
    pub fn source_map(mut self, source_map: impl Into<String>) -> Contents {
        self.source_map = Some(source_map.into());
        self
    }

    /// Adds an asset at `path` (as in `asset:/<path>`).
    pub fn asset(mut self, path: impl Into<String>, bytes: Vec<u8>) -> Contents {
        self.assets.push((path.into(), bytes));
        self
    }

    /// Lowers the minimum runtime to `min_runtime` (`MAJOR.MINOR.PATCH`).
    pub fn min_runtime(mut self, min_runtime: impl Into<String>) -> Contents {
        self.min_runtime = Some(min_runtime.into());
        self
    }

    /// Builds an extension package: `app` is then the extension.
    pub fn extension(mut self, extension: Extension) -> Contents {
        self.extension = Some(extension);
        self
    }

    /// Also requires nshm crate `name` as `requirement` says.
    pub fn require(mut self, name: impl Into<String>, requirement: NshmRequirement) -> Contents {
        self.requires.insert(name.into(), requirement);
        self
    }

    /// Also requires runtime part `part`.
    pub fn part(mut self, part: impl Into<String>) -> Contents {
        self.parts.insert(part.into());
        self
    }
}

fn check_path(path: &str) -> Result<(), Error> {
    // Assets are written under a directory with `Path::join`: on Windows a
    // `C:` segment would replace that directory and `name:stream` would
    // write an NTFS alternate data stream, so `:` is refused with `\`.
    let ok = !path.is_empty()
        && !path.starts_with('/')
        && !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..");
    if ok {
        Ok(())
    } else {
        Err(Error::Format(format!("invalid file path `{path}`")))
    }
}

/// Checks the names of the assets in `files`: each a valid path, and no two
/// that land on the same place when written under one directory (the same
/// path twice, or a path that is a directory of another: the later write
/// would replace the earlier file, or fail).
fn check_assets(files: &[FileEntry]) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for file in files {
        if file.known_kind() != Some(FileKind::Asset) {
            continue;
        }
        check_path(&file.path)?;
        if !seen.insert(file.path.as_str()) {
            return Err(Error::Format(format!(
                "duplicate file path `{}`",
                file.path
            )));
        }
    }
    for path in &seen {
        for (at, _) in path.match_indices('/') {
            if seen.contains(&path[..at]) {
                return Err(Error::Format(format!(
                    "file path `{}` is a directory of `{path}`",
                    &path[..at]
                )));
            }
        }
    }
    Ok(())
}

/// Checks that app id `id` is one path segment: devices name directories
/// with it (`<assets>/<id>/`, the app's data), so a separator, a `:` (a
/// drive or an NTFS stream on Windows), `.` or `..` would reach outside
/// them, and a certificate's `prefix.*` matches such ids too.
fn check_app_id(id: &str) -> Result<(), Error> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\', ':', '\0']) {
        return Err(Error::Format(format!(
            "invalid app id `{}`",
            id.escape_debug()
        )));
    }
    Ok(())
}

/// Builds a package signed by `key`, which `certificate` certifies (it must
/// cover the app now). A minimum runtime must pass
/// [`crate::check_min_runtime`].
pub fn build(
    contents: &Contents,
    key: &SecretKey,
    certificate: &Certificate,
) -> Result<Vec<u8>, Error> {
    let claimed = certificate.claimed()?;
    if claimed.key != key.public() {
        return Err(Error::Certificate("it certifies another key".into()));
    }
    let created_at = crate::now();
    // Devices would refuse it: fail here instead.
    check_app_id(&contents.app.id)?;
    claimed.covers(&contents.app.id, created_at)?;
    if let Some(min) = &contents.min_runtime {
        crate::check_min_runtime(min).map_err(Error::Format)?;
    }
    check_requirements(contents)?;
    assemble(contents, key, certificate, created_at)
}

/// Checks a package's requirements before signing: crate and part
/// names as Cargo writes them, and versions as signers write them (a host
/// would read anything else as unmet).
fn check_requirements(contents: &Contents) -> Result<(), Error> {
    let is_name = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    for (name, requirement) in &contents.requires {
        if !is_name(name) {
            return Err(Error::Format(format!(
                "required nshm `{}` is not a crate name",
                name.escape_debug()
            )));
        }
        if !crate::is_full_version(&requirement.version) {
            return Err(Error::Format(format!(
                "required nshm `{name}` version `{}` is not a version (MAJOR.MINOR.PATCH, e.g. 0.3.0)",
                requirement.version
            )));
        }
    }
    if let Some(part) = contents.parts.iter().find(|p| !is_name(p)) {
        return Err(Error::Format(format!(
            "required runtime part `{}` is not a part name",
            part.escape_debug()
        )));
    }
    Ok(())
}

/// Signs a package again with `key`, which `certificate` certifies (it must
/// cover the package's app now): for a platform that signs, with the key
/// its apps trust, what builds signed with keys of their own.
///
/// Only the certificate, the signing time and the signature change. The
/// files and every other header field stay as the first signer wrote them,
/// those a newer signer added included, and so does the minimum runtime,
/// which the tool that built the package knew. The package must be intact:
/// signed by its own certificate's key, its file table covering the data
/// and each file matching its hash. Whether a root trusts that certificate
/// is not checked: the new signer vouches for the package from now on, its
/// bytecode included.
pub fn resign(bytes: &[u8], key: &SecretKey, certificate: &Certificate) -> Result<Vec<u8>, Error> {
    let (header, data_start, signed) = self_signed(bytes)?;
    check_tiling(&header, data_start, signed)?;
    check_assets(&header.files)?;
    for file in &header.files {
        file_data(bytes, data_start, signed, file)?;
    }
    let claimed = certificate.claimed()?;
    if claimed.key != key.public() {
        return Err(Error::Certificate("it certifies another key".into()));
    }
    let created_at = crate::now();
    // Devices would refuse it: fail here instead.
    check_app_id(&header.app.id)?;
    claimed.covers(&header.app.id, created_at)?;
    // The header as JSON: `Header` drops the fields this runtime does not
    // know, and dropping one `critical` names would lift its restriction.
    let mut json: serde_json::Value = serde_json::from_slice(&bytes[PREFIX..data_start])
        .map_err(|e| Error::Format(format!("header: {e}")))?;
    let fields = json
        .as_object_mut()
        .ok_or_else(|| Error::Format("the header is not an object".into()))?;
    fields.insert(
        "certificate".into(),
        serde_json::to_value(certificate).expect("serializable"),
    );
    fields.insert("createdAt".into(), created_at.into());
    let json = serde_json::to_vec(&json).expect("serializable");
    let mut out = Vec::with_capacity(PREFIX + json.len() + (signed - data_start) + SIGNATURE);
    // The magic, format and flags as they were.
    out.extend_from_slice(&bytes[..8]);
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&bytes[data_start..signed]);
    let signature = key.sign(PACKAGE, &out);
    out.extend_from_slice(&signature);
    Ok(out)
}

/// Compresses `data` with zstd when doing so shrinks it; otherwise returns the
/// original bytes uncompressed. Uses `zstd::bulk::compress` so the exact
/// uncompressed length is recorded in the zstd frame header for single-pass
/// pre-allocated decoding.
fn maybe_compress(data: &[u8]) -> Result<(Vec<u8>, Option<String>), Error> {
    if data.is_empty() {
        return Ok((Vec::new(), None));
    }
    let compressed = zstd::bulk::compress(data, ZSTD_LEVEL)
        .map_err(|e| Error::Format(format!("zstd compress: {e}")))?;
    if compressed.len() < data.len() {
        Ok((compressed, Some(COMPRESSION_ZSTD.to_owned())))
    } else {
        Ok((data.to_vec(), None))
    }
}

/// Decompresses `data` according to `file.compression`, enforcing
/// [`MAX_DECOMPRESSED_FILE`].
fn decode_file_data(data: &[u8], file: &FileEntry) -> Result<Vec<u8>, Error> {
    match file.compression.as_deref() {
        None => Ok(data.to_vec()),
        Some(COMPRESSION_ZSTD) => {
            let initial_cap = match zstd::zstd_safe::get_frame_content_size(data) {
                Ok(Some(size)) if size > MAX_DECOMPRESSED_FILE as u64 => {
                    return Err(Error::Format(format!(
                        "file `{}` exceeds maximum decompressed size",
                        file.path
                    )));
                }
                Ok(Some(size)) => (size as usize).min(MAX_INITIAL_DECOMPRESS_CAP),
                _ => 0,
            };
            let decoder = zstd::stream::read::Decoder::new(data).map_err(|e| {
                Error::Format(format!("file `{}`: invalid zstd stream: {e}", file.path))
            })?;
            let mut out = Vec::with_capacity(initial_cap);
            decoder
                .take((MAX_DECOMPRESSED_FILE + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| {
                    Error::Format(format!("file `{}`: zstd decompress: {e}", file.path))
                })?;
            if out.len() > MAX_DECOMPRESSED_FILE {
                return Err(Error::Format(format!(
                    "file `{}` exceeds maximum decompressed size",
                    file.path
                )));
            }
            Ok(out)
        }
        Some(other) => Err(Error::Format(format!(
            "file `{}` uses unsupported compression `{other}`",
            file.path
        ))),
    }
}

/// The package bytes, signed by `key`, without checking the certificate.
fn assemble(
    contents: &Contents,
    key: &SecretKey,
    certificate: &Certificate,
    created_at: u64,
) -> Result<Vec<u8>, Error> {
    let min_runtime = contents
        .min_runtime
        .clone()
        .unwrap_or_else(|| crate::RUNTIME_VERSION.to_owned());
    let compress = crate::version_at_least(&min_runtime, COMPRESSION_MIN_RUNTIME);

    let mut raw_blobs: Vec<(String, FileKind, &[u8])> = vec![(
        "bundle.js".into(),
        FileKind::Source,
        contents.source.as_bytes(),
    )];
    let mut bytecode_version = String::new();
    if let Some((bytecode, version)) = &contents.bytecode {
        raw_blobs.push(("bundle.nshc".into(), FileKind::Bytecode, bytecode));
        bytecode_version = version.clone();
    }
    if let Some(map) = &contents.source_map {
        raw_blobs.push(("bundle.js.map".into(), FileKind::SourceMap, map.as_bytes()));
    }
    for (path, bytes) in &contents.assets {
        raw_blobs.push((path.clone(), FileKind::Asset, bytes));
    }

    let mut stored_blobs: Vec<Vec<u8>> = Vec::with_capacity(raw_blobs.len());
    let mut files = Vec::with_capacity(raw_blobs.len());
    let mut offset = 0u64;
    let mut any_compressed = false;
    for (path, kind, raw) in raw_blobs {
        let (data, compression) = if compress {
            maybe_compress(raw)?
        } else {
            (raw.to_vec(), None)
        };
        if compression.is_some() {
            any_compressed = true;
        }
        let size = data.len() as u64;
        files.push(FileEntry {
            path,
            kind: Some(kind),
            offset,
            size,
            sha256: hex(&Sha256::digest(&data)),
            compression,
            unknown: BTreeMap::new(),
        });
        offset += size;
        stored_blobs.push(data);
    }
    check_assets(&files)?;

    let mut critical: Vec<String> = contents
        .extension
        .iter()
        .map(|_| EXTENSION.to_owned())
        .collect();
    let header_compression = if any_compressed {
        critical.push(COMPRESSION.to_owned());
        Some(COMPRESSION_ZSTD.to_owned())
    } else {
        None
    };

    let header = Header {
        app: contents.app.clone(),
        capabilities: contents.capabilities.clone(),
        bytecode_version,
        min_runtime,
        created_at,
        certificate: certificate.clone(),
        files,
        extension: contents.extension.clone(),
        compression: header_compression,
        requires: contents.requires.clone(),
        parts: contents.parts.clone(),
        critical,
        unknown: BTreeMap::new(),
    };
    let header = serde_json::to_vec(&header).expect("serializable");
    let mut out = Vec::with_capacity(PREFIX + header.len() + offset as usize + SIGNATURE);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(&header);
    for data in &stored_blobs {
        out.extend_from_slice(data);
    }
    let signature = key.sign(PACKAGE, &out);
    out.extend_from_slice(&signature);
    Ok(out)
}

/// A package whose certificate, signature and hashes checked out. Only
/// [`crate::TrustStore::verify`] makes one (`non_exhaustive`), so holding
/// one is proof of verification — the only way to bytecode from a file.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct VerifiedPackage {
    /// The app.
    pub app: App,
    /// Its declared capabilities (JSON form), if any.
    pub capabilities: Option<serde_json::Value>,
    /// The bundle's JS source.
    pub source: String,
    /// Bytecode for this runtime (`None` when it was compiled for another).
    bytecode: Option<Vec<u8>>,
    /// The source map.
    pub source_map: Option<String>,
    /// Assets: path and bytes.
    pub assets: Vec<(String, Vec<u8>)>,
    /// SHA-256 of the whole package (hex): its identity for revocation.
    pub sha256: String,
    /// The release key's id.
    pub key_id: String,
    /// When it was signed (Unix seconds).
    pub created_at: u64,
    /// Set when it is an extension, not an app: `app` is then the
    /// extension. Where an app's package is expected, one with this set
    /// must be refused (and the other way around).
    pub extension: Option<Extension>,
    /// Its requirements of its host: the minimum runtime (which this runtime
    /// meets, or it would not have verified), the Rust nshm and the runtime
    /// parts. [`crate::HostProfile::check`] says whether a host meets them.
    pub requirements: Requirements,
    /// What this runtime left unused, as a newer signer wrote it: top-level
    /// header fields it does not know, files of kinds (or with fields) it
    /// does not know. Unknown `app` fields are ignored without a mention.
    /// Worth logging; the package is valid without them.
    pub ignored: Vec<String>,
}

impl VerifiedPackage {
    /// The bundle's bytecode, compiled for this runtime: safe to load, as
    /// its signature and hash were verified.
    pub fn bytecode(&self) -> Option<&[u8]> {
        self.bytecode.as_deref()
    }

    /// What accepting it later records ([`crate::TrustStore::accept_receipt`]),
    /// without keeping its files.
    pub fn receipt(&self) -> PackageReceipt {
        PackageReceipt {
            app: self.app.clone(),
            sha256: self.sha256.clone(),
            key_id: self.key_id.clone(),
        }
    }
}

/// A verified package's identity: what [`crate::TrustStore::accept_receipt`]
/// records once the embedding app decided to keep the package. Only
/// [`VerifiedPackage::receipt`] makes one (`non_exhaustive`), so a receipt
/// always stands for a package that was verified.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PackageReceipt {
    /// The app.
    pub app: App,
    /// SHA-256 of the whole package (hex).
    pub sha256: String,
    /// The release key's id.
    pub key_id: String,
}

/// Reads the header of `bytes` (unverified), where the files start and the
/// signed length.
fn header(bytes: &[u8]) -> Result<(Header, usize, usize), Error> {
    if bytes.len() < PREFIX + SIGNATURE || &bytes[..4] != MAGIC {
        return Err(Error::Format("bad magic".into()));
    }
    let format = u16::from_le_bytes([bytes[4], bytes[5]]);
    if format != FORMAT {
        return Err(Error::Format(format!(
            "format {format}, this runtime reads {FORMAT}"
        )));
    }
    let len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let signed = bytes.len() - SIGNATURE;
    if len > MAX_HEADER || PREFIX + len > signed {
        return Err(Error::Format("header length out of range".into()));
    }
    let header: Header = serde_json::from_slice(&bytes[PREFIX..PREFIX + len])
        .map_err(|e| Error::Format(format!("header: {e}")))?;
    Ok((header, PREFIX + len, signed))
}

/// Checks only the package signature against its own certificate's key —
/// for `nsh verify` without a root. Returns the header.
pub fn verify_signature(bytes: &[u8]) -> Result<Header, Error> {
    self_signed(bytes).map(|(header, ..)| header)
}

/// [`verify_signature`], with where the files start and the signed length.
fn self_signed(bytes: &[u8]) -> Result<(Header, usize, usize), Error> {
    let (header, data_start, signed) = header(bytes)?;
    let key = header.certificate.claimed_key()?;
    if !key.verify(PACKAGE, &bytes[..signed], &bytes[signed..]) {
        return Err(Error::BadSignature);
    }
    Ok((header, data_start, signed))
}

/// The source map in a package, checked against its hash, after checking
/// only the package signature against its own certificate's key (as
/// [`verify_signature`]): for tools that map the stacks of errors a package
/// reported to the app's sources (`nsh symbolicate`).
pub fn source_map(bytes: &[u8]) -> Result<Option<String>, Error> {
    let (header, data_start, signed) = self_signed(bytes)?;
    let Some(file) = header
        .files
        .iter()
        .find(|f| f.known_kind() == Some(FileKind::SourceMap))
    else {
        return Ok(None);
    };
    let data = file_data(bytes, data_start, signed, file)?;
    let data = decode_file_data(data, file)?;
    String::from_utf8(data)
        .map(Some)
        .map_err(|_| Error::Format("the source map is not UTF-8".into()))
}

/// Checks that the files tile the data exactly: nothing unaccounted for.
fn check_tiling(header: &Header, data_start: usize, signed: usize) -> Result<(), Error> {
    // Each file starts where the one before it ends.
    let total = header.files.iter().try_fold(0u64, |end, f| {
        Some(end)
            .filter(|&end| f.offset == end)?
            .checked_add(f.size)
    });
    if total != Some((signed - data_start) as u64) {
        return Err(Error::Format(
            "the file table does not match the data".into(),
        ));
    }
    Ok(())
}

/// The bytes of `file`, checked against its hash.
fn file_data<'a>(
    bytes: &'a [u8],
    data_start: usize,
    signed: usize,
    file: &FileEntry,
) -> Result<&'a [u8], Error> {
    let begin = data_start
        .checked_add(file.offset as usize)
        .filter(|&b| b <= signed)
        .ok_or_else(|| Error::Format(format!("file `{}` out of range", file.path)))?;
    let end = begin
        .checked_add(file.size as usize)
        .filter(|&e| e <= signed)
        .ok_or_else(|| Error::Format(format!("file `{}` out of range", file.path)))?;
    let data = &bytes[begin..end];
    if hex(&Sha256::digest(data)) != file.sha256 {
        return Err(Error::Integrity(file.path.clone()));
    }
    Ok(data)
}

impl Header {
    /// The app.
    pub fn app(&self) -> &App {
        &self.app
    }

    /// The lowest runtime that runs the package (`0.2.0`).
    pub fn min_runtime(&self) -> &str {
        &self.min_runtime
    }

    /// Set for an extension package.
    pub fn extension(&self) -> Option<&Extension> {
        self.extension.as_ref()
    }

    /// Its requirements of its host, for [`crate::HostProfile::check`].
    pub fn requirements(&self) -> Requirements {
        Requirements {
            min_runtime: Some(self.min_runtime.clone()),
            requires: self.requires.clone(),
            parts: self.parts.clone(),
        }
    }
}

/// Verifies `bytes` against `roots`, refusing revoked release keys.
pub(crate) fn open(
    bytes: &[u8],
    roots: &[PublicKey],
    revoked_keys: &BTreeSet<String>,
    bytecode_version: &str,
) -> Result<VerifiedPackage, Error> {
    let (header, data_start, signed) = header(bytes)?;
    // The certificate first: it says which key may have signed.
    let certified = header.certificate.open(roots)?;
    let key_id = certified.key.id();
    if revoked_keys.contains(&key_id) {
        return Err(Error::Revoked(format!("release key {key_id}")));
    }
    if !certified
        .key
        .verify(PACKAGE, &bytes[..signed], &bytes[signed..])
    {
        return Err(Error::BadSignature);
    }
    // Signed: the header can be believed from here on.
    if let Some(field) = header
        .critical
        .iter()
        .find(|f| header.unknown.contains_key(f.as_str()))
    {
        return Err(Error::Format(format!(
            "it needs `{field}`, which this runtime does not support (a newer runtime does)"
        )));
    }
    if let Some(codec) = header.compression.as_deref()
        && codec != COMPRESSION_ZSTD
    {
        return Err(Error::Format(format!(
            "it needs compression `{codec}`, which this runtime does not support (a newer runtime does)"
        )));
    }
    check_app_id(&header.app.id)?;
    certified.covers(&header.app.id, header.created_at)?;
    if !crate::version_at_least(crate::RUNTIME_VERSION, &header.min_runtime) {
        return Err(Error::RuntimeTooOld {
            needs: header.min_runtime.clone(),
            runtime: crate::RUNTIME_VERSION.to_owned(),
        });
    }
    check_tiling(&header, data_start, signed)?;
    check_assets(&header.files)?;
    let mut package = VerifiedPackage {
        app: header.app.clone(),
        capabilities: header.capabilities.clone(),
        source: String::new(),
        bytecode: None,
        source_map: None,
        assets: Vec::new(),
        sha256: hex(&Sha256::digest(bytes)),
        key_id,
        created_at: header.created_at,
        extension: header.extension.clone(),
        requirements: header.requirements(),
        ignored: header
            .unknown
            .keys()
            .map(|field| format!("header field `{field}`"))
            .collect(),
    };
    let mut seen_source = false;
    for file in &header.files {
        let data = file_data(bytes, data_start, signed, file)?;
        let Some(kind) = file.known_kind() else {
            package.ignored.push(format!("file `{}`", file.path));
            continue;
        };
        match kind {
            FileKind::Source => {
                let decoded = decode_file_data(data, file)?;
                package.source = String::from_utf8(decoded)
                    .map_err(|_| Error::Format("source is not UTF-8".into()))?;
                seen_source = true;
            }
            FileKind::Bytecode if header.bytecode_version == bytecode_version => {
                package.bytecode = Some(decode_file_data(data, file)?);
            }
            // Compiled for another runtime: the source runs instead.
            FileKind::Bytecode => {}
            FileKind::SourceMap => {
                let decoded = decode_file_data(data, file)?;
                package.source_map = String::from_utf8(decoded).ok();
            }
            FileKind::Asset => {
                package
                    .assets
                    .push((file.path.clone(), decode_file_data(data, file)?));
            }
        }
    }
    if !seen_source {
        return Err(Error::Format("no bundle source".into()));
    }
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TrustStore, certify};

    fn contents(id: &str) -> Contents {
        let app = App {
            id: id.into(),
            name: "Demo".into(),
            version: "1.0.0".into(),
            build: 1,
        };
        Contents::new(app, "1")
    }

    /// A signer that skips its own checks still cannot get past a device.
    #[test]
    fn devices_check_the_certificate_themselves() {
        let root = SecretKey::generate().unwrap();
        let release = SecretKey::generate().unwrap();
        let mut store = TrustStore::new();
        store.add_root(root.public());
        let cert = certify(
            &root,
            &release.public(),
            &["com.longbridge.*".into()],
            100,
            200,
        );

        let ok = assemble(&contents("com.longbridge.demo"), &release, &cert, 150).unwrap();
        assert!(store.verify(&ok, "v").is_ok());
        let other_app = assemble(&contents("com.evil.app"), &release, &cert, 150).unwrap();
        assert!(
            matches!(store.verify(&other_app, "v"), Err(Error::Certificate(m)) if m.contains("com.evil.app"))
        );
        let late = assemble(&contents("com.longbridge.demo"), &release, &cert, 201).unwrap();
        assert!(
            matches!(store.verify(&late, "v"), Err(Error::Certificate(m)) if m.contains("outside"))
        );
        let early = assemble(&contents("com.longbridge.demo"), &release, &cert, 99).unwrap();
        assert!(store.verify(&early, "v").is_err());
        // Another key's certificate.
        let thief = SecretKey::generate().unwrap();
        let stolen = assemble(&contents("com.longbridge.demo"), &thief, &cert, 150).unwrap();
        assert!(matches!(
            store.verify(&stolen, "v"),
            Err(Error::BadSignature)
        ));
    }

    /// The app id names directories on the device (its assets, its data):
    /// one that is not a single path segment is refused, even when a
    /// certificate's `prefix.*` would match it.
    #[test]
    fn app_ids_that_are_not_a_directory_name_are_refused() {
        let root = SecretKey::generate().unwrap();
        let release = SecretKey::generate().unwrap();
        let mut store = TrustStore::new();
        store.add_root(root.public());
        let cert = certify(
            &root,
            &release.public(),
            &["com.example.*".into()],
            0,
            u64::MAX,
        );
        for id in [
            "com.example.x/../../../../tmp/escape",
            "com.example.x\\..\\..",
            "com.example.C:x",
            "com.example.x\0",
        ] {
            let bytes = assemble(&contents(id), &release, &cert, 150).unwrap();
            assert!(
                matches!(store.verify(&bytes, "v"), Err(Error::Format(m)) if m.contains("app id")),
                "{id:?}"
            );
            assert!(
                matches!(build(&contents(id), &release, &cert), Err(Error::Format(m)) if m.contains("app id")),
                "{id:?}"
            );
        }
        let any = certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        for id in ["", ".", ".."] {
            let bytes = assemble(&contents(id), &release, &any, 150).unwrap();
            assert!(
                matches!(store.verify(&bytes, "v"), Err(Error::Format(m)) if m.contains("app id")),
                "{id:?}"
            );
            assert!(
                matches!(build(&contents(id), &release, &any), Err(Error::Format(m)) if m.contains("app id")),
                "{id:?}"
            );
        }
        // Reverse-DNS ids are kept: letters of either case, digits, `-`,
        // `_` and any number of segments.
        for id in [
            "com.example.demo-2_b",
            "com.example.a.b.c",
            "com.example.App_2",
        ] {
            let ok = assemble(&contents(id), &release, &cert, 150).unwrap();
            assert!(store.verify(&ok, "v").is_ok(), "{id:?}");
            assert!(build(&contents(id), &release, &cert).is_ok(), "{id:?}");
        }
    }

    /// Signing a package again refuses an id devices would refuse, as
    /// `build` does, rather than signing a package no device accepts.
    #[test]
    fn signing_again_refuses_app_ids_devices_refuse() {
        let root = SecretKey::generate().unwrap();
        let first = SecretKey::generate().unwrap();
        let platform = SecretKey::generate().unwrap();
        let scope = ["com.example.*".into()];
        let first_cert = certify(&root, &first.public(), &scope, 0, u64::MAX);
        let platform_cert = certify(&root, &platform.public(), &scope, 0, u64::MAX);
        for id in ["com.example.x/../../escape", "com.example.C:x"] {
            let original = assemble(&contents(id), &first, &first_cert, 150).unwrap();
            assert!(
                matches!(resign(&original, &platform, &platform_cert), Err(Error::Format(m)) if m.contains("app id")),
                "{id:?}"
            );
        }
        let original = assemble(&contents("com.example.demo"), &first, &first_cert, 150).unwrap();
        assert!(resign(&original, &platform, &platform_cert).is_ok());
    }

    /// A minimum runtime this runtime cannot read is not read as 0: the
    /// package asked for something, and no runtime can say it has it.
    #[test]
    fn devices_refuse_minimum_runtimes_they_cannot_read() {
        let (key, cert, store) = signer();
        for min in ["abc", "99999999999999999999.0.0"] {
            let bytes = newer(&contents("com.example.demo"), &key, &cert, |header, _| {
                header["minRuntime"] = min.into();
            });
            assert!(
                matches!(store.verify(&bytes, "v"), Err(Error::RuntimeTooOld { ref needs, .. }) if needs == min),
                "{min}"
            );
        }
    }

    /// A package for a newer runtime is refused with both versions named.
    #[test]
    fn devices_refuse_packages_for_newer_runtimes() {
        let root = SecretKey::generate().unwrap();
        let release = SecretKey::generate().unwrap();
        let mut store = TrustStore::new();
        store.add_root(root.public());
        let cert = certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        let newer = Contents {
            min_runtime: Some("999.0.0".into()),
            ..contents("com.example.demo")
        };
        let bytes = assemble(&newer, &release, &cert, 150).unwrap();
        let err = store.verify(&bytes, "v").unwrap_err();
        assert!(matches!(err, Error::RuntimeTooOld { ref needs, .. } if needs == "999.0.0"));
        assert!(err.to_string().contains(crate::RUNTIME_VERSION), "{err}");
    }

    /// `contents` as a newer signer would package it: the header (and the
    /// files' bytes) edited, then signed again.
    fn newer(
        contents: &Contents,
        key: &SecretKey,
        cert: &Certificate,
        edit: impl FnOnce(&mut serde_json::Value, &mut Vec<u8>),
    ) -> Vec<u8> {
        let bytes = assemble(contents, key, cert, 150).unwrap();
        let len = u32::from_le_bytes(bytes[8..PREFIX].try_into().unwrap()) as usize;
        let mut header = serde_json::from_slice(&bytes[PREFIX..PREFIX + len]).unwrap();
        let mut data = bytes[PREFIX + len..bytes.len() - SIGNATURE].to_vec();
        edit(&mut header, &mut data);
        let header = serde_json::to_vec(&header).unwrap();
        let mut out = bytes[..8].to_vec();
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(&data);
        let signature = key.sign(PACKAGE, &out);
        out.extend_from_slice(&signature);
        out
    }

    fn signer() -> (SecretKey, Certificate, TrustStore) {
        let root = SecretKey::generate().unwrap();
        let release = SecretKey::generate().unwrap();
        let cert = certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        let mut store = TrustStore::new();
        store.add_root(root.public());
        (release, cert, store)
    }

    /// Older runtimes refuse any field they do not know, so this signer
    /// writes only the fields they read.
    #[test]
    fn packages_keep_the_fields_older_runtimes_read() {
        let (key, cert, _) = signer();
        let bytes = assemble(&contents("com.example.demo"), &key, &cert, 150).unwrap();
        let (header, ..) = header(&bytes).unwrap();
        let json = serde_json::to_value(&header).unwrap();
        let mut keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "app",
                "bytecodeVersion",
                "capabilities",
                "certificate",
                "createdAt",
                "files",
                "minRuntime"
            ]
        );
        let file = json["files"][0].as_object().unwrap();
        assert_eq!(file.len(), 5, "{file:?}");
    }

    /// A newer signer's optional additions: header and app fields are
    /// ignored, and so are files of new kinds, which stay signed and hashed.
    #[test]
    fn optional_fields_of_newer_packages_are_ignored() {
        let (key, cert, store) = signer();
        let extra = [7u8; 4];
        let bytes = newer(
            &contents("com.example.demo"),
            &key,
            &cert,
            |header, data| {
                header["future"] = serde_json::json!({ "x": 1 });
                header["app"]["channel"] = "beta".into();
                header["files"]
                    .as_array_mut()
                    .unwrap()
                    .push(serde_json::json!({
                        "path": "extra.bin",
                        "kind": "chunk",
                        "offset": data.len(),
                        "size": extra.len(),
                        "sha256": hex(&Sha256::digest(extra)),
                    }));
                data.extend_from_slice(&extra);
            },
        );
        let package = store.verify(&bytes, "v").unwrap();
        assert_eq!(package.source, "1");
        assert_eq!(
            package.ignored,
            ["header field `future`", "file `extra.bin`"]
        );

        // The new file is still checked against its hash.
        let bad = newer(
            &contents("com.example.demo"),
            &key,
            &cert,
            |header, data| {
                header["files"]
                    .as_array_mut()
                    .unwrap()
                    .push(serde_json::json!({
                        "path": "extra.bin",
                        "kind": "chunk",
                        "offset": data.len(),
                        "size": extra.len(),
                        "sha256": hex(&Sha256::digest(b"else")),
                    }));
                data.extend_from_slice(&extra);
            },
        );
        assert!(matches!(store.verify(&bad, "v"), Err(Error::Integrity(p)) if p == "extra.bin"));
    }

    /// A file with a field this runtime does not know is not used: its
    /// bytes may not be what the kind says (compressed bytecode would be
    /// memory corruption).
    #[test]
    fn files_with_unknown_fields_are_not_used() {
        let (key, cert, store) = signer();
        let with_bytecode = Contents {
            bytecode: Some((vec![1, 2, 3], "v".into())),
            ..contents("com.example.demo")
        };
        assert!(
            store
                .verify(&assemble(&with_bytecode, &key, &cert, 150).unwrap(), "v")
                .unwrap()
                .bytecode()
                .is_some()
        );
        let bytes = newer(&with_bytecode, &key, &cert, |header, _| {
            header["files"][1]["encoding"] = "custom".into();
        });
        let package = store.verify(&bytes, "v").unwrap();
        assert!(package.bytecode().is_none());
        assert_eq!(package.source, "1");
        assert_eq!(package.ignored, ["file `bundle.nshc`"]);
    }

    /// Assets are written under one directory: two that land on the same
    /// place (the same path, or a file that is another's directory) are
    /// refused when building, verifying and signing again.
    #[test]
    fn assets_that_collide_are_refused() {
        let (key, cert, store) = signer();
        let (platform, platform_cert, _) = signer();
        for paths in [["a.png", "a.png"], ["a", "a/b.png"], ["x/y", "x/y/z/w"]] {
            let with = Contents {
                assets: paths.iter().map(|p| ((*p).into(), vec![1])).collect(),
                ..contents("com.example.demo")
            };
            assert!(
                matches!(build(&with, &key, &cert), Err(Error::Format(_))),
                "{paths:?}"
            );
            // A signer that skipped the check still cannot get past a device.
            let bytes = assemble(&with, &key, &cert, 150);
            assert!(bytes.is_err(), "{paths:?}");
            let ok = Contents {
                assets: vec![("a.png".into(), vec![1]), ("b/a.png".into(), vec![1])],
                ..contents("com.example.demo")
            };
            let forged = newer(&ok, &key, &cert, |header, _| {
                header["files"][1]["path"] = paths[0].into();
                header["files"][2]["path"] = paths[1].into();
            });
            assert!(
                matches!(store.verify(&forged, "v"), Err(Error::Format(_))),
                "{paths:?}"
            );
            assert!(
                matches!(
                    resign(&forged, &platform, &platform_cert),
                    Err(Error::Format(_))
                ),
                "{paths:?}"
            );
        }
        // Siblings that only share a prefix are fine.
        let fine = Contents {
            assets: vec![("a".into(), vec![1]), ("ab/c".into(), vec![1])],
            ..contents("com.example.demo")
        };
        assert!(build(&fine, &key, &cert).is_ok());
    }

    /// Signing again refuses an asset path devices refuse.
    #[test]
    fn signing_again_refuses_asset_paths_devices_refuse() {
        let (ci, ci_cert, _) = signer();
        let (key, cert, _) = signer();
        let with = Contents {
            assets: vec![("a.png".into(), vec![1])],
            ..contents("com.example.demo")
        };
        let bad = newer(&with, &ci, &ci_cert, |header, _| {
            header["files"][1]["path"] = "../escape".into();
        });
        assert!(matches!(resign(&bad, &key, &cert), Err(Error::Format(m)) if m.contains("path")));
        let good = assemble(&with, &ci, &ci_cert, 150).unwrap();
        assert!(resign(&good, &key, &cert).is_ok());
    }

    /// A package's header as JSON, with every field it holds.
    fn header_json(bytes: &[u8]) -> serde_json::Value {
        let len = u32::from_le_bytes(bytes[8..PREFIX].try_into().unwrap()) as usize;
        serde_json::from_slice(&bytes[PREFIX..PREFIX + len]).unwrap()
    }

    /// Signing again keeps what a newer signer wrote, which this runtime
    /// does not know: dropping a field named in `critical` would lift the
    /// restriction it stands for on runtimes that know it.
    #[test]
    fn resigning_keeps_what_newer_signers_wrote() {
        let (ci, ci_cert, _) = signer();
        let (key, cert, store) = signer();
        let with_bytecode = Contents {
            bytecode: Some((vec![1, 2, 3], "v".into())),
            ..contents("com.example.demo")
        };
        let extra = [7u8; 4];
        let original = newer(&with_bytecode, &ci, &ci_cert, |header, data| {
            header["expiresAt"] = 1.into();
            header["critical"] = serde_json::json!(["expiresAt"]);
            header["app"]["channel"] = "beta".into();
            header["files"][1]["encoding"] = "custom".into();
            header["files"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "path": "extra.bin",
                    "kind": "chunk",
                    "offset": data.len(),
                    "size": extra.len(),
                    "sha256": hex(&Sha256::digest(extra)),
                }));
            data.extend_from_slice(&extra);
        });
        let bytes = resign(&original, &key, &cert).unwrap();
        let json = header_json(&bytes);
        assert_eq!(json["expiresAt"], 1);
        assert_eq!(json["critical"], serde_json::json!(["expiresAt"]));
        assert_eq!(json["app"]["channel"], "beta");
        assert_eq!(json["files"][1]["encoding"], "custom");
        assert_eq!(json["files"][2]["kind"], "chunk");
        // Still refused here, as before: this runtime does not know `expiresAt`.
        assert!(
            matches!(store.verify(&bytes, "v"), Err(Error::Format(m)) if m.contains("`expiresAt`"))
        );
    }

    /// The minimum runtime stays even when it is newer than the signing
    /// tool, which `build` refuses: the tool that built it knew it.
    #[test]
    fn resigning_keeps_a_minimum_runtime_newer_than_this_one() {
        let (ci, ci_cert, _) = signer();
        let (key, cert, _) = signer();
        let newer_runtime = Contents {
            min_runtime: Some("999.0.0".into()),
            ..contents("com.example.demo")
        };
        let original = assemble(&newer_runtime, &ci, &ci_cert, 150).unwrap();
        let bytes = resign(&original, &key, &cert).unwrap();
        assert_eq!(verify_signature(&bytes).unwrap().min_runtime(), "999.0.0");
    }

    /// A signer that wrote wrong hashes or a file table that leaves bytes
    /// out made a package no device runs: it is not signed again.
    #[test]
    fn resigning_checks_the_files() {
        let (ci, ci_cert, _) = signer();
        let (key, cert, _) = signer();
        let wrong_hash = newer(&contents("com.example.demo"), &ci, &ci_cert, |header, _| {
            header["files"][0]["sha256"] = hex(&Sha256::digest(b"else")).into();
        });
        assert!(
            matches!(resign(&wrong_hash, &key, &cert), Err(Error::Integrity(p)) if p == "bundle.js")
        );
        let untiled = newer(&contents("com.example.demo"), &ci, &ci_cert, |_, data| {
            data.extend_from_slice(b"hidden");
        });
        assert!(matches!(
            resign(&untiled, &key, &cert),
            Err(Error::Format(_))
        ));
    }

    /// Files are laid out one after another in header order: sizes that
    /// add up to the data are not enough, as files at overlapping offsets
    /// leave other bytes covered by no file.
    #[test]
    fn files_must_follow_one_another() {
        let (key, cert, store) = signer();
        let extra = [7u8; 4];
        let bytes = newer(
            &contents("com.example.demo"),
            &key,
            &cert,
            |header, data| {
                data.extend_from_slice(&extra);
                // Starts at the bundle's offset: its last bytes are in no file.
                header["files"]
                    .as_array_mut()
                    .unwrap()
                    .push(serde_json::json!({
                        "path": "extra.bin",
                        "kind": "asset",
                        "offset": 0,
                        "size": extra.len(),
                        "sha256": hex(&Sha256::digest(&data[..extra.len()])),
                    }));
            },
        );
        assert!(matches!(store.verify(&bytes, "v"), Err(Error::Format(_))));
        assert!(matches!(resign(&bytes, &key, &cert), Err(Error::Format(_))));
    }

    /// What a package names in `critical` must be understood: a runtime
    /// that does not know such a field refuses the package.
    #[test]
    fn critical_fields_must_be_understood() {
        let (key, cert, store) = signer();
        let bytes = newer(&contents("com.example.demo"), &key, &cert, |header, _| {
            header["expiresAt"] = 1.into();
            header["critical"] = serde_json::json!(["expiresAt"]);
        });
        assert!(
            matches!(store.verify(&bytes, "v"), Err(Error::Format(m)) if m.contains("`expiresAt`"))
        );
        // Fields it knows are understood.
        let bytes = newer(&contents("com.example.demo"), &key, &cert, |header, _| {
            header["critical"] = serde_json::json!(["minRuntime"]);
        });
        assert!(store.verify(&bytes, "v").is_ok());
    }

    fn with_requirements() -> Contents {
        contents("com.example.demo")
            .require("acme-ui", NshmRequirement::new("0.3.0"))
            .require(
                "acme-chart",
                NshmRequirement::new("1.2.0-beta.1").optional(true),
            )
            .part("plot")
            .part("rich-editor")
    }

    /// What a package needs of its host is written as given and read back,
    /// from the header and from the verified package, and is not critical.
    #[test]
    fn requirements_round_trip() {
        let (key, cert, store) = signer();
        let bytes = build(&with_requirements(), &key, &cert).unwrap();
        let json = header_json(&bytes);
        assert_eq!(
            json["requires"],
            serde_json::json!({
                "acme-chart": { "version": "1.2.0-beta.1", "optional": true },
                "acme-ui": { "version": "0.3.0" },
            })
        );
        assert_eq!(json["parts"], serde_json::json!(["plot", "rich-editor"]));
        // Runtimes that do not know them run the package as before.
        assert!(json.get("critical").is_none());

        let header = verify_signature(&bytes).unwrap();
        assert_eq!(header.requirements().requires, with_requirements().requires);
        assert_eq!(header.requirements().parts, with_requirements().parts);
        let verified = store.verify(&bytes, "v").unwrap();
        assert_eq!(verified.requirements, header.requirements());
        assert_eq!(
            verified.requirements.min_runtime.as_deref(),
            Some(crate::RUNTIME_VERSION)
        );
        assert_eq!(verified.requirements.requires["acme-ui"].version, "0.3.0");
        assert!(verified.requirements.requires["acme-chart"].optional);
        assert!(verified.ignored.is_empty(), "{:?}", verified.ignored);
    }

    /// A package that needs nothing beyond its runtime has neither field,
    /// and one from a signer that did not know them reads as needing none.
    #[test]
    fn requirements_are_left_out_when_empty() {
        let (key, cert, store) = signer();
        let bytes = build(&contents("com.example.demo"), &key, &cert).unwrap();
        let json = header_json(&bytes);
        assert!(json.get("requires").is_none());
        assert!(json.get("parts").is_none());
        let verified = store.verify(&bytes, "v").unwrap();
        assert!(verified.requirements.requires.is_empty());
        assert!(verified.requirements.parts.is_empty());
        // Empty ones as a signer may still write them.
        let bytes = newer(&contents("com.example.demo"), &key, &cert, |header, _| {
            header["requires"] = serde_json::json!({});
            header["parts"] = serde_json::json!([]);
        });
        let verified = store.verify(&bytes, "v").unwrap();
        assert!(verified.requirements.requires.is_empty());
        assert!(verified.ignored.is_empty());
    }

    /// Signing again keeps both as the first signer wrote them, entries
    /// and fields this runtime does not know included.
    #[test]
    fn resigning_keeps_requirements() {
        let (ci, ci_cert, _) = signer();
        let (key, cert, store) = signer();
        let original = newer(&with_requirements(), &ci, &ci_cert, |header, _| {
            header["requires"]["acme-ui"]["future"] = 1.into();
        });
        let bytes = resign(&original, &key, &cert).unwrap();
        let (before, after) = (header_json(&original), header_json(&bytes));
        assert_eq!(after["requires"], before["requires"]);
        assert_eq!(after["parts"], before["parts"]);
        assert_eq!(after["requires"]["acme-ui"]["future"], 1);
        let verified = store.verify(&bytes, "v").unwrap();
        assert_eq!(verified.requirements.requires, with_requirements().requires);
    }

    /// Fields a newer signer adds inside an entry are ignored: they could
    /// only narrow which hosts run the package, never widen what it may do.
    #[test]
    fn unknown_fields_of_requirements_are_ignored() {
        let (key, cert, store) = signer();
        let bytes = newer(&with_requirements(), &key, &cert, |header, _| {
            header["requires"]["acme-ui"]["below"] = "0.5.0".into();
        });
        let verified = store.verify(&bytes, "v").unwrap();
        assert_eq!(verified.requirements.requires, with_requirements().requires);
    }

    /// Fields of the wrong form are malformed, as for any known field.
    #[test]
    fn malformed_requirements_are_refused() {
        let (key, cert, store) = signer();
        for edit in [
            serde_json::json!({ "requires": ["acme-ui"] }),
            serde_json::json!({ "requires": { "acme-ui": "0.3.0" } }),
            serde_json::json!({ "requires": { "acme-ui": { "optional": true } } }),
            serde_json::json!({ "parts": "plot" }),
        ] {
            let bytes = newer(&contents("com.example.demo"), &key, &cert, |header, _| {
                for (field, value) in edit.as_object().unwrap() {
                    header[field] = value.clone();
                }
            });
            assert!(
                matches!(store.verify(&bytes, "v"), Err(Error::Format(_))),
                "{edit}"
            );
        }
    }

    /// The signer refuses names and versions a host could not read.
    #[test]
    fn signers_check_requirements() {
        let (key, cert, _) = signer();
        let require = |name: &str, version: &str| {
            contents("com.example.demo").require(name, NshmRequirement::new(version))
        };
        assert!(build(&require("acme_ui-2", "0.3.0+abc"), &key, &cert).is_ok());
        // Unlike the minimum runtime, it may be newer than the signer.
        assert!(build(&require("acme-ui", "999.0.0"), &key, &cert).is_ok());
        for (name, version) in [
            ("acme-ui", "0.3"),
            ("acme-ui", "^0.3.0"),
            ("acme-ui", "0.3.x"),
            ("acme-ui", "0.3.0.1"),
            ("acme-ui", "0.3.99999999999999999999"),
            ("", "0.3.0"),
            ("acme/ui", "0.3.0"),
            ("acme ui", "0.3.0"),
        ] {
            assert!(
                matches!(
                    build(&require(name, version), &key, &cert),
                    Err(Error::Format(_))
                ),
                "{name:?} {version:?}"
            );
        }
        for part in ["", "rich editor", "a/b"] {
            let with = contents("com.example.demo").part(part);
            assert!(
                matches!(build(&with, &key, &cert), Err(Error::Format(_))),
                "{part:?}"
            );
        }
    }

    #[test]
    fn api_versions_read_and_accept() {
        let v = |s: &str| s.parse::<ApiVersion>().unwrap();
        assert_eq!(v("1.4"), ApiVersion::new(1, 4));
        assert_eq!(v("10.0").to_string(), "10.0");
        for bad in ["", "1", "1.", ".4", "1.4.0", "a.b", "-1.2", "1.+2", " 1.2"] {
            assert!(bad.parse::<ApiVersion>().is_err(), "{bad:?}");
        }
        assert!(v("1.4").accepts(v("1.4")));
        assert!(v("1.4").accepts(v("1.0")));
        assert!(!v("1.4").accepts(v("1.5")));
        assert!(!v("2.4").accepts(v("1.0")));
        assert!(!v("1.4").accepts(v("2.0")));
        assert_eq!(serde_json::to_value(v("1.4")).unwrap(), "1.4");
        assert!(serde_json::from_value::<ApiVersion>(serde_json::json!(1.4)).is_err());
    }

    /// An extension's header carries it as a critical field, so runtimes
    /// that do not know extensions refuse it rather than run it as an app.
    #[test]
    fn extensions_are_critical() {
        let (key, cert, store) = signer();
        let extension = Contents {
            extension: Some(Extension::new("com.example.app", ApiVersion::new(1, 2))),
            ..contents("com.example.app.tools")
        };
        let bytes = build(&extension, &key, &cert).unwrap();
        let json = header_json(&bytes);
        assert_eq!(json["critical"], serde_json::json!(["extension"]));
        assert_eq!(
            json["extension"],
            serde_json::json!({ "host": "com.example.app", "api": "1.2" })
        );
        let verified = store.verify(&bytes, "v").unwrap();
        assert_eq!(
            verified.extension,
            Some(Extension::new("com.example.app", ApiVersion::new(1, 2)))
        );
        assert_eq!(
            verify_signature(&bytes).unwrap().extension().unwrap().host,
            "com.example.app"
        );
        // An app's package has neither.
        let app = build(&contents("com.example.app"), &key, &cert).unwrap();
        assert!(header_json(&app).get("critical").is_none());
        assert!(store.verify(&app, "v").unwrap().extension.is_none());
        // Signing again keeps it.
        let again = resign(&bytes, &key, &cert).unwrap();
        assert!(store.verify(&again, "v").unwrap().extension.is_some());
        // An API that is not a version is malformed.
        let bad = newer(&extension, &key, &cert, |header, _| {
            header["extension"]["api"] = "one".into();
        });
        assert!(matches!(store.verify(&bad, "v"), Err(Error::Format(_))));
    }

    /// Compressible files (source, bytecode, source map, assets) are stored
    /// with per-file zstd compression, while tiny/incompressible files stay
    /// raw. Verification, source map extraction, bytecode fallback and
    /// re-signing all round-trip cleanly.
    #[test]
    fn zstd_compressed_files_round_trip() {
        let (key, cert, store) = signer();
        let (platform, platform_cert, platform_store) = signer();
        let source = "export function main() { return 'hello world'; }\n".repeat(128);
        let bytecode = vec![0x42u8; 4096];
        let map = r#"{"version":3,"sources":["App.tsx"],"mappings":"AAAA"}"#.repeat(64);
        let compressible_asset = vec![b'A'; 2048];
        let tiny_asset = vec![1u8, 2, 3];

        let pkg_contents = Contents::new(
            App {
                id: "com.example.demo".into(),
                name: "Demo".into(),
                version: "1.0.0".into(),
                build: 1,
            },
            source.clone(),
        )
        .bytecode(bytecode.clone(), "bc-1")
        .source_map(map.clone())
        .asset("text/readme.txt", compressible_asset.clone())
        .asset("tiny.bin", tiny_asset.clone());

        let bytes = build(&pkg_contents, &key, &cert).unwrap();
        let raw_total =
            source.len() + bytecode.len() + map.len() + compressible_asset.len() + tiny_asset.len();
        assert!(
            bytes.len() < raw_total / 2,
            "expected compressed package ({} B) to be well under raw size ({raw_total} B)",
            bytes.len()
        );

        let json = header_json(&bytes);
        assert_eq!(json["compression"], "zstd");
        assert_eq!(json["critical"], serde_json::json!(["compression"]));
        assert_eq!(json["files"][0]["compression"], "zstd");
        assert_eq!(json["files"][1]["compression"], "zstd");
        assert_eq!(json["files"][2]["compression"], "zstd");
        assert_eq!(json["files"][3]["compression"], "zstd");
        assert!(json["files"][4].get("compression").is_none());

        let verified = store.verify(&bytes, "bc-1").unwrap();
        assert_eq!(verified.source, source);
        assert_eq!(verified.bytecode(), Some(bytecode.as_slice()));
        assert_eq!(verified.source_map.as_deref(), Some(map.as_str()));
        assert_eq!(
            verified.assets,
            [
                ("text/readme.txt".to_owned(), compressible_asset),
                ("tiny.bin".to_owned(), tiny_asset),
            ]
        );
        assert!(verified.ignored.is_empty(), "{:?}", verified.ignored);

        // Bytecode compiled for another runtime still falls back to compressed source.
        let fallback = store.verify(&bytes, "bc-other").unwrap();
        assert!(fallback.bytecode().is_none());
        assert_eq!(fallback.source, source);

        // Standalone source_map() decompresses too.
        assert_eq!(source_map(&bytes).unwrap().as_deref(), Some(map.as_str()));

        // Resigning keeps compression + critical intact and verifies under the new root.
        let resigned = resign(&bytes, &platform, &platform_cert).unwrap();
        let resigned_json = header_json(&resigned);
        assert_eq!(resigned_json["compression"], "zstd");
        assert_eq!(
            resigned_json["critical"],
            serde_json::json!(["compression"])
        );
        let verified = platform_store.verify(&resigned, "bc-1").unwrap();
        assert_eq!(verified.source, source);
        assert_eq!(verified.bytecode(), Some(bytecode.as_slice()));
    }

    /// An old-style reader that does not know `compression` sees it in
    /// `unknown` and refuses the package via `critical` before reading files.
    #[test]
    fn old_style_reader_refuses_compressed_package_via_critical() {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct OldHeader {
            #[serde(default)]
            critical: Vec<String>,
            #[serde(flatten)]
            unknown: BTreeMap<String, serde_json::Value>,
        }

        let (key, cert, store) = signer();
        let source = "console.log('repeat');\n".repeat(64);
        let pkg = Contents::new(
            App {
                id: "com.example.demo".into(),
                name: "Demo".into(),
                version: "1.0.0".into(),
                build: 1,
            },
            source,
        )
        .bytecode(vec![7u8; 1024], "bc-1");
        let bytes = build(&pkg, &key, &cert).unwrap();

        let len = u32::from_le_bytes(bytes[8..PREFIX].try_into().unwrap()) as usize;
        let old: OldHeader = serde_json::from_slice(&bytes[PREFIX..PREFIX + len]).unwrap();
        let refused = old
            .critical
            .iter()
            .find(|f| old.unknown.contains_key(f.as_str()));
        assert_eq!(refused.map(String::as_str), Some("compression"));

        // This runtime also refuses a future codec declared in header.compression.
        let future = newer(&pkg, &key, &cert, |header, _| {
            header["compression"] = "lz4".into();
        });
        assert!(
            matches!(store.verify(&future, "bc-1"), Err(Error::Format(m)) if m.contains("lz4"))
        );
    }

    /// A corrupted zstd payload is refused cleanly with `Error::Format`.
    #[test]
    fn corrupted_zstd_payload_is_refused() {
        let (key, cert, store) = signer();
        let forged = newer(
            &contents("com.example.demo"),
            &key,
            &cert,
            |header, data| {
                let garbage = b"not a valid zstd frame";
                data.clear();
                data.extend_from_slice(garbage);
                header["compression"] = "zstd".into();
                header["critical"] = serde_json::json!(["compression"]);
                header["files"][0]["compression"] = "zstd".into();
                header["files"][0]["size"] = garbage.len().into();
                header["files"][0]["sha256"] = hex(&Sha256::digest(garbage)).into();
            },
        );
        assert!(matches!(store.verify(&forged, "v"), Err(Error::Format(_))));
    }

    /// Packages explicitly targeting a `minRuntime` older than
    /// `COMPRESSION_MIN_RUNTIME` stay uncompressed so older runtimes can run them.
    #[test]
    fn older_min_runtime_stays_uncompressed() {
        let (key, cert, store) = signer();
        let source = "console.log('compat');\n".repeat(64);
        let pkg = Contents::new(
            App {
                id: "com.example.demo".into(),
                name: "Demo".into(),
                version: "1.0.0".into(),
                build: 1,
            },
            source.clone(),
        )
        .bytecode(vec![5u8; 1024], "bc-1")
        .min_runtime("0.8.0");

        let bytes = build(&pkg, &key, &cert).unwrap();
        let json = header_json(&bytes);
        assert_eq!(json["minRuntime"], "0.8.0");
        assert!(json.get("compression").is_none());
        assert!(json.get("critical").is_none());
        assert!(json["files"][0].get("compression").is_none());
        assert!(json["files"][1].get("compression").is_none());

        let verified = store.verify(&bytes, "bc-1").unwrap();
        assert_eq!(verified.source, source);
        assert_eq!(verified.bytecode(), Some(&[5u8; 1024][..]));
    }

    /// Extensions and compression both appear in `critical` and round-trip together.
    #[test]
    fn extension_and_compression_combine_in_critical() {
        let (key, cert, store) = signer();
        let source = "export const ext = true;\n".repeat(64);
        let pkg = Contents::new(
            App {
                id: "com.example.app.tools".into(),
                name: "Tools".into(),
                version: "1.0.0".into(),
                build: 1,
            },
            source.clone(),
        )
        .extension(Extension::new("com.example.app", ApiVersion::new(1, 2)));

        let bytes = build(&pkg, &key, &cert).unwrap();
        let json = header_json(&bytes);
        assert_eq!(
            json["critical"],
            serde_json::json!(["extension", "compression"])
        );
        assert_eq!(json["compression"], "zstd");
        let verified = store.verify(&bytes, "v").unwrap();
        assert_eq!(verified.source, source);
        assert_eq!(
            verified.extension,
            Some(Extension::new("com.example.app", ApiVersion::new(1, 2)))
        );
    }
}
