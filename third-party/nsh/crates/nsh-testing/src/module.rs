//! `nsh/test`, the module test files import: `test` declares a test,
//! `open` starts the app on a headless engine of its own and gives an
//! [`App`] to take steps on, `expect` checks values as Jest does, as JS
//! made them ([`crate::values`]). Written in Rust, its
//! TypeScript face and declarations are generated, as a UI set's are; only
//! the engine `nsh test` runs a test file on serves it.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker},
    time::{Duration, Instant},
};

use nsh_core::{
    JsonValue,
    element::{
        Arg, CallbackRet, Exception, JsClass, JsError, JsHost, JsIn, JsKind, JsOwned, JsValue,
        PropError, Registry, TsTypes,
    },
    host_channel::ModuleFake,
    prelude::*,
};
use nsh_engine::{HostCall, HostChannel, HttpBody, HttpRequest};

use crate::{
    MemoryStorage,
    driver::{Driver, headless_only},
    failure,
    headless::{self, RecordingNetwork, StubReply, StubResponse, StubRoute, default_answer},
    run::{OpenApp, Session},
    values::{self, Check, Kept},
};

/// The specifier test files import.
pub const SPECIFIER: &str = "nsh/test";

/// The module of the entry `nsh test` makes for a test file, which runs
/// its tests once it is loaded: no test file imports it.
pub(crate) const RUNNER: &str = "nsh/test/runner";

/// The `nsh/test` set, for the engine of test files, the bundler and the
/// declarations (`.nsh/types/nsh/test`).
pub fn registry() -> Registry {
    let mut registry = Registry::ui_set(SPECIFIER);
    registry
        .module::<Testing>()
        .module::<TestVariants>()
        .module::<DescribeVariants>()
        .class::<App>()
        .class::<Clock>()
        .class::<Expectation>()
        .class::<Rejection>()
        .class::<Resolution>();
    registry
}

/// The set of the entry `nsh test` makes for a test file.
pub(crate) fn runner_registry() -> Registry {
    let mut registry = Registry::ui_set(RUNNER);
    registry.module::<Runner>();
    registry
}

/// How long a test or a hook may take unless it says (Jest's `timeout`).
const TIMEOUT: Duration = Duration::from_secs(30);

/// A `describe` block, or the file: its tests and blocks in order, and the
/// hooks that run around them.
#[derive(Default)]
pub(crate) struct Suite {
    /// Its name (empty for the file).
    pub(crate) name: String,
    pub(crate) mode: Mode,
    pub(crate) before_all: Vec<Hook>,
    pub(crate) after_all: Vec<Hook>,
    pub(crate) before_each: Vec<Hook>,
    pub(crate) after_each: Vec<Hook>,
    pub(crate) items: Vec<Item>,
}

/// What a suite holds.
pub(crate) enum Item {
    Test(Case),
    Suite(Suite),
}

/// A test as the file declared it.
pub(crate) struct Case {
    pub(crate) name: String,
    /// `None` for a `test.todo`.
    pub(crate) body: Option<Callback>,
    pub(crate) mode: Mode,
    pub(crate) timeout: Duration,
    /// `test.fails`: passes when `body` throws or rejects, fails when it
    /// completes without error.
    pub(crate) expected_failure: bool,
}

/// A `beforeAll`, `afterAll`, `beforeEach` or `afterEach` function.
pub(crate) struct Hook {
    pub(crate) body: Callback,
    pub(crate) timeout: Duration,
}

/// How a test or a block was declared.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Run,
    /// `.skip`: neither it nor what it holds runs.
    Skip,
    /// `.only`: a file with one runs only those.
    Only,
    /// `test.todo`: a test still to write.
    Todo,
}

thread_local! {
    /// The file's suite and the `describe` blocks being declared in it,
    /// innermost last (the engine's thread is the test file's).
    static DECLARING: RefCell<Vec<Suite>> = RefCell::new(vec![Suite::default()]);
}

/// The suite the file declared, taken: from now on it declares nothing.
pub(crate) fn take_suite() -> Suite {
    DECLARING.with(|declaring| {
        let mut declaring = declaring.borrow_mut();
        let suite = std::mem::take(&mut declaring[0]);
        declaring.clear();
        suite
    })
}

/// Runs `f` on the suite being declared: an error once the tests run.
fn declare(what: &str, f: impl FnOnce(&mut Suite)) -> Result<(), String> {
    DECLARING.with(|declaring| match declaring.borrow_mut().last_mut() {
        Some(suite) => {
            f(suite);
            Ok(())
        }
        None => Err(format!(
            "{what} declares as the file loads, at its top level or in a `describe`: not in a test or a hook"
        )),
    })
}

/// A test of the suite being declared.
fn declare_test(
    name: String,
    body: Option<Callback>,
    mode: Mode,
    timeout: Option<f64>,
    expected_failure: bool,
) -> Result<(), String> {
    let timeout = milliseconds(timeout)?;
    declare("`test`", |suite| {
        suite.items.push(Item::Test(Case {
            name,
            body,
            mode,
            timeout,
            expected_failure,
        }));
    })
}

/// A `describe` block: `body` declares what it holds, at once.
fn declare_suite(name: String, body: Callback, mode: Mode) -> Result<(), String> {
    declare("`describe`", |_| ())?;
    DECLARING.with(|declaring| {
        declaring.borrow_mut().push(Suite {
            name,
            mode,
            ..Suite::default()
        })
    });
    let declared = body.call(());
    let suite = DECLARING.with(|declaring| declaring.borrow_mut().pop());
    declared.map_err(|e| format!("`describe` threw: {e}"))?;
    let suite = suite.ok_or("`describe` lost its block")?;
    declare("`describe`", |parent| parent.items.push(Item::Suite(suite)))
}

/// A hook of the suite being declared, which `pick` chooses.
fn declare_hook(
    what: &str,
    body: Callback,
    timeout: Option<f64>,
    pick: fn(&mut Suite) -> &mut Vec<Hook>,
) -> Result<(), String> {
    let timeout = milliseconds(timeout)?;
    declare(what, |suite| pick(suite).push(Hook { body, timeout }))
}

/// A timeout in milliseconds as a test gives it, [`TIMEOUT`] without one.
fn milliseconds(ms: Option<f64>) -> Result<Duration, String> {
    match ms {
        None => Ok(TIMEOUT),
        Some(ms) => crate::duration::positive_milliseconds(ms)
            .ok_or_else(|| format!("a timeout is a positive number of milliseconds, not {ms}")),
    }
}

/// Tests of an app, run headless by `nsh test`: each test opens the app on
/// an engine of its own and takes the steps a user would.
#[module]
pub struct Testing;

#[module(flat)]
impl Testing {
    /// Declares the test `name`: `nsh test` runs `body` after the file is
    /// loaded, the tests of a file one after the other, in order. A test
    /// fails when `body` throws or the promise it returns rejects, and
    /// after `timeout` milliseconds (30 000). The apps it opened are closed
    /// when it ends.
    pub fn test(name: String, body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_test(name, Some(body), Mode::Run, timeout, false)
    }

    /// Groups the tests and blocks `body` declares (at once) under `name`:
    /// their names start with it, and the hooks it declares run around
    /// them only.
    pub fn describe(name: String, body: Callback) -> Result<(), String> {
        declare_suite(name, body, Mode::Run)
    }

    /// Runs `body` once before the first test of the block it is declared
    /// in (the file, a `describe`); when it fails, so do those tests. Apps
    /// it opens stay open until the block's tests ended.
    pub fn before_all(body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_hook("`beforeAll`", body, timeout, |s| &mut s.before_all)
    }

    /// Runs `body` once after the last test of the block it is declared in.
    pub fn after_all(body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_hook("`afterAll`", body, timeout, |s| &mut s.after_all)
    }

    /// Runs `body` before each test of the block it is declared in, the
    /// outer blocks' first; when it fails, so does the test.
    pub fn before_each(body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_hook("`beforeEach`", body, timeout, |s| &mut s.before_each)
    }

    /// Runs `body` after each test of the block it is declared in, the
    /// inner blocks' first, whether the test passed or not.
    pub fn after_each(body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_hook("`afterEach`", body, timeout, |s| &mut s.after_each)
    }

    /// Starts the app whose entry is `entry` (relative to the test file)
    /// on a phone-sized headless engine of its own, with what `options`
    /// set up, and resolves once it rendered and is quiet. Its requests
    /// fail unless `options.network` lists them; its storage starts with
    /// `options.storage`. With `nsh test --target`, an option the target's
    /// platform cannot honor rejects (`ERR_NSH_TEST_UNSUPPORTED`, naming
    /// it): `width` and `height` on iOS and Android, a `platform` the
    /// target is not (a phone's on a desktop, a desktop's on a phone, the
    /// other phone), `host.handlers`, `modules`, `url`, `reservedRegions`,
    /// `keyboardHeight`.
    pub async fn open(entry: String, options: Option<OpenOptions>) -> Result<App, JsError> {
        let session = Session::current().map_err(JsError::Error)?;
        let options = options.unwrap_or_default();
        if let Some(height) = options.keyboard_height
            && !(height.0.is_finite() && height.0 >= 0.0)
        {
            return Err(JsError::Error(format!(
                "open({entry:?}): keyboardHeight must be a number of points, 0 or more, got {}",
                height.0
            )));
        }
        if let Some(scale) = options.font_scale
            && !(scale.is_finite() && scale > 0.0)
        {
            return Err(JsError::Error(format!(
                "open({entry:?}): fontScale must be a positive number, got {scale}"
            )));
        }
        if let Some(scale) = options.ui_scale
            && !(0.5..=3.0).contains(&scale)
        {
            return Err(JsError::Error(format!(
                "open({entry:?}): uiScale must be a number from 0.5 to 3, got {scale}"
            )));
        }
        let (network, mut server) = network_setup(options.network);
        let host_handlers = options
            .host
            .as_ref()
            .and_then(|h| h.handlers.as_ref())
            .is_some_and(|h| !h.0.is_empty());
        let module_fakes = options.modules.as_ref().is_some_and(|m| !m.0.is_empty());
        let (host, record) = host_setup(options.host, options.modules, &mut server);
        let manual_clock = options.clock.is_some();
        let launch = Launch {
            storage: options.storage.unwrap_or_default(),
            network,
            width: options.width,
            height: options.height,
            safe_area: options.safe_area,
            reserved_regions: options.reserved_regions,
            keyboard_height: options.keyboard_height,
            clipboard: options.clipboard,
            color_scheme: options.color_scheme,
            locale: options.locale,
            locale_settings: options.locale_settings.unwrap_or_default(),
            reduced_motion: options.reduced_motion,
            font_scale: options.font_scale,
            ui_scale: options.ui_scale,
            platform: options.platform,
            clock: options
                .clock
                .map(|c| c.time.map_or_else(std::time::SystemTime::now, |t| t.0)),
            host,
            host_handlers,
            module_fakes,
            url_scheme: options.url_scheme,
        };
        let opening = blocking(move || session.open(&entry, launch));
        let (app, storage, requests) = serve(server.as_ref(), opening)
            .await
            .map_err(step_error)?
            .map_err(|e| step_error(e.to_string()))?
            .map_err(step_error)?;
        Ok(App {
            steps: Steps {
                app,
                server: server.map(Rc::new),
                dialog: Rc::default(),
                pick: Rc::default(),
            },
            storage,
            requests,
            host: record,
            manual_clock,
        })
    }

    /// What to expect of `value`, compared as Jest compares values (as JS
    /// made them: `toBe` by `Object.is`, `toEqual` member by member):
    /// `expect(app.texts()).toContain("Saved")`. Given a function, what it
    /// throws: `expect(() => parse("x")).toThrow("not a number")`; given a
    /// promise (or a function returning one), with `rejects` and
    /// `resolves` what it settles to:
    /// `await expect(app.press("Pay")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" })`.
    pub fn expect(value: Subject) -> Expectation {
        let Subject {
            value,
            run,
            promise,
        } = value;
        Expectation {
            value,
            run,
            promise,
            not: false,
            prefix: "",
        }
    }
}

/// Unused in TS: `test`'s properties document themselves.
#[module]
pub(crate) struct TestVariants;

#[module(name = "test")]
impl TestVariants {
    /// Declares a test that does not run: it is reported as skipped.
    pub(crate) fn skip(name: String, body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_test(name, Some(body), Mode::Skip, timeout, false)
    }

    /// Declares a test that runs while the file's other tests, but those
    /// declared with `only`, are skipped: to focus on it for a while.
    pub(crate) fn only(name: String, body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_test(name, Some(body), Mode::Only, timeout, false)
    }

    /// Declares a test still to write: it is reported as one.
    pub(crate) fn todo(name: String) -> Result<(), String> {
        declare_test(name, None, Mode::Todo, None, false)
    }

    /// Declares a test expected to fail: it passes when `body` throws or
    /// rejects, and fails if `body` completes without error.
    pub(crate) fn fails(name: String, body: Callback, timeout: Option<f64>) -> Result<(), String> {
        declare_test(name, Some(body), Mode::Run, timeout, true)
    }
}

/// Unused in TS: `describe`'s properties document themselves.
#[module]
pub(crate) struct DescribeVariants;

#[module(name = "describe")]
impl DescribeVariants {
    /// Declares a block whose tests do not run: they are reported as
    /// skipped.
    pub(crate) fn skip(name: String, body: Callback) -> Result<(), String> {
        declare_suite(name, body, Mode::Skip)
    }

    /// Declares a block whose tests run while the file's other tests, but
    /// those declared with `only`, are skipped.
    pub(crate) fn only(name: String, body: Callback) -> Result<(), String> {
        declare_suite(name, body, Mode::Only)
    }
}

/// What a test runs: the internal module of the entry `nsh test` makes.
#[module]
pub(crate) struct Runner;

#[module(flat)]
impl Runner {
    /// Runs the tests the test file declared.
    pub(crate) async fn run() {
        crate::run::run_tests().await;
    }

    /// `performance.now()` in the test file: the milliseconds the manual
    /// clock of the app it opened moved since the app started, as the
    /// app's `performance.now()` reads; `None` without one.
    pub(crate) fn performance_now() -> Result<Option<f64>, JsError> {
        Session::current()
            .map_err(JsError::Error)?
            .performance_now()
            .map_err(step_error)
    }
}

/// How `open` starts the app.
#[derive(Debug, Default, JsObject)]
#[non_exhaustive]
pub struct OpenOptions {
    /// What the app's storage (`nsh/storage`) holds at the start.
    pub storage: Option<Entries>,
    /// What its requests get, by `"<METHOD> <URL>"` (a bare URL is a `GET`;
    /// `*` matches any text): a response, or a function of the request that
    /// returns one; a request not listed fails. `"live"`: the network.
    pub network: Option<NetworkOption>,
    /// The viewport's width (390 points). With `--target ios` or
    /// `android` the app fills the device's screen: giving it rejects with
    /// `ERR_NSH_TEST_UNSUPPORTED`.
    pub width: Option<Points>,
    /// The viewport's height (844 points), as `width`.
    pub height: Option<Points>,
    /// The safe area insets in points (none).
    pub safe_area: Option<SafeArea>,
    /// The regions the device reserves (`reservedRegions()`), each a
    /// `kind` and its `bounds` in points: a fold to lay out around
    /// (none). Headless only: on a device the system reports its own, so
    /// with `--target` giving it rejects with `ERR_NSH_TEST_UNSUPPORTED`.
    pub reserved_regions: Option<Vec<nsh_core::platform::ReservedRegion>>,
    /// The height of the software keyboard over the viewport in points (0:
    /// none), as a phone shows it while an input has the focus
    /// (`keyboardFrame().height`, `env(keyboard-inset-height)`, the overlays
    /// that stay clear of it). With a positive height, `type`, `clear` and
    /// `submit` preserve `inputModality()`. Headless only: the keyboard is
    /// the system's own, so with `--target` giving it rejects with
    /// `ERR_NSH_TEST_UNSUPPORTED`.
    pub keyboard_height: Option<Points>,
    /// The text on the clipboard at the start (none).
    pub clipboard: Option<String>,
    /// The system's appearance (`"light"`).
    pub color_scheme: Option<ColorScheme>,
    /// The device's locale, a BCP 47 tag (`"en-US"`).
    pub locale: Option<String>,
    /// The user's locale settings (`localeSettings()`): the ones it names,
    /// over the locale's (it alone as the languages, its region's
    /// preferences) in UTC.
    pub locale_settings: Option<LocaleSettingsOptions>,
    /// The user asked for less motion (false).
    pub reduced_motion: Option<bool>,
    /// The user's text size relative to the default (`fontScale()`, 1):
    /// on a desktop the system's text size setting no longer changes the
    /// test's layout or screenshots.
    pub font_scale: Option<f64>,
    /// The embedding app's interface zoom (1, from 0.5 to 3): the app is
    /// drawn that many times as large and lays out in a window that many
    /// times smaller, as under an embedding app's `set_ui_scale`.
    pub ui_scale: Option<f64>,
    /// The platform the app believes it runs on headless (`"ios"`; a
    /// desktop's: `"macos"`, `"windows"`, `"linux"`, `"web"`). With
    /// `--target`, the app runs on the target's platform: a desktop's runs
    /// on any desktop and the web, always as a desktop (on the web the page
    /// starts in the desktop idiom at any width, `platform.os` staying
    /// `"web"`; without a `platform`, or with `"web"`, the page measures
    /// its idiom as a browser does), `"ios"` and `"android"` on their own,
    /// and another rejects with `ERR_NSH_TEST_UNSUPPORTED`.
    pub platform: Option<Platform>,
    /// A manual clock for the app (none: the system's): its time moves only
    /// as the test moves it (`app.clock`), steps finish native animations
    /// at once (one looping forever moves with the clock instead), and
    /// `app.wait`, `app.waitFor` and `app.waitUntil` move it.
    pub clock: Option<ClockOptions>,
    /// The embedding app the test plays for the app (`nsh/host`): the
    /// launch parameters it reads as `host.params` and the handlers of its
    /// `host.call` and `host.post`.
    pub host: Option<HostOptions>,
    /// The link that launched the app (none): its `UrlScheme.on("open")`
    /// listener gets it when the app claims its scheme (`nsh.json`
    /// `schemes`), as from the system. Headless runs only: with
    /// `--target` it rejects (`ERR_NSH_TEST_UNSUPPORTED`).
    pub url_scheme: Option<String>,
    /// Stand-ins for exports of the native modules the app imports (its
    /// crate's, `nsh/base`'s, the runtime's), by the module's specifier,
    /// then by export (`"save"`) or member of one (`"Keychain.get"`): a
    /// value takes the export's place (a function's stand-in returns it at
    /// once, synchronously); a function answers each of the app's calls,
    /// which return a promise even where the export returns at once: of
    /// what it returns (or of what its promise resolves to), rejected with
    /// what it throws. The app's imports get them; Rust
    /// code calling the module directly runs the module. Headless runs
    /// only: with `--target` it rejects (`ERR_NSH_TEST_UNSUPPORTED`).
    pub modules: Option<ModuleFakes>,
}

/// `open`'s `modules`: by specifier, the stand-ins of its exports.
#[derive(Debug, Default)]
pub struct ModuleFakes(pub Vec<(String, Vec<(String, ModuleFakeOption)>)>);

/// A stand-in of `open`'s `modules`.
#[derive(Debug)]
pub enum ModuleFakeOption {
    /// The value in the export's place.
    Value(JsonValue),
    /// The function answering the app's calls, with their arguments.
    Function(Callback<FakeArgs, JsonValue>),
}

/// The arguments of an app's call of a stand-in, as the test's function
/// gets them: one by one.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct FakeArgs(pub Vec<JsonValue>);

impl nsh_core::element::CallbackArgs for FakeArgs {
    const ARITY: usize = 0;

    fn ts_params(_types: &mut TsTypes, _names: &[&str]) -> String {
        "...args: any[]".into()
    }

    fn into_js_args<'a>(self, host: &'a dyn JsHost) -> Result<Vec<JsOwned<'a>>, PropError> {
        self.0
            .into_iter()
            .map(|value| nsh_core::element::Ret::into_js(value, host))
            .collect()
    }

    fn classes(_out: &mut Vec<&'static nsh_core::element::ClassDef>) {}
}

impl JsValue for ModuleFakes {
    fn ts_type(_types: &mut TsTypes) -> String {
        // Not `unknown | …`, which is `unknown` and leaves the arrows untyped.
        "Record<string, Record<string, {} | null | ((...args: any[]) => unknown)>>".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object of modules"));
        }
        let mut modules = Vec::new();
        for specifier in value.keys()? {
            let exports = value.field(&specifier)?;
            let exports = exports.get();
            if exports.kind() != JsKind::Object {
                return Err(PropError(format!(
                    "`{specifier}`: {}",
                    exports.expected("an object of exports").0
                )));
            }
            let mut fakes = Vec::new();
            for path in exports.keys()? {
                let field = exports.field(&path)?;
                let field = field.get();
                let fake = if field.kind() == JsKind::Function {
                    <Callback<FakeArgs, JsonValue> as Arg>::from_js(field)
                        .map(ModuleFakeOption::Function)
                } else {
                    field.to_json().map(ModuleFakeOption::Value)
                };
                fakes.push((
                    path.clone(),
                    fake.map_err(|e| PropError(format!("`{specifier}`: `{path}`: {}", e.0)))?,
                ));
            }
            modules.push((specifier, fakes));
        }
        Ok(ModuleFakes(modules))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        // A stand-in's function stays JS's: only values go back.
        let json = JsonValue::Object(
            self.0
                .iter()
                .map(|(specifier, fakes)| {
                    let values = fakes
                        .iter()
                        .filter_map(|(path, fake)| match fake {
                            ModuleFakeOption::Value(v) => Some((path.clone(), v.clone())),
                            ModuleFakeOption::Function(_) => None,
                        })
                        .collect();
                    (specifier.clone(), JsonValue::Object(values))
                })
                .collect(),
        );
        Ok(JsOwned::new(host, host.json(&json)?))
    }
}

/// Locale settings a test gives the user (`open`'s `localeSettings`,
/// `app.setLocaleSettings`; `localeSettings()`): the ones it names change,
/// the others stay.
#[derive(Debug, Default, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct LocaleSettingsOptions {
    /// The preferred languages, BCP 47 tags, most preferred first.
    pub languages: Option<Vec<String>>,
    /// The device's time zone, an IANA name. It names the zone: local
    /// times, `Date`'s and `Intl`'s, stay the machine's, and so does the
    /// zone `Intl` names.
    pub time_zone: Option<String>,
    /// 12- or 24-hour time.
    pub hour_cycle: Option<nsh_core::platform::HourCycle>,
    /// The day weeks start on, 1 for Monday to 7 for Sunday.
    pub first_day_of_week: Option<u32>,
    /// The units of lengths, weights and volumes.
    pub measurement_system: Option<nsh_core::platform::MeasurementSystem>,
    /// The unit of temperatures.
    pub temperature_unit: Option<nsh_core::platform::TemperatureUnit>,
}

