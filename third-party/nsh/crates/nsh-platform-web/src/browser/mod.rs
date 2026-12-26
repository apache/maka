//! Browser JavaScript's value and reactive bridge. App execution stays in
//! the page; this module contains no interpreter or source evaluator.
mod animation;
mod bindings;
mod canvas;
mod compat;
mod dom;
mod engine;
mod events;
mod fetch;
#[cfg(feature = "browser-tests")]
mod fixtures;
mod gesture;
mod handles;
mod keymap;
mod modules;
mod protocol;
mod reactive;
mod resource;
mod rows;
mod standard;
mod timers;
mod values;

use std::{cell::RefCell, rc::Rc};

use nsh_core::{element::JsHost, js::host::HostInput};
use values::{Args, EXCEPTION, Value};

thread_local! {
    /// The page runs on an Apple platform, as its last environment said:
    /// `mod` in keystrokes is Command there.
    static APPLE_KEYBOARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Records the page's keyboard conventions (its environment's
/// `appleKeyboard`), for `captureKeys` decoding.
pub(crate) fn set_apple_keyboard(apple: bool) {
    APPLE_KEYBOARD.with(|apple_keyboard| apple_keyboard.set(apple));
}

/// Whether the page's keyboard conventions are Apple's (`mod` is Command).
pub(crate) fn apple_keyboard() -> bool {
    APPLE_KEYBOARD.with(std::cell::Cell::get)
}

struct Runtime {
    reactive: Rc<reactive::Runtime>,
    modules: modules::Modules,
    bindings: Rc<bindings::Bindings>,
    dom: dom::Dom,
    rows: rows::Rows,
    resources: resource::Resources,
    standard: standard::Standard,
    animation: animation::Animations,
    gestures: gesture::Gestures,
    timers: timers::Timers,
    fetches: fetch::Fetches,
    listener: RefCell<Option<Value>>,
    registries: RefCell<Vec<nsh_core::element::Registry>>,
    tokens: RefCell<Option<std::sync::Arc<nsh_core::element::Tokens>>>,
    theme: RefCell<Option<nsh_core::element::ThemeTokens>>,
    /// The theme file the app was built with (`setup`), which
    /// `setTheme(null)` gives back.
    built_theme: RefCell<Option<String>>,
    host: RefCell<Option<Rc<dyn nsh_core::host_channel::HostBridge>>>,
    wake: RefCell<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    fonts: RefCell<Vec<String>>,
    options: RefCell<(Option<String>, Option<String>)>,
    call_depth: std::cell::Cell<u32>,
}
struct CallDepth<'a>(&'a Runtime);
impl<'a> CallDepth<'a> {
    fn enter(runtime: &'a Runtime) -> Self {
        runtime.call_depth.set(runtime.call_depth.get() + 1);
        Self(runtime)
    }
}
impl Drop for CallDepth<'_> {
    fn drop(&mut self) {
        let depth = self.0.call_depth.get().saturating_sub(1);
        self.0.call_depth.set(depth);
        if depth == 0 && !self.0.bindings.stopped.get() {
            self.0.dom.flush_releases();
            // An input goes back to its text at the next pump
            // (`Dom::rewrite_texts`). JavaScript queued no op for it, and so
            // asked for none: a timer's write has no other.
            if self.0.reactive.has_rewritten() {
                crate::ffi::request_pump();
            }
        }
    }
}
impl Default for Runtime {
    fn default() -> Self {
        let bindings = bindings::Bindings::new();
        let reactive = Rc::new(reactive::Runtime::default());
        *bindings.reactive.borrow_mut() = Rc::downgrade(&reactive);
        Self {
            reactive,
            modules: modules::Modules::new(bindings.clone()),
            dom: dom::Dom::new(bindings.clone()),
            rows: rows::Rows::default(),
            resources: resource::Resources::default(),
            standard: standard::Standard::default(),
            animation: animation::Animations::default(),
            gestures: gesture::Gestures::default(),
            timers: timers::Timers::default(),
            fetches: fetch::Fetches::default(),
            listener: RefCell::default(),
            registries: RefCell::default(),
            tokens: RefCell::default(),
            theme: RefCell::default(),
            built_theme: RefCell::default(),
            host: RefCell::default(),
            wake: RefCell::default(),
            fonts: RefCell::default(),
            options: RefCell::default(),
            call_depth: std::cell::Cell::new(0),
            bindings,
        }
    }
}
impl Runtime {
    /// Makes `error` the JS exception the call throws (its class, message
    /// and `code` / ... fields); the `PropError` returned carries its
    /// message.
    fn throw(&self, error: nsh_core::element::JsError) -> nsh_core::element::PropError {
        use nsh_core::element::IntoThrown;
        let thrown = error.into_thrown();
        if let Ok(value) = self.modules.error(&thrown) {
            values::invoke(37, value.0, 0, 0, 0.0);
        }
        nsh_core::element::PropError(thrown.message().into())
    }

