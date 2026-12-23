use nsh_core::element::description::SetDescription;
use rquickjs::{
    CatchResultExt, Context, Module, Runtime,
    module::{WriteOptions, WriteOptionsEndianness},
};

use crate::error::JsError;

/// Identifies the bytecode format produced by [`compile_bytecode`] and
/// accepted by [`crate::Host::eval_bytecode`]: the QuickJS-NG release and
/// revision, its bytecode format (`BC_VERSION`) and the byte order written.
///
/// It names the engine, not the binding: every platform runs the same
/// QuickJS-NG revision and serializer. The JIT leaves `JS_WriteObject`,
/// `JS_ReadObject` and the compiler unchanged, so the CLI's bytecode loads
/// in the browser too. The test below holds the linked engine to this record.
pub const BYTECODE_VERSION: &str = "quickjs-ng-0.18.0+d7215b0/bc29/le";

/// The `-sys` crates whose QuickJS-NG [`BYTECODE_VERSION`] names: (package,
/// version). The test `engines_build_the_named_quickjs` holds them to the
/// lockfile.
#[cfg(test)]
const ENGINES: &[(&str, &str)] = &[("quickjs-jit-sys", "0.15.1")];

/// Module name every bundle is evaluated under; JS stack frames reference
/// it as `bundle.js:LINE:COL`.
pub const BUNDLE_NAME: &str = nsh_core::js::ENTRY_CHUNK;

/// What compiled bytecode leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Strip {
    /// Keeps everything: the functions' source text (`Function.prototype
    /// .toString`) and the line and column tables of stack traces.
    #[default]
    Nothing,
    /// Drops the functions' source text but keeps the line and column
    /// tables: stack frames still read `bundle.js:LINE:COL`, which the
    /// bundle's source map turns into app source locations.
    Source,
    /// Drops both: the smallest bytecode, whose stack frames have no
    /// position (`<null>:0:1`). Modules using dynamic `import()` retain
    /// debug metadata because QuickJS needs the calling function's filename
    /// to resolve their imports.
    All,
}

impl From<bool> for Strip {
    /// `true`: [`Strip::All`] (release builds), `false`: [`Strip::Nothing`].
    fn from(strip: bool) -> Self {
        if strip { Strip::All } else { Strip::Nothing }
    }
}

/// Compiles a bundle to QuickJS bytecode.
///
/// The bytecode is only valid for the exact QuickJS version linked into
/// this crate, which is why the CLI and the runtime share it.
/// `strip` ([`Strip`], or `true` for [`Strip::All`]) removes source and
/// debug info (smaller, but [`Strip::All`] stacks lose line numbers unless
/// dynamic imports require their filenames).
pub fn compile_bytecode(source: &str, strip: impl Into<Strip>) -> Result<Vec<u8>, JsError> {
    compile_bytecode_with(source, strip, &[])
}

/// [`compile_bytecode`] for a bundle that may import the native modules of
/// `ui_sets`, the sets the hosts that run it serve
/// ([`crate::HostOptions::ui_sets`]): imports link by name, so their
/// descriptions are all it takes.
pub fn compile_bytecode_with(
    source: &str,
    strip: impl Into<Strip>,
    ui_sets: &[SetDescription],
) -> Result<Vec<u8>, JsError> {
    compile(
        BUNDLE_NAME,
        source,
        crate::modules::ModuleTable::compiling(ui_sets),
        strip.into(),
    )
}

