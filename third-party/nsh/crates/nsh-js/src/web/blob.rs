//! `Blob`, `File` (File API), `FormData` (XHR Standard) and blob URLs
//! (`URL.createObjectURL`). A blob's bytes are shared: `slice` makes a view
//! of the same bytes. `FormData` is also encoded as and parsed from
//! `multipart/form-data` here (for `fetch` bodies).

use std::{
    hash::{BuildHasher, Hasher},
    sync::Arc,
};

use super::{
    Class, Key, Object, Spec, data, instance,
    iterator::{self, Part},
    js::{self, Ctx, R, Raw, V, native, trace},
    role,
};

/// A blob's bytes and type. The bytes are atomically counted so that an
/// `<Image>` showing a `blob:` URL hands them to the platform without a
/// copy ([`Blob::image_data`]), and a `File` Rust made (a picked photo)
/// holds the bytes Rust has.
#[derive(Clone)]
pub(crate) struct Blob {
    bytes: nsh_core::ImageData,
    start: usize,
    end: usize,
    pub(crate) mime: String,
}

trace!(Blob {});

impl Object for Blob {
    fn blob(&mut self) -> Option<&mut Blob> {
        Some(self)
    }
}

impl Blob {
    pub(crate) fn new(bytes: Vec<u8>, mime: String) -> Blob {
        Blob::shared(nsh_core::ImageData::new(bytes), mime)
    }

    /// A blob of the bytes `bytes` holds, shared (not copied).
    pub(crate) fn shared(bytes: nsh_core::ImageData, mime: String) -> Blob {
        let end = bytes.len();
        Blob {
            bytes,
            start: 0,
            end,
            mime,
        }
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    fn len(&self) -> usize {
        self.end - self.start
    }

    /// The shared blob bytes outlive the URL and JS object.
    pub(crate) fn image_data(&self) -> nsh_core::ImageData {
        if self.start == 0 && self.end == self.bytes.len() {
            return self.bytes.clone();
        }
        nsh_core::ImageData::new(BlobBytes(self.clone()))
    }

    /// `slice(start, end)` with relative (negative) positions.
    fn slice(&self, start: Option<f64>, end: Option<f64>, mime: String) -> Blob {
        let len = self.len() as f64;
        let clamp = |x: Option<f64>, default: f64| {
            let x = x.unwrap_or(default);
            let x = if x.is_nan() { 0.0 } else { x.trunc() };
            if x < 0.0 {
                (len + x).max(0.0)
            } else {
                x.min(len)
            }
        };
        let (s, e) = (clamp(start, 0.0), clamp(end, len));
        let (s, e) = (s as usize, (e as usize).max(s as usize));
        Blob {
            bytes: self.bytes.clone(),
            start: self.start + s,
            end: self.start + e,
            mime,
        }
    }
}

/// A blob's bytes, held by an image source.
struct BlobBytes(Blob);

impl AsRef<[u8]> for BlobBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.bytes()
    }
}

/// A file: a blob with a name.
pub(crate) struct File {
    pub(crate) blob: Blob,
    pub(crate) name: String,
    last_modified: f64,
}

trace!(File {});

impl Object for File {
    fn blob(&mut self) -> Option<&mut Blob> {
        Some(&mut self.blob)
    }
}

/// The blob part of `v` (a `Blob` or a `File`).
pub(crate) fn blob_of(cx: Ctx, v: Raw) -> R<Option<Blob>> {
    if !is_blob(cx, v) {
        return Ok(None);
    }
    Ok(Some(role(cx, v, "Blob", |o| o.blob())?.clone()))
}

/// Whether `v` is a `Blob` (or a `File`).
pub(crate) fn is_blob(cx: Ctx, v: Raw) -> bool {
    super::is::<Blob>(cx, v) || super::is::<File>(cx, v)
}