    fn call(&self, op: u32, args: &Args) -> Result<Value, nsh_core::element::PropError> {
        match op {
            1000..=1006 => self.timers.call(op, args),
            1007..=1009 => self.fetches.call(op, args),
            // Why the engine refuses a WebSocket to the URL before it
            // reaches the network (a test's: `System::refuse_connections`),
            // or `undefined`: the realm's `WebSocket` (`testing.js`).
            1010 => {
                let url = args.index(0)?.as_string().unwrap_or_default();
                let refused = self.bindings.system.borrow().check_connection(&url);
                match refused {
                    Ok(()) => Ok(Value(0)),
                    Err(error) => Value::string(error.message()),
                }
            }
            800..=807 => self.resources.call(op, args),
            900..=906 => self.standard.call(op, args),
            700..=702 => self.gestures.call(&self.bindings, op, args),
            313..=318 => self.dom.call(op, args),
            600..=606 => canvas::call(&self.bindings, op, args),
            500..=507 => self.animation.call(&self.bindings, op, args),
            450..=451 => keymap::call(&self.bindings, op, args),
            310..=312 => self.rows.call(op, args),
            300..=309 => self.dom.call(op, args),
            100..=115 => self.reactive.call(op, args),
            430 => {
                let host = self.host.borrow().clone();
                let available = host.as_ref().is_some_and(|host| host.available());
                let params = host
                    .map(|host| host.params())
                    .unwrap_or_else(|| serde_json::json!({}));
                let params = self.bindings.json(&params)?;
                Value::array([
                    Value(if available { 3 } else { 2 }),
                    Value(params.0[0] as u32),
                ])
            }
            // The SDK channel's calls and posts (`host.js`): what fails is
            // thrown as `nsh-js`'s channel throws it, with its class and
            // `code` (`nsh_core::host_channel`'s errors).
            431 | 432 => {
                let name = args
                    .index(0)?
                    .as_string()
                    .ok_or_else(|| nsh_core::element::PropError("host: a message name".into()))?;
                nsh_core::host_channel::check_name(&name).map_err(nsh_core::element::PropError)?;
                let checked = nsh_core::host_channel::check_call(
                    &self.bindings.system.borrow().access,
                    &name,
                );
                checked.map_err(|e| self.throw(e))?;
                let data = protocol::to_json(&compat::Value::new(args.index(1)?.clone()))?;
                let id = args.index(2)?.as_number().unwrap_or(0.0) as u64;
                let host = self
                    .host
                    .borrow()
                    .clone()
                    .ok_or_else(|| self.throw(nsh_core::host_channel::no_host()))?;
                if op == 431 {
                    host.call(id, &name, data).map_err(|message| {
                        self.throw(nsh_core::host_channel::host_error(&message))
                    })?;
                } else {
                    host.post(&name, data);
                }
                Ok(Value(0))
            }
            200 => {
                let registries = self.registries.borrow().clone();
                if registries.is_empty() {
                    let fallback: Vec<_> = nsh_core::runtime::registries()
                        .iter()
                        .cloned()
                        .chain(crate::fs_registry())
                        .chain(crate::audio_registry())
                        .chain(crate::media_session_registry())
                        .collect();
                    self.modules.describe(&fallback)
                } else {
                    self.modules.describe(&registries)
                }
            }
            402 => {
                use nsh_core::element::Token;
                let name = args.index(0)?.as_string().unwrap_or_default();
                let dark = args.index(1)?.truthy();
                let token = self.tokens.borrow().as_ref().and_then(|t| t.get(&name));
                match token {
                    Some(Token::Number(n)) => Ok(Value::number(n.into())),
                    Some(Token::Font(f)) => Value::string(&f),
                    Some(Token::Color(c)) => Value::string(&format!(
                        "#{:08x}",
                        nsh_core::Color::from(if dark { c.dark } else { c.light }).0
                    )),
                    None => Ok(Value(0)),
                }
            }
            403 => {
                let json = args.index(0)?.as_string().unwrap_or_default();
                let tokens = self
                    .theme
                    .borrow()
                    .as_ref()
                    .and_then(|theme| theme.of(&json));
                if let Some(tokens) = tokens {
                    *self.tokens.borrow_mut() = Some(std::sync::Arc::new(tokens));
                }
                *self.built_theme.borrow_mut() = Some(json);
                Ok(Value(0))
            }
            // `setTheme(theme)`, as nsh-js's (`env.rs`): the theme read whole
            // or a `TypeError` naming what is not; `null`, the one the app
            // was built with. The page reads `token()` from here at once.
            406 => {
                use nsh_core::element::JsError;
                let value = args.index(0)?;
                let theme = self.theme.borrow();
                let (json, tokens) = if value.is_nullish() {
                    let built = self.built_theme.borrow().clone();
                    let json = built.unwrap_or_else(|| r#"{"cssVars":{}}"#.to_owned());
                    let tokens = theme.as_ref().and_then(|t| t.of(&json));
                    (json, tokens)
                } else if value.is_object() {
                    let json = protocol::to_json(&compat::Value::new(value.clone()))?.to_string();
                    match theme.as_ref().and_then(|t| t.checked(&json)) {
                        Some(Err(what)) => {
                            return Err(self.throw(JsError::Type(format!("setTheme: {what}"))));
                        }
                        Some(Ok(tokens)) => (json, Some(tokens)),
                        None => (json, None),
                    }
                } else {
                    let message = "setTheme: expected a theme ({ cssVars }) or null";
                    return Err(self.throw(JsError::Type(message.into())));
                };
                self.bindings.ops.borrow_mut().push(nsh_core::Op::SetProp {
                    id: nsh_core::ROOT_ID,
                    prop: nsh_core::Prop::UiTheme(json.into()),
                });
                if let Some(tokens) = tokens {
                    *self.tokens.borrow_mut() = Some(std::sync::Arc::new(tokens));
                }
                Ok(Value(0))
            }
            // `nsh:rt`'s `i18n(json)`: the core's components translate with
            // the bundle's translations too (`browser/i18n.js` keeps its own
            // for `t`; the browser's `Intl` has every language).
            407 => {
                let json = args.index(0)?.as_string().unwrap_or_default();
                let value: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
                let translations = value
                    .get("translations")
                    .map(|t| nsh_core::i18n::Translations::from_json(&t.to_string()))
                    .and_then(Result::ok)
                    .unwrap_or_default();
                self.bindings.ops.borrow_mut().push(nsh_core::Op::Rust(
                    nsh_core::element::RustOp {
                        call: 0,
                        run: nsh_core::element::RustCall::Op(Box::new(move |module| {
                            module.set_translations(translations);
                            Ok(Box::new(()))
                        })),
                    },
                ));
                Ok(Value(0))
            }
            // `setLocale(tag | null)`, checked by `i18n.js`: the engine shows
            // the app in it and sends the environment again.
            408 => {
                let tag = args.index(0)?.as_string();
                let locale = tag.as_deref().and_then(nsh_core::platform::Locale::parse);
                self.bindings.ops.borrow_mut().push(nsh_core::Op::Rust(
                    nsh_core::element::RustOp {
                        call: 0,
                        run: nsh_core::element::RustCall::Op(Box::new(move |module| {
                            module.set_locale(locale);
                            Ok(Box::new(()))
                        })),
                    },
                ));
                Ok(Value(0))
            }
            // `setFontScale(scale | "system")`, checked by `environment.js`
            // (`"system"` comes as `null`): the engine shows the app's text
            // at it and sends the environment again.
            410 => {
                let scale = args.index(0)?.as_number().map(|scale| scale as f32);
                self.bindings.ops.borrow_mut().push(nsh_core::Op::Rust(
                    nsh_core::element::RustOp {
                        call: 0,
                        run: nsh_core::element::RustCall::Op(Box::new(move |_| {
                            nsh_core::element::set_font_scale(scale);
                            Ok(Box::new(()))
                        })),
                    },
                ));
                Ok(Value(0))
            }
            // A development bundle starts, and a hot update of it (`hot.js`).
            411 | 412 => {
                self.bindings.ops.borrow_mut().push(if op == 411 {
                    nsh_core::Op::TakeHotUpdates
                } else {
                    nsh_core::Op::HotUpdate
                });
                Ok(Value(0))
            }
            // `addTranslations(json)`, checked by `i18n.js`: merges runtime
            // translations into the core's dictionary too.
            409 => {
                let json = args.index(0)?.as_string().unwrap_or_default();
                if let Ok(map) = serde_json::from_str::<
                    std::collections::HashMap<String, std::collections::HashMap<String, String>>,
                >(&json)
                {
                    self.bindings.ops.borrow_mut().push(nsh_core::Op::Rust(
                        nsh_core::element::RustOp {
                            call: 0,
                            run: nsh_core::element::RustCall::Op(Box::new(move |module| {
                                module.add_translations(map);
                                Ok(Box::new(()))
                            })),
                        },
                    ));
                }
                Ok(Value(0))
            }
            404 => {
                let uri = args
                    .index(0)?
                    .as_string()
                    .ok_or_else(|| nsh_core::element::PropError("expected font URI".into()))?;
                self.fonts.borrow_mut().push(uri);
                Ok(args.index(1)?.clone())
            }
            405 => {
                let json = args.index(0)?.as_string().unwrap_or_default();
                if let Ok(value) = serde_json::from_str(&json) {
                    let setting = nsh_core::StatusBarSetting::from_json(&value);
                    self.bindings.ops.borrow_mut().push(nsh_core::Op::Command {
                        id: 1,
                        command: nsh_core::Command::SetStatusBar(setting),
                    });
                }
                Ok(Value(0))
            }
            401 => {
                let id = args.index(0)?.as_string();
                let capabilities = args.index(1)?.as_string().filter(|v| !v.is_empty());
                *self.options.borrow_mut() = (id, capabilities);
                Ok(Value(0))
            }
            400 => {
                let listener = args.index(0)?;
                *self.listener.borrow_mut() = Some(listener.clone());
                Ok(Value(0))
            }
            206 => {
                let index = args.index(0)?.as_number().unwrap_or(f64::NAN) as usize;
                let node = args.index(1)?.node().ok_or_else(|| {
                    nsh_core::element::PropError("expected component node".into())
                })?;
                let key = args.index(2)?.as_string().unwrap_or_default();
                self.modules.prop(index, node, &key, args.index(3)?.clone())
            }
            // A component's props effect starts (210) and ends (211): the ops
            // queued between are the props one update wrote, which the core
            // applies in one batch (`nsh_core::PropRuns`).
            210 => {
                let queued = self.bindings.ops.borrow().len();
                self.bindings.prop_runs.borrow_mut().begin(queued);
                Ok(Value(0))
            }
            211 => {
                let queued = self.bindings.ops.borrow().len();
                self.bindings.prop_runs.borrow_mut().end(queued);
                Ok(Value(0))
            }
            207 => {
                let index = args.index(0)?.as_number().unwrap_or(f64::NAN) as usize;
                let node = args.index(1)?.node().ok_or_else(|| {
                    nsh_core::element::PropError("expected component node".into())
                })?;
                let method = args.index(2)?.as_number().unwrap_or(f64::NAN) as usize;
                self.modules
                    .method(
                        index,
                        node,
                        method,
                        args.index(3)?.clone(),
                        args.index(4)?.clone(),
                        args.index(5)?.as_number().unwrap_or(0.0) as u32,
                    )
                    .map_err(|e| nsh_core::element::PropError(e.message().into()))
            }
            201 | 202 => {
                let index = args.index(0)?.as_number().unwrap_or(f64::NAN) as usize;
                let result = if op == 201 {
                    self.modules.function(
                        index,
                        args.index(1)?.clone(),
                        args.index(2)?.clone(),
                        args.index(3)?.as_number().unwrap_or(0.0) as u32,
                    )
                } else {
                    self.modules.member(
                        index,
                        args.index(1)?.as_number().unwrap_or(f64::NAN) as usize,
                        args.index(2)?.clone(),
                        args.index(3)?.clone(),
                        args.index(4)?.as_number().unwrap_or(0.0) as u32,
                    )
                };
                result.map_err(|error| {
                    if let Ok(value) = self.modules.error(&error) {
                        values::invoke(37, value.0, 0, 0, 0.0);
                    }
                    nsh_core::element::PropError(error.message().into())
                })
            }
            205 => {
                use nsh_core::element::JsHost;
                let value = args.index(0)?;
                let class = args.index(1)?.as_number().unwrap_or(f64::NAN) as usize;
                let expected = self
                    .bindings
                    .classes
                    .borrow()
                    .get(class)
                    .copied()
                    .ok_or_else(|| nsh_core::element::PropError("unknown class".into()))?;
                let instance = self
                    .bindings
                    .instance(bindings::raw(value.0))
                    .filter(|i| (i.def().type_id)() == (expected.type_id)())
                    .ok_or_else(|| {
                        nsh_core::element::PropError("illegal class disposal receiver".into())
                    })?;
                instance.dispose().map_err(nsh_core::element::PropError)?;
                Ok(Value(0))
            }
            208 => {
                self.bindings
                    .call_function(args.index(0)?.as_number().unwrap_or(0.0) as u32);
                Ok(Value(0))
            }
            209 => {
                self.bindings
                    .release_function(args.index(0)?.as_number().unwrap_or(0.0) as u32);
                Ok(Value(0))
            }
            203 => {
                self.bindings
                    .release_instance(args.index(0)?.as_number().unwrap_or(0.0) as u32);
                Ok(Value(0))
            }
            204 => {
                self.bindings.settle(
                    args.index(0)?.as_number().unwrap_or(0.0) as u32,
                    args.index(1)?.truthy(),
                    args.index(2)?.clone(),
                );
                Ok(Value(0))
            }
            _ => Err(nsh_core::element::PropError(format!(
                "unknown browser operation {op}"
            ))),
        }
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.reactive.finish();
        self.bindings.stop();
    }
}

thread_local! {
    static REACTIVE: RefCell<Option<Rc<Runtime>>> = const { RefCell::new(None) };
}

/// Start one browser graph. The player disposes the previous app before
/// replacing the graph, so its delayed callbacks cannot reach this one.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_browser_initialize() {
    let previous = REACTIVE.with(|slot| slot.borrow_mut().replace(Rc::new(Runtime::default())));
    drop(previous);
    #[cfg(feature = "browser-tests")]
    {
        crate::nsh_feature_audio();
        crate::nsh_feature_media_session();
        REACTIVE.with(|slot| {
            slot.borrow()
                .as_ref()
                .unwrap()
                .registries
                .borrow_mut()
                .extend(
                    nsh_core::runtime::registries()
                        .iter()
                        .cloned()
                        .chain(crate::fs_registry())
                        .chain(crate::audio_registry())
                        .chain(crate::media_session_registry())
                        .chain([fixtures::registry()]),
                );
        });
    }
}

