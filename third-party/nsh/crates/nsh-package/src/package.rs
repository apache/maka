//! `.nshpkg`: building and verifying packages.

use std::{
    borrow::Cow,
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
/// The first format: the files' bytes as they are. Runtimes before
/// [`FORMAT_2_MIN_RUNTIME`] read only this one.
const FORMAT_1: u16 = 1;
/// The format whose payload may be stored compressed ([`FLAG_ZSTD`]).
const FORMAT_2: u16 = 2;
/// Format 2's flag: the payload is stored as one zstd frame.
const FLAG_ZSTD: u16 = 1;
const PREFIX: usize = 12;
const SIGNATURE: usize = 64;
const MAX_HEADER: usize = 16 << 20;
/// What format 1's signature is over.
const PACKAGE_1: &str = "nsh-package-v1";
/// What format 2's signature is over: a context of its own, so a signature
/// of one format never verifies as the other's.
const PACKAGE_2: &str = "nsh-package-v2";
/// The first release that reads format 2. Packages whose minimum runtime
/// is older are written in format 1, which every runtime reads.
const FORMAT_2_MIN_RUNTIME: &str = "0.11.0";
/// The zstd level packages are compressed at: they are built once and
/// downloaded many times, and decompressing is as fast at any level.
const ZSTD_LEVEL: i32 = 19;
/// The largest zstd window (as a power of two, 8 MiB) packages are
/// compressed with and devices decompress with before a package's
/// signature is checked: what level 19 uses, written explicitly so a
/// frame never needs more.
const ZSTD_WINDOW_LOG: u32 = 23;
/// The magic number every standard zstd frame starts with (RFC 8878):
/// legacy and skippable frames, which have others, are refused.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// The most a compressed payload may decompress to. A package is read
/// whole, so a larger payload is written uncompressed.
const MAX_PAYLOAD: usize = 512 << 20;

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
    /// Fields of a newer runtime, which may change what the bytes are.
    #[serde(flatten, skip_serializing)]
    unknown: BTreeMap<String, serde_json::Value>,
}