/// A type as `Blob` keeps it: lower case, empty unless printable ASCII.
fn normalize_type(t: &str) -> String {
    if t.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        t.to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// The bytes of a `BlobPart` sequence (`endings: "native"` turns line
/// breaks into `\n`, the native one here).
fn blob_parts(cx: Ctx, parts: Raw, native_endings: bool) -> R<Vec<u8>> {
    let mut out = Vec::new();
    if js::is_undefined(parts) {
        return Ok(out);
    }
    if !js::is_object(parts) {
        return Err(js::type_error(cx, "blobParts must be a sequence"));
    }
    js::for_each(cx, parts, |part| {
        if let Some(b) = blob_of(cx, part.raw())? {
            out.extend_from_slice(b.bytes());
        } else if let Some(bytes) = js::buffer_source(cx, part.raw()) {
            out.extend_from_slice(&bytes);
        } else {
            let s = js::to_string(cx, part.raw())?;
            if native_endings {
                out.extend_from_slice(s.replace("\r\n", "\n").replace('\r', "\n").as_bytes());
            } else {
                out.extend_from_slice(s.as_bytes());
            }
        }
        Ok(())
    })?;
    Ok(out)
}

/// Converts a JS number using WebIDL `ConvertToInt(V, 64, "signed")` (`long long`).
fn to_long_long(n: f64) -> i64 {
    const TWO_POW_64: f64 = 18_446_744_073_709_551_616.0; // 2^64
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    // IEEE-754 `fmod` against 2^64 is exact and yields `|r| <= 2^64 - 2048`,
    // which fits losslessly in `u64`.
    let r = n.trunc() % TWO_POW_64;
    if r >= 0.0 {
        (r as u64) as i64
    } else {
        ((-r) as u64).wrapping_neg() as i64
    }
}

/// Parses `BlobPropertyBag` (`{ endings, type }`), and when `read_last_modified`
/// is true, `FilePropertyBag`'s `lastModified` (`long long`).
fn bag(cx: Ctx, options: Raw, read_last_modified: bool) -> R<(String, bool, Option<f64>)> {
    if js::is_nullish(options) {
        return Ok((String::new(), false, None));
    }
    if !js::is_object(options) {
        return Err(js::type_error(cx, "options must be an object"));
    }
    let endings = js::get(cx, options, "endings")?;
    let native = match js::opt_string(cx, endings.raw())?.as_deref() {
        None | Some("transparent") => false,
        Some("native") => true,
        Some(other) => {
            return Err(js::type_error(cx, &format!("invalid endings `{other}`")));
        }
    };
    let t = js::get(cx, options, "type")?;
    let t = js::opt_string(cx, t.raw())?.unwrap_or_default();
    let last = if read_last_modified {
        let last = js::get(cx, options, "lastModified")?;
        if last.is_undefined() {
            None
        } else {
            Some(to_long_long(js::to_number(cx, last.raw())?) as f64)
        }
    } else {
        None
    };
    Ok((normalize_type(&t), native, last))
}

/// Milliseconds since the epoch.
pub(crate) fn now_ms() -> f64 {
    nsh_core::time::unix_ms().trunc()
}

/// A new `Blob` object.
pub(crate) fn new_blob(cx: Ctx, blob: Blob) -> R<V> {
    instance(cx, js::UNDEFINED, Class::Blob, blob)
}

/// A new `File` object.
pub(crate) fn new_file(cx: Ctx, blob: Blob, name: String, last_modified: f64) -> R<V> {
    instance(
        cx,
        js::UNDEFINED,
        Class::File,
        File {
            blob,
            name,
            last_modified,
        },
    )
}

native!(
    fn blob_constructor(cx, this, args) {
        let (mime, native, _) = bag(cx, args.get(1), false)?;
        let bytes = blob_parts(cx, args.get(0), native)?;
        instance(cx, this, Class::Blob, Blob::new(bytes, mime))
    }
);

native!(
    fn file_constructor(cx, this, args) {
        if args.len() < 2 {
            return Err(js::type_error(cx, "File needs bits and a name"));
        }
        let (mime, native, last) = bag(cx, args.get(2), true)?;
        let bytes = blob_parts(cx, args.get(0), native)?;
        let name = js::to_string(cx, args.get(1))?;
        let file = File {
            blob: Blob::new(bytes, mime),
            name,
            last_modified: last.unwrap_or_else(now_ms),
        };
        instance(cx, this, Class::File, file)
    }
);

fn blob<'a>(cx: Ctx, v: Raw) -> R<std::cell::RefMut<'a, Blob>> {
    role(cx, v, "Blob", |o| o.blob())
}

native!(
    fn blob_size(cx, this, args) {
        Ok(V::num(blob(cx, this)?.len() as f64))
    }
);

native!(
    fn blob_type(cx, this, args) {
        let t = blob(cx, this)?.mime.clone();
        js::string(cx, &t)
    }
);

native!(
    fn blob_slice(cx, this, args) {
        let num = |v: Raw| -> R<Option<f64>> {
            if js::is_undefined(v) { Ok(None) } else { js::to_number(cx, v).map(Some) }
        };
        let (start, end) = (num(args.get(0))?, num(args.get(1))?);
        let mime = normalize_type(&js::opt_string(cx, args.get(2))?.unwrap_or_default());
        let sliced = blob(cx, this)?.slice(start, end, mime);
        new_blob(cx, sliced)
    }
);

native!(
    fn blob_array_buffer(cx, this, args) {
        js::promise_of(cx, || {
            let b = blob(cx, this)?.clone();
            js::array_buffer(cx, b.bytes())
        })
    }
);

native!(
    fn blob_bytes(cx, this, args) {
        js::promise_of(cx, || {
            let b = blob(cx, this)?.clone();
            js::uint8_array(cx, b.bytes())
        })
    }
);

native!(
    fn blob_text(cx, this, args) {
        js::promise_of(cx, || {
            let b = blob(cx, this)?.clone();
            // File API §4.3.2 runs WHATWG UTF-8 decode, which strips at most one
            // leading UTF-8 BOM (0xEF 0xBB 0xBF).
            let bytes = b.bytes();
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
            js::string(cx, &String::from_utf8_lossy(bytes))
        })
    }
);

native!(
    fn blob_stream(cx, this, args) {
        let b = blob(cx, this)?.clone();
        super::streams::bytes_stream(cx, b.bytes().to_vec())
    }
);

fn file<'a>(cx: Ctx, v: Raw) -> R<std::cell::RefMut<'a, File>> {
    data::<File>(cx, v, "File")
}

native!(
    fn file_name(cx, this, args) {
        let n = file(cx, this)?.name.clone();
        js::string(cx, &n)
    }
);

native!(
    fn file_last_modified(cx, this, args) {
        Ok(V::num(file(cx, this)?.last_modified))
    }
);

native!(
    fn file_relative_path(cx, this, args) {
        file(cx, this)?;
        js::string(cx, "")
    }
);

// --- Blob URLs ------------------------------------------------------------

/// A random hex string (boundaries, blob URL ids).
pub(crate) fn random_hex() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = std::hash::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    let a = h.finish();
    h.write_u64(a);
    format!("{a:016x}{:016x}", h.finish())
}

/// The blobs of `blob:` URLs, per context.
#[derive(Default)]
pub(crate) struct BlobUrls {
    map: Vec<BlobUrl>,
}

struct BlobUrl {
    url: String,
    blob: Blob,
    /// The key and bytes an image source of this URL shows, made once: a
    /// URL set again hashes nothing, and its sources share their bytes, so
    /// they compare equal and send nothing new.
    image: Option<(Arc<str>, nsh_core::ImageData)>,
}