impl LocaleSettingsOptions {
    /// The ones these name, as pins of the environment; `what` (the call)
    /// begins the error of a value that names none.
    pub(crate) fn pins(&self, what: &str) -> Result<nsh_engine::EnvironmentPins, String> {
        use nsh_core::platform::{Languages, TimeZone, Weekday};
        let mut pins = nsh_engine::EnvironmentPins::default();
        if let Some(tags) = &self.languages {
            let languages = Languages::parse(tags.iter().map(String::as_str))
                .ok_or_else(|| format!("{what}: {tags:?} names no language"))?;
            pins.languages = Some(languages);
        }
        if let Some(name) = &self.time_zone {
            let zone = TimeZone::parse(name)
                .ok_or_else(|| format!("{what}: {name:?} is not a time zone"))?;
            pins.time_zone = Some(zone);
        }
        pins.hour_cycle = self.hour_cycle;
        if let Some(day) = self.first_day_of_week {
            let weekday = u8::try_from(day)
                .ok()
                .and_then(Weekday::from_number)
                .ok_or_else(|| {
                    format!("{what}: {day} is not a day of the week (1 Monday to 7 Sunday)")
                })?;
            pins.first_day_of_week = Some(weekday);
        }
        pins.measurement_system = self.measurement_system;
        pins.temperature_unit = self.temperature_unit;
        Ok(pins)
    }

    /// The ones these name, as a test writes them (`{ hourCycle: "h23" }`).
    pub(crate) fn label(&self) -> String {
        let named = [
            self.languages
                .as_ref()
                .map(|tags| format!("languages: {tags:?}")),
            self.time_zone
                .as_ref()
                .map(|name| format!("timeZone: {name:?}")),
            self.hour_cycle
                .map(|c| format!("hourCycle: {:?}", c.name())),
            self.first_day_of_week
                .map(|d| format!("firstDayOfWeek: {d}")),
            self.measurement_system
                .map(|s| format!("measurementSystem: {:?}", s.name())),
            self.temperature_unit
                .map(|u| format!("temperatureUnit: {:?}", u.name())),
        ];
        let named: Vec<String> = named.into_iter().flatten().collect();
        format!("{{ {} }}", named.join(", "))
    }
}

/// How the device reaches the network, as a test gives it
/// (`app.setNetworkState`; `network()`): the ones it names change, the
/// others stay.
#[derive(Debug, Default, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct NetworkStateOptions {
    /// The kind of link the default route takes, `"none"` offline.
    pub kind: Option<nsh_core::platform::NetworkKind>,
    /// The link costs the user.
    pub expensive: Option<bool>,
    /// The user asked to use less data on this link.
    pub constrained: Option<bool>,
    /// Whether the user lets the app use cellular data.
    pub cellular_data: Option<nsh_core::platform::CellularData>,
}

impl NetworkStateOptions {
    /// `network` with the ones these name.
    pub(crate) fn apply(&self, network: &mut nsh_core::platform::Network) {
        if let Some(kind) = self.kind {
            network.kind = kind;
        }
        if let Some(expensive) = self.expensive {
            network.expensive = expensive;
        }
        if let Some(constrained) = self.constrained {
            network.constrained = constrained;
        }
        if let Some(cellular_data) = self.cellular_data {
            network.cellular_data = cellular_data;
        }
    }

    /// The ones these name, as a test writes them (`{ kind: "none" }`).
    pub(crate) fn label(&self) -> String {
        let named = [
            self.kind.map(|k| format!("kind: {:?}", k.name())),
            self.expensive.map(|e| format!("expensive: {e}")),
            self.constrained.map(|c| format!("constrained: {c}")),
            self.cellular_data
                .map(|c| format!("cellularData: {:?}", c.name())),
        ];
        let named: Vec<String> = named.into_iter().flatten().collect();
        format!("{{ {} }}", named.join(", "))
    }
}

/// The embedding app a test plays (`open`'s `host`; `nsh/host`).
#[derive(Debug, Default, JsObject)]
#[non_exhaustive]
pub struct HostOptions {
    /// What the app reads as `host.params` (`{}`).
    pub params: Option<HostParams>,
    /// The handlers of the app's `host.call(name, data)` and
    /// `host.post(name, data)`, by name: a value answers every call with
    /// it; a function gets the data and returns the answer (or a promise
    /// of it), and what it throws rejects the call. A call of a name not
    /// listed fails, as with an embedding app that handles none; a post of
    /// one is dropped (`app.host.posts()` lists those of the names listed).
    pub handlers: Option<HostHandlers>,
}

/// The launch parameters of `open`'s `host`: a JSON object.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct HostParams(pub serde_json::Map<String, JsonValue>);

impl JsValue for HostParams {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Record<string, unknown>".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.to_json()? {
            JsonValue::Object(map) => Ok(HostParams(map)),
            _ => Err(value.expected("an object")),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(
            host,
            host.json(&JsonValue::Object(self.0.clone()))?,
        ))
    }
}

/// A handler of `open`'s `host.handlers`.
#[derive(Debug)]
pub enum HostHandlerOption {
    /// The answer to every call.
    Value(JsonValue),
    /// What this function returns for the call's data (or the promise it
    /// returns resolves to).
    Function(Callback<JsonValue, JsonValue>),
}

/// `open`'s `host.handlers`, by name.
#[derive(Debug, Default)]
pub struct HostHandlers(pub Vec<(String, HostHandlerOption)>);

impl JsValue for HostHandlers {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Record<string, unknown | ((data: unknown) => unknown)>".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object of handlers"));
        }
        let mut handlers = Vec::new();
        for key in value.keys()? {
            let field = value.field(&key)?;
            let field = field.get();
            let handler = if field.kind() == JsKind::Function {
                <Callback<JsonValue, JsonValue> as Arg>::from_js(field)
                    .map(HostHandlerOption::Function)
            } else {
                field.to_json().map(HostHandlerOption::Value)
            };
            handlers.push((
                key.clone(),
                handler.map_err(|e| PropError(format!("`{key}`: {}", e.0)))?,
            ));
        }
        Ok(HostHandlers(handlers))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        // A handler's function stays JS's: only values go back.
        let json = JsonValue::Object(
            self.0
                .iter()
                .filter_map(|(key, handler)| match handler {
                    HostHandlerOption::Value(v) => Some((key.clone(), v.clone())),
                    HostHandlerOption::Function(_) => None,
                })
                .collect(),
        );
        Ok(JsOwned::new(host, host.json(&json)?))
    }
}

/// A call or a post the app made to the embedding app the test plays
/// (`app.host.calls()`, `app.host.posts()`).
#[derive(Debug, Default, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct HostMessage {
    /// Its name.
    pub name: String,
    /// Its data (`null` without any).
    pub data: JsonValue,
}

/// The calls and posts the handlers of `open`'s `host` got, in order:
/// each with whether it is a post.
type HostRecord = Arc<Mutex<Vec<(HostMessage, bool)>>>;

/// The embedding app's channel `options` describe, for the app the test
/// opens, with the stand-ins of `modules`, and the record of what its
/// handlers get. The handlers' and the stand-ins' JS functions join
/// `server`, which answers their calls on the test file's VM.
fn host_setup(
    options: Option<HostOptions>,
    modules: Option<ModuleFakes>,
    server: &mut Option<RouteServer>,
) -> (HostChannel, HostRecord) {
    let channel = HostChannel::new();
    let record = HostRecord::default();
    let options = options.unwrap_or_default();
    if let Some(params) = options.params {
        channel.set_params(params.0);
    }
    let handlers = options.handlers.unwrap_or_default().0;
    let modules = modules.unwrap_or_default().0;
    if handlers.is_empty() && modules.is_empty() {
        return (channel, record);
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut functions = Vec::new();
    for (name, handler) in handlers {
        let record = record.clone();
        let remember = move |call: &HostCall| {
            record.lock().unwrap_or_else(|e| e.into_inner()).push((
                HostMessage {
                    name: call.name().to_owned(),
                    data: call.data().clone(),
                },
                call.is_post(),
            ));
        };
        match handler {
            HostHandlerOption::Value(value) => channel.handle(name, move |call| {
                remember(&call);
                call.resolve(value.clone());
            }),
            HostHandlerOption::Function(function) => {
                let index = functions.len();
                functions.push((name.clone(), HostFunction::Host(function)));
                let tx = tx.clone();
                channel.handle(name, move |call| {
                    remember(&call);
                    // Dropped when the test is gone: the call fails.
                    let _ = tx.send((index, call));
                });
            }
        }
    }
    for (specifier, fakes) in modules {
        for (path, fake) in fakes {
            let fake = match fake {
                ModuleFakeOption::Value(value) => ModuleFake::Value(value),
                ModuleFakeOption::Function(function) => {
                    let name = format!("{specifier}#{path}");
                    let index = functions.len();
                    functions.push((name.clone(), HostFunction::Module(function)));
                    let tx = tx.clone();
                    channel.handle_module_fake(name.clone(), move |call| {
                        let _ = tx.send((index, call));
                    });
                    ModuleFake::Call(name)
                }
            };
            channel.fake_module_export(specifier.clone(), path, fake);
        }
    }
    if !functions.is_empty() {
        let server = server.get_or_insert_with(RouteServer::empty);
        server.host_handlers = functions;
        server.host_calls = RefCell::new(rx);
    }
    (channel, record)
}

/// The manual clock `open` gives the app (`clock: {}`).
#[derive(Debug, Default, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct ClockOptions {
    /// Its wall time at the start (`Date.now()`): a `Date` or milliseconds
    /// since the Unix epoch (now).
    pub time: Option<Time>,
}

/// A point in time as a test gives it: a `Date`, or milliseconds since the
/// Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Time(pub std::time::SystemTime);

impl JsValue for Time {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Date | number".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let ms = value.as_date().or_else(|| value.as_number());
        let time = ms.and_then(crate::duration::system_time);
        time.map(Time)
            .ok_or_else(|| value.expected("a Date or milliseconds since the Unix epoch"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// The system's appearance.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ColorScheme {
    /// Light mode.
    #[default]
    Light,
    /// Dark mode.
    Dark,
}

impl From<ColorScheme> for nsh_core::platform::ColorScheme {
    fn from(scheme: ColorScheme) -> Self {
        match scheme {
            ColorScheme::Light => nsh_core::platform::ColorScheme::Light,
            ColorScheme::Dark => nsh_core::platform::ColorScheme::Dark,
        }
    }
}

/// Whether the app is in use (`lifecycle()`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum Lifecycle {
    /// In the foreground and taking input.
    #[default]
    Active,
    /// Visible without the focus.
    Inactive,
    /// Not visible.
    Background,
}

impl From<Lifecycle> for nsh_core::platform::Lifecycle {
    fn from(state: Lifecycle) -> Self {
        match state {
            Lifecycle::Active => nsh_core::platform::Lifecycle::Active,
            Lifecycle::Inactive => nsh_core::platform::Lifecycle::Inactive,
            Lifecycle::Background => nsh_core::platform::Lifecycle::Background,
        }
    }
}

/// The platform a headless app is opened as.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum Platform {
    /// iOS.
    #[default]
    Ios,
    /// Android.
    Android,
    /// macOS: a desktop (keyboard shortcuts, the mouse's hover and context
    /// menus).
    Macos,
    /// Windows: a desktop.
    Windows,
    /// Linux: a desktop.
    Linux,
    /// A browser, in the desktop idiom.
    Web,
}

/// A dialog the app showed (`AlertDialog.show`, an action sheet).
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct Dialog {
    /// Its title.
    pub title: Option<String>,
    /// Its message.
    pub message: Option<String>,
    /// Its buttons' texts (an action sheet's options), in order.
    pub buttons: Vec<String>,
    /// Whether it can be closed without a button (tapping outside).
    pub cancelable: bool,
    /// An action sheet rather than an alert.
    pub sheet: bool,
}

/// A pick the app asked for (`Picker.pickImages`, `Picker.pickFiles`), as
/// a test reads it.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct PickRequest {
    /// What was asked for: `"images"` or `"files"`.
    pub kind: String,
    /// The user may pick several.
    pub multiple: bool,
    /// At most this many.
    pub limit: u32,
    /// The longest side, in pixels, images are scaled down to; `null`:
    /// kept.
    pub max_dimension: Option<u32>,
    /// The quality of the JPEGs encoded (0 to 1); `null`: the default.
    pub quality: Option<f64>,
    /// The formats asked for: `"compatible"` or `"current"` (files come as
    /// they are: `"current"`).
    pub format: String,
    /// The file types offered (`pickFiles`); empty: any.
    pub filters: Vec<PickFilter>,
    /// The largest file read, in bytes (`pickFiles`' `maxSize`, at most
    /// 512 MiB); `null` for images. A larger file the handler gives answers
    /// with its name and size only.
    pub max_size: Option<f64>,
}

/// A group of file types a pick offers, as a test reads it.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct PickFilter {
    /// What the picker shows for it.
    pub name: String,
    /// Its file extensions, without the dot, lower case.
    pub extensions: Vec<String>,
}

impl From<&nsh_core::picker::Pick> for PickRequest {
    fn from(pick: &nsh_core::picker::Pick) -> Self {
        use nsh_core::picker::{Pick, PickFormat};
        match pick {
            Pick::Images(request) => PickRequest {
                kind: "images".into(),
                multiple: request.multiple(),
                limit: request.limit,
                max_dimension: request.max_dimension.map(|d| d.0.max(0) as u32),
                quality: request.quality.map(|q| f64::from(q.0)),
                format: match request.format {
                    PickFormat::Current => "current",
                    _ => "compatible",
                }
                .into(),
                filters: Vec::new(),
                max_size: None,
            },
            Pick::Files(request) => PickRequest {
                kind: "files".into(),
                multiple: request.multiple(),
                limit: request.limit,
                max_dimension: None,
                quality: None,
                format: "current".into(),
                filters: request
                    .filters
                    .iter()
                    .map(|filter| PickFilter {
                        name: filter.name.clone(),
                        extensions: filter.extensions.clone(),
                    })
                    .collect(),
                max_size: Some(request.size_limit() as f64),
            },
        }
    }
}

/// The work the app's core did since it started (`app.workCounts()`):
/// counts the app and the test's steps alone decide, the same on every
/// machine and run. Each only grows; a test compares two readings.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct WorkCounts {
    /// Ops the app's code sent the core.
    pub ops: f64,
    /// Commits that changed what the platform shows.
    pub commits: f64,
    /// Mount items those commits sent the platform.
    pub mount_items: f64,
    /// Views laid out anew: layouts not taken from a cache.
    pub layouts: f64,
    /// Texts measured anew: measurements not taken from a cache.
    pub text_measures: f64,
}

impl From<nsh_core::WorkCounts> for WorkCounts {
    fn from(counts: nsh_core::WorkCounts) -> Self {
        WorkCounts {
            ops: counts.ops as f64,
            commits: counts.commits as f64,
            mount_items: counts.mount_items as f64,
            layouts: counts.layouts as f64,
            text_measures: counts.text_measures as f64,
        }
    }
}

/// What the app asked of the speaker (`Sound`, `AudioPlayer`), as a test
/// reads it.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct AudioCall {
    /// `"load"`, `"play"`, `"stop"`, `"unload"` for sounds; `"open"`,
    /// `"preload"`, `"resume"`, `"pause"`, `"seek"`, `"set"`, `"close"` for
    /// players.
    pub command: String,
    /// The sound's or player's source.
    pub src: String,
    /// `play`'s, `open`'s and `set`'s volume.
    pub volume: Option<f64>,
    /// `play`'s, `open`'s and `set`'s rate.
    pub rate: Option<f64>,
    /// `seek`'s position, in seconds.
    pub position: Option<f64>,
}

/// `value` as the shortest decimal that reads back as it (`0.8`, not
/// `0.800000011920929`): what the app wrote.
fn shortest(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(f64::from(value))
}

impl From<&crate::headless::AudioCall> for AudioCall {
    fn from(call: &crate::headless::AudioCall) -> Self {
        AudioCall {
            command: call.command.into(),
            src: call.src.clone(),
            volume: call.volume.map(shortest),
            rate: call.rate.map(shortest),
            position: call.position.map(|p| p.as_secs_f64()),
        }
    }
}

/// A file a test's pick handler gives the app (`app.onPick`).
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct PickFile {
    /// Its name (`"cat.png"`).
    pub name: String,
    /// Its media type (`"image/png"`); none: read from its bytes or name.
    #[prop(rename = "type")]
    pub mime: Option<String>,
    /// Its bytes.
    pub data: Vec<u8>,
}

impl PickFile {
    fn into_picked(self) -> nsh_core::picker::PickedFile {
        nsh_core::picker::PickedFile::new(
            self.name,
            self.mime.unwrap_or_default(),
            nsh_core::ImageData::new(self.data),
        )
    }
}

/// How a wait waits.
#[derive(Debug, Default, Clone, Copy, JsObject)]
pub struct WaitOptions {
    /// How long it waits at most, in milliseconds (5000).
    pub timeout: Option<f64>,
    /// What it waits for: a view matching to show (`"shown"`, the default)
    /// or no view to match any more (`"gone"`).
    pub state: Option<WaitState>,
}

/// What a test pastes ([`App::paste`]): what the clipboard holds as the
/// user pastes.
#[derive(Debug, Default, Clone, JsObject)]
pub struct PasteContent {
    /// The text.
    pub text: Option<String>,
    /// The same content as HTML, as a browser or an office suite copies it.
    pub html: Option<String>,
    /// Files whose bytes are pasted (a screenshot: an image file), as
    /// filesystem paths or `file:` URLs (`new URL("./shot.png", import.meta.url).href`),
    /// each a `File` of `onPaste`, its type from its extension.
    pub files: Option<Vec<String>>,
    /// `file:` URLs of local files, as a file manager copies them.
    pub uris: Option<Vec<String>>,
}

impl PasteContent {
    /// What `onPaste` reports of it, the files read.
    fn read(self) -> Result<nsh_core::PasteEvent, String> {
        let mut paste = nsh_core::PasteEvent::new(self.text.unwrap_or_default());
        paste.html = self.html.unwrap_or_default();
        for entry in self.files.unwrap_or_default() {
            let path = paste_file_path(&entry)?;
            let data = std::fs::read(&path).map_err(|e| format!("paste: {entry}: {e}"))?;
            let name = path.file_name().map_or_else(
                || path.to_string_lossy().into_owned(),
                |n| n.to_string_lossy().into_owned(),
            );
            let mime = mime_of(&name);
            paste
                .files
                .push(nsh_core::PastedFile::new(name, mime, data));
        }
        paste.uris = self.uris.unwrap_or_default();
        Ok(paste)
    }
}

/// Resolves one entry of [`PasteContent::files`]: a `file:` URL becomes its
/// local path; anything else stays a filesystem path as written.
fn paste_file_path(entry: &str) -> Result<std::path::PathBuf, String> {
    if entry
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
    {
        let url =
            url::Url::parse(entry).map_err(|e| format!("paste: {entry}: invalid file URL: {e}"))?;
        if let Some(host) = url.host_str()
            && !host.eq_ignore_ascii_case("localhost")
        {
            return Err(format!(
                "paste: {entry}: file URL must name a local file (got host `{host}`)"
            ));
        }
        url.to_file_path()
            .map_err(|()| format!("paste: {entry}: file URL does not name a local file"))
    } else {
        Ok(std::path::PathBuf::from(entry))
    }
}

/// The MIME type of a file named `name`, by its extension.
fn mime_of(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("svg") => "image/svg+xml",
        Some("txt") => "text/plain",
        Some("json") => "application/json",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Where a press lands ([`App::press`]), in points from the view's top left
/// corner.
#[derive(Debug, Default, Clone, Copy, PartialEq, JsObject)]
#[non_exhaustive]
pub struct PressOptions {
    /// The point in the view the press lands on; its middle when omitted.
    pub position: Option<Point<Points>>,
    /// The mouse button that presses: `"primary"` when omitted.
    pub button: Option<PressButton>,
}

/// The mouse button of a press ([`PressOptions::button`]). The secondary
/// button is `rightClick`'s.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum PressButton {
    /// The primary button, or a finger's tap.
    #[default]
    Primary,
    /// The middle button (the wheel).
    Middle,
    /// The mouse's back side button (the DOM's button 3).
    Back,
    /// The mouse's forward side button (the DOM's button 4).
    Forward,
}

impl PressButton {
    /// The core's button, none for the primary one (a plain press).
    fn mouse_button(self) -> Option<nsh_core::MouseButton> {
        match self {
            PressButton::Primary => None,
            PressButton::Middle => Some(nsh_core::MouseButton::Middle),
            PressButton::Back => Some(nsh_core::MouseButton::Back),
            PressButton::Forward => Some(nsh_core::MouseButton::Forward),
        }
    }
}

/// How far a drag moves the finger ([`App::drag`]), in points.
#[derive(Debug, Default, Clone, Copy, PartialEq, JsObject)]
pub struct DragBy {
    /// Rightwards (negative: leftwards).
    #[prop(default)]
    pub x: Points,
    /// Downwards (negative: upwards).
    #[prop(default)]
    pub y: Points,
}

/// How far a mouse wheel turns ([`App::wheel`]), in points, with DOM's
/// signs: positive `y` moves the content up (`deltaY`), positive `x` left.
#[derive(Debug, Default, Clone, Copy, PartialEq, JsObject)]
pub struct WheelBy {
    /// Horizontal turn (`deltaX`).
    #[prop(default)]
    pub x: Points,
    /// Vertical turn (`deltaY`).
    #[prop(default)]
    pub y: Points,
}

/// Where a drag goes ([`App::drag`]): by points, or onto the middle of
/// what a selector names (a drop destination).
#[derive(Debug, Clone, PartialEq)]
pub enum DragTo {
    /// By these points.
    By(DragBy),
    /// From the dragged view's middle to the middle of what this selector
    /// names.
    Onto(String),
}

impl JsValue for DragTo {
    fn ts_type(types: &mut TsTypes) -> String {
        format!("{} | string", <DragBy as JsValue>::ts_type(types))
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.kind() {
            JsKind::String => <String as JsValue>::from_js(value).map(Self::Onto),
            _ => <DragBy as JsValue>::from_js(value).map(Self::By),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Self::By(by) => JsValue::to_js(by, host),
            Self::Onto(selector) => JsValue::to_js(selector, host),
        }
    }
}

impl DragTo {
    /// How far the pointer moves from the middle of what `from` names.
    fn resolve(self, app: &mut dyn Driver, from: &str) -> Result<Point<Points>, String> {
        let target = match self {
            Self::By(by) => return Ok(nsh_core::geometry::point(by.x, by.y)),
            Self::Onto(target) => target,
        };
        let mut middle = |selector: &str| -> Result<(f32, f32), String> {
            let l = app
                .layout(selector)?
                .ok_or_else(|| format!("no view matches `{selector}`"))?;
            Ok((l.x + l.width / 2.0, l.y + l.height / 2.0))
        };
        let (a, b) = (middle(from)?, middle(&target)?);
        Ok(nsh_core::geometry::point(px(b.0 - a.0), px(b.1 - a.1)))
    }
}

/// Timing for a finger or mouse drag: [`crate::DragOptions`] as a test
/// writes it, in milliseconds.
#[derive(Debug, Default, Clone, Copy, PartialEq, JsObject)]
#[non_exhaustive]
pub struct DragOptions {
    /// Total milliseconds to rest before moving; defaults to 100. A hold
    /// past `delayLongPress` delivers the long press before movement.
    #[prop(skip_none)]
    pub hold: Option<f64>,
}

