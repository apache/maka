//! The JS face of Rust's classes (`#[class]`, `nsh_core::element::ClassDef`):
//! one constructor and prototype per class and context, made from its
//! definition when a bundle imports its set (or a member first returns
//! one of its values).
//!
//! An object of a class is an object of the web classes' class
//! (`web/mod.rs`): its opaque is a slot holding a [`ClassObject`], the
//! `Rc` of the Rust instance, so collection, `instanceof`, `new.target`
//! and re-entrancy work as for `URL` or `Blob`. The instance remembers its
//! object while both live (one object per instance: a member returning the
//! same instance twice gives the same object). Members that are not
//! `async` run in the JS call: [`CallHost`] reads the call's arguments and
//! makes its result for the generated code, converting QuickJS values
//! directly. An `async` member converts `this` and its arguments in the
//! JS call too, into the start of its task, which an op carries to the
//! core ([`send`]; a module's functions with a context or `async`, and
//! components' methods, cross the same way): the instances ride in the
//! closure. The result comes back boxed in the core's events and is
//! converted when its promise settles (`components.rs`).
//!
//! A JS function Rust takes is a [`JsCallback`]: a key into the context's
//! table of functions ([`Functions`], freed with the context), called on
//! the spot inside a synchronous call, or queued in the engine's post
//! queue ([`nsh_core::element::Posts`]) and run by [`run_posted`] in its next
//! turn. An instance whose only handle is its object reports the
//! callbacks it keeps from the object's mark hook, so the collector sees
//! through them. While a finalizer drops Rust values (QuickJS is
//! collecting garbage, `web::finalizing`), a callback runs no JS: `call`
//! fails and `post` queues without an op.

use std::{
    any::{Any, TypeId},
    cell::{Cell, RefCell},
    ffi::{CString, c_int, c_void},
    rc::Rc,
};

use nsh_core::{
    JsonValue,
    element::{
        CallbackHandle, ClassDef, ClassInstance, Exception, JsCall, JsClass, JsHost, JsIn, JsKind,
        JsRaw, Member, MemberCall, MemberKind, Posts, PropError, RowField, RustCall, RustOp,
        SharedString, SyncCall, Thrown, Tracer,
    },
};
use rquickjs::qjs;
use rustc_hash::FxHashMap;

use crate::web::{
    self, Object,
    js::{self, Ctx, R, Raw, Throw, Trace, UNDEFINED, V},
};

/// The class name of typed array type `kind` (`JS_GetTypedArrayType`'s;
/// `None`: not a typed array).
fn typed_array_name(kind: c_int) -> Option<&'static str> {
    const NAMES: [(qjs::JSTypedArrayEnum, &str); 12] = [
        (
            qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT8C,
            "Uint8ClampedArray",
        ),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_INT8, "Int8Array"),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT8, "Uint8Array"),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_INT16, "Int16Array"),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT16, "Uint16Array"),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_INT32, "Int32Array"),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT32, "Uint32Array"),
        (
            qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_BIG_INT64,
            "BigInt64Array",
        ),
        (
            qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_BIG_UINT64,
            "BigUint64Array",
        ),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_FLOAT16, "Float16Array"),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_FLOAT32, "Float32Array"),
        (qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_FLOAT64, "Float64Array"),
    ];
    NAMES
        .iter()
        .find(|(k, _)| *k as c_int == kind)
        .map(|(_, name)| *name)
}

/// The JS objects of the live instances, by the instance's address (not
/// owned: an object leaves when it is finalized).
type Wrappers = Rc<RefCell<FxHashMap<usize, Raw>>>;

/// The classes' part of a context's state.
pub(crate) struct Classes {
    /// Prototype and constructor of each class made so far.
    built: RefCell<FxHashMap<TypeId, (V, V)>>,
    wrappers: Wrappers,
    /// The classes made, by the index their constructors carry.
    defs: RefCell<Vec<&'static ClassDef>>,
    /// The engine's queue of the JS calls Rust posts.
    posts: Posts,
    /// The JS functions callbacks hold.
    functions: Rc<Functions>,
    /// Synchronous calls from JS running now (a callback is called on the
    /// spot only inside one).
    depth: Cell<u32>,
    /// An uncatchable exception (the CPU budget's interrupt, running out of
    /// memory) a callback ended with: the synchronous call around it
    /// rethrows it, whatever Rust returned.
    uncatchable: RefCell<Option<V>>,
}

impl Classes {
    pub(crate) fn new(posts: Posts) -> Self {
        Self {
            built: RefCell::default(),
            wrappers: Wrappers::default(),
            defs: RefCell::default(),
            posts,
            functions: Rc::default(),
            depth: Cell::new(0),
            uncatchable: RefCell::default(),
        }
    }

    /// Frees the values held (the state is unregistered).
    pub(crate) fn free_all(&mut self) {
        self.built.borrow_mut().clear();
        self.functions.free_all();
        self.uncatchable.borrow_mut().take();
        // Queued calls are dropped (their replies say JS stopped).
        self.posts.close();
    }
}

fn classes<'a>(cx: Ctx) -> &'a Classes {
    // SAFETY: a projection of the state's field, by shared reference.
    unsafe { &(*crate::state::state(cx)).classes }
}

/// The data of an object of a Rust class: its instance.
pub(crate) struct ClassObject {
    instance: Rc<dyn ClassInstance>,
    wrappers: Wrappers,
}

/// The address an instance is known by.
fn key(instance: &Rc<dyn ClassInstance>) -> usize {
    Rc::as_ptr(instance) as *const () as usize
}

impl Drop for ClassObject {
    fn drop(&mut self) {
        // In a finalizer: the object goes, the instance may stay (Rust
        // holds it) and get another object later.
        if let Ok(mut wrappers) = self.wrappers.try_borrow_mut() {
            wrappers.remove(&key(&self.instance));
        }
        // The last owner: the value drops after this. The functions of the
        // callbacks it keeps alone may be freed in the same collection, so
        // they are released first: its drop calling or posting one finds
        // it gone instead of a freed function.
        if Rc::strong_count(&self.instance) == 1 {
            self.instance.trace(&mut Tracer::new(&mut |handle| {
                if let Some(callback) = (handle as &dyn Any).downcast_ref::<JsCallback>() {
                    callback.release();
                }
            }));
        }
    }
}

/// The callbacks the instance keeps, when the object is its only owner
/// (otherwise a task or another instance keeps them alive, and they are
/// roots).
impl Trace for ClassObject {
    fn trace(&self, mark: &mut dyn FnMut(Raw)) {
        if Rc::strong_count(&self.instance) != 1 {
            return;
        }
        self.instance.trace(&mut Tracer::new(&mut |handle| {
            if let Some(callback) = (handle as &dyn Any).downcast_ref::<JsCallback>()
                && let Some(v) = callback.peek()
            {
                mark(v);
            }
        }));
    }
}

impl Object for ClassObject {}

/// The instance object `v` holds (any class's), if it is one.
fn instance_of(cx: Ctx, v: Raw) -> Option<Rc<dyn ClassInstance>> {
    web::peek::<ClassObject, _>(cx, v, |o| o.instance.clone())
}

// --- Making the classes ----------------------------------------------------------------

/// The constructor of class `def` (made on first use).
pub(crate) fn constructor(cx: Ctx, def: &'static ClassDef) -> R<V> {
    Ok(built(cx, def)?.1)
}

/// Prototype and constructor of class `def`.
fn built(cx: Ctx, def: &'static ClassDef) -> R<(V, V)> {
    let id = (def.type_id)();
    if let Some((proto, ctor)) = classes(cx).built.borrow().get(&id) {
        return Ok((proto.clone_ref(), ctor.clone_ref()));
    }
    let (proto, ctor) = make(cx, def)?;
    classes(cx)
        .built
        .borrow_mut()
        .insert(id, (proto.clone_ref(), ctor.clone_ref()));
    Ok((proto, ctor))
}

/// A function calling `f` with `def` (static, so it needs no finalizer)
/// and `magic` (a member's index).
fn native(
    cx: Ctx,
    name: &str,
    f: qjs::JSCClosure,
    length: usize,
    def: &'static ClassDef,
    magic: usize,
) -> R<V> {
    let name = CString::new(name).unwrap_or_default();
    // QuickJS keeps a closure's magic in 16 unsigned bits.
    let Ok(magic) = u16::try_from(magic) else {
        return Err(js::range_error(
            cx,
            &format!("{}: a class has at most {} members", def.name, u16::MAX),
        ));
    };
    // SAFETY: the opaque points to static data.
    V::checked(cx, unsafe {
        qjs::JS_NewCClosure(
            cx,
            f,
            name.as_ptr(),
            None,
            length as c_int,
            c_int::from(magic),
            def as *const ClassDef as *mut c_void,
        )
    })
}

/// The constructor of `def`: a function QuickJS calls only with `new`
/// (`this` is then `new.target`), which finds the class by the index it
/// carries.
fn constructor_function(cx: Ctx, def: &'static ClassDef, length: usize) -> R<V> {
    // QuickJS keeps a C function's magic in 16 signed bits: an index past
    // them would name another class.
    let index = {
        let mut defs = classes(cx).defs.borrow_mut();
        let Ok(index) = i16::try_from(defs.len()) else {
            drop(defs);
            return Err(js::range_error(
                cx,
                &format!(
                    "{}: a context makes at most {} Rust classes",
                    def.name,
                    i16::MAX as usize + 1
                ),
            ));
        };
        defs.push(def);
        index
    };
    let name = CString::new(def.name).unwrap_or_default();
    type Magic = unsafe extern "C" fn(Ctx, Raw, c_int, *mut Raw, c_int) -> Raw;
    // SAFETY: QuickJS calls a `JS_CFUNC_constructor_magic` function with the
    // magic signature (its C type is a union of the signatures).
    let f = unsafe {
        std::mem::transmute::<Magic, unsafe extern "C" fn(Ctx, Raw, c_int, *mut Raw) -> Raw>(
            construct,
        )
    };
    // SAFETY: a new constructor-only C function.
    V::checked(cx, unsafe {
        qjs::JS_NewCFunction2(
            cx,
            Some(f),
            name.as_ptr(),
            length as c_int,
            qjs::JSCFunctionEnum_JS_CFUNC_constructor_magic,
            c_int::from(index),
        )
    })
}

/// Defines method `func` as `name` on `obj` (writable, configurable).
fn define_method(cx: Ctx, obj: Raw, name: &str, func: V) -> R<()> {
    js::define(cx, obj, name, func, false)
}

fn make(cx: Ctx, def: &'static ClassDef) -> R<(V, V)> {
    let proto = js::new_object(cx)?;
    let length = def.constructor().map_or(0, |m| m.params.len());
    let ctor = constructor_function(cx, def, length)?;
    // SAFETY: live objects: `prototype` / `constructor` link both ways.
    unsafe { qjs::JS_SetConstructor(cx, ctor.raw(), proto.raw()) };
    // Accessors by name: getter and setter.
    let mut accessors: Vec<(&'static str, Option<V>, Option<V>)> = Vec::new();
    for (index, member) in def.members.iter().enumerate() {
        match member.kind {
            MemberKind::Constructor => {}
            MemberKind::Method => {
                let f = native(cx, member.name, Some(call), member.params.len(), def, index)?;
                define_method(cx, proto.raw(), member.name, f)?;
            }
            MemberKind::Static => {
                let f = native(cx, member.name, Some(call), member.params.len(), def, index)?;
                define_method(cx, ctor.raw(), member.name, f)?;
            }
            MemberKind::Getter | MemberKind::Setter => {
                let length = usize::from(member.kind == MemberKind::Setter);
                let f = native(cx, member.name, Some(call), length, def, index)?;
                let at = match accessors.iter().position(|a| a.0 == member.name) {
                    Some(at) => at,
                    None => {
                        accessors.push((member.name, None, None));
                        accessors.len() - 1
                    }
                };
                match member.kind {
                    MemberKind::Getter => accessors[at].1 = Some(f),
                    _ => accessors[at].2 = Some(f),
                }
            }
        }
    }
    for (name, get, set) in accessors {
        let cname = CString::new(name).unwrap_or_default();
        let (get, set) = (get.unwrap_or_default(), set.unwrap_or_default());
        // SAFETY: the property takes the functions.
        unsafe {
            let atom = qjs::JS_NewAtom(cx, cname.as_ptr());
            qjs::JS_DefinePropertyGetSet(
                cx,
                proto.raw(),
                atom,
                get.take(),
                set.take(),
                (qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_ENUMERABLE) as c_int,
            );
            qjs::JS_FreeAtom(cx, atom);
        }
    }
    // `dispose()` and `[Symbol.dispose]()`: one function.
    let dispose = native(cx, "dispose", Some(dispose), 0, def, 0)?;
    // SAFETY: the property takes its own reference.
    unsafe {
        qjs::JS_DefinePropertyValue(
            cx,
            proto.raw(),
            qjs::JS_ATOM_Symbol_dispose as _,
            qjs::JS_DupValue(cx, dispose.raw()),
            (qjs::JS_PROP_WRITABLE | qjs::JS_PROP_CONFIGURABLE) as c_int,
        );
    }
    define_method(cx, proto.raw(), "dispose", dispose)?;
    let tag = js::string(cx, def.name)?;
    // SAFETY: the property takes the string.
    unsafe {
        qjs::JS_DefinePropertyValue(
            cx,
            proto.raw(),
            qjs::JS_ATOM_Symbol_toStringTag as _,
            tag.take(),
            qjs::JS_PROP_CONFIGURABLE as c_int,
        );
    }
    Ok((proto, ctor))
}

// --- Calls -------------------------------------------------------------------------

/// The arguments of a native call.
fn args<'a>(argc: c_int, argv: *mut Raw) -> js::Args<'a> {
    // SAFETY: QuickJS passes `argc` live arguments.
    unsafe { js::Args::new(argc, argv) }
}

unsafe extern "C" fn construct(
    cx: Ctx,
    new_target: Raw,
    argc: c_int,
    argv: *mut Raw,
    magic: c_int,
) -> Raw {
    // QuickJS calls it with `new` only (`JS_CFUNC_constructor_magic`).
    let def = classes(cx).defs.borrow()[magic as usize];
    let Some(member) = def.constructor() else {
        let _ = js::type_error(
            cx,
            &format!("Illegal constructor: {} is made by its members", def.name),
        );
        return qjs::JS_EXCEPTION;
    };
    let host = CallHost::new(cx, UNDEFINED, new_target, args(argc, argv));
    host.run(member)
}

unsafe extern "C" fn call(
    cx: Ctx,
    this: Raw,
    argc: c_int,
    argv: *mut Raw,
    magic: c_int,
    opaque: *mut c_void,
) -> Raw {
    // SAFETY: the opaque of members' functions is their class's static
    // definition, the magic the member's index.
    let def = unsafe { &*(opaque as *const ClassDef) };
    let member = &def.members[magic as usize];
    let host = CallHost::new(cx, this, UNDEFINED, args(argc, argv));
    host.run(member)
}

/// A function running module function `f` in the JS call (owned, or the
/// exception).
pub(crate) fn sync_function(cx: Ctx, name: &str, f: SyncCall, length: usize) -> Raw {
    let cname = CString::new(name).unwrap_or_default();
    // SAFETY: the opaque is the function's code (a function pointer, as
    // large as a data pointer on every target), which needs no finalizer.
    unsafe {
        qjs::JS_NewCClosure(
            cx,
            Some(call_sync),
            cname.as_ptr(),
            None,
            length as c_int,
            0,
            f as *const () as *mut c_void,
        )
    }
}

unsafe extern "C" fn call_sync(
    cx: Ctx,
    this: Raw,
    argc: c_int,
    argv: *mut Raw,
    _magic: c_int,
    opaque: *mut c_void,
) -> Raw {
    // SAFETY: `sync_function` made the opaque from a `SyncCall`.
    let f = unsafe { std::mem::transmute::<*const (), SyncCall>(opaque as *const ()) };
    CallHost::new(cx, this, UNDEFINED, args(argc, argv)).run_sync(f)
}

/// Sends a call into Rust that runs as an op, with the call's `this` and
/// `args`: `make` converts them in this call into what the op runs (the
/// instances and callbacks among them ride in it). With `promise`, a
/// promise of its result, rejected when they do not convert; else (a
/// call returning `()`) `undefined`, a conversion error throws, and the
/// op asks for no reply.
pub(crate) fn send(
    cx: Ctx,
    this: Raw,
    args: js::Args<'_>,
    promise: bool,
    make: impl FnOnce(&dyn JsHost) -> Result<RustCall, Thrown>,
) -> Raw {
    CallHost::new(cx, this, UNDEFINED, args).send(promise, make)
}

/// The pending exception as a rejected promise (an uncatchable one, an
/// interrupt, stays thrown).
fn rejected_with_exception(cx: Ctx) -> Raw {
    let e = js::take_exception(cx);
    // SAFETY: a check of a live value.
    if unsafe { qjs::JS_IsUncatchableError(e.raw()) } {
        let _ = js::throw(cx, e);
        return qjs::JS_EXCEPTION;
    }
    match js::rejected(cx, e.raw()) {
        Ok(p) => p.take(),
        Err(Throw) => qjs::JS_EXCEPTION,
    }
}

unsafe extern "C" fn dispose(
    cx: Ctx,
    this: Raw,
    _argc: c_int,
    _argv: *mut Raw,
    _magic: c_int,
    opaque: *mut c_void,
) -> Raw {
    // SAFETY: the opaque of `dispose` is its class's static definition.
    let def = unsafe { &*(opaque as *const ClassDef) };
    // This class's objects only (a subclass's are).
    let Some(instance) = instance_of(cx, this).filter(|i| (i.def().type_id)() == (def.type_id)())
    else {
        let _ = js::type_error(
            cx,
            &format!(
                "{}.dispose: Illegal invocation: not a {}",
                def.name, def.name
            ),
        );
        return qjs::JS_EXCEPTION;
    };
    // The value's drop is the app's code: a panic in it throws.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| instance.dispose())) {
        Ok(Ok(())) => UNDEFINED,
        Ok(Err(message)) => {
            let _ = js::type_error(cx, &message);
            qjs::JS_EXCEPTION
        }
        Err(payload) => {
            let _ = throw_error(cx, &panic_message(payload));
            qjs::JS_EXCEPTION
        }
    }
}

