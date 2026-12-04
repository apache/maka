//! The picker's image preparation on Android: `nsh_core::picker::prepare_image`
//! decides, `Picker.java` decodes and encodes ([`Picked`]). The photos picked
//! are prepared as they reach the engine (`host.rs`'s `Native.picked`), and
//! Rust code (an app's crate, an nshm) that brings images of its own, a photo
//! a camera app wrote ([`crate::activity::output_file`]), prepares them the
//! same way ([`prepare_image`]).

use std::path::Path;

use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JIntArray, JObjectArray, JString, JValue},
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