impl FileEntry {
    /// What the file is, if this runtime knows how to read it: a newer
    /// kind, or a field that may change what its bytes are, leaves it
    /// unused (it is still hashed).
    fn known_kind(&self) -> Option<FileKind> {
        self.kind.filter(|_| self.unknown.is_empty())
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
    let format = format_for(
        contents
            .min_runtime
            .as_deref()
            .unwrap_or(crate::RUNTIME_VERSION),
    );
    build_as(contents, key, certificate, format)
}

/// [`build`] in format 2 whatever the minimum runtime: for tests of
/// runtimes whose version predates format 2 in number only (between
/// releases), which read it but whose `build` does not write it yet. For
/// tests only: never publish what it writes, as runtimes its minimum
/// runtime admits may not read it. It goes once the version reaches
/// 0.11.0, when [`build`] writes format 2 itself.
#[doc(hidden)]
pub fn build_format_2(
    contents: &Contents,
    key: &SecretKey,
    certificate: &Certificate,
) -> Result<Vec<u8>, Error> {
    build_as(contents, key, certificate, FORMAT_2)
}

/// [`build`] in `format`.
fn build_as(
    contents: &Contents,
    key: &SecretKey,
    certificate: &Certificate,
    format: u16,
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
    assemble_as(contents, key, certificate, created_at, format)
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
/// which the tool that built the package knew; so does the encoding: a
/// compressed package stays compressed, its payload as it was. The package
/// must be intact: signed by its own certificate's key, its file table
/// covering the data and each file matching its hash. Whether a root trusts
/// that certificate is not checked: the new signer vouches for the package
/// from now on, its bytecode included.
pub fn resign(bytes: &[u8], key: &SecretKey, certificate: &Certificate) -> Result<Vec<u8>, Error> {
    let (package, payload, _) = self_signed(bytes)?;
    let header = &package.header;
    check_tiling(header, payload.len())?;
    check_assets(&header.files)?;
    for file in &header.files {
        file_data(&payload, file)?;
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
    let mut json: serde_json::Value = serde_json::from_slice(package.header_json)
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
    let signed = signed_message(package.format, package.raw_flags(), &json, &payload);
    let signature = key.sign_digest(package.context(), &signed.finalize().into());
    // The format and flags as they were, and the payload as stored.
    Ok(write(
        package.format,
        package.flags,
        &json,
        package.stored,
        &signature,
    ))
}

/// A package's identity: the SHA-256 (hex) of its raw encoding, the one
/// [`VerifiedPackage::sha256`] and revocation lists name. A compressed
/// package and its raw encoding have the same identity; a package that is
/// not compressed has the SHA-256 of its file. The package's own signature
/// is checked (as [`verify_signature`]), not its certificate: it does not
/// stand for [`crate::TrustStore::verify`].
pub fn identity(bytes: &[u8]) -> Result<String, Error> {
    let package = Stored::read(bytes)?;
    let signed = package.verify(&package.header.certificate.claimed_key()?)?;
    Ok(identity_of(signed, package.signature))
}

/// A package in its raw encoding: the files' bytes as they are. A
/// compressed package's signature, header and identity stay; a package that
/// is not compressed is returned as it is. Its own signature is checked
/// first (as [`verify_signature`]), not its certificate, so the size it
/// decompresses to is the one its own signer declared: on a device, call it
/// on packages [`crate::TrustStore::verify`] accepted.
pub fn decompress(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let (package, payload, _) = self_signed(bytes)?;
    if !package.compressed() {
        return Ok(bytes.to_vec());
    }
    Ok(write(
        package.format,
        package.raw_flags(),
        package.header_json,
        &payload,
        package.signature,
    ))
}

/// The size of a package's raw encoding, the one [`decompress`] returns
/// and [`identity`] is the SHA-256 of, read from its container and header
/// only: nothing is decompressed and its signature is not checked. For a
/// compressed package it is the size its signer declared, which
/// [`decompress`] holds the payload to once the signature checks out; a
/// package that is not compressed is its file's size.
pub fn raw_size(bytes: &[u8]) -> Result<u64, Error> {
    let package = Stored::read(bytes)?;
    if !package.compressed() {
        return Ok(bytes.len() as u64);
    }
    let files = package.declared_size()? as u64;
    Ok((PREFIX + package.header_json.len() + SIGNATURE) as u64 + files)
}

/// A package with its files' bytes compressed: what [`build`] writes, from
/// either encoding. The signature, header and identity stay; a compressed
/// package is returned as it is. Its own signature is checked first (as
/// [`verify_signature`]), not its certificate: it does not stand for
/// [`crate::TrustStore::verify`]. A package for runtimes that
/// read only uncompressed packages (built for a minimum runtime before the
/// format that compresses) cannot be compressed without signing it again,
/// and is refused, as is a payload larger than a device decompresses.
pub fn compress(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let (package, payload, _) = self_signed(bytes)?;
    if package.compressed() {
        return Ok(bytes.to_vec());
    }
    if package.format == FORMAT_1 {
        return Err(Error::Format(format!(
            "the package is for runtimes before {FORMAT_2_MIN_RUNTIME}, which read no compressed packages"
        )));
    }
    if payload.len() > MAX_PAYLOAD {
        return Err(Error::Format(format!(
            "its files are {} bytes, more than a compressed package holds ({MAX_PAYLOAD})",
            payload.len()
        )));
    }
    Ok(write(
        package.format,
        FLAG_ZSTD,
        package.header_json,
        &zstd_frame(&payload)?,
        package.signature,
    ))
}

/// One zstd frame of `payload`, recording its size, with a window devices
/// decompress ([`ZSTD_WINDOW_LOG`]).
fn zstd_frame(payload: &[u8]) -> Result<Vec<u8>, Error> {
    let mut zstd =
        zstd::bulk::Compressor::new(ZSTD_LEVEL).map_err(|e| Error::Format(format!("zstd: {e}")))?;
    zstd.set_parameter(zstd::zstd_safe::CParameter::WindowLog(ZSTD_WINDOW_LOG))
        .and_then(|()| zstd.compress(payload))
        .map_err(|e| Error::Format(format!("zstd: {e}")))
}

/// The SHA-256 of a package's signed message, so far: its raw encoding up
/// to the signature, with `payload` the files' bytes as they are.
fn signed_message(format: u16, raw_flags: u16, header: &[u8], payload: &[u8]) -> Sha256 {
    let mut hash = Sha256::new();
    hash.update(MAGIC);
    hash.update(format.to_le_bytes());
    hash.update(raw_flags.to_le_bytes());
    hash.update((header.len() as u32).to_le_bytes());
    hash.update(header);
    hash.update(payload);
    hash
}

/// The identity of a package from its signed message's SHA-256 so far: the
/// SHA-256 of its raw encoding, the signature included.
fn identity_of(signed: Sha256, signature: &[u8]) -> String {
    hex(&signed.chain_update(signature).finalize())
}

/// The bytes of a package.
fn write(format: u16, flags: u16, header: &[u8], payload: &[u8], signature: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PREFIX + header.len() + payload.len() + SIGNATURE);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&format.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(header);
    out.extend_from_slice(payload);
    out.extend_from_slice(signature);
    out
}

/// The format of a package for runtimes from `min_runtime` on: format 1,
/// which every runtime reads, unless they all read format 2.
fn format_for(min_runtime: &str) -> u16 {
    if crate::version_at_least(min_runtime, FORMAT_2_MIN_RUNTIME) {
        FORMAT_2
    } else {
        FORMAT_1
    }
}

/// The package bytes, signed by `key`, without checking the certificate.
#[cfg(test)]
fn assemble(
    contents: &Contents,
    key: &SecretKey,
    certificate: &Certificate,
    created_at: u64,
) -> Result<Vec<u8>, Error> {
    let min_runtime = contents
        .min_runtime
        .as_deref()
        .unwrap_or(crate::RUNTIME_VERSION);
    assemble_as(
        contents,
        key,
        certificate,
        created_at,
        format_for(min_runtime),
    )
}

/// [`assemble`] in `format`.
fn assemble_as(
    contents: &Contents,
    key: &SecretKey,
    certificate: &Certificate,
    created_at: u64,
    format: u16,
) -> Result<Vec<u8>, Error> {
    let min_runtime = contents
        .min_runtime
        .clone()
        .unwrap_or_else(|| crate::RUNTIME_VERSION.to_owned());
    let mut files = Vec::new();
    let mut payload = Vec::new();
    let mut add = |path: String, kind: FileKind, bytes: &[u8]| {
        files.push(FileEntry {
            path,
            kind: Some(kind),
            offset: payload.len() as u64,
            size: bytes.len() as u64,
            sha256: hex(&Sha256::digest(bytes)),
            unknown: BTreeMap::new(),
        });
        payload.extend_from_slice(bytes);
    };
    add(
        "bundle.js".into(),
        FileKind::Source,
        contents.source.as_bytes(),
    );
    let mut bytecode_version = String::new();
    if let Some((bytecode, version)) = &contents.bytecode {
        add("bundle.nshc".into(), FileKind::Bytecode, bytecode);
        bytecode_version = version.clone();
    }
    if let Some(map) = &contents.source_map {
        add("bundle.js.map".into(), FileKind::SourceMap, map.as_bytes());
    }
    for (path, bytes) in &contents.assets {
        add(path.clone(), FileKind::Asset, bytes);
    }
    check_assets(&files)?;
    let header = Header {
        app: contents.app.clone(),
        capabilities: contents.capabilities.clone(),
        bytecode_version,
        min_runtime,
        created_at,
        certificate: certificate.clone(),
        files,
        extension: contents.extension.clone(),
        requires: contents.requires.clone(),
        parts: contents.parts.clone(),
        critical: contents
            .extension
            .iter()
            .map(|_| EXTENSION.to_owned())
            .collect(),
        unknown: BTreeMap::new(),
    };
    let header = serde_json::to_vec(&header).expect("serializable");
    let context = if format == FORMAT_1 {
        PACKAGE_1
    } else {
        PACKAGE_2
    };
    let signed = signed_message(format, 0, &header, &payload);
    let signature = key.sign_digest(context, &signed.finalize().into());
    // Compressed when that makes it smaller and devices decompress it.
    if format == FORMAT_2 && payload.len() <= MAX_PAYLOAD {
        let frame = zstd_frame(&payload)?;
        if frame.len() < payload.len() {
            return Ok(write(format, FLAG_ZSTD, &header, &frame, &signature));
        }
    }
    Ok(write(format, 0, &header, &payload, &signature))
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
    /// Its identity for revocation ([`identity`]): the SHA-256 (hex) of its
    /// raw encoding, the same whether it was stored compressed or not.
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
    /// Its raw encoding, when it was stored compressed.
    raw: Option<Vec<u8>>,
}

impl VerifiedPackage {
    /// The bundle's bytecode, compiled for this runtime: safe to load, as
    /// its signature and hash were verified.
    pub fn bytecode(&self) -> Option<&[u8]> {
        self.bytecode.as_deref()
    }

    /// Its raw encoding ([`crate::decompress`]) when the bytes verified had
    /// its payload compressed, taken out of it; `None` when they were its
    /// raw encoding already. What a device installs, so that verifying the
    /// package again costs a hash and nothing to decompress, and without
    /// verifying or decompressing it a second time to get there.
    pub fn take_raw_encoding(&mut self) -> Option<Vec<u8>> {
        self.raw.take()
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
    /// The package's identity ([`identity`], hex).
    pub sha256: String,
    /// The release key's id.
    pub key_id: String,
}

/// A package as stored, split into its parts. Nothing in it is believed
/// before its signature checks out.
struct Stored<'a> {
    format: u16,
    flags: u16,
    header: Header,
    /// The header's JSON, as signed.
    header_json: &'a [u8],
    /// The payload as stored: the files' bytes, or one zstd frame of them.
    stored: &'a [u8],
    signature: &'a [u8],
}

impl<'a> Stored<'a> {
    /// Reads the parts of `bytes` and its header (unverified).
    fn read(bytes: &'a [u8]) -> Result<Stored<'a>, Error> {
        if bytes.len() < PREFIX + SIGNATURE || &bytes[..4] != MAGIC {
            return Err(Error::Format("bad magic".into()));
        }
        let format = u16::from_le_bytes([bytes[4], bytes[5]]);
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        match format {
            // Format 1 has no flags: they were never read, and are signed.
            FORMAT_1 => {}
            // A flag this runtime does not know may change what the bytes
            // are.
            FORMAT_2 if flags & !FLAG_ZSTD == 0 => {}
            FORMAT_2 => {
                return Err(Error::Format(format!(
                    "flags {flags:#x}, this runtime knows {FLAG_ZSTD:#x}"
                )));
            }
            _ => {
                return Err(Error::Format(format!(
                    "format {format}, this runtime reads {FORMAT_1} and {FORMAT_2}"
                )));
            }
        }
        let len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let signed = bytes.len() - SIGNATURE;
        if len > MAX_HEADER || PREFIX + len > signed {
            return Err(Error::Format("header length out of range".into()));
        }
        let header_json = &bytes[PREFIX..PREFIX + len];
        let header: Header = serde_json::from_slice(header_json)
            .map_err(|e| Error::Format(format!("header: {e}")))?;
        Ok(Stored {
            format,
            flags,
            header,
            header_json,
            stored: &bytes[PREFIX + len..signed],
            signature: &bytes[signed..],
        })
    }

    /// Whether the payload is stored compressed.
    fn compressed(&self) -> bool {
        self.format == FORMAT_2 && self.flags & FLAG_ZSTD != 0
    }

    /// The flags of its raw encoding, which its signature is over.
    fn raw_flags(&self) -> u16 {
        match self.format {
            FORMAT_1 => self.flags,
            _ => self.flags & !FLAG_ZSTD,
        }
    }

    /// What its signature is over.
    fn context(&self) -> &'static str {
        match self.format {
            FORMAT_1 => PACKAGE_1,
            _ => PACKAGE_2,
        }
    }

    /// The size of the files' bytes, as the file table adds it up: what a
    /// compressed payload must decompress to, at most [`MAX_PAYLOAD`].
    fn declared_size(&self) -> Result<usize, Error> {
        self.header
            .files
            .iter()
            .try_fold(0u64, |size, f| size.checked_add(f.size))
            .and_then(|size| usize::try_from(size).ok())
            .filter(|&size| size <= MAX_PAYLOAD)
            .ok_or_else(|| {
                Error::Format(format!(
                    "the files add up to more than a compressed package holds ({MAX_PAYLOAD} bytes)"
                ))
            })
    }

    /// The SHA-256 of its signed message so far ([`signed_message`]). A
    /// compressed payload is not believed yet: it must be one zstd frame
    /// that decompresses to exactly [`Stored::declared_size`], within
    /// [`ZSTD_WINDOW_LOG`]. It is decompressed in a stream into the hash,
    /// never held, so an unsigned file makes a device allocate no more
    /// than the window, whatever size it declares.
    fn signed(&self) -> Result<Sha256, Error> {
        let mut hash = signed_message(
            self.format,
            self.raw_flags(),
            self.header_json,
            if self.compressed() { &[] } else { self.stored },
        );
        if !self.compressed() {
            return Ok(hash);
        }
        let size = self.declared_size()?;
        check_frame(self.stored, size)?;
        let malformed = |e: std::io::Error| Error::Format(format!("the payload: {e}"));
        let mut zstd = zstd::stream::read::Decoder::with_buffer(self.stored)
            .map_err(malformed)?
            .single_frame();
        zstd.window_log_max(ZSTD_WINDOW_LOG).map_err(malformed)?;
        let mut chunk = vec![0; 128 << 10];
        let mut decompressed = 0;
        loop {
            let read = match zstd.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(malformed(e)),
            };
            decompressed += read;
            if decompressed > size {
                break;
            }
            hash.update(&chunk[..read]);
        }
        if decompressed != size {
            return Err(Error::Format(
                "the payload does not decompress to the file table's size".into(),
            ));
        }
        Ok(hash)
    }

    /// Checks its signature by `key`: [`Stored::signed`], verified.
    fn verify(&self, key: &PublicKey) -> Result<Sha256, Error> {
        let signed = self.signed()?;
        if !key.verify_digest(
            self.context(),
            &signed.clone().finalize().into(),
            self.signature,
        ) {
            return Err(Error::BadSignature);
        }
        Ok(signed)
    }

    /// The files' bytes: the payload, decompressed when it is stored
    /// compressed. Only for a package whose signature verified
    /// ([`Stored::verify`]): the size it decompresses to is then signed,
    /// and is allocated at once.
    fn payload(&self) -> Result<Cow<'a, [u8]>, Error> {
        if !self.compressed() {
            return Ok(Cow::Borrowed(self.stored));
        }
        let size = self.declared_size()?;
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(size)
            .map_err(|e| Error::Format(format!("the payload: {e}")))?;
        // In one pass into the bytes reserved.
        zstd::bulk::Decompressor::new()
            .and_then(|mut zstd| zstd.decompress_to_buffer(self.stored, &mut payload))
            .map_err(|e| Error::Format(format!("the payload: {e}")))?;
        if payload.len() != size {
            return Err(Error::Format(
                "the payload does not decompress to the file table's size".into(),
            ));
        }
        Ok(Cow::Owned(payload))
    }
}

