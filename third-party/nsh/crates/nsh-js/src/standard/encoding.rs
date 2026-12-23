//! LLRT recognizes `utf-16be` but not the `utf16be` spelling in its types.
//! Keep the original Buffer constructor and pass the canonical label to LLRT.
use rquickjs::{
    Class, Ctx, Function, IntoJs, JsLifetime, Object, Result, Value,
    class::{ClassKind, JsCell, JsClass, Readable, Trace, Tracer},
    function::{Args, Constructor, Params},
};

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
                    if label.eq_ignore_ascii_case("utf16be")
                        || label.eq_ignore_ascii_case("utf-16be")
                    {
                        // LLRT counts UTF-8 bytes for byteLength even when
                        // encoding a string as UTF-16. Count code units here.
                        if method.name == "byteLength"
                            && let Some(text) = params.arg(0).and_then(Value::into_string)
                        {
                            return (2 * text.to_string()?.encode_utf16().count()).into_js(cx);
                        }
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
