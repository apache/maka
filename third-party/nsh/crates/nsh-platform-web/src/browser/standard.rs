//! Synchronous standard operations use the same Rust algorithms as the
//! native standard modules, without an interpreter dependency.
#[cfg(feature = "std-zlib")]
use std::io::Read;
#[cfg(feature = "std-crypto")]
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

#[cfg(feature = "std-crypto")]
use hmac::{KeyInit as _, Mac};
use nsh_core::{element::PropError, js::host::HostInput};
#[cfg(feature = "std-crypto")]
use sha2::Digest;

use super::values::Value;
#[derive(Default)]
pub(super) struct Standard {
    #[cfg(feature = "std-crypto")]
    next: Cell<u32>,
    #[cfg(feature = "std-crypto")]
    hashes: RefCell<HashMap<u32, HashState>>,
}
#[cfg(feature = "std-crypto")]
enum HashState {
    #[cfg(feature = "std-crypto")]
    Md5(md5::Md5),
    #[cfg(feature = "std-crypto")]
    HMd5(hmac::Hmac<md5::Md5>),
    #[cfg(feature = "std-crypto")]
    Sha1(sha1::Sha1),
    #[cfg(feature = "std-crypto")]
    HSha1(hmac::Hmac<sha1::Sha1>),
    #[cfg(feature = "std-crypto")]
    Sha256(sha2::Sha256),
    #[cfg(feature = "std-crypto")]
    HSha256(hmac::Hmac<sha2::Sha256>),
    #[cfg(feature = "std-crypto")]
    Sha384(sha2::Sha384),
    #[cfg(feature = "std-crypto")]
    HSha384(hmac::Hmac<sha2::Sha384>),
    #[cfg(feature = "std-crypto")]
    Sha512(sha2::Sha512),
    #[cfg(feature = "std-crypto")]
    HSha512(hmac::Hmac<sha2::Sha512>),
    #[cfg(feature = "std-crypto")]
    Crc32(crc32fast::Hasher),
    #[cfg(feature = "std-crypto")]
    Crc32c(u32),
}
#[cfg(feature = "std-crypto")]
impl HashState {
    fn update(&mut self, bytes: &[u8]) {
        match self {
            #[cfg(feature = "std-crypto")]
            Self::Md5(hash) => Digest::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::HMd5(hash) => Mac::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::Sha1(hash) => Digest::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::HSha1(hash) => Mac::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::Sha256(hash) => Digest::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::HSha256(hash) => Mac::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::Sha384(hash) => Digest::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::HSha384(hash) => Mac::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::Sha512(hash) => Digest::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::HSha512(hash) => Mac::update(hash, bytes),
            #[cfg(feature = "std-crypto")]
            Self::Crc32(hash) => hash.update(bytes),
            #[cfg(feature = "std-crypto")]
            Self::Crc32c(crc) => *crc = crc32c::crc32c_append(*crc, bytes),
        }
    }
    fn finish(self) -> Vec<u8> {
        match self {
            #[cfg(feature = "std-crypto")]
            Self::Md5(hash) => hash.finalize().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::HMd5(hash) => hash.finalize().into_bytes().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::Sha1(hash) => hash.finalize().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::HSha1(hash) => hash.finalize().into_bytes().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::Sha256(hash) => hash.finalize().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::HSha256(hash) => hash.finalize().into_bytes().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::Sha384(hash) => hash.finalize().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::HSha384(hash) => hash.finalize().into_bytes().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::Sha512(hash) => hash.finalize().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::HSha512(hash) => hash.finalize().into_bytes().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::Crc32(hash) => hash.finalize().to_be_bytes().to_vec(),
            #[cfg(feature = "std-crypto")]
            Self::Crc32c(crc) => crc.to_be_bytes().to_vec(),
        }
    }
}
impl Standard {
    pub(super) fn call(&self, op: u32, args: &Value) -> Result<Value, PropError> {
        if op == 902 {
            let Some(url) = URL.with(|u| u.get()) else {
                return Err(PropError("url is not linked into this runtime".into()));
            };
            return url(args);
        }
        #[cfg(feature = "std-crypto")]
        if matches!(op, 900 | 903..=906) {
            let Some(crypto) = CRYPTO.with(|c| c.get()) else {
                return Err(PropError("crypto is not linked into this runtime".into()));
            };
            return crypto(self, op, args);
        }
        self.compress(op, args)
    }