/// Throws an `Error` with `message`.
/// The JS error `thrown` is: its class, its message and its properties
/// (Node's `code`, `syscall`, `path`, ...), as an own enumerable field each.
pub(crate) fn error_value(cx: Ctx, thrown: &Thrown) -> V {
    use nsh_core::element::ErrorClass;
    let (class, message, fields) = match thrown {
        Thrown::Type(m) => (ErrorClass::Type, m, &[][..]),
        Thrown::Range(m) => (ErrorClass::Range, m, &[][..]),
        Thrown::Error(m) => (ErrorClass::Error, m, &[][..]),
        Thrown::Fields(f) => (f.class, &f.message, &f.fields[..]),
    };
    let _ = match class {
        ErrorClass::Type => js::type_error(cx, message),
        ErrorClass::Range => js::range_error(cx, message),
        ErrorClass::Error => throw_error(cx, message),
    };
    let error = js::take_exception(cx);
    for (key, value) in fields {
        let value = V::own(cx, crate::host::json_to_js(cx, value));
        let _ = js::define(cx, error.raw(), key, value, true);
    }
    error
}

pub(crate) fn throw_error(cx: Ctx, message: &str) -> Throw {
    // SAFETY: a new error the exception takes.
    unsafe {
        let error = qjs::JS_NewError(cx);
        if let Ok(m) = js::string(cx, message) {
            qjs::JS_DefinePropertyValueStr(
                cx,
                error,
                c"message".as_ptr(),
                m.take(),
                (qjs::JS_PROP_WRITABLE | qjs::JS_PROP_CONFIGURABLE) as c_int,
            );
        }
        qjs::JS_Throw(cx, error);
    }
    Throw
}

/// The message of a panic's payload.
pub(crate) fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(s) => *s,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(s) => (*s).to_owned(),
            Err(_) => "a panic".to_owned(),
        },
    }
}

// --- The host ------------------------------------------------------------------------

/// A QuickJS value as the core's opaque [`JsRaw`].
pub(crate) fn to_raw(v: Raw) -> JsRaw {
    const { assert!(size_of::<Raw>() <= size_of::<JsRaw>()) };
    let mut out = JsRaw([0; 2]);
    // SAFETY: `Raw` is plain data that fits (checked above).
    unsafe { std::ptr::write_unaligned(&mut out as *mut JsRaw as *mut Raw, v) };
    out
}

/// The QuickJS value of a [`JsRaw`] made by [`to_raw`].
pub(crate) fn from_raw(v: JsRaw) -> Raw {
    // SAFETY: `to_raw` wrote a `Raw` there.
    unsafe { std::ptr::read_unaligned(&v as *const JsRaw as *const Raw) }
}

/// The JS side of a call into Rust (and of conversions outside one): the
/// context, the call's `this`, `new.target` and arguments. An operation
/// that throws leaves the exception pending and fails with a `PropError`;
/// the call then rethrows it.
pub(crate) struct CallHost<'a> {
    cx: Ctx,
    this: Raw,
    new_target: Raw,
    args: js::Args<'a>,
    /// A JS exception is pending (from an operation that threw).
    pending: Cell<bool>,
    /// The array items and fields read so far: a call reads at most
    /// [`crate::protocol::JSON_ENTRIES`], as JSON conversion does.
    entries: Cell<usize>,
}

impl<'a> CallHost<'a> {
    pub(crate) fn new(cx: Ctx, this: Raw, new_target: Raw, args: js::Args<'a>) -> Self {
        Self {
            cx,
            this,
            new_target,
            args,
            pending: Cell::new(false),
            entries: Cell::new(0),
        }
    }

    /// Counts `n` more entries read: an error past the budget.
    fn read(&self, n: usize) -> Result<(), PropError> {
        let total = self.entries.get().saturating_add(n);
        self.entries.set(total);
        if total > crate::protocol::JSON_ENTRIES {
            return Err(PropError(format!(
                "the value has more than {} entries",
                crate::protocol::JSON_ENTRIES
            )));
        }
        Ok(())
    }

    /// The `PropError` of an operation that threw (its exception stays
    /// pending).
    fn threw(&self) -> PropError {
        self.pending.set(true);
        PropError("a JS exception was thrown".to_owned())
    }

    fn checked(&self, r: R<V>) -> Result<JsRaw, PropError> {
        r.map(|v| to_raw(v.take())).map_err(|Throw| self.threw())
    }

    /// Runs `member` (catching a panic): its result, or the exception; an
    /// `async` one's promise.
    fn run(&self, member: &'static Member) -> Raw {
        match member.call {
            MemberCall::Sync(f) => self.run_sync(f),
            // A call returning a promise never throws: what its start
            // refuses (an argument, a grant, a quota) rejects.
            MemberCall::Async(start) | MemberCall::Start(start) => {
                self.send(true, |host| start(host).map(RustCall::Task))
            }
        }
    }

    /// Runs `f` in this call (catching a panic): its result, or the
    /// exception.
    fn run_sync(&self, f: SyncCall) -> Raw {
        let depth = &classes(self.cx).depth;
        depth.set(depth.get() + 1);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)))
            .unwrap_or_else(|payload| Err(Thrown::Error(panic_message(payload))));
        let depth = &classes(self.cx).depth;
        depth.set(depth.get() - 1);
        self.finish(result)
    }

    /// Sends the call `make` converts this call's values into as an op
    /// ([`send`]); with `promise`, what `make` refuses rejects the promise.
    fn send(
        &self,
        promise: bool,
        make: impl FnOnce(&dyn JsHost) -> Result<RustCall, Thrown>,
    ) -> Raw {
        let cx = self.cx;
        // The app's conversions: a panic in one fails the call.
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(self)))
            .unwrap_or_else(|payload| Err(Thrown::Error(panic_message(payload))));
        let run = match made {
            Ok(run) => {
                if self.pending.get() {
                    // Thrown by an operation whose error the code handled.
                    let _ = js::take_exception(cx);
                }
                run
            }
            Err(e) => {
                // Thrown (or rethrown) as a synchronous call's error, then
                // taken as the promise's.
                let thrown = self.finish(Err(e));
                return if promise {
                    rejected_with_exception(cx)
                } else {
                    thrown
                };
            }
        };
        // 0: no promise waits, so the core sends no reply.
        let call = if promise {
            crate::components::next_call(cx)
        } else {
            0
        };
        // Not queued (over the op limit): the call and what it holds go
        // here, before any promise is made.
        if let Err(e) = crate::dom::push_op(cx, nsh_core::Op::Rust(RustOp { call, run })) {
            return e;
        }
        if promise {
            crate::components::promise(cx, call)
        } else {
            UNDEFINED
        }
    }

    /// Whether an operation threw (its exception is pending).
    pub(crate) fn has_pending(&self) -> bool {
        self.pending.get()
    }

    /// Clears the exception an operation that failed left pending (its
    /// error was handled).
    pub(crate) fn clear_pending(&self) {
        if self.pending.replace(false) {
            let _ = js::take_exception(self.cx);
        }
    }

    /// The JS result of a call: its value or what it throws.    /// The JS result of a call: its value or what it throws.
    pub(crate) fn finish(&self, result: Result<JsRaw, Thrown>) -> Raw {
        let cx = self.cx;
        // A callback was interrupted: JS must not go on, whatever Rust
        // made of its `Err`.
        let interrupted = classes(cx).uncatchable.borrow_mut().take();
        if let Some(e) = interrupted {
            if let Ok(v) = result {
                self.free(v);
            }
            if self.pending.get() {
                let _ = js::take_exception(cx);
            }
            let _ = js::throw(cx, e);
            return qjs::JS_EXCEPTION;
        }
        match result {
            Ok(v) => {
                if self.pending.get() {
                    // Thrown by an operation whose error the code handled.
                    let _ = js::take_exception(cx);
                }
                from_raw(v)
            }
            Err(_) if self.pending.get() => qjs::JS_EXCEPTION,
            Err(thrown) => {
                let _ = js::throw(cx, error_value(cx, &thrown));
                qjs::JS_EXCEPTION
            }
        }
    }

    /// The object of `instance` with prototype `proto`, remembered.
    fn new_object(&self, proto: Raw, instance: Rc<dyn ClassInstance>) -> Result<JsRaw, PropError> {
        let wrappers = classes(self.cx).wrappers.clone();
        let k = key(&instance);
        let def = instance.def();
        let obj = web::instance_of_proto(
            self.cx,
            proto,
            ClassObject {
                instance,
                wrappers: wrappers.clone(),
            },
        )
        .map_err(|Throw| self.threw())?;
        wrappers.borrow_mut().insert(k, obj.raw());
        if def.interface {
            self.own_fields(def, &obj)?;
        }
        Ok(to_raw(obj.take()))
    }

    /// An interface's getters, read once as its object's own enumerable
    /// data properties (Node's `Stats`: `Object.keys`, spread and
    /// `JSON.stringify` see them); its methods stay on the prototype.
    fn own_fields(&self, def: &'static ClassDef, obj: &V) -> Result<(), PropError> {
        for member in def.members.iter().filter(|m| m.kind == MemberKind::Getter) {
            let MemberCall::Sync(get) = member.call else {
                continue;
            };
            // SAFETY: no arguments.
            let args = unsafe { js::Args::new(0, std::ptr::null_mut()) };
            let host = CallHost::new(self.cx, obj.raw(), UNDEFINED, args);
            let value = get(&host).map_err(|thrown| PropError(thrown.to_string()))?;
            js::define(
                self.cx,
                obj.raw(),
                member.name,
                V::own(self.cx, from_raw(value)),
                true,
            )
            .map_err(|Throw| self.threw())?;
        }
        Ok(())
    }
}