impl DragOptions {
    /// The options `options` asks for; a hold that is no duration is a
    /// `RangeError`.
    fn resolve(options: Option<Self>) -> Result<crate::DragOptions, JsError> {
        crate::DragOptions::from_ms(options.and_then(|options| options.hold))
            .map_err(JsError::Range)
    }
}

/// A finger of [`App::touch`] and its actions, one per tick: W3C
/// WebDriver's touch pointer input source.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[prop(exact)]
pub struct TouchPointer {
    /// The touch's `identifier` while the finger is down; later `touch`
    /// steps name the finger by it.
    pub id: u32,
    /// What it does, the first in the first tick. A finger with fewer
    /// actions rests in the ticks after its last.
    pub actions: Vec<TouchAction>,
}

/// What a finger does in a tick ([`TouchPointer::actions`]).
#[derive(Debug, Clone, PartialEq, JsObject)]
#[prop(exact)]
pub struct TouchAction {
    /// `"down"` on `target`, `"move"` to `position`, `"up"`, `"cancel"`
    /// (the system cancels the touch) or `"pause"`.
    #[prop(rename = "type")]
    pub kind: TouchActionType,
    /// What a `"down"` lands on (a selector).
    pub target: Option<String>,
    /// Where a `"down"` lands in `target` (its middle when omitted), or
    /// where a `"move"` goes in the view the finger went down on: points
    /// from the view's top left corner.
    pub position: Option<Point<Points>>,
    /// How long a `"pause"` makes its tick last, in milliseconds (a display
    /// frame at least).
    pub duration: Option<f64>,
}

/// A [`TouchAction`]'s `type`: W3C WebDriver's `pointerDown`,
/// `pointerMove`, `pointerUp`, `pointerCancel` and `pause`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum TouchActionType {
    /// The finger goes down.
    #[default]
    Down,
    /// The finger moves.
    Move,
    /// The finger lifts.
    Up,
    /// The system cancels the finger's touch.
    Cancel,
    /// The finger does nothing this tick.
    Pause,
}

impl TouchPointer {
    /// The pointer `self` describes; an action with a field its type does
    /// not take, or without one it needs, is a `TypeError`.
    fn resolve(self) -> Result<crate::TouchPointer, JsError> {
        let id = self.id;
        let actions = self
            .actions
            .into_iter()
            .enumerate()
            .map(|(i, a)| {
                let wrong = |what: &str| {
                    JsError::Type(format!(
                        "touch pointer {id}, action {}: a `{}` {what}",
                        i + 1,
                        a.kind.js_name()
                    ))
                };
                let action = match a.kind {
                    TouchActionType::Down => crate::TouchAction::Down {
                        target: a.target.clone().ok_or_else(|| wrong("needs a `target`"))?,
                        position: a.position,
                    },
                    TouchActionType::Move => crate::TouchAction::Move {
                        position: a.position.ok_or_else(|| wrong("needs a `position`"))?,
                    },
                    TouchActionType::Up => crate::TouchAction::Up,
                    TouchActionType::Cancel => crate::TouchAction::Cancel,
                    TouchActionType::Pause => crate::TouchAction::Pause {
                        duration: a
                            .duration
                            .map(duration)
                            .transpose()
                            .map_err(JsError::Range)?,
                    },
                };
                if a.target.is_some() && a.kind != TouchActionType::Down {
                    return Err(wrong("takes no `target`"));
                }
                if a.position.is_some()
                    && !matches!(a.kind, TouchActionType::Down | TouchActionType::Move)
                {
                    return Err(wrong("takes no `position`"));
                }
                if a.duration.is_some() && a.kind != TouchActionType::Pause {
                    return Err(wrong("takes no `duration`"));
                }
                Ok(action)
            })
            .collect::<Result<_, _>>()?;
        Ok(crate::TouchPointer::new(id, actions))
    }
}

/// An action of the context menu the app shows (`app.menu()`).
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct MenuEntry {
    /// Its label; a submenu's actions after the submenu's (`"Share > Mail"`).
    pub label: String,
    /// It cannot be chosen (it, or a submenu around it, is disabled).
    pub disabled: bool,
    /// Its check mark, when it is a checkable item.
    #[prop(skip_none)]
    pub checked: Option<bool>,
}

/// The style of a span as the app resolved it (`app.spanStyle`). Colors
/// are `#rrggbbaa`.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct SpanStyle {
    /// Its text color.
    pub color: String,
    /// The background a nested text's `backgroundColor` gives it.
    #[prop(skip_none)]
    pub background_color: Option<String>,
    /// Its font size, in points.
    pub font_size: f64,
    /// Its font weight (400 regular, 700 bold).
    pub font_weight: f64,
    /// Its line height, in points (a multiple or ems of the font size
    /// resolved against it); absent for the font's natural line height.
    #[prop(skip_none)]
    pub line_height: Option<f64>,
    /// The extra space between its characters, in points (ems resolved).
    pub letter_spacing: f64,
    /// The `fontFamily` it has, as the app wrote it (a list stays a list);
    /// absent for the system font. It is the family asked for, not the
    /// face a platform falls back to for characters it lacks.
    #[prop(skip_none)]
    pub font_family: Option<String>,
    /// Whether it is italic.
    pub italic: bool,
    /// Whether it is underlined.
    pub underline: bool,
    /// Whether it is struck through.
    pub line_through: bool,
}

impl Default for SpanStyle {
    fn default() -> Self {
        nsh_core::ResolvedTextStyle::default().into()
    }
}

impl From<nsh_core::ResolvedTextStyle> for SpanStyle {
    fn from(style: nsh_core::ResolvedTextStyle) -> Self {
        let css = |color: nsh_core::Color| format!("#{:08x}", color.0);
        SpanStyle {
            color: css(style.color),
            background_color: style.background.map(|b| css(b.color)),
            font_size: f64::from(style.font_size.0),
            font_weight: f64::from(style.font_weight),
            line_height: (style.line_height > nsh_core::Points::ZERO)
                .then_some(f64::from(style.line_height.0)),
            letter_spacing: f64::from(style.letter_spacing.0),
            font_family: style.font_family.map(|f| f.name().to_string()),
            italic: style.italic,
            underline: style.decoration.underline,
            line_through: style.decoration.line_through,
        }
    }
}

/// The style of a view as the app set it (`app.viewStyle`). Colors are
/// `#rrggbbaa`; corner radii, borders and shadows are listed only when the view
/// has some. The values are those the app set last: while an animation
/// runs, its end value. A background the platform draws itself (a native
/// control's) is not here; check it with a screenshot.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct ViewStyle {
    /// Its `backgroundColor`, absent when transparent.
    #[prop(skip_none)]
    pub background_color: Option<String>,
    /// Its own `opacity`.
    pub opacity: f64,
    /// The opacity it shows with: its own times every view's around it.
    pub effective_opacity: f64,
    /// The radius of each corner in points: top left, top right, bottom
    /// right, bottom left. Absent when every corner is square.
    #[prop(skip_none)]
    pub corner_radii: Option<Vec<f64>>,
    /// The width of each border in points: top, right, bottom, left.
    /// Absent without a border.
    #[prop(skip_none)]
    pub border_widths: Option<Vec<f64>>,
    /// The color of each border, `#rrggbbaa`: top, right, bottom, left.
    /// Absent without a border.
    #[prop(skip_none)]
    pub border_colors: Option<Vec<String>>,
    /// The resolved layers of `boxShadow`, in CSS order. Absent when empty.
    #[prop(skip_none)]
    pub box_shadow: Option<Vec<ResolvedBoxShadow>>,
}

/// Converts the copyable snapshot returned by [`crate::Screen::view_style`].
/// `box_shadow` is absent here because the snapshot carries no shadow layers.
impl From<crate::screen::ViewStyle> for ViewStyle {
    fn from(style: crate::screen::ViewStyle) -> Self {
        Self::from(crate::style_protocol::snapshot(style))
    }
}

impl From<nsh_dev::protocol::ViewStyle> for ViewStyle {
    fn from(style: nsh_dev::protocol::ViewStyle) -> Self {
        let borders = points(style.border_widths);
        ViewStyle {
            background_color: style.background_color.map(|c| format!("#{c:08x}")),
            opacity: f64::from(style.opacity),
            effective_opacity: f64::from(style.effective_opacity),
            corner_radii: points(style.corner_radii),
            border_colors: borders
                .as_ref()
                .map(|_| style.border_colors.map(|c| format!("#{c:08x}")).to_vec()),
            border_widths: borders,
            box_shadow: (!style.box_shadow.is_empty()).then(|| {
                style
                    .box_shadow
                    .into_iter()
                    .map(|layer| ResolvedBoxShadow {
                        x: f64::from(layer.x),
                        y: f64::from(layer.y),
                        blur: f64::from(layer.blur),
                        spread: f64::from(layer.spread),
                        color: format!("#{:08x}", layer.color),
                        inset: layer.inset,
                    })
                    .collect()
            }),
        }
    }
}

/// One resolved shadow layer as `app.viewStyle` reports it.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
#[non_exhaustive]
pub struct ResolvedBoxShadow {
    /// Horizontal offset in points.
    pub x: f64,
    /// Vertical offset in points.
    pub y: f64,
    /// Blur radius in points.
    pub blur: f64,
    /// Spread in points.
    pub spread: f64,
    /// Resolved color as `#rrggbbaa`.
    pub color: String,
    /// Whether it is drawn inside the box.
    pub inset: bool,
}

/// `values` in points, `None` when all are zero.
fn points(values: [f32; 4]) -> Option<Vec<f64>> {
    values
        .iter()
        .any(|&value| value > 0.0)
        .then(|| values.into_iter().map(f64::from).collect())
}

/// A registered native component a view hosts (`app.nativeProps`): its
/// name and the props the app set last.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct NativeComponent {
    /// The name it was registered by (`com.example.map`).
    pub name: String,
    /// Its props, by name, as JSON.
    pub props: JsonValue,
}

impl From<crate::screen::NativeComponent> for NativeComponent {
    fn from(native: crate::screen::NativeComponent) -> Self {
        NativeComponent {
            name: native.name.to_string(),
            props: JsonValue::Object(
                native
                    .props
                    .into_iter()
                    .map(|(name, value)| (name.to_string(), value))
                    .collect(),
            ),
        }
    }
}

/// A command a registered native component was sent (`ref.command`), as
/// `app.nativeCommands` reports it.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct NativeCommand {
    /// The command's name.
    pub name: String,
    /// Its arguments, as JSON.
    pub args: JsonValue,
}

impl From<crate::screen::NativeCommand> for NativeCommand {
    fn from(command: crate::screen::NativeCommand) -> Self {
        NativeCommand {
            name: command.name.to_string(),
            args: command.args,
        }
    }
}

/// Where layout placed a view (`app.layout`), in the root's points.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct ViewLayout {
    /// Its left edge.
    pub x: f64,
    /// Its top edge.
    pub y: f64,
    /// Its width.
    pub width: f64,
    /// Its height.
    pub height: f64,
    /// It or a view around it is hidden (`visibility: hidden`).
    pub hidden: bool,
    /// A view around it that clips (`overflow: hidden`, a scroll view)
    /// cuts part or all of it.
    pub clipped: bool,
}

impl From<nsh_dev::protocol::ViewLayout> for ViewLayout {
    fn from(l: nsh_dev::protocol::ViewLayout) -> Self {
        ViewLayout {
            x: f64::from(l.x),
            y: f64::from(l.y),
            width: f64::from(l.width),
            height: f64::from(l.height),
            hidden: l.hidden,
            clipped: l.clipped,
        }
    }
}

/// A view's frame in the window's points (`app.layoutTree`).
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct LayoutFrame {
    /// Its left edge.
    pub x: f64,
    /// Its top edge.
    pub y: f64,
    /// Its width.
    pub width: f64,
    /// Its height.
    pub height: f64,
}

/// A node of the layout tree (`app.layoutTree`).
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct LayoutTreeNode {
    /// Its view type: `view`, `text`, `image`, `scroll`, `input`, `stack`,
    /// `screen`, `modal`, `headerItem`, `inputAccessory`, `canvas`,
    /// `webView`, `native` or `video`.
    #[prop(rename = "type")]
    pub kind: String,
    /// Its `testID`, absent without one.
    #[prop(rename = "testID", skip_none)]
    pub test_id: Option<String>,
    /// Its bounds, moved by the views and scroll offsets around it.
    pub frame: LayoutFrame,
    /// It or a view around it is hidden (`visibility: hidden`).
    pub hidden: bool,
    /// A view around it that clips (`overflow: hidden` or a scroll view)
    /// cuts part or all of it off.
    pub clipped: bool,
    /// The views inside it, in tree order.
    pub children: Vec<LayoutTreeNode>,
}

/// Builds the tree of [`crate::Screen::layout_nodes`], which lists every
/// view after the view it is in.
fn layout_tree(nodes: &[crate::screen::LayoutNode]) -> Vec<LayoutTreeNode> {
    use std::collections::HashMap;
    let index: HashMap<_, _> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut roots = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        match index.get(&node.parent) {
            Some(&p) if p < i => children[p].push(i),
            _ => roots.push(i),
        }
    }
    // The area every clipping view around a node leaves it: (left, top,
    // right, bottom), `None` when none clips.
    type Clip = Option<(f32, f32, f32, f32)>;
    fn build(
        i: usize,
        clip: Clip,
        nodes: &[crate::screen::LayoutNode],
        children: &[Vec<usize>],
    ) -> LayoutTreeNode {
        let node = &nodes[i];
        let (x, y) = (node.bounds.origin.x.0, node.bounds.origin.y.0);
        let (w, h) = (node.bounds.size.width.0, node.bounds.size.height.0);
        let clipped = clip.is_some_and(|(l, t, r, b)| x < l || y < t || x + w > r || y + h > b);
        let inner = if node.clips || node.scroll.is_some() {
            let own = (x, y, x + w, y + h);
            Some(clip.map_or(own, |(l, t, r, b)| {
                (l.max(own.0), t.max(own.1), r.min(own.2), b.min(own.3))
            }))
        } else {
            clip
        };
        LayoutTreeNode {
            kind: crate::screen::view_kind_name(node.kind).to_owned(),
            test_id: node.test_id.as_deref().map(str::to_owned),
            frame: LayoutFrame {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(w),
                height: f64::from(h),
            },
            hidden: node.hidden,
            clipped,
            children: children[i]
                .iter()
                .map(|&c| build(c, inner, nodes, children))
                .collect(),
        }
    }
    roots
        .into_iter()
        .map(|i| build(i, None, nodes, &children))
        .collect()
}

/// A node of the accessibility tree (`app.accessibility`).
#[derive(Debug, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct AccessibilityNode {
    /// Its `role`, absent without one.
    #[prop(skip_none)]
    pub role: Option<String>,
    /// Its `accessibilityLabel`.
    #[prop(skip_none)]
    pub label: Option<String>,
    /// Its accessible name, the one `role:<role>[<name>]` matches: its
    /// `accessibilityLabel`, else the texts inside it.
    pub name: String,
    /// It takes no presses.
    pub disabled: bool,
    /// It is selected.
    pub selected: bool,
    /// Its checked state: `"true"`, `"false"` or `"mixed"`.
    #[prop(skip_none)]
    pub checked: Option<String>,
    /// Whether it is expanded, for an expandable view.
    #[prop(skip_none)]
    pub expanded: Option<bool>,
    /// A toggle button's toggle state (`accessibilityState.pressed`):
    /// `"true"`, `"false"` or `"mixed"`; absent when it is unset.
    #[prop(skip_none)]
    pub pressed: Option<String>,
    /// The current item in its set: `"true"`, `"page"`, `"step"`,
    /// `"location"`, `"date"` or `"time"`. Absent when unset.
    #[prop(skip_none)]
    pub current: Option<String>,
    /// Its `accessibilityState.busy`: it is loading.
    pub busy: bool,
    /// Its `accessibilityValue.text`.
    #[prop(skip_none)]
    pub value: Option<String>,
    /// Its `accessibilityLevel`.
    #[prop(skip_none)]
    pub level: Option<u32>,
    /// Its `accessibilityDescription`.
    #[prop(skip_none)]
    pub description: Option<String>,
    /// The views inside it with a role or a label, in tree order.
    pub children: Vec<AccessibilityNode>,
}

impl From<nsh_dev::protocol::AccessibilityNode> for AccessibilityNode {
    fn from(n: nsh_dev::protocol::AccessibilityNode) -> Self {
        AccessibilityNode {
            role: n.role,
            label: n.label,
            name: n.name,
            disabled: n.disabled,
            selected: n.selected,
            checked: n.checked,
            expanded: n.expanded,
            pressed: n.pressed,
            current: n.current,
            busy: n.busy,
            value: n.value,
            level: n.level,
            description: n.description,
            children: n.children.into_iter().map(Self::from).collect(),
        }
    }
}

/// What [`WaitOptions`] waits for.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum WaitState {
    /// A view matching shows.
    #[default]
    Shown,
    /// No view matches any more.
    Gone,
}

impl WaitOptions {
    fn timeout(&self) -> Result<Duration, JsError> {
        self.timeout.map_or(Ok(crate::headless::WAIT), wait_time)
    }
}

/// How long a wait lasts when a test gives `ms` milliseconds: a finite
/// negative number is no time, and one longer than [`crate::duration::LONGEST_WAIT`] (`Infinity`)
/// rejects, as it would panic or never end where the wait sets a deadline.
/// `NaN` is no number of milliseconds either: `f64::max` would turn it into
/// zero, a wait that ends at once.
fn wait_time(ms: f64) -> Result<Duration, JsError> {
    crate::duration::milliseconds_or_zero(ms)
        .ok_or_else(|| JsError::Range(format!("a time is milliseconds, not {ms}")))
}

impl From<&nsh_core::AlertDialogRequest> for Dialog {
    fn from(dialog: &nsh_core::AlertDialogRequest) -> Self {
        Dialog {
            title: dialog.title.clone(),
            message: dialog.message.clone(),
            buttons: dialog.buttons.iter().map(|b| b.text.clone()).collect(),
            cancelable: dialog.cancelable,
            sheet: dialog.sheet,
        }
    }
}

/// Safe area insets in points.
#[derive(Debug, Default, Clone, Copy, PartialEq, JsObject)]
pub struct SafeArea {
    /// The top inset.
    #[prop(default)]
    pub top: Points,
    /// The right inset.
    #[prop(default)]
    pub right: Points,
    /// The bottom inset.
    #[prop(default)]
    pub bottom: Points,
    /// The left inset.
    #[prop(default)]
    pub left: Points,
}

/// String entries by key: TS `Record<string, string>`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Entries(pub BTreeMap<String, String>);

impl JsValue for Entries {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Record<string, string>".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let JsonValue::Object(map) = value.to_json()? else {
            return Err(value.expected("an object of strings"));
        };
        map.into_iter()
            .map(|(key, v)| match v {
                JsonValue::String(s) => Ok((key, s)),
                other => Err(PropError::expected("a string", &other)),
            })
            .collect::<Result<_, _>>()
            .map(Entries)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let map = self
            .0
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::String(v.clone())))
            .collect();
        Ok(JsOwned::new(host, host.json(&JsonValue::Object(map))?))
    }
}

/// The network of an app a test opens.
#[derive(Debug)]
pub enum NetworkOption {
    /// The network itself (`"live"`).
    Live,
    /// The routes listed, by `"<METHOD> <URL>"`.
    Routes(Vec<(String, RouteOption)>),
}

/// What a route of `open`'s `network` answers with.
#[derive(Debug)]
pub enum RouteOption {
    /// This response.
    Response(StubResponse),
    /// What this function returns for the request (or the promise it
    /// returns resolves to).
    Handler(Callback<StubRequest, JsonValue>),
}

impl JsValue for NetworkOption {
    fn ts_type(types: &mut TsTypes) -> String {
        let response = types.declare("StubResponse", |_| {
            "/** A response `open`'s `network` gives a request. */\n\
             export interface StubResponse {\n  \
             /** The status code (200). */\n  status?: number;\n  \
             /** Header names and values. */\n  headers?: Record<string, string>;\n  \
             /** The body: a string, or a value sent as JSON (with `content-type: \
             application/json` unless `headers` name one). */\n  body?: unknown;\n  \
             /** The request fails with this message instead: no response (offline, a \
             reset connection). */\n  error?: string;\n  \
             /** How long the response takes, in milliseconds. */\n  delay?: number;\n  \
             /** Later parts of the body, sent after `body`, each `delay` milliseconds (on \
             the app's clock) after the one before. */\n  \
             parts?: { body: string; delay?: number }[];\n  \
             /** The body does not end after its last part: the response stays open until \
             the app aborts the request or the test closes the app. */\n  open?: boolean;\n}"
                .to_owned()
        });
        let request = <StubRequest as JsValue>::ts_type(types);
        format!(
            "\"live\" | Record<string, {response} | ((request: {request}) => {response} | Promise<{response}>)>"
        )
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.as_string().as_deref() == Some("live") {
            return Ok(NetworkOption::Live);
        }
        if value.kind() != JsKind::Object {
            return Err(value.expected("\"live\" or an object of routes"));
        }
        let mut routes = Vec::new();
        for key in value.keys()? {
            let field = value.field(&key)?;
            let field = field.get();
            let route = if field.kind() == JsKind::Function {
                <Callback<StubRequest, JsonValue> as Arg>::from_js(field).map(RouteOption::Handler)
            } else {
                stub_response(&field.to_json()?).map(RouteOption::Response)
            };
            routes.push((
                key.clone(),
                route.map_err(|e| PropError(format!("`{key}`: {}", e.0)))?,
            ));
        }
        Ok(NetworkOption::Routes(routes))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let json = match self {
            NetworkOption::Live => JsonValue::String("live".into()),
            // A route's function stays JS's: only responses go back.
            NetworkOption::Routes(routes) => JsonValue::Object(
                routes
                    .iter()
                    .filter_map(|(key, route)| match route {
                        RouteOption::Response(r) => Some((key.clone(), response_json(r))),
                        RouteOption::Handler(_) => None,
                    })
                    .collect(),
            ),
        };
        Ok(JsOwned::new(host, host.json(&json)?))
    }
}

/// `response` as a test writes one.
fn response_json(response: &StubResponse) -> JsonValue {
    let headers = response
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), JsonValue::String(v.clone())))
        .collect();
    let mut json = serde_json::json!({
        "status": response.status,
        "headers": JsonValue::Object(headers),
        "body": String::from_utf8_lossy(&response.body),
        "delay": response.delay.as_millis() as f64,
    });
    if let Some(error) = &response.error {
        json["error"] = JsonValue::String(error.clone());
    }
    if !response.parts.is_empty() {
        json["parts"] = response
            .parts
            .iter()
            .map(|(delay, body)| {
                serde_json::json!({
                    "body": String::from_utf8_lossy(body),
                    "delay": delay.as_millis() as f64,
                })
            })
            .collect();
    }
    if response.open {
        json["open"] = JsonValue::Bool(true);
    }
    json
}

