//! `nsh/extensions`: the extension packages a run has
//! (`docs/dev/extensions.md`), their activation, and runtime hot-install /
//! upgrade / uninstall.
//!
//! At launch the engine gives each chosen extension's code to the chunk table
//! as `ext/<id>.js` ([`nsh_core::js::extension_chunk`]) and its metadata here
//! ([`crate::Host::set_extensions`]). `Extensions.activate(api)` imports each
//! loaded one in id order with QuickJS's own `import()`, so it links against
//! the same native module instances as the app, and calls its default export
//! with the app's API, each in its own `try`: one that throws (or whose
//! promise rejects) is reported failed
//! ([`crate::Host::set_extension_failure_handler`]), the others run. If
//! `activate(api)` returns a function, it is kept as the extension's cleanup
//! disposer for runtime upgrades and uninstallation.
//!
//! At runtime, `Extensions.install(source)` verifies, installs, and activates a
//! signed `.nshpkg` (from bytes or a package previously staged by
//! `nsh/updater`'s `downloadExtension`) off-thread through the host's runtime
//! handler, tears down any previous disposer for that id, loads the new build
//! under `ext/<id>.js` (first load, precompiled bytecode when compatible) or
//! `ext/<id>#<generation>.js` (subsequent reloads/upgrades in the same VM, from
//! verified source), and activates it immediately without restarting the app.
//! `Extensions.uninstall(id)` runs its disposer and asks the host to remove its
//! on-disk files.

use std::{cell::RefCell, collections::HashMap, ffi::c_int, rc::Rc};

use nsh_core::{
    element::{PropEnum as _, codes},
    runtime::{ExtensionInfo, ExtensionState},
};
use rquickjs::qjs;

use crate::{
    ExtensionFailureHandler as FailureHandler,
    modules::{Export, Item, Ts},
    web::js::{self, Ctx, Deferred, R, Raw, UNDEFINED, V, native},
};

/// Maximum accepted raw `.nshpkg` payload passed to `Extensions.install(bytes)`.
pub const MAX_PACKAGE_BYTES: usize = 64 * 1024 * 1024;

/// What `Extensions.install(source)` installs from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Raw bytes of a signed `.nshpkg` extension package.
    Bytes(Vec<u8>),
    /// Extension id whose signed `.nshpkg` was already staged by
    /// `nsh/updater`'s `downloadExtension` (`updates/extensions/<id>/next.nshpkg`).
    Staged(String),
}

/// Engine-internal runtime extension events emitted from JS to `nsh-engine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// `Extensions.install(source)` reached the head of the FIFO queue.
    Install {
        /// Request identifier passed back to `complete_extension_install`.
        request_id: u64,
        /// Raw `.nshpkg` bytes or staged extension id.
        source: Source,
    },
    /// `Extensions.uninstall(id)` ran any disposer and asks the host to remove disk files.
    Uninstall {
        /// Request identifier passed back to `complete_extension_uninstall`.
        request_id: u64,
        /// Validated extension id to remove.
        id: String,
    },
    /// A hot-installed extension's `activate(api)` completed without throwing.
    Activated(String),
    /// A failed runtime upgrade preserved or restored the previous working generation.
    Restored(String),
}

pub(crate) type RuntimeHandler = Rc<dyn Fn(Event)>;

fn is_valid_extension_id(id: &str) -> bool {
    nsh_core::js::extension_of_chunk(&nsh_core::js::extension_chunk(id)) == Some(id)
}

fn extension_chunk_generation(id: &str, generation: u64) -> String {
    match generation {
        0 => nsh_core::js::extension_chunk(id),
        n => format!("ext/{id}#{n}.js"),
    }
}

/// A context's extensions.
#[derive(Default)]
pub(crate) struct Extensions(RefCell<Inner>);

#[derive(Default)]
struct Inner {
    /// By id.
    list: Vec<ExtensionInfo>,
    on_failed: Option<FailureHandler>,
    on_runtime: Option<RuntimeHandler>,
    /// Previous working state of an extension currently undergoing an upgrade,
    /// saved so a failed upgrade that preserves/restores it keeps its exact state.
    previous_states: HashMap<String, ExtensionState>,
    /// True while inside an extension `activate` or `dispose` callback: blocks
    /// re-entrant `install`/`uninstall` from deadlocking the FIFO queue.
    in_callback: u32,
    /// The first `activate`'s promise: later calls get it, so a module
    /// evaluated again (a development update) activates nothing twice.
    activation: Option<V>,
    /// The `api` passed to the first `Extensions.activate(api)` call, handed to
    /// runtime-installed extensions by `Extensions.install(source)`.
    api: Option<V>,
    /// Lazily compiled internal JS helper object (`{ activateList, install, uninstall }`).
    helper: Option<V>,
    /// Next module generation per extension id once generation 0 (`ext/<id>.js`)
    /// has been allocated in this VM.
    generations: HashMap<String, u64>,
    next_request: u64,
    /// Validated `install` requests waiting for their turn in the JS FIFO queue.
    queued_installs: HashMap<u64, Source>,
    /// Dispatched `install` requests waiting for the host's async result.
    pending_installs: HashMap<u64, Deferred>,
    /// Dispatched `uninstall` requests waiting for the host's async result.
    pending_uninstalls: HashMap<u64, Deferred>,
    /// Verified metadata of an in-flight activation, kept until `activated`
    /// commits it to `list`.
    activating: HashMap<String, ExtensionInfo>,
}

impl Extensions {
    /// Frees every JS value it holds (before the context goes).
    pub(crate) fn free_all(&self) {
        let mut inner = self.0.borrow_mut();
        inner.activation = None;
        inner.api = None;
        inner.helper = None;
        inner.queued_installs.clear();
        inner.pending_installs.clear();
        inner.pending_uninstalls.clear();
        inner.activating.clear();
        inner.previous_states.clear();
        inner.in_callback = 0;
    }

    pub(crate) fn set(&self, mut list: Vec<ExtensionInfo>) {
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list.dedup_by(|a, b| a.id == b.id);
        let mut inner = self.0.borrow_mut();
        for info in &list {
            if info.loaded() {
                inner.generations.entry(info.id.clone()).or_insert(1);
            }
        }
        inner.list = list;
    }

    pub(crate) fn set_state(&self, id: &str, state: ExtensionState) {
        let mut inner = self.0.borrow_mut();
        if let Some(info) = inner.list.iter_mut().find(|info| info.id == id) {
            info.state = state;
        }
    }

    pub(crate) fn set_failure_handler(&self, handler: FailureHandler) {
        self.0.borrow_mut().on_failed = Some(handler);
    }

    pub(crate) fn set_runtime_handler(&self, handler: RuntimeHandler) {
        self.0.borrow_mut().on_runtime = Some(handler);
    }