/// The fragment-excluded lookup key of a `blob:` URL (W3C File API §7.4).
fn blob_url_key(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn find_blob_url<'a>(cx: Ctx, url: &str) -> Option<&'a mut BlobUrl> {
    let url = blob_url_key(url);
    blob_urls(cx).map.iter_mut().find(|e| e.url == url)
}

fn blob_urls<'a>(cx: Ctx) -> &'a mut BlobUrls {
    // SAFETY: a projection of the state's field, briefly.
    unsafe { &mut (*crate::state::state(cx)).web.blob_urls }
}

/// The blob `url` names (`blob:…`), if registered.
pub(crate) fn resolve_blob_url(cx: Ctx, url: &str) -> Option<Blob> {
    find_blob_url(cx, url).map(|e| e.blob.clone())
}

pub(crate) fn resolve_blob_bytes(cx: Ctx, url: &str) -> Option<nsh_core::ImageData> {
    Some(find_blob_url(cx, url)?.blob.image_data())
}

/// Gives the image source of `prop` its blob's bytes when it is a `blob:`
/// URL ([`resolve_image_url`]). One revoked or never created keeps its URL
/// and gets no bytes: the image fails.
pub(crate) fn resolve_image_source(cx: Ctx, prop: &mut nsh_core::Prop) {
    use nsh_core::{ImageProp, Prop};
    let source = match prop {
        Prop::Source(Some(source)) | Prop::Image(ImageProp::Placeholder(Some(source))) => source,
        _ => return,
    };
    if source.data.is_some() {
        return;
    }
    if let Some((uri, data)) = resolve_image_url(cx, &source.uri) {
        source.uri = uri;
        source.data = Some(data);
    }
}

/// A video's `blob:` URL becomes a source with its blob's bytes, shared,
/// which the core writes to a file the player can open. The URI is the URL
/// followed by the blob's media type, as the core reads it (`video_source`).
/// Nothing changes on the web, which has no files.
pub(crate) fn resolve_video_source(cx: Ctx, prop: &mut nsh_core::Prop) {
    use nsh_core::{ImageSource, NativeProp, Prop, WebSource};
    if cfg!(target_arch = "wasm32") {
        return;
    }
    let Prop::Native(NativeProp::Src(Some(url)) | NativeProp::Source(WebSource::Uri(url))) = prop
    else {
        return;
    };
    if !url.starts_with("blob:") {
        return;
    }
    let Some(blob) = resolve_blob_url(cx, url) else {
        return;
    };
    let source = ImageSource {
        uri: format!("{url}#nsh-type={}", blob.mime).into(),
        data: Some(blob.image_data()),
        ..Default::default()
    };
    *prop = Prop::Source(Some(source));
}

/// The key and bytes of the image `blob:` URL `url` names: a source of it
/// goes by a digest of them, as a `data:` URI's does. Made once per URL,
/// so every source of it (a host `<Image>`'s, a Rust component's image
/// prop, `JsHost::image_blob`) shares them and compares equal. `None` for
/// any other URL, or one no blob has.
pub(crate) fn resolve_image_url(cx: Ctx, url: &str) -> Option<(Arc<str>, nsh_core::ImageData)> {
    if !url.starts_with("blob:") {
        return None;
    }
    let entry = find_blob_url(cx, url)?;
    let (uri, data) = entry.image.get_or_insert_with(|| {
        let data = entry.blob.image_data();
        let made = nsh_core::ImageSource::default().with_bytes(&entry.blob.mime, data.clone());
        (made.uri, data)
    });
    Some((uri.clone(), data.clone()))
}

native!(
    fn create_object_url(cx, this, args) {
        let b = blob_of(cx, args.get(0))?
            .ok_or_else(|| js::type_error(cx, "createObjectURL needs a Blob"))?;
        let url = format!("blob:nsh://app/{}", random_hex());
        blob_urls(cx).map.push(BlobUrl {
            url: url.clone(),
            blob: b,
            image: None,
        });
        js::string(cx, &url)
    }
);

native!(
    fn revoke_object_url(cx, this, args) {
        let url = js::to_string(cx, args.get(0))?;
        let key = blob_url_key(&url);
        blob_urls(cx).map.retain(|e| e.url != key);
        Ok(V::undefined())
    }
);

// --- FormData -------------------------------------------------------------

/// A value of a form entry: a string or a `File` object.
pub(crate) enum FormValue {
    Str(String),
    File(V),
}

impl js::Trace for FormValue {
    fn trace(&self, mark: &mut dyn FnMut(Raw)) {
        if let FormValue::File(f) = self {
            f.trace(mark);
        }
    }
}

impl FormValue {
    fn to_js(&self, cx: Ctx) -> R<V> {
        match self {
            FormValue::Str(s) => js::string(cx, s),
            FormValue::File(f) => Ok(f.clone_ref()),
        }
    }

    fn clone_ref(&self) -> FormValue {
        match self {
            FormValue::Str(s) => FormValue::Str(s.clone()),
            FormValue::File(f) => FormValue::File(f.clone_ref()),
        }
    }
}

pub(crate) struct FormData {
    pub(crate) entries: Vec<(String, FormValue)>,
}

trace!(FormData { entries });

impl Object for FormData {}

fn form<'a>(cx: Ctx, v: Raw) -> R<std::cell::RefMut<'a, FormData>> {
    data::<FormData>(cx, v, "FormData")
}

/// Whether `v` is a `FormData`.
pub(crate) fn is_form_data(cx: Ctx, v: Raw) -> bool {
    super::is::<FormData>(cx, v)
}

/// The entry `append` / `set` make of `value` (and `filename`).
fn form_value(cx: Ctx, value: Raw, filename: Raw) -> R<FormValue> {
    let Some(b) = blob_of(cx, value)? else {
        return Ok(FormValue::Str(js::to_string(cx, value)?));
    };
    let is_file = super::is::<File>(cx, value);
    if is_file && js::is_undefined(filename) {
        return Ok(FormValue::File(V::dup(cx, value)));
    }
    let (name, last) = if is_file {
        let f = file(cx, value)?;
        (f.name.clone(), f.last_modified)
    } else {
        ("blob".to_owned(), now_ms())
    };
    let name = js::opt_string(cx, filename)?.unwrap_or(name);
    Ok(FormValue::File(new_file(cx, b, name, last)?))
}

native!(
    fn form_constructor(cx, this, args) {
        if !js::is_undefined(args.get(0)) {
            return Err(js::type_error(cx, "FormData has no form elements here"));
        }
        instance(cx, this, Class::FormData, FormData { entries: Vec::new() })
    }
);

/// A new `FormData` with `entries`.
pub(crate) fn new_form_data(cx: Ctx, entries: Vec<(String, FormValue)>) -> R<V> {
    instance(cx, js::UNDEFINED, Class::FormData, FormData { entries })
}

fn two_or_three(cx: Ctx, args: js::Args<'_>) -> R<()> {
    if args.len() < 2 {
        return Err(js::type_error(cx, "a name and a value are required"));
    }
    if args.len() > 2 && !js::is_undefined(args.get(2)) && !is_blob(cx, args.get(1)) {
        return Err(js::type_error(cx, "a filename needs a Blob value"));
    }
    Ok(())
}

native!(
    fn form_append(cx, this, args) {
        two_or_three(cx, args)?;
        let name = js::to_string(cx, args.get(0))?;
        let value = form_value(cx, args.get(1), args.get(2))?;
        form(cx, this)?.entries.push((name, value));
        Ok(V::undefined())
    }
);

native!(
    fn form_set(cx, this, args) {
        two_or_three(cx, args)?;
        let name = js::to_string(cx, args.get(0))?;
        let value = form_value(cx, args.get(1), args.get(2))?;
        let removed = {
            let mut f = form(cx, this)?;
            match f.entries.iter().position(|(n, _)| *n == name) {
                Some(i) => {
                    let old = std::mem::replace(&mut f.entries[i].1, value);
                    let mut j = 0;
                    let mut rest = Vec::new();
                    let entries = std::mem::take(&mut f.entries);
                    for (n, v) in entries {
                        j += 1;
                        if j - 1 > i && n == name {
                            rest.push(v);
                        } else {
                            f.entries.push((n, v));
                        }
                    }
                    rest.push(old);
                    rest
                }
                None => {
                    f.entries.push((name, value));
                    Vec::new()
                }
            }
        };
        drop(removed);
        Ok(V::undefined())
    }
);

native!(
    fn form_delete(cx, this, args) {
        let name = js::to_string(cx, args.get(0))?;
        let removed: Vec<_> = {
            let mut f = form(cx, this)?;
            let (gone, kept) = std::mem::take(&mut f.entries)
                .into_iter()
                .partition(|(n, _)| *n == name);
            f.entries = kept;
            gone
        };
        drop::<Vec<(String, FormValue)>>(removed);
        Ok(V::undefined())
    }
);

native!(
    fn form_get(cx, this, args) {
        let name = js::to_string(cx, args.get(0))?;
        let found = form(cx, this)?
            .entries
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.clone_ref());
        match found {
            Some(v) => v.to_js(cx),
            None => Ok(V::null()),
        }
    }
);