/// A request the app made, as a test reads it (`app.requests()`, a route's
/// function).
#[derive(Debug, Default, Clone, PartialEq, JsObject)]
#[non_exhaustive]
pub struct StubRequest {
    /// Its method (`GET`, `POST`, ...).
    pub method: String,
    /// Its URL.
    pub url: String,
    /// Its headers, by name.
    pub headers: Entries,
    /// Its body as text, `null` without one (or streamed).
    pub body: Option<String>,
}

impl From<&HttpRequest> for StubRequest {
    fn from(request: &HttpRequest) -> Self {
        StubRequest {
            method: request.method.clone(),
            url: request.url.clone(),
            headers: Entries(request.headers.iter().cloned().collect()),
            body: match &request.body {
                HttpBody::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
                _ => None,
            },
        }
    }
}

/// How an app starts, handed to the thread that starts it: `open`'s options
/// with the routes' JS functions left on the test file's VM.
pub(crate) struct Launch {
    pub(crate) storage: Entries,
    pub(crate) network: NetworkSetup,
    pub(crate) width: Option<Points>,
    pub(crate) height: Option<Points>,
    /// What the test gives of the environment: a real platform's host pins
    /// it, defaults included, and keeps its own for what it leaves out.
    pub(crate) safe_area: Option<SafeArea>,
    /// The regions the device reserves (a headless run's only).
    pub(crate) reserved_regions: Option<Vec<nsh_core::platform::ReservedRegion>>,
    /// The software keyboard's height (a headless run's only).
    pub(crate) keyboard_height: Option<Points>,
    pub(crate) clipboard: Option<String>,
    pub(crate) color_scheme: Option<ColorScheme>,
    pub(crate) locale: Option<String>,
    pub(crate) locale_settings: LocaleSettingsOptions,
    pub(crate) reduced_motion: Option<bool>,
    pub(crate) font_scale: Option<f64>,
    pub(crate) ui_scale: Option<f64>,
    /// The platform `open` named (headless: iOS when it named none).
    pub(crate) platform: Option<Platform>,
    /// A manual clock's start.
    pub(crate) clock: Option<std::time::SystemTime>,
    /// The embedding app's channel with the app: the test's launch
    /// parameters and handlers.
    pub(crate) host: HostChannel,
    /// Whether `open`'s `host` has handlers (a headless run's only).
    pub(crate) host_handlers: bool,
    /// Whether `open` has `modules` (a headless run's only).
    pub(crate) module_fakes: bool,
    /// The link that launched the app (a headless run's only).
    pub(crate) url_scheme: Option<String>,
}

/// The network an app opens with, made where it starts (it is `Send`).
pub(crate) enum NetworkSetup {
    /// None: every request fails.
    None,
    /// The network itself.
    Live,
    /// The routes.
    Stub(Vec<(String, StubRoute)>),
}

/// A request a route's JS function answers, waiting for the test file's
/// VM.
struct RouteCall {
    route: usize,
    request: HttpRequest,
    reply: StubReply,
}

/// A JS function of the test that answers the app's calls.
enum HostFunction {
    /// Of `open`'s `host.handlers`: it gets the call's data.
    Host(Callback<JsonValue, JsonValue>),
    /// Of `open`'s `modules`: it gets the call's arguments.
    Module(Callback<FakeArgs, JsonValue>),
}

/// How long a step waits for what a JS function of the test answers to a
/// request or call made in it: as long as the headless driver waits for a
/// route function's answer while a step settles.
const ANSWER_WAIT: Duration = Duration::from_secs(2);

/// An answer a JS function of the test still owes the app: what it gives,
/// an error when that fails the step.
struct Owed {
    answer: Pin<Box<dyn Future<Output = Result<(), String>>>>,
    /// How long the step it was asked in waits for it.
    until: Instant,
}

/// The steps being served, woken together: those taken at the same time
/// share the answers owed, and the one that polled them last may end first.
#[derive(Default)]
struct Serving(Mutex<Vec<Waker>>);

impl Wake for Serving {
    fn wake(self: Arc<Self>) {
        let steps = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        steps.into_iter().for_each(Waker::wake);
    }
}

/// The JS functions of an app's routes, and the requests waiting for them:
/// answered while the app's steps run ([`serve`]).
pub(crate) struct RouteServer {
    keys: Vec<String>,
    handlers: Vec<Callback<StubRequest, JsonValue>>,
    calls: RefCell<tokio::sync::mpsc::UnboundedReceiver<RouteCall>>,
    /// The JS functions of `open`'s `host.handlers` and `modules`, by
    /// name, and the app's calls and posts waiting for them.
    host_handlers: Vec<(String, HostFunction)>,
    host_calls: RefCell<tokio::sync::mpsc::UnboundedReceiver<(usize, HostCall)>>,
    /// The answers still owed, in the order they were asked for: a function
    /// may hold one past the step it was asked in.
    owed: RefCell<Vec<Owed>>,
    serving: Arc<Serving>,
}

impl RouteServer {
    /// A server with no functions yet.
    fn empty() -> Self {
        RouteServer {
            keys: Vec::new(),
            handlers: Vec::new(),
            calls: RefCell::new(tokio::sync::mpsc::unbounded_channel().1),
            host_handlers: Vec::new(),
            host_calls: RefCell::new(tokio::sync::mpsc::unbounded_channel().1),
            owed: RefCell::default(),
            serving: Arc::default(),
        }
    }

    /// Asks the functions for what the app wants of them now and passes on
    /// the answers they gave, waking the steps served for the next: the
    /// first error of those that fail a step.
    fn poll(&self, cx: &mut Context<'_>) -> Option<String> {
        self.serving
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(cx.waker().clone());
        let waker = Waker::from(self.serving.clone());
        let cx = &mut Context::from_waker(&waker);
        let mut owed = self.owed.borrow_mut();
        let until = Instant::now() + ANSWER_WAIT;
        while let Poll::Ready(Some(call)) = self.calls.borrow_mut().poll_recv(cx) {
            let answer = self.answer(call);
            owed.push(Owed { answer, until });
        }
        while let Poll::Ready(Some((index, call))) = self.host_calls.borrow_mut().poll_recv(cx) {
            let answer = self.answer_host(index, call);
            owed.push(Owed { answer, until });
        }
        let mut failed = None;
        owed.retain_mut(|owed| match owed.answer.as_mut().poll(cx) {
            Poll::Ready(answered) => {
                if let Err(e) = answered {
                    failed.get_or_insert(e);
                }
                false
            }
            Poll::Pending => true,
        });
        failed
    }

    /// Answers the app's call (or post) with its handler's function: what
    /// it returns resolves the call, what it throws rejects it (the app's
    /// to handle, not the test's failure).
    fn answer_host(
        &self,
        index: usize,
        mut call: HostCall,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>>>> {
        let data = call.take_data();
        let answer = match &self.host_handlers[index].1 {
            HostFunction::Host(function) => function.call_async(data),
            HostFunction::Module(function) => {
                let args = match data {
                    JsonValue::Array(args) => args,
                    other => vec![other],
                };
                function.call_async(FakeArgs(args))
            }
        };
        Box::pin(async move {
            match answer.await {
                Ok(value) => call.resolve(value),
                Err(error) => call.reject(error.to_string()),
            }
            Ok(())
        })
    }

    /// Answers `call` with its function's response: an error the step
    /// reports when the function threw or gave no response.
    fn answer(&self, call: RouteCall) -> Pin<Box<dyn Future<Output = Result<(), String>>>> {
        let key = self.keys[call.route].clone();
        let answer = self.handlers[call.route].call_async((&call.request).into());
        Box::pin(async move {
            let given = answer
                .await
                .map_err(|e| format!("the route `{key}` threw: {e}"))
                .and_then(|json| {
                    stub_response(&json)
                        .map_err(|e| format!("the route `{key}` gave no response: {}", e.0))
                });
            match given {
                Ok(response) => {
                    call.reply.send(response);
                    Ok(())
                }
                Err(message) => {
                    call.reply.send(StubResponse {
                        error: Some(message.clone()),
                        ..StubResponse::default()
                    });
                    Err(message)
                }
            }
        })
    }
}

/// The network `option` sets up, and the server of its JS functions.
fn network_setup(option: Option<NetworkOption>) -> (NetworkSetup, Option<RouteServer>) {
    let routes = match option {
        None => return (NetworkSetup::None, None),
        Some(NetworkOption::Live) => return (NetworkSetup::Live, None),
        Some(NetworkOption::Routes(routes)) => routes,
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut keys = Vec::new();
    let mut handlers = Vec::new();
    let mut stub = Vec::new();
    for (key, route) in routes {
        let route = match route {
            RouteOption::Response(response) => StubRoute::Response(response),
            RouteOption::Handler(handler) => {
                let index = handlers.len();
                handlers.push(handler);
                keys.push(key.clone());
                let tx = tx.clone();
                StubRoute::Handler(Arc::new(move |request: HttpRequest, reply: StubReply| {
                    let _ = tx.send(RouteCall {
                        route: index,
                        request,
                        reply,
                    });
                }))
            }
        };
        stub.push((key, route));
    }
    let server = (!handlers.is_empty()).then(|| RouteServer {
        keys,
        handlers,
        calls: RefCell::new(rx),
        ..RouteServer::empty()
    });
    (NetworkSetup::Stub(stub), server)
}

/// `future`, while `server` answers the requests of the app's routes that
/// come meanwhile; an error when one of their functions failed. It goes on
/// while a function holds its answer, and waits for those asked for in it
/// [`ANSWER_WAIT`] at most: one held longer is passed on in a later step.
async fn serve<T>(
    server: Option<&RouteServer>,
    future: impl Future<Output = T>,
) -> Result<T, String> {
    let Some(server) = server else {
        return Ok(future.await);
    };
    let mut future = std::pin::pin!(future);
    let mut failed = None;
    let value = std::future::poll_fn(|cx| {
        if let Some(e) = server.poll(cx) {
            failed.get_or_insert(e);
        }
        future.as_mut().poll(cx)
    })
    .await;
    // Answers held since an earlier step had their wait then.
    let done = Instant::now();
    let last = server.owed.borrow().iter().map(|o| o.until).max();
    if let Some(last) = last.filter(|last| *last > done) {
        let mut wait = std::pin::pin!(timer(last - done));
        std::future::poll_fn(|cx| {
            if let Some(e) = server.poll(cx) {
                failed.get_or_insert(e);
            }
            let asked = |o: &Owed| o.until > done && o.until <= last;
            if !server.owed.borrow().iter().any(asked) {
                return Poll::Ready(());
            }
            wait.as_mut().poll(cx)
        })
        .await;
    }
    failed.map_or(Ok(value), Err)
}

/// A response as a test writes it.
fn stub_response(value: &JsonValue) -> Result<StubResponse, PropError> {
    let JsonValue::Object(map) = value else {
        return Err(PropError::expected("a response object", value));
    };
    let status = match map.get("status") {
        None | Some(JsonValue::Null) => 200,
        Some(JsonValue::Number(n)) => n
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| PropError(format!("`status`: not a status code: {n}")))?,
        Some(other) => return Err(PropError::expected("a number", other)),
    };
    let mut headers = Vec::new();
    match map.get("headers") {
        None | Some(JsonValue::Null) => {}
        Some(JsonValue::Object(h)) => {
            for (name, v) in h {
                let JsonValue::String(v) = v else {
                    return Err(PropError(format!(
                        "`headers.{name}`: {}",
                        PropError::expected("a string", v).0
                    )));
                };
                headers.push((name.clone(), v.clone()));
            }
        }
        Some(other) => return Err(PropError::expected("an object of strings", other)),
    }
    let body = match map.get("body") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(JsonValue::String(s)) => s.clone().into_bytes(),
        Some(json) => {
            if !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            {
                headers.push(("content-type".into(), "application/json".into()));
            }
            json.to_string().into_bytes()
        }
    };
    let error = match map.get("error") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(message)) => Some(message.clone()),
        Some(other) => return Err(PropError::expected("a string", other)),
    };
    let delay = stub_delay(map.get("delay"))?;
    let parts = match map.get("parts") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(JsonValue::Array(parts)) => parts
            .iter()
            .enumerate()
            .map(|(i, part)| stub_part(i, part))
            .collect::<Result<_, _>>()?,
        Some(other) => return Err(PropError::expected("an array of parts", other)),
    };
    let open = match map.get("open") {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::Bool(open)) => *open,
        Some(other) => return Err(PropError::expected("a boolean", other)),
    };
    Ok(StubResponse {
        status,
        headers,
        body,
        error,
        delay,
        parts,
        open,
    })
}

/// Part `i` of a response's body as a test writes it (`{ body, delay }`).
fn stub_part(i: usize, value: &JsonValue) -> Result<(Duration, Vec<u8>), PropError> {
    let field = |name: &str, e: PropError| PropError(format!("`parts[{i}]{name}`: {}", e.0));
    let JsonValue::Object(map) = value else {
        return Err(field("", PropError::expected("a part object", value)));
    };
    let body = match map.get("body") {
        Some(JsonValue::String(body)) => body.clone().into_bytes(),
        other => {
            let got = other.unwrap_or(&JsonValue::Null);
            return Err(field(".body", PropError::expected("a string", got)));
        }
    };
    let delay = stub_delay(map.get("delay")).map_err(|e| field(".delay", e))?;
    Ok((delay, body))
}

/// A response's or part's `delay` as a test writes it, in milliseconds (none: zero).
fn stub_delay(value: Option<&JsonValue>) -> Result<Duration, PropError> {
    match value {
        None | Some(JsonValue::Null) => Ok(Duration::ZERO),
        Some(JsonValue::Number(ms)) => {
            let ms = ms.as_f64().unwrap_or(f64::NAN);
            crate::duration::milliseconds_or_zero(ms)
                .ok_or_else(|| PropError(format!("a delay is milliseconds, not {ms}")))
        }
        Some(other) => Err(PropError::expected("a number of milliseconds", other)),
    }
}

/// The app a test opened (`open`), on a headless engine of its
/// own: its steps (`press`, `type`, `scroll`, ...) take the views a
/// selector names, `id:<testID>`, `label:<accessibilityLabel>`,
/// `text:<text>`, `view:<id>` or a bare string (a test id, a label, then a
/// text), where a user would look first (the top modal, the top screen of
/// a stack). A step resolves once the app is quiet and rejects, with what
/// is on screen, when it cannot be taken or the app threw. The failures a
/// test may expect carry a `code` to match (messages may change):
/// `ERR_NSH_TEST_NOT_FOUND` (nothing matches the selector),
/// `ERR_NSH_TEST_DISABLED` (what it names is disabled),
/// `ERR_NSH_TEST_COVERED` (another view is drawn over it), `ETIMEDOUT` (a wait
/// ran out of time), `ERR_NSH_TEST_NO_BACK` (nothing to go back from).
/// The app closes when the test that opened it ends.
#[class]
pub struct App {
    steps: Steps,
    /// Its storage, on a headless engine.
    storage: Option<Arc<MemoryStorage>>,
    /// The requests the app made, on a headless engine.
    requests: Option<Arc<RecordingNetwork>>,
    /// The calls and posts the handlers of `open`'s `host` got.
    host: HostRecord,
    /// It runs on a manual clock (`open`'s `clock`).
    manual_clock: bool,
}

/// The embedding app the test plays for an app (`app.host`, after
/// `open(entry, { host })`; `nsh/host`): its events to the app and what
/// the app sent it.
#[class]
pub struct AppHost {
    steps: Steps,
    record: HostRecord,
}

#[class]
impl AppHost {
    /// Sends event `name` with `data` to the app (its `host.on(name,
    /// listener)` hears it, or keeps it until it listens), and resolves once
    /// the app is quiet.
    pub async fn send(
        this: Instance<Self>,
        name: String,
        data: Option<JsonValue>,
    ) -> Result<(), JsError> {
        let steps = this.with(|h| h.steps.clone());
        let data = data.unwrap_or(JsonValue::Null);
        steps.run(move |app| app.send_host_event(&name, data)).await
    }

    /// The app's calls (`host.call`) of the names `open`'s `host.handlers`
    /// lists, in order.
    pub fn calls(&self) -> Vec<HostMessage> {
        self.messages(false)
    }

    /// The app's posts (`host.post`) of the names `open`'s `host.handlers`
    /// lists, in order.
    pub fn posts(&self) -> Vec<HostMessage> {
        self.messages(true)
    }
}

impl AppHost {
    fn messages(&self, posts: bool) -> Vec<HostMessage> {
        self.record
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, post)| *post == posts)
            .map(|(message, _)| message.clone())
            .collect()
    }
}

/// What steps on an app take: `App`'s and its clock's.
#[derive(Clone)]
struct Steps {
    app: OpenApp,
    /// The JS functions of its routes.
    server: Option<Rc<RouteServer>>,
    /// Answers the dialogs the app shows ([`App::on_dialog`]).
    dialog: Rc<RefCell<Option<DialogCallback>>>,
    /// Answers the picks the app asks for ([`App::on_pick`]).
    pick: Rc<RefCell<Option<PickCallback>>>,
}

/// A test's answer to the picks (`app.onPick`).
type PickCallback = Callback<PickRequest, MaybeAsync<Option<Vec<PickFile>>>>;

/// A test's answer to the dialogs (`app.onDialog`).
type DialogCallback = Callback<Dialog, MaybeAsync<Option<String>>>;

/// What a test's handler answers, or a promise of it (TS: `T | Promise<T>`):
/// the step awaits what the handler returns ([`Callback::call_async`]), so a
/// handler may answer later (a dialog once the sheet under it is gone).
pub struct MaybeAsync<T>(pub T);

impl<T: JsValue> CallbackRet for MaybeAsync<T> {
    fn ts_type(types: &mut TsTypes) -> String {
        let t = T::ts_type(types);
        format!("{t} | Promise<{t}>")
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        T::from_js(value).map(MaybeAsync)
    }
}

/// The manual clock of an app (`app.clock`, after `open(entry, { clock:
/// {} })`), as Playwright's `page.clock`: its time moves only as these
/// say.
#[class]
pub struct Clock {
    steps: Steps,
}

#[class]
impl Clock {
    /// Moves the clock by `ms` milliseconds, a display frame at a time:
    /// timers, frames and native animations run as they come due, in order;
    /// resolves once the app is quiet.
    pub async fn run_for(this: Instance<Self>, ms: f64) -> Result<(), JsError> {
        let time = duration(ms).map_err(JsError::Range)?;
        let steps = this.with(|c| c.steps.clone());
        steps.run(move |app| app.run_for(time)).await
    }

    /// Moves the clock by `ms` milliseconds at once, as a device waking from
    /// sleep: the timers due meanwhile run once each; resolves once the app
    /// is quiet.
    pub async fn fast_forward(this: Instance<Self>, ms: f64) -> Result<(), JsError> {
        let time = duration(ms).map_err(JsError::Range)?;
        let steps = this.with(|c| c.steps.clone());
        steps.run(move |app| app.fast_forward(time)).await
    }

    /// Sets the wall time (`Date.now()`, `new Date()`) to `time`, moving no
    /// timer.
    pub fn set_system_time(&self, time: Time) -> Result<(), String> {
        let mut app = self.steps.app.lock().unwrap_or_else(|e| e.into_inner());
        app.as_mut().ok_or(CLOSED)?.set_system_time(time.0)
    }

    /// Pauses the clock, as Playwright's `clock.pauseAt` does at the
    /// current time: from now on only `runFor`, `fastForward` and gestures
    /// (by the time they take) move it. The other steps run what is due
    /// now and leave the clock where it is; a frame the app asks for waits
    /// for the next move, and native animations keep their values. Waits
    /// (`wait`, `waitFor`, `waitUntil`) wait in real time only and reject
    /// at their timeout. Headless, and on Windows with `--target windows`,
    /// where the platform's animations are timed by the held clock: they
    /// stand until `runFor` moves it, so a screenshot after it shows that
    /// moment. The other real platforms reject it with
    /// `ERR_NSH_TEST_UNSUPPORTED` for now.
    pub fn pause(&self) -> Result<(), String> {
        let mut app = self.steps.app.lock().unwrap_or_else(|e| e.into_inner());
        app.as_mut().ok_or(CLOSED)?.pause_clock()
    }

    /// Resumes the clock after `pause()`: steps and waits move it
    /// again while the app animates. The animations a platform held to
    /// the clock (Windows) go on from where they stood.
    pub fn resume(&self) -> Result<(), String> {
        let mut app = self.steps.app.lock().unwrap_or_else(|e| e.into_inner());
        app.as_mut().ok_or(CLOSED)?.resume_clock()
    }
}

/// A window of an app (`app.window(id)`), on a desktop: what the platform
/// reports of it, and its close button. Headless, the driver plays the
/// platform's windows: one display, and windows whose content fills them.
#[class]
pub struct AppWindow {
    steps: Steps,
    id: String,
}

#[class]
impl AppWindow {
    /// The app's id for the window (`"main"`: the main window).
    #[getter]
    pub fn id(&self) -> String {
        self.id.clone()
    }

    /// Its state as the platform reports it to the app now (its mode,
    /// whether it is minimized, shown and focused, its bounds and content
    /// bounds in screen points, its display); `null` while it is not open.
    pub fn state(&self) -> Result<Option<nsh_core::desktop::WindowState>, JsError> {
        let mut app = self.steps.app.lock().unwrap_or_else(|e| e.into_inner());
        let Some(app) = app.as_deref_mut() else {
            return Err(JsError::Error(CLOSED.to_owned()));
        };
        app.window_state(&self.id).map_err(step_error)
    }

    /// Presses its close button as the user does: the window reports the
    /// press (`onClosePress`, reason `"closeButton"`) and closes when its
    /// `closeOnPress` lets it (the default); resolves once the app is quiet.
    /// Rejects when it is not open or has no close button (`closable:
    /// false`).
    pub async fn press_close(this: Instance<Self>) -> Result<(), JsError> {
        let (steps, id) = this.with(|w| (w.steps.clone(), w.id.clone()));
        steps.run(move |app| app.press_window_close(&id)).await
    }

    /// A picture of the window as `app.screenshot` takes of the main one:
    /// PNG bytes of its content, also saved at `path` (relative to the
    /// current directory, on this machine) when given. A real platform's
    /// (`nsh test --target`), which draws the window; a headless run draws
    /// nothing. Rejects when the window is not open.
    pub async fn screenshot(this: Instance<Self>, path: Option<String>) -> Result<Vec<u8>, String> {
        let (app, id) = this.with(|w| (w.steps.app.clone(), w.id.clone()));
        let bytes = on_app(&app, move |a| a.window_screenshot(&id)).await?;
        if let Some(path) = path {
            save_screenshot(path, bytes.clone()).await?;
        }
        Ok(bytes)
    }
}

/// The keyboard of an app (`app.keyboard`), as Playwright's
/// `page.keyboard`: a hardware keyboard's keys.
#[class]
pub struct Keyboard {
    steps: Steps,
}

