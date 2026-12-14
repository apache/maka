//! The picker's image preparation on Android: `nsh_core::picker::prepare_image`
//! decides, `Picker.java` decodes and encodes ([`Picked`]). The photos picked
//! are prepared as they reach the engine (`host.rs`'s `Native.picked`), and
//! Rust code (an app's crate, an nshm) that brings images of its own, a photo
//! a camera app wrote ([`crate::activity::output_file`]), prepares them the
//! same way ([`prepare_image`]).
//!
//! Picked and pasted files of any size come from `Picker.java` opened, not
//! read: the Java heap holds far less than a pick reads, so Rust reads their
//! bytes from the descriptors straight into native memory, once
//! ([`read_opened_files`]), as the other platforms read a picked path.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    mem::ManuallyDrop,
    os::fd::{FromRawFd, RawFd},
    path::Path,
};

use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JIntArray, JLongArray, JObjectArray, JString, JValue},
    signature::ReturnType,
};
use nsh_core::{
    ImageData,
    geometry::{DevicePixels, Percentage, Size},
    picker::{PickRequest, PickedFile, PickedSource},
};

use crate::java::{java, with_env};

/// The image file at `path` prepared as `request` says (scaled down to its
/// `max_dimension`, HEIC as JPEG unless its format is `Current`, encoded
/// again at its quality when it has one, its orientation applied), named
/// `name`. `None` when it is no image Android decodes, or before any
/// `NshView` was made. Reads and decodes the file: call it off the UI
/// thread.
pub fn prepare_image(path: &Path, name: &str, request: &PickRequest) -> Option<PickedFile> {
    // An empty file (a camera app that answered without writing) is no
    // image.
    let bytes = std::fs::read(path).ok().filter(|b| !b.is_empty())?;
    with_env(|env| {
        let array = env.byte_array_from_slice(&bytes)?;
        let source = Picked::new(env, array, "", Some(bytes))?;
        // One no image decodes from is no image.
        if source.size.width.0 <= 0 || source.size.height.0 <= 0 {
            return Ok(None);
        }
        Ok(nsh_core::picker::prepare_image(source, name, request))
    })
}

/// The picked image in `bytes` named `name` (`mime`: what its provider
/// says), prepared as `request` says; `None` when it cannot be. For
/// `Native.picked`, on the thread `Picker.java` reads on.
pub(crate) fn prepare_picked(
    env: &mut JNIEnv<'_>,
    bytes: JByteArray<'_>,
    name: &str,
    mime: &str,
    request: &PickRequest,
) -> Option<PickedFile> {
    match Picked::new(env, bytes, mime, None) {
        Ok(source) => nsh_core::picker::prepare_image(source, name, request),
        Err(err) => {
            log::warn!("cannot read the picked {name}: {err}");
            None
        }
    }
}

/// A picked image as `Picker.java` reads it: its bytes a reference of
/// `'bytes`, which may belong to an outer local frame than `env`'s.
struct Picked<'a, 'local, 'bytes> {
    env: &'a mut JNIEnv<'local>,
    bytes: JByteArray<'bytes>,
    /// The bytes when Rust read them already: kept as they are without a
    /// copy back from Java.
    original: Option<Vec<u8>>,
    mime: String,
    size: Size<DevicePixels>,
    /// Its EXIF orientation, which `Picker.encode` applies.
    orientation: i32,
}