native!(
    fn form_get_all(cx, this, args) {
        let name = js::to_string(cx, args.get(0))?;
        let all: Vec<FormValue> = form(cx, this)?
            .entries
            .iter()
            .filter(|(n, _)| *n == name)
            .map(|(_, v)| v.clone_ref())
            .collect();
        let items = all.iter().map(|v| v.to_js(cx)).collect::<R<Vec<_>>>()?;
        js::new_array(cx, items)
    }
);

native!(
    fn form_has(cx, this, args) {
        let name = js::to_string(cx, args.get(0))?;
        Ok(V::bool(form(cx, this)?.entries.iter().any(|(n, _)| *n == name)))
    }
);

native!(
    fn form_for_each(cx, this, args) {
        let f = args.get(0);
        if !js::is_function(cx, f) {
            return Err(js::type_error(cx, "the callback is not a function"));
        }
        let mut i = 0;
        loop {
            let entry = form(cx, this)?
                .entries
                .get(i)
                .map(|(n, v)| (n.clone(), v.clone_ref()));
            let Some((n, v)) = entry else { break };
            let (n, v) = (js::string(cx, &n)?, v.to_js(cx)?);
            js::call(cx, f, args.get(1), &[v.raw(), n.raw(), this])?;
            i += 1;
        }
        Ok(V::undefined())
    }
);

fn form_iterator(cx: Ctx, this: Raw, part: Part) -> R<V> {
    let entries: Vec<(String, FormValue)> = form(cx, this)?
        .entries
        .iter()
        .map(|(n, v)| (n.clone(), v.clone_ref()))
        .collect();
    let items = entries
        .iter()
        .map(|(n, v)| iterator::pair_value(cx, n, v.to_js(cx)?, part))
        .collect::<R<Vec<_>>>()?;
    iterator::new(cx, items)
}

native!(
    fn form_entries(cx, this, args) {
        form_iterator(cx, this, Part::Entries)
    }
);

native!(
    fn form_keys(cx, this, args) {
        form_iterator(cx, this, Part::Keys)
    }
);

native!(
    fn form_values(cx, this, args) {
        form_iterator(cx, this, Part::Values)
    }
);

// --- multipart/form-data --------------------------------------------------

/// Escapes a name or filename in a part header (HTML's rule).
fn escape_header(s: &str) -> String {
    s.replace('\n', "%0A")
        .replace('\r', "%0D")
        .replace('"', "%22")
}