#[class]
impl Keyboard {
    /// Presses `keys`, a keystroke as `nsh/keymap` names it (`"mod+k"`,
    /// `"shift+/"`, `"escape"`; `mod` is the platform's command key): the
    /// app's shortcut of it hears it (`onKeyCommand`), else on a desktop
    /// the application menu's item with that shortcut is chosen, else the
    /// focused input takes it, else Escape goes back.
    pub async fn press(this: Instance<Self>, keys: String) -> Result<(), JsError> {
        let steps = this.with(|k| k.steps.clone());
        steps.run(move |app| app.press_key(&keys)).await
    }

    /// Holds modifier keys down (`"mod"`, `"shift"`, `"alt"`, `"ctrl"`,
    /// `"meta"`, joined by `+`) until `up`: the presses, drags and hovers
    /// meanwhile carry them (a Mod-click, a Shift-drag). Headless and on Linux;
    /// elsewhere it rejects (`ERR_NSH_TEST_UNSUPPORTED`).
    pub async fn down(this: Instance<Self>, keys: String) -> Result<(), JsError> {
        let steps = this.with(|k| k.steps.clone());
        steps.run(move |app| app.hold_keys(&keys, true)).await
    }

    /// Lets go of modifier keys `down` held.
    pub async fn up(this: Instance<Self>, keys: String) -> Result<(), JsError> {
        let steps = this.with(|k| k.steps.clone());
        steps.run(move |app| app.hold_keys(&keys, false)).await
    }
}

/// `ms` milliseconds, which a test gives as a number.
fn duration(ms: f64) -> Result<Duration, String> {
    crate::duration::milliseconds(ms)
        .ok_or_else(|| format!("a time is milliseconds, zero or more, not {ms}"))
}

/// What a step on an app that was closed says.
const CLOSED: &str = "the app is closed: the test that opened it ended";

#[class]
impl App {
    /// Presses what `selector` names (or the nearest view around it that
    /// hears presses, as a tap on a button's text does), at
    /// `options.position` in it when given: points from its top left
    /// corner, so a press can land on a part another view does not cover
    /// (a sheet's backdrop around its panel). On iOS, a header button of
    /// `ios.headerLeftItems` / `ios.headerRightItems` is pressed too, by
    /// `id:<key>` or its label: it presses it, or opens its menu.
    /// `options.button` presses with the mouse's middle, back or forward
    /// button instead: the view and those around it listening hear
    /// `onMouseUp` with that `button`, followed by `onAuxClick` unless back
    /// navigation consumed `"back"`, and no `onPress` (the back button goes
    /// back too, as in browsers). Desktops and the web, headless and on
    /// Windows for now; elsewhere it rejects (`ERR_NSH_TEST_UNSUPPORTED`).
    pub async fn press(
        this: Instance<Self>,
        selector: String,
        options: Option<PressOptions>,
    ) -> Result<(), JsError> {
        let at = options.and_then(|options| options.position);
        let button = options
            .and_then(|options| options.button)
            .and_then(PressButton::mouse_button);
        match button {
            None => step(&this, move |app| app.press(&selector, at)).await,
            Some(button) => step(&this, move |app| app.press_button(&selector, at, button)).await,
        }
    }

    /// Types `text` at the end of the input `selector` names (or the first
    /// input in it; `text:` matches an input's text or placeholder too),
    /// key by key; a line break in a single line is the return key.
    pub async fn r#type(
        this: Instance<Self>,
        selector: String,
        text: String,
    ) -> Result<(), JsError> {
        step(&this, move |app| app.type_text(&selector, &text)).await
    }

    /// The return key in the input `selector` names, as its
    /// `submitBehavior` says.
    pub async fn submit(this: Instance<Self>, selector: String) -> Result<(), JsError> {
        step(&this, move |app| app.submit(&selector)).await
    }

    /// Drags the scroll view `selector` names (or the one around it, or the
    /// first in it) by `distance` points along its axis (negative: back),
    /// within its content.
    pub async fn scroll(
        this: Instance<Self>,
        selector: String,
        distance: f64,
    ) -> Result<(), JsError> {
        step(&this, move |app| {
            app.scroll(&selector, nsh_core::geometry::px(distance as f32))
        })
        .await
    }

    /// Turns a mouse wheel over the middle of what `selector` names by `by`
    /// points (positive `y`: content moves up, as DOM's `deltaY`). The
    /// nearest view there listening hears `onWheel`, with the modifier keys
    /// `keyboard.down` holds (Ctrl-wheel zoom); otherwise the scroll view
    /// the platform's rule picks moves. Desktops and the web, headless and on
    /// Windows for now; elsewhere it rejects (`ERR_NSH_TEST_UNSUPPORTED`).
    pub async fn wheel(this: Instance<Self>, selector: String, by: WheelBy) -> Result<(), JsError> {
        let delta = nsh_core::geometry::point(by.x, by.y);
        step(&this, move |app| app.wheel(&selector, delta)).await
    }

    /// Drags what `selector` names: a finger lands on its middle, rests for
    /// `options.hold` milliseconds (100 by default), moves by `by` points,
    /// 10 per display frame, and lifts. On a desktop or the web it is the
    /// mouse, its button down. A pan moves with it (`onPanStart`, `onPanEnd`),
    /// the views listening to touches hear them (`pointerType` `"touch"`,
    /// or `"mouse"`), a scroll view scrolls with a finger (pulled past its
    /// top, it refreshes) but not with the mouse, and the press is cancelled.
    /// `by` may be a selector instead: the drag ends on the middle of what
    /// it names (a drop on a destination).
    pub async fn drag(
        this: Instance<Self>,
        selector: String,
        by: DragTo,
        options: Option<DragOptions>,
    ) -> Result<(), JsError> {
        let by = this.with(|a| a.with(|app| by.resolve(app, &selector)))?;
        let options = DragOptions::resolve(options)?;
        step(&this, move |app| app.drag(&selector, by, options)).await
    }

    /// Drags as `drag` does but keeps the finger down, so the test can look
    /// at the screen mid-drag (a drag preview, a drop line); `drop()` lifts
    /// it. Headless, Linux and iOS; other native agents reject this step.
    pub async fn drag_and_hold(
        this: Instance<Self>,
        selector: String,
        by: DragTo,
        options: Option<DragOptions>,
    ) -> Result<(), JsError> {
        let by = this.with(|a| a.with(|app| by.resolve(app, &selector)))?;
        let options = DragOptions::resolve(options)?;
        step(&this, move |app| app.drag_and_hold(&selector, by, options)).await
    }

    /// Drops local files (`file:` URLs, as a file manager drags them) or
    /// web links (`http:`, `https:`, as a browser drags them) on the middle
    /// of what `selector` names: it, or the nearest view around it
    /// listening, hears `onFileDrop`, the links in its `links`; any other
    /// URL rejects. Desktops, headless, on Linux and
    /// on macOS for now.
    pub async fn drop_files(
        this: Instance<Self>,
        selector: String,
        uris: Vec<String>,
    ) -> Result<(), JsError> {
        step(&this, move |app| app.drop_files(&selector, uris)).await
    }

    /// Lifts the finger `dragAndHold` left down, where it is, at rest as a
    /// finger held still: the time the steps between let pass (a `wait`)
    /// passed for it, so its touch's `timestamp` comes that much after its
    /// last move, and the gesture ends with no speed.
    pub async fn drop(this: Instance<Self>) -> Result<(), JsError> {
        step(&this, move |app| app.drop_held()).await
    }

    /// Several fingers at once, as W3C WebDriver's Actions drive touch
    /// pointers: each pointer is a finger with an action per tick, and a
    /// tick runs the n-th action of every finger, then a display frame (or
    /// its longest `pause`) passes. The views listening to touches hear
    /// them (`onTouch*`, the responder's `onResponder*`, `PanResponder`),
    /// `pointerType` `"touch"`, with each finger's `id` as its
    /// `identifier`. Fingers stay down across steps until they lift or are
    /// cancelled, and the time between steps (a `wait`) passes for them:
    /// their touches' `timestamp` counts it. Native presses, pans and
    /// scroll views do not take these touches (`press` and `drag` drive
    /// those). Headless only for now.
    pub async fn touch(this: Instance<Self>, pointers: Vec<TouchPointer>) -> Result<(), JsError> {
        let pointers = pointers
            .into_iter()
            .map(TouchPointer::resolve)
            .collect::<Result<Vec<_>, _>>()?;
        step(&this, move |app| app.touch(&pointers)).await
    }

    /// The mouse's secondary button over the middle of what `selector`
    /// names: it, or the nearest view around it listening, hears
    /// `onContextMenu`, whose handler shows a menu (`Menu.popup`: read it
    /// with `menu()`), followed by `onMouseUp` (`"right"`) and, when
    /// unconsumed by `onContextMenu`, `onAuxClick`. Desktops and the web
    /// only: a phone has no mouse.
    pub async fn right_click(this: Instance<Self>, selector: String) -> Result<(), JsError> {
        step(&this, move |app| app.right_click(&selector)).await
    }

    /// An input method composes `text` in the input `selector` names (or
    /// the first input in it), as a user typing pinyin or kana sees it: the
    /// input takes the focus and `text` shows marked at the caret, in
    /// place of what it composed, without changing its value
    /// (`onCompositionChange`); the input is laid out with it. An empty
    /// `text` ends the composition with nothing committed: end it so before
    /// the next step on the input. Headless, on macOS, Windows, iOS and Android for now.
    pub async fn compose(
        this: Instance<Self>,
        selector: String,
        text: String,
    ) -> Result<(), JsError> {
        step(&this, move |app| app.compose(&selector, &text)).await
    }

    /// Pastes `content` into the input `selector` names (or the first input
    /// in it), as the user's paste does with it on the clipboard: the input
    /// takes the focus and hears `onPaste` (`files` are filesystem paths or
    /// `file:` URLs whose bytes it gets as `File`s), then its text goes in
    /// as `pasteBehavior` says. The machine's clipboard stays as it was.
    pub async fn paste(
        this: Instance<Self>,
        selector: String,
        content: PasteContent,
    ) -> Result<(), JsError> {
        let content = content.read().map_err(JsError::Error)?;
        step(&this, move |app| app.paste(&selector, &content)).await
    }

    /// Chooses the open context menu's action labelled `label` (a
    /// submenu's: `"Share > Mail"`), as a click on it: the app hears
    /// `onMenu`, then the menu closes. On iOS and Android it is a menu the
    /// system shows (a `MenuButton`'s, a `ContextMenu`'s; on iOS a header
    /// button's too), chosen from as a tap does.
    pub async fn choose_menu_item(this: Instance<Self>, label: String) -> Result<(), JsError> {
        step(&this, move |app| app.choose_menu_item(&label)).await
    }

    /// Closes the open context menu with nothing chosen, as Escape does (on
    /// iOS a tap outside the system's menu, on Android the back button).
    pub async fn close_menu(this: Instance<Self>) -> Result<(), JsError> {
        step(&this, move |app| app.close_menu()).await
    }

    /// Moves the mouse over the middle of what `selector` names: the views
    /// under it hear `onMouseEnter` (and the ones it left `onMouseLeave`),
    /// take their `hover:` styles and hear `onMouseMove`, with no button
    /// down. Desktops and the web (at any width: a browser has a mouse)
    /// only: an iOS or Android phone has none.
    pub async fn hover(this: Instance<Self>, selector: String) -> Result<(), JsError> {
        step(&this, move |app| app.hover(&selector)).await
    }

    /// Lets the app run for `ms` milliseconds (timers and animations): on a
    /// manual clock, moves it by `ms` (`clock.runFor`); on a paused one
    /// (`clock.pause()`) it waits in real time only.
    pub async fn wait(this: Instance<Self>, ms: f64) -> Result<(), JsError> {
        let time = wait_time(ms)?;
        step(&this, move |app| app.wait(time)).await
    }

    /// Resolves once a view on screen matches `selector`; rejects
    /// (`ETIMEDOUT`) after `timeout` milliseconds (5000). On a manual clock
    /// the wait moves it, a display frame at a time, looking after each
    /// frame (the timers due run on the way, as with `clock.runFor`), by
    /// `timeout` at most: it rejects once the clock moved that far and as
    /// much real time passed, which what comes from outside the app (a
    /// route's function, the network) has.
    pub async fn wait_for(
        this: Instance<Self>,
        selector: String,
        options: Option<WaitOptions>,
    ) -> Result<(), JsError> {
        let options = options.unwrap_or_default();
        let timeout = options.timeout()?;
        match options.state.unwrap_or_default() {
            WaitState::Shown => {
                step(&this, move |app| app.wait_for_within(&selector, timeout)).await
            }
            WaitState::Gone => step(&this, move |app| app.wait_for_gone(&selector, timeout)).await,
        }
    }

    /// Resolves once `condition` returns true, looking again after each
    /// change of the app (a render, an animation frame); rejects
    /// (`ETIMEDOUT`) after `options.timeout` milliseconds (5000): for what
    /// no selector says
    /// (`app.storage().note === "Milk"`). On a manual clock it moves the
    /// clock as `waitFor` does, a display frame between two looks, by the
    /// timeout at most, and rejects as `waitFor` does; on a paused one
    /// (`clock.pause()`) it waits in real time only.
    pub async fn wait_until(
        this: Instance<Self>,
        condition: Callback<(), bool>,
        options: Option<WaitOptions>,
    ) -> Result<(), JsError> {
        let timeout = options.unwrap_or_default().timeout()?;
        let started = std::time::Instant::now();
        let app = this.with(|a| a.steps.app.clone());
        let server = this.with(|a| a.steps.server.clone());
        // On a manual clock: how far the wait moved it, which the timeout
        // measures.
        let mut moved = this.with(|a| a.manual_clock).then_some(Duration::ZERO);
        on_app(&app, |a| {
            a.step("waitUntil");
            Ok(())
        })
        .await
        .map_err(step_error)?;
        loop {
            if condition.call_async(()).await.map_err(JsError::Error)? {
                return Ok(());
            }
            // The clock moves by the timeout at most; then the wait goes on
            // for what comes from outside the app, until as much real time
            // passed.
            let clock_left = moved.map(|moved| timeout.saturating_sub(moved));
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() && clock_left.is_none_or(|l| l.is_zero()) {
                let texts = on_app(&app, |a| a.texts(None)).await.map_err(step_error)?;
                let screen = failure::screen_texts(&texts, Some(failure::SCREEN_TEXT_LIMIT));
                return Err(JsError::Error(format!(
                    "the condition never held in {} ms; on screen: [{screen}]",
                    timeout.as_millis()
                ))
                .with_code(failure::TIMED_OUT));
            }
            if let Some(clock_left) = clock_left
                && !clock_left.is_zero()
            {
                let by = serve(
                    server.as_deref(),
                    on_app(&app, move |a| a.next_frame(clock_left)),
                )
                .await
                .and_then(|framed| framed)
                .map_err(step_error)?;
                // A paused clock (`clock.pause()`) does not move: the wait
                // goes on in real time only.
                moved = (!by.is_zero()).then(|| moved.unwrap_or_default() + by);
                continue;
            }
            let wait = left.min(Duration::from_millis(50));
            serve(
                server.as_deref(),
                on_app(&app, move |a| a.next_change(wait)),
            )
            .await
            .and_then(|changed| changed)
            .map_err(step_error)?;
        }
    }

    /// Holds a finger on what `selector` names (or the nearest view around
    /// it that hears long presses or presses) for its `delayLongPress`
    /// (500 ms): `onPressDown`, `onLongPress`, `onPressUp`. The finger's
    /// touches' `timestamp` count the hold: it lifts that long after it
    /// went down.
    pub async fn long_press(this: Instance<Self>, selector: String) -> Result<(), JsError> {
        step(&this, move |app| app.long_press(&selector)).await
    }

    /// Empties the input `selector` names, as selecting all and deleting
    /// does.
    pub async fn clear(this: Instance<Self>, selector: String) -> Result<(), JsError> {
        step(&this, move |app| app.clear(&selector)).await
    }

    /// How many views on screen match `selector` now.
    pub fn count(&self, selector: String) -> Result<u32, JsError> {
        self.with(|app| Ok(app.count(&selector)? as u32))
    }

    /// Whether the view `selector` names takes input now: neither it nor a
    /// view around it is disabled, and an input is not `readonly`.
    pub fn enabled(&self, selector: String) -> Result<bool, JsError> {
        self.with(|app| app.enabled(&selector))
    }

    /// Whether a view on screen matches `selector` now.
    pub fn shows(&self, selector: String) -> Result<bool, JsError> {
        self.with(|app| app.shows(&selector))
    }

    /// The texts on screen now, in order. With a selector, the text each
    /// view on screen it matches shows, one string per match in `count`'s
    /// order (`[]` when none does), as Playwright's `allInnerTexts()`: what
    /// `texts()` lists of the view and the views inside it, joined with
    /// nothing between, a text's inline views where they stand in it.
    /// What does not show is not in it (`visibility: hidden`, a text's
    /// hidden runs, what is clipped away); nothing is trimmed, no
    /// `accessibilityLabel` read, and an input's text is `value`'s.
    pub fn texts(&self, selector: Option<String>) -> Result<Vec<String>, JsError> {
        self.with(|app| app.texts(selector.as_deref()))
    }

    /// The text of the input `selector` names, `null` when none matches.
    pub fn value(&self, selector: String) -> Result<Option<String>, JsError> {
        self.with(|app| app.value(&selector))
    }

    /// The style of the characters `selector` names, from the first
    /// character. `id:<testID>` names a nested text. `text:<text>` names
    /// where the text reads it. The parts before the last name the views
    /// to look in (`id:note >> text:here`). Headless tests read this style;
    /// an empty span reports an error because it has no first character.
    pub fn span_style(&self, selector: String) -> Result<SpanStyle, JsError> {
        self.with(|app| app.span_style(&selector).map(SpanStyle::from))
    }

    /// The style of the view `selector` names: `backgroundColor` (absent
    /// when transparent), its own `opacity` and `effectiveOpacity` (times
    /// every view's around it), borders, corner radii and resolved
    /// `boxShadow` layers; `null` when none matches. The values are
    /// those the app set last, an animation's end value while it runs.
    pub fn view_style(&self, selector: String) -> Result<Option<ViewStyle>, JsError> {
        self.with(|app| app.view_style(&selector).map(|s| s.map(ViewStyle::from)))
    }

    /// The registered native component the view `selector` names hosts
    /// (`native()`): its `name` and the `props` the app set last, which a
    /// headless run keeps in place of the platform's view; `null` when
    /// none matches. Rejects when the view hosts no native component.
    /// Headless runs only.
    pub fn native_props(&self, selector: String) -> Result<Option<NativeComponent>, JsError> {
        self.with(|app| {
            app.native_component(&selector)
                .map(|n| n.map(NativeComponent::from))
        })
    }

    /// The commands the registered native component the view `selector`
    /// names was sent (`ref.command`) since it mounted, in order: each
    /// its `name` and `args`. Reading does not clear the log. `null` when
    /// no view matches, and empty when it was sent none. Throws when the
    /// view hosts no native component or the selector is ambiguous.
    /// Headless runs only (`ERR_NSH_TEST_UNSUPPORTED` with `--target`).
    pub fn native_commands(&self, selector: String) -> Result<Option<Vec<NativeCommand>>, JsError> {
        self.with(|app| {
            app.native_commands(&selector).map(|commands| {
                commands.map(|commands| commands.into_iter().map(NativeCommand::from).collect())
            })
        })
    }

    /// Where layout placed the view `selector` names, in the root's
    /// points: `x`, `y`, `width`, `height`, whether it is `hidden`, and
    /// whether a view around it that clips cuts it (`clipped`); `null`
    /// when none is on screen.
    pub fn layout(&self, selector: String) -> Result<Option<ViewLayout>, JsError> {
        self.with(|app| app.layout(&selector).map(|l| l.map(ViewLayout::from)))
    }

    /// The views on screen as a tree, for layout checks: each node has its
    /// `type`, `testID` (absent without one), `frame` in the window's
    /// points, `hidden`, `clipped` and the nodes inside it (`children`).
    /// Styles are not here: read them with `viewStyle` and `spanStyle`.
    pub fn layout_tree(&self) -> Result<Vec<LayoutTreeNode>, JsError> {
        self.with(|app| app.layout_nodes().map(|nodes| layout_tree(&nodes)))
    }

    /// The accessibility tree as assistive technologies read it: the
    /// views on screen with a role or a label, each with `role`, `label`,
    /// `disabled`, `selected`, `checked`, `expanded`, `pressed`, `current`, `level`,
    /// `description` and the nodes inside it (`children`). With a
    /// selector, from the view it names (`null` when none is on screen);
    /// without, from a root that has no role.
    pub fn accessibility(
        &self,
        selector: Option<String>,
    ) -> Result<Option<AccessibilityNode>, JsError> {
        self.with(|app| {
            app.accessibility(selector.as_deref())
                .map(|n| n.map(AccessibilityNode::from))
        })
    }

    /// What the app's storage holds now.
    pub fn storage(&self) -> Result<Entries, String> {
        if let Some(storage) = &self.storage {
            return Ok(Entries(storage.entries()));
        }
        // On a real host: as the host's app keeps it.
        let mut app = self.steps.app.lock().unwrap_or_else(|e| e.into_inner());
        let driver = app.as_mut().ok_or(CLOSED)?;
        Ok(Entries(driver.storage()?))
    }

    /// Goes back as the user does (a header's back button, swiping a sheet
    /// down; in a sheet showing a pushed page, its header's back button):
    /// the innermost stack of the newest modal (else of the screen)
    /// pops its top screen, or asks it when it prevents going back; without
    /// one, the newest modal asks to close. Rejects (`ERR_NSH_TEST_NO_BACK`)
    /// when there is nothing to go back from.
    pub async fn back(this: Instance<Self>) -> Result<(), JsError> {
        step(&this, |app| app.back()).await
    }

    /// Goes forward in the browser's history, as its forward button does.
    /// Only `nsh test --target web` has one; elsewhere it rejects
    /// (`ERR_NSH_TEST_UNSUPPORTED`).
    pub async fn forward(this: Instance<Self>) -> Result<(), JsError> {
        step(&this, |app| app.forward()).await
    }

    /// Answers the dialogs the app shows from now on (`AlertDialog.show`, action
    /// sheets): `handler` returns the text of the button to press, or
    /// `null` to close it without one, or a promise of either. Without a handler, a dialog's cancel
    /// button is pressed, else it is closed when it can be, else the step
    /// that showed it rejects.
    pub fn on_dialog(&mut self, #[args(dialog)] handler: DialogCallback) {
        *self.steps.dialog.borrow_mut() = Some(handler);
    }

    /// Answers the picks the app asks for from now on (`Picker.pickImages`,
    /// `Picker.pickFiles`; the request's `kind` says which):
    /// `handler` gets what the pick asks and returns the files the user
    /// picks, given as they are (no scaling or conversion), or `null` to
    /// cancel, or a promise of either. Without a handler, every pick is cancelled. Works headless and
    /// on every `--target`, without opening a system picker dialog.
    pub fn on_pick(&mut self, #[args(pick)] handler: PickCallback) {
        *self.steps.pick.borrow_mut() = Some(handler);
    }

    /// The picks the app asked for, in order.
    pub fn picks(&self) -> Result<Vec<PickRequest>, JsError> {
        self.with(|app| Ok(app.picks()?.iter().map(PickRequest::from).collect()))
    }

    /// Calls `method` of the fake named `name` with `args`: the stand-in a
    /// native module the app turns on gives headless runs in place of a
    /// device (`"nsh-extra/speech"`: the recognizer the test speaks into;
    /// its methods are documented with the module).
    /// Resolves with its answer once the app is quiet. Rejects when no
    /// module of the app gives that fake, or the fake refuses the call.
    /// Headless runs only.
    pub async fn fake(
        this: Instance<Self>,
        name: String,
        method: String,
        args: Option<Vec<JsonValue>>,
    ) -> Result<JsonValue, JsError> {
        let answer = Arc::new(Mutex::new(JsonValue::Null));
        let out = answer.clone();
        let args = args.unwrap_or_default();
        step(&this, move |app| {
            *out.lock().unwrap_or_else(|e| e.into_inner()) =
                app.call_fake(&name, &method, &args)?;
            Ok(())
        })
        .await?;
        Ok(std::mem::take(
            &mut *answer.lock().unwrap_or_else(|e| e.into_inner()),
        ))
    }

    /// The registered native component the view `selector` names emits
    /// its event `name` with `data`, as its platform view does
    /// (`onNativeEvent`), and resolves once the app is quiet. Rejects when
    /// the view hosts no native component or nothing listens to it.
    /// Headless runs only.
    pub async fn native_event(
        this: Instance<Self>,
        selector: String,
        name: String,
        data: Option<JsonValue>,
    ) -> Result<(), JsError> {
        let data = data.unwrap_or(JsonValue::Null);
        step(&this, move |app| app.native_event(&selector, &name, data)).await
    }

    /// The work the app's core did since the app opened, every step
    /// taken so far included: ops applied, commits and their mount items,
    /// views laid out and texts measured anew. They depend on the app and
    /// the steps alone, so a test holds a change to them, where a timing
    /// would vary with the machine:
    /// `const before = app.workCounts(); await app.press("id:more");`
    /// `expect(app.workCounts().textMeasures - before.textMeasures).toBe(1)`.
    /// Headless runs only.
    pub fn work_counts(&self) -> Result<WorkCounts, JsError> {
        self.with(|app| Ok(app.work_counts()?.into()))
    }

    /// What the app asked of the speaker (`Sound`, `AudioPlayer`), in
    /// order. Headless apps play sound: sounds decode as WAV (their length
    /// from the header; anything else fails with `decode`), players play a
    /// minute of their source at once and end when `endAudio` says.
    /// Headless runs only.
    pub fn audio(&self) -> Result<Vec<AudioCall>, JsError> {
        self.with(|app| Ok(app.audio_calls()?.iter().map(AudioCall::from).collect()))
    }

    /// The players playing reach their end: `end` (those that loop start
    /// again). Then waits until the app is quiet. Rejects when none plays.
    /// Headless runs only.
    pub async fn end_audio(this: Instance<Self>) -> Result<(), JsError> {
        step(&this, |app| app.end_audio()).await
    }

    /// The dialogs the app showed, in order.
    pub fn dialogs(&self) -> Result<Vec<Dialog>, JsError> {
        self.with(|app| Ok(app.dialogs()?.iter().map(Dialog::from).collect()))
    }

    /// The actions of the context menu the app shows (`Menu.popup`), a
    /// submenu's after its label (`"Share > Mail"`); `null` when none is
    /// open.
    pub fn menu(&self) -> Result<Option<Vec<MenuEntry>>, JsError> {
        self.with(|app| {
            Ok(app.menu()?.map(|entries| {
                entries
                    .into_iter()
                    .map(|e| MenuEntry {
                        label: e.label,
                        disabled: e.disabled,
                        checked: e.checked,
                    })
                    .collect()
            }))
        })
    }

    /// The app's window `id` (`"main"`, or the id the app opened one
    /// with), on a desktop: its state as the platform reports it, and its
    /// close button. The window need not be open yet.
    pub fn window(&self, id: String) -> AppWindow {
        AppWindow {
            steps: self.steps.clone(),
            id,
        }
    }

    /// The OS asks the app to show itself (`Application.on("reopen")`);
    /// headless runs only. Resolves once the app is quiet.
    pub async fn reopen(this: Instance<Self>) -> Result<(), JsError> {
        let steps = this.with(|app| app.steps.clone());
        steps.run(move |app| app.reopen()).await
    }

    /// The user asks to quit as the Quit item or the platform's quit key
    /// does (`Application.on("quitRequest")`); headless runs only. Resolves
    /// once the app is quiet.
    pub async fn quit_request(this: Instance<Self>) -> Result<(), JsError> {
        step(&this, |app| app.quit_request()).await
    }

    /// The ids of the app's open windows, in opening order
    /// (`app.windowIds()`).
    pub fn window_ids(this: Instance<Self>) -> Result<Vec<String>, JsError> {
        let steps = this.with(|app| app.steps.clone());
        let mut app = steps.app.lock().unwrap_or_else(|e| e.into_inner());
        let Some(app) = app.as_deref_mut() else {
            return Err(JsError::Error(CLOSED.to_owned()));
        };
        app.window_ids().map_err(step_error)
    }

    /// Whether the app quit: `Application.quit()`, its Quit item, or the
    /// core quitting on the app's last window's close (`app.quit()`).
    pub fn quit(this: Instance<Self>) -> Result<bool, JsError> {
        let steps = this.with(|app| app.steps.clone());
        let mut app = steps.app.lock().unwrap_or_else(|e| e.into_inner());
        let Some(app) = app.as_deref_mut() else {
            return Err(JsError::Error(CLOSED.to_owned()));
        };
        app.quit().map_err(step_error)
    }

    /// The app's keyboard, whose keys the test presses.
    #[getter]
    pub fn keyboard(&self) -> Keyboard {
        Keyboard {
            steps: self.steps.clone(),
        }
    }

    /// The app's manual clock (`open`'s `clock`), which the test moves;
    /// `null` when the app runs on the system's clock.
    #[getter]
    pub fn clock(&self) -> Option<Instance<Clock>> {
        self.manual_clock.then(|| {
            Instance::new(Clock {
                steps: self.steps.clone(),
            })
        })
    }

    /// The embedding app the test plays (`open`'s `host`): its events to
    /// the app, and the calls and posts the app sent it.
    #[getter]
    pub fn host(&self) -> AppHost {
        AppHost {
            steps: self.steps.clone(),
            record: self.host.clone(),
        }
    }

    /// The URLs the app opened (`openUrl` of `nsh/device`, a `TextView`'s
    /// links), in order: recorded, never opened, and reported opened to
    /// the app.
    pub fn opened_urls(&self) -> Result<Vec<String>, JsError> {
        self.with(|app| app.opened_urls())
    }

    /// The requests the app made, in order.
    pub fn requests(&self) -> Result<Vec<StubRequest>, String> {
        let requests = self
            .requests
            .as_ref()
            .ok_or_else(|| headless_only("`requests()`"))?;
        Ok(requests.requests().iter().map(StubRequest::from).collect())
    }

    /// A picture of the app: PNG bytes on graphical targets, UTF-8 Cell JSON
    /// on `--target tui` (`nsh-tui-cells`, version 1), also saved at `path`
    /// (relative to the current directory, on this machine) when given: a
    /// real platform's (`nsh test --target`), which draws the app; a
    /// headless run draws nothing.
    pub async fn screenshot(this: Instance<Self>, path: Option<String>) -> Result<Vec<u8>, String> {
        let app = this.with(|a| a.steps.app.clone());
        let bytes = on_app(&app, |a| a.screenshot()).await?;
        if let Some(path) = path {
            save_screenshot(path, bytes.clone()).await?;
        }
        Ok(bytes)
    }

    /// Makes the viewport `width` × `height` points (a rotation, a resized
    /// window) and resolves once the app laid itself out again.
    pub async fn set_viewport(
        this: Instance<Self>,
        width: f64,
        height: f64,
    ) -> Result<(), JsError> {
        let size = nsh_core::Size::new(Points(width as f32), Points(height as f32));
        step(&this, move |app| app.set_viewport(size)).await
    }

    /// Switches the system's appearance to `scheme`, as the user does.
    pub async fn set_color_scheme(
        this: Instance<Self>,
        scheme: ColorScheme,
    ) -> Result<(), JsError> {
        step(&this, move |app| app.set_color_scheme(scheme.into())).await
    }

    /// The system hands the app `url`, a link that opens it, as when the
    /// user opens one while the app runs: its `UrlScheme.on("open")`
    /// listener gets it when the app claims its scheme (`nsh.json`
    /// `schemes`; others are dropped, as on a device). Then waits
    /// until the app is quiet. Headless only.
    pub async fn open_with_url(this: Instance<Self>, url: String) -> Result<(), JsError> {
        step(&this, move |app| app.open_with_url(&url)).await
    }

    /// The images whose source is `url` fail to load from now on, those
    /// loading now included: each reports the failure as on a device
    /// (`onError`), so a test checks what the app shows instead (an
    /// avatar's initials, a placeholder). `url` is matched whole and `*`
    /// in it matches anything (`"https://cdn.example.com/avatars/*"`), as
    /// `open`'s `network` routes are; a bundled image's is
    /// `asset:/<path>`. Then waits until the app is quiet. Headless only.
    pub async fn fail_images(this: Instance<Self>, url: String) -> Result<(), JsError> {
        step(&this, move |app| app.fail_images(&url)).await
    }

    /// The URLs the app opens that match `url` fail to open from now on:
    /// `openUrl` resolves `{ opened: false }`, as on a device with no app
    /// for the URL, so a test checks what the app shows then. `url` is
    /// matched whole and `*` in it matches anything
    /// (`"https://example.com/*"`), as `open`'s `network` routes are. They
    /// are still listed by `openedUrls`. Then waits until the app is
    /// quiet. Headless only.
    pub async fn fail_open_urls(this: Instance<Self>, url: String) -> Result<(), JsError> {
        step(&this, move |app| app.fail_open_urls(&url)).await
    }

    /// Moves the app to `state`, as the system does when the user leaves it
    /// (`"background"`), switches to another app or window (`"inactive"`)
    /// and comes back (`"active"`); `lifecycle()` follows. Headless only.
    pub async fn set_lifecycle(this: Instance<Self>, state: Lifecycle) -> Result<(), JsError> {
        step(&this, move |app| app.set_lifecycle(state.into())).await
    }

    /// Wakes the system from sleep, as when the user opens a laptop's lid:
    /// `wakeCount()` counts one more, and `lifecycle()` stays as it was.
    /// Headless only.
    pub async fn wake(this: Instance<Self>) -> Result<(), JsError> {
        step(&this, |app| app.wake()).await
    }

    /// Moves the device to the network `state` names
    /// (`{ kind: "none" }` offline, `{ kind: "cellular", expensive: true }`,
    /// `{ cellularData: "restricted" }`), as the system reports when the
    /// route or the user's settings change; `network()` follows, with what
    /// it does not name as it was. A headless app starts with the kind
    /// `"unknown"`, which counts as online. It moves no request: routes
    /// (`open`'s `network`) still answer. Headless only.
    pub async fn set_network_state(
        this: Instance<Self>,
        state: NetworkStateOptions,
    ) -> Result<(), JsError> {
        step(&this, move |app| app.set_network_state(state)).await
    }

    /// Gives the user the locale settings `settings` names
    /// (`{ hourCycle: "h23", timeZone: "Asia/Tokyo" }`), as the system does
    /// when the user changes them or travels; `localeSettings()` follows,
    /// with the others as they were. A time zone names the zone: local
    /// times stay the machine's. Headless only.
    pub async fn set_locale_settings(
        this: Instance<Self>,
        settings: LocaleSettingsOptions,
    ) -> Result<(), JsError> {
        settings.pins("setLocaleSettings").map_err(JsError::Range)?;
        step(&this, move |app| app.set_locale_settings(settings)).await
    }

    /// Makes `regions` the ones the device reserves (`[]`: none), as the
    /// system reports when a display folds or unfolds: each a `kind` and
    /// its `bounds` in points, as `open`'s `reservedRegions`; the ones
    /// before are replaced, and `reservedRegions()` follows. Headless only.
    pub async fn set_reserved_regions(
        this: Instance<Self>,
        regions: Vec<nsh_core::platform::ReservedRegion>,
    ) -> Result<(), JsError> {
        step(&this, move |app| app.set_reserved_regions(regions)).await
    }

    /// Makes the software keyboard over the viewport `height` points tall,
    /// or puts it away with `0`, as a phone does while an input takes the
    /// focus: `keyboardFrame()`, `env(keyboard-inset-height)` and the
    /// overlays that stay clear of it follow. As with `keyboardHeight`, a
    /// positive height makes text steps use the software keyboard while
    /// `keyboard.press` still sends hardware keys. Headless only: on a device the
    /// keyboard is the system's own. Rejects a negative or a non-finite
    /// height.
    pub async fn set_keyboard_height(this: Instance<Self>, height: f64) -> Result<(), JsError> {
        if !(height.is_finite() && height >= 0.0) {
            return Err(JsError::Range(format!(
                "setKeyboardHeight: height must be a number of points, 0 or more, got {height}"
            )));
        }
        let height = Points(height as f32);
        step(&this, move |app| app.set_keyboard_height(height)).await
    }

    /// The text on the clipboard now, `null` when it holds none.
    pub fn clipboard(&self) -> Result<Option<String>, JsError> {
        self.with(|app| app.clipboard())
    }

    /// The item on the clipboard now, `{ text, html? }` (`Clipboard.write`;
    /// text alone has no `html`), `null` when it holds none.
    pub fn clipboard_item(&self) -> Result<Option<ClipboardItem>, JsError> {
        self.with(|app| app.clipboard_item())
    }

    /// `f` with the app as it is now (the batches that came applied); a
    /// failure has the `code` it says ([`step_error`]).
    fn with<R>(&self, f: impl FnOnce(&mut dyn Driver) -> Result<R, String>) -> Result<R, JsError> {
        let mut app = self.steps.app.lock().unwrap_or_else(|e| e.into_inner());
        let Some(app) = app.as_deref_mut() else {
            return Err(JsError::Error(CLOSED.to_owned()));
        };
        f(app).map_err(step_error)
    }
}