/// Attaches the host virtual filesystem to the running browser host when
/// `nsh_std_fs` loads lazily after startup.
pub(crate) fn set_filesystem(fs: Option<std::sync::Arc<dyn nsh_core::filesystem::FileSystem>>) {
    let Some(runtime) = REACTIVE.with(|slot| slot.borrow().clone()) else {
        return;
    };
    runtime.bindings.system.borrow_mut().filesystem = fs;
}

/// Serves `ui_sets` (grown by a gate called after the app started) to
/// the running app's JavaScript: `describe` (op 200) gives what it had not
/// given yet, and the realm is told to ask (`registry`).
pub(crate) fn extend_registries(ui_sets: &[nsh_core::element::Registry]) {
    let Some(runtime) = REACTIVE.with(|slot| slot.borrow().clone()) else {
        return;
    };
    {
        let mut registries = runtime.registries.borrow_mut();
        // Before the engine initialized the host, describe falls back to
        // the runtime's own sets; nothing to extend then.
        if registries.is_empty() {
            return;
        }
        // As the engine's `Host::initialize` set them.
        *registries = nsh_core::runtime::registries()
            .iter()
            .chain(ui_sets)
            .cloned()
            .collect();
    }
    runtime.notify("registry", []);
}

/// Release a stopped app's graph after its owners have been disposed.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_browser_dispose() {
    let previous = REACTIVE.with(|slot| slot.borrow_mut().take());
    drop(previous);
}