/// Checks that `frame`, a compressed payload not believed yet, is what a
/// device decompresses before the signature is checked: one standard zstd
/// frame, nothing after it, whose header records `size` as its content
/// size and a window of at most [`ZSTD_WINDOW_LOG`]. Cheap: only its
/// header and block headers are read.
fn check_frame(frame: &[u8], size: usize) -> Result<(), Error> {
    if !frame.starts_with(&ZSTD_MAGIC) {
        return Err(Error::Format("the payload is not a zstd frame".into()));
    }
    let content = match zstd::zstd_safe::get_frame_content_size(frame) {
        Ok(Some(content)) => content,
        _ => {
            return Err(Error::Format(
                "the payload's frame does not record its size".into(),
            ));
        }
    };
    if content != size as u64 {
        return Err(Error::Format(
            "the payload's frame records another size than the file table".into(),
        ));
    }
    // The frame header descriptor (RFC 8878 3.1.1.1.1): a single-segment
    // frame's window is its content; others have a window descriptor.
    let descriptor = frame[4];
    let window = if descriptor & 0x20 != 0 {
        content
    } else {
        let byte = frame[5];
        let base = 1u64 << (10 + u32::from(byte >> 3));
        base + base / 8 * u64::from(byte & 7)
    };
    if window > 1 << ZSTD_WINDOW_LOG {
        return Err(Error::Format(format!(
            "the payload's frame needs a window of {window} bytes, more than {}",
            1u64 << ZSTD_WINDOW_LOG
        )));
    }
    let one_frame =
        zstd::zstd_safe::find_frame_compressed_size(frame).is_ok_and(|len| len == frame.len());
    if !one_frame {
        return Err(Error::Format("the payload is not one zstd frame".into()));
    }
    Ok(())
}