    /// `crypto`'s hashes and HMACs (`nsh_std_crypto`).
    #[cfg(feature = "std-crypto")]
    fn crypto(&self, op: u32, args: &Value) -> Result<Value, PropError> {
        if matches!(op, 903..=905) {
            let id = args.index(0)?.as_number().unwrap_or(0.0) as u32;
            if op == 905 {
                self.hashes.borrow_mut().remove(&id);
                return Ok(Value(0));
            }
            if op == 903 {
                let bytes = args
                    .index(1)?
                    .read_bytes()
                    .ok_or_else(|| PropError("expected bytes".into()))?;
                if let Some(hash) = self.hashes.borrow_mut().get_mut(&id) {
                    hash.update(&bytes);
                }
                return Ok(Value(0));
            }
            let hash = self
                .hashes
                .borrow_mut()
                .remove(&id)
                .ok_or_else(|| PropError("Digest already called".into()))?;
            return Value::bytes(&hash.finish());
        }
        let name = args.index(0)?.as_string().unwrap_or_default();
        {
            let key = args.index(1)?.read_bytes();
            let algorithm = name.to_ascii_uppercase().replace('-', "");
            let state = match (op, algorithm.as_str()) {
                #[cfg(feature = "std-crypto")]
                (900, "MD5") => {
                    if let Some(key) = key {
                        HashState::HMd5(
                            hmac::Hmac::<md5::Md5>::new_from_slice(&key)
                                .map_err(|e| PropError(e.to_string()))?,
                        )
                    } else {
                        HashState::Md5(<md5::Md5>::new())
                    }
                }
                #[cfg(feature = "std-crypto")]
                (900, "SHA1") => {
                    if let Some(key) = key {
                        HashState::HSha1(
                            hmac::Hmac::<sha1::Sha1>::new_from_slice(&key)
                                .map_err(|e| PropError(e.to_string()))?,
                        )
                    } else {
                        HashState::Sha1(<sha1::Sha1>::new())
                    }
                }
                #[cfg(feature = "std-crypto")]
                (900, "SHA256") => {
                    if let Some(key) = key {
                        HashState::HSha256(
                            hmac::Hmac::<sha2::Sha256>::new_from_slice(&key)
                                .map_err(|e| PropError(e.to_string()))?,
                        )
                    } else {
                        HashState::Sha256(<sha2::Sha256>::new())
                    }
                }
                #[cfg(feature = "std-crypto")]
                (900, "SHA384") => {
                    if let Some(key) = key {
                        HashState::HSha384(
                            hmac::Hmac::<sha2::Sha384>::new_from_slice(&key)
                                .map_err(|e| PropError(e.to_string()))?,
                        )
                    } else {
                        HashState::Sha384(<sha2::Sha384>::new())
                    }
                }
                #[cfg(feature = "std-crypto")]
                (900, "SHA512") => {
                    if let Some(key) = key {
                        HashState::HSha512(
                            hmac::Hmac::<sha2::Sha512>::new_from_slice(&key)
                                .map_err(|e| PropError(e.to_string()))?,
                        )
                    } else {
                        HashState::Sha512(<sha2::Sha512>::new())
                    }
                }
                #[cfg(feature = "std-crypto")]
                (906, "CRC32") => HashState::Crc32(crc32fast::Hasher::new()),
                #[cfg(feature = "std-crypto")]
                (906, "CRC32C") => HashState::Crc32c(0),
                _ => return Err(PropError(format!("'{name}' not available"))),
            };
            let id = self
                .next
                .get()
                .checked_add(1)
                .ok_or_else(|| PropError("hash IDs exhausted".into()))?;
            self.next.set(id);
            self.hashes.borrow_mut().insert(id, state);
            Ok(Value::number(id.into()))
        }
    }

    /// `zlib`'s operations (`nsh_std_zlib`).
    fn compress(&self, op: u32, args: &Value) -> Result<Value, PropError> {
        #[cfg(not(feature = "std-zlib"))]
        {
            let _ = (op, args);
            Err(PropError(
                "standard operation unavailable in this runtime".into(),
            ))
        }
        #[cfg(feature = "std-zlib")]
        {
            let name = args.index(0)?.as_string().unwrap_or_default();
            let Some(compress) = ZLIB.with(|z| z.get()) else {
                return Err(PropError("zlib is not linked into this runtime".into()));
            };
            compress(op, &name, args)
        }
    }
}

type Url = fn(&Value) -> Result<Value, PropError>;

#[cfg(feature = "std-crypto")]
type Crypto = fn(&Standard, u32, &Value) -> Result<Value, PropError>;

thread_local! {
    /// `url`'s operations, once the page asked for them (`nsh_std_url`).
    static URL: std::cell::Cell<Option<Url>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "std-crypto")]
thread_local! {
    /// `crypto`'s operations, once the page asked for them (`nsh_std_crypto`).
    static CRYPTO: std::cell::Cell<Option<Crypto>> = const { std::cell::Cell::new(None) };
}

