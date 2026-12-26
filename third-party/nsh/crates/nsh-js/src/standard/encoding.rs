//! LLRT recognizes `utf-16be` but not the `utf16be` spelling in its types,
//! counts UTF-8 bytes in `Buffer.byteLength` for UTF-16 and single-byte
//! encodings, and encodes strings as UTF-8 for single-byte `Buffer` labels
//! while decoding `latin1` and `ascii` through Windows-1252.
//! Keep the original Buffer constructor, normalize `utf16be`, count UTF-16
//! code units in `Buffer.byteLength`, and handle single-byte string encodings
//! as one byte per UTF-16 code unit.
use rquickjs::{
    Class, Ctx, FromJs, Function, IntoJs, JsLifetime, Object, Result, TypedArray, Value,
    class::{ClassKind, JsCell, JsClass, Readable, Trace, Tracer},
    function::{Args, Constructor, Params},
};

fn is_utf16_label(label: &str) -> bool {
    [
        "csunicode",
        "iso-10646-ucs-2",
        "ucs-2",
        "ucs2",
        "unicode",
        "unicodefeff",
        "unicodefffe",
        "utf-16",
        "utf-16be",
        "utf-16le",
        "utf16be",
        "utf16le",
    ]
    .iter()
    .any(|candidate| label.eq_ignore_ascii_case(candidate))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SingleByte {
    Latin1,
    Ascii,
    Windows1252,
}

fn single_byte_encoding(label: &str) -> Option<SingleByte> {
    if [
        "cp819",
        "csisolatin1",
        "ibm819",
        "iso-8859-1",
        "iso-ir-100",
        "iso8859-1",
        "iso88591",
        "iso_8859-1",
        "iso_8859-1:1987",
        "l1",
        "latin1",
    ]
    .iter()
    .any(|candidate| label.eq_ignore_ascii_case(candidate))
    {
        Some(SingleByte::Latin1)
    } else if ["ansi_x3.4-1968", "ascii", "us-ascii"]
        .iter()
        .any(|candidate| label.eq_ignore_ascii_case(candidate))
    {
        Some(SingleByte::Ascii)
    } else if ["cp1252", "windows-1252", "x-cp1252"]
        .iter()
        .any(|candidate| label.eq_ignore_ascii_case(candidate))
    {
        Some(SingleByte::Windows1252)
    } else {
        None
    }
}

fn encode_windows_1252(unit: u16) -> u8 {
    match unit {
        0x20AC => 0x80,
        0x201A => 0x82,
        0x0192 => 0x83,
        0x201E => 0x84,
        0x2026 => 0x85,
        0x2020 => 0x86,
        0x2021 => 0x87,
        0x02C6 => 0x88,
        0x2030 => 0x89,
        0x0160 => 0x8A,
        0x2039 => 0x8B,
        0x0152 => 0x8C,
        0x017D => 0x8E,
        0x2018 => 0x91,
        0x2019 => 0x92,
        0x201C => 0x93,
        0x201D => 0x94,
        0x2022 => 0x95,
        0x2013 => 0x96,
        0x2014 => 0x97,
        0x02DC => 0x98,
        0x2122 => 0x99,
        0x0161 => 0x9A,
        0x203A => 0x9B,
        0x0153 => 0x9C,
        0x017E => 0x9E,
        0x0178 => 0x9F,
        _ => unit as u8,
    }
}

fn encode_single_byte(text: &str, kind: SingleByte) -> Vec<u8> {
    match kind {
        SingleByte::Latin1 | SingleByte::Ascii => text.encode_utf16().map(|u| u as u8).collect(),
        SingleByte::Windows1252 => text.encode_utf16().map(encode_windows_1252).collect(),
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

struct Encoded<'js> {
    inner: Function<'js>,
    name: &'static str,
    index: usize,
}

// SAFETY: the function is the only field with a JS lifetime and is traced below.
unsafe impl<'js> JsLifetime<'js> for Encoded<'js> {
    type Changed<'to> = Encoded<'to>;
}
impl<'js> Trace<'js> for Encoded<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.inner.trace(tracer);
    }
}
impl<'js> JsClass<'js> for Encoded<'js> {
    const NAME: &'static str = "NshBufferEncoding";
    const KIND: ClassKind = ClassKind::Callable;
    type Mutable = Readable;

    fn prototype(cx: &Ctx<'js>) -> Result<Option<Object<'js>>> {
        Ok(Some(Function::prototype(cx.clone())))
    }
    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
    fn call<'a>(this: &JsCell<'js, Self>, params: Params<'a, 'js>) -> Result<Value<'js>> {
        let method = this.borrow();
        let cx = params.ctx();
        let mut args = Args::new(cx.clone(), params.len());
        args.this(params.this())?;
        // write(string[, offset[, length]][, encoding]) takes the first
        // string after the payload. Never rewrite the payload itself.
        let mut encoding = Some(method.index);
        for i in 0..params.len() {
            let value = params.arg(i).expect("argument in range");
            if encoding == Some(i) {
                if let Some(label) = value.as_string() {
                    let label = label.to_string()?;
                    let label = label.trim_ascii();
                    // LLRT counts UTF-8 bytes for byteLength even when
                    // encoding a string as UTF-16 or a single-byte encoding.
                    if method.name == "byteLength"
                        && let Some(text) = params.arg(0).and_then(Value::into_string)
                    {
                        if is_utf16_label(label) {
                            return (2 * text.to_string()?.encode_utf16().count()).into_js(cx);
                        }
                        if single_byte_encoding(label).is_some() {
                            return text.to_string()?.encode_utf16().count().into_js(cx);
                        }
                    }
                    if let Some(kind) = single_byte_encoding(label) {
                        match method.name {
                            "from" => {
                                if let Some(text) = params.arg(0).and_then(Value::into_string) {
                                    let hex = to_hex(&encode_single_byte(&text.to_string()?, kind));
                                    let mut inner_args = Args::new(cx.clone(), 2);
                                    inner_args.this(params.this())?;
                                    inner_args.push_arg(hex)?;
                                    inner_args.push_arg("hex")?;
                                    return inner_args.apply(&method.inner);
                                }
                            }
                            "alloc" => {
                                if let Some(fill) = params.arg(1).and_then(Value::into_string) {
                                    let bytes = encode_single_byte(&fill.to_string()?, kind);
                                    let mut inner_args =
                                        Args::new(cx.clone(), if bytes.is_empty() { 1 } else { 3 });
                                    inner_args.this(params.this())?;
                                    inner_args.push_arg(params.arg(0).expect("size argument"))?;
                                    if !bytes.is_empty() {
                                        inner_args.push_arg(to_hex(&bytes))?;
                                        inner_args.push_arg("hex")?;
                                    }
                                    return inner_args.apply(&method.inner);
                                }
                            }
                            "write" => {
                                if let Some(text) = params.arg(0).and_then(Value::into_string) {
                                    let hex = to_hex(&encode_single_byte(&text.to_string()?, kind));
                                    let mut inner_args = Args::new(cx.clone(), params.len());
                                    inner_args.this(params.this())?;
                                    inner_args.push_arg(hex)?;
                                    for j in 1..i {
                                        inner_args
                                            .push_arg(params.arg(j).expect("argument in range"))?;
                                    }
                                    inner_args.push_arg("hex")?;
                                    for j in (i + 1)..params.len() {
                                        inner_args
                                            .push_arg(params.arg(j).expect("argument in range"))?;
                                    }
                                    return inner_args.apply(&method.inner);
                                }
                            }
                            "toString"
                                if matches!(kind, SingleByte::Latin1 | SingleByte::Ascii) =>
                            {
                                if let Ok(array) = TypedArray::<u8>::from_value(params.this()) {
                                    let raw_start =
                                        match params.arg(1).filter(|v| !v.is_undefined()) {
                                            Some(v) => Some(i32::from_js(cx, v)?),
                                            None => None,
                                        };
                                    let raw_end = match params.arg(2).filter(|v| !v.is_undefined())
                                    {
                                        Some(v) => Some(i32::from_js(cx, v)?),
                                        None => None,
                                    };
                                    // SAFETY: `start` and `end` coercions have already run; no JS
                                    // executes while `bytes` is borrowed to build `out`, so the
                                    // backing ArrayBuffer cannot be detached or mutated.
                                    if let Some(bytes) = unsafe { array.as_bytes() } {
                                        let len = bytes.len();
                                        let start =
                                            raw_start.map_or(0, |s| (s.max(0) as usize).min(len));
                                        let end =
                                            raw_end.map_or(len, |e| (e.max(0) as usize).min(len));
                                        let slice =
                                            if start < end { &bytes[start..end] } else { &[] };
                                        let out: String = match kind {
                                            SingleByte::Latin1 => {
                                                slice.iter().map(|&b| char::from(b)).collect()
                                            }
                                            SingleByte::Ascii => slice
                                                .iter()
                                                .map(|&b| char::from(b & 0x7f))
                                                .collect(),
                                            SingleByte::Windows1252 => unreachable!(),
                                        };
                                        return out.into_js(cx);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if label.eq_ignore_ascii_case("utf16be")
                        || label.eq_ignore_ascii_case("utf-16be")
                    {
                        args.push_arg("utf-16be")?;
                        encoding = None;
                        continue;
                    }
                } else if method.name == "write" && i < 3 {
                    encoding = Some(i + 1);
                }
            }
            args.push_arg(value)?;
        }
        args.apply(&method.inner)
    }
}

pub(super) fn install(cx: &Ctx<'_>) -> Result<()> {
    let buffer: Object = cx.globals().get("Buffer")?;
    let prototype: Object = buffer.get("prototype")?;
    for (object, name, index) in [
        (&buffer, "from", 1),
        (&buffer, "alloc", 2),
        (&buffer, "byteLength", 1),
        (&buffer, "isEncoding", 0),
        (&prototype, "toString", 0),
        (&prototype, "write", 1),
    ] {
        let inner = object.get(name)?;
        object.set(
            name,
            Class::instance(cx.clone(), Encoded { inner, name, index })?,
        )?;
    }
    Ok(())
}