/// Encodes `form` as `multipart/form-data`: the body and its content type.
pub(crate) fn encode_multipart(cx: Ctx, form_obj: Raw) -> R<(Vec<u8>, String)> {
    let entries: Vec<(String, FormValue)> = form(cx, form_obj)?
        .entries
        .iter()
        .map(|(n, v)| (n.clone(), v.clone_ref()))
        .collect();
    let boundary = format!("----nshFormBoundary{}", &random_hex()[..24]);
    let mut out = Vec::new();
    for (name, value) in entries {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        // Line breaks in names become CRLF before escaping, as browsers do.
        let name = escape_header(&normalize_newlines(&name));
        match value {
            FormValue::Str(s) => {
                out.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
                out.extend_from_slice(normalize_newlines(&s).as_bytes());
            }
            FormValue::File(f) => {
                let (bytes, mime, filename) = {
                    let file = file(cx, f.raw())?;
                    (
                        file.blob.bytes().to_vec(),
                        file.blob.mime.clone(),
                        file.name.clone(),
                    )
                };
                let mime = if mime.is_empty() {
                    "application/octet-stream".to_owned()
                } else {
                    mime
                };
                out.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{}\"\r\nContent-Type: {mime}\r\n\r\n",
                        escape_header(&filename)
                    )
                    .as_bytes(),
                );
                out.extend_from_slice(&bytes);
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((out, format!("multipart/form-data; boundary={boundary}")))
}

/// `\n` and lone `\r` as `\r\n` (form values are sent with CRLF).
fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

/// A parameter of a header value (`boundary=…`, `name="…"`).
///
/// Parses `;`-separated `key=value` parameters after the leading header value,
/// preserving `;` inside double-quoted values and skipping empty or malformed
/// segments. Double-quoted values are read verbatim up to the closing `"` (no
/// backslash unescaping), matching `escape_header`'s HTML multipart encoding.
pub(crate) fn header_param(value: &str, key: &str) -> Option<String> {
    let (_, mut rest) = value.split_once(';')?;
    while let Some(idx) = rest.find(['=', ';']) {
        if rest.as_bytes()[idx] == b';' {
            rest = &rest[idx + 1..];
            continue;
        }
        let name = rest[..idx].trim();
        let after_eq = rest[idx + 1..].trim_start();
        let (val, next) = if let Some(quoted) = after_eq.strip_prefix('"') {
            match quoted.split_once('"') {
                Some((val, trailing)) => {
                    (val, trailing.split_once(';').map_or("", |(_, next)| next))
                }
                None => (quoted, ""),
            }
        } else {
            match after_eq.split_once(';') {
                Some((val, next)) => (val.trim_end(), next),
                None => (after_eq.trim_end(), ""),
            }
        };
        if !name.is_empty() && name.eq_ignore_ascii_case(key) {
            return Some(val.to_owned());
        }
        rest = next;
    }
    None
}

/// Result of validating the bytes immediately following `--{boundary}`.
enum DelimiterTail {
    /// Part delimiter (`[SP|HTAB]*\r\n`); holds the number of trailing bytes
    /// after `--{boundary}` through `\r\n`.
    Part(usize),
    /// Closing delimiter (`--[SP|HTAB]*(EOF | \r\n...)`).
    Close,
}

/// Match returned by [`find_delimiter`].
enum DelimiterMatch {
    /// Part delimiter; `start` is the start of the delimiter (including leading
    /// `\r\n` when present) and `next` is the first byte of the part's headers.
    Part { start: usize, next: usize },
    /// Closing delimiter; `start` is the start of the delimiter (including
    /// leading `\r\n` when present).
    Close { start: usize },
}

impl DelimiterMatch {
    fn start(&self) -> usize {
        match *self {
            DelimiterMatch::Part { start, .. } | DelimiterMatch::Close { start } => start,
        }
    }
}

fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// Validates the bytes immediately following `--{boundary}` per RFC 2046 §5.1.1:
/// either `--` followed by optional `SP`/`HTAB` and EOF or `\r\n` (closing
/// delimiter), or optional `SP`/`HTAB` followed by `\r\n` (part delimiter).
fn classify_delimiter_tail(after: &[u8]) -> Option<DelimiterTail> {
    if let Some(rest) = after.strip_prefix(b"--") {
        let pad = rest
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count();
        let tail = &rest[pad..];
        return (tail.is_empty() || tail.starts_with(b"\r\n")).then_some(DelimiterTail::Close);
    }
    let pad = after
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    after[pad..]
        .starts_with(b"\r\n")
        .then_some(DelimiterTail::Part(pad + 2))
}

/// Finds the next valid RFC 2046 §5.1.1 delimiter in `body` at or after `from`.
///
/// `crlf_delim` must be `b"\r\n--{boundary}"`. When `allow_at_start` is true
/// and `from == 0`, a leading `--{boundary}` without a preamble `CRLF` is
/// checked first before scanning for `\r\n--{boundary}`.
fn find_delimiter(
    body: &[u8],
    crlf_delim: &[u8],
    from: usize,
    allow_at_start: bool,
) -> Option<DelimiterMatch> {
    let dash_delim = &crlf_delim[2..];
    if allow_at_start
        && from == 0
        && let Some(after) = body.strip_prefix(dash_delim)
        && let Some(tail) = classify_delimiter_tail(after)
    {
        return Some(match tail {
            DelimiterTail::Part(len) => DelimiterMatch::Part {
                start: 0,
                next: dash_delim.len() + len,
            },
            DelimiterTail::Close => DelimiterMatch::Close { start: 0 },
        });
    }
    let mut cursor = from;
    while let Some(pos) = find_bytes(body, crlf_delim, cursor) {
        let after_delim = pos + crlf_delim.len();
        if let Some(tail) = classify_delimiter_tail(&body[after_delim..]) {
            return Some(match tail {
                DelimiterTail::Part(len) => DelimiterMatch::Part {
                    start: pos,
                    next: after_delim + len,
                },
                DelimiterTail::Close => DelimiterMatch::Close { start: pos },
            });
        }
        cursor = pos + 1;
    }
    None
}

/// Parses a `multipart/form-data` body with `boundary`: its entries
/// (`None`: malformed).
pub(crate) fn parse_multipart(
    cx: Ctx,
    body: &[u8],
    boundary: &str,
) -> R<Option<Vec<(String, FormValue)>>> {
    if boundary.is_empty() {
        return Ok(None);
    }
    let crlf_delim = format!("\r\n--{boundary}");
    let crlf_delim = crlf_delim.as_bytes();
    let Some(mut delim) = find_delimiter(body, crlf_delim, 0, true) else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    while let DelimiterMatch::Part { next: at, .. } = delim {
        let Some(head_end) = find_bytes(body, b"\r\n\r\n", at) else {
            return Ok(None);
        };
        let head = String::from_utf8_lossy(&body[at..head_end]).into_owned();
        let content = head_end + 4;
        let Some(next_delim) = find_delimiter(body, crlf_delim, content, false) else {
            return Ok(None);
        };
        let value = &body[content..next_delim.start()];
        let (mut name, mut filename, mut mime) = (None, None, None);
        for line in head.split("\r\n") {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case("content-disposition") {
                name = header_param(v, "name");
                filename = header_param(v, "filename");
            } else if k.trim().eq_ignore_ascii_case("content-type") {
                mime = Some(v.trim().to_owned());
            }
        }
        let Some(name) = name else {
            return Ok(None);
        };
        let value = match filename {
            Some(filename) => {
                let blob = Blob::new(value.to_vec(), normalize_type(&mime.unwrap_or_default()));
                FormValue::File(new_file(cx, blob, filename, now_ms())?)
            }
            None => FormValue::Str(String::from_utf8_lossy(value).into_owned()),
        };
        entries.push((name, value));
        delim = next_delim;
    }
    Ok(Some(entries))
}

pub(crate) const SPECS: &[Spec] = &[
    Spec {
        class: Class::Blob,
        name: c"Blob",
        parent: None,
        constructor: Some((blob_constructor, 0)),
        methods: &[
            (Key::Name(c"slice"), blob_slice, 0),
            (Key::Name(c"arrayBuffer"), blob_array_buffer, 0),
            (Key::Name(c"bytes"), blob_bytes, 0),
            (Key::Name(c"text"), blob_text, 0),
            (Key::Name(c"stream"), blob_stream, 0),
        ],
        accessors: &[(c"size", blob_size, None), (c"type", blob_type, None)],
        statics: &[],
        constants: &[],
        global: true,
        ts: crate::web::ClassTs {
            doc: "",
            head: "",
            members: r#"constructor(blobParts?: Iterable<BlobPart>, options?: BlobPropertyBag);
readonly size: number;
readonly type: string;
slice(start?: number, end?: number, contentType?: string): Blob;
arrayBuffer(): Promise<ArrayBuffer>;
bytes(): Promise<Uint8Array>;
text(): Promise<string>;
stream(): ReadableStream<Uint8Array>;"#,
        }
        .declared(),
    },
    Spec {
        class: Class::File,
        name: c"File",
        parent: Some(Class::Blob),
        constructor: Some((file_constructor, 2)),
        methods: &[],
        accessors: &[
            (c"name", file_name, None),
            (c"lastModified", file_last_modified, None),
            (c"webkitRelativePath", file_relative_path, None),
        ],
        statics: &[],
        constants: &[],
        global: true,
        ts: crate::web::ClassTs {
            doc: "",
            head: " extends Blob",
            members: r#"constructor(fileBits: Iterable<BlobPart>, fileName: string, options?: BlobPropertyBag & { lastModified?: number });
readonly name: string;
readonly lastModified: number;
readonly webkitRelativePath: string;"#,
        }
        .declared(),
    },
    Spec {
        class: Class::FormData,
        name: c"FormData",
        parent: None,
        constructor: Some((form_constructor, 0)),
        methods: &[
            (Key::Name(c"append"), form_append, 2),
            (Key::Name(c"delete"), form_delete, 1),
            (Key::Name(c"get"), form_get, 1),
            (Key::Name(c"getAll"), form_get_all, 1),
            (Key::Name(c"has"), form_has, 1),
            (Key::Name(c"set"), form_set, 2),
            (Key::Name(c"forEach"), form_for_each, 1),
            (Key::Name(c"entries"), form_entries, 0),
            (Key::Name(c"keys"), form_keys, 0),
            (Key::Name(c"values"), form_values, 0),
            (Key::Iterator, form_entries, 0),
        ],
        accessors: &[],
        statics: &[],
        constants: &[],
        global: true,
        ts: crate::web::ClassTs {
            doc: "",
            head: "",
            members: r#"constructor();
append(name: string, value: string | Blob, fileName?: string): void;
delete(name: string): void;
get(name: string): FormDataEntryValue | null;
getAll(name: string): FormDataEntryValue[];
has(name: string): boolean;
set(name: string, value: string | Blob, fileName?: string): void;
forEach(callback: (value: FormDataEntryValue, key: string, parent: FormData) => void, thisArg?: unknown): void;
entries(): IterableIterator<[string, FormDataEntryValue]>;
keys(): IterableIterator<string>;
values(): IterableIterator<FormDataEntryValue>;
[Symbol.iterator](): IterableIterator<[string, FormDataEntryValue]>;"#,
        }
        .declared(),
    },
];

/// The TypeScript types of this file's classes (`globals.d.ts`).
pub(crate) const TYPES: &str = r#"type BlobPart = BufferSource | Blob | string;

interface BlobPropertyBag {
  type?: string;
  endings?: "transparent" | "native";
}

type FormDataEntryValue = File | string;
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;
    use nsh_core::Op;

    fn run_async(host: &Host, body: &str) -> String {
        host.eval_source(&format!(
            "globalThis.done = (async () => {{ {body} }})().then((v) => {{ globalThis.result = JSON.stringify(v); }}, (e) => {{ globalThis.result = `ERR ${{e}} ${{e && e.stack}}`; }});"
        ))
        .unwrap();
        for _ in 0..4 {
            host.run_jobs();
        }
        host.eval_source(
            "import { text as __text } from \"nsh:rt\";\n__text(String(globalThis.result));",
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        ops.into_iter()
            .rev()
            .find_map(|op| match op {
                Op::CreateText { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .expect("no output")
    }

    #[test]
    fn header_param_handles_quoted_semicolons() {
        let cd = r#"form-data; name="a;b"; filename="x;y.txt""#;
        assert_eq!(header_param(cd, "name").as_deref(), Some("a;b"));
        assert_eq!(header_param(cd, "filename").as_deref(), Some("x;y.txt"));

        let multi = r#"form-data; name="a;b;c"; filename="x;y;z.txt""#;
        assert_eq!(header_param(multi, "name").as_deref(), Some("a;b;c"));
        assert_eq!(
            header_param(multi, "filename").as_deref(),
            Some("x;y;z.txt")
        );

        let embedded_key = r#"form-data; name="filename=fake"; filename="real.txt""#;
        assert_eq!(
            header_param(embedded_key, "name").as_deref(),
            Some("filename=fake")
        );
        assert_eq!(
            header_param(embedded_key, "filename").as_deref(),
            Some("real.txt")
        );

        let embedded_semi_key = r#"form-data; name="a; filename=fake"; filename="real.txt""#;
        assert_eq!(
            header_param(embedded_semi_key, "name").as_deref(),
            Some("a; filename=fake")
        );
        assert_eq!(
            header_param(embedded_semi_key, "filename").as_deref(),
            Some("real.txt")
        );

        let embedded_pct_quote = r#"form-data; name="a; filename=%22fake%22"; filename="real.txt""#;
        assert_eq!(
            header_param(embedded_pct_quote, "name").as_deref(),
            Some("a; filename=%22fake%22")
        );
        assert_eq!(
            header_param(embedded_pct_quote, "filename").as_deref(),
            Some("real.txt")
        );

        assert_eq!(
            header_param(r#"multipart/form-data; boundary="a;b;c""#, "boundary").as_deref(),
            Some("a;b;c")
        );
    }

    #[test]
    fn header_param_skips_empty_and_malformed_segments() {
        assert_eq!(
            header_param("multipart/form-data; ; boundary=abc", "boundary").as_deref(),
            Some("abc")
        );
        assert_eq!(
            header_param("multipart/form-data;;;boundary=abc;;;", "boundary").as_deref(),
            Some("abc")
        );
        assert_eq!(
            header_param("multipart/form-data; bare; boundary=abc", "boundary").as_deref(),
            Some("abc")
        );
        let cd = r#"form-data; name="a"; ; bare; filename="b.txt";"#;
        assert_eq!(header_param(cd, "name").as_deref(), Some("a"));
        assert_eq!(header_param(cd, "filename").as_deref(), Some("b.txt"));
        assert_eq!(header_param(cd, "missing"), None);

        assert_eq!(header_param("multipart/form-data; ; ;", "boundary"), None);
        assert_eq!(
            header_param("multipart/form-data; trailing;", "boundary"),
            None
        );
        assert_eq!(header_param("multipart/form-data", "boundary"), None);
        assert_eq!(header_param("", "boundary"), None);
    }

    #[test]
    fn header_param_edge_cases() {
        // Case-insensitive keys and unquoted values.
        assert_eq!(
            header_param("MULTIPART/FORM-DATA; BOUNDARY=abc", "boundary").as_deref(),
            Some("abc")
        );
        let mixed = r#"form-data; NAME="a;b"; FileName="x;y.txt""#;
        assert_eq!(header_param(mixed, "name").as_deref(), Some("a;b"));
        assert_eq!(header_param(mixed, "filename").as_deref(), Some("x;y.txt"));

        // Spaces around `=` and preservation of spaces inside quotes.
        let spaced = r#"form-data; name = " a;b " ; filename = "x;y.txt" "#;
        assert_eq!(header_param(spaced, "name").as_deref(), Some(" a;b "));
        assert_eq!(header_param(spaced, "filename").as_deref(), Some("x;y.txt"));
        assert_eq!(
            header_param("multipart/form-data; boundary = abc ", "boundary").as_deref(),
            Some("abc")
        );

        // Quoted and unquoted empty values.
        let empty = r#"form-data; name=""; filename="""#;
        assert_eq!(header_param(empty, "name").as_deref(), Some(""));
        assert_eq!(header_param(empty, "filename").as_deref(), Some(""));
        assert_eq!(
            header_param("multipart/form-data; boundary=", "boundary").as_deref(),
            Some("")
        );

        // Unclosed quotes are handled deterministically without panicking.
        assert_eq!(
            header_param(r#"form-data; name="unclosed"#, "name").as_deref(),
            Some("unclosed")
        );
        assert_eq!(
            header_param(r#"form-data; name="a;b"#, "name").as_deref(),
            Some("a;b")
        );
        assert_eq!(header_param(r#"form-data; name="a;b"#, "filename"), None);
        assert_eq!(
            header_param(r#"form-data; name=""#, "name").as_deref(),
            Some("")
        );

        // Backslashes and `%22` are kept verbatim (matching `escape_header`).
        let slashes = r#"form-data; name="dir\"; filename="c:\a;b\file%22.txt""#;
        assert_eq!(header_param(slashes, "name").as_deref(), Some(r"dir\"));
        assert_eq!(
            header_param(slashes, "filename").as_deref(),
            Some(r"c:\a;b\file%22.txt")
        );

        // Stray quote in an unquoted value does not swallow later parameters.
        assert_eq!(
            header_param(
                r#"multipart/form-data; x=foo"bar; boundary=abc"#,
                "boundary"
            )
            .as_deref(),
            Some("abc")
        );

        // Empty parameter names are ignored; UTF-8 values and duplicate keys work.
        let utf8 = r#"form-data; =ignored; name="字段;一"; filename="文件;📄.txt""#;
        assert_eq!(header_param(utf8, ""), None);
        assert_eq!(header_param(utf8, "name").as_deref(), Some("字段;一"));
        assert_eq!(
            header_param(utf8, "filename").as_deref(),
            Some("文件;📄.txt")
        );
        assert_eq!(
            header_param(r#"form-data; name="first;1"; name="second;2""#, "name").as_deref(),
            Some("first;1")
        );
    }

    #[test]
    fn multipart_form_data_roundtrip_with_semicolons_and_empty_segments() {
        let host = Host::new().unwrap();
        let out = run_async(
            &host,
            r#"
            const fd = new FormData();
            fd.append("a;b", "val1");
            fd.append("field;1", new Blob(["hello"], { type: "text/plain" }), "x;y;z.txt");
            fd.append("dir\\", new Blob(["win"], { type: "text/plain" }), "c:\\a;b\\end\\");
            fd.append("name;filename=fake", new Blob(["ok"], { type: "text/plain" }), "real.txt");
            const req = new Request("https://e.com/", { method: "POST", body: fd });
            const back = await req.formData();

            const body = [
                "--test-boundary",
                'Content-Disposition: form-data; ; name="p;1"; ; filename="f;1.txt";',
                "Content-Type: text/plain",
                "",
                "payload",
                "--test-boundary--",
                "",
            ].join("\r\n");
            const resp = new Response(body, {
                headers: { "content-type": "multipart/form-data; ; boundary=test-boundary;" },
            });
            const parsed = await resp.formData();

            return [
                back.get("a;b"),
                back.get("field;1").name,
                await back.get("field;1").text(),
                back.get("dir\\").name,
                await back.get("dir\\").text(),
                back.get("name;filename=fake").name,
                parsed.get("p;1").name,
                await parsed.get("p;1").text(),
            ];
            "#,
        );
        assert_eq!(
            out,
            r#"["val1","x;y;z.txt","hello","c:\\a;b\\end\\","win","real.txt","f;1.txt","payload"]"#
        );
    }

    #[test]
    fn file_blob_bytes_share_storage_without_deriving_an_image_key() {
        let host = crate::Host::new().unwrap();
        let other = crate::Host::new().unwrap();
        for size in [2, 16 * 1024 * 1024] {
            host.eval_source(&format!(
                "const bytes = new Uint8Array({size});
                 bytes[bytes.length - 1] = 255;
                 globalThis.fileUrl = URL.createObjectURL(new File([bytes], 'raw.bin',
                   {{ type: 'application/octet-stream' }}));"
            ))
            .unwrap();
            let (url, bytes) = host.with_raw(|cx| {
                let url = blob_urls(cx).map.last().unwrap().url.clone();
                let bytes = resolve_blob_bytes(cx, &url).unwrap();
                let entry = find_blob_url(cx, &url).unwrap();
                assert!(
                    entry.image.is_none(),
                    "file reads must not derive image cache keys"
                );
                assert_eq!(bytes.bytes().as_ptr(), entry.blob.bytes().as_ptr());
                (url, bytes)
            });
            other.with_raw(|cx| assert!(resolve_blob_bytes(cx, &url).is_none()));
            host.eval_source("URL.revokeObjectURL(fileUrl);").unwrap();
            host.with_raw(|cx| assert!(resolve_blob_bytes(cx, &url).is_none()));
            assert_eq!(bytes.bytes().len(), size);
            assert_eq!(bytes.bytes()[0], 0);
            assert_eq!(bytes.bytes()[size - 1], 255);
        }
    }

    #[test]
    fn multipart_form_data_ignores_prefix_boundary_matches_in_values() {
        let host = Host::new().unwrap();
        let out = run_async(
            &host,
            r#"
            const body = [
                "--abc",
                'Content-Disposition: form-data; name="text"',
                "",
                "a",
                "--abc-extra",
                "--abc--extra",
                "--abc x",
                "prefix--abc",
                "--abc-- y",
                "b",
                "--abc",
                'Content-Disposition: form-data; name="file"; filename="log.txt"',
                "Content-Type: text/plain",
                "",
                "head",
                "--abc-extra",
                "--abc--extra",
                "tail",
                "--abc",
                'Content-Disposition: form-data; name="empty"',
                "",
                "",
                "--abc--",
                "",
            ].join("\r\n");
            const fd = await new Response(body, {
                headers: { "content-type": "multipart/form-data; boundary=abc" },
            }).formData();
            return [
                fd.get("text"),
                fd.get("file").name,
                await fd.get("file").text(),
                fd.get("empty"),
            ];
            "#,
        );
        assert_eq!(
            out,
            r#"["a\r\n--abc-extra\r\n--abc--extra\r\n--abc x\r\nprefix--abc\r\n--abc-- y\r\nb","log.txt","head\r\n--abc-extra\r\n--abc--extra\r\ntail",""]"#
        );
    }

    #[test]
    fn multipart_form_data_handles_preamble_and_transport_padding() {
        let host = Host::new().unwrap();
        let out = run_async(
            &host,
            r#"
            const parse = (body) =>
                new Response(body, {
                    headers: { "content-type": "multipart/form-data; boundary=abc" },
                }).formData();

            // Preamble with prefix-matching lines and mid-line delimiter,
            // plus RFC 2046 transport-padding (SP/HTAB) on every delimiter.
            const withPreamble = [
                "--abc-extra",
                "preamble--abc",
                "--abc--extra",
                "--abc x",
                "--abc \t",
                'Content-Disposition: form-data; name="first"',
                "",
                "one",
                "--abc\t ",
                'Content-Disposition: form-data; name="second"',
                "",
                "two",
                "--abc-- \t",
                "epilogue line",
                "--abc",
            ].join("\r\n");
            const fd1 = await parse(withPreamble);

            // Closing delimiter at EOF (no trailing CRLF), with and without OWS.
            const eofExact = [
                "--abc",
                'Content-Disposition: form-data; name="k"',
                "",
                "v1",
                "--abc--",
            ].join("\r\n");
            const eofOws = [
                "--abc",
                'Content-Disposition: form-data; name="k"',
                "",
                "v2",
                "--abc-- \t",
            ].join("\r\n");
            const fd2 = await parse(eofExact);
            const fd3 = await parse(eofOws);

            // Empty multipart bodies (direct closing, preamble + closing, and
            // mid-line fake delimiter before closing).
            const emptyDirect = await parse("--abc--\r\n");
            const emptyPreamble = await parse("--abc-extra\r\npreamble\r\n--abc--");
            const emptyMidline = await parse(
                'junk--abc\r\nContent-Disposition: form-data; name="a"\r\n\r\nval\r\n--abc--\r\n'
            );

            return [
                fd1.get("first"),
                fd1.get("second"),
                fd2.get("k"),
                fd3.get("k"),
                [...emptyDirect].length,
                [...emptyPreamble].length,
                [...emptyMidline].length,
            ];
            "#,
        );
        assert_eq!(out, r#"["one","two","v1","v2",0,0,0]"#);
    }

    #[test]
    fn multipart_form_data_rejects_malformed_delimiters() {
        let host = Host::new().unwrap();
        let out = run_async(
            &host,
            r#"
            const rejectsTypeError = async (body, boundary = "abc") => {
                try {
                    await new Response(body, {
                        headers: { "content-type": `multipart/form-data; boundary=${boundary}` },
                    }).formData();
                    return false;
                } catch (e) {
                    return e instanceof TypeError;
                }
            };

            const part = '--abc\r\nContent-Disposition: form-data; name="a"\r\n\r\nval';
            return [
                // Missing closing delimiter.
                await rejectsTypeError(part),
                // Prefix-matching fake closing delimiters.
                await rejectsTypeError(`${part}\r\n--abc--extra`),
                await rejectsTypeError(`${part}\r\n--abc--extra\r\n`),
                await rejectsTypeError(`${part}\r\n--abc-- trailing\r\n`),
                await rejectsTypeError(`${part}\r\n--abc--\r`),
                await rejectsTypeError(`${part}\r\n--abc--\n`),
                // Truncated next-part delimiters.
                await rejectsTypeError(`${part}\r\n--abc`),
                await rejectsTypeError(`${part}\r\n--abc \t`),
                await rejectsTypeError(`${part}\r\n--abc\r\n`),
                // Closing delimiter not at start of a line (no preceding CRLF).
                await rejectsTypeError('junk--abc--\r\n'),
                // Bare LF delimiters (no CRLF).
                await rejectsTypeError('--abc\nContent-Disposition: form-data; name="a"\n\nval\n--abc--\n'),
                await rejectsTypeError(`${part}\n--abc--\r\n`),
                // Empty boundary parameter.
                await rejectsTypeError('----\r\n', ""),
            ];
            "#,
        );
        assert_eq!(
            out,
            "[true,true,true,true,true,true,true,true,true,true,true,true,true]"
        );
    }
}