/// Runs the step `f` of the app `this` on a blocking thread, then answers
/// the dialogs it showed: with the test's handler (JS, on this thread),
/// else as [`default_answer`] says.
async fn step(
    this: &Instance<App>,
    f: impl FnOnce(&mut dyn Driver) -> Result<(), String> + Send + 'static,
) -> Result<(), JsError> {
    this.with(|a| a.steps.clone()).run(f).await
}

/// A step's failure as JS gets it: an `Error` with the `code` its message
/// says ([`failure::code_of`]), which tests match instead of the message.
fn step_error(message: String) -> JsError {
    match failure::code_of(&message) {
        Some(code) => JsError::Error(message).with_code(code),
        None => JsError::Error(message),
    }
}

impl Steps {
    /// Runs the step `f` on a blocking thread, then answers the dialogs it
    /// showed ([`step`]); a failure has the `code` it says ([`step_error`]).
    async fn run(
        &self,
        f: impl FnOnce(&mut dyn Driver) -> Result<(), String> + Send + 'static,
    ) -> Result<(), JsError> {
        self.run_step(f).await.map_err(step_error)
    }

    async fn run_step(
        &self,
        f: impl FnOnce(&mut dyn Driver) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        let Steps {
            app,
            server,
            dialog,
            pick,
        } = self;
        serve(server.as_deref(), on_app(app, f)).await??;
        loop {
            let pending = on_app(app, |a| Ok(a.pending_dialog())).await?;
            let Some(shown) = pending else {
                let asked = on_app(app, |a| Ok(a.pending_pick())).await?;
                let Some(asked) = asked else {
                    return Ok(());
                };
                let handler = pick.borrow().clone();
                let files = match handler {
                    Some(handler) => handler
                        .call_async(PickRequest::from(&asked))
                        .await?
                        .0
                        .unwrap_or_default()
                        .into_iter()
                        .map(PickFile::into_picked)
                        .collect(),
                    None => Vec::new(),
                };
                serve(
                    server.as_deref(),
                    on_app(app, move |a| a.answer_pick(files)),
                )
                .await??;
                continue;
            };
            let handler = dialog.borrow().clone();
            let answer = match handler {
                Some(handler) => match handler.call_async((&shown).into()).await?.0 {
                    Some(text) => headless::DialogAnswer::Press(text),
                    None => headless::DialogAnswer::Dismiss,
                },
                None => default_answer(&shown)?,
            };
            serve(
                server.as_deref(),
                on_app(app, move |a| a.answer_dialog(answer)),
            )
            .await??;
        }
    }
}

/// Saves a screenshot's `bytes` at `path`, on a blocking thread.
async fn save_screenshot(path: String, bytes: Vec<u8>) -> Result<(), String> {
    blocking(move || std::fs::write(&path, bytes).map_err(|e| format!("screenshot({path:?}): {e}")))
        .await
        .map_err(|e| e.to_string())?
}