/// Enumerate references at a quiescent outermost Wasm boundary. Collect
/// raw handle IDs first; no graph/instance borrow crosses a browser call.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_browser_trace() {
    let runtime = REACTIVE.with(|slot| slot.borrow().clone());
    if let Some(runtime) = runtime {
        let mut edges = Vec::new();
        runtime.bindings.trace_edges(&mut edges);
        runtime.reactive.trace_edges(&mut edges);
        runtime.dom.trace_edges(&mut edges);
        for (kind, owner, generation, value) in edges {
            values::invoke(46, kind, owner, generation, value.into());
        }
    }
}

/// Dispatch one synchronous call with borrowed argument handles (0,
/// `undefined`, for those not given). The result is an owned value handle
/// (or the exception sentinel).
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_browser_call(
    op: u32,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    e: u32,
    f: u32,
) -> u32 {
    let runtime = REACTIVE.with(|slot| slot.borrow().clone());
    let result = runtime
        .ok_or_else(|| nsh_core::element::PropError("the app was disposed".into()))
        .and_then(|runtime| {
            let _depth = CallDepth::enter(&runtime);
            runtime.call(op, &Args::borrowed([a, b, c, d, e, f]))
        });
    match result {
        Ok(value) => value.into_raw(),
        Err(error) => {
            values::invoke(31, 0, error.0.as_ptr() as u32, error.0.len() as u32, 0.0);
            EXCEPTION
        }
    }
}