impl<'a, 'local, 'bytes> Picked<'a, 'local, 'bytes> {
    /// `bytes` read with `Picker.probe`; its type `fallback` (else what its
    /// bytes say) when Android decodes none.
    fn new(
        env: &'a mut JNIEnv<'local>,
        bytes: JByteArray<'bytes>,
        fallback: &str,
        original: Option<Vec<u8>>,
    ) -> jni::errors::Result<Self> {
        // SAFETY: the signature checked in `java::init`.
        let probed = unsafe {
            env.call_static_method_unchecked(
                <&JClass<'_>>::from(java().picker.as_obj()),
                java().picker_probe,
                ReturnType::Array,
                &[JValue::Object(&bytes).as_jni()],
            )
        }?
        .l()?;
        let probed = JObjectArray::from(probed);
        let mime = env.get_object_array_element(&probed, 0)?;
        let mime = if mime.is_null() {
            String::new()
        } else {
            String::from(env.get_string(&JString::from(mime))?)
        };
        let dims: JIntArray<'_> = env.get_object_array_element(&probed, 1)?.into();
        let mut dims_out = [0; 3];
        env.get_int_array_region(&dims, 0, &mut dims_out)?;
        let [width, height, orientation] = dims_out;
        let mut mime = mime.to_ascii_lowercase();
        if mime.is_empty() {
            mime = fallback.to_ascii_lowercase();
        }
        if mime.is_empty() {
            let sniffed = match &original {
                Some(bytes) => nsh_core::picker::sniff(bytes),
                None => nsh_core::picker::sniff(&env.convert_byte_array(&bytes)?),
            };
            mime = sniffed.unwrap_or_default().to_owned();
        }
        Ok(Self {
            env,
            bytes,
            original,
            mime,
            size: Size::new(DevicePixels(width), DevicePixels(height)),
            orientation,
        })
    }
}

impl PickedSource for Picked<'_, '_, '_> {
    fn mime(&self) -> &str {
        &self.mime
    }

    fn size(&self) -> Size<DevicePixels> {
        self.size
    }

    fn into_bytes(self) -> Option<ImageData> {
        let bytes = match self.original {
            Some(bytes) => bytes,
            None => self.env.convert_byte_array(&self.bytes).ok()?,
        };
        Some(ImageData::new(bytes))
    }

    fn encode(
        self,
        png: bool,
        target: Size<DevicePixels>,
        quality: Percentage,
    ) -> Option<(Vec<u8>, Size<DevicePixels>)> {
        let env = self.env;
        let mut encoded = || -> jni::errors::Result<Option<(Vec<u8>, Size<DevicePixels>)>> {
            // SAFETY: the signature checked in `java::init`.
            let out = unsafe {
                env.call_static_method_unchecked(
                    <&JClass<'_>>::from(java().picker.as_obj()),
                    java().picker_encode,
                    ReturnType::Array,
                    &[
                        JValue::Object(&self.bytes).as_jni(),
                        JValue::Int(self.orientation).as_jni(),
                        JValue::Int(target.width.0).as_jni(),
                        JValue::Int(target.height.0).as_jni(),
                        JValue::Bool(png.into()).as_jni(),
                        JValue::Float(quality.0).as_jni(),
                    ],
                )
            }?
            .l()?;
            if out.is_null() {
                return Ok(None);
            }
            let out = JObjectArray::from(out);
            let bytes: JByteArray<'_> = env.get_object_array_element(&out, 0)?.into();
            let bytes = env.convert_byte_array(&bytes)?;
            let size: JIntArray<'_> = env.get_object_array_element(&out, 1)?.into();
            let mut wh = [0; 2];
            env.get_int_array_region(&size, 0, &mut wh)?;
            Ok(Some((
                bytes,
                Size::new(DevicePixels(wh[0]), DevicePixels(wh[1])),
            )))
        };
        encoded()
            .inspect_err(|err| log::warn!("cannot encode the picked image: {err}"))
            .ok()
            .flatten()
    }
}

/// A file `Picker.java` opened (`Picker.Opened`), read ([`read_opened_files`]).
pub(crate) struct OpenedFile {
    pub name: String,
    /// Its type as its provider says; empty: none.
    pub mime: String,
    pub read: Opened,
}

/// What reading an opened file gave ([`read_opened`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Opened {
    /// Its bytes.
    Read(Vec<u8>),
    /// Not read, larger than the read allows or than memory could be had
    /// for: its size in bytes.
    TooLarge(u64),
}