    /// Picks the next chunk specifier for extension `id` in this VM.
    ///
    /// Returns `(chunk_name, is_fresh_slot)`:
    /// - `(ext/<id>.js, true)` when `id` has never been loaded into this VM
    ///   (the caller may pass precompiled bytecode directly);
    /// - `(ext/<id>#<gen>.js, false)` when `ext/<id>.js` was already occupied
    ///   in this VM (the caller must pass verified JS source so QuickJS
    ///   creates a fresh ES module record).
    pub(crate) fn next_chunk(&self, cx: Ctx, id: &str) -> (String, bool) {
        let base = nsh_core::js::extension_chunk(id);
        // SAFETY: `modules` lives for the duration of the context; short borrow.
        let chunk_occupied = {
            let chunks = unsafe { &(*crate::state::state(cx)).modules.chunks }.borrow();
            chunks.loaded.contains(&base) || chunks.code.contains_key(&base)
        };
        let mut inner = self.0.borrow_mut();
        if !chunk_occupied && !inner.generations.contains_key(id) {
            inner.generations.insert(id.to_owned(), 1);
            return (base, true);
        }
        let next = inner.generations.entry(id.to_owned()).or_insert(1);
        let generation = *next;
        *next = next.saturating_add(1);
        (extension_chunk_generation(id, generation), false)
    }