/// Compiles the chunks of a split bundle (`nsh-bundler` `Bundle::chunks`:
/// `(id, source)`) to bytecode, in their order, for
/// [`crate::Host::add_chunk_bytecode`]. A chunk's imports resolve while it
/// compiles, so `entry` (the bundle's code) and the other chunks are
/// available in one shared QuickJS VM so each chunk and `entry` compile at
/// most once (each chunk's bytecode holds only its own module).
pub fn compile_chunk_bytecode(
    entry: &str,
    chunks: &[(&str, &str)],
    strip: impl Into<Strip>,
    ui_sets: &[SetDescription],
) -> Result<Vec<Vec<u8>>, JsError> {
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    let strip = strip.into();
    let table = crate::modules::ModuleTable::compiling(ui_sets);
    {
        let mut code = table.chunks.borrow_mut();
        code.code.reserve(chunks.len() + 1);
        code.code.insert(
            BUNDLE_NAME.to_owned(),
            crate::modules::ChunkModule {
                code: crate::modules::ChunkCode::Source(entry.to_owned()),
                asset_base: None,
            },
        );
        for &(id, source) in chunks {
            code.code.insert(
                id.to_owned(),
                crate::modules::ChunkModule {
                    code: crate::modules::ChunkCode::Source(source.to_owned()),
                    asset_base: None,
                },
            );
        }
    }
    let rt = Runtime::new()?;
    rt.set_loader(crate::modules::Resolver, crate::modules::Loader);
    let cx = Context::full(&rt)?;
    cx.with(|cx| {
        crate::modules::install(&cx, &table);
        let mut out: Vec<Vec<u8>> = Vec::with_capacity(chunks.len());
        let mut written: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::with_capacity(chunks.len());
        for &(id, source) in chunks {
            if let Some(&prev_idx) = written.get(id) {
                out.push(out[prev_idx].clone());
                continue;
            }
            let module = match crate::modules::compiled_chunk_module(&cx, id) {
                Some(module) => module,
                None => {
                    // Remove before declaring so a self-reference cannot re-enter the loader.
                    table.chunks.borrow_mut().code.remove(id);
                    Module::declare(cx.clone(), id, source)
                        .catch(&cx)
                        .map_err(JsError::caught)
                        .map_err(|e| JsError::new(format!("chunk {id}: {}", e.message)))?
                }
            };
            let options = WriteOptions {
                endianness: WriteOptionsEndianness::Little,
                strip_source: strip != Strip::Nothing,
                strip_debug: strip == Strip::All && !has_dynamic_import(source),
                ..WriteOptions::default()
            };
            let bytes = module
                .write(options)
                .map_err(|e| JsError::from_engine(&cx, e))
                .map_err(|e| JsError::new(format!("chunk {id}: {}", e.message)))?;
            written.insert(id, out.len());
            out.push(bytes);
        }
        Ok(out)
    })
}

/// Compiles the code of extension `id` (`nsh-bundler`'s extension build:
/// one module importing only native modules) to bytecode under its module
/// name ([`nsh_core::js::extension_chunk`]), which its stack frames show and
/// its errors are attributed by, for [`crate::Host::add_chunk_bytecode`].
/// `ui_sets` as [`compile_bytecode_with`]'s: the host app's sets it imports.
pub fn compile_extension_bytecode(
    id: &str,
    source: &str,
    strip: impl Into<Strip>,
    ui_sets: &[SetDescription],
) -> Result<Vec<u8>, JsError> {
    let name = nsh_core::js::extension_chunk(id);
    if nsh_core::js::extension_of_chunk(&name) != Some(id) {
        return Err(JsError::new(format!("'{id}' is no extension id")));
    }
    compile(
        &name,
        source,
        crate::modules::ModuleTable::compiling(ui_sets),
        strip.into(),
    )
}

/// Compiles untrusted plugin JS source locally for a `<PluginSurface>`
/// sandbox under explicit heap, stack, and CPU limits using the restricted
/// sandbox module table.
pub fn compile_sandbox_bytecode(
    source: &str,
    limits: nsh_core::js::Limits,
    ui_sets: &[SetDescription],
) -> Result<Vec<u8>, JsError> {
    compile_sandbox_bytecode_with_stop(source, limits, ui_sets, None)
}