/// The files `Picker.Handles` describes, each read up to `max` bytes
/// ([`read_opened`]); one that cannot be read (its provider failed) is
/// logged and left out, as on the other platforms. Their descriptors stay
/// open: Java closes them after the call.
pub(crate) fn read_opened_files(
    env: &mut JNIEnv<'_>,
    names: &JObjectArray<'_>,
    types: &JObjectArray<'_>,
    fds: &JIntArray<'_>,
    offsets: &JLongArray<'_>,
    lengths: &JLongArray<'_>,
    max: u64,
) -> Vec<OpenedFile> {
    let count = env.get_array_length(fds).unwrap_or(0).max(0) as usize;
    let mut descriptors = vec![-1; count];
    let mut starts = vec![0; count];
    let mut lens = vec![-1; count];
    if let Err(err) = env
        .get_int_array_region(fds, 0, &mut descriptors)
        .and_then(|()| env.get_long_array_region(offsets, 0, &mut starts))
        .and_then(|()| env.get_long_array_region(lengths, 0, &mut lens))
    {
        log::warn!("cannot take the opened files: {err}");
        return Vec::new();
    }
    let mut files = Vec::with_capacity(count);
    for i in 0..count {
        let name = string_at(env, names, i);
        let mime = string_at(env, types, i);
        match read_opened(descriptors[i], starts[i], lens[i], max) {
            Ok(read) => files.push(OpenedFile { name, mime, read }),
            Err(err) => log::warn!("cannot read the picked {name}: {err}"),
        }
    }
    files
}

/// The string at `i` of `array`; empty when there is none.
fn string_at(env: &mut JNIEnv<'_>, array: &JObjectArray<'_>, i: usize) -> String {
    let Ok(value) = env.get_object_array_element(array, i as i32) else {
        return String::new();
    };
    // Up to `MAX_PICKED` files: their references go as they are read.
    let value = env.auto_local(value);
    if value.is_null() {
        return String::new();
    }
    let value: &JString<'_> = value.as_ref().into();
    env.get_string(value).map(String::from).unwrap_or_default()
}

/// The bytes a reading of an unknown length grows by at first.
const CHUNK: usize = 64 * 1024;

/// The bytes of descriptor `fd` from `offset`: `length` of them (negative:
/// unknown, to its end), at most `max`. One larger answers
/// [`Opened::TooLarge`] with its size, told before reading or else counted
/// past `max` without keeping the bytes; so does one whose memory cannot be
/// had, instead of aborting. A known length is allocated once and read
/// into in place; an unknown one (a provider's pipe) grows as it comes.
/// The descriptor is borrowed: it stays open.
pub(crate) fn read_opened(fd: RawFd, offset: i64, length: i64, max: u64) -> io::Result<Opened> {
    if fd < 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no descriptor"));
    }
    // SAFETY: Java keeps `fd` open for the whole call (`Picker.Handles`)
    // and closes it after; `ManuallyDrop` never closes it here.
    let borrowed = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    let mut file: &File = &borrowed;
    // From `offset` whatever the descriptor read before; a pipe, which
    // cannot seek, starts where it is.
    let offset = u64::try_from(offset).unwrap_or(0);
    if let Err(err) = file.seek(SeekFrom::Start(offset))
        && offset > 0
    {
        return Err(err);
    }
    match u64::try_from(length) {
        Ok(length) => read_at_most(&mut file.take(length), Some(length), max),
        Err(_) => read_at_most(&mut file, None, max),
    }
}