/// Checks only the package signature against its own certificate's key —
/// for `nsh verify` without a root. Returns the header.
pub fn verify_signature(bytes: &[u8]) -> Result<Header, Error> {
    let package = Stored::read(bytes)?;
    package.verify(&package.header.certificate.claimed_key()?)?;
    Ok(package.header)
}

/// [`verify_signature`], with the files' bytes (decompressed) and the
/// SHA-256 of the signed message, which [`identity_of`] completes.
fn self_signed(bytes: &[u8]) -> Result<(Stored<'_>, Cow<'_, [u8]>, Sha256), Error> {
    let package = Stored::read(bytes)?;
    let signed = package.verify(&package.header.certificate.claimed_key()?)?;
    let payload = package.payload()?;
    Ok((package, payload, signed))
}

/// The source map in a package, checked against its hash, after checking
/// only the package signature against its own certificate's key (as
/// [`verify_signature`]): for tools that map the stacks of errors a package
/// reported to the app's sources (`nsh symbolicate`).
pub fn source_map(bytes: &[u8]) -> Result<Option<String>, Error> {
    let (package, payload, _) = self_signed(bytes)?;
    let Some(file) = package
        .header
        .files
        .iter()
        .find(|f| f.known_kind() == Some(FileKind::SourceMap))
    else {
        return Ok(None);
    };
    let data = file_data(&payload, file)?;
    String::from_utf8(data.to_vec())
        .map(Some)
        .map_err(|_| Error::Format("the source map is not UTF-8".into()))
}

/// Checks that the files tile the payload (of `size` bytes) exactly:
/// nothing unaccounted for.
fn check_tiling(header: &Header, size: usize) -> Result<(), Error> {
    // Each file starts where the one before it ends.
    let total = header.files.iter().try_fold(0u64, |end, f| {
        Some(end)
            .filter(|&end| f.offset == end)?
            .checked_add(f.size)
    });
    if total != Some(size as u64) {
        return Err(Error::Format(
            "the file table does not match the data".into(),
        ));
    }
    Ok(())
}