impl JsHost for CallHost<'_> {
    fn kind(&self, v: JsRaw) -> JsKind {
        let v = from_raw(v);
        // SAFETY: inline tag checks of a live value.
        unsafe {
            if qjs::JS_IsUndefined(v) {
                JsKind::Undefined
            } else if qjs::JS_IsNull(v) {
                JsKind::Null
            } else if qjs::JS_IsBool(v) {
                JsKind::Bool
            } else if qjs::JS_IsNumber(v) {
                JsKind::Number
            } else if qjs::JS_IsString(v) {
                JsKind::String
            } else if qjs::JS_IsArray(v) {
                JsKind::Array
            } else if qjs::JS_IsFunction(self.cx, v) {
                JsKind::Function
            } else if qjs::JS_IsObject(v) {
                JsKind::Object
            } else {
                JsKind::Other
            }
        }
    }

    fn bool(&self, v: JsRaw) -> Option<bool> {
        let v = from_raw(v);
        // SAFETY: a tag check and a conversion that cannot throw.
        unsafe { qjs::JS_IsBool(v).then(|| qjs::JS_ToBool(self.cx, v) == 1) }
    }

    fn number(&self, v: JsRaw) -> Option<f64> {
        let v = from_raw(v);
        // SAFETY: a tag check of a live value.
        if !unsafe { qjs::JS_IsNumber(v) } {
            return None;
        }
        js::to_number(self.cx, v).ok()
    }

    fn string(&self, v: JsRaw) -> Option<String> {
        let v = from_raw(v);
        // SAFETY: a tag check of a live value.
        if !unsafe { qjs::JS_IsString(v) } {
            return None;
        }
        js::to_string(self.cx, v).ok()
    }

    fn bytes(&self, v: JsRaw) -> Option<Vec<u8>> {
        let v = from_raw(v);
        let view = js::view(self.cx, v)?;
        if view.kind != Some(qjs::JSTypedArrayEnum_JS_TYPED_ARRAY_UINT8 as c_int) {
            return None;
        }
        // SAFETY: copied at once, before any JS can detach the buffer.
        Some(unsafe { js::bytes_of(self.cx, v) }?.to_vec())
    }

    fn len(&self, v: JsRaw) -> Result<Option<usize>, PropError> {
        let v = from_raw(v);
        // SAFETY: a tag check of a live value, then its length.
        let len = unsafe {
            if !qjs::JS_IsArray(v) {
                return Ok(None);
            }
            let mut len = 0i64;
            if qjs::JS_GetLength(self.cx, v, &mut len) < 0 {
                return Err(self.threw());
            }
            len.max(0) as usize
        };
        // The whole array counts at once: a sparse one is as long as it
        // says.
        self.read(len)?;
        Ok(Some(len))
    }

    fn index(&self, v: JsRaw, i: usize) -> Result<JsRaw, PropError> {
        // SAFETY: a property read of a live value (getters may run JS).
        let item = unsafe { qjs::JS_GetPropertyUint32(self.cx, from_raw(v), i as u32) };
        self.checked(V::checked(self.cx, item))
    }

    fn field(&self, v: JsRaw, key: &str) -> Result<JsRaw, PropError> {
        self.read(1)?;
        let v = from_raw(v);
        if js::is_nullish(v) {
            return Ok(to_raw(UNDEFINED));
        }
        self.checked(js::get(self.cx, v, key))
    }

    fn keys(&self, v: JsRaw) -> Result<Vec<String>, PropError> {
        let v = from_raw(v);
        if !js::is_object(v) {
            return Ok(Vec::new());
        }
        let mut table = std::ptr::null_mut();
        let mut len = 0;
        // SAFETY: v is a live object; QuickJS returns a table owned until
        // JS_FreePropertyEnum (a proxy's trap may run JS meanwhile).
        if unsafe {
            qjs::JS_GetOwnPropertyNames(
                self.cx,
                &mut table,
                &mut len,
                v,
                (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_ENUM_ONLY) as c_int,
            )
        } < 0
        {
            return Err(self.threw());
        }
        let keys = (|| {
            self.read(len as usize)?;
            let mut keys = Vec::with_capacity(len as usize);
            for i in 0..len as usize {
                // SAFETY: the table has `len` entries; JS_AtomToString
                // returns an owned string.
                let key = V::checked(self.cx, unsafe {
                    qjs::JS_AtomToString(self.cx, (*table.add(i)).atom)
                });
                let key = self.checked(key)?;
                let text = js::to_string(self.cx, from_raw(key));
                self.free(key);
                keys.push(text.map_err(|Throw| self.threw())?);
            }
            Ok(keys)
        })();
        // SAFETY: the table and length QuickJS returned above.
        unsafe { qjs::JS_FreePropertyEnum(self.cx, table, len) };
        keys
    }

    fn row_fields(
        &self,
        v: JsRaw,
        len: usize,
        keys: &mut Vec<SharedString>,
        visit: &mut dyn FnMut(usize, usize, RowField<'_>),
    ) -> Result<(), PropError> {
        // Names are atoms, interned integers: each new one is turned into
        // text once and given a key, and rows of the previous row's shape
        // (most arrays have one) are not looked up at all.
        let mut names = RowNames::new(self.cx);
        let mut shape: Vec<(qjs::JSAtom, usize)> = Vec::new();
        let array = from_raw(v);
        for i in 0..len {
            // SAFETY: a property read of a live value (getters may run JS).
            let item = unsafe { qjs::JS_GetPropertyUint32(self.cx, array, i as u32) };
            let item = V::checked(self.cx, item).map_err(|Throw| self.threw())?;
            if self.kind(to_raw(item.raw())) != JsKind::Object {
                continue;
            }
            let own = crate::dom::OwnKeys::of(self.cx, item.raw()).map_err(|_| self.threw())?;
            self.read(own.len())?;
            if !own.atoms().eq(shape.iter().map(|&(atom, _)| atom)) {
                shape.clear();
                for atom in own.atoms() {
                    let key = names.key(atom, keys).map_err(|Throw| self.threw())?;
                    shape.push((atom, key));
                }
            }
            for &(atom, key) in &shape {
                self.read(1)?;
                let field =
                    js::get_atom(self.cx, item.raw(), atom).map_err(|Throw| self.threw())?;
                let field = field.raw();
                // SAFETY: tag checks of a live value.
                if unsafe { qjs::JS_IsNumber(field) } {
                    if let Ok(n) = js::to_number(self.cx, field) {
                        visit(i, key, RowField::Number(n));
                    }
                } else if unsafe { qjs::JS_IsString(field) } {
                    js::with_usv_str(self.cx, field, |text| {
                        visit(i, key, RowField::String(text));
                    });
                }
            }
        }
        Ok(())
    }

    fn date(&self, v: JsRaw) -> Option<f64> {
        let v = from_raw(v);
        // SAFETY: a class check of a live value.
        if !unsafe { qjs::JS_IsDate(v) } {
            return None;
        }
        js::to_number(self.cx, v).ok()
    }

    fn class(&self, v: JsRaw) -> Option<JsClass> {
        let v = from_raw(v);
        if !js::is_object(v) {
            return None;
        }
        // SAFETY: class checks of a live object.
        unsafe {
            Some(if qjs::JS_IsArray(v) {
                JsClass::Array
            } else if qjs::JS_IsFunction(self.cx, v) {
                JsClass::Function
            } else if qjs::JS_IsDate(v) {
                JsClass::Date
            } else if qjs::JS_IsRegExp(v) {
                JsClass::RegExp
            } else if qjs::JS_IsMap(v) {
                JsClass::Map
            } else if qjs::JS_IsSet(v) {
                JsClass::Set
            } else if qjs::JS_IsError(v) {
                JsClass::Error
            } else if qjs::JS_IsArrayBuffer(v) {
                JsClass::ArrayBuffer
            } else if qjs::JS_IsDataView(v) {
                JsClass::View("DataView")
            } else if let Some(name) = typed_array_name(qjs::JS_GetTypedArrayType(v)) {
                JsClass::View(name)
            } else {
                JsClass::Object
            })
        }
    }

    fn same_value(&self, a: JsRaw, b: JsRaw) -> bool {
        // SAFETY: a comparison of two live values (it runs no JS).
        unsafe { qjs::JS_IsSameValue(self.cx, from_raw(a), from_raw(b)) }
    }

    fn buffer(&self, v: JsRaw) -> Option<Vec<u8>> {
        js::buffer_source(self.cx, from_raw(v))
    }

    fn iterate(&self, v: JsRaw) -> Result<Option<Vec<JsRaw>>, PropError> {
        let v = from_raw(v);
        if !js::is_iterable(self.cx, v).map_err(|Throw| self.threw())? {
            return Ok(None);
        }
        let mut items = Vec::new();
        let read = js::for_each(self.cx, v, |item| {
            items.push(item);
            Ok(())
        });
        read.map_err(|Throw| self.threw())?;
        self.read(items.len())?;
        Ok(Some(items.into_iter().map(|i| to_raw(i.take())).collect()))
    }

    fn invoke(&self, v: JsRaw, name: &str, args: &[JsRaw]) -> Result<JsRaw, PropError> {
        let args: Vec<Raw> = args.iter().map(|&a| from_raw(a)).collect();
        self.checked(js::invoke(self.cx, from_raw(v), name, &args))
    }

    fn to_json(&self, v: JsRaw) -> Result<JsonValue, PropError> {
        // SAFETY: a context reference and a dup for the converter.
        let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(self.cx)) };
        let value =
            unsafe { rquickjs::Value::from_raw(cx, qjs::JS_DupValue(self.cx, from_raw(v))) };
        crate::protocol::to_json(&value).map_err(|_| self.threw())
    }

    fn describe(&self, v: JsRaw) -> String {
        match self.kind(v) {
            JsKind::Undefined => "undefined".to_owned(),
            JsKind::Null => "null".to_owned(),
            JsKind::Bool => format!("{}", self.bool(v).unwrap_or(false)),
            JsKind::Number => match self.number(v).unwrap_or(f64::NAN) {
                n if n == f64::INFINITY => "Infinity".to_owned(),
                n if n == f64::NEG_INFINITY => "-Infinity".to_owned(),
                n => format!("{n}"),
            },
            JsKind::String => {
                let mut s = self.string(v).unwrap_or_default();
                if s.chars().count() > 40 {
                    s = s.chars().take(40).collect::<String>() + "…";
                }
                format!("{s:?}")
            }
            JsKind::Array => "an array".to_owned(),
            JsKind::Function => "a function".to_owned(),
            JsKind::Object => match instance_of(self.cx, from_raw(v)) {
                Some(i) => format!("a {}", i.def().name),
                None => "an object".to_owned(),
            },
            JsKind::Other => "a symbol or bigint".to_owned(),
        }
    }

    fn style(&self, v: JsRaw) -> Result<nsh_core::StylePatch, PropError> {
        // SAFETY: a context reference and a dup for the decoder.
        let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(self.cx)) };
        let value =
            unsafe { rquickjs::Value::from_raw(cx, qjs::JS_DupValue(self.cx, from_raw(v))) };
        // Decoding may run JS (getters): no borrow is held meanwhile.
        let mut warnings = crate::protocol::Warnings::deferred();
        let decoded = crate::protocol::style_patch(&value, &mut warnings);
        crate::dom::merge_warnings(self.cx, warnings);
        decoded.map_err(|_| self.threw())
    }

    fn node(&self, v: JsRaw) -> Option<nsh_core::NodeId> {
        crate::dom::node_id(self.cx, from_raw(v))
    }

    fn node_value(&self, id: nsh_core::NodeId) -> JsRaw {
        to_raw(crate::dom::node_value(self.cx, id))
    }

    fn animated_value(&self, v: JsRaw) -> Option<nsh_core::animation::NodeId> {
        crate::animated::value_id(self.cx, from_raw(v))
    }

    fn wrap_animated_value(
        &self,
        id: nsh_core::animation::NodeId,
        keep: Rc<dyn std::any::Any>,
    ) -> Result<JsRaw, PropError> {
        Ok(to_raw(crate::animated::wrap_value(self.cx, id, keep)))
    }

    fn instance(&self, v: JsRaw) -> Option<Rc<dyn ClassInstance>> {
        instance_of(self.cx, from_raw(v))
    }

    fn callback(&self, v: JsRaw) -> Option<Rc<dyn CallbackHandle>> {
        let v = from_raw(v);
        js::is_function(self.cx, v).then(|| new_callback(self.cx, v))
    }

    fn retain(&self, v: JsRaw) -> Option<Rc<dyn CallbackHandle>> {
        // The functions' table keeps any value; one that is no function is
        // only ever handed back (`value`) or answers a settling call
        // (`Callback::settling`), never called. A promise kept is handled:
        // Rust looks at how it settles (in a later turn), so its rejection
        // is reported to Rust, not as unhandled.
        js::mark_handled(self.cx, from_raw(v));
        Some(new_callback(self.cx, from_raw(v)))
    }

    fn owns_retained(&self, handle: &dyn CallbackHandle) -> bool {
        (handle as &dyn Any)
            .downcast_ref::<JsCallback>()
            .is_some_and(|callback| Rc::ptr_eq(&callback.functions, &classes(self.cx).functions))
    }

    fn free(&self, v: JsRaw) {
        // SAFETY: an owned value.
        unsafe { qjs::JS_FreeValue(self.cx, from_raw(v)) };
    }

    fn undefined(&self) -> JsRaw {
        to_raw(UNDEFINED)
    }

    fn null(&self) -> JsRaw {
        to_raw(js::NULL)
    }

    fn new_bool(&self, b: bool) -> JsRaw {
        to_raw(V::bool(b).take())
    }

    fn new_number(&self, n: f64) -> JsRaw {
        to_raw(V::num(n).take())
    }

    fn new_string(&self, s: &str) -> Result<JsRaw, PropError> {
        self.checked(js::string(self.cx, s))
    }

    fn new_bytes(&self, bytes: &[u8]) -> Result<JsRaw, PropError> {
        self.checked(js::uint8_array(self.cx, bytes))
    }

    fn new_file(
        &self,
        data: &nsh_core::ImageData,
        mime: &str,
        name: &str,
        last_modified: Option<std::time::SystemTime>,
    ) -> Result<JsRaw, PropError> {
        use crate::web::blob;
        let blob = blob::Blob::shared(data.clone(), mime.to_owned());
        let last_modified = last_modified
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or_else(blob::now_ms, |since| since.as_millis() as f64);
        self.checked(blob::new_file(
            self.cx,
            blob,
            name.to_owned(),
            last_modified,
        ))
    }

    fn new_blob(&self, data: &nsh_core::ImageData, mime: &str) -> Result<JsRaw, PropError> {
        use crate::web::blob;
        let blob = blob::Blob::shared(data.clone(), mime.to_owned());
        self.checked(blob::new_blob(self.cx, blob))
    }

    fn new_date(&self, millis: f64) -> Result<JsRaw, PropError> {
        // SAFETY: JS_NewDate returns an owned Date of this live context.
        self.checked(V::checked(self.cx, unsafe {
            qjs::JS_NewDate(self.cx, millis)
        }))
    }

    fn new_array(&self, items: Vec<JsRaw>) -> Result<JsRaw, PropError> {
        let items = items
            .into_iter()
            .map(|i| V::own(self.cx, from_raw(i)))
            .collect();
        self.checked(js::new_array(self.cx, items))
    }

    fn new_object(&self) -> Result<JsRaw, PropError> {
        self.checked(js::new_object(self.cx))
    }

    fn set_field(&self, obj: JsRaw, key: &str, value: JsRaw) -> Result<(), PropError> {
        let value = V::own(self.cx, from_raw(value));
        js::define(self.cx, from_raw(obj), key, value, true).map_err(|Throw| self.threw())
    }

    fn json(&self, v: &JsonValue) -> Result<JsRaw, PropError> {
        Ok(to_raw(crate::host::json_to_js(self.cx, v)))
    }

    fn new_function(&self, f: Box<dyn Fn()>) -> Result<JsRaw, PropError> {
        self.checked(js::closure(self.cx, Vec::new(), move |_, _, _| {
            f();
            Ok(V::undefined())
        }))
    }

    fn new_signal(&self, value: JsRaw) -> Result<(JsRaw, JsRaw), PropError> {
        let (read, handle) = crate::reactive::rust_signal(self.cx, from_raw(value));
        let write = js::closure(self.cx, Vec::new(), move |cx, _, args| {
            // What an effect of the write threw is the app's, reported as
            // uncaught: Rust's post only hears whether JS has the signal.
            let live = crate::reactive::write_live(cx, handle, args.get(0)).unwrap_or_else(|()| {
                js::report_exception(cx);
                true
            });
            Ok(V::bool(live))
        });
        match self.checked(write) {
            Ok(write) => Ok((to_raw(read), write)),
            Err(e) => {
                // SAFETY: an owned value.
                unsafe { qjs::JS_FreeValue(self.cx, read) };
                Err(e)
            }
        }
    }

    fn wrap(&self, instance: Rc<dyn ClassInstance>) -> Result<JsRaw, PropError> {
        let existing = classes(self.cx)
            .wrappers
            .borrow()
            .get(&key(&instance))
            .copied();
        if let Some(obj) = existing {
            // SAFETY: a live object (it leaves the table when finalized).
            return Ok(to_raw(unsafe { qjs::JS_DupValue(self.cx, obj) }));
        }
        let (proto, _) = built(self.cx, instance.def()).map_err(|Throw| self.threw())?;
        self.new_object(proto.raw(), instance)
    }

    fn arg(&self, i: usize) -> JsRaw {
        to_raw(self.args.get(i))
    }

    fn this(&self) -> JsRaw {
        to_raw(self.this)
    }

    fn system(&self) -> nsh_core::element::System {
        let shared = crate::dom::shared(self.cx);
        nsh_core::element::System::new(
            std::sync::Arc::new(shared.system_access.borrow().clone()),
            shared.system_data_dir.borrow().clone(),
            shared.system_paths.borrow().clone(),
            shared.system_quotas.clone(),
        )
        .with_locals(shared.system_locals.clone())
        .with_asset_base(shared.system_asset_base.borrow().clone())
        .with_exit(shared.system_exit_handler.borrow().clone())
        .with_websocket(shared.system_websocket.borrow().clone())
        .with_refuse_connections(shared.system_refuse_connections.borrow().clone())
        .with_filesystem(shared.system_filesystem.borrow().clone())
        .with_updater(shared.system_updater.borrow().clone())
        .with_app_url(shared.system_app_url.borrow().clone())
        .with_media_session(shared.system_media_session.borrow().clone())
        // What `fetch`'s relative URLs resolve against, media's `//` too.
        .with_base_url(
            crate::web::web(self.cx)
                .base_url
                .as_ref()
                .map(|url| url.as_str().into()),
        )
        // SAFETY: a short read of the live renderer state.
        .with_os(unsafe { (*crate::state::state(self.cx)).dom.os() })
        .with_clipboard_images(crate::env::current(self.cx).clipboard_images)
    }

    fn image_blob(&self, url: &str) -> Option<(std::sync::Arc<str>, nsh_core::ImageData)> {
        // The same key and bytes a host `<Image>`'s `src` gets.
        crate::web::blob::resolve_image_url(self.cx, url)
    }

    fn blob_bytes(&self, url: &str) -> Option<nsh_core::ImageData> {
        crate::web::blob::resolve_blob_bytes(self.cx, url)
    }

    fn start_task(&self, task: nsh_core::element::TaskStart) {
        // Past the op limit the app is stopped: the task goes with it.
        let op = nsh_core::Op::Rust(RustOp {
            call: 0,
            run: RustCall::Task(task),
        });
        if crate::dom::push_op(self.cx, op).is_err() {
            let _ = js::take_exception(self.cx);
        }
    }

    fn on_cleanup(&self, f: Box<dyn FnOnce()>) -> Box<dyn FnOnce()> {
        let cx = self.cx;
        // Cleared when the JS function goes (it ran and its owner let it
        // go, or the VM went): the release then has nothing to find, and
        // until then the function's address is its own.
        struct Alive(Rc<Cell<bool>>);
        impl Drop for Alive {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let alive = Rc::new(Cell::new(true));
        let guard = Alive(alive.clone());
        let f = RefCell::new(Some(f));
        let cleanup = js::closure(cx, Vec::new(), move |_, _, _| {
            let _alive = &guard;
            if let Some(f) = f.borrow_mut().take() {
                f();
            }
            Ok(V::undefined())
        });
        let Ok(cleanup) = cleanup else {
            let _ = js::take_exception(cx);
            return Box::new(|| {});
        };
        let raw = cleanup.raw();
        // The reactive owner the call runs under, or the module's run
        // (hot reload); otherwise the VM's end runs the module's teardown.
        if crate::reactive::has_owner(cx) {
            // SAFETY: no other reference to the graph is held here.
            let owner = unsafe { crate::reactive::graph(cx) }.owner();
            let mut callback = cleanup.raw();
            // SAFETY: one borrowed callback; the owner duplicates it.
            let result = unsafe { crate::reactive::on_cleanup(cx, UNDEFINED, 1, &mut callback) };
            // SAFETY: on_cleanup's owned result.
            unsafe { qjs::JS_FreeValue(cx, result) };
            drop(cleanup);
            Box::new(move || {
                if !alive.get() {
                    return;
                }
                // SAFETY: the function lives, and so does its VM; a release
                // (outside JS, or a `Stop` JS calls) holds no other
                // reference to the graph.
                let removed = unsafe { crate::reactive::graph(cx) }
                    .remove_cleanup(owner, |c| js::same(*c, raw));
                if let Some(removed) = removed {
                    // SAFETY: the owner's reference, taken back.
                    unsafe { qjs::JS_FreeValue(cx, removed) };
                }
            })
        } else {
            crate::hot::undo_on_rerun(cx, cleanup);
            Box::new(move || {
                if alive.get() {
                    drop(crate::hot::forget_undo(cx, raw));
                }
            })
        }
    }

    fn construct(&self, instance: Rc<dyn ClassInstance>) -> Result<JsRaw, PropError> {
        let (proto, _) = built(self.cx, instance.def()).map_err(|Throw| self.threw())?;
        // `new.target`'s prototype: a subclass's objects are its own.
        let target = if js::is_object(self.new_target) {
            js::get(self.cx, self.new_target, "prototype").map_err(|Throw| self.threw())?
        } else {
            V::undefined()
        };
        let proto = if js::is_object(target.raw()) {
            target
        } else {
            proto
        };
        self.new_object(proto.raw(), instance)
    }
}