/// [`read_opened`]'s reading of `source`, `length` bytes when known.
fn read_at_most(source: &mut impl Read, length: Option<u64>, max: u64) -> io::Result<Opened> {
    if let Some(length) = length.filter(|&length| length > max) {
        return Ok(Opened::TooLarge(length));
    }
    let mut bytes = Vec::new();
    let mut filled = 0;
    loop {
        if filled == bytes.len() {
            // A known length is all there is: `source` ends with it.
            if length.is_some_and(|length| filled as u64 == length) {
                break;
            }
            // One byte past `max` tells a source longer than it.
            let room = (max - filled as u64).saturating_add(1);
            let grow = match length {
                Some(length) => length - filled as u64,
                None => (filled.max(CHUNK) as u64).min(room),
            };
            let reserved = usize::try_from(grow)
                .ok()
                .filter(|&grow| bytes.try_reserve_exact(grow).is_ok());
            let Some(grow) = reserved else {
                log::warn!(
                    "no memory for a picked file's {} bytes",
                    filled as u64 + grow
                );
                drop(bytes);
                return match length {
                    Some(length) => Ok(Opened::TooLarge(length)),
                    None => too_large(source, filled as u64),
                };
            };
            bytes.resize(filled + grow, 0);
        }
        match source.read(&mut bytes[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
        if filled as u64 > max {
            drop(bytes);
            return too_large(source, filled as u64);
        }
    }
    bytes.truncate(filled);
    Ok(Opened::Read(bytes))
}

/// A source whose first `read` bytes were let go: its size, the rest
/// counted without holding it.
fn too_large(source: &mut impl Read, read: u64) -> io::Result<Opened> {
    let rest = io::copy(source, &mut io::sink())?;
    Ok(Opened::TooLarge(read + rest))
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    /// A provider's pipe: bytes in pieces, its length untold.
    struct Pieces {
        left: u64,
        piece: usize,
    }

    impl Read for Pieces {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = (self.left.min(self.piece as u64) as usize).min(buf.len());
            buf[..n].fill(7);
            self.left -= n as u64;
            Ok(n)
        }
    }

    fn pieces(len: u64) -> Pieces {
        Pieces {
            left: len,
            piece: 1000,
        }
    }

    #[test]
    fn a_known_length_is_read_whole() {
        let bytes = vec![3; 200_000];
        let read = read_at_most(&mut &bytes[..], Some(200_000), 200_000).unwrap();
        assert_eq!(read, Opened::Read(bytes));
        let empty = read_at_most(&mut &[][..], Some(0), 10).unwrap();
        assert_eq!(empty, Opened::Read(Vec::new()));
    }

    #[test]
    fn a_known_length_over_the_limit_is_not_read() {
        let mut source = pieces(11);
        assert_eq!(
            read_at_most(&mut source, Some(11), 10).unwrap(),
            Opened::TooLarge(11)
        );
        assert_eq!(source.left, 11);
    }

    #[test]
    fn a_source_shorter_than_told_keeps_what_came() {
        let read = read_at_most(&mut pieces(5), Some(8), 10).unwrap();
        assert_eq!(read, Opened::Read(vec![7; 5]));
    }

    #[test]
    fn an_unknown_length_grows_up_to_the_limit() {
        let len = 3 * CHUNK as u64 + 17;
        let read = read_at_most(&mut pieces(len), None, len).unwrap();
        assert_eq!(read, Opened::Read(vec![7; len as usize]));
        let over = read_at_most(&mut pieces(len + 1), None, len).unwrap();
        assert_eq!(over, Opened::TooLarge(len + 1));
        let far_over = read_at_most(&mut pieces(10 * len), None, 10).unwrap();
        assert_eq!(far_over, Opened::TooLarge(10 * len));
    }

    #[test]
    fn a_descriptor_is_read_from_its_offset_and_stays_open() {
        let path = std::env::temp_dir().join(format!("nsh-opened-{}", std::process::id()));
        std::fs::write(&path, b"headerpayload").unwrap();
        let file = File::open(&path).unwrap();
        let fd = file.as_raw_fd();
        assert_eq!(
            read_opened(fd, 6, 7, 100).unwrap(),
            Opened::Read(b"payload".to_vec())
        );
        assert_eq!(
            read_opened(fd, 0, -1, 100).unwrap(),
            Opened::Read(b"headerpayload".to_vec())
        );
        assert_eq!(read_opened(fd, 0, -1, 5).unwrap(), Opened::TooLarge(13));
        // Still Java's to close.
        assert!(file.metadata().is_ok());
        drop(file);
        std::fs::remove_file(path).unwrap();
        assert!(read_opened(-1, 0, -1, 5).is_err());
    }
}