/// Direct signal/memo read passing `(id, generation)` as register arguments
/// instead of boxing a JS handle array across the value bridge.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_browser_read(id: u32, generation: u32) -> u32 {
    let runtime = REACTIVE.with(|slot| slot.borrow().clone());
    let result = runtime
        .ok_or_else(|| nsh_core::element::PropError("the app was disposed".into()))
        .and_then(|runtime| {
            let _depth = CallDepth::enter(&runtime);
            runtime.reactive.read_direct(id, generation)
        });
    match result {
        Ok(value) => value.into_raw(),
        Err(error) => {
            values::invoke(31, 0, error.0.as_ptr() as u32, error.0.len() as u32, 0.0);
            EXCEPTION
        }
    }
}

/// Direct signal write taking ownership of the value handle `value`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_browser_write(id: u32, generation: u32, value: u32) -> u32 {
    let value = Value(value);
    let runtime = REACTIVE.with(|slot| slot.borrow().clone());
    let result = runtime
        .ok_or_else(|| nsh_core::element::PropError("the app was disposed".into()))
        .and_then(|runtime| {
            let _depth = CallDepth::enter(&runtime);
            runtime.reactive.write_direct(id, generation, value)
        });
    match result {
        Ok(()) => 0,
        Err(error) => {
            values::invoke(31, 0, error.0.as_ptr() as u32, error.0.len() as u32, 0.0);
            EXCEPTION
        }
    }
}