// --- Callbacks ----------------------------------------------------------------------

/// The JS functions Rust's callbacks hold, by key: one reference each,
/// freed when the callback goes or, with whatever Rust still holds, with
/// the context.
#[derive(Default)]
pub(crate) struct Functions {
    /// Null once the context is gone.
    cx: Cell<Ctx>,
    values: RefCell<FxHashMap<u64, Raw>>,
    next: Cell<u64>,
}

impl Functions {
    /// Frees the functions (the context goes): callbacks Rust still holds
    /// do nothing after.
    fn free_all(&self) {
        let cx = self.cx.replace(std::ptr::null_mut());
        let values: Vec<Raw> = self.values.borrow_mut().drain().map(|(_, v)| v).collect();
        if !cx.is_null() {
            for v in values {
                // SAFETY: references the table owned.
                unsafe { qjs::JS_FreeValue(cx, v) };
            }
        }
    }
}

/// A JS function as Rust keeps it.
pub(crate) struct JsCallback {
    functions: Rc<Functions>,
    key: u64,
    posts: Posts,
}

impl JsCallback {
    /// The function and its context, while the context lives.
    fn value(&self) -> Option<(Ctx, Raw)> {
        let cx = self.functions.cx.get();
        if cx.is_null() {
            return None;
        }
        let v = *self.functions.values.borrow().get(&self.key)?;
        Some((cx, v))
    }

    /// The function, for the collector (nothing while the table is busy).
    fn peek(&self) -> Option<Raw> {
        self.functions
            .values
            .try_borrow()
            .ok()?
            .get(&self.key)
            .copied()
    }
}

impl Drop for JsCallback {
    fn drop(&mut self) {
        self.release();
    }
}

impl JsCallback {
    /// Lets go of the function (calls after find it gone).
    fn release(&self) {
        let cx = self.functions.cx.get();
        // Taken out first: freeing it may finalize objects whose callbacks
        // leave the table too.
        let v = self
            .functions
            .values
            .try_borrow_mut()
            .ok()
            .and_then(|mut values| values.remove(&self.key));
        if let Some(v) = v
            && !cx.is_null()
        {
            // SAFETY: the reference the table owned.
            unsafe { qjs::JS_FreeValue(cx, v) };
        }
    }
}

impl CallbackHandle for JsCallback {
    fn value(&self, host: &dyn nsh_core::element::JsHost) -> Option<JsRaw> {
        if !host.owns_retained(self) {
            return None;
        }
        let (cx, v) = JsCallback::value(self)?;
        // SAFETY: a new reference for the caller, of a value the table owns.
        Some(to_raw(unsafe { qjs::JS_DupValue(cx, v) }))
    }

    fn call_now(&self, call: JsCall) {
        let Some((cx, _)) = self.value() else {
            // The function or the VM is gone: the call is dropped (its
            // reply says so).
            return;
        };
        if web::finalizing() {
            // A drop in a finalizer: QuickJS is collecting garbage, and no
            // JS may run in it.
            call.reply(Err(
                "a JS function cannot be called while JS collects garbage (a value dropped \
                 by the collector): use `post`"
                    .to_owned()
                    .into(),
            ));
            return;
        }
        // SAFETY: reading the context's opaque pointer.
        if crate::state::state(cx).is_null() {
            // The VM is being torn down.
            return;
        }
        assert!(
            classes(cx).depth.get() > 0,
            "`Callback::call` runs the function inside a synchronous call from JS; \
             elsewhere (in a task) use `post` or `call_async`"
        );
        run_call(cx, call);
    }

    fn post(&self, call: JsCall) {
        // Posted inside a synchronous call from JS: its place in the queue
        // waits for an op after the ones JS sent before, so it runs after
        // what they post. Not from a finalizer: an op is a JS value's
        // work, and QuickJS is collecting garbage (it queues as it is).
        if !web::finalizing()
            && let Some((cx, _)) = self.value()
            // SAFETY: reading the context's opaque pointer.
            && !crate::state::state(cx).is_null()
            && classes(cx).depth.get() > 0
        {
            let place = self.posts.park(call);
            let op = nsh_core::Op::Rust(RustOp {
                call: 0,
                run: RustCall::Post(place),
            });
            if crate::dom::push_op(cx, op).is_err() {
                // Over the op limit (the VM stops): the dropped op released
                // the place.
                let _ = js::take_exception(cx);
            }
            return;
        }
        self.posts.post(call);
    }
}

/// A callback holding JS function `v`.
pub(crate) fn new_callback(cx: Ctx, v: Raw) -> Rc<dyn CallbackHandle> {
    let c = classes(cx);
    let functions = c.functions.clone();
    functions.cx.set(cx);
    let key = functions.next.get() + 1;
    functions.next.set(key);
    // SAFETY: the table owns the new reference.
    let v = unsafe { qjs::JS_DupValue(cx, v) };
    functions.values.borrow_mut().insert(key, v);
    Rc::new(JsCallback {
        functions,
        key,
        posts: c.posts.clone(),
    })
}

/// The message of what JS threw.
fn message_of(cx: Ctx, e: Raw) -> String {
    if js::is_object(e)
        && let Ok(m) = js::get(cx, e, "message")
        && let Ok(Some(m)) = js::opt_string(cx, m.raw())
    {
        return m;
    }
    let message = js::to_string(cx, e).unwrap_or_else(|_| "an exception".to_owned());
    let _ = js::take_exception(cx);
    message
}

/// What `e`, thrown, is: its message, for an `Error` its stack, and for a
/// traced call the value as JSON ([`thrown_json`]).
fn thrown_of(cx: Ctx, e: Raw, traced: bool) -> Exception {
    let stack = js::is_object(e)
        .then(|| js::get(cx, e, "stack").ok())
        .flatten()
        .and_then(|s| js::opt_string(cx, s.raw()).ok().flatten())
        .filter(|s| !s.is_empty());
    let _ = js::take_exception(cx);
    let thrown = if traced { thrown_json(cx, e) } else { None };
    let mut exception = Exception::from(message_of(cx, e));
    exception.stack = stack;
    exception.thrown = thrown;
    exception
}

/// `e`, thrown, as JSON for checks of it ([`Exception::thrown`]): an
/// object's own enumerable properties (an `Error`'s `code`, ...) with its
/// `name` and `message` when they are strings, any other value as itself.
/// Only a traced call's reply asks for it (`nsh/test`'s checks): it runs
/// the app's getters and walks the whole value. `None` when converting it
/// throws (a getter, a cycle, a value too large), which is dropped; an
/// uncatchable error (an interrupt) stays pending.
fn thrown_json(cx: Ctx, e: Raw) -> Option<JsonValue> {
    // SAFETY: a context reference and a dup the value owns.
    let rcx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(cx)) };
    // SAFETY: as above.
    let value = unsafe { rquickjs::Value::from_raw(rcx, qjs::JS_DupValue(cx, e)) };
    let failed = || {
        let e = js::take_exception(cx);
        // SAFETY: a check of a live value.
        if unsafe { qjs::JS_IsUncatchableError(e.raw()) } {
            let _ = js::throw(cx, e);
        }
        None
    };
    // An `Error` is an object whose type rquickjs reports apart
    // (`Type::Exception`): its own properties are read as an object's.
    let converted = match value.as_object() {
        Some(object) if value.type_of() == rquickjs::Type::Exception => object
            .props::<String, rquickjs::Value>()
            .filter_map(|entry| match entry {
                Ok((_, item))
                    if matches!(
                        item.type_of(),
                        rquickjs::Type::Undefined
                            | rquickjs::Type::Function
                            | rquickjs::Type::Symbol
                    ) =>
                {
                    None
                }
                Ok((key, item)) => Some(crate::protocol::to_json(&item).map(|v| (key, v))),
                Err(e) => Some(Err(e)),
            })
            .collect::<rquickjs::Result<serde_json::Map<_, _>>>()
            .map(JsonValue::Object),
        _ => crate::protocol::to_json(&value),
    };
    let Ok(mut json) = converted else {
        return failed();
    };
    if let (JsonValue::Object(fields), Some(object)) = (&mut json, value.as_object()) {
        // `name` comes from the prototype, `message` is not enumerable:
        // read as JS reads them.
        for key in ["name", "message"] {
            if fields.contains_key(key) {
                continue;
            }
            match object.get::<_, rquickjs::Value>(key) {
                Ok(v) => {
                    if let Some(text) = v.as_string().and_then(|s| s.to_string().ok()) {
                        fields.insert(key.to_owned(), JsonValue::String(text));
                    }
                }
                Err(_) => return failed(),
            }
        }
    }
    Some(json)
}

/// The keys [`CallHost::row_fields`] gave the names it met, by atom: each
/// atom held (so no other name takes its number while it is listed here)
/// until this is dropped.
struct RowNames {
    cx: Ctx,
    keys: FxHashMap<qjs::JSAtom, usize>,
}

impl RowNames {
    fn new(cx: Ctx) -> Self {
        Self {
            cx,
            keys: FxHashMap::default(),
        }
    }

    /// The key of name `atom` (borrowed), its text pushed to `keys` when
    /// it is a new name. Atoms spelling the same text (a lone surrogate
    /// reads as U+FFFD) share its key.
    fn key(&mut self, atom: qjs::JSAtom, keys: &mut Vec<SharedString>) -> R<usize> {
        if let Some(&key) = self.keys.get(&atom) {
            return Ok(key);
        }
        // SAFETY: a live atom; JS_AtomToString returns an owned string.
        let name = V::checked(self.cx, unsafe { qjs::JS_AtomToString(self.cx, atom) })?;
        let name = js::to_string(self.cx, name.raw())?;
        let key = match keys.iter().position(|k| **k == *name) {
            Some(key) => key,
            None => {
                keys.push(SharedString::from(name));
                keys.len() - 1
            }
        };
        // SAFETY: a live atom; the reference taken is freed on drop.
        self.keys
            .insert(unsafe { qjs::JS_DupAtom(self.cx, atom) }, key);
        Ok(key)
    }
}

impl Drop for RowNames {
    fn drop(&mut self) {
        for &atom in self.keys.keys() {
            // SAFETY: the references `key` took.
            unsafe { qjs::JS_FreeAtom(self.cx, atom) };
        }
    }
}

/// A host for conversions outside a call.
pub(crate) fn host_outside_calls<'a>(cx: Ctx) -> CallHost<'a> {
    CallHost::new(cx, UNDEFINED, UNDEFINED, args(0, std::ptr::null_mut()))
}

/// Runs `call` of a callback of this context: its reply gets the result
/// (a promise's, when it settles) or the message of what it threw; without
/// a reply, what it throws is reported as uncaught.
pub(crate) fn run_call(cx: Ctx, mut call: JsCall) {
    let callback = call.callback().clone();
    let function = (callback.as_ref() as &dyn Any)
        .downcast_ref::<JsCallback>()
        .and_then(JsCallback::value)
        .filter(|(c, _)| *c == cx);
    let Some((_, function)) = function else {
        call.reply(Err("the function belongs to another VM".to_owned().into()));
        return;
    };
    let function = V::dup(cx, function);
    let host = host_outside_calls(cx);
    let args = match call.args(&host) {
        Ok(args) => args
            .into_iter()
            .map(|a| V::own(cx, from_raw(a.into_raw())))
            .collect::<Vec<V>>(),
        Err(e) => {
            if host.pending.get() {
                let _ = js::take_exception(cx);
            }
            call.reply(Err(e.0.into()));
            return;
        }
    };
    let raws: Vec<Raw> = args.iter().map(V::raw).collect();
    let called = if call.settles() && !js::is_function(cx, function.raw()) {
        // A value in place of a function (`Callback::settling`) answers
        // itself, a promise what it settles to.
        Ok(V::dup(cx, function.raw()))
    } else {
        js::call(cx, function.raw(), UNDEFINED, &raws)
    };
    match called {
        Ok(result) => {
            if !call.wants_reply() {
                return;
            }
            // SAFETY: a tag check of a live value.
            if call.settles() && unsafe { qjs::JS_IsPromise(result.raw()) } {
                let waiting = Rc::new(RefCell::new(Some(call)));
                let rejected = waiting.clone();
                let reacted = js::upon(
                    cx,
                    result.raw(),
                    Vec::new(),
                    move |cx, _, value| {
                        if let Some(call) = waiting.borrow_mut().take() {
                            let host = host_outside_calls(cx);
                            call.reply(Ok(JsIn::new(&host, to_raw(value))));
                            // What converting the value threw (the reply has
                            // the error).
                            if host.pending.get() {
                                let _ = js::take_exception(cx);
                            }
                        }
                        Ok(())
                    },
                    move |cx, _, reason| {
                        if let Some(call) = rejected.borrow_mut().take() {
                            let traced = call.traced();
                            call.reply(Err(thrown_of(cx, reason, traced)));
                        }
                        Ok(())
                    },
                );
                if reacted.is_err() {
                    js::report_exception(cx);
                }
                return;
            }
            call.reply(Ok(JsIn::new(&host, to_raw(result.raw()))));
            if host.pending.get() {
                let _ = js::take_exception(cx);
            }
        }
        Err(Throw) => {
            let e = js::take_exception(cx);
            // SAFETY: a check of a live value.
            if unsafe { qjs::JS_IsUncatchableError(e.raw()) } {
                // Kept for the call around it to rethrow.
                let message = message_of(cx, e.raw());
                classes(cx).uncatchable.borrow_mut().get_or_insert(e);
                call.reply(Err(message.into()));
            } else if call.wants_reply() {
                let traced = call.traced();
                call.reply(Err(thrown_of(cx, e.raw(), traced)));
            } else {
                js::report(cx, e);
            }
        }
    }
}