    /// Settles a pending `Extensions.install` host request.
    pub(crate) fn complete_install(
        &self,
        cx: Ctx,
        request_id: u64,
        result: Result<(ExtensionInfo, String), (String, Option<&'static str>)>,
    ) {
        let Some(deferred) = self.0.borrow_mut().pending_installs.remove(&request_id) else {
            return;
        };
        match result {
            Ok((info, chunk_name)) => {
                let api = {
                    let mut inner = self.0.borrow_mut();
                    let Some(api) = inner.api.as_ref().map(V::clone_ref) else {
                        let err = make_error(
                            cx,
                            "Extensions.install: call Extensions.activate(api) first",
                            None,
                        );
                        deferred.reject(cx, err.raw());
                        return;
                    };
                    if let Some(prev_state) = inner
                        .list
                        .iter()
                        .find(|existing| existing.id == info.id)
                        .map(|existing| existing.state)
                    {
                        inner.previous_states.insert(info.id.clone(), prev_state);
                    }
                    inner.activating.insert(info.id.clone(), info.clone());
                    api
                };
                let built = (|| -> R<V> {
                    let obj = js::new_object(cx)?;
                    js::define(cx, obj.raw(), "id", js::string(cx, &info.id)?, true)?;
                    js::define(cx, obj.raw(), "chunk", js::string(cx, &chunk_name)?, true)?;
                    js::define(cx, obj.raw(), "api", api, true)?;
                    Ok(obj)
                })();
                match built {
                    Ok(val) => deferred.resolve(cx, val.raw()),
                    Err(_) => {
                        self.0.borrow_mut().activating.remove(&info.id);
                        deferred.reject(cx, js::take_exception(cx).raw());
                    }
                }
            }
            Err((message, code)) => {
                let error = make_error(cx, &message, code);
                deferred.reject(cx, error.raw());
            }
        }
    }

    /// Settles a pending `Extensions.uninstall` host request.
    pub(crate) fn complete_uninstall(
        &self,
        cx: Ctx,
        request_id: u64,
        id: &str,
        result: Result<(), (String, Option<&'static str>)>,
    ) {
        let Some(deferred) = self.0.borrow_mut().pending_uninstalls.remove(&request_id) else {
            return;
        };
        match result {
            Ok(()) => {
                {
                    let mut inner = self.0.borrow_mut();
                    inner.list.retain(|info| info.id != id);
                    inner.activating.remove(id);
                }
                deferred.resolve(cx, UNDEFINED);
            }
            Err((message, code)) => {
                let error = make_error(cx, &message, code);
                deferred.reject(cx, error.raw());
            }
        }
    }
}

fn extensions<'a>(cx: Ctx) -> &'a Extensions {
    // SAFETY: a projection of the state's field, reached by shared
    // reference only.
    unsafe { &(*crate::state::state(cx)).extensions }
}

fn make_error(cx: Ctx, message: &str, code: Option<&str>) -> V {
    // SAFETY: allocates a plain Error instance in this live context.
    let err = V::own(cx, unsafe { qjs::JS_NewError(cx) });
    if let Ok(msg) = js::string(cx, message) {
        let _ = js::define(cx, err.raw(), "message", msg, false);
    }
    if let Some(code) = code
        && let Ok(code) = js::string(cx, code)
    {
        let _ = js::define(cx, err.raw(), "code", code, true);
    }
    err
}

fn upsert_info(list: &mut Vec<ExtensionInfo>, info: ExtensionInfo) {
    match list.iter_mut().find(|existing| existing.id == info.id) {
        Some(existing) => *existing = info,
        None => {
            list.push(info);
            list.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }
}

/// The `Extensions` object.
fn make(cx: Ctx) -> Raw {
    let made = (|| -> R<V> {
        let obj = js::new_object(cx)?;
        let list = js::function(cx, c"list", list, 0)?;
        js::define(cx, obj.raw(), "list", list, true)?;
        let activate = js::function(cx, c"activate", activate, 1)?;
        js::define(cx, obj.raw(), "activate", activate, true)?;
        let install = js::function(cx, c"install", install, 1)?;
        js::define(cx, obj.raw(), "install", install, true)?;
        let uninstall = js::function(cx, c"uninstall", uninstall, 1)?;
        js::define(cx, obj.raw(), "uninstall", uninstall, true)?;
        Ok(obj)
    })();
    made.map_or(qjs::JS_EXCEPTION, V::take)
}

fn info_object(cx: Ctx, info: &ExtensionInfo) -> R<V> {
    let obj = js::new_object(cx)?;
    js::define(cx, obj.raw(), "id", js::string(cx, &info.id)?, true)?;
    js::define(
        cx,
        obj.raw(),
        "version",
        js::string(cx, &info.version)?,
        true,
    )?;
    js::define(cx, obj.raw(), "build", V::num(info.build as f64), true)?;
    js::define(cx, obj.raw(), "api", js::string(cx, &info.api)?, true)?;
    let state = js::string(cx, info.state.js_name())?;
    js::define(cx, obj.raw(), "state", state, true)?;
    Ok(obj)
}

/// Internal JS runtime helpers for `nsh/extensions`:
/// - runs `import()` and `await` with QuickJS's native semantics so thrown
///   values retain their identity and stack frames;
/// - tracks each active extension's `{ module, api, dispose }` so upgrades
///   pre-validate the new module before touching the running one and restore
///   the working generation if the replacement's `activate` throws;
/// - guards against re-entrant `install`/`uninstall` calls inside `activate`
///   or `dispose` (rejecting immediately instead of deadlocking the FIFO queue);
/// - serializes `activate`, `install` and `uninstall` through one FIFO queue.
const HELPERS: &str = r#"(failed, activated, restored, disposeFailed, dispatchInstall, dispatchUninstall, setInCallback) => {
  const active = new Map();
  let queue = Promise.resolve();
  const enqueue = (fn) => {
    const run = queue.then(fn, fn);
    queue = run.then(() => {}, () => {});
    return run;
  };
  const formatError = (error) => {
    try {
      return error instanceof Error ? `${error}\n${error.stack ?? ""}` : String(error);
    } catch {
      return "a value that cannot be shown";
    }
  };
  const withCallback = async (fn) => {
    setInCallback(true);
    try {
      return await fn();
    } finally {
      setInCallback(false);
    }
  };
  const disposeRecord = async (id, record) => {
    if (!record || typeof record.dispose !== "function") return;
    const dispose = record.dispose;
    record.dispose = null;
    try {
      await withCallback(() => dispose());
    } catch (error) {
      disposeFailed(id, formatError(error));
    }
  };
  const activateList = (api, ids) => enqueue(async () => {
    const results = [];
    for (const id of ids) {
      try {
        const module = await import(`ext/${id}.js`);
        if (typeof module.default !== "function") {
          throw new TypeError(`extension '${id}' has no default export to activate`);
        }
        const cleanup = await withCallback(() => module.default(api));
        active.set(id, {
          module,
          api,
          dispose: typeof cleanup === "function" ? cleanup : null,
        });
        results.push({ id, ok: true });
      } catch (error) {
        failed(id, formatError(error), false);
        results.push({ id, ok: false, error });
      }
    }
    return results;
  });
  const install = (requestId) => enqueue(async () => {
    const prepared = await dispatchInstall(requestId);
    const id = prepared.id;
    const prev = active.get(id);
    // Validate the replacement module BEFORE touching the working generation.
    let module;
    try {
      module = await import(prepared.chunk);
      if (typeof module.default !== "function") {
        throw new TypeError(`extension '${id}' has no default export to activate`);
      }
    } catch (error) {
      failed(id, formatError(error), Boolean(prev));
      return { id, ok: false, error };
    }
    if (prev) {
      await disposeRecord(id, prev);
    }
    try {
      const cleanup = await withCallback(() => module.default(prepared.api));
      active.set(id, {
        module,
        api: prepared.api,
        dispose: typeof cleanup === "function" ? cleanup : null,
      });
      activated(id);
      return { id, ok: true };
    } catch (error) {
      // Roll back the failed candidate trial and restore previous assets first,
      // then re-activate the previous working generation so it stays live.
      failed(id, formatError(error), false);
      if (prev) {
        try {
          const restoredCleanup = await withCallback(() => prev.module.default(prev.api));
          active.set(id, {
            module: prev.module,
            api: prev.api,
            dispose: typeof restoredCleanup === "function" ? restoredCleanup : null,
          });
          restored(id);
        } catch (restoreError) {
          active.delete(id);
          disposeFailed(id, formatError(restoreError));
        }
      }
      return { id, ok: false, error };
    }
  });
  const uninstall = (id) => enqueue(async () => {
    const prev = active.get(id);
    if (prev) {
      await disposeRecord(id, prev);
    }
    await dispatchUninstall(id);
    active.delete(id);
  });
  return { activateList, install, uninstall };
}"#;

fn helper(cx: Ctx) -> R<V> {
    if let Some(cached) = &extensions(cx).0.borrow().helper {
        return Ok(cached.clone_ref());
    }
    let mut source = HELPERS.to_owned();
    let len = source.len();
    source.push('\0');
    // SAFETY: a NUL-terminated script evaluated in this live context.
    let make_helpers = V::checked(cx, unsafe {
        qjs::JS_Eval(
            cx,
            source.as_ptr().cast(),
            len as _,
            c"<nsh:extensions>".as_ptr(),
            qjs::JS_EVAL_TYPE_GLOBAL as c_int,
        )
    })?;
    let failed_fn = js::function(cx, c"failed", failed, 3)?;
    let activated_fn = js::function(cx, c"activated", activated, 1)?;
    let restored_fn = js::function(cx, c"restored", restored, 1)?;
    let dispose_failed_fn = js::function(cx, c"disposeFailed", dispose_failed, 2)?;
    let dispatch_install_fn = js::function(cx, c"dispatchInstall", dispatch_install, 1)?;
    let dispatch_uninstall_fn = js::function(cx, c"dispatchUninstall", dispatch_uninstall, 1)?;
    let set_in_callback_fn = js::function(cx, c"setInCallback", set_in_callback, 1)?;
    let obj = js::call(
        cx,
        make_helpers.raw(),
        UNDEFINED,
        &[
            failed_fn.raw(),
            activated_fn.raw(),
            restored_fn.raw(),
            dispose_failed_fn.raw(),
            dispatch_install_fn.raw(),
            dispatch_uninstall_fn.raw(),
            set_in_callback_fn.raw(),
        ],
    )?;
    extensions(cx).0.borrow_mut().helper = Some(obj.clone_ref());
    Ok(obj)
}

native! {
    /// `Extensions.list()`.
    fn list(cx, _this, _args) {
        let list = extensions(cx).0.borrow().list.clone();
        let items = list.iter().map(|info| info_object(cx, info)).collect::<R<Vec<V>>>()?;
        js::new_array(cx, items)
    }
}

native! {
    /// `Extensions.activate(api)`.
    fn activate(cx, _this, args) {
        if let Some(activation) = &extensions(cx).0.borrow().activation {
            return Ok(activation.clone_ref());
        }
        let api = V::dup(cx, args.get(0));
        let ids: Vec<String> = {
            let mut inner = extensions(cx).0.borrow_mut();
            inner.api = Some(api.clone_ref());
            inner
                .list
                .iter()
                .filter(|info| matches!(info.state, ExtensionState::Running | ExtensionState::Trial))
                .map(|info| info.id.clone())
                .collect()
        };
        let helpers = helper(cx)?;
        let activate_list = js::get(cx, helpers.raw(), "activateList")?;
        let ids = ids.iter().map(|id| js::string(cx, id)).collect::<R<Vec<V>>>()?;
        let ids = js::new_array(cx, ids)?;
        let promise = js::call(cx, activate_list.raw(), helpers.raw(), &[api.raw(), ids.raw()])?;
        extensions(cx).0.borrow_mut().activation = Some(promise.clone_ref());
        Ok(promise)
    }
}

fn reject_type_error(cx: Ctx, message: &str) -> R<V> {
    let err = js::type_error_value(cx, message);
    js::rejected(cx, err.raw())
}

fn reject_error(cx: Ctx, message: &str, code: Option<&str>) -> R<V> {
    let err = make_error(cx, message, code);
    js::rejected(cx, err.raw())
}

fn is_js_string(v: Raw) -> bool {
    // SAFETY: inline tag check.
    unsafe { qjs::JS_IsString(v) }
}

fn to_u64(cx: Ctx, v: Raw) -> R<u64> {
    let mut n = 0.0_f64;
    // SAFETY: reads number from live JS value.
    if unsafe { qjs::JS_ToFloat64(cx, &mut n, v) } < 0 {
        return Err(js::Throw);
    }
    Ok(n as u64)
}

native! {
    /// `Extensions.install(source)`.
    fn install(cx, _this, args) {
        if extensions(cx).0.borrow().in_callback > 0 {
            return reject_error(
                cx,
                "Extensions.install cannot be called re-entrantly during extension activation or cleanup",
                None,
            );
        }
        let raw_source = args.get(0);
        let source = if is_js_string(raw_source) {
            let id = js::to_string(cx, raw_source)?;
            if !is_valid_extension_id(&id) {
                return reject_type_error(cx, &format!("{id:?} is no extension id"));
            }
            Source::Staged(id)
        } else {
            // SAFETY: checked and copied before running any JS.
            let slice = unsafe { js::bytes_of(cx, raw_source) };
            let Some(bytes) = slice else {
                return reject_type_error(
                    cx,
                    "Extensions.install expects a Uint8Array, ArrayBuffer, or extension id",
                );
            };
            if bytes.is_empty() {
                return reject_type_error(cx, "Extensions.install: package bytes are empty");
            }
            if bytes.len() > MAX_PACKAGE_BYTES {
                return reject_error(
                    cx,
                    &format!(
                        "Extensions.install: package size {} exceeds limit of {} bytes",
                        bytes.len(),
                        MAX_PACKAGE_BYTES
                    ),
                    None,
                );
            }
            Source::Bytes(bytes.to_vec())
        };

        let request_id_val = {
            let mut inner = extensions(cx).0.borrow_mut();
            if inner.on_runtime.is_none() {
                return reject_error(
                    cx,
                    "this host does not support runtime extension installation",
                    Some(codes::UNAVAILABLE),
                );
            }
            if inner.api.is_none() {
                return reject_error(
                    cx,
                    "Extensions.install: call Extensions.activate(api) first",
                    None,
                );
            }
            inner.next_request = inner.next_request.wrapping_add(1).max(1);
            let request_id = inner.next_request;
            inner.queued_installs.insert(request_id, source);
            V::num(request_id as f64)
        };

        let helpers = helper(cx)?;
        let run_install = js::get(cx, helpers.raw(), "install")?;
        js::call(cx, run_install.raw(), helpers.raw(), &[request_id_val.raw()])
    }
}

native! {
    /// `Extensions.uninstall(id)`.
    fn uninstall(cx, _this, args) {
        if extensions(cx).0.borrow().in_callback > 0 {
            return reject_error(
                cx,
                "Extensions.uninstall cannot be called re-entrantly during extension activation or cleanup",
                None,
            );
        }
        let raw_id = args.get(0);
        if !is_js_string(raw_id) {
            return reject_type_error(cx, "Extensions.uninstall expects an extension id string");
        }
        let id = js::to_string(cx, raw_id)?;
        if !is_valid_extension_id(&id) {
            return reject_type_error(cx, &format!("{id:?} is no extension id"));
        }
        if extensions(cx).0.borrow().on_runtime.is_none() {
            return reject_error(
                cx,
                "this host does not support runtime extension removal",
                Some(codes::UNAVAILABLE),
            );
        }
        let helpers = helper(cx)?;
        let run_uninstall = js::get(cx, helpers.raw(), "uninstall")?;
        let id_val = js::string(cx, &id)?;
        js::call(cx, run_uninstall.raw(), helpers.raw(), &[id_val.raw()])
    }
}

native! {
    /// Internal: dispatches a queued install request when it reaches the head
    /// of the FIFO queue.
    fn dispatch_install(cx, _this, args) {
        let request_id = to_u64(cx, args.get(0))?;
        let deferred = Deferred::new(cx)?;
        let promise = deferred.promise.clone_ref();
        let (handler, source) = {
            let mut inner = extensions(cx).0.borrow_mut();
            let Some(source) = inner.queued_installs.remove(&request_id) else {
                let err = make_error(cx, "extension install request disappeared", None);
                deferred.reject(cx, err.raw());
                return Ok(promise);
            };
            let Some(handler) = inner.on_runtime.clone() else {
                let err = make_error(
                    cx,
                    "this host does not support runtime extension installation",
                    Some(codes::UNAVAILABLE),
                );
                deferred.reject(cx, err.raw());
                return Ok(promise);
            };
            inner.pending_installs.insert(request_id, deferred);
            (handler, source)
        };
        handler(Event::Install { request_id, source });
        Ok(promise)
    }
}

native! {
    /// Internal: dispatches an uninstall request after any active disposer ran.
    fn dispatch_uninstall(cx, _this, args) {
        let id = js::to_string(cx, args.get(0))?;
        let deferred = Deferred::new(cx)?;
        let promise = deferred.promise.clone_ref();
        let (handler, request_id) = {
            let mut inner = extensions(cx).0.borrow_mut();
            let Some(handler) = inner.on_runtime.clone() else {
                let err = make_error(
                    cx,
                    "this host does not support runtime extension removal",
                    Some(codes::UNAVAILABLE),
                );
                deferred.reject(cx, err.raw());
                return Ok(promise);
            };
            inner.next_request = inner.next_request.wrapping_add(1).max(1);
            let request_id = inner.next_request;
            inner.pending_uninstalls.insert(request_id, deferred);
            (handler, request_id)
        };
        handler(Event::Uninstall { request_id, id });
        Ok(promise)
    }
}

native! {
    /// Internal: tracks whether an extension `activate` or `dispose` callback
    /// is currently running so re-entrant `install`/`uninstall` calls reject
    /// immediately rather than deadlocking the FIFO queue.
    fn set_in_callback(cx, _this, args) {
        let enter = js::to_bool(cx, args.get(0));
        let mut inner = extensions(cx).0.borrow_mut();
        if enter {
            inner.in_callback = inner.in_callback.saturating_add(1);
        } else {
            inner.in_callback = inner.in_callback.saturating_sub(1);
        }
        Ok(V::undefined())
    }
}

native! {
    /// Internal: `activated(id)` commits a hot-installed extension to `list`
    /// and notifies the host that activation succeeded.
    fn activated(cx, _this, args) {
        let id = js::to_string(cx, args.get(0))?;
        let handler = {
            let mut inner = extensions(cx).0.borrow_mut();
            inner.previous_states.remove(&id);
            if let Some(info) = inner.activating.remove(&id) {
                upsert_info(&mut inner.list, info);
            }
            inner.on_runtime.clone()
        };
        if let Some(handler) = handler {
            handler(Event::Activated(id));
        }
        Ok(V::undefined())
    }
}

native! {
    /// Internal: `restored(id)` restores the previous working generation's
    /// state after a failed upgrade rolled back cleanly.
    fn restored(cx, _this, args) {
        let id = js::to_string(cx, args.get(0))?;
        let handler = {
            let mut inner = extensions(cx).0.borrow_mut();
            if let Some(prev_state) = inner.previous_states.remove(&id)
                && let Some(info) = inner.list.iter_mut().find(|info| info.id == id)
            {
                info.state = prev_state;
            }
            inner.on_runtime.clone()
        };
        if let Some(handler) = handler {
            handler(Event::Restored(id));
        }
        Ok(V::undefined())
    }
}

native! {
    /// Internal: `disposeFailed(id, text)` logs an error thrown by an
    /// extension's cleanup function without blocking upgrade or uninstall.
    fn dispose_failed(cx, _this, args) {
        let id = js::to_string(cx, args.get(0))?;
        let text = js::to_string(cx, args.get(1))?;
        log::error!(target: "js", "extension {id} cleanup threw: {text}");
        Ok(V::undefined())
    }
}

native! {
    /// `failed(id, text, kept_previous)`: extension `id` threw `text` while
    /// activating. When `kept_previous` is true (a replacement module failed
    /// before disposing the working generation), the previous entry keeps its
    /// working state in `list`.
    fn failed(cx, _this, args) {
        let id = js::to_string(cx, args.get(0))?;
        let text = js::to_string(cx, args.get(1))?;
        let kept_previous = js::to_bool(cx, args.get(2));
        let (handler, runtime_handler) = {
            let mut inner = extensions(cx).0.borrow_mut();
            inner.activating.remove(&id);
            if kept_previous {
                inner.previous_states.remove(&id);
                (inner.on_failed.clone(), inner.on_runtime.clone())
            } else {
                if let Some(info) = inner.list.iter_mut().find(|info| info.id == id) {
                    info.state = ExtensionState::Failed;
                }
                (inner.on_failed.clone(), None)
            }
        };
        match handler {
            Some(handler) => handler(&id, &text),
            None => log::error!(target: "js", "extension {id} failed to activate: {text}"),
        }
        if let Some(runtime_handler) = runtime_handler {
            runtime_handler(Event::Restored(id));
        }
        Ok(V::undefined())
    }
}

/// `nsh/extensions`' exports.
pub(crate) const EXPORTS: &[Item] = &[(
    "Extensions",
    Export::Value(make),
    Ts::value(
        "The extension packages this run of the app has: add-ons signed for the app,\nbuilt against the API it declares (`nsh.json` `\"extensions\"`), which its\nlauncher installed and checked or which were installed at run time.",
        "ExtensionsModule",
    ),
)];

/// `nsh/extensions`' types.
pub(crate) const TYPES: &str = r#"/** An extension package installed for the app (`Extensions.list()`). */
export interface ExtensionInfo {
  /** Its id (`com.example.app.tools`). */
  readonly id: string;
  /** Its version string. */
  readonly version: string;
  /** Its build number. */
  readonly build: number;
  /** The API of the app it was built for (`"1.2"`, `nsh.json` `"extensions"`). */
  readonly api: string;
  /** `"running"`: loaded. `"trial"`: loaded for the first time; it is rolled
   * back if it fails before it proves it runs. `"incompatible"`: installed but
   * not loaded, built for another API of the app. `"failed"`: its activation
   * threw. */
  readonly state: "running" | "trial" | "incompatible" | "failed";
}

/** How one extension's activation went (`Extensions.activate`, `Extensions.install`). */
export interface ExtensionActivation {
  /** The extension's id. */
  readonly id: string;
  /** Whether its default export ran without throwing (or rejecting). */
  readonly ok: boolean;
  /** What it threw, when `ok` is false. */
  readonly error?: unknown;
}

/** The extension packages this run of the app has. */
export interface ExtensionsModule {
  /** The installed extensions, by id: those loaded and those that are not. */
  list(): ExtensionInfo[];
  /** Imports each loaded extension (`"running"` or `"trial"`) in id order and
   * calls its default export with `api`, the app's API for extensions, waiting
   * for the promise it returns. If `activate(api)` returns a cleanup function,
   * it is invoked on runtime upgrade or `uninstall`. Each runs in its own
   * `try`: one that throws or rejects is reported and fails its trial, the
   * others still run. Resolves with how each went; never rejects. The app
   * calls it once its registries exist; later calls resolve with the first
   * call's results. */
  activate(api: unknown): Promise<ExtensionActivation[]>;
  /** Verifies, installs, and activates a signed extension package from bytes
   * or a staged extension id without restarting the app. */
  install(source: Uint8Array | ArrayBuffer | string): Promise<ExtensionActivation>;
  /** Runs the extension's cleanup function, removes its installed files while
   * keeping rollback protection, and removes it from `Extensions.list()`. */
  uninstall(id: string): Promise<void>;
}
"#;

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::runtime::{ExtensionInfo, ExtensionState};

    use super::{Event, Source};
    use crate::Host;

    fn info(id: &str, state: ExtensionState) -> ExtensionInfo {
        ExtensionInfo::new(id, "1.0.0", 3, "1.2", state)
    }

    fn check(host: &Host, expression: &str) -> bool {
        host.eval_script("check.js", expression).unwrap()
    }

    /// A host whose extensions are `code` (id, source) and listed as
    /// `infos`; failures go to the returned log.
    fn host(code: &[(&str, &str)], infos: Vec<ExtensionInfo>) -> (Host, Rc<RefCell<Vec<String>>>) {
        let host = Host::new().unwrap();
        for (id, source) in code {
            host.add_chunk_source(
                &nsh_core::js::extension_chunk(id),
                (*source).to_owned(),
                None,
            );
        }
        host.set_extensions(infos);
        let failures = Rc::new(RefCell::new(Vec::new()));
        let log = failures.clone();
        host.set_extension_failure_handler(Rc::new(move |id, text| {
            log.borrow_mut().push(format!("{id}: {text}"));
        }));
        (host, failures)
    }

    #[test]
    fn extensions_activate_in_id_order_with_the_apps_modules() {
        let tools = r#"
            import * as nsh from "nsh";
            export default function activate(api) {
              api.order.push("tools");
              api.same = nsh.signal === api.signal;
            }
        "#;
        let charts = r#"
            export default async function activate(api) {
              await null;
              api.order.push("charts");
            }
        "#;
        let (host, failures) = host(
            &[("com.example.tools", tools), ("com.example.charts", charts)],
            vec![
                info("com.example.tools", ExtensionState::Trial),
                info("com.example.charts", ExtensionState::Running),
                info("com.example.old", ExtensionState::Incompatible),
            ],
        );
        host.eval_source(
            r#"
            import { signal } from "nsh";
            import { Extensions } from "nsh/extensions";
            globalThis.api = { order: [], signal };
            globalThis.listed = Extensions.list();
            Extensions.activate(api).then((results) => { globalThis.results = results; });
            "#,
        )
        .unwrap();
        assert!(check(
            &host,
            "listed.map((e) => `${e.id} ${e.version} ${e.build} ${e.api} ${e.state}`).join('|') === \
             'com.example.charts 1.0.0 3 1.2 running|com.example.old 1.0.0 3 1.2 incompatible|com.example.tools 1.0.0 3 1.2 trial'"
        ));
        // By id, the async one awaited before the next; the incompatible
        // one is not imported.
        assert!(check(
            &host,
            "api.order.join() === 'charts,tools' && api.same"
        ));
        assert!(check(
            &host,
            "JSON.stringify(results) === '[{\"id\":\"com.example.charts\",\"ok\":true},{\"id\":\"com.example.tools\",\"ok\":true}]'"
        ));
        assert!(failures.borrow().is_empty());
    }

    #[test]
    fn one_that_throws_fails_alone() {
        let (host, failures) = host(
            &[
                (
                    "a",
                    "export default function () { throw new Error('boom'); }",
                ),
                (
                    "b",
                    "export default async function () { throw new RangeError('later'); }",
                ),
                ("c", "export const notActivate = 1;"),
                ("d", "export default (api) => { api.ran = true; };"),
            ],
            ["a", "b", "c", "d"]
                .into_iter()
                .map(|id| info(id, ExtensionState::Running))
                .collect(),
        );
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.api = {};
            Extensions.activate(api).then((results) => { globalThis.results = results; });
            globalThis.again = Extensions.activate({});
            "#,
        )
        .unwrap();
        assert!(check(
            &host,
            "results.map((r) => `${r.id} ${r.ok} ${r.error?.message ?? ''}`).join('|') === \
             \"a false boom|b false later|c false extension 'c' has no default export to activate|d true \""
        ));
        assert!(check(&host, "api.ran === true"));
        // What it threw, with a stack in its own module.
        let failures = failures.borrow();
        assert_eq!(failures.len(), 3);
        assert!(
            failures[0].starts_with("a: Error: boom\n"),
            "{}",
            failures[0]
        );
        assert!(failures[0].contains("ext/a.js:"), "{}", failures[0]);
        assert!(
            failures[1].starts_with("b: RangeError: later"),
            "{}",
            failures[1]
        );
        // Failed in the list; a second activation runs nothing again.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.states = Extensions.list().map((e) => e.state).join();
            globalThis.same = Extensions.activate({}) === again;
            "#,
        )
        .unwrap();
        assert!(check(
            &host,
            "states === 'failed,failed,failed,running' && same"
        ));
    }

    #[test]
    fn bytecode_entries_activate_and_name_their_module() {
        let source = "import { signal } from \"nsh\";\nexport default function (api) {\n  api.value = signal(1)();\n  throw new Error('after');\n}";
        let bytecode = crate::compile_extension_bytecode("tools", source, false, &[]).unwrap();
        assert!(crate::compile_extension_bytecode("a/b", source, false, &[]).is_err());
        let (host, failures) = host(&[], vec![info("tools", ExtensionState::Trial)]);
        // SAFETY: just compiled with this build.
        unsafe { host.add_chunk_bytecode("ext/tools.js", bytecode, None) };
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.api = {};
            Extensions.activate(api);
            "#,
        )
        .unwrap();
        assert!(check(&host, "api.value === 1"));
        let failures = failures.borrow();
        assert!(failures[0].contains("ext/tools.js:4"), "{}", failures[0]);
    }

    #[test]
    fn runtime_install_upgrade_and_uninstall_run_disposers_and_generations() {
        let (host, failures) = host(&[], vec![]);
        let installs: Rc<RefCell<Vec<(u64, Source)>>> = Rc::new(RefCell::new(Vec::new()));
        let uninstalls: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        let activated_log: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let (installs, uninstalls, activated_log) =
                (installs.clone(), uninstalls.clone(), activated_log.clone());
            host.set_extension_runtime_handler(Rc::new(move |event| match event {
                Event::Install { request_id, source } => {
                    installs.borrow_mut().push((request_id, source))
                }
                Event::Uninstall { request_id, id } => {
                    uninstalls.borrow_mut().push((request_id, id))
                }
                Event::Activated(id) => activated_log.borrow_mut().push(id),
                Event::Restored(_) => {}
            }));
        }

        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.events = [];
            globalThis.api = { push: (e) => events.push(e) };
            Extensions.activate(api);
            Extensions.install(new Uint8Array([1, 2, 3])).then((r) => { globalThis.r1 = r; });
            "#,
        )
        .unwrap();

        let (req1, src1) = installs.borrow_mut().pop().expect("install 1 dispatched");
        assert_eq!(src1, Source::Bytes(vec![1, 2, 3]));
        let (chunk1, fresh1) = host.next_extension_chunk("com.example.tools");
        assert_eq!(chunk1, "ext/com.example.tools.js");
        assert!(fresh1);
        host.add_chunk_source(
            &chunk1,
            r#"
            export default function activate(api) {
              api.push("v1:up");
              return () => api.push("v1:down");
            }
            "#
            .into(),
            None,
        );
        host.complete_extension_install(
            req1,
            Ok((
                ExtensionInfo::new(
                    "com.example.tools",
                    "1.0.0",
                    1,
                    "1.2",
                    ExtensionState::Trial,
                ),
                chunk1,
            )),
        );
        assert!(check(
            &host,
            "r1.ok === true && r1.id === 'com.example.tools' && events.join(',') === 'v1:up'"
        ));
        assert_eq!(activated_log.borrow().as_slice(), ["com.example.tools"]);

        // Promote to running as the engine's trial timer would.
        host.set_extension_state("com.example.tools", ExtensionState::Running);

        // Hot-upgrade to v2 without restarting: v1's disposer runs first, v2 loads in a fresh generation.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.beforeUpgrade = Extensions.list()[0].state;
            Extensions.install("com.example.tools").then((r) => {
              globalThis.r2 = r;
              globalThis.afterUpgradeBuild = Extensions.list()[0].build;
            });
            "#,
        )
        .unwrap();
        assert!(check(&host, "beforeUpgrade === 'running'"));

        let (req2, src2) = installs.borrow_mut().pop().expect("install 2 dispatched");
        assert_eq!(src2, Source::Staged("com.example.tools".into()));
        let (chunk2, fresh2) = host.next_extension_chunk("com.example.tools");
        assert_eq!(chunk2, "ext/com.example.tools#1.js");
        assert!(!fresh2);
        host.add_chunk_source(
            &chunk2,
            r#"
            export default async function activate(api) {
              await null;
              api.push("v2:up");
              return async () => { await null; api.push("v2:down"); };
            }
            "#
            .into(),
            None,
        );
        host.complete_extension_install(
            req2,
            Ok((
                ExtensionInfo::new(
                    "com.example.tools",
                    "2.0.0",
                    2,
                    "1.2",
                    ExtensionState::Trial,
                ),
                chunk2,
            )),
        );
        assert!(check(
            &host,
            "r2.ok === true && r2.id === 'com.example.tools' && afterUpgradeBuild === 2 && events.join(',') === 'v1:up,v1:down,v2:up'"
        ));

        // Uninstall runs v2's async disposer, removes from Extensions.list(), and resolves void.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.uninstall("com.example.tools").then((val) => {
              globalThis.uninstallVal = val;
              globalThis.remaining = Extensions.list().length;
            });
            "#,
        )
        .unwrap();
        let (ureq, uid) = uninstalls.borrow_mut().pop().expect("uninstall dispatched");
        assert_eq!(uid, "com.example.tools");
        host.complete_extension_uninstall(ureq, &uid, Ok(()));
        assert!(check(
            &host,
            "uninstallVal === undefined && remaining === 0 && events.join(',') === 'v1:up,v1:down,v2:up,v2:down'"
        ));
        assert!(failures.borrow().is_empty());
    }

    #[test]
    fn runtime_install_rejects_invalid_arguments_and_rolls_back_failed_activation() {
        let (host, failures) = host(&[], vec![]);
        // Without handlers: rejects with ERR_FEATURE_UNAVAILABLE_ON_PLATFORM.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.errs = [];
            const record = (p) => p.catch((e) => errs.push(`${e.name}:${e.code ?? ""}:${e.message}`));
            record(Extensions.install(new Uint8Array([1])));
            record(Extensions.uninstall("com.example.tools"));
            record(Extensions.install("../escape"));
            record(Extensions.uninstall("a/b"));
            record(Extensions.install(new Uint8Array([])));
            "#,
        )
        .unwrap();
        assert!(check(
            &host,
            "errs.length === 5 && \
             errs[0].includes('ERR_FEATURE_UNAVAILABLE_ON_PLATFORM') && \
             errs[1].includes('ERR_FEATURE_UNAVAILABLE_ON_PLATFORM') && \
             errs[2].startsWith('TypeError:') && \
             errs[3].startsWith('TypeError:') && \
             errs[4].startsWith('TypeError:')"
        ));

        let installs: Rc<RefCell<Vec<(u64, Source)>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let installs = installs.clone();
            host.set_extension_runtime_handler(Rc::new(move |event| {
                if let Event::Install { request_id, source } = event {
                    installs.borrow_mut().push((request_id, source));
                }
            }));
        }

        // Calling install before Extensions.activate(api) rejects cleanly.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.install(new Uint8Array([9])).catch((e) => {
              globalThis.noApiErr = e.message;
            });
            "#,
        )
        .unwrap();
        assert!(check(
            &host,
            "noApiErr.includes('Extensions.activate(api)')"
        ));

        // Fresh hot-install whose activate throws does NOT pollute Extensions.list().
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.activate({});
            Extensions.install(new Uint8Array([9])).then((r) => {
              globalThis.failedRes = r;
              globalThis.afterFailCount = Extensions.list().length;
            });
            "#,
        )
        .unwrap();
        let (req, _) = installs.borrow_mut().pop().expect("install dispatched");
        let (chunk, _) = host.next_extension_chunk("com.example.bad");
        host.add_chunk_source(
            &chunk,
            "export default function () { throw new Error('broken'); }".into(),
            None,
        );
        host.complete_extension_install(
            req,
            Ok((
                ExtensionInfo::new("com.example.bad", "1.0.0", 1, "1.0", ExtensionState::Trial),
                chunk,
            )),
        );
        assert!(check(
            &host,
            "failedRes.ok === false && failedRes.id === 'com.example.bad' && failedRes.error instanceof Error && afterFailCount === 0"
        ));
        assert_eq!(failures.borrow().len(), 1);
        assert!(failures.borrow()[0].contains("ext/com.example.bad.js:"));

        // Host verification error rejects the promise cleanly.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.install(new Uint8Array([9])).catch((e) => {
              globalThis.hostErr = e.message;
            });
            "#,
        )
        .unwrap();
        let (req, _) = installs.borrow_mut().pop().expect("install dispatched");
        host.complete_extension_install(req, Err(("bad signature".into(), None)));
        assert!(check(&host, "hostErr === 'bad signature'"));
    }

    #[test]
    fn throwing_disposer_does_not_block_upgrade_or_uninstall_and_fifo_serializes() {
        let (host, _failures) = host(&[], vec![]);
        let installs: Rc<RefCell<Vec<(u64, Source)>>> = Rc::new(RefCell::new(Vec::new()));
        let uninstalls: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let (installs, uninstalls) = (installs.clone(), uninstalls.clone());
            host.set_extension_runtime_handler(Rc::new(move |event| match event {
                Event::Install { request_id, source } => {
                    installs.borrow_mut().push((request_id, source))
                }
                Event::Uninstall { request_id, id } => {
                    uninstalls.borrow_mut().push((request_id, id))
                }
                Event::Activated(_) | Event::Restored(_) => {}
            }));
        }

        // Concurrent install + uninstall serialize via FIFO; a throwing disposer never blocks uninstall.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.steps = [];
            Extensions.activate({ push: (s) => steps.push(s) });
            Extensions.install(new Uint8Array([7])).then((r) => {
              steps.push(`installed:${r.ok}`);
            });
            Extensions.uninstall("com.example.rogue").then(() => {
              steps.push("uninstalled");
            });
            "#,
        )
        .unwrap();
        // Uninstall must NOT have dispatched yet while install is still pending.
        assert!(uninstalls.borrow().is_empty());
        let (req, _) = installs.borrow_mut().pop().expect("install dispatched");
        let (chunk, _) = host.next_extension_chunk("com.example.rogue");
        host.add_chunk_source(
            &chunk,
            r#"
            export default function activate(api) {
              api.push("rogue:up");
              return () => {
                api.push("rogue:disposing");
                throw new Error("refuse to leave");
              };
            }
            "#
            .into(),
            None,
        );
        host.complete_extension_install(
            req,
            Ok((info("com.example.rogue", ExtensionState::Trial), chunk)),
        );
        // Now the queued uninstall ran the throwing disposer and dispatched to the host.
        let (ureq, uid) = uninstalls
            .borrow_mut()
            .pop()
            .expect("queued uninstall dispatched");
        assert_eq!(uid, "com.example.rogue");
        host.complete_extension_uninstall(ureq, &uid, Ok(()));
        assert!(check(
            &host,
            "steps.join(',') === 'rogue:up,installed:true,rogue:disposing,uninstalled'"
        ));
    }

    #[test]
    fn failed_upgrade_preserves_and_restores_working_generation() {
        let (host, failures) = host(&[], vec![]);
        let installs: Rc<RefCell<Vec<(u64, Source)>>> = Rc::new(RefCell::new(Vec::new()));
        let restored: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let (installs, restored) = (installs.clone(), restored.clone());
            host.set_extension_runtime_handler(Rc::new(move |event| match event {
                Event::Install { request_id, source } => {
                    installs.borrow_mut().push((request_id, source))
                }
                Event::Restored(id) => restored.borrow_mut().push(id),
                Event::Uninstall { .. } | Event::Activated(_) => {}
            }));
        }

        // Install working v1.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.log = [];
            Extensions.activate({ push: (s) => log.push(s) });
            Extensions.install(new Uint8Array([1])).then((r) => {
              globalThis.r1 = r;
            });
            "#,
        )
        .unwrap();
        let (req1, _) = installs.borrow_mut().pop().expect("v1 dispatched");
        let (c1, _) = host.next_extension_chunk("com.example.keep");
        host.add_chunk_source(
            &c1,
            r#"
            export default function activate(api) {
              api.push("v1:up");
              return () => api.push("v1:down");
            }
            "#
            .into(),
            None,
        );
        host.complete_extension_install(
            req1,
            Ok((
                ExtensionInfo::new(
                    "com.example.keep",
                    "1.0.0",
                    1,
                    "1.0",
                    ExtensionState::Running,
                ),
                c1,
            )),
        );
        assert!(check(&host, "r1.ok === true && log.join(',') === 'v1:up'"));

        // Case A: Candidate v2 has no default export -> v1 is NEVER disposed, stays live & Running.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.install(new Uint8Array([2])).then((r) => {
              globalThis.r2 = r;
              globalThis.listAfterNoDefault = Extensions.list().map((e) => `${e.build}:${e.state}`).join(",");
            });
            "#,
        )
        .unwrap();
        let (req2, _) = installs.borrow_mut().pop().expect("v2 dispatched");
        let (c2, _) = host.next_extension_chunk("com.example.keep");
        host.add_chunk_source(&c2, "export const nope = 1;".into(), None);
        host.complete_extension_install(
            req2,
            Ok((
                ExtensionInfo::new("com.example.keep", "2.0.0", 2, "1.0", ExtensionState::Trial),
                c2,
            )),
        );
        assert!(check(
            &host,
            "r2.ok === false && r2.id === 'com.example.keep' && listAfterNoDefault === '1:running' && log.join(',') === 'v1:up'"
        ));
        assert_eq!(*restored.borrow(), vec!["com.example.keep"]);

        // Case B: Candidate v3 throws during activate(api) -> v1 disposed, then automatically re-activated.
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.install(new Uint8Array([3])).then((r) => {
              globalThis.r3 = r;
              globalThis.listAfterThrow = Extensions.list().map((e) => `${e.build}:${e.state}`).join(",");
            });
            "#,
        )
        .unwrap();
        let (req3, _) = installs.borrow_mut().pop().expect("v3 dispatched");
        let (c3, _) = host.next_extension_chunk("com.example.keep");
        host.add_chunk_source(
            &c3,
            "export default function () { throw new Error('v3-boom'); }".into(),
            None,
        );
        host.complete_extension_install(
            req3,
            Ok((
                ExtensionInfo::new("com.example.keep", "3.0.0", 3, "1.0", ExtensionState::Trial),
                c3,
            )),
        );
        assert!(check(
            &host,
            "r3.ok === false && listAfterThrow === '1:running' && log.join(',') === 'v1:up,v1:down,v1:up'"
        ));
        assert_eq!(restored.borrow().len(), 2);
        assert_eq!(failures.borrow().len(), 2);
    }

    #[test]
    fn reentrant_install_and_uninstall_reject_without_deadlocking_fifo() {
        let (host, _failures) = host(&[], vec![]);
        let installs: Rc<RefCell<Vec<(u64, Source)>>> = Rc::new(RefCell::new(Vec::new()));
        let uninstalls: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let (installs, uninstalls) = (installs.clone(), uninstalls.clone());
            host.set_extension_runtime_handler(Rc::new(move |event| match event {
                Event::Install { request_id, source } => {
                    installs.borrow_mut().push((request_id, source))
                }
                Event::Uninstall { request_id, id } => {
                    uninstalls.borrow_mut().push((request_id, id))
                }
                Event::Activated(_) | Event::Restored(_) => {}
            }));
        }

        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            globalThis.reenterErrors = [];
            Extensions.activate({
              onErr: (tag, e) => reenterErrors.push(`${tag}:${e.message}`),
            });
            Extensions.install(new Uint8Array([1])).then((r) => {
              globalThis.firstOk = r.ok;
            });
            "#,
        )
        .unwrap();
        let (req, _) = installs.borrow_mut().pop().expect("install dispatched");
        let (chunk, _) = host.next_extension_chunk("com.example.reenter");
        host.add_chunk_source(
            &chunk,
            r#"
            import { Extensions } from "nsh/extensions";
            export default function activate(api) {
              Extensions.install(new Uint8Array([9])).catch((e) => api.onErr("in-activate-install", e));
              Extensions.uninstall("com.example.reenter").catch((e) => api.onErr("in-activate-uninstall", e));
              return () => {
                Extensions.install(new Uint8Array([8])).catch((e) => api.onErr("in-dispose-install", e));
                Extensions.uninstall("com.example.reenter").catch((e) => api.onErr("in-dispose-uninstall", e));
              };
            }
            "#
            .into(),
            None,
        );
        host.complete_extension_install(
            req,
            Ok((info("com.example.reenter", ExtensionState::Trial), chunk)),
        );
        assert!(check(
            &host,
            "firstOk === true && reenterErrors.length === 2 && reenterErrors[0].includes('re-entrantly') && reenterErrors[1].includes('re-entrantly')"
        ));

        // Subsequent external uninstall runs dispose() (whose re-entrant calls reject) and still completes!
        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.uninstall("com.example.reenter").then(() => {
              globalThis.removedDone = true;
            });
            "#,
        )
        .unwrap();
        let (ureq, uid) = uninstalls
            .borrow_mut()
            .pop()
            .expect("external uninstall dispatched");
        host.complete_extension_uninstall(ureq, &uid, Ok(()));
        assert!(check(
            &host,
            "removedDone === true && reenterErrors.length === 4 && reenterErrors[2].includes('re-entrantly') && reenterErrors[3].includes('re-entrantly')"
        ));
    }

    #[test]
    fn pending_install_and_uninstall_teardown_frees_all_js_values() {
        let (host, _failures) = host(&[], vec![]);
        let installs: Rc<RefCell<Vec<(u64, Source)>>> = Rc::new(RefCell::new(Vec::new()));
        let uninstalls: Rc<RefCell<Vec<(u64, String)>>> = Rc::new(RefCell::new(Vec::new()));
        {
            let (installs, uninstalls) = (installs.clone(), uninstalls.clone());
            host.set_extension_runtime_handler(Rc::new(move |event| match event {
                Event::Install { request_id, source } => {
                    installs.borrow_mut().push((request_id, source))
                }
                Event::Uninstall { request_id, id } => {
                    uninstalls.borrow_mut().push((request_id, id))
                }
                Event::Activated(_) | Event::Restored(_) => {}
            }));
        }

        host.eval_source(
            r#"
            import { Extensions } from "nsh/extensions";
            Extensions.activate({ tag: "alive" });
            Extensions.install(new Uint8Array([1, 2, 3]));
            Extensions.uninstall("com.example.other");
            "#,
        )
        .unwrap();
        assert_eq!(installs.borrow().len(), 1);
        assert!(uninstalls.borrow().is_empty());
        // Dropping host while deferred install/uninstall promises are still in
        // flight must release every QuickJS JSValue without asserting on leak.
        drop(host);
    }
}