/// Start the trusted standalone browser app. Its ES modules are imported
/// by the player after this installs the Rust engine and its UI sets.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn nsh_browser_start(
    width: f32,
    height: f32,
    dark: u32,
    pixel_ratio: f32,
) -> f64 {
    crate::init();
    let result: Result<f64, String> = (|| {
        let runtime = REACTIVE
            .with(|slot| slot.borrow().clone())
            .ok_or("the browser host was not initialized")?;
        let (id, capabilities) = runtime.options.borrow().clone();
        let mut bundle = nsh_engine::Bundle::source(String::new())
            .with_app_id(id.as_deref())
            .with_capabilities_json(capabilities.as_deref())
            .map_err(|e| e.to_string())?;
        bundle.base_url = crate::BASE_URL.with(|b| b.borrow().as_deref().map(Into::into));
        let previous = crate::APP.with(|slot| slot.borrow_mut().take());
        drop(previous);
        if runtime.bindings.stopped.get() {
            return Err("a disposed browser host cannot be restarted".into());
        }
        let _registration = nsh_engine::browser::register(runtime)?;
        Ok(crate::run(
            nsh_engine::App::Js(bundle),
            width,
            height,
            crate::environment(width, height, dark != 0, pixel_ratio),
            nsh_engine::Limits::standalone(),
        ))
    })();
    match result {
        Ok(delay) => delay,
        Err(error) => {
            crate::ffi::report_error(&error);
            -2.0
        }
    }
}
