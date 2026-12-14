//! `nsh/extensions`: the extension packages a run has
//! (`docs/dev/extensions.md`), and their activation.
//!
//! The launcher chose them; the engine gives their code to the chunk table
//! as `ext/<id>.js` ([`nsh_core::js::extension_chunk`]) and their list here
//! ([`crate::Host::set_extensions`]). `Extensions.activate(api)` imports each
//! loaded one in id order with QuickJS's own `import()`, so it links against
//! the same native module instances as the app, and calls its default
//! export with the app's API, each in its own `try`: one that throws (or
//! whose promise rejects) is reported failed
//! ([`crate::Host::set_extension_failure_handler`]), the others run.

use std::{cell::RefCell, ffi::c_int};

use nsh_core::{
    element::PropEnum as _,
    runtime::{ExtensionInfo, ExtensionState},
};
use rquickjs::qjs;

use crate::{
    ExtensionFailureHandler as FailureHandler,
    modules::{Export, Item, Ts},
    web::js::{self, Ctx, R, Raw, UNDEFINED, V, native},
};

/// A context's extensions.
#[derive(Default)]
pub(crate) struct Extensions(RefCell<Inner>);

#[derive(Default)]
struct Inner {
    /// By id.
    list: Vec<ExtensionInfo>,
    on_failed: Option<FailureHandler>,
    /// The first `activate`'s promise: later calls get it, so a module
    /// evaluated again (a development update) activates nothing twice.
    activation: Option<V>,
}

impl Extensions {
    /// Frees every JS value it holds (before the context goes).
    pub(crate) fn free_all(&self) {
        self.0.borrow_mut().activation = None;
    }

    pub(crate) fn set(&self, mut list: Vec<ExtensionInfo>) {
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list.dedup_by(|a, b| a.id == b.id);
        self.0.borrow_mut().list = list;
    }

    pub(crate) fn set_failure_handler(&self, handler: FailureHandler) {
        self.0.borrow_mut().on_failed = Some(handler);
    }
}

fn extensions<'a>(cx: Ctx) -> &'a Extensions {
    // SAFETY: a projection of the state's field, reached by shared
    // reference only.
    unsafe { &(*crate::state::state(cx)).extensions }
}

/// The `Extensions` object.
fn make(cx: Ctx) -> Raw {
    let made = (|| -> R<V> {
        let obj = js::new_object(cx)?;
        let list = js::function(cx, c"list", list, 0)?;
        js::define(cx, obj.raw(), "list", list, true)?;
        let activate = js::function(cx, c"activate", activate, 1)?;
        js::define(cx, obj.raw(), "activate", activate, true)?;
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

native! {
    /// `Extensions.list()`.
    fn list(cx, _this, _args) {
        let list = extensions(cx).0.borrow().list.clone();
        let items = list.iter().map(|info| info_object(cx, info)).collect::<R<Vec<V>>>()?;
        js::new_array(cx, items)
    }
}

/// `(failed) => (api, ids) => Promise<results>`: imports and activates each
/// of `ids` in turn. Plain JS: `import()` and `await` are QuickJS's, and
/// what an extension throws stays the value it threw.
const ACTIVATE: &str = r#"(failed) => async (api, ids) => {
  const results = [];
  for (const id of ids) {
    try {
      const module = await import(`ext/${id}.js`);
      if (typeof module.default !== "function") {
        throw new TypeError(`extension '${id}' has no default export to activate`);
      }
      await module.default(api);
      results.push({ id, ok: true });
    } catch (error) {
      let text;
      try {
        text = error instanceof Error ? `${error}\n${error.stack ?? ""}` : String(error);
      } catch {
        text = "a value that cannot be shown";
      }
      failed(id, text);
      results.push({ id, ok: false, error });
    }
  }
  return results;
}"#;

native! {
    /// `Extensions.activate(api)`.
    fn activate(cx, _this, args) {
        if let Some(activation) = &extensions(cx).0.borrow().activation {
            return Ok(activation.clone_ref());
        }
        let ids: Vec<String> = extensions(cx)
            .0
            .borrow()
            .list
            .iter()
            .filter(|info| matches!(info.state, ExtensionState::Running | ExtensionState::Trial))
            .map(|info| info.id.clone())
            .collect();
        let mut source = ACTIVATE.to_owned();
        let len = source.len();
        source.push('\0');
        // SAFETY: a NUL-terminated script evaluated in the context.
        let make = V::checked(cx, unsafe {
            qjs::JS_Eval(
                cx,
                source.as_ptr().cast(),
                len as _,
                c"<nsh:extensions>".as_ptr(),
                qjs::JS_EVAL_TYPE_GLOBAL as c_int,
            )
        })?;
        let failed = js::function(cx, c"failed", failed, 2)?;
        let run = js::call(cx, make.raw(), UNDEFINED, &[failed.raw()])?;
        let ids = ids.iter().map(|id| js::string(cx, id)).collect::<R<Vec<V>>>()?;
        let ids = js::new_array(cx, ids)?;
        let promise = js::call(cx, run.raw(), UNDEFINED, &[args.get(0), ids.raw()])?;
        extensions(cx).0.borrow_mut().activation = Some(promise.clone_ref());
        Ok(promise)
    }
}

native! {
    /// `failed(id, text)`: extension `id` threw `text` while activating.
    fn failed(cx, _this, args) {
        let id = js::to_string(cx, args.get(0))?;
        let text = js::to_string(cx, args.get(1))?;
        let handler = {
            let mut inner = extensions(cx).0.borrow_mut();
            if let Some(info) = inner.list.iter_mut().find(|info| info.id == id) {
                info.state = ExtensionState::Failed;
            }
            inner.on_failed.clone()
        };
        match handler {
            Some(handler) => handler(&id, &text),
            None => log::error!(target: "js", "extension {id} failed to activate: {text}"),
        }
        Ok(V::undefined())
    }
}

/// `nsh/extensions`' exports.
pub(crate) const EXPORTS: &[Item] = &[(
    "Extensions",
    Export::Value(make),
    Ts::value(
        "The extension packages this run of the app has: add-ons signed for the app,\nbuilt against the API it declares (`nsh.json` `\"extensions\"`), which its\nlauncher installed and checked.",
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

/** How one extension's activation went (`Extensions.activate`). */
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
   * for the promise it returns. Each runs in its own `try`: one that throws or
   * rejects is reported and fails its trial, the others still run. Resolves
   * with how each went; never rejects. The app calls it once its registries
   * exist; later calls resolve with the first call's results. */
  activate(api: unknown): Promise<ExtensionActivation[]>;
}
"#;

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::runtime::{ExtensionInfo, ExtensionState};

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
}