/// `f` with the app `app`, on a blocking thread.
async fn on_app<R: Send + 'static>(
    app: &OpenApp,
    f: impl FnOnce(&mut dyn Driver) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let app = app.clone();
    blocking(move || {
        let mut app = app.lock().unwrap_or_else(|e| e.into_inner());
        f(app.as_deref_mut().ok_or(CLOSED)?)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What a test expects of a value (`expect`); each check throws when it
/// does not hold. Values are compared as Jest compares them, as JS made
/// them ([`crate::values`]).
#[class]
pub struct Expectation {
    /// The value `expect` was given (a function or a promise too).
    value: Kept,
    /// The function `expect` was given, for `toThrow`, `rejects` and
    /// `resolves`; with `promise`, the stand-in of the promise it was given.
    run: Option<Callback<(), Kept>>,
    /// `expect` was given a promise.
    promise: bool,
    not: bool,
    /// Matcher prefix (`""` or `"resolves."`) for structured failure reporting.
    prefix: &'static str,
}

/// What a matcher shows of the value it expected: the value as
/// [`values::show`] writes it, a note after it (why `toBe` failed when
/// the values are equal but not the same), and the first mismatching
/// JSONPath-like path (`$.items[2].price`) for deep matchers.
struct Want {
    shown: String,
    note: &'static str,
    path: Option<String>,
}

#[class]
impl Expectation {
    /// The opposite checks: `expect(texts).not.toContain("Error")`.
    #[getter]
    pub fn not(&self) -> Expectation {
        Expectation {
            value: self.value.clone(),
            run: self.run.clone(),
            promise: self.promise,
            not: !self.not,
            prefix: self.prefix,
        }
    }

    /// The checks of what the promise rejects with (given a function, the
    /// promise it returns):
    /// `await expect(app.press("Pay")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" })`.
    #[getter]
    pub fn rejects(&self) -> Result<Rejection, String> {
        let run = self.run.clone().ok_or(
            "`rejects` checks a promise, or a function returning one: `expect(promise).rejects`",
        )?;
        Ok(Rejection {
            run,
            promise: self.promise,
            not: self.not,
        })
    }

    /// The checks of what the promise resolves to (given a function, the
    /// promise it returns): `await expect(load()).resolves.toEqual({ ok: true })`.
    #[getter]
    pub fn resolves(&self) -> Result<Resolution, String> {
        let run = self.run.clone().ok_or(
            "`resolves` checks a promise, or a function returning one: `expect(promise).resolves`",
        )?;
        Ok(Resolution {
            run,
            promise: self.promise,
            not: self.not,
        })
    }

    /// The value (a string) matches `pattern`, as Jest's `toMatch`: contains
    /// it (a string), or matches it (a `RegExp`, run by the JS engine as
    /// `text.search(pattern)` runs it).
    pub fn to_match(&self, pattern: Pattern) -> Check {
        self.verdict("toMatch", "to match", move |host, value| {
            let holds = match value.as_string() {
                Some(text) => pattern.matches(host, &text)?,
                None => false,
            };
            Ok((
                holds,
                Some(Want {
                    shown: pattern.describe(),
                    note: "",
                    path: None,
                }),
            ))
        })
    }

    /// The value has a `length` of `length`: a string (UTF-16 units, as JS
    /// counts them), an array, a typed array, or any object with a numeric
    /// `length`.
    pub fn to_have_length(&self, length: f64) -> Check {
        self.verdict("toHaveLength", "to have length", move |_, value| {
            let len = match value.kind() {
                JsKind::String => value.as_string().map(|s| s.encode_utf16().count() as f64),
                JsKind::Array | JsKind::Function | JsKind::Object => {
                    value.field("length").map_err(|e| e.0)?.get().as_number()
                }
                _ => None,
            };
            Ok((
                len == Some(length),
                Some(Want {
                    shown: values::number(length),
                    note: "",
                    path: None,
                }),
            ))
        })
    }

    /// The value is `null` (`toBeUndefined` checks for `undefined`).
    pub fn to_be_null(&self) -> Check {
        self.verdict("toBeNull", "to be null", |_, value| {
            Ok((value.kind() == JsKind::Null, None))
        })
    }

    /// The value is `undefined`.
    pub fn to_be_undefined(&self) -> Check {
        self.verdict("toBeUndefined", "to be undefined", |_, value| {
            Ok((value.kind() == JsKind::Undefined, None))
        })
    }

    /// The value is defined: anything but `undefined`, `null` included.
    pub fn to_be_defined(&self) -> Check {
        self.verdict("toBeDefined", "to be defined", |_, value| {
            Ok((value.kind() != JsKind::Undefined, None))
        })
    }

    /// The value is `NaN`.
    #[allow(non_snake_case)]
    pub fn to_be_NaN(&self) -> Check {
        self.verdict("toBeNaN", "to be NaN", |_, value| {
            Ok((value.as_number().is_some_and(f64::is_nan), None))
        })
    }

    /// The value (a number) is more than `n`.
    pub fn to_be_greater_than(&self, n: f64) -> Check {
        self.compare(n, "toBeGreaterThan", "to be greater than", move |a| a > n)
    }

    /// The value (a number) is `n` or more.
    pub fn to_be_greater_than_or_equal(&self, n: f64) -> Check {
        self.compare(
            n,
            "toBeGreaterThanOrEqual",
            "to be greater than or equal to",
            move |a| a >= n,
        )
    }

    /// The value (a number) is less than `n`.
    pub fn to_be_less_than(&self, n: f64) -> Check {
        self.compare(n, "toBeLessThan", "to be less than", move |a| a < n)
    }

    /// The value (a number) is `n` or less.
    pub fn to_be_less_than_or_equal(&self, n: f64) -> Check {
        self.compare(
            n,
            "toBeLessThanOrEqual",
            "to be less than or equal to",
            move |a| a <= n,
        )
    }

    /// The value (a number) is close to `n` within `numDigits` decimal digits
    /// (2 by default: `|actual - n| < 10^(-numDigits) / 2`).
    pub fn to_be_close_to(&self, n: f64, num_digits: Option<f64>) -> Check {
        let digits = num_digits.unwrap_or(2.0);
        self.verdict("toBeCloseTo", "to be close to", move |_, value| {
            let holds = value.as_number().is_some_and(|actual| {
                if actual.is_infinite() && n.is_infinite() {
                    actual.is_sign_positive() == n.is_sign_positive()
                } else {
                    (actual - n).abs() < 10_f64.powf(-digits) / 2.0
                }
            });
            Ok((
                holds,
                Some(Want {
                    shown: format!(
                        "{} (within {} digits)",
                        values::number(n),
                        values::number(digits)
                    ),
                    note: "",
                    path: None,
                }),
            ))
        })
    }

    /// The function throws; given `expected`, an error that matches it: a
    /// message containing a string or matching a `RegExp` (run by the JS
    /// engine), an error class (the error's `name` is the class's,
    /// `TypeError`; `Error` matches every error), or an error with the same
    /// message.
    pub fn to_throw(&self, expected: Option<ErrorMatch>) -> Result<Check, String> {
        let run = match &self.run {
            Some(run) if !self.promise => run,
            Some(_) => {
                return Err("`toThrow` checks a function; what a promise rejects with: \
                     `await expect(promise).rejects.toThrow()`"
                    .into());
            }
            None => {
                return Err(
                    "`toThrow` checks a function: `expect(() => parse(text)).toThrow()`".into(),
                );
            }
        };
        let error = run.call_traced(()).err();
        let not = self.not;
        Ok(Check::new(move |host| {
            thrown(
                host,
                error.as_ref(),
                expected.as_ref(),
                not,
                ThrowSource::Sync,
            )
        }))
    }

    fn compare(
        &self,
        n: f64,
        matcher: &'static str,
        what: &'static str,
        holds: impl Fn(f64) -> bool + 'static,
    ) -> Check {
        self.verdict(matcher, what, move |_, value| {
            let holds = value.kind() == JsKind::Number && value.as_number().is_some_and(holds);
            Ok((
                holds,
                Some(Want {
                    shown: values::number(n),
                    note: "",
                    path: None,
                }),
            ))
        })
    }

    /// The value is `expected`, as `Object.is` says (Jest's `toBe`): the
    /// same primitive (`NaN` is `NaN`, `0` is not `-0`), or the same object.
    pub fn to_be(&self, expected: Kept) -> Check {
        let not = self.not;
        self.verdict("toBe", "to be", move |host, value| {
            let expected = expected.get(host)?;
            let expected = expected.get();
            let same = value.same_value(expected);
            // Describing the operands reads their members, getters included:
            // only a failing check does it (#6673).
            if same != not {
                return Ok((same, None));
            }
            if same {
                return Ok((
                    true,
                    Some(Want {
                        shown: values::show(expected),
                        note: "",
                        path: None,
                    }),
                ));
            }
            let note = if values::equals(value, expected).map_err(|e| e.0)? {
                " (an equal value, not the same one: `toEqual` compares members)"
            } else {
                ""
            };
            Ok((
                false,
                Some(Want {
                    shown: values::show(expected),
                    note,
                    path: None,
                }),
            ))
        })
    }

    /// The value equals `expected` as Jest's `toEqual` says, member by
    /// member: own enumerable properties (an `undefined` one is as one
    /// missing), arrays item by item, dates by their time, regular
    /// expressions by source and flags, maps and sets by their entries,
    /// `ArrayBuffer`s and typed arrays by their bytes, errors by name and
    /// message; `NaN` equals `NaN`; classes are not compared.
    pub fn to_equal(&self, expected: Kept) -> Check {
        self.verdict("toEqual", "to equal", move |host, value| {
            let expected = expected.get(host)?;
            let mismatch = values::first_mismatch(value, expected.get()).map_err(|e| e.0)?;
            Ok((
                mismatch.is_none(),
                Some(Want {
                    shown: values::show(expected.get()),
                    note: "",
                    path: mismatch,
                }),
            ))
        })
    }

    /// The value has every property of `subset`, each equal to it (as
    /// `toEqual` says) and an object matching it in turn, as Jest's
    /// `toMatchObject`; other properties are not looked at (arrays match
    /// item by item, all of them):
    /// `expect(app.dialogs()[0]).toMatchObject({ title: "Delete?" })`.
    pub fn to_match_object(&self, subset: Kept) -> Check {
        self.verdict("toMatchObject", "to match object", move |host, value| {
            let subset = subset.get(host)?;
            subset_of(subset.get())?;
            let mismatch = values::first_subset_mismatch(value, subset.get()).map_err(|e| e.0)?;
            Ok((
                mismatch.is_none(),
                Some(Want {
                    shown: values::show(subset.get()),
                    note: "",
                    path: mismatch,
                }),
            ))
        })
    }

    /// The value (an array, a `Set`, a typed array or any other iterable)
    /// holds `item`, as `===` says (Jest's `toContain`); or (a string)
    /// contains it.
    pub fn to_contain(&self, item: Kept) -> Check {
        self.verdict("toContain", "to contain", move |host, value| {
            let item = item.get(host)?;
            let holds = match (value.as_string(), item.get().as_string()) {
                (Some(text), Some(part)) => text.contains(&part),
                (Some(_), None) => false,
                (None, _) => items(value)?
                    .iter()
                    .any(|i| values::strict_equal(i.get(), item.get())),
            };
            Ok((
                holds,
                Some(Want {
                    shown: values::show(item.get()),
                    note: "",
                    path: None,
                }),
            ))
        })
    }

    /// The value (an array, a `Set`, a typed array or any other iterable)
    /// holds an item equal to `item`, as `toEqual` says (Jest's
    /// `toContainEqual`).
    pub fn to_contain_equal(&self, item: Kept) -> Check {
        self.verdict("toContainEqual", "to contain equal", move |host, value| {
            let item = item.get(host)?;
            let mut holds = false;
            for i in items(value)? {
                if values::equals(i.get(), item.get()).map_err(|e| e.0)? {
                    holds = true;
                    break;
                }
            }
            Ok((
                holds,
                Some(Want {
                    shown: values::show(item.get()),
                    note: "",
                    path: None,
                }),
            ))
        })
    }

    /// The value is truthy, as JS sees it.
    pub fn to_be_truthy(&self) -> Check {
        self.verdict("toBeTruthy", "to be truthy", |_, value| {
            Ok((values::truthy(value), None))
        })
    }

    /// The value is falsy, as JS sees it.
    pub fn to_be_falsy(&self) -> Check {
        self.verdict("toBeFalsy", "to be falsy", |_, value| {
            Ok((!values::truthy(value), None))
        })
    }

    /// The check `holds` makes of the value, made as it goes back to JS:
    /// whether it holds, and what it expected, shown (`None`: nothing).
    fn verdict(
        &self,
        matcher: &'static str,
        what: &'static str,
        holds: impl FnOnce(&dyn JsHost, JsIn<'_>) -> Result<(bool, Option<Want>), String> + 'static,
    ) -> Check {
        let (value, not, prefix) = (self.value.clone(), self.not, self.prefix);
        let hint = match (&self.run, self.promise) {
            (_, true) => {
                "; `expect` was given a promise: check what it settles to with `resolves` or `rejects`"
            }
            (Some(_), false) => {
                "; `expect` was given a function: call it, or check what it throws with `toThrow`"
            }
            (None, false) => "",
        };
        Check::new(move |host| {
            let value = value.get(host)?;
            let (holds, wanted) = holds(host, value.get())?;
            if holds != not {
                return Ok(());
            }
            let not_word = if not { "not " } else { "" };
            let matcher_name = if not {
                format!("{prefix}not.{matcher}")
            } else {
                format!("{prefix}{matcher}")
            };
            let shown = values::show(value.get());
            let limit = crate::failure::SCREEN_TEXT_LIMIT;
            let (message, actual, expected, path) = match wanted {
                Some(Want {
                    shown: expected,
                    note,
                    path,
                }) => {
                    let (shown, expected) = values::show_pair(&shown, &expected, limit);
                    let message =
                        format!("expected {shown} {not_word}{what} {expected}{note}{hint}");
                    (
                        message,
                        Some(shown),
                        Some(expected),
                        if not { None } else { path },
                    )
                }
                None => {
                    let shown = values::shorten(&shown, limit);
                    let message = format!("expected {shown} {not_word}{what}{hint}");
                    (message, Some(shown), None, None)
                }
            };
            crate::run::record_assertion(crate::run::AssertionDetail {
                message: message.clone(),
                matcher: matcher_name,
                expected,
                actual,
                path,
            });
            Err(message)
        })
    }
}

/// The items of `value` to look in (`toContain`): what it yields as an
/// iterable (an array's items, a `Set`'s values); none when it is not one.
fn items<'a>(value: JsIn<'a>) -> Result<Vec<JsOwned<'a>>, String> {
    Ok(value.iterate().map_err(|e| e.0)?.unwrap_or_default())
}

/// What a promise rejects with ([`Expectation::rejects`]).
#[class]
pub struct Rejection {
    /// The promise's stand-in, or the function returning it.
    run: Callback<(), Kept>,
    promise: bool,
    not: bool,
}

#[class]
impl Rejection {
    /// The opposite checks: `await expect(save()).rejects.not.toThrow(TypeError)`.
    #[getter]
    pub fn not(&self) -> Rejection {
        Rejection {
            run: self.run.clone(),
            promise: self.promise,
            not: !self.not,
        }
    }

    /// The promise rejects; given `expected`, with an error that matches it,
    /// as `toThrow` says.
    pub async fn to_throw(
        this: Instance<Self>,
        expected: Option<ErrorMatch>,
    ) -> Result<Check, String> {
        let (run, promise, not) = this.with(|r| (r.run.clone(), r.promise, r.not));
        let error = run.call_async_traced(()).await.err();
        Ok(Check::new(move |host| {
            thrown(
                host,
                error.as_ref(),
                expected.as_ref(),
                not,
                ThrowSource::Rejects { promise },
            )
        }))
    }

    /// The promise rejects with a value that matches `subset` as
    /// `toMatchObject` says: an error's own properties (its `code`, ...)
    /// with its `name` and `message`. Codes, unlike messages, stay as they
    /// are: `await expect(app.back()).rejects.toMatchObject({ code: "ERR_NSH_TEST_NO_BACK" })`.
    pub async fn to_match_object(this: Instance<Self>, subset: Kept) -> Result<Check, String> {
        let (run, promise, not) = this.with(|r| (r.run.clone(), r.promise, r.not));
        let error = run
            .call_async_traced(())
            .await
            .err()
            .map(|e| error_json(&e));
        Ok(Check::new(move |host| {
            let subset = subset.get(host)?;
            subset_of(subset.get())?;
            let error = match &error {
                Some(json) => Some(JsOwned::new(host, host.json(json).map_err(|e| e.0)?)),
                None => None,
            };
            let mismatch = match &error {
                Some(error) => {
                    let mismatch = values::first_subset_mismatch(error.get(), subset.get())
                        .map_err(|e| e.0)?;
                    if mismatch.is_none() != not {
                        return Ok(());
                    }
                    mismatch
                }
                // A resolved promise always fails `.rejects`, even with `.not`.
                None => None,
            };
            let not_ = if not { "not " } else { "" };
            let subject = subject(promise);
            let limit = crate::failure::SCREEN_TEXT_LIMIT;
            let subset = values::show(subset.get());
            let (message, expected, actual, path) = match error {
                Some(error) => {
                    let rejected = values::show(error.get());
                    let (subset, rejected) = values::show_pair(&subset, &rejected, limit);
                    let message = format!(
                        "expected {subject} {not_}to reject with a value matching {subset}; it rejected with {rejected}"
                    );
                    (
                        message,
                        Some(subset),
                        Some(rejected),
                        if not { None } else { mismatch },
                    )
                }
                None => {
                    let subset = values::shorten(&subset, limit);
                    let message = format!(
                        "expected {subject} to reject with a value {not_}matching {subset}; it resolved"
                    );
                    (message, Some(subset), None, None)
                }
            };
            crate::run::record_assertion(crate::run::AssertionDetail {
                message: message.clone(),
                matcher: if not {
                    "rejects.not.toMatchObject".into()
                } else {
                    "rejects.toMatchObject".into()
                },
                expected,
                actual,
                path,
            });
            Err(message)
        }))
    }
}

/// What a promise resolves to ([`Expectation::resolves`]).
#[class]
pub struct Resolution {
    /// The promise's stand-in, or the function returning it.
    run: Callback<(), Kept>,
    promise: bool,
    not: bool,
}

#[class]
impl Resolution {
    /// The opposite checks: `await expect(load()).resolves.not.toBe(null)`.
    #[getter]
    pub fn not(&self) -> Resolution {
        Resolution {
            run: self.run.clone(),
            promise: self.promise,
            not: !self.not,
        }
    }

    /// The promise resolves to `expected`, as `toBe` says.
    pub async fn to_be(this: Instance<Self>, expected: Kept) -> Result<Check, String> {
        Ok(resolved(this).await?.to_be(expected))
    }

    /// The promise resolves to a value equal to `expected`, as `toEqual`
    /// says.
    pub async fn to_equal(this: Instance<Self>, expected: Kept) -> Result<Check, String> {
        Ok(resolved(this).await?.to_equal(expected))
    }

    /// The promise resolves to a value that matches `subset`, as
    /// `toMatchObject` says.
    pub async fn to_match_object(this: Instance<Self>, subset: Kept) -> Result<Check, String> {
        Ok(resolved(this).await?.to_match_object(subset))
    }
}

/// The value the promise of `this` resolves to, to check; an error when it
/// rejects.
async fn resolved(this: Instance<Resolution>) -> Result<Expectation, String> {
    let (run, promise, not) = this.with(|r| (r.run.clone(), r.promise, r.not));
    match run.call_async_traced(()).await {
        Ok(value) => Ok(Expectation {
            value,
            run: None,
            promise: false,
            not,
            prefix: "resolves.",
        }),
        Err(error) => Err(format!(
            "expected {} to resolve; it rejected with {}",
            subject(promise),
            values::shorten(
                &format!("{:?}", error.message),
                crate::failure::SCREEN_TEXT_LIMIT
            )
        )),
    }
}

/// What failure messages call what `expect` was given.
fn subject(promise: bool) -> &'static str {
    if promise {
        "the promise"
    } else {
        "the function"
    }
}

/// `subset` as `toMatchObject` takes it: an object (or an array).
fn subset_of(subset: JsIn<'_>) -> Result<(), String> {
    match subset.class() {
        Some(class) if class != JsClass::Function => Ok(()),
        _ => Err(format!(
            "`toMatchObject` takes an object of the properties to match, not {}",
            values::shorten(&values::show(subset), crate::failure::SCREEN_TEXT_LIMIT)
        )),
    }
}

/// What JS threw, as checks see it: the value thrown as JSON
/// ([`Exception::thrown`]), else (an error Rust made) its message.
fn error_json(error: &Exception) -> JsonValue {
    error
        .thrown
        .clone()
        .unwrap_or_else(|| serde_json::json!({ "name": "Error", "message": error.message }))
}

/// Whether [`thrown`] checks a sync function (`toThrow`) or a promise
/// rejection (`rejects.toThrow`, where a resolved promise always fails even
/// with `.not`).
#[derive(Clone, Copy)]
enum ThrowSource {
    Sync,
    Rejects { promise: bool },
}

/// Checks what a function threw or a promise rejected with (`error`;
/// `None`: nothing) against `expected`.
fn thrown(
    host: &dyn JsHost,
    error: Option<&Exception>,
    expected: Option<&ErrorMatch>,
    not: bool,
    source: ThrowSource,
) -> Result<(), String> {
    let require_error = matches!(source, ThrowSource::Rejects { .. });
    if let Some(error) = error {
        let holds = match expected {
            Some(expected) => expected.matches(host, error)?,
            None => true,
        };
        if holds != not {
            return Ok(());
        }
    } else if !require_error && not {
        return Ok(());
    }
    let (subject, what, matcher) = match source {
        ThrowSource::Sync => (
            "the function",
            "to throw",
            if not { "not.toThrow" } else { "toThrow" },
        ),
        ThrowSource::Rejects { promise } => (
            subject(promise),
            "to reject",
            if not {
                "rejects.not.toThrow"
            } else {
                "rejects.toThrow"
            },
        ),
    };
    let expected_desc = expected.map(ErrorMatch::describe);
    let wanted = expected_desc
        .as_deref()
        .map_or(String::new(), |e| format!(" {e}"));
    let actual_desc = error.map(describe_error);
    let message = match (&actual_desc, require_error) {
        (Some(actual), _) => {
            let not_ = if not { "not " } else { "" };
            format!("expected {subject} {not_}{what}{wanted}; it threw {actual}")
        }
        (None, false) => format!("expected {subject} {what}{wanted}; it did not"),
        (None, true) => {
            let detail = match (not, expected_desc.as_deref()) {
                (false, Some(e)) => format!(" {e}"),
                (true, Some(e)) => format!(" (not {e})"),
                (_, None) => String::new(),
            };
            format!("expected {subject} {what}{detail}; it resolved")
        }
    };
    crate::run::record_assertion(crate::run::AssertionDetail {
        message: message.clone(),
        matcher: matcher.to_owned(),
        expected: expected_desc,
        actual: actual_desc,
        path: None,
    });
    Err(message)
}

/// `error` as failure messages say it: its class, message and `code`
/// (`TypeError "not a number"`, `Error "denied" (code "ERR_ACCESS_DENIED")`).
fn describe_error(error: &Exception) -> String {
    let json = error_json(error);
    let field = |key: &str| json.get(key).and_then(JsonValue::as_str);
    let mut text = match field("name") {
        Some(name) => format!("{name} {:?}", error.message),
        None => format!("{:?}", error.message),
    };
    if let Some(code) = field("code") {
        text.push_str(&format!(" (code {code:?})"));
    }
    values::shorten(&text, crate::failure::SCREEN_TEXT_LIMIT)
}

/// What `expect` checks: a value, kept as JS made it; a function (for
/// `toThrow`, `rejects`, `resolves`) or a promise (`rejects`, `resolves`)
/// is one too.
pub struct Subject {
    value: Kept,
    /// A function's, or a promise's stand-in that answers what it settles
    /// to ([`Callback::settling`]).
    run: Option<Callback<(), Kept>>,
    /// The value is a promise.
    promise: bool,
}

impl Arg for Subject {
    fn ts_type(_types: &mut TsTypes) -> String {
        "unknown".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let (run, promise) = match value.kind() {
            JsKind::Function => (Some(<Callback<(), Kept> as Arg>::from_js(value)?), false),
            JsKind::Object if is_thenable(value) => {
                let run = Callback::settling(value)
                    .ok_or_else(|| value.expected("a value, a function or a promise"))?;
                (Some(run), true)
            }
            _ => (None, false),
        };
        Ok(Subject {
            value: <Kept as JsValue>::from_js(value)?,
            run,
            promise,
        })
    }
}

/// Whether `value` is a promise (has a `then` method).
fn is_thenable(value: JsIn<'_>) -> bool {
    value
        .field("then")
        .is_ok_and(|then| then.get().kind() == JsKind::Function)
}

/// What error a check wants (`toThrow`): its message containing a string
/// or matching a `RegExp`, an error class, or an error with the same
/// message.
pub enum ErrorMatch {
    /// The message matches this.
    Message(Pattern),
    /// The error's `name` is this class's (`TypeError`); `Error` matches
    /// every error.
    Class(String),
    /// The message is this one (an error given).
    Error(String),
}

impl ErrorMatch {
    fn matches(&self, host: &dyn JsHost, error: &Exception) -> Result<bool, String> {
        Ok(match self {
            ErrorMatch::Message(pattern) => pattern.matches(host, &error.message)?,
            ErrorMatch::Error(message) => error.message == *message,
            ErrorMatch::Class(class) => is_of_class(error, class),
        })
    }

    fn describe(&self) -> String {
        let text = match self {
            ErrorMatch::Message(pattern) => pattern.describe(),
            ErrorMatch::Class(class) => class.clone(),
            ErrorMatch::Error(message) => format!("an error {}", JsonValue::from(message.as_str())),
        };
        values::shorten(&text, crate::failure::SCREEN_TEXT_LIMIT)
    }
}

impl JsValue for ErrorMatch {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string | RegExp | (abstract new (...args: any[]) => Error) | Error".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let text = |key: &str| value.field(key).ok().and_then(|v| v.get().as_string());
        if value.kind() == JsKind::Function {
            return text("name")
                .filter(|name| !name.is_empty())
                .map(ErrorMatch::Class)
                .ok_or_else(|| value.expected("a named error class"));
        }
        if value.kind() == JsKind::Object
            && value.class() != Some(JsClass::RegExp)
            && let Some(message) = text("message")
        {
            return Ok(ErrorMatch::Error(message));
        }
        <Pattern as JsValue>::from_js(value)
            .map(ErrorMatch::Message)
            .map_err(|_| value.expected("a string, a RegExp, an error class or an error"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.new_string(&self.describe())?))
    }
}

/// Whether `error` is of error class `class` (`TypeError`): its `name` is
/// the class's, and every error (a value with a `name` and a `message`) is
/// an `Error`.
fn is_of_class(error: &Exception, class: &str) -> bool {
    let json = error_json(error);
    let field = |key: &str| json.get(key).and_then(JsonValue::as_str);
    match (field("name"), field("message")) {
        (Some(name), Some(_)) => name == class || class == "Error",
        (Some(name), None) => name == class,
        _ => false,
    }
}

/// A text a check wants: contained (a string), or matched (a `RegExp`,
/// which the JS engine runs).
pub enum Pattern {
    /// Contains this.
    Contains(String),
    /// Matches this `RegExp`, written as it reads (`/a+/i`).
    RegExp(Kept, String),
}

impl Pattern {
    /// Whether `text` contains or matches it (`text.search(re)` finds it:
    /// `lastIndex` and the `g` flag do not matter).
    fn matches(&self, host: &dyn JsHost, text: &str) -> Result<bool, String> {
        match self {
            Pattern::Contains(part) => Ok(text.contains(part.as_str())),
            Pattern::RegExp(re, _) => {
                let re = re.get(host)?;
                let text = JsOwned::new(host, host.new_string(text).map_err(|e| e.0)?);
                let at = text.get().invoke("search", &[re.get()]).map_err(|e| e.0)?;
                Ok(at.get().as_number().is_some_and(|at| at >= 0.0))
            }
        }
    }

    /// As failure messages show it: a string quoted, a `RegExp` as it reads.
    /// The caller bounds it, keeping the whole pattern for comparisons.
    fn describe(&self) -> String {
        match self {
            Pattern::Contains(part) => JsonValue::String(part.clone()).to_string(),
            Pattern::RegExp(_, source) => source.clone(),
        }
    }
}