/// Like [`compile_sandbox_bytecode`], additionally aborting compilation
/// immediately if `stop` is signaled (for example when a `<PluginSurface>`
/// unmounts mid-compile).
pub fn compile_sandbox_bytecode_with_stop(
    source: &str,
    limits: nsh_core::js::Limits,
    ui_sets: &[SetDescription],
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<Vec<u8>, JsError> {
    let (allocator, exhausted, _) = crate::sandbox::HeapAllocator::new(limits.memory_bytes);
    let rt = Runtime::new_with_alloc(allocator)?;
    rt.set_max_stack_size(limits.stack_bytes);
    let budget = crate::sandbox::Budget::new(limits);
    rt.set_interrupt_handler(Some(budget.interrupt_handler(stop)));
    rt.set_loader(crate::modules::Resolver, crate::modules::Loader);
    let modules = crate::modules::ModuleTable::compiling_sandbox(ui_sets);
    let cx = Context::full(&rt)?;
    let _running = budget.run(crate::sandbox::Phase::Load);
    cx.with(|cx| {
        crate::modules::install(&cx, &modules);
        let module = Module::declare(cx.clone(), BUNDLE_NAME, source)
            .catch(&cx)
            .map_err(JsError::caught)
            .map_err(|err| {
                if exhausted.load(std::sync::atomic::Ordering::Relaxed) {
                    JsError::from(rquickjs::Error::Allocation)
                } else if let Some(msg) = budget.take_trip() {
                    JsError::new(msg)
                } else {
                    err
                }
            })?;
        let options = WriteOptions {
            endianness: WriteOptionsEndianness::Little,
            strip_source: false,
            strip_debug: false,
            ..WriteOptions::default()
        };
        module.write(options).map_err(|e| {
            if exhausted.load(std::sync::atomic::Ordering::Relaxed) {
                JsError::from(rquickjs::Error::Allocation)
            } else if let Some(msg) = budget.take_trip() {
                JsError::new(msg)
            } else {
                JsError::from_engine(&cx, e)
            }
        })
    })
}

/// Compiles module `name` with the loader of `modules`.
fn compile(
    name: &str,
    source: &str,
    modules: crate::modules::ModuleTable,
    strip: Strip,
) -> Result<Vec<u8>, JsError> {
    let rt = Runtime::new()?;
    rt.set_loader(crate::modules::Resolver, crate::modules::Loader);
    let cx = Context::full(&rt)?;
    cx.with(|cx| {
        // Imports resolve while compiling: the native modules declare
        // their exports.
        // The table outlives this context and runtime; compilation only
        // declares imports, without initializing host or LLRT globals.
        crate::modules::install(&cx, &modules);
        let module = Module::declare(cx.clone(), name, source)
            .catch(&cx)
            .map_err(JsError::caught)?;
        let options = WriteOptions {
            endianness: WriteOptionsEndianness::Little,
            strip_source: strip != Strip::Nothing,
            strip_debug: strip == Strip::All && !has_dynamic_import(source),
            ..WriteOptions::default()
        };
        module
            .write(options)
            .map_err(|e| JsError::from_engine(&cx, e))
    })
}

/// QuickJS resolves import() from the calling function's debug filename.
/// Conservatively retaining metadata for a matching string or comment is
/// harmless; skipping comments between the keyword and parenthesis keeps
/// every legal spelling working without introducing a second JS parser.
fn has_dynamic_import(source: &str) -> bool {
    source.match_indices("import").any(|(at, _)| {
        let mut rest = &source[at + "import".len()..];
        loop {
            rest = rest.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
            if let Some(comment) = rest.strip_prefix("/*") {
                let Some(end) = comment.find("*/") else {
                    return false;
                };
                rest = &comment[end + 2..];
            } else if let Some(comment) = rest.strip_prefix("//") {
                let Some(end) = comment.find(['\n', '\r', '\u{2028}', '\u{2029}']) else {
                    return false;
                };
                rest = &comment[end..];
            } else {
                return rest.starts_with('(');
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::*;

    #[test]
    fn native_and_standard_imports_compile_together_without_host_initialization() {
        let bytes = compile_bytecode(
            r#"import { Text } from 'nsh';
               import { Buffer } from 'buffer';
               import path from 'path';
               globalThis.result = [Text, Buffer, path];"#,
            false,
        )
        .unwrap();
        assert!(!bytes.is_empty());
    }

    // #6350: the release minifier can name any variable `of`; dividing it
    // inside parentheses must compile and not leave a pending error that
    // fails the bundle at an unrelated position.
    #[test]
    fn variable_named_of_divides_inside_parentheses() {
        let source = r#"const of = 4;
            const half = () => ({ width: of / 2, label: `rounded-[4px]` });
            for (let i = of / 2; i < of; i++) {}
            globalThis.result = half().width;"#;
        let bytes = compile_bytecode(source, false).unwrap();
        let host = crate::Host::new().unwrap();
        host.eval_bytecode(&bytes).unwrap();
        assert!(
            host.eval_script("check", "globalThis.result === 2")
                .unwrap()
        );
    }

    #[test]
    fn standard_and_native_modules_share_runtime_loader() {
        let host = crate::Host::new().unwrap();
        host.eval_source(
            r#"
            import * as bare from 'buffer';
            import * as second from 'buffer';
            import { Text } from 'nsh';
            if (bare !== second || typeof Text !== 'function') throw Error('module identity');
        "#,
        )
        .unwrap();
        assert!(host.eval_source("import 'node:buffer';").is_err());
        assert!(host.eval_source("import 'events';").is_err());
        assert!(host.eval_source("import 'node:vm';").is_err());
        assert!(host.eval_source("import 'node:node:buffer';").is_err());
    }

    #[test]
    fn entry_bytecode_resolves_static_shared_chunks_and_back_imports() {
        let entry = "import { read } from './shared.js'; export const base = 7; globalThis.result = read();";
        let shared =
            "import { base } from './bundle.js'; export function read() { return base + 1; }";
        for strip in [Strip::Nothing, Strip::Source, Strip::All] {
            let compiled = compile_chunk_bytecode(
                entry,
                &[(crate::BUNDLE_NAME, entry), ("shared.js", shared)],
                strip,
                &[],
            )
            .unwrap();
            let host = crate::Host::new().unwrap();
            // SAFETY: compiled by the linked engine immediately above.
            unsafe {
                host.add_chunk_bytecode("shared.js", compiled[1].clone(), None);
            }
            host.eval_bytecode(&compiled[0]).unwrap();
            assert!(
                host.eval_script("check", "globalThis.result === 8")
                    .unwrap()
            );
        }
    }

    #[test]
    fn stripped_chunks_preserve_dynamic_import_resolution_after_loading() {
        let entry = "globalThis.loaded = false;";
        let chunk = r#"
            globalThis.loadBuffer = () => import /* standard module */ ('buffer')
                .then(({ Buffer }) => { globalThis.loaded = Buffer.from('ok').toString() === 'ok'; });
        "#;
        for strip in [Strip::Nothing, Strip::Source, Strip::All] {
            let direct = crate::Host::new().unwrap();
            direct.eval_bytecode(&compile_bytecode(
                "import('buffer').then(({Buffer}) => { globalThis.direct = Buffer.from('ok').toString(); });",
                strip,
            ).unwrap()).unwrap();
            direct.run_jobs();
            assert!(
                direct
                    .eval_script("direct", "globalThis.direct === 'ok'")
                    .unwrap()
            );
            let mut chunks =
                compile_chunk_bytecode(entry, &[("lazy.js", chunk)], strip, &[]).unwrap();
            let host = crate::Host::new().unwrap();
            host.eval_bytecode(&compile_bytecode(entry, strip).unwrap())
                .unwrap();
            // SAFETY: these bytes were compiled above with this linked engine.
            unsafe {
                host.add_chunk_bytecode("lazy.js", chunks.remove(0), None);
            }
            host.eval_source("await __nsh_import('lazy.js'); loadBuffer();")
                .unwrap();
            host.run_jobs();
            assert!(
                host.eval_script("check", "globalThis.loaded === true")
                    .unwrap()
            );
        }
    }

    #[test]
    fn dynamic_import_metadata_detection_accepts_whitespace_and_comments() {
        for source in [
            "import('buffer')",
            "import \n ('buffer')",
            "import/**/('buffer')",
            "import\u{feff}('buffer')",
            "import//x\n/*y*/ ('buffer')",
            "import//x\u{2028}('buffer')",
        ] {
            assert!(has_dynamic_import(source), "{source}");
        }
        assert!(!has_dynamic_import("import { Buffer } from 'buffer';"));
    }

    /// Fails when the engine is upgraded without bumping `BYTECODE_VERSION`:
    /// its release, and the format byte bytecode starts with.
    #[test]
    fn bytecode_version_matches_linked_engine() {
        // SAFETY: returns a static NUL-terminated string.
        let engine = unsafe { CStr::from_ptr(rquickjs::qjs::JS_GetVersion()) }
            .to_str()
            .unwrap();
        assert!(
            BYTECODE_VERSION.starts_with(&format!("quickjs-ng-{engine}+")),
            "linked QuickJS-NG {engine}, BYTECODE_VERSION says {BYTECODE_VERSION}"
        );
        let bytecode = compile_bytecode("export const x = 1;", true).unwrap();
        assert!(
            BYTECODE_VERSION.contains(&format!("/bc{}/", bytecode[0])),
            "bytecode format {}, BYTECODE_VERSION says {BYTECODE_VERSION}",
            bytecode[0]
        );
    }

    /// Every platform links the engine revision named by `BYTECODE_VERSION`.
    #[test]
    fn engines_build_the_named_quickjs() {
        let lock = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
        )
        .unwrap();
        for (package, version) in ENGINES {
            let entry = format!("name = \"{package}\"\nversion = \"{version}\"\n");
            assert!(
                lock.contains(&entry),
                "Cargo.lock has no {package} {version}: check its QuickJS-NG against BYTECODE_VERSION ({BYTECODE_VERSION}), then update ENGINES"
            );
        }
    }

    #[test]
    fn chunk_bytecode_shares_one_vm_across_transitive_and_cyclic_chunks() {
        let entry = "export const base = 10;";
        let chunk_a = r#"
            import { base } from './bundle.js';
            import { fromB } from './b.js';
            export const fromA = () => base + 1;
            export const total = () => base + fromB();
        "#;
        let chunk_b = r#"
            import { base } from './bundle.js';
            import { fromA } from './a.js';
            export const fromB = () => base + 2;
            export const roundtrip = () => fromA() + 100;
        "#;
        let sources = [(BUNDLE_NAME, entry), ("a.js", chunk_a), ("b.js", chunk_b)];
        let mut compiled = compile_chunk_bytecode(entry, &sources, Strip::All, &[]).unwrap();
        assert_eq!(compiled.len(), 3);

        let host = crate::Host::new().unwrap();
        host.eval_bytecode(&compiled.remove(0)).unwrap();
        // SAFETY: compiled above with this linked engine.
        unsafe {
            host.add_chunk_bytecode("a.js", compiled.remove(0), None);
            host.add_chunk_bytecode("b.js", compiled.remove(0), None);
        }
        host.eval_source(
            r#"
            const a = await __nsh_import('a.js');
            const b = await __nsh_import('b.js');
            globalThis.ok = a.total() === 22 && b.roundtrip() === 111;
            "#,
        )
        .unwrap();
        host.run_jobs();
        assert!(host.eval_script("check", "globalThis.ok === true").unwrap());
    }

    /// Run with `cargo test --release -p nsh-js --lib bytecode::tests::bench_compile_chunk_bytecode -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_compile_chunk_bytecode() {
        use std::{hint::black_box, time::Instant};

        // Realistic ~150 KB entry bundle shared by K split chunks.
        let mut entry = String::from("export const shared = 42;\n");
        for i in 0..2_000 {
            entry.push_str(&format!(
                "export function fn_{i}(a, b) {{ return (a + b + {i}) * 2; }}\n"
            ));
        }
        for &k in &[20usize, 50] {
            let chunk_sources: Vec<(String, String)> = (0..k)
                .map(|i| {
                    let prev = if i > 0 {
                        format!("import {{ c_{} }} from './chunk_{}.js';\n", i - 1, i - 1)
                    } else {
                        String::new()
                    };
                    (
                        format!("chunk_{i}.js"),
                        format!(
                            "import {{ shared, fn_0, fn_1 }} from './bundle.js';\n{prev}export const c_{i} = () => shared + fn_0({i}, 1) + fn_1(2, {i});\n"
                        ),
                    )
                })
                .collect();
            let mut refs: Vec<(&str, &str)> = Vec::with_capacity(k + 1);
            refs.push((BUNDLE_NAME, entry.as_str()));
            for (id, src) in &chunk_sources {
                refs.push((id.as_str(), src.as_str()));
            }

            // Old O(K^2) per-chunk fresh VM baseline.
            let t0 = Instant::now();
            let old_res: Vec<Vec<u8>> = refs
                .iter()
                .map(|&(id, source)| {
                    let table = crate::modules::ModuleTable::compiling(&[]);
                    {
                        let mut code = table.chunks.borrow_mut();
                        let others = refs.iter().filter(|(other, _)| *other != id);
                        for (other, source) in
                            std::iter::once(&(BUNDLE_NAME, entry.as_str())).chain(others)
                        {
                            let source = crate::modules::ChunkCode::Source((*source).to_owned());
                            code.code.insert(
                                (*other).to_owned(),
                                crate::modules::ChunkModule {
                                    code: source,
                                    asset_base: None,
                                },
                            );
                        }
                    }
                    compile(id, source, table, Strip::Source).unwrap()
                })
                .collect();
            let old_dt = t0.elapsed();
            black_box(&old_res);

            // New single-VM O(K) compilation.
            let t1 = Instant::now();
            let new_res = compile_chunk_bytecode(&entry, &refs, Strip::Source, &[]).unwrap();
            let new_dt = t1.elapsed();
            assert_eq!(old_res.len(), new_res.len());
            black_box(&new_res);

            println!(
                "compile_chunk_bytecode K={k} (entry={} KB): old_per_chunk_vm={old_dt:?}, single_vm={new_dt:?}, speedup={:.1}x",
                entry.len() / 1024,
                old_dt.as_secs_f64() / new_dt.as_secs_f64().max(1e-12)
            );
        }
    }
}