/// Links `url`'s `domainToASCII` and `domainToUnicode` (and IDNA with
/// them): the page calls it when the app imports `url`, and a runtime
/// linked for an app that does not drops them.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_std_url() {
    // `black_box`: each slot only ever holds one function, so without it
    // fat LTO may call that function directly where the slot is read. That
    // keeps the operations in a runtime linked for an app that never runs
    // the gate (for zlib: brotli's encoder, zstd and flate2). It happens when
    // nsh-platform-web is a dependency of the cdylib, as in the runtime `nsh`
    // builds for an app with Rust components. As `nsh_feature_shader`.
    URL.with(|u| u.set(Some(std::hint::black_box(domain as Url))));
}

fn domain(args: &Value) -> Result<Value, PropError> {
    let name = args.index(0)?.as_string().unwrap_or_default();
    let input = args.index(1)?.as_string().unwrap_or_default();
    Value::string(&match name.as_str() {
        "domainToASCII" => url::quirks::domain_to_ascii(&input),
        "domainToUnicode" => url::quirks::domain_to_unicode(&input),
        _ => return Err(PropError("unknown URL operation".into())),
    })
}

/// Links `crypto`'s hashes and HMACs: the page calls it when the app
/// imports `crypto` or may use its globals, and a runtime linked for an
/// app that does neither drops them.
#[cfg(feature = "std-crypto")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_std_crypto() {
    // `black_box`: as in `nsh_std_url`.
    CRYPTO.with(|c| c.set(Some(std::hint::black_box(Standard::crypto as Crypto))));
}

#[cfg(feature = "std-zlib")]
type Compress = fn(u32, &str, &Value) -> Result<Value, PropError>;

#[cfg(feature = "std-zlib")]
thread_local! {
    /// `zlib`'s operations, once the page asked for them (`nsh_std_zlib`).
    static ZLIB: std::cell::Cell<Option<Compress>> = const { std::cell::Cell::new(None) };
}

/// Links `zlib`'s operations: the page calls it when the app imports
/// `zlib`, and a runtime linked for an app that does not drops them.
#[cfg(feature = "std-zlib")]
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_std_zlib() {
    // `black_box`: as in `nsh_std_url`.
    ZLIB.with(|z| z.set(Some(std::hint::black_box(compress as Compress))));
}

#[cfg(feature = "std-zlib")]
fn compress(op: u32, name: &str, args: &Value) -> Result<Value, PropError> {
    {
        let bytes = args
            .index(1)?
            .read_bytes()
            .ok_or_else(|| PropError("expected bytes".into()))?;
        if op != 901 {
            return Err(PropError("unknown standard operation".into()));
        }
        let level = args.index(2)?.as_number().unwrap_or(6.0) as i32;
        let limit = args
            .index(3)?
            .as_number()
            .unwrap_or((64 * 1024 * 1024) as f64) as usize;
        let limit = limit.min(64 * 1024 * 1024);
        let compression = flate2::Compression::new(level.max(0) as u32);
        let input = bytes.as_slice();
        let io = |e: std::io::Error| PropError(e.to_string());
        let reader: Box<dyn Read + '_> = match name {
            "gzip" => Box::new(flate2::read::GzEncoder::new(input, compression)),
            "gunzip" => Box::new(flate2::read::GzDecoder::new(input)),
            "deflate" => Box::new(flate2::read::ZlibEncoder::new(input, compression)),
            "inflate" => Box::new(flate2::read::ZlibDecoder::new(input)),
            "deflateRaw" => Box::new(flate2::read::DeflateEncoder::new(input, compression)),
            "inflateRaw" => Box::new(flate2::read::DeflateDecoder::new(input)),
            "brotliCompress" => Box::new(brotli::CompressorReader::new(input, 8096, 11, 22)),
            "brotliDecompress" => Box::new(brotli::Decompressor::new(input, 8096)),
            "zstdCompress" => Box::new(zstd::stream::read::Encoder::new(input, level).map_err(io)?),
            "zstdDecompress" => Box::new(zstd::stream::read::Decoder::new(input).map_err(io)?),
            _ => return Err(PropError("unknown compression operation".into())),
        };
        let mut output = Vec::new();
        reader
            .take(limit as u64 + 1)
            .read_to_end(&mut output)
            .map_err(io)?;
        if output.len() > limit {
            let message = format!("output exceeds {limit} bytes");
            // Node.js throws a RangeError here; a plain PropError would
            // reach the app as a TypeError in the browser.
            let class = Value::string("RangeError")?;
            let text = Value::string(&message)?;
            let error = Value::checked(super::values::invoke(36, class.0, text.0, 0, 0.0))?;
            super::values::invoke(37, error.0, 0, 0, 0.0);
            return Err(PropError(message));
        }
        Value::bytes(&output)
    }
}