/// The bytes of `file` in the files' bytes `payload`, checked against its
/// hash.
fn file_data<'a>(payload: &'a [u8], file: &FileEntry) -> Result<&'a [u8], Error> {
    let data = usize::try_from(file.offset)
        .ok()
        .zip(usize::try_from(file.size).ok())
        .and_then(|(begin, size)| payload.get(begin..begin.checked_add(size)?))
        .ok_or_else(|| Error::Format(format!("file `{}` out of range", file.path)))?;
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
    let package = Stored::read(bytes)?;
    let header = &package.header;
    // The certificate first: it says which key may have signed.
    let certified = header.certificate.open(roots)?;
    let key_id = certified.key.id();
    if revoked_keys.contains(&key_id) {
        return Err(Error::Revoked(format!("release key {key_id}")));
    }
    let signed = package.verify(&certified.key)?;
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
    check_app_id(&header.app.id)?;
    certified.covers(&header.app.id, header.created_at)?;
    if !crate::version_at_least(crate::RUNTIME_VERSION, &header.min_runtime) {
        return Err(Error::RuntimeTooOld {
            needs: header.min_runtime.clone(),
            runtime: crate::RUNTIME_VERSION.to_owned(),
        });
    }
    let payload = package.payload()?;
    check_tiling(header, payload.len())?;
    check_assets(&header.files)?;
    let mut verified = VerifiedPackage {
        app: header.app.clone(),
        capabilities: header.capabilities.clone(),
        source: String::new(),
        bytecode: None,
        source_map: None,
        assets: Vec::new(),
        sha256: identity_of(signed, package.signature),
        key_id,
        created_at: header.created_at,
        extension: header.extension.clone(),
        requirements: header.requirements(),
        ignored: header
            .unknown
            .keys()
            .map(|field| format!("header field `{field}`"))
            .collect(),
        raw: None,
    };
    let mut seen_source = false;
    for file in &header.files {
        let data = file_data(&payload, file)?;
        let Some(kind) = file.known_kind() else {
            verified.ignored.push(format!("file `{}`", file.path));
            continue;
        };
        match kind {
            FileKind::Source => {
                verified.source = String::from_utf8(data.to_vec())
                    .map_err(|_| Error::Format("source is not UTF-8".into()))?;
                seen_source = true;
            }
            FileKind::Bytecode if header.bytecode_version == bytecode_version => {
                verified.bytecode = Some(data.to_vec());
            }
            // Compiled for another runtime: the source runs instead.
            FileKind::Bytecode => {}
            FileKind::SourceMap => verified.source_map = String::from_utf8(data.to_vec()).ok(),
            FileKind::Asset => verified.assets.push((file.path.clone(), data.to_vec())),
        }
    }
    if !seen_source {
        return Err(Error::Format("no bundle source".into()));
    }
    if let Cow::Owned(payload) = payload {
        verified.raw = Some(write(
            package.format,
            package.raw_flags(),
            package.header_json,
            &payload,
            package.signature,
        ));
    }
    Ok(verified)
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

    /// `contents` as a newer signer would package it, in format 2's raw
    /// encoding: the header (and the files' bytes) edited, then signed
    /// again.
    fn newer(
        contents: &Contents,
        key: &SecretKey,
        cert: &Certificate,
        edit: impl FnOnce(&mut serde_json::Value, &mut Vec<u8>),
    ) -> Vec<u8> {
        newer_in(FORMAT_2, contents, key, cert, edit)
    }

    /// [`newer`] in `format`.
    fn newer_in(
        format: u16,
        contents: &Contents,
        key: &SecretKey,
        cert: &Certificate,
        edit: impl FnOnce(&mut serde_json::Value, &mut Vec<u8>),
    ) -> Vec<u8> {
        let bytes = decompress(&assemble_as(contents, key, cert, 150, format).unwrap()).unwrap();
        let package = Stored::read(&bytes).unwrap();
        let mut header = serde_json::from_slice(package.header_json).unwrap();
        let mut data = package.stored.to_vec();
        edit(&mut header, &mut data);
        let header = serde_json::to_vec(&header).unwrap();
        let signed = signed_message(package.format, package.flags, &header, &data);
        let signature = key.sign_digest(package.context(), &signed.finalize().into());
        write(package.format, package.flags, &header, &data, &signature)
    }

    /// A package of `contents` in format 2, as `build` writes it for runtimes
    /// that read it all. (This runtime may be one before
    /// [`FORMAT_2_MIN_RUNTIME`] in its version only: `build` writes format 2
    /// only for a minimum runtime that is at least that, and refuses one
    /// newer than this runtime.)
    fn build_2(contents: &Contents, key: &SecretKey, cert: &Certificate) -> Vec<u8> {
        assemble_as(contents, key, cert, crate::now(), FORMAT_2).unwrap()
    }

    /// `bytes` with its stored payload replaced by `payload`, its
    /// signature kept.
    fn with_payload(bytes: &[u8], payload: &[u8]) -> Vec<u8> {
        let package = Stored::read(bytes).unwrap();
        write(
            package.format,
            package.flags,
            package.header_json,
            payload,
            package.signature,
        )
    }

    /// The format and flags of `bytes`.
    fn encoding(bytes: &[u8]) -> (u16, u16) {
        let package = Stored::read(bytes).unwrap();
        (package.format, package.flags)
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
        let header = Stored::read(&bytes).unwrap().header;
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
        // As written by signers of either format.
        for format in [FORMAT_1, FORMAT_2] {
            let (key, cert, store) = signer();
            let extra = [7u8; 4];
            let bytes = newer_in(
                format,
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
            let bad = newer_in(
                format,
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
            assert!(
                matches!(store.verify(&bad, "v"), Err(Error::Integrity(p)) if p == "extra.bin")
            );
        }
    }

    /// A file with a field this runtime does not know is not used: its
    /// bytes may not be what the kind says (compressed bytecode would be
    /// memory corruption).
    #[test]
    fn files_with_unknown_fields_are_not_used() {
        // As written by signers of either format.
        for format in [FORMAT_1, FORMAT_2] {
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
            let bytes = newer_in(format, &with_bytecode, &key, &cert, |header, _| {
                header["files"][1]["encoding"] = "custom".into();
            });
            let package = store.verify(&bytes, "v").unwrap();
            assert!(package.bytecode().is_none());
            assert_eq!(package.source, "1");
            assert_eq!(package.ignored, ["file `bundle.nshc`"]);
        }
    }

    /// A package's raw size is read from its container and header, whatever
    /// its files are: one of a newer runtime's kind included.
    #[test]
    fn the_raw_size_is_read_from_the_header() {
        let (key, cert, _) = signer();
        let with_bytecode = Contents {
            bytecode: Some((vec![1, 2, 3], "v".into())),
            ..contents("com.example.demo")
        };
        for format in [FORMAT_1, FORMAT_2] {
            let raw = newer_in(format, &with_bytecode, &key, &cert, |header, _| {
                header["files"][1]["kind"] = "newerKind".into();
            });
            let mut encodings = vec![raw.clone()];
            if format == FORMAT_2 {
                encodings.push(compress(&raw).unwrap());
            }
            for bytes in encodings {
                assert_eq!(raw_size(&bytes).unwrap(), raw.len() as u64);
                assert_eq!(decompress(&bytes).unwrap(), raw);
            }
        }
        assert!(raw_size(b"NSHP not a package").is_err());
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
        // As written by signers of either format.
        for format in [FORMAT_1, FORMAT_2] {
            let (key, cert, store) = signer();
            let bytes = newer_in(
                format,
                &contents("com.example.demo"),
                &key,
                &cert,
                |header, _| {
                    header["expiresAt"] = 1.into();
                    header["critical"] = serde_json::json!(["expiresAt"]);
                },
            );
            assert!(
                matches!(store.verify(&bytes, "v"), Err(Error::Format(m)) if m.contains("`expiresAt`"))
            );
            // Fields it knows are understood.
            let bytes = newer_in(
                format,
                &contents("com.example.demo"),
                &key,
                &cert,
                |header, _| {
                    header["critical"] = serde_json::json!(["minRuntime"]);
                },
            );
            assert!(store.verify(&bytes, "v").is_ok());
        }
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

    /// A package whose files compress well, with every kind of file.
    fn compressible() -> Contents {
        let mut contents = contents("com.example.demo");
        contents.source = "export function main() { return 'hello world'; }\n".repeat(128);
        contents
            .bytecode(vec![0x42; 4096], "bc-1")
            .source_map(r#"{"version":3,"sources":["App.tsx"],"mappings":"AAAA"}"#.repeat(64))
            .asset("text/readme.txt", vec![b'A'; 2048])
            .asset("tiny.bin", vec![1, 2, 3])
    }

    /// A package is written compressed, and its raw encoding verifies as
    /// it does, with the same identity: the signature is over the content,
    /// not over how it is stored. Converting either way keeps it valid.
    #[test]
    fn both_encodings_verify_with_one_identity() {
        let (key, cert, store) = signer();
        let contents = compressible();
        let compressed = build_2(&contents, &key, &cert);
        assert_eq!(encoding(&compressed), (FORMAT_2, FLAG_ZSTD));
        let raw = decompress(&compressed).unwrap();
        assert_eq!(encoding(&raw), (FORMAT_2, 0));
        assert!(compressed.len() < raw.len() / 2);
        // Compressing again gives the same bytes; converting what already
        // is in an encoding changes nothing.
        assert_eq!(compress(&raw).unwrap(), compressed);
        assert_eq!(compress(&compressed).unwrap(), compressed);
        assert_eq!(decompress(&raw).unwrap(), raw);
        // The header does not say how the payload is stored.
        assert_eq!(header_json(&compressed), header_json(&raw));
        assert!(header_json(&raw).get("compression").is_none());

        let a = store.verify(&compressed, "bc-1").unwrap();
        let b = store.verify(&raw, "bc-1").unwrap();
        assert_eq!(a.sha256, hex(&Sha256::digest(&raw)));
        assert_eq!(a.receipt(), b.receipt());
        assert_eq!(identity(&compressed).unwrap(), a.sha256);
        assert_eq!(identity(&raw).unwrap(), a.sha256);
        for verified in [a, b] {
            assert_eq!(verified.source, contents.source);
            assert_eq!(verified.bytecode(), Some(&[0x42; 4096][..]));
            assert_eq!(verified.source_map, contents.source_map);
            assert_eq!(verified.assets, contents.assets);
            assert!(verified.ignored.is_empty(), "{:?}", verified.ignored);
        }
        // Bytecode for another runtime: the source runs.
        let other = store.verify(&compressed, "bc-other").unwrap();
        assert!(other.bytecode().is_none());
        assert_eq!(other.source, contents.source);
        for bytes in [&compressed, &raw] {
            assert_eq!(source_map(bytes).unwrap(), contents.source_map);
            assert_eq!(verify_signature(bytes).unwrap().app(), &contents.app);
        }
    }

    /// Small payloads that compression would only grow are written as
    /// they are, in the same format.
    #[test]
    fn payloads_that_do_not_shrink_are_stored_as_they_are() {
        let (key, cert, store) = signer();
        let bytes = build_2(&contents("com.example.demo"), &key, &cert);
        assert_eq!(encoding(&bytes), (FORMAT_2, 0));
        let verified = store.verify(&bytes, "v").unwrap();
        assert_eq!(verified.sha256, hex(&Sha256::digest(&bytes)));
        // Compressed on request all the same, with the same identity.
        let compressed = compress(&bytes).unwrap();
        assert_eq!(encoding(&compressed), (FORMAT_2, FLAG_ZSTD));
        assert_eq!(
            store.verify(&compressed, "v").unwrap().sha256,
            verified.sha256
        );
    }

    /// A compressed payload is checked through what it decompresses to:
    /// changed content fails the signature, a frame that is not exactly one
    /// frame of exactly the file table's size is malformed.
    #[test]
    fn tampered_payloads_are_refused() {
        let (key, cert, store) = signer();
        let compressed = build_2(&compressible(), &key, &cert);
        let raw = decompress(&compressed).unwrap();
        let payload = Stored::read(&raw).unwrap().stored.to_vec();
        let frame = Stored::read(&compressed).unwrap().stored.to_vec();
        let refused = |bytes: &[u8]| {
            let verified = store.verify(bytes, "bc-1").unwrap_err();
            let own = verify_signature(bytes).unwrap_err();
            assert_eq!(identity(bytes).unwrap_err(), own);
            assert_eq!(decompress(bytes).unwrap_err(), own);
            (verified, own)
        };

        // Other content of the same size.
        let mut other = payload.clone();
        other[10] ^= 1;
        let (verified, own) = refused(&with_payload(&compressed, &zstd_frame(&other).unwrap()));
        assert_eq!((verified, own), (Error::BadSignature, Error::BadSignature));
        // A changed frame byte.
        let mut flipped = frame.clone();
        let last = flipped.len() - 10;
        flipped[last] ^= 0xff;
        assert!(matches!(
            refused(&with_payload(&compressed, &flipped)),
            (Error::Format(_) | Error::BadSignature, _)
        ));
        let malformed = [
            // More than the file table says (a bomb is no different).
            zstd_frame(&[&payload[..], b"more"].concat()).unwrap(),
            // Less.
            zstd_frame(&payload[..payload.len() - 1]).unwrap(),
            // Two frames, or something after the frame.
            [&frame[..], &zstd_frame(b"").unwrap()].concat(),
            [&frame[..], b"x"].concat(),
            // Not a frame.
            b"not a zstd frame".to_vec(),
            Vec::new(),
        ];
        for (i, payload) in malformed.iter().enumerate() {
            let (verified, own) = refused(&with_payload(&compressed, payload));
            assert!(matches!(verified, Error::Format(_)), "{i}: {verified}");
            assert!(matches!(own, Error::Format(_)), "{i}: {own}");
        }
    }

    /// A file table that adds up to more than a compressed package may
    /// hold is refused before anything is decompressed.
    #[test]
    fn payloads_past_the_bound_are_not_decompressed() {
        let (key, cert, store) = signer();
        let bomb = newer(&compressible(), &key, &cert, |header, _| {
            header["files"][1]["size"] = (MAX_PAYLOAD as u64).into();
        });
        let bomb = with_payload(&bomb, &zstd_frame(b"x").unwrap());
        let bomb = [&bomb[..6], &FLAG_ZSTD.to_le_bytes(), &bomb[8..]].concat();
        assert!(
            matches!(store.verify(&bomb, "bc-1"), Err(Error::Format(m)) if m.contains("more than"))
        );
        // Sizes that overflow are refused the same way.
        let overflow = newer(&compressible(), &key, &cert, |header, _| {
            header["files"][1]["size"] = u64::MAX.into();
        });
        let overflow = [&overflow[..6], &FLAG_ZSTD.to_le_bytes(), &overflow[8..]].concat();
        assert!(
            matches!(store.verify(&overflow, "bc-1"), Err(Error::Format(m)) if m.contains("more than"))
        );
    }

    /// Flags format 2 does not define, and formats this runtime does not
    /// read, are refused before anything else.
    #[test]
    fn unknown_flags_and_formats_are_refused() {
        let (key, cert, store) = signer();
        let bytes = build_2(&compressible(), &key, &cert);
        for flags in [2u16, 3, 0x8000] {
            let other = [&bytes[..6], &flags.to_le_bytes(), &bytes[8..]].concat();
            assert!(
                matches!(store.verify(&other, "bc-1"), Err(Error::Format(m)) if m.contains("flags")),
                "{flags}"
            );
        }
        let format_3 = [&bytes[..4], &3u16.to_le_bytes(), &bytes[6..]].concat();
        assert!(
            matches!(store.verify(&format_3, "bc-1"), Err(Error::Format(m)) if m.contains("format 3"))
        );
        // A format 2 package passed off as format 1 (or the other way
        // around) fails its signature: each format signs in a context of
        // its own, beside the version in the signed bytes.
        let raw = decompress(&bytes).unwrap();
        let as_1 = [&raw[..4], &FORMAT_1.to_le_bytes(), &raw[6..]].concat();
        assert!(matches!(
            store.verify(&as_1, "bc-1"),
            Err(Error::BadSignature)
        ));
    }

    /// Packages for runtimes before format 2 are written in format 1,
    /// uncompressed, as those runtimes read them; they are not compressed
    /// afterwards, as that would need another signature.
    #[test]
    fn packages_for_older_runtimes_are_format_1() {
        let (key, cert, store) = signer();
        let contents = compressible().min_runtime("0.8.0");
        let bytes = build(&contents, &key, &cert).unwrap();
        assert_eq!(encoding(&bytes), (FORMAT_1, 0));
        assert_eq!(header_json(&bytes)["minRuntime"], "0.8.0");
        let verified = store.verify(&bytes, "bc-1").unwrap();
        assert_eq!(verified.source, contents.source);
        assert_eq!(verified.sha256, hex(&Sha256::digest(&bytes)));
        assert_eq!(identity(&bytes).unwrap(), verified.sha256);
        assert_eq!(decompress(&bytes).unwrap(), bytes);
        assert!(matches!(compress(&bytes), Err(Error::Format(m)) if m.contains("before")));
        let resigned = resign(&bytes, &key, &cert).unwrap();
        assert_eq!(encoding(&resigned), (FORMAT_1, 0));
        assert!(store.verify(&resigned, "bc-1").is_ok());
    }

    /// A format 1 package, byte for byte as released runtimes write one
    /// (build 3 of `com.example.app`, source `1`, for runtime `999.0.0`),
    /// still passes its signature check and keeps the SHA-256 of its file
    /// as its identity.
    #[test]
    fn format_1_packages_still_verify() {
        const HEADER: &[u8] = br#"{"app":{"id":"com.example.app","name":"App","version":"1.0.3","build":3},"capabilities":null,"bytecodeVersion":"","minRuntime":"999.0.0","createdAt":1,"certificate":{"body":"eyJmb3JtYXQiOjEsImtleSI6IjZrcHNZK0tjVWdxKzlWQjdFeTdGK1pWSGRxNit2bnVTUWg3cWFSUkcwaXc9Iiwibm90QmVmb3JlIjowLCJub3RBZnRlciI6MTg0NDY3NDQwNzM3MDk1NTE2MTUsImFwcHMiOlsiKiJdfQ==","signer":"fe812c12f3ab4ce6","signature":"fCie+6w7WlVEQNHvNaOZU0UXiMBdPBmwtqmdU5L+mHmBi7t+c8hAXUJDe4VF+Lr+1udMlez0N66mg58VbbbWCg=="},"files":[{"path":"bundle.js","kind":"source","offset":0,"size":1,"sha256":"6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b"}]}"#;
        const SIGNATURE: [u8; 64] = [
            240, 115, 155, 170, 208, 73, 110, 195, 160, 191, 194, 103, 62, 119, 31, 16, 55, 29,
            241, 163, 108, 76, 39, 196, 204, 229, 90, 247, 175, 62, 27, 164, 229, 196, 39, 167, 92,
            131, 5, 18, 203, 19, 97, 43, 46, 223, 21, 11, 48, 228, 156, 152, 148, 36, 40, 226, 240,
            63, 1, 151, 148, 142, 224, 14,
        ];
        let bytes = write(FORMAT_1, 0, HEADER, b"1", &SIGNATURE);
        assert_eq!(verify_signature(&bytes).unwrap().min_runtime(), "999.0.0");
        assert_eq!(identity(&bytes).unwrap(), hex(&Sha256::digest(&bytes)));
        assert_eq!(decompress(&bytes).unwrap(), bytes);
        // Signed again, it stays format 1 and verifies under the new root.
        let (key, cert, _) = signer();
        let resigned = resign(&bytes, &key, &cert).unwrap();
        assert_eq!(encoding(&resigned), (FORMAT_1, 0));
        assert_eq!(&resigned[PREFIX..][..2], b"{\"");
        assert_eq!(&resigned[resigned.len() - SIGNATURE.len() - 1..][..1], b"1");
        assert!(verify_signature(&resigned).is_ok());
    }

    /// Signing again keeps how the payload is stored: a compressed
    /// package's frame is copied, not compressed again.
    #[test]
    fn resigning_keeps_the_encoding() {
        let (ci, ci_cert, _) = signer();
        let (key, cert, store) = signer();
        let compressed = build_2(&compressible(), &ci, &ci_cert);
        let raw = decompress(&compressed).unwrap();
        let again = resign(&compressed, &key, &cert).unwrap();
        assert_eq!(encoding(&again), (FORMAT_2, FLAG_ZSTD));
        assert_eq!(
            Stored::read(&again).unwrap().stored,
            Stored::read(&compressed).unwrap().stored
        );
        let verified = store.verify(&again, "bc-1").unwrap();
        assert_eq!(verified.source, compressible().source);
        let again_raw = resign(&raw, &key, &cert).unwrap();
        assert_eq!(encoding(&again_raw), (FORMAT_2, 0));
        assert!(store.verify(&again_raw, "bc-1").is_ok());
        // Its raw encoding is the re-signed raw package, but for the time.
        assert_eq!(decompress(&again).unwrap().len(), again_raw.len());
        // Compressed packages tampered with are not signed again.
        let mut other = Stored::read(&raw).unwrap().stored.to_vec();
        other[10] ^= 1;
        let tampered = with_payload(&compressed, &zstd_frame(&other).unwrap());
        assert!(matches!(
            resign(&tampered, &key, &cert),
            Err(Error::BadSignature)
        ));
    }

    /// Format 2 is written for packages whose minimum runtime reads it, and
    /// format 1 for older ones, as for this runtime's default.
    #[test]
    fn the_format_follows_the_minimum_runtime() {
        assert_eq!(format_for("0.8.0"), FORMAT_1);
        // Patch releases of 0.10 (from its release branch) read only format 1.
        assert_eq!(format_for("0.10.2"), FORMAT_1);
        assert_eq!(format_for("0.10.99"), FORMAT_1);
        assert_eq!(format_for("0.11.0"), FORMAT_2);
        assert_eq!(format_for("0.11.0-beta.1"), FORMAT_2);
        assert_eq!(format_for("1.0.0"), FORMAT_2);
        let (key, cert, _) = signer();
        let bytes = build(&compressible(), &key, &cert).unwrap();
        assert_eq!(encoding(&bytes).0, format_for(crate::RUNTIME_VERSION));
    }

    /// A compressed payload is decompressed within an 8 MiB window before
    /// its signature is checked: packages are written within it, and a
    /// frame that needs a larger one is refused.
    #[test]
    fn frames_needing_a_larger_window_are_refused() {
        let (key, cert, store) = signer();
        let large = compressible().asset("large.bin", vec![7; 9 << 20]);
        let compressed = build_2(&large, &key, &cert);
        assert_eq!(encoding(&compressed), (FORMAT_2, FLAG_ZSTD));
        assert!(store.verify(&compressed, "bc-1").is_ok());
        let raw = decompress(&compressed).unwrap();
        let payload = Stored::read(&raw).unwrap().stored.to_vec();
        let mut zstd = zstd::bulk::Compressor::new(1).unwrap();
        zstd.set_parameter(zstd::zstd_safe::CParameter::WindowLog(24))
            .unwrap();
        let wide = with_payload(&compressed, &zstd.compress(&payload).unwrap());
        // A frame larger than its window says how large the window is: one
        // a mantissa step past 8 MiB (2^23 + 2^20), and nothing else changed.
        let frame = Stored::read(&compressed).unwrap().stored.to_vec();
        assert_eq!((frame[4] & 0x20, frame[5]), (0, 13 << 3));
        let mut wider = frame;
        wider[5] = 13 << 3 | 1;
        let wider = with_payload(&compressed, &wider);
        for refused in [
            store.verify(&wide, "bc-1").unwrap_err(),
            verify_signature(&wide).unwrap_err(),
            store.verify(&wider, "bc-1").unwrap_err(),
            verify_signature(&wider).unwrap_err(),
        ] {
            assert!(
                matches!(&refused, Error::Format(m) if m.contains("window")),
                "{refused}"
            );
        }
    }

    /// Only one standard zstd frame that records the file table's size is
    /// decompressed: legacy and skippable frames and frames that do not
    /// record their size, or record another, are refused from their header.
    #[test]
    fn frames_are_checked_from_their_header() {
        let (key, cert, store) = signer();
        let compressed = build_2(&compressible(), &key, &cert);
        let raw = decompress(&compressed).unwrap();
        let payload = Stored::read(&raw).unwrap().stored.to_vec();
        let frame = Stored::read(&compressed).unwrap().stored.to_vec();
        let refused = |bytes: &[u8], says: &str| {
            for err in [
                store.verify(bytes, "bc-1").unwrap_err(),
                verify_signature(bytes).unwrap_err(),
            ] {
                assert!(
                    matches!(&err, Error::Format(m) if m.contains(says)),
                    "{err}"
                );
            }
        };
        // zstd 0.7's legacy magic, on an otherwise valid frame.
        let mut legacy = frame.clone();
        legacy[0] = 0x27;
        refused(&with_payload(&compressed, &legacy), "not a zstd frame");
        // No content size.
        let mut zstd = zstd::bulk::Compressor::new(19).unwrap();
        zstd.set_parameter(zstd::zstd_safe::CParameter::ContentSizeFlag(false))
            .unwrap();
        let unsized_frame = zstd.compress(&payload).unwrap();
        refused(
            &with_payload(&compressed, &unsized_frame),
            "does not record its size",
        );
        // Another size than the file table's.
        let more = zstd_frame(&[&payload[..], b"more"].concat()).unwrap();
        refused(&with_payload(&compressed, &more), "another size");
        // A skippable frame, for a package whose files are empty.
        let mut empty = contents("com.example.demo");
        empty.source = String::new();
        let empty = build_2(&empty, &key, &cert);
        assert_eq!(encoding(&empty), (FORMAT_2, 0));
        let package = Stored::read(&empty).unwrap();
        let skippable = [0x50, 0x2a, 0x4d, 0x18, 0, 0, 0, 0];
        let as_skippable = write(
            FORMAT_2,
            FLAG_ZSTD,
            package.header_json,
            &skippable,
            package.signature,
        );
        refused(&as_skippable, "not a zstd frame");
        // The empty payload as a real frame is fine.
        let as_frame = write(
            FORMAT_2,
            FLAG_ZSTD,
            package.header_json,
            &zstd_frame(&[]).unwrap(),
            package.signature,
        );
        assert!(verify_signature(&as_frame).is_ok());
    }

    /// Revoking a package's identity revokes it however it is stored.
    #[test]
    fn revoking_an_identity_refuses_both_encodings() {
        let root = SecretKey::generate().unwrap();
        let release = SecretKey::generate().unwrap();
        let cert = certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        let mut store = TrustStore::new();
        store.add_root(root.public());
        let compressed = build_2(&compressible(), &release, &cert);
        let raw = decompress(&compressed).unwrap();
        let receipt = store.verify(&raw, "bc-1").unwrap().receipt();
        store
            .update_revocations(crate::revoke(
                &root,
                1,
                &[],
                &[identity(&compressed).unwrap()],
            ))
            .unwrap();
        for bytes in [&compressed, &raw] {
            assert!(matches!(
                store.verify(bytes, "bc-1"),
                Err(Error::Revoked(_))
            ));
        }
        assert!(matches!(
            store.accept_receipt(&receipt),
            Err(Error::Revoked(_))
        ));
    }

    /// An extension's `critical` names only `extension`, compressed or not.
    #[test]
    fn compressed_extensions_name_only_extension_as_critical() {
        let (key, cert, store) = signer();
        let mut extension =
            compressible().extension(Extension::new("com.example.app", ApiVersion::new(1, 2)));
        extension.app.id = "com.example.app.tools".into();
        let bytes = build_2(&extension, &key, &cert);
        assert_eq!(encoding(&bytes), (FORMAT_2, FLAG_ZSTD));
        assert_eq!(
            header_json(&bytes)["critical"],
            serde_json::json!(["extension"])
        );
        let verified = store.verify(&bytes, "bc-1").unwrap();
        assert_eq!(verified.extension, extension.extension);
    }
}