/// Runs the JS calls Rust queued ([`nsh_core::element::Callback::post`],
/// `call_async`), in order. Those queued meanwhile wait for the next turn.
/// An uncatchable exception (an interrupt) stops them: it is pending when
/// this fails, and the calls left are dropped.
pub(crate) fn run_posted(cx: Ctx) -> R<()> {
    let calls = classes(cx).posts.take_calls();
    for call in calls {
        // The app's conversions (the arguments, the result) run here, with
        // nothing around to catch a panic: it is logged, and the call
        // dropped (its reply says so).
        if let Err(payload) =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_call(cx, call)))
        {
            let _ = js::take_exception(cx);
            log::error!(target: "js", "a posted call panicked: {}", panic_message(payload));
        }
        let interrupted = classes(cx).uncatchable.borrow_mut().take();
        if let Some(e) = interrupted {
            return Err(js::throw(cx, e));
        }
    }
    Ok(())
}

/// Whether JS calls Rust queued are waiting.
pub(crate) fn has_posted(cx: Ctx) -> bool {
    classes(cx).posts.has_calls()
}

/// No JS runs any more: the queued calls are dropped, and so are those
/// posted later (their replies say JS stopped).
pub(crate) fn close(cx: Ctx) {
    classes(cx).posts.close();
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{cell::Cell, rc::Rc};

    use nsh_core::{
        element::{Answer, PropError, Registry},
        prelude::*,
    };

    use crate::{Host, HostOptions};

    thread_local! {
        /// The `Tally`s dropped so far on this thread (each test runs on
        /// one, with its own host).
        pub(crate) static DROPPED: Cell<usize> = const { Cell::new(0) };
    }

    thread_local! {
        /// The cleanups `Tally.guard` registered that ran.
        static CLEANED: Cell<usize> = const { Cell::new(0) };
    }

    thread_local! {
        /// The callbacks `Tally.keep` keeps.
        static KEPT: std::cell::RefCell<Vec<Callback>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(crate) fn dropped() -> usize {
        DROPPED.with(Cell::get)
    }

    /// A tally kept in Rust.
    #[class]
    pub(crate) struct Tally {
        count: i64,
        log: Vec<String>,
        badge: Option<Instance<Token>>,
        on_change: Option<Callback<i64>>,
    }

    impl Drop for Tally {
        fn drop(&mut self) {
            DROPPED.with(|d| d.set(d.get() + 1));
        }
    }

    #[derive(Clone, Copy, PartialEq, Debug, PropEnum)]
    pub(crate) enum Step {
        Up,
        Down,
    }

    /// A change.
    #[derive(Clone, PartialEq, Debug, JsObject)]
    pub(crate) struct Change {
        /// By how much.
        by: i64,
        step: Option<Step>,
    }

    #[class]
    impl Tally {
        /// Starts at `start` (0 when left out).
        pub(crate) fn new(start: Option<i64>) -> Self {
            Tally {
                count: start.unwrap_or(0),
                log: Vec::new(),
                badge: None,
                on_change: None,
            }
        }

        /// Adds `by`; the new count.
        pub(crate) fn add(&mut self, by: i64) -> i64 {
            self.count += by;
            self.log.push(format!("+{by}"));
            if let Some(listener) = &self.on_change {
                let _ = listener.call(self.count);
            }
            self.count
        }

        /// Applies the changes; the log.
        pub(crate) fn apply(&mut self, changes: Vec<Change>) -> Vec<String> {
            for c in changes {
                let by = if c.step == Some(Step::Down) {
                    -c.by
                } else {
                    c.by
                };
                self.add(by);
            }
            self.log.clone()
        }

        /// The last change, as a change.
        pub(crate) fn last(&self) -> Option<Change> {
            self.log.last().map(|l| Change {
                by: l.trim_start_matches('+').parse().unwrap_or(0),
                step: Some(Step::Up),
            })
        }

        /// The count.
        #[getter]
        pub(crate) fn count(&self) -> i64 {
            self.count
        }

        #[setter]
        pub(crate) fn set_count(&mut self, count: i64) {
            self.count = count;
        }

        /// A tally from `"12"`; throws on anything else.
        pub(crate) fn parse(text: String) -> Result<Tally, String> {
            Ok(Tally::new(Some(
                text.trim()
                    .parse()
                    .map_err(|_| format!("not a number: {text}"))?,
            )))
        }

        /// Panics.
        pub(crate) fn explode(&self) {
            panic!("boom");
        }

        /// Adds `other`'s count; the new count.
        pub(crate) fn absorb(&mut self, other: &Tally) -> i64 {
            self.add(other.count)
        }

        /// Keeps `token`.
        pub(crate) fn pin(&mut self, token: Option<Instance<Token>>) {
            self.badge = token;
        }

        /// The token kept.
        #[getter]
        pub(crate) fn badge(&self) -> Option<Instance<Token>> {
            self.badge.clone()
        }

        /// Calls `listener` with each new count.
        pub(crate) fn watch(&mut self, listener: Option<Callback<i64>>) {
            self.on_change = listener;
        }

        /// Tells the listener the count in the next turn.
        pub(crate) fn announce(&self) {
            if let Some(listener) = &self.on_change {
                listener.post(self.count);
            }
        }

        /// `items` sorted by `compare`.
        pub(crate) fn sort(
            mut items: Vec<String>,
            compare: Callback<(String, String), f64>,
        ) -> Result<Vec<String>, String> {
            let mut failed = None;
            items.sort_by(|a, b| match compare.call((a.clone(), b.clone())) {
                Ok(order) => order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal),
                Err(e) => {
                    failed.get_or_insert(e);
                    std::cmp::Ordering::Equal
                }
            });
            match failed {
                Some(e) => Err(e),
                None => Ok(items),
            }
        }

        /// Keeps `callback` until [`Tally::forget`] (a root).
        pub(crate) fn keep(callback: Callback) {
            KEPT.with(|k| k.borrow_mut().push(callback));
        }

        /// Drops the kept callbacks.
        pub(crate) fn forget() {
            KEPT.with(|k| k.borrow_mut().clear());
        }

        /// Counts a cleanup when the call's owner goes; `release` takes it
        /// back at once.
        pub(crate) fn guard(release: bool, cx: CallCx<'_>) {
            let cleanup = cx.on_cleanup(|| CLEANED.with(|c| c.set(c.get() + 1)));
            if release {
                cleanup.release();
            }
        }

        /// Raises `token`'s id.
        pub(crate) fn bump(token: &mut Token) -> u32 {
            token.id += 1;
            token.id
        }

        /// Values whose third does not convert.
        pub(crate) fn flaky(&self) -> Vec<Flaky> {
            vec![Flaky(true), Flaky(true), Flaky(false)]
        }
    }

    /// A value that converts to an object, or fails to.
    pub(crate) struct Flaky(bool);

    impl JsValue for Flaky {
        fn ts_type(_types: &mut nsh_core::element::TsTypes) -> String {
            "object".into()
        }

        fn from_js(_value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
            Ok(Flaky(true))
        }

        fn to_js<'a>(
            &self,
            host: &'a dyn nsh_core::element::JsHost,
        ) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
            if !self.0 {
                return Err(PropError("flaky".to_owned()));
            }
            Ok(nsh_core::element::JsOwned::new(host, host.new_object()?))
        }
    }

    /// Its drop panics.
    #[class]
    pub(crate) struct Bomb;

    impl Drop for Bomb {
        fn drop(&mut self) {
            panic!("bomb drop");
        }
    }

    #[class]
    impl Bomb {
        pub(crate) fn new() -> Self {
            Bomb
        }
    }

    /// Made by its members only.
    #[class]
    pub(crate) struct Token {
        id: u32,
    }

    #[class]
    impl Token {
        /// A token.
        pub(crate) fn mint(id: u32) -> Token {
            Token { id }
        }

        #[getter]
        pub(crate) fn id(&self) -> u32 {
            self.id
        }
    }

    thread_local! {
        /// What `Tools.listen` keeps.
        static LISTENER: std::cell::RefCell<Option<Callback<String>>> = const { std::cell::RefCell::new(None) };
    }

    /// A tagged union crossing the QuickJS boundary.
    #[derive(Debug, PartialEq, JsObject)]
    #[prop(tag = "kind", exact)]
    pub(crate) enum TaggedChange {
        #[prop(alias = "edit")]
        Update {
            id: u32,
            #[prop(skip_none)]
            note: Option<String>,
            #[prop(default = 1)]
            version: u32,
        },
        Bytes {
            data: Vec<u8>,
        },
        Reset,
    }

    /// Functions JS calls.
    #[module]
    pub(crate) struct Tools;

    #[module]
    impl Tools {
        /// The sum, at once.
        pub(crate) fn sum(values: Vec<f64>) -> f64 {
            values.iter().sum()
        }

        /// `text` as a number; throws on anything else.
        pub(crate) fn parse(text: String) -> Result<i64, String> {
            text.parse().map_err(|_| format!("not a number: {text}"))
        }

        /// Keeps `listener`.
        pub(crate) fn listen(listener: Callback<String>) {
            LISTENER.with(|l| *l.borrow_mut() = Some(listener));
        }

        /// Tells the listener `text` in the next turn.
        pub(crate) fn tell(text: String) {
            LISTENER.with(|l| {
                if let Some(listener) = &*l.borrow() {
                    listener.post(text);
                }
            });
        }

        /// Makes a signal (outside the reactive graph: it panics).
        pub(crate) fn signal_here() {
            let _ = signal(0);
        }

        /// A tally at `count`.
        pub(crate) fn tally(count: i64) -> Instance<Tally> {
            Instance::new(Tally::new(Some(count)))
        }

        /// An op (a promise of the length).
        pub(crate) fn measure(text: String, cx: &mut ModuleCx) -> usize {
            let _ = cx;
            text.len()
        }

        /// An op taking an instance.
        pub(crate) fn keep_op(tally: Instance<Tally>, cx: &mut ModuleCx) {
            let _ = (tally, cx);
        }

        /// Posts a value whose conversion panics to `f`.
        pub(crate) fn post_brittle(f: Callback<Brittle>) {
            f.post(Brittle);
        }

        /// Counts list entries per key across the JS boundary (`HashMap` in, `BTreeMap` out).
        pub(crate) fn count_values(
            input: std::collections::HashMap<String, Vec<String>>,
        ) -> std::collections::BTreeMap<String, u32> {
            input
                .into_iter()
                .map(|(k, v)| (k, v.len() as u32))
                .collect()
        }

        /// Round-trips a map of binary buffers (`Record<string, Uint8Array>`).
        pub(crate) fn echo_bytes(
            input: std::collections::BTreeMap<String, Vec<u8>>,
        ) -> std::collections::BTreeMap<String, Vec<u8>> {
            input
        }

        /// Echoes a tagged enum across the JS boundary.
        pub(crate) fn echo_change(change: TaggedChange) -> TaggedChange {
            change
        }
    }

    /// A value whose conversion to JS panics.
    pub(crate) struct Brittle;

    impl JsValue for Brittle {
        fn ts_type(_types: &mut nsh_core::element::TsTypes) -> String {
            "object".into()
        }

        fn from_js(_value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
            Ok(Brittle)
        }

        fn to_js<'a>(
            &self,
            _host: &'a dyn nsh_core::element::JsHost,
        ) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
            panic!("brittle");
        }
    }

    /// A value whose drop panics.
    pub(crate) struct Grenade;

    impl Drop for Grenade {
        fn drop(&mut self) {
            panic!("grenade");
        }
    }

    impl JsValue for Grenade {
        fn ts_type(_types: &mut nsh_core::element::TsTypes) -> String {
            "object".into()
        }

        fn from_js(_value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
            Ok(Grenade)
        }

        fn to_js<'a>(
            &self,
            host: &'a dyn nsh_core::element::JsHost,
        ) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
            Ok(nsh_core::element::JsOwned::new(host, host.null()))
        }
    }

    /// An event whose data panics as it converts.
    struct BrittleEvent;

    impl nsh_core::element::EventToJs for BrittleEvent {
        fn name(&self) -> &'static str {
            "brittle"
        }

        fn data_js<'a>(
            &self,
            _host: &'a dyn nsh_core::element::JsHost,
        ) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
            panic!("brittle event");
        }
    }

    thread_local! {
        /// What `Asker.ask` awaits; what `Noisy`'s drops saw.
        static ANSWERS: std::cell::RefCell<Vec<Answer<Result<i64, String>>>> =
            const { std::cell::RefCell::new(Vec::new()) };
        static NOISE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
        static WATCHERS: Cell<usize> = const { Cell::new(0) };
    }

    /// A value whose reading panics.
    pub(crate) struct Panicky;

    impl JsValue for Panicky {
        fn ts_type(_types: &mut nsh_core::element::TsTypes) -> String {
            "unknown".into()
        }

        fn from_js(_value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
            panic!("panicky");
        }

        fn to_js<'a>(
            &self,
            host: &'a dyn nsh_core::element::JsHost,
        ) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
            Ok(nsh_core::element::JsOwned::new(host, host.undefined()))
        }
    }

    /// Calls JS functions later.
    #[class]
    pub(crate) struct Asker;

    #[class]
    impl Asker {
        /// Asks `question` in the next turn; the answer kept for the test.
        pub(crate) fn ask(question: Callback<(), i64>) {
            let answer = question.call_async(());
            ANSWERS.with(|a| a.borrow_mut().push(answer));
        }

        /// Asks for a change in the next turn.
        pub(crate) fn ask_change(question: Callback<(), Change>) {
            drop(question.call_async(()));
        }

        /// Asks for a value whose reading panics.
        pub(crate) fn ask_panicky(question: Callback<(), Panicky>) {
            drop(question.call_async(()));
        }

        /// Calls `f` at once, and goes on whatever it did.
        pub(crate) fn call_through(f: Callback<(), i64>) -> i64 {
            f.call(()).unwrap_or(-1)
        }
    }

    /// Calls and posts its callback as it drops.
    #[class]
    pub(crate) struct Noisy {
        on_drop: Callback<String>,
    }

    impl Drop for Noisy {
        fn drop(&mut self) {
            let called = self.on_drop.call("drop".to_owned());
            NOISE.with(|n| n.borrow_mut().push(format!("{called:?}")));
            self.on_drop.post("posted".to_owned());
        }
    }

    #[class]
    impl Noisy {
        pub(crate) fn new(on_drop: Callback<String>) -> Self {
            Noisy { on_drop }
        }
    }

    thread_local! {
        /// What `Shouter`s' drops got from calling the kept callbacks.
        static SHOUTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Calls and posts the callbacks `Tally.keep` keeps as it drops (ones
    /// it does not own: they live on).
    #[class]
    pub(crate) struct Shouter {
        watcher: Option<Callback>,
    }

    impl Drop for Shouter {
        fn drop(&mut self) {
            KEPT.with(|k| {
                for f in k.borrow().iter() {
                    let called = f.call(());
                    SHOUTS.with(|s| s.borrow_mut().push(format!("{called:?}")));
                    f.post(());
                }
            });
        }
    }

    #[class]
    impl Shouter {
        pub(crate) fn new() -> Self {
            Shouter { watcher: None }
        }

        /// Keeps `f`.
        pub(crate) fn watch(&mut self, f: Callback) {
            self.watcher = Some(f);
        }
    }

    /// Shows a `u32` prop.
    #[derive(Default)]
    pub(crate) struct Meter;

    #[derive(Clone, PartialEq, Props)]
    pub(crate) struct MeterProps {
        #[prop(default)]
        level: nsh_core::element::Prop<u32>,
    }

    impl Component for Meter {
        type Props = MeterProps;
        type Event = NoEvent;

        fn view(props: MeterProps, _: Scope<NoEvent>) -> impl IntoElement {
            text(move || format!("level {}", props.level.get()))
        }
    }

    /// A type named `Instance` that is not a class's.
    mod gpu {
        pub(crate) struct Instance;
    }

    /// An alias of a callback type.
    type Listener = Option<Callback<i64>>;

    /// Keeps callbacks in fields of several types.
    #[class]
    pub(crate) struct Watcher {
        on: Listener,
        _gpu: gpu::Instance,
        shared: Rc<std::cell::RefCell<Vec<Callback>>>,
    }

    impl Drop for Watcher {
        fn drop(&mut self) {
            WATCHERS.with(|w| w.set(w.get() + 1));
        }
    }

    #[class]
    impl Watcher {
        pub(crate) fn new(on: Callback<i64>) -> Self {
            Watcher {
                on: Some(on),
                _gpu: gpu::Instance,
                shared: Rc::default(),
            }
        }

        /// Keeps `f` in the shared list (a root: what it reaches stays).
        pub(crate) fn share(&mut self, f: Callback) {
            self.shared.borrow_mut().push(f);
        }

        /// Calls the listener.
        pub(crate) fn fire(&self, n: i64) {
            if let Some(on) = &self.on {
                let _ = on.call(n);
            }
        }
    }

    /// The set the tests import as `test/classes`.
    pub(crate) fn registry() -> Registry {
        let mut r = Registry::ui_set("test/classes");
        r.class::<Tally>()
            .class::<Token>()
            .class::<Bomb>()
            .class::<Asker>()
            .class::<Noisy>()
            .class::<Watcher>()
            .class::<Shouter>()
            .module::<Tools>()
            .register::<Meter>();
        r
    }

    pub(crate) fn host() -> Host {
        Host::with_options(HostOptions {
            ui_sets: vec![registry()],
            ..HostOptions::default()
        })
        .unwrap()
    }

    /// Runs `code` (a module importing the classes); the texts it shows
    /// with `show(...)`.
    pub(crate) fn run(host: &Host, code: &str) -> Result<Vec<String>, String> {
        host.eval_source(&format!(
            "import {{ text as show }} from \"nsh:rt\";\nimport {{ Tally, Token, Bomb, Asker, Noisy, Watcher, Shouter, Tools }} from \"test/classes\";\n{code}"
        ))
        .map_err(|e| e.message)?;
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        host.apply_posts(&mut ops);
        Ok(ops
            .into_iter()
            .filter_map(|op| match op {
                nsh_core::Op::CreateText { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .collect())
    }

    fn retained_test_rows(host: &Host) -> nsh_core::element::Rows {
        use nsh_core::element::{JsOwned, JsValue};

        host.with_raw(|cx| {
            let call = super::host_outside_calls(cx);
            // SAFETY: this closure owns access to the host's live context;
            // JsOwned releases the global's reference through that same host.
            let global = JsOwned::new(
                &call,
                super::to_raw(unsafe { rquickjs::qjs::JS_GetGlobalObject(cx) }),
            );
            let value = global.get().field("retainedRows").unwrap();
            nsh_core::element::Rows::from_js(value.get()).unwrap()
        })
    }

    fn retained_row_label(host: &Host, row: nsh_core::element::RowRef) -> Option<String> {
        use nsh_core::element::Ret;

        host.with_raw(|cx| {
            let call = super::host_outside_calls(cx);
            row.into_js(&call)
                .unwrap()
                .get()
                .field("label")
                .unwrap()
                .get()
                .as_string()
        })
    }

    #[test]
    fn retained_rows_refresh_non_column_fields() {
        use nsh_core::element::{Ret, Runtime, signal};

        let host = host();
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        host.eval_source(
            "globalThis.retainedRows = [{n: 1, label: 'same', meta: {id: 2}, enabled: false}];",
        )
        .unwrap();
        let rows = signal(retained_test_rows(&host));

        host.eval_source(
            "globalThis.retainedRows = [{n: 1, label: 'same', meta: {id: 3}, enabled: true}];",
        )
        .unwrap();
        rows.set(retained_test_rows(&host));
        host.eval_source("delete globalThis.retainedRows;").unwrap();
        host.collect_garbage();
        let row = rows.get().row(0).unwrap();
        host.with_raw(|cx| {
            let call = super::host_outside_calls(cx);
            let value = row.into_js(&call).unwrap();
            let meta = value.get().field("meta").unwrap();
            assert_eq!(meta.get().field("id").unwrap().get().as_number(), Some(3.0));
            assert_eq!(
                value.get().field("enabled").unwrap().get().as_bool(),
                Some(true)
            );
        });
    }

    #[test]
    fn retained_rows_reject_other_hosts_and_outlive_their_vm_harmlessly() {
        use nsh_core::element::{JsKind, Ret};

        let source = host();
        let destination = host();
        source
            .eval_source("globalThis.retainedRows = [{label: 'source'}];")
            .unwrap();
        let row = retained_test_rows(&source).row(0).unwrap();
        assert_eq!(
            retained_row_label(&source, row.clone()).as_deref(),
            Some("source")
        );
        destination.with_raw(|cx| {
            let call = super::host_outside_calls(cx);
            let rejected = row.clone().into_js(&call).unwrap();
            assert_eq!(rejected.get().kind(), JsKind::Undefined);
        });
        // Rejection neither consumes nor frees the source's retained value.
        assert_eq!(
            retained_row_label(&source, row.clone()).as_deref(),
            Some("source")
        );
        drop(source);
        destination.with_raw(|cx| {
            let call = super::host_outside_calls(cx);
            assert_eq!(row.into_js(&call).unwrap().get().kind(), JsKind::Undefined);
        });
        destination.collect_garbage();
    }

    #[test]
    fn construct_call_get_and_set() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const t = new Tally(3);
            show(String(t.add(2) + 1));
            show(String(t.count));
            t.count = 10;
            show(String(t.add(1)));
            show(String(new Tally().count));
            show(String(t instanceof Tally));
            show(Object.prototype.toString.call(t));
            show(JSON.stringify(t.apply([{ by: 2 }, { by: 5, step: "down" }])));
            show(JSON.stringify(t.last()));
            const p = Tally.parse(" 12 ");
            show(String(p instanceof Tally) + " " + p.count);
            const k = Token.mint(7);
            show(String(k.id) + " " + (k instanceof Token));
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "6",
                "5",
                "11",
                "0",
                "true",
                "[object Tally]",
                r#"["+2","+1","+2","+-5"]"#,
                r#"{"by":-5,"step":"up"}"#,
                "true 12",
                "7 true",
            ]
        );
    }

    #[test]
    fn wrong_arguments_errors_and_panics_throw() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const t = new Tally(1);
            const msg = (f) => { try { f(); return "no throw"; } catch (e) { return `${e.name}: ${e.message}`; } };
            show(msg(() => t.add("x")));
            show(msg(() => t.apply([{ by: "2" }])));
            show(msg(() => t.apply([{ step: "up" }])));
            show(msg(() => t.apply([{ by: 1, step: "sideways" }])));
            show(msg(() => Tally.parse("abc")));
            show(msg(() => t.explode()));
            show(msg(() => Tally(1)));
            show(msg(() => Tally.call({}, 6)));
            show(msg(() => Tally.call(Token, 7)));
            show(msg(() => new Token()));
            show(msg(() => Tally.prototype.add.call({}, 1)));
            show(msg(() => { t.count = "x"; }));
            show(String(t.count));
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "TypeError: Tally.add: `by`: expected a number, got \"x\"",
                "TypeError: Tally.apply: `changes`: [0]: `by`: expected a number, got \"2\"",
                "TypeError: Tally.apply: `changes`: [0]: `by` is missing",
                "TypeError: Tally.apply: `changes`: [0]: `step`: expected one of \"up\" | \"down\", got \"sideways\"",
                "Error: not a number: abc",
                "Error: boom",
                "TypeError: must be called with new",
                "TypeError: must be called with new",
                "TypeError: must be called with new",
                "TypeError: Illegal constructor: Token is made by its members",
                "TypeError: Tally.add: Illegal invocation: not a Tally",
                "TypeError: Tally.count: `count`: expected a number, got \"x\"",
                "1",
            ]
        );
    }

    #[test]
    fn instances_are_arguments_and_results() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const msg = (f) => { try { f(); return "no throw"; } catch (e) { return `${e.name}: ${e.message}`; } };
            const a = new Tally(2), b = new Tally(3);
            show(String(a.absorb(b)));
            show(msg(() => a.absorb(a)));
            const k = Token.mint(7);
            a.pin(k);
            show(String(a.badge === k) + " " + a.badge.id);
            show(String(Tally.bump(k)) + " " + a.badge.id);
            show(msg(() => a.absorb(k)));
            show(msg(() => a.pin({})));
            a.pin(Token.mint(9));
            globalThis.a = a;
            a.pin(undefined);
            show(String(a.badge));
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "5",
                "TypeError: Tally.absorb: `other`: Tally used re-entrantly",
                "true 7",
                "8 8",
                "TypeError: Tally.absorb: `other`: expected a Tally, got a Token",
                "TypeError: Tally.pin: `token`: expected a Token, got an object",
                "null",
            ]
        );
    }

    #[test]
    fn an_instance_rust_keeps_gets_a_new_object_after_its_own_is_collected() {
        let host = host();
        run(
            &host,
            r#"
            globalThis.a = new Tally(1);
            let k = Token.mint(9);
            k.extra = "on the object";
            a.pin(k);
            k = null;
            show(String(a.badge.extra));
            "#,
        )
        .unwrap();
        host.collect_garbage();
        let shown = run(
            &host,
            "show(`${a.badge.id} ${a.badge.extra} ${a.badge === a.badge}`);",
        )
        .unwrap();
        assert_eq!(shown, ["9 undefined true"]);
    }

    #[test]
    fn released_cleanups_leave_their_owner() {
        let host = host();
        host.with_raw(|raw| {
            // SAFETY: the host owns the live context for this closure.
            let cx = unsafe { rquickjs::Ctx::from_raw(std::ptr::NonNull::new_unchecked(raw)) };
            crate::reactive::install_globals(&cx);
        });
        run(
            &host,
            r#"
            globalThis.dispose = __nsh_reactive.createRoot((dispose) => {
                Tally.guard(false);
                for (let i = 0; i < 5; i++) Tally.guard(true);
                return dispose;
            });
            "#,
        )
        .unwrap();
        assert_eq!(CLEANED.with(Cell::get), 0);
        run(&host, "dispose();").unwrap();
        // Only the cleanup never released ran.
        assert_eq!(CLEANED.with(Cell::get), 1);
    }

    #[test]
    fn callbacks_are_called_on_the_spot_and_later() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const msg = (f) => { try { f(); return "no throw"; } catch (e) { return `${e.name}: ${e.message}`; } };
            show(Tally.sort(["b", "c", "a"], (x, y) => x < y ? -1 : x > y ? 1 : 0).join(""));
            show(msg(() => Tally.sort(["b", "a"], () => { throw new Error("no order"); })));
            show(msg(() => Tally.sort(["b", "a"], 3)));
            const t = new Tally(1);
            const seen = [];
            t.watch((n) => {
                seen.push(n);
                try { t.count; } catch (e) { seen.push(e.message); }
            });
            t.add(2);
            show(seen.join(","));
            t.announce();
            show(String(seen.length));
            globalThis.seen = seen;
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "abc",
                "Error: no order",
                "TypeError: Tally.sort: `compare`: expected a function, got 3",
                "3,Tally used re-entrantly",
                "2",
            ]
        );
        // The post runs in the next turn.
        host.run_posted_without_core();
        assert_eq!(
            run(&host, "show(seen.join(','));").unwrap(),
            ["3,Tally used re-entrantly,3"]
        );
    }

    #[test]
    fn a_cycle_through_a_kept_callback_is_collected() {
        let host = host();
        let before = dropped();
        run(
            &host,
            r#"
            (() => {
                const t = new Tally(1);
                t.watch(() => t.count);
            })();
            "#,
        )
        .unwrap();
        assert_eq!(dropped(), before, "the cycle waits for the collector");
        host.collect_garbage();
        assert_eq!(
            dropped(),
            before + 1,
            "the instance's callback was reported"
        );
        // Kept elsewhere, a callback is a root.
        run(
            &host,
            r#"
            (() => {
                const t = new Tally(1);
                Tally.keep(() => t.count);
            })();
            "#,
        )
        .unwrap();
        host.collect_garbage();
        assert_eq!(
            dropped(),
            before + 1,
            "a kept callback keeps what it reaches"
        );
        run(&host, "Tally.forget();").unwrap();
        host.collect_garbage();
        assert_eq!(dropped(), before + 2);
    }

    /// `answer`, now.
    fn poll(answer: &mut Answer<Result<i64, String>>) -> Option<Result<i64, String>> {
        use std::future::Future;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match std::pin::Pin::new(answer).poll(&mut cx) {
            std::task::Poll::Ready(v) => Some(v),
            std::task::Poll::Pending => None,
        }
    }

    #[test]
    fn calls_queued_for_a_stopped_vm_are_dropped_and_say_so() {
        let host = host();
        run(&host, "Asker.ask(() => 1); Tally.keep(() => {});").unwrap();
        host.stop("over a quota".to_owned());
        host.run_posted_without_core();
        let stopped = Some(Err("the JS function was not called (JS stopped)".to_owned()));
        let mut answers = ANSWERS.with(|a| std::mem::take(&mut *a.borrow_mut()));
        assert_eq!(poll(&mut answers[0]), stopped);
        // Posted after it stopped: dropped at once.
        let mut late = KEPT.with(|k| k.borrow()[0].call_async(()));
        use std::future::Future;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert_eq!(
            std::pin::Pin::new(&mut late).poll(&mut cx),
            std::task::Poll::Ready(Err("the JS function was not called (JS stopped)".to_owned()))
        );
        Tally::forget();
    }

    #[test]
    fn a_reply_that_throws_or_panics_leaves_no_exception_behind() {
        let host = host();
        run(
            &host,
            r#"
            Asker.askChange(async () => ({ get by() { throw new Error("no"); } }));
            Asker.askPanicky(async () => 1);
            "#,
        )
        .unwrap();
        host.run_posted_without_core();
        host.run_jobs();
        assert!(!host.has_exception());
        assert_eq!(run(&host, "show('alive');").unwrap(), ["alive"]);
    }

    #[test]
    fn an_interrupted_callback_stops_the_call_around_it() {
        let host = Host::with_options(HostOptions {
            ui_sets: vec![registry()],
            limits: nsh_core::js::Limits {
                load_budget: std::time::Duration::from_millis(100),
                ..Default::default()
            },
            ..HostOptions::default()
        })
        .unwrap();
        let interrupted = run(
            &host,
            "globalThis.after = Asker.callThrough(() => { for (;;) {} });",
        );
        assert!(interrupted.is_err(), "the script was stopped");
        assert_eq!(
            run(&host, "show(String(globalThis.after));").unwrap(),
            ["undefined"]
        );
    }

    #[test]
    fn a_drop_reaching_its_callbacks_finds_them_gone_when_collected() {
        let host = host();
        run(
            &host,
            r#"
            globalThis.heard = [];
            (() => {
                const n = new Noisy((what) => { heard.push(what); return n; });
            })();
            "#,
        )
        .unwrap();
        host.collect_garbage();
        host.run_posted_without_core();
        assert_eq!(run(&host, "show(heard.join(','));").unwrap(), [""]);
        assert_eq!(
            NOISE.with(|n| std::mem::take(&mut *n.borrow_mut())),
            ["Err(\"the JS function was not called (JS stopped)\")"]
        );
        // Dropped with the VM: the same.
        run(&host, "globalThis.kept = new Noisy(() => {});").unwrap();
        drop(host);
        assert_eq!(
            NOISE.with(|n| std::mem::take(&mut *n.borrow_mut())),
            ["Err(\"the JS function was not called (JS stopped)\")"]
        );
    }

    #[test]
    fn a_drop_in_a_collection_runs_no_js_and_posts_without_an_op() {
        let host = host();
        // Cycles only the collector frees (each through its own callback),
        // then a callback allocating enough for it to run inside a
        // synchronous call: the drops call and post a live function there.
        let shown = run(
            &host,
            r#"
            globalThis.heard = 0;
            Tally.keep(() => { heard++; return 1; });
            for (let i = 0; i < 20; i++) {
                const n = new Shouter();
                n.watch(() => n);
            }
            show(String(Asker.callThrough(() => {
                const junk = [];
                for (let i = 0; i < 300000; i++) junk.push({ i });
                return junk.length;
            })));
            "#,
        )
        .unwrap();
        assert_eq!(shown, ["300000"]);
        let shouts = SHOUTS.with(|s| std::mem::take(&mut *s.borrow_mut()));
        // (The loop's last binding may outlive it.)
        assert!(shouts.len() >= 19, "collected in the call: {shouts:?}");
        assert!(
            shouts
                .iter()
                .all(|s| s.contains("cannot be called while JS collects garbage")),
            "{shouts:?}"
        );
        // The posts were queued as they were (no op), and run now.
        host.run_posted_without_core();
        assert_eq!(
            run(&host, "show(String(heard));").unwrap(),
            [shouts.len().to_string()]
        );
        assert!(!host.has_exception());
        Tally::forget();
    }

    #[test]
    fn a_context_makes_as_many_classes_as_constructors_can_name() {
        use nsh_core::element::Class as _;
        let host = host();
        // As if 32768 classes were made: the next one's index does not fit
        // its constructor's magic.
        host.with_raw(|cx| {
            super::classes(cx)
                .defs
                .borrow_mut()
                .extend(std::iter::repeat_n(Token::DEF, 32768));
        });
        // Importing the set makes its classes: the import fails.
        let message = run(&host, "show(\"imported\");").unwrap_err();
        assert!(
            message.contains(": a context makes at most 32768 Rust classes"),
            "{message}"
        );
    }

    #[test]
    fn fields_are_traced_by_their_types() {
        let host = host();
        let before = WATCHERS.with(Cell::get);
        run(
            &host,
            r#"
            (() => {
                const w = new Watcher(() => w);
                w.fire(1);
            })();
            "#,
        )
        .unwrap();
        host.collect_garbage();
        assert_eq!(
            WATCHERS.with(Cell::get),
            before + 1,
            "the alias's callback was traced"
        );
        // A shared list is not traced: a root, kept with what it reaches.
        run(
            &host,
            r#"
            (() => {
                const w = new Watcher(() => 0);
                w.share(() => w);
            })();
            "#,
        )
        .unwrap();
        host.collect_garbage();
        assert_eq!(
            WATCHERS.with(Cell::get),
            before + 1,
            "the shared callback is a root"
        );
    }

    #[test]
    fn callbacks_rust_keeps_outlive_their_vm_harmlessly() {
        let host = host();
        run(&host, "Tally.keep(() => 1);").unwrap();
        drop(host);
        Tally::forget();
    }

    /// An op that cannot be sent lets go of what it holds.
    #[test]
    fn an_op_that_is_not_sent_drops_what_it_holds() {
        let host = Host::with_options(HostOptions {
            ui_sets: vec![registry()],
            limits: nsh_core::js::Limits {
                max_op_values: 40,
                ..Default::default()
            },
            ..HostOptions::default()
        })
        .unwrap();
        let _ = host.eval_source(
            "import { Tally, Tools } from \"test/classes\";\n\
             let t = new Tally(1); for (let i = 0; i < 100; i++) { try { Tools.keepOp(t); } catch (e) {} }\n\
             t = null;",
        );
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let sent = ops
            .iter()
            .filter(|op| matches!(op, nsh_core::Op::Rust(_)))
            .count();
        assert!(sent < 100, "the op queue filled up");
        let before = dropped();
        host.collect_garbage();
        assert_eq!(dropped(), before, "the ops sent hold the tally");
        drop(ops);
        assert_eq!(dropped(), before + 1, "nothing else holds it");
    }

    #[test]
    fn panics_in_what_the_core_hands_back_stay_in_rust() {
        use nsh_core::element::{JsEvent, RustOp};
        let host = host();
        host.eval_source(
            "import { Tools } from \"test/classes\";\n\
             globalThis.seen = [];\n\
             Tools.measure(\"a\").then((v) => seen.push(`resolved ${v}`), (e) => seen.push(e.message));\n\
             Tools.postBrittle(() => seen.push(\"called\"));",
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let call = ops
            .iter()
            .find_map(|op| match op {
                nsh_core::Op::Rust(RustOp { call, .. }) if *call != 0 => Some(*call),
                _ => None,
            })
            .expect("the op's promise");
        host.apply_posts(&mut ops);
        drop(ops);
        // The result's conversion panics: the promise rejects with it.
        host.deliver(JsEvent::Reply {
            call,
            result: Ok(Box::new(Brittle)),
        });
        // Nobody waits for this one: the value drops there, and panics.
        host.deliver(JsEvent::Reply {
            call: 999,
            result: Ok(Box::new(Grenade)),
        });
        // An event no handler waits for drops unconverted (its data would
        // panic as it converts).
        host.deliver(JsEvent::Component {
            host: 2,
            event: Box::new(BrittleEvent),
        });
        // A posted call's arguments panic as they convert: logged, and the
        // function is not called.
        host.run_posted();
        host.run_jobs();
        assert!(!host.has_exception());
        assert_eq!(run(&host, "show(seen.join(','));").unwrap(), ["brittle"]);
    }

    #[test]
    fn a_post_whose_op_is_lost_holds_back_no_later_post() {
        let host = host();
        host.eval_source(
            "import { Tools } from \"test/classes\";\n\
             globalThis.heard = [];\n\
             Tools.listen((text) => heard.push(text));\n\
             Tools.tell(\"parked\");",
        )
        .unwrap();
        // The op holding the post's place goes without being applied.
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        assert!(ops.iter().any(|op| matches!(
            op,
            nsh_core::Op::Rust(nsh_core::element::RustOp {
                run: nsh_core::element::RustCall::Post(_),
                ..
            })
        )));
        drop(ops);
        // Posted later, outside a call: both run, in order.
        LISTENER.with(|l| {
            if let Some(listener) = &*l.borrow() {
                listener.post("later".to_owned());
            }
        });
        host.run_posted();
        assert_eq!(
            run(&host, "show(heard.join(','));").unwrap(),
            ["parked,later"]
        );
        LISTENER.with(|l| l.borrow_mut().take());
    }

    #[test]
    fn a_prop_of_the_wrong_type_is_a_warning_as_a_host_props_is() {
        let host = host();
        host.eval_source(
            "import { mount } from \"nsh\";\n\
             import { Meter } from \"test/classes\";\n\
             mount(() => Meter({ level: 1.5, testID: \"meter\", focusable: false }));",
        )
        .unwrap();
        assert!(host.warned("Meter.level: expected an integer that fits u32, got 1.5"));
        // The other props are set; the bad one is not sent.
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        assert!(ops.iter().any(|op| matches!(
            op,
            nsh_core::Op::SetProp { prop: nsh_core::Prop::TestId(Some(id)), .. } if &**id == "meter"
        )));
        assert!(ops.iter().any(|op| matches!(
            op,
            nsh_core::Op::SetProp {
                prop: nsh_core::Prop::Focusable(Some(false)),
                ..
            }
        )));
        assert!(!ops.iter().any(|op| matches!(
            op,
            nsh_core::Op::SetProp {
                prop: nsh_core::Prop::RustProp("level", _),
                ..
            }
        )));
        assert!(!host.has_exception());
    }

    #[test]
    fn functions_without_a_context_run_in_the_call() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const msg = (f) => { try { f(); return "no throw"; } catch (e) { return `${e.name}: ${e.message}`; } };
            show(String(Tools.sum([1, 2, 3.5]) + 1));
            show(String(Tools.parse("42") + 1));
            show(msg(() => Tools.parse("x")));
            show(msg(() => Tools.sum("x")));
            const t = Tools.tally(4);
            show(`${t instanceof Tally} ${t.count}`);
            show(String(Tools.measure("abc") instanceof Promise));
            show(msg(() => Tools.signalHere()));
            globalThis.heard = [];
            Tools.listen((text) => heard.push(text));
            Tools.tell("hello");
            show(String(heard.length));
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "7.5",
                "43",
                "Error: not a number: x",
                "TypeError: Tools.sum: `values`: expected an array, got \"x\"",
                "true 4",
                "true",
                "Error: no reactive runtime: signals are used on the engine thread, while components run",
                "0",
            ]
        );
        host.run_posted_without_core();
        assert_eq!(run(&host, "show(heard.join(','));").unwrap(), ["hello"]);
        LISTENER.with(|l| l.borrow_mut().take());
    }

    /// Generic `HashMap<String, V>` and `BTreeMap<String, V>` round-trip
    /// through QuickJS end to end, including `Uint8Array` values, `__proto__`
    /// own-property safety, and key-scoped errors (including `undefined`).
    #[test]
    fn generic_maps_cross_quickjs_boundary() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const msg = (f) => { try { f(); return "no throw"; } catch (e) { return `${e.name}: ${e.message}`; } };
            const counts = Tools.countValues({ b: [], a: ["x", "y"] });
            show(Object.keys(counts).join(","));
            show(`${counts.a},${counts.b}`);
            const bytes = Tools.echoBytes({ bin: new Uint8Array([1, 2, 255]) });
            show(`${bytes.bin instanceof Uint8Array} ${Array.from(bytes.bin).join(",")}`);
            const protoInput = Object.defineProperty({}, "__proto__", {
                value: ["ok"],
                enumerable: true,
            });
            const protoOut = Tools.countValues(protoInput);
            show(`${Object.getPrototypeOf(protoOut) === Object.prototype} ${Object.hasOwn(protoOut, "__proto__")} ${protoOut["__proto__"]}`);
            show(msg(() => Tools.countValues({ bad: undefined })));
            show(msg(() => Tools.countValues(42)));
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "a,b",
                "2,0",
                "true 1,2,255",
                "true true 1",
                "TypeError: Tools.countValues: `input`: `bad`: expected an array, got undefined",
                "TypeError: Tools.countValues: `input`: expected an object, got 42",
            ]
        );
    }

    /// An op returning `()` is a plain call: `undefined`, a wrong argument
    /// throws in the call, and its op asks for no reply (call 0). One
    /// returning a value is a promise, which a wrong argument rejects.
    #[test]
    fn ops_returning_nothing_are_plain_calls() {
        use nsh_core::element::RustOp;
        let host = host();
        host.eval_source(
            "import { text as show } from \"nsh:rt\";\n\
             import { Tally, Tools } from \"test/classes\";\n\
             const msg = (f) => { try { return String(f()); } catch (e) { return `threw ${e.name}: ${e.message}`; } };\n\
             show(msg(() => Tools.keepOp(new Tally(1))));\n\
             show(msg(() => Tools.keepOp(5)));\n\
             const measured = Tools.measure(5);\n\
             show(String(measured instanceof Promise));\n\
             measured.catch((e) => show(`rejected ${e.name}: ${e.message}`));",
        )
        .unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        host.run_jobs();
        ops.extend(host.take_ops().ops);
        let calls: Vec<u32> = ops
            .iter()
            .filter_map(|op| match op {
                nsh_core::Op::Rust(RustOp { call, .. }) => Some(*call),
                _ => None,
            })
            .collect();
        // Only the first `keepOp` is sent (the others did not convert).
        assert_eq!(calls, [0]);
        let shown: Vec<String> = ops
            .iter()
            .filter_map(|op| match op {
                nsh_core::Op::CreateText { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(
            shown,
            [
                "undefined",
                "threw TypeError: Tools.keepOp: `tally`: expected a Tally, got 5",
                "true",
                "rejected TypeError: Tools.measure: `text`: expected a string, got 5",
            ]
        );
        assert!(!host.has_exception());
    }

    #[test]
    fn integers_take_whole_numbers_in_their_range() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const msg = (f) => { try { return String(f()); } catch (e) { return `${e.name}: ${e.message}`; } };
            const t = new Tally(0);
            show(msg(() => t.add(1.5)));
            show(msg(() => t.add(NaN)));
            show(msg(() => t.add(Infinity)));
            show(msg(() => t.add(2 ** 63)));
            show(msg(() => t.add(-(2 ** 53))));
            show(msg(() => Token.mint(-1)));
            show(msg(() => Token.mint(2 ** 40)));
            show(msg(() => Token.mint(4294967295).id));
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "TypeError: Tally.add: `by`: expected an integer that fits i64, got 1.5",
                "TypeError: Tally.add: `by`: expected an integer that fits i64, got NaN",
                "TypeError: Tally.add: `by`: expected an integer that fits i64, got Infinity",
                "TypeError: Tally.add: `by`: expected an integer that fits i64, got 9223372036854776000",
                "-9007199254740992",
                "TypeError: Token.mint: `id`: expected an integer that fits u32, got -1",
                "TypeError: Token.mint: `id`: expected an integer that fits u32, got 1099511627776",
                "4294967295",
            ]
        );
    }

    #[test]
    fn a_call_reads_a_bounded_number_of_entries() {
        let host = host();
        let started = std::time::Instant::now();
        let shown = run(
            &host,
            r#"
            const t = new Tally(0);
            const sparse = [];
            sparse.length = 3e7;
            try { t.apply(sparse); show("no throw"); } catch (e) { show(`${e.name}: ${e.message}`); }
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            ["TypeError: Tally.apply: `changes`: the value has more than 1048576 entries"]
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn a_result_that_fails_to_convert_frees_what_it_made() {
        let host = host();
        run(&host, "globalThis.t = new Tally(0);").unwrap();
        let count = |host: &Host| {
            host.collect_garbage();
            host.object_count()
        };
        let before = count(&host);
        run(
            &host,
            "for (let i = 0; i < 200; i++) { try { t.flaky(); } catch (e) {} }",
        )
        .unwrap();
        let grown = count(&host) - before;
        assert!(grown < 50, "{grown} objects more");
    }

    #[test]
    fn dispose_takes_its_own_classs_objects_only() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const k = Token.mint(3);
            try { Tally.prototype.dispose.call(k); show("no throw"); } catch (e) { show(`${e.name}: ${e.message}`); }
            show(String(k.id));
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "TypeError: Tally.dispose: Illegal invocation: not a Tally",
                "3"
            ]
        );
    }

    #[test]
    fn a_drop_that_panics_throws_on_dispose_and_is_logged_when_collected() {
        let host = host();
        let shown = run(
            &host,
            r#"
            try { new Bomb().dispose(); show("no throw"); } catch (e) { show(`${e.name}: ${e.message}`); }
            new Bomb();
            globalThis.cycle = { bomb: new Bomb() };
            cycle.self = cycle;
            cycle = null;
            "#,
        )
        .unwrap();
        assert_eq!(shown, ["Error: bomb drop"]);
        // Collected: the panics are logged, the VM goes on.
        host.collect_garbage();
        assert_eq!(
            run(&host, "show(String(new Tally(2).count));").unwrap(),
            ["2"]
        );
    }

    #[test]
    fn dispose_frees_the_value_and_the_object_throws_after() {
        let host = host();
        let before = dropped();
        let shown = run(
            &host,
            r#"
            const t = new Tally(1);
            t.dispose();
            const msg = (f) => { try { f(); return "no throw"; } catch (e) { return `${e.name}: ${e.message}`; } };
            show(msg(() => t.add(1)));
            show(msg(() => t.count));
            t.dispose();
            const u = new Tally(2);
            u[Symbol.dispose]();
            show(msg(() => u.count));
            {
                using v = new Tally(3);
                show(String(v.count));
            }
            "#,
        )
        .unwrap();
        assert_eq!(
            shown,
            [
                "TypeError: Tally is disposed",
                "TypeError: Tally is disposed",
                "TypeError: Tally is disposed",
                "3",
            ]
        );
        // Dropped at once (the objects are still in scope).
        assert_eq!(dropped(), before + 3);
    }

    #[test]
    fn collected_objects_drop_their_values() {
        let host = host();
        let before = dropped();
        let shown = run(
            &host,
            r#"
            globalThis.keep = new Tally(5);
            globalThis.cycle = { tally: new Tally(1) };
            cycle.self = cycle;
            for (let i = 0; i < 10; i++) new Tally(i).add(1);
            show(String(keep.count));
            "#,
        )
        .unwrap();
        assert_eq!(shown, ["5"]);
        assert_eq!(dropped(), before + 10, "unreferenced objects go at once");
        run(&host, "cycle = null;").unwrap();
        assert_eq!(dropped(), before + 10, "a cycle waits for the collector");
        host.collect_garbage();
        assert_eq!(dropped(), before + 11, "the cycle was collected");
        assert_eq!(run(&host, "show(String(keep.add(1)));").unwrap(), ["6"]);
        drop(host);
        assert_eq!(dropped(), before + 12, "the host's end drops the rest");
    }

    #[test]
    fn subclasses_construct_their_own_objects() {
        let host = host();
        let shown = run(
            &host,
            r#"
            class Double extends Tally {
                twice() { return this.add(this.count); }
            }
            const d = new Double(4);
            show(String(d.twice()) + " " + (d instanceof Tally) + " " + (d instanceof Double));
            "#,
        )
        .unwrap();
        assert_eq!(shown, ["8 true true"]);
    }

    /// Tagged `#[derive(JsObject)]` enums round-trip across QuickJS (including
    /// `Uint8Array` payloads, aliases, defaults, `skip_none`, null/undefined,
    /// prototype-chain own-key checks, and `exact` / tag errors).
    #[test]
    fn tagged_enums_cross_quickjs_boundary() {
        let host = host();
        let shown = run(
            &host,
            r#"
            const u = Tools.echoChange({ kind: "edit", id: 7 });
            show(`${u.kind}:${u.id}:${"note" in u}:${u.version}`);

            const uNote = Tools.echoChange({ kind: "update", id: 8, note: "hello" });
            const uNull = Tools.echoChange({ kind: "update", id: 8, note: null });
            const uUndef = Tools.echoChange({ kind: "update", id: 8, note: undefined });
            show(`${uNote.note}:${"note" in uNull}:${"note" in uUndef}`);

            const b = Tools.echoChange({ kind: "bytes", data: new Uint8Array([1, 2, 3]) });
            show(`${b.kind}:${b.data instanceof Uint8Array}:${Array.from(b.data).join(",")}`);

            const r = Tools.echoChange({ kind: "reset" });
            show(`${r.kind}:${Object.keys(r).join(",")}`);

            // `exact` inspects own enumerable keys, so inherited properties are ignored
            // while `field()` reads through the prototype chain.
            const proto = Tools.echoChange({ __proto__: { extra: 1 }, kind: "reset" });
            const inheritedTag = Tools.echoChange(Object.create({ kind: "reset" }));
            show(`${proto.kind}:${inheritedTag.kind}`);

            const catchMsg = (fn) => { try { fn(); return "ok"; } catch (e) { return String(e); } };
            show(catchMsg(() => Tools.echoChange(null)));
            show(catchMsg(() => Tools.echoChange(undefined)));
            show(catchMsg(() => Tools.echoChange([])));
            show(catchMsg(() => Tools.echoChange(new Date(0))));
            show(catchMsg(() => Tools.echoChange({ id: 1 })));
            show(catchMsg(() => Tools.echoChange({ kind: null })));
            show(catchMsg(() => Tools.echoChange({ kind: 123 })));
            show(catchMsg(() => Tools.echoChange({ kind: "bogus" })));
            show(catchMsg(() => Tools.echoChange({ kind: "update", id: undefined })));
            show(catchMsg(() => Tools.echoChange({ kind: "reset", extra: 1 })));
            "#,
        )
        .unwrap();
        assert_eq!(shown[0], "update:7:false:1");
        assert_eq!(shown[1], "hello:false:false");
        assert_eq!(shown[2], "bytes:true:1,2,3");
        assert_eq!(shown[3], "reset:kind");
        assert_eq!(shown[4], "reset:reset");
        assert!(shown[5].contains("an object"), "{}", shown[5]);
        assert!(shown[6].contains("an object"), "{}", shown[6]);
        assert!(shown[7].contains("an object"), "{}", shown[7]);
        assert!(shown[8].contains("`kind` is missing"), "{}", shown[8]);
        assert!(shown[9].contains("`kind` is missing"), "{}", shown[9]);
        assert!(shown[10].contains("`kind` is missing"), "{}", shown[10]);
        assert!(shown[11].contains("`kind`:"), "{}", shown[11]);
        assert!(shown[12].contains("`kind`:"), "{}", shown[12]);
        assert!(shown[13].contains("`id` is missing"), "{}", shown[13]);
        assert!(shown[14].contains("unknown field `extra`"), "{}", shown[14]);
    }
}