impl JsValue for Pattern {
    fn ts_type(_types: &mut TsTypes) -> String {
        "string | RegExp".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(text) = value.as_string() {
            return Ok(Pattern::Contains(text));
        }
        if value.class() != Some(JsClass::RegExp) {
            return Err(value.expected("a string or a RegExp"));
        }
        let field = |name: &str| value.field(name).ok().and_then(|v| v.get().as_string());
        let written = format!(
            "/{}/{}",
            field("source").unwrap_or_default(),
            field("flags").unwrap_or_default()
        );
        Ok(Pattern::RegExp(<Kept as JsValue>::from_js(value)?, written))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            Pattern::Contains(part) => Ok(JsOwned::new(host, host.new_string(part)?)),
            Pattern::RegExp(re, _) => re.to_js(host),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_export_is_documented() {
        assert_eq!(registry().undocumented(), Vec::<String>::new());
    }

    /// Runs `checks`, a module importing `expect` from `nsh/test`, on a VM
    /// of its own, and panics with what it threw. In it, `fails(f,
    /// message)` checks that `f` throws `message`.
    fn run(checks: &str) {
        let host = nsh_js::Host::with_options(nsh_js::HostOptions {
            ui_sets: vec![registry()],
            ..Default::default()
        })
        .unwrap();
        let source = format!(
            r#"import {{ expect }} from "nsh/test";
const fails = (f, message) => {{
  let got;
  try {{ f(); }} catch (e) {{ got = e.message; }}
  if (got !== message) throw new Error(`${{f}}: threw ${{JSON.stringify(got)}}, not ${{JSON.stringify(message)}}`);
}};
{checks}"#
        );
        if let Err(e) = host.eval_source(&source) {
            panic!("{}", e.message);
        }
    }

    #[test]
    fn to_be_is_object_is() {
        run(r#"
            expect(1).toBe(1);
            expect("a").toBe("a");
            expect(NaN).toBe(NaN);
            expect(0).not.toBe(-0);
            const o = {};
            expect(o).toBe(o);
            const f = () => 1;
            expect(f).toBe(f);
            let reads = 0;
            const lazy = { get updated() { reads++; return 1; } };
            expect(lazy).toBe(lazy);
            expect(lazy).not.toBe({ updated: 1 });
            expect(reads).toBe(0);
            fails(() => expect({}).toBe({}), "expected {} to be {} (an equal value, not the same one: `toEqual` compares members)");
            fails(() => expect([1]).toBe([2]), "expected [1] to be [2]");
            fails(() => expect(1).toBe("1"), 'expected 1 to be "1"');
            fails(() => expect(undefined).toBe(null), "expected undefined to be null");
            fails(() => expect({ a: undefined, b: -0 }).toBe(1), 'expected {"a":undefined,"b":-0} to be 1');
            fails(
                () => expect(Promise.resolve(1)).toBe(1),
                "expected Promise {} to be 1; `expect` was given a promise: check what it settles to with `resolves` or `rejects`",
            );
        "#);
    }

    #[test]
    fn a_long_value_is_cut_in_a_failure_message() {
        run(r#"
            const long = "x".repeat(200000);
            let shown;
            try { expect(long).toBe("y"); } catch (e) { shown = e.message; }
            if (!shown || shown.length >= 6000 || !shown.includes("…"))
                throw new Error("a long value was not cut: " + shown?.length);
        "#);
    }

    #[test]
    fn a_long_common_prefix_does_not_hide_the_difference() {
        run(r#"
            const prefix = "x".repeat(5000);
            let shown;
            try { expect(prefix + "A").toBe(prefix + "B"); } catch (e) { shown = e.message; }
            if (!shown || shown.length >= 6000 || !shown.includes("A") || !shown.includes("B"))
                throw new Error("the difference was hidden: " + shown);
        "#);
    }

    #[test]
    fn a_long_match_pattern_keeps_the_difference() {
        run(r#"
            const prefix = "x".repeat(5000);
            let shown;
            try { expect(prefix + "A").toMatch(prefix + "B"); } catch (e) { shown = e.message; }
            if (!shown || shown.length >= 6000 || !shown.includes("A") || !shown.includes("B"))
                throw new Error("the pattern's difference was hidden: " + shown);
        "#);
    }

    #[test]
    fn to_equal_compares_as_jest_does() {
        run(r#"
            expect({ a: 1, b: [1, "x"] }).toEqual({ b: [1, "x"], a: 1 });
            expect([1]).not.toEqual([1, 2]);
            // Properties that are `undefined` are as ones missing, holes as
            // `undefined`.
            expect({ a: 1, b: undefined }).toEqual({ a: 1 });
            expect({ a: 1 }).toEqual({ a: 1, b: undefined });
            expect([, 1]).toEqual([undefined, 1]);
            expect([undefined]).not.toEqual([]);
            expect(NaN).toEqual(NaN);
            expect(0).not.toEqual(-0);
            expect(null).not.toEqual(undefined);
            // Dates by their time.
            expect(new Date(1000)).toEqual(new Date(1000));
            expect(new Date(NaN)).toEqual(new Date(NaN));
            expect(new Date(0)).not.toEqual("1970-01-01T00:00:00.000Z");
            expect(new Date(0)).not.toEqual({});
            fails(
                () => expect(new Date(1000)).toEqual(new Date(2000)),
                "expected Date(1970-01-01T00:00:01.000Z) to equal Date(1970-01-01T00:00:02.000Z)",
            );
            // Regular expressions by source and flags.
            expect(/a+/gi).toEqual(/a+/gi);
            expect(/a+/g).not.toEqual(/a+/i);
            expect(/a/).not.toEqual(/b/);
            // Maps and sets by their entries, in any order.
            expect(new Map([["a", { x: 1 }], ["b", 2]])).toEqual(new Map([["b", 2], ["a", { x: 1 }]]));
            expect(new Map([["a", 1]])).not.toEqual(new Map([["a", 2]]));
            expect(new Map([["a", 1]])).not.toEqual(new Map());
            expect(new Map()).not.toEqual(new Set());
            expect(new Set([1, { y: 2 }])).toEqual(new Set([{ y: 2 }, 1]));
            expect(new Set([1, 2])).not.toEqual(new Set([1, 3]));
            expect(new Set()).not.toEqual({});
            fails(() => expect(new Map([["a", 1]])).toEqual(new Map([["a", 2]])), 'expected Map {"a" => 1} to equal Map {"a" => 2}');
            fails(() => expect(new Set([1])).toEqual(new Set()), "expected Set {1} to equal Set {}");
            // Typed arrays, `ArrayBuffer`s and `DataView`s by their bytes.
            expect(new Uint8Array([1, 2])).toEqual(new Uint8Array([1, 2]));
            expect(new Uint8Array([1, 2])).not.toEqual(new Uint8Array([1, 3]));
            expect(new Uint8Array([1, 2])).not.toEqual(new Int8Array([1, 2]));
            expect(new Uint8Array([1, 2])).not.toEqual({ 0: 1, 1: 2 });
            expect(new Uint8Array([1, 2])).not.toEqual([1, 2]);
            expect(new Uint8Array([1, 2, 3]).subarray(1)).toEqual(new Uint8Array([2, 3]));
            expect(new Float64Array([NaN, 1.5])).toEqual(new Float64Array([NaN, 1.5]));
            expect(new Uint8Array([1, 2]).buffer).toEqual(new Uint8Array([1, 2]).buffer);
            expect(new ArrayBuffer(2)).not.toEqual(new ArrayBuffer(3));
            expect(new DataView(new ArrayBuffer(2))).toEqual(new DataView(new ArrayBuffer(2)));
            fails(() => expect(new Uint8Array([1])).toEqual(new Uint8Array([2])), "expected Uint8Array [1] to equal Uint8Array [2]");
            // Instances by their properties, not their class.
            class Point { constructor(x) { this.x = x; } }
            expect(new Point(1)).toEqual({ x: 1 });
            expect(new Point(1)).not.toEqual(new Point(2));
            fails(() => expect(new Point(1)).toEqual(new Point(2)), 'expected Point {"x":1} to equal Point {"x":2}');
            // Functions only by identity; errors by name and message.
            const f = () => 1;
            expect(f).toEqual(f);
            expect(() => 1).not.toEqual(() => 1);
            expect(new TypeError("x")).toEqual(new TypeError("x"));
            expect(new TypeError("x")).not.toEqual(new RangeError("x"));
            expect(new Error("x")).not.toEqual(new Error("y"));
            // A value inside itself.
            const a = { name: "a" };
            a.self = a;
            const b = { name: "a" };
            b.self = b;
            expect(a).toEqual(b);
            fails(() => expect(a).toEqual({ name: "b" }), 'expected {"name":"a","self":[Circular]} to equal {"name":"b"}');
        "#);
    }

    #[test]
    fn null_undefined_and_nan_are_told_apart() {
        run(r#"
            expect(null).toBeNull();
            fails(() => expect(undefined).toBeNull(), "expected undefined to be null");
            fails(() => expect(NaN).toBeNull(), "expected NaN to be null");
            expect(undefined).toBeUndefined();
            expect(null).not.toBeUndefined();
            fails(() => expect(0).toBeUndefined(), "expected 0 to be undefined");
            expect(null).toBeDefined();
            expect(0).toBeDefined();
            fails(() => expect(undefined).toBeDefined(), "expected undefined to be defined");
            expect(NaN).toBeNaN();
            expect(1).not.toBeNaN();
            expect("NaN").not.toBeNaN();
            fails(() => expect(1).toBeNaN(), "expected 1 to be NaN");
        "#);
    }

    #[test]
    fn regular_expressions_run_on_the_js_engine() {
        run(r#"
            expect("Saved at 9:41").toMatch("Saved");
            expect("Saved at 9:41").toMatch(/\d+:\d+$/);
            // What only JavaScript's regular expressions have: look-behind
            // and backreferences.
            expect("price: $5").toMatch(/(?<=\$)\d/);
            expect("abab").toMatch(/(ab)\1/);
            expect("HELLO").toMatch(/hello/i);
            // `lastIndex` does not matter, a sticky one matches at the start.
            const g = /a/g;
            g.lastIndex = 5;
            expect("a").toMatch(g);
            expect("ba").not.toMatch(/a/y);
            fails(() => expect("abc").toMatch(/^b/), 'expected "abc" to match /^b/');
            fails(() => expect("abc").toMatch("x"), 'expected "abc" to match "x"');
            fails(() => expect(1).toMatch(/1/), "expected 1 to match /1/");
            expect(() => { throw new Error("price: $5"); }).toThrow(/(?<=\$)\d/);
            fails(
                () => expect(() => { throw new TypeError("boom"); }).toThrow(/^x/),
                'expected the function to throw /^x/; it threw TypeError "boom"',
            );
        "#);
    }

    #[test]
    fn errors_match_by_message_class_and_error() {
        run(r#"
            const boom = () => { throw new TypeError("not a number"); };
            expect(boom).toThrow();
            expect(boom).toThrow("a number");
            expect(boom).toThrow(TypeError);
            expect(boom).toThrow(Error);
            expect(boom).not.toThrow(RangeError);
            expect(boom).toThrow(new Error("not a number"));
            expect(boom).not.toThrow(new Error("not a"));
            // A string thrown is no error of any class.
            expect(() => { throw "x"; }).not.toThrow(Error);
            expect(() => {}).not.toThrow();
            expect(() => {}).not.toThrow("x");
            fails(() => expect(() => {}).toThrow("x"), 'expected the function to throw "x"; it did not');
            fails(
                () => expect(() => {
                    const e = new Error("fs is not granted");
                    e.code = "ERR_ACCESS_DENIED";
                    throw e;
                }).toThrow(TypeError),
                'expected the function to throw TypeError; it threw Error "fs is not granted" (code "ERR_ACCESS_DENIED")',
            );
            fails(
                () => expect(1).toThrow(),
                "`toThrow` checks a function: `expect(() => parse(text)).toThrow()`",
            );
        "#);
    }

    #[test]
    fn lengths_of_strings_arrays_and_typed_arrays() {
        run(r#"
            expect("héllo").toHaveLength(5);
            expect("😀").toHaveLength(2);
            expect([1, 2]).toHaveLength(2);
            expect(new Uint8Array(3)).toHaveLength(3);
            expect(new Float64Array(4)).toHaveLength(4);
            expect({ length: 1 }).toHaveLength(1);
            expect(5).not.toHaveLength(1);
            fails(() => expect([1, 2]).toHaveLength(3), "expected [1,2] to have length 3");
            fails(() => expect(new Uint8Array(2)).toHaveLength(3), "expected Uint8Array [0,0] to have length 3");
        "#);
    }

    #[test]
    fn objects_match_a_subset_of_their_properties() {
        run(r#"
            const value = {
                a: 1,
                b: { c: [1, { d: 2, e: 3 }], f: null },
                when: new Date(5),
                tags: new Set(["x"]),
            };
            expect(value).toMatchObject({});
            expect(value).toMatchObject({ a: 1 });
            expect(value).toMatchObject({ b: { c: [1, { d: 2 }] } });
            // Arrays match item by item, all of them.
            expect(value).not.toMatchObject({ b: { c: [1] } });
            expect(value).not.toMatchObject({ a: 2 });
            expect(value).not.toMatchObject({ g: undefined });
            expect(value).toMatchObject({ b: { f: null } });
            // Leaves equal as `toEqual` says.
            expect(value).toMatchObject({ when: new Date(5), tags: new Set(["x"]) });
            expect(value).not.toMatchObject({ when: new Date(6) });
            expect(value).not.toMatchObject({ when: "1970-01-01T00:00:00.005Z" });
            expect({ n: NaN }).toMatchObject({ n: NaN });
            // As in Jest: a plain object is a subset of the bytes it names.
            expect({ bytes: new Uint8Array([1]) }).toMatchObject({ bytes: { 0: 1 } });
            // What an error inherits counts (its `name`).
            expect(new TypeError("x")).toMatchObject({ name: "TypeError", message: "x" });
            expect(1).not.toMatchObject({ a: 1 });
            fails(() => expect({ a: 1 }).toMatchObject({ a: 2 }), 'expected {"a":1} to match object {"a":2}');
            fails(() => expect({ a: 1 }).toMatchObject("a"), '`toMatchObject` takes an object of the properties to match, not "a"');
        "#);
    }

    #[test]
    fn to_contain_is_strict_and_to_contain_equal_deep() {
        run(r#"
            const texts = ["Buy milk", "1 item left"];
            expect(texts).toContain("1 item left");
            expect(texts).not.toContain("Error");
            fails(() => expect(texts).toContain("2 items left"), 'expected ["Buy milk","1 item left"] to contain "2 items left"');
            fails(() => expect(texts).not.toContain("Buy milk"), 'expected ["Buy milk","1 item left"] not to contain "Buy milk"');
            expect("Saved!").toContain("Saved");
            expect("Saved!").not.toContain(1);
            const item = { id: 1 };
            expect([item]).toContain(item);
            expect([{ id: 1 }]).not.toContain({ id: 1 });
            expect([{ id: 1 }]).toContainEqual({ id: 1 });
            expect([{ id: 1 }]).not.toContainEqual({ id: 2 });
            expect([NaN]).not.toContain(NaN);
            expect([NaN]).toContainEqual(NaN);
            expect([-0]).toContain(0);
            expect(new Set(["a"])).toContain("a");
            expect(new Uint8Array([7])).toContain(7);
            expect(1).not.toContain(1);
        "#);
    }

    #[test]
    fn truthiness_and_numbers_as_js_sees_them() {
        run(r#"
            expect(0).toBeFalsy();
            expect("").toBeFalsy();
            expect(NaN).toBeFalsy();
            expect(null).toBeFalsy();
            expect(undefined).toBeFalsy();
            expect(0n).toBeFalsy();
            expect(1n).toBeTruthy();
            expect([]).toBeTruthy();
            expect({}).toBeTruthy();
            fails(() => expect("").toBeTruthy(), 'expected "" to be truthy');
            expect(3).toBeGreaterThan(2);
            expect(3).toBeGreaterThanOrEqual(3);
            expect(2).toBeLessThanOrEqual(2);
            expect("3").not.toBeGreaterThan(2);
            fails(() => expect(3).toBeLessThan(2.5), "expected 3 to be less than 2.5");
            fails(() => expect(3).toBeLessThan(2), "expected 3 to be less than 2");
            expect(0.1 + 0.2).toBeCloseTo(0.3);
            expect(0.1 + 0.2).toBeCloseTo(0.3, 5);
            expect(0.1 + 0.2).not.toBeCloseTo(0.3, 20);
            expect(100.4).toBeCloseTo(100, 0);
            expect(104).toBeCloseTo(100, -1);
            expect(Infinity).toBeCloseTo(Infinity);
            expect(-Infinity).toBeCloseTo(-Infinity);
            expect(Infinity).not.toBeCloseTo(-Infinity);
            expect(NaN).not.toBeCloseTo(NaN);
            expect("0.3").not.toBeCloseTo(0.3);
            fails(
                () => expect(0.1 + 0.2).toBeCloseTo(0.4),
                "expected 0.30000000000000004 to be close to 0.4 (within 2 digits)",
            );
            fails(
                () => expect(0.1 + 0.2).not.toBeCloseTo(0.3, 5),
                "expected 0.30000000000000004 not to be close to 0.3 (within 5 digits)",
            );
        "#);
    }

    /// An error as `nsh-js` reports one thrown: `thrown` holds its own
    /// properties with its `name` and `message`.
    fn error(name: &str, message: &str) -> Exception {
        let mut exception = Exception::from(message.to_owned());
        exception.thrown = Some(json!({ "name": name, "message": message }));
        exception
    }

    #[test]
    fn errors_are_of_their_class_and_errors_rust_made_are_errors() {
        let type_error = error("TypeError", "not a number");
        assert!(is_of_class(&type_error, "TypeError"));
        assert!(is_of_class(&type_error, "Error"));
        assert!(!is_of_class(&type_error, "RangeError"));
        let mut text = Exception::from("x".to_owned());
        text.thrown = Some(json!("x"));
        assert!(!is_of_class(&text, "Error"));
        assert!(is_of_class(&Exception::from("lost".to_owned()), "Error"));
        assert_eq!(
            error_json(&Exception::from("lost".to_owned())),
            json!({ "name": "Error", "message": "lost" })
        );
    }

    #[test]
    fn responses_read_as_tests_write_them() {
        let r = stub_response(&json!({ "body": { "items": [] } })).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(
            r.headers,
            [("content-type".to_owned(), "application/json".to_owned())]
        );
        assert_eq!(r.body, br#"{"items":[]}"#);
        let r = stub_response(&json!({ "status": 404, "body": "missing" })).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (404, b"missing".as_slice()));
        assert_eq!(
            stub_response(&json!({ "status": 99999 })).unwrap_err().0,
            "`status`: not a status code: 99999"
        );
    }

    #[test]
    fn parts_and_open_read_as_tests_write_them() {
        let r = stub_response(&json!({ "body": "a" })).unwrap();
        assert_eq!((r.parts.len(), r.open), (0, false), "none unless written");
        let r = stub_response(&json!({
            "body": "a",
            "parts": [{ "body": "b", "delay": 100 }, { "body": "c" }],
            "open": true,
        }))
        .unwrap();
        assert_eq!(
            r.parts,
            [
                (Duration::from_millis(100), b"b".to_vec()),
                (Duration::ZERO, b"c".to_vec())
            ]
        );
        assert!(r.open);
        assert_eq!(
            response_json(&r)["parts"][0],
            json!({ "body": "b", "delay": 100.0 })
        );
        assert_eq!(response_json(&r)["open"], json!(true));
        assert_eq!(
            stub_response(&json!({ "parts": [{ "body": "b" }, { "body": 3 }] }))
                .unwrap_err()
                .0,
            "`parts[1].body`: expected a string, got 3"
        );
        assert_eq!(
            stub_response(&json!({ "parts": [{ "body": "b", "delay": "1s" }] }))
                .unwrap_err()
                .0,
            "`parts[0].delay`: expected a number of milliseconds, got \"1s\""
        );
        assert_eq!(
            stub_response(&json!({ "open": 1 })).unwrap_err().0,
            "expected a boolean, got 1"
        );
    }

    #[test]
    fn paste_file_path_accepts_plain_paths_and_local_file_urls() {
        assert_eq!(
            paste_file_path("fixtures/shot 1.png").unwrap(),
            std::path::PathBuf::from("fixtures/shot 1.png")
        );
        assert_eq!(
            paste_file_path("100% real.png").unwrap(),
            std::path::PathBuf::from("100% real.png")
        );
        #[cfg(unix)]
        {
            assert_eq!(
                paste_file_path("file:///tmp/shot%201.png").unwrap(),
                std::path::PathBuf::from("/tmp/shot 1.png")
            );
            assert_eq!(
                paste_file_path("FILE:///tmp/%E4%B8%AD%E6%96%87.txt").unwrap(),
                std::path::PathBuf::from("/tmp/中文.txt")
            );
            assert_eq!(
                paste_file_path("file://localhost/tmp/a.png").unwrap(),
                std::path::PathBuf::from("/tmp/a.png")
            );
        }
        #[cfg(windows)]
        {
            assert_eq!(
                paste_file_path("file:///C:/Users/me/shot%201.png").unwrap(),
                std::path::PathBuf::from(r"C:\Users\me\shot 1.png")
            );
            assert_eq!(
                paste_file_path("FILE:///D:/My%20Docs/%E4%B8%AD%E6%96%87.txt").unwrap(),
                std::path::PathBuf::from(r"D:\My Docs\中文.txt")
            );
            assert_eq!(
                paste_file_path("file://localhost/C:/a.png").unwrap(),
                std::path::PathBuf::from(r"C:\a.png")
            );
            let missing_drive = paste_file_path("file:///tmp/a.png").unwrap_err();
            assert!(
                missing_drive.contains("does not name a local file"),
                "{missing_drive}"
            );
        }
        let remote = paste_file_path("file://example.com/tmp/a.png").unwrap_err();
        assert!(remote.contains("local file"), "{remote}");
        assert!(remote.contains("example.com"), "{remote}");
        let malformed = paste_file_path("file://[::1").unwrap_err();
        assert!(malformed.contains("invalid file URL"), "{malformed}");
    }

    #[test]
    fn paste_content_read_loads_paths_and_decoded_file_urls() {
        let dir = std::env::temp_dir().join(format!("nsh-paste-file-urls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("my shot.png");
        let bytes = b"\x89PNG-fixture".to_vec();
        std::fs::write(&file, &bytes).unwrap();
        let file_url = url::Url::from_file_path(&file).unwrap().to_string();
        assert!(file_url.contains("my%20shot.png"), "{file_url}");
        let upper_url = file_url.replacen("file:", "FILE:", 1);

        let from_path = PasteContent {
            files: Some(vec![file.to_string_lossy().into_owned()]),
            ..Default::default()
        }
        .read()
        .unwrap();
        assert_eq!(from_path.files.len(), 1);
        assert_eq!(from_path.files[0].name, "my shot.png");
        assert_eq!(from_path.files[0].mime, "image/png");
        assert_eq!(from_path.files[0].data.bytes(), bytes);

        for url in [file_url, upper_url] {
            let from_url = PasteContent {
                files: Some(vec![url]),
                ..Default::default()
            }
            .read()
            .unwrap();
            assert_eq!(from_url.files.len(), 1);
            assert_eq!(from_url.files[0].name, "my shot.png");
            assert_eq!(from_url.files[0].mime, "image/png");
            assert_eq!(from_url.files[0].data.bytes(), bytes);
        }

        let err = PasteContent {
            files: Some(vec!["file://example.com/my%20shot.png".to_owned()]),
            ..Default::default()
        }
        .read()
        .unwrap_err();
        assert!(err.contains("local file"), "{err}");

        let err = PasteContent {
            files: Some(vec!["file://[::1".to_owned()]),
            ..Default::default()
        }
        .read()
        .unwrap_err();
        assert!(err.contains("invalid file URL"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