#[cfg(test)]
mod rows_tests {
    use std::{fmt, sync::Arc};

    use nsh_core::element::{JsIn, JsKind, JsValue, RowText, Rows, SharedString};

    use super::{host_outside_calls, js, to_raw};
    use crate::{Host, HostOptions};

    /// Rows as `Rows`' `Debug` shows them, read field by field by name
    /// (`keys`, then `field` for each), as the decoder read them before it
    /// walked a row's names as atoms: the reference the atoms' pass
    /// matches.
    fn rows_by_name(value: JsIn<'_>) -> String {
        struct Read {
            len: usize,
            columns: Vec<(SharedString, Arc<[f64]>)>,
            texts: Vec<(SharedString, Arc<[SharedString]>)>,
        }
        impl fmt::Debug for Read {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct("Rows")
                    .field("len", &self.len)
                    .field("columns", &self.columns)
                    .field("texts", &self.texts)
                    .finish_non_exhaustive()
            }
        }
        let len = value.array_len().unwrap().unwrap();
        let mut columns: Vec<(SharedString, Vec<f64>)> = Vec::new();
        let mut texts: Vec<(SharedString, Vec<SharedString>)> = Vec::new();
        for i in 0..len {
            let row = value.index(i).unwrap();
            let row = row.get();
            if row.kind() != JsKind::Object {
                continue;
            }
            for key in row.keys().unwrap() {
                let field = row.field(&key).unwrap();
                let field = field.get();
                if let Some(n) = field.as_number() {
                    let at = match columns.iter().position(|(k, _)| **k == *key) {
                        Some(at) => at,
                        None => {
                            columns.push((SharedString::from(key), vec![f64::NAN; len]));
                            columns.len() - 1
                        }
                    };
                    columns[at].1[i] = n;
                } else if let Some(text) = field.as_string() {
                    let at = match texts.iter().position(|(k, _)| **k == *key) {
                        Some(at) => at,
                        None => {
                            texts.push((key.into(), vec![SharedString::default(); len]));
                            texts.len() - 1
                        }
                    };
                    texts[at].1[i] = text.into();
                }
            }
        }
        format!(
            "{:?}",
            Read {
                len,
                columns: columns.into_iter().map(|(k, v)| (k, v.into())).collect(),
                texts: texts.into_iter().map(|(k, t)| (k, t.into())).collect(),
            }
        )
    }

    /// `f` with the value of JS expression `source`, read in a host.
    fn with_value<T>(source: &str, f: impl FnOnce(JsIn<'_>) -> T) -> T {
        let host = Host::with_options(HostOptions::default()).unwrap();
        host.eval_script("rows", &format!("globalThis.__rows = ({source}); true"))
            .unwrap();
        host.with_raw(|cx| {
            let value = js::get(cx, js::global(cx).raw(), "__rows").unwrap();
            let call = host_outside_calls(cx);
            f(JsIn::new(&call, to_raw(value.raw())))
        })
    }

    /// `source`'s rows read by atoms, checked against reading them by
    /// name: their `Debug`.
    fn read_as_by_name(source: &str) -> String {
        with_value(source, |value| {
            let rows = format!("{:?}", Rows::from_js(value).unwrap());
            assert_eq!(rows, rows_by_name(value), "{source}");
            rows
        })
    }

    /// Rows of different shapes (keys in another order, more, fewer, the
    /// same count of other keys): one column per name, in the order the
    /// names first hold a number, gaps where a row has none.
    #[test]
    fn rows_of_mixed_shapes_read_as_by_name() {
        let rows = read_as_by_name(
            "[{t: 1, open: 2}, {open: 3, t: 4}, {t: 5, open: 6, close: 7}, {t: 8}, {}, \
             {t: 9, high: 10}, {t: 11, low: 12}, {low: 13, high: 14, t: 15}]",
        );
        assert!(rows.contains(
            r#"columns: [("t", [1.0, 4.0, 5.0, 8.0, NaN, 9.0, 11.0, 15.0]), ("open", [2.0, 3.0, 6.0, NaN, NaN, NaN, NaN, NaN]), ("close", [NaN, NaN, 7.0, NaN, NaN, NaN, NaN, NaN]), ("high", [NaN, NaN, NaN, NaN, NaN, 10.0, NaN, 14.0]), ("low", [NaN, NaN, NaN, NaN, NaN, NaN, 12.0, 13.0])]"#
        ), "{rows}");
    }

    /// Items that are not plain objects, and fields that hold neither a
    /// number nor a string, are gaps.
    #[test]
    fn missing_fields_and_other_items_are_gaps() {
        let rows = read_as_by_name(
            "[null, undefined, 5, 's', [1, 2], () => 1, new Date(0), {t: 1}, {t: null}, \
             {t: undefined}, {t: true}, {t: {}}, {t: [3]}, {t: 2n}, {t: NaN}, {t: -0}]",
        );
        assert!(rows.contains(
            r#"columns: [("t", [NaN, NaN, NaN, NaN, NaN, NaN, NaN, 1.0, NaN, NaN, NaN, NaN, NaN, NaN, NaN, -0.0])], texts: []"#
        ), "{rows}");
    }

    /// A field that holds strings in some rows and numbers in others has
    /// a column of each.
    #[test]
    fn string_and_number_columns() {
        let source = "[{name: 'a', v: 1}, {name: 2, v: 'x'}, {v: 3, name: 'b\\u00e9'}, {name: ''}]";
        let rows = read_as_by_name(source);
        assert!(
            rows.contains(
                r#"columns: [("v", [1.0, NaN, 3.0, NaN]), ("name", [NaN, 2.0, NaN, NaN])]"#
            ),
            "{rows}"
        );
        assert!(
            rows.contains(r#"texts: [("name", ["a", "", "bé", ""]), ("v", ["", "x", "", ""])]"#),
            "{rows}"
        );
        with_value(source, |value| {
            let rows = Rows::from_js(value).unwrap();
            let names = RowText::key("name").texts_now(&rows).unwrap();
            assert_eq!(
                names.iter().map(|t| &**t).collect::<Vec<_>>(),
                ["a", "2", "bé", ""]
            );
        });
    }

    /// Own enumerable string keys only (integer keys first, as listed),
    /// enumerable getters read, a class instance's own fields.
    #[test]
    fn keys_as_listed_and_getters_read() {
        read_as_by_name(
            "(() => { \
               class P { constructor(t) { this.t = t; } get g() { return 1; } } \
               const hidden = {t: 4}; Object.defineProperty(hidden, 'h', {value: 5, enumerable: false}); \
               const got = {}; Object.defineProperty(got, 'v', {get: () => 6, enumerable: true}); \
               return [new P(1), {2: 7, 1: 8, a: 9}, {[Symbol('s')]: 1, t: 2}, hidden, got, \
                 new Proxy({t: 10, u: 'p'}, {}), Object.create({t: 11})]; \
             })()",
        );
    }

    /// Many rows of a few shapes, read as by name.
    #[test]
    fn many_rows() {
        let rows = read_as_by_name(
            "Array.from({length: 5000}, (_, i) => i % 97 == 0 \
               ? {t: i, open: i + 1, label: 'r' + i} \
               : i % 13 == 0 ? {open: i * 2, t: i} : {t: i, open: i + 1, close: i + 2, volume: i * 10})",
        );
        assert!(rows.starts_with("Rows { len: 5000"));
    }

    /// A name with a lone surrogate reads its field (by name, its text
    /// with U+FFFD named another property, so it read nothing).
    #[test]
    fn a_name_with_a_lone_surrogate_reads_its_field() {
        with_value("[{'\\ud800': 1, t: 2}, {'\\ud800': 3}]", |value| {
            let rows = Rows::from_js(value).unwrap();
            assert_eq!(rows.column("\u{FFFD}"), Some(&[1.0, 3.0][..]));
            assert_eq!(rows.column("t").map(|t| t[0]), Some(2.0));
        });
    }

    /// A getter that throws fails the read (its exception pending); one
    /// that changes the rows still to read is seen as it changed them.
    #[test]
    fn getters_that_throw_or_change_rows() {
        with_value(
            "[{t: 1}, {get t() { throw new Error('no'); }, u: 2}, {t: 3}]",
            |value| assert!(Rows::from_js(value).is_err()),
        );
        with_value(
            "(() => { const rows = [{t: 1, u: 2}, {t: 3, u: 4}]; \
               rows.unshift({get t() { delete rows[2].u; rows[2].w = 'x'; return 0; }, u: 5}); \
               return rows; })()",
            |value| {
                let rows = format!("{:?}", Rows::from_js(value).unwrap());
                assert!(rows.contains(r#"columns: [("t", [0.0, 1.0, 3.0]), ("u", [5.0, 2.0, NaN])], texts: [("w", ["", "", "x"])]"#), "{rows}");
            },
        );
    }
}
