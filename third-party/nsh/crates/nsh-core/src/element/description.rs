//! UI sets as data: what the toolchain needs to know of a set without
//! linking it. The bundler, the bytecode compiler and `.nsh/types` see a
//! set through its [`SetDescription`]: its specifier, its exports and their
//! kinds, its TypeScript declarations, the runtime values it re-exports
//! and the files it ships. Nothing in it runs a component.
//!
//! The prebuilt `nsh` describes the sets it links itself (the mobile UI).
//! An app's own crates (`nsh.json` `"rust"`) are described by a small
//! program `nsh` generates for the app (`nsh-cli` `rust_app.rs`): it links
//! only the app's crates and nsh-core, calls each crate's
//! `#[native_module]` entry and prints a [`Description`] as JSON
//! ([`Description::to_json`]), which `nsh` reads back
//! ([`Description::from_json`]). The document carries its format
//! ([`FORMAT`]) and the version of nsh-core that wrote it ([`VERSION`]):
//! `nsh` takes only its own.
//!
//! A set `#[native_module]` splits into parts, one per component its
//! function registers on its own, has its parts described too, under a key
//! of their own that only nsh's tools read: the describe program, on the
//! machine that builds the app, makes the set both ways and keeps them
//! only when they register the same.

use serde_json::{Map, Value, json};

use super::Registry;

/// The version of the JSON format of a [`Description`]: bumped when a
/// reader of the previous format would misread it. What such a reader
/// can skip, an optional key, does not bump it.
pub const FORMAT: u32 = 2;

/// The version of nsh-core that writes descriptions: the version of nsh
/// the app's crates were built with.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What kind of value an export of a set is: how JS reaches it, as the
/// bundler (hints about JSX tags) and the bytecode compiler (the names a
/// module exports) see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    /// A Rust component (`registry.register::<C>()`), with the functions of
    /// a module of the same name if the set has one.
    Component,
    /// A module object (`registry.module::<M>()`).
    Module,
    /// One function of a flat module.
    Function,
    /// A Rust class (`#[class]`).
    Class,
    /// A runtime value the set exports as it is
    /// ([`Registry::reexport`], [`Registry::native_values`]), or a constant
    /// of a flat module.
    Value,
}

impl ExportKind {
    /// Its name in the JSON format.
    pub fn as_str(self) -> &'static str {
        match self {
            ExportKind::Component => "component",
            ExportKind::Module => "module",
            ExportKind::Function => "function",
            ExportKind::Class => "class",
            ExportKind::Value => "value",
        }
    }

    /// The kind named `name` in the JSON format.
    pub fn parse(name: &str) -> Option<ExportKind> {
        Some(match name {
            "component" => ExportKind::Component,
            "module" => ExportKind::Module,
            "function" => ExportKind::Function,
            "class" => ExportKind::Class,
            "value" => ExportKind::Value,
            _ => return None,
        })
    }
}

/// One export of a set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportDescription {
    /// The name JS imports it by.
    pub name: String,
    /// What it is.
    pub kind: ExportKind,
}

/// A file a set ships ([`Registry::assets`], [`Registry::assets_for`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetDescription {
    /// Its path among the app's assets (`@gallery-native/logo@2x.png`).
    pub path: String,
    /// The file, where the set's crate was built.
    pub source: String,
    /// The targets it is for; none: every target.
    pub targets: Vec<crate::platform::Os>,
}

/// A UI set as data: everything the toolchain reads from a [`Registry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetDescription {
    /// The specifier apps import it by (`nsh/base`, `gallery/native`).
    pub specifier: String,
    /// Its exports, each name once, in the order a module declares them.
    pub exports: Vec<ExportDescription>,
    /// The TypeScript declarations of its components, modules and classes
    /// ([`super::declarations`]); the values it re-exports are declared by
    /// the runtime that makes them.
    pub declarations: String,
    /// The runtime values it exports as they are ([`Registry::reexport`]).
    pub reexported_values: Vec<String>,
    /// The runtime types it exports as they are ([`Registry::reexport`]).
    pub reexported_types: Vec<String>,
    /// The values the runtime makes for it ([`Registry::native_values`]).
    pub native_values: Vec<String>,
    /// The files it ships.
    pub assets: Vec<AssetDescription>,
    /// The exports TS sees without a doc comment ([`Registry::undocumented`]),
    /// which the toolchain warns of.
    pub undocumented: Vec<String>,
}

impl SetDescription {
    /// The description of `registry`, if it is a set apps import (it has a
    /// specifier). A file whose path the build did not keep is left out;
    /// the description to ship files from is `SetDescription::from`, which
    /// refuses one.
    pub fn of(registry: &Registry) -> Option<SetDescription> {
        let specifier = registry.specifier()?;
        let specs = registry.specs();
        let modules = registry.module_specs();
        let mut exports: Vec<ExportDescription> = Vec::new();
        let mut add = |name: &str, kind: ExportKind| {
            if !exports.iter().any(|e| e.name == name) {
                exports.push(ExportDescription {
                    name: name.to_owned(),
                    kind,
                });
            }
        };
        for spec in &specs {
            add(&spec.export, ExportKind::Component);
        }
        for m in &modules {
            if specs.iter().any(|s| s.export == m.name)
                || (!m.flat && registry.function_members(m.name).is_some())
            {
                continue;
            }
            if m.flat {
                for f in &m.functions {
                    add(f.name, ExportKind::Function);
                }
                for constant in &m.constants {
                    add(constant.name, ExportKind::Value);
                }
            } else {
                add(m.name, ExportKind::Module);
            }
        }
        for class in registry
            .class_specs()
            .into_iter()
            .filter(|c| !c.def.interface)
        {
            add(class.name, ExportKind::Class);
        }
        for value in registry.value_specs() {
            add(value.name, ExportKind::Value);
        }
        let (values, types) = registry.reexports();
        for value in values.iter().chain(registry.native_value_names()) {
            add(value, ExportKind::Value);
        }
        let strings = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        Some(SetDescription {
            specifier: specifier.to_owned(),
            exports,
            declarations: super::declarations(registry, &[]),
            reexported_values: strings(values),
            reexported_types: strings(types),
            native_values: strings(registry.native_value_names()),
            // The JSX compiler of the web runtime describes sets in a
            // release build that keeps no paths and ships no files: what
            // it reads are the exports, so a file without a path is left
            // out here. What the toolchain ships files from,
            // `From<&Registry>` and so `Description::of`, refuses one.
            assets: registry
                .scoped_asset_files()
                .filter_map(|(targets, file)| {
                    Some(AssetDescription {
                        path: file.path().to_owned(),
                        source: file.source?.to_owned(),
                        targets: targets.to_vec(),
                    })
                })
                .collect(),
            undocumented: registry.undocumented(),
        })
    }

    /// The names of the exports of `kind`.
    pub fn exports_of(&self, kind: ExportKind) -> impl Iterator<Item = &str> {
        self.exports
            .iter()
            .filter(move |e| e.kind == kind)
            .map(|e| e.name.as_str())
    }

    fn to_value(&self) -> Value {
        json!({
            "specifier": self.specifier,
            "exports": self.exports.iter().map(|e| json!({
                "name": e.name,
                "kind": e.kind.as_str(),
            })).collect::<Vec<_>>(),
            "declarations": self.declarations,
            "reexports": {
                "values": self.reexported_values,
                "types": self.reexported_types,
            },
            "native_values": self.native_values,
            "assets": self.assets.iter().map(|a| json!({
                "path": a.path,
                "source": a.source,
                "targets": a.targets.iter().map(|t| t.name()).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "undocumented": self.undocumented,
        })
    }

    fn from_value(value: &Value, at: &str) -> Result<SetDescription, String> {
        let set = object(value, at)?;
        let specifier = string(set, "specifier", at)?;
        if specifier.is_empty() {
            return Err(format!("{at}.specifier is empty"));
        }
        let at = format!("{at} ({specifier})");
        let exports = array(set, "exports", &at)?
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let at = format!("{at}.exports[{i}]");
                let e = object(e, &at)?;
                let kind = string(e, "kind", &at)?;
                Ok(ExportDescription {
                    name: string(e, "name", &at)?,
                    kind: ExportKind::parse(&kind)
                        .ok_or_else(|| format!("{at}.kind: unknown kind {kind:?}"))?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let reexports = object(
            set.get("reexports")
                .ok_or_else(|| format!("{at}: no reexports"))?,
            &format!("{at}.reexports"),
        )?;
        let assets = array(set, "assets", &at)?
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let at = format!("{at}.assets[{i}]");
                let a = object(a, &at)?;
                // A description from before `assets_for` has no targets:
                // every target.
                let targets = match a.get("targets") {
                    None => Vec::new(),
                    Some(_) => strings(a, "targets", &at)?
                        .iter()
                        .map(|name| {
                            crate::platform::Os::from_name(name)
                                .ok_or_else(|| format!("{at}: unknown target {name}"))
                        })
                        .collect::<Result<Vec<_>, String>>()?,
                };
                Ok(AssetDescription {
                    path: string(a, "path", &at)?,
                    source: string(a, "source", &at)?,
                    targets,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(SetDescription {
            specifier,
            exports,
            declarations: string(set, "declarations", &at)?,
            reexported_values: strings(reexports, "values", &format!("{at}.reexports"))?,
            reexported_types: strings(reexports, "types", &format!("{at}.reexports"))?,
            native_values: strings(set, "native_values", &at)?,
            assets,
            undocumented: strings(set, "undocumented", &at)?,
        })
    }
}

impl From<&Registry> for SetDescription {
    /// [`SetDescription::of`] a UI set, with every file it ships: the
    /// description `nsh` serves and packages the files from.
    ///
    /// # Panics
    ///
    /// When `registry` has no specifier: it is no set apps import. When
    /// the build kept no path of one of its files ([`AssetFile::source`]
    /// is `None`, a release build without nsh-core's `declarations`): the
    /// apps would ship without the file.
    ///
    /// [`AssetFile::source`]: super::AssetFile::source
    #[track_caller]
    fn from(registry: &Registry) -> Self {
        let set = SetDescription::of(registry).expect("a UI set: a registry with a specifier");
        let unknown: Vec<&str> = registry
            .asset_files()
            .filter(|file| file.source.is_none())
            .map(|file| file.uri)
            .collect();
        assert!(
            unknown.is_empty(),
            "{}: this build of UI set {} kept no path of {}; describe UI sets in a \
             development build or with nsh-core's `declarations` feature",
            unknown.join(", "),
            set.specifier,
            if unknown.len() == 1 {
                "the file"
            } else {
                "these files"
            },
        );
        set
    }
}

impl From<Registry> for SetDescription {
    /// [`SetDescription::of`] a UI set, as [`From<&Registry>`].
    #[track_caller]
    fn from(registry: Registry) -> Self {
        SetDescription::from(&registry)
    }
}

/// The document an app's describe program prints: its crates' sets, in the
/// order `nsh.json` `"rust"` lists the crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Description {
    /// The version of nsh-core that wrote it ([`VERSION`]).
    pub nsh: String,
    /// The sets.
    pub sets: Vec<SetDescription>,
}

impl Description {
    /// The description of `sets`, written by this nsh-core.
    ///
    /// # Panics
    ///
    /// When one of `sets` has no specifier (it is no UI set), or the build
    /// kept no path of one of their files (`SetDescription::from`).
    #[track_caller]
    pub fn of(sets: &[Registry]) -> Description {
        Description {
            nsh: VERSION.to_owned(),
            sets: sets
                .iter()
                .flat_map(Registry::sets)
                .map(SetDescription::from)
                .collect(),
        }
    }

    /// The document as JSON.
    pub fn to_json(&self) -> String {
        json!({
            "format": FORMAT,
            "nsh": self.nsh,
            "sets": self.sets.iter().map(SetDescription::to_value).collect::<Vec<_>>(),
        })
        .to_string()
    }

    /// Reads a document [`Description::to_json`] wrote. A document of
    /// another [`FORMAT`] is refused, saying which; whether its
    /// [`Description::nsh`] is the reader's own is the reader's call.
    pub fn from_json(text: &str) -> Result<Description, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        let doc = object(&value, "the description")?;
        let format = doc
            .get("format")
            .and_then(Value::as_u64)
            .ok_or("the description has no format")?;
        if format != u64::from(FORMAT) {
            return Err(format!(
                "the description is in format {format}, and this nsh reads format {FORMAT}"
            ));
        }
        let sets = array(doc, "sets", "the description")?
            .iter()
            .enumerate()
            .map(|(i, set)| SetDescription::from_value(set, &format!("sets[{i}]")))
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Description {
            nsh: string(doc, "nsh", "the description")?,
            sets,
        })
    }
}

/// What `#[native_module]` lists of a set it split into parts
/// (`app::__nsh_native_module_split`): the set's specifier, and each
/// part's name and function, `__set` (the rest of the function, for the
/// set as a whole) first.
#[doc(hidden)]
pub type Split = (&'static str, &'static [(&'static str, fn(&mut Registry))]);

/// A part of a UI set `#[native_module]` split: one per component its
/// function registers directly, and `__set`, the rest of the function.
/// A web runtime made for an app links each on its own
/// ([`describe_split`]).
///
/// For nsh's tools; it may change.
#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PartDescription {
    /// Its name: the component's type as registered, or `__set`.
    pub name: String,
    /// The names of the exports it registers.
    pub exports: Vec<String>,
    /// Whether it registers for the set as a whole (`__set`): an app that
    /// imports the set, or one of its submodules, in any way needs it.
    pub set_level: bool,
    /// The specifiers of the sets it serves under its set's
    /// ([`Registry::submodule`]): what an app imports from them is this
    /// part's.
    pub submodules: Vec<String>,
}

/// The parts of one of the sets of a description ([`describe_split`],
/// [`parts_from_json`]).
///
/// For nsh's tools; it may change.
#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SetParts {
    /// The set's specifier.
    pub specifier: String,
    /// Its parts, in order; none: the set is linked whole.
    pub parts: Vec<PartDescription>,
    /// Whether `#[native_module]` split the set's function, but its parts
    /// do not register what the function does as written: they are
    /// dropped, and the set is linked whole.
    pub split_changes: bool,
}

/// What an app's describe program prints: [`Description::to_json`] of the
/// sets `sets` make, with the parts of each one `split` (in the same
/// order) lists. The parts are kept only when the set they make, one after
/// the other as a web runtime that links them all makes it, describes as
/// the function's does, submodules and all, and has what the description
/// leaves out (`Registry::undescribed`); otherwise the set is written
/// with `"split_changes"`, and linked whole. The program makes the set of
/// parts again in a process of its own (`--split <index>`), so each way of
/// making a set runs once in its process.
///
/// For nsh's tools; it may change.
#[doc(hidden)]
pub fn describe_split(sets: &[fn() -> Registry], split: &[fn() -> Option<Split>]) -> String {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--split") {
        let split = args
            .next()
            .and_then(|i| split.get(i.parse::<usize>().ok()?)?());
        let made = split.map(|split| compared(&made_of_parts(split)));
        return made.unwrap_or_default().to_string();
    }
    describe_with(sets, split, |i| {
        let out = std::process::Command::new(std::env::current_exe().ok()?)
            .args(["--split", &i.to_string()])
            .stderr(std::process::Stdio::inherit())
            .output()
            .ok()?;
        out.status.success().then_some(())?;
        serde_json::from_slice(&out.stdout).ok()
    })
}

/// [`describe_split`], `parted(i)` [`compared`] of the set the parts of
/// `split[i]` make (none when making it fails).
fn describe_with(
    sets: &[fn() -> Registry],
    split: &[fn() -> Option<Split>],
    parted: impl Fn(usize) -> Option<Value>,
) -> String {
    let mut written = Vec::new();
    for (i, set) in sets.iter().enumerate() {
        let set = set();
        let described = Description::of(std::slice::from_ref(&set)).sets;
        let mut values: Vec<Value> = described.iter().map(SetDescription::to_value).collect();
        // The crate each set comes from, as a host reports it; a submodule
        // that records none counts as its parent's.
        for (value, registry) in values.iter_mut().zip(set.sets()) {
            if let Some(krate) = registry.defining_crate().or(set.defining_crate()) {
                value["crate"] = json!({ "name": krate.name, "version": krate.version });
            }
        }
        // The set's submodules follow it, each saying the set that serves
        // it: a set of `sets` may be imported by a path under another's
        // specifier too, so the paths alone cannot tell.
        for value in values.iter_mut().skip(1) {
            value["submodule_of"] = json!(described[0].specifier);
        }
        if let Some(split) = split.get(i).and_then(|split| split()) {
            if parted(i).is_some_and(|parted| parted == compared(&set)) {
                values[0]["parts"] = parts_of(split, &described)
                    .iter()
                    .map(PartDescription::to_value)
                    .collect();
            } else {
                values[0]["split_changes"] = Value::Bool(true);
            }
        }
        written.extend(values);
    }
    json!({
        "format": FORMAT,
        "nsh": VERSION,
        "sets": written,
    })
    .to_string()
}

/// What the describe program compares of a set made two ways: its
/// description, submodules and all, and what the description leaves out
/// ([`Registry::undescribed`]).
fn compared(set: &Registry) -> Value {
    let described = Description::of(std::slice::from_ref(set)).sets;
    json!({
        "sets": described.iter().map(SetDescription::to_value).collect::<Vec<_>>(),
        "undescribed": set.undescribed(),
    })
}

/// The set the parts of `split` make, one after the other.
fn made_of_parts((specifier, parts): Split) -> Registry {
    let mut set = Registry::ui_set(specifier);
    for (_, register) in parts {
        register(&mut set);
    }
    set
}

/// The parts `split` lists of the set `described` (its description, then
/// its submodules'): a component's part exports what it registers into a
/// set alone; `__set` the rest, with the submodules.
fn parts_of((specifier, parts): Split, described: &[SetDescription]) -> Vec<PartDescription> {
    let Some((set, submodules)) = described.split_first() else {
        return Vec::new();
    };
    let mut out: Vec<PartDescription> = parts
        .iter()
        .map(|&(name, register)| {
            let mut part = PartDescription {
                name: name.to_owned(),
                ..PartDescription::default()
            };
            if name == "__set" {
                part.set_level = true;
                part.submodules = submodules.iter().map(|s| s.specifier.clone()).collect();
            } else {
                let mut alone = Registry::ui_set(specifier);
                register(&mut alone);
                part.exports = SetDescription::of(&alone)
                    .map(|s| s.exports.into_iter().map(|e| e.name).collect())
                    .unwrap_or_default();
            }
            part
        })
        .collect();
    let taken: Vec<String> = out.iter().flat_map(|p| p.exports.clone()).collect();
    if let Some(rest) = out.iter_mut().find(|p| p.set_level) {
        rest.exports = set
            .exports
            .iter()
            .map(|e| e.name.clone())
            .filter(|e| !taken.contains(e))
            .collect();
    }
    out
}

/// The parts of the sets of a description [`describe_split`] wrote, of
/// those that have parts or `"split_changes"`, in order.
///
/// For nsh's tools; it may change.
#[doc(hidden)]
pub fn parts_from_json(text: &str) -> Result<Vec<SetParts>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let doc = object(&value, "the description")?;
    let mut out = Vec::new();
    for (i, set) in array(doc, "sets", "the description")?.iter().enumerate() {
        let at = format!("sets[{i}]");
        let set = object(set, &at)?;
        let split_changes = match set.get("split_changes") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| format!("{at}.split_changes is not a boolean"))?,
        };
        let parts = match set.get("parts") {
            None => Vec::new(),
            Some(_) => array(set, "parts", &at)?
                .iter()
                .enumerate()
                .map(|(i, p)| PartDescription::from_value(p, &format!("{at}.parts[{i}]")))
                .collect::<Result<Vec<_>, String>>()?,
        };
        if parts.is_empty() && !split_changes {
            continue;
        }
        out.push(SetParts {
            specifier: string(set, "specifier", &at)?,
            parts,
            split_changes,
        });
    }
    Ok(out)
}

/// For each set of a description [`describe_split`] wrote, in order, the
/// specifier of the set of its list that serves it as a submodule
/// ([`Registry::submodule`], directly or under another submodule); `None`
/// for a set of the list itself.
///
/// For nsh's tools; it may change.
#[doc(hidden)]
pub fn submodules_from_json(text: &str) -> Result<Vec<Option<String>>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let doc = object(&value, "the description")?;
    array(doc, "sets", "the description")?
        .iter()
        .enumerate()
        .map(|(i, set)| {
            let at = format!("sets[{i}]");
            let set = object(set, &at)?;
            match set.get("submodule_of") {
                None => Ok(None),
                Some(_) => string(set, "submodule_of", &at).map(Some),
            }
        })
        .collect()
}

/// The crate a set of a description comes from ([`describe_split`],
/// [`crates_from_json`]): its package name and version, as
/// `Registry::defining_crate` records them.
///
/// For nsh's tools; it may change.
#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SetCrateDescription {
    /// The set's specifier.
    pub specifier: String,
    /// The crate's package name (`acme-ui`).
    pub name: String,
    /// The crate's version (`0.3.1`).
    pub version: String,
}

/// The crates of the sets of a description [`describe_split`] wrote, of
/// those that record one, in order. A description written before sets
/// carried their crate has none.
///
/// For nsh's tools; it may change.
#[doc(hidden)]
pub fn crates_from_json(text: &str) -> Result<Vec<SetCrateDescription>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let doc = object(&value, "the description")?;
    let mut out = Vec::new();
    for (i, set) in array(doc, "sets", "the description")?.iter().enumerate() {
        let at = format!("sets[{i}]");
        let set = object(set, &at)?;
        let Some(krate) = set.get("crate") else {
            continue;
        };
        let krate = object(krate, &format!("{at}.crate"))?;
        out.push(SetCrateDescription {
            specifier: string(set, "specifier", &at)?,
            name: string(krate, "name", &format!("{at}.crate"))?,
            version: string(krate, "version", &format!("{at}.crate"))?,
        });
    }
    Ok(out)
}

impl PartDescription {
    fn to_value(&self) -> Value {
        json!({
            "name": self.name,
            "exports": self.exports,
            "set_level": self.set_level,
            "submodules": self.submodules,
        })
    }

    fn from_value(value: &Value, at: &str) -> Result<PartDescription, String> {
        let p = object(value, at)?;
        Ok(PartDescription {
            name: string(p, "name", at)?,
            exports: strings(p, "exports", at)?,
            set_level: match p.get("set_level") {
                None => false,
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| format!("{at}.set_level is not a boolean"))?,
            },
            submodules: match p.get("submodules") {
                None => Vec::new(),
                Some(_) => strings(p, "submodules", at)?,
            },
        })
    }
}

fn object<'v>(value: &'v Value, at: &str) -> Result<&'v Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{at} is not an object"))
}

fn string(object: &Map<String, Value>, key: &str, at: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("{at}: no string {key}"))
}

fn array<'v>(object: &'v Map<String, Value>, key: &str, at: &str) -> Result<&'v [Value], String> {
    object
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{at}: no list {key}"))
}

fn strings(object: &Map<String, Value>, key: &str, at: &str) -> Result<Vec<String>, String> {
    array(object, key, at)?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{at}.{key}: not a list of strings"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::*;

    #[class(interface)]
    struct Capability;

    #[class]
    impl Capability {
        pub(crate) fn is_live(&self) -> bool {
            true
        }
    }

    #[class]
    struct ClassValue;

    #[class]
    impl ClassValue {
        pub(crate) fn value(&self) -> u32 {
            1
        }
    }

    #[test]
    fn interface_classes_keep_their_types_without_a_runtime_value_export() {
        let mut registry = Registry::ui_set("test/class-description");
        registry.class::<Capability>().class::<ClassValue>();
        let described = SetDescription::of(&registry).unwrap();
        assert_eq!(
            described.exports_of(ExportKind::Class).collect::<Vec<_>>(),
            ["ClassValue"]
        );
        assert!(
            described
                .declarations
                .contains("export interface Capability")
        );
        assert!(described.declarations.contains("isLive(): boolean;"));
        assert!(
            described
                .declarations
                .contains("export declare class ClassValue")
        );
        assert!(described.declarations.contains("value(): number;"));
        let round_trip = Description::from_json(&Description::of(&[registry]).to_json()).unwrap();
        assert_eq!(round_trip.sets[0], described);
    }

    /// A component of the test set.
    #[component]
    fn Badge() -> impl IntoElement {
        view()
    }

    #[component]
    fn Plain() -> impl IntoElement {
        view()
    }

    #[crate::element::module]
    struct FlatWithConstants;

    #[crate::element::module(flat)]
    impl FlatWithConstants {
        /// A documented constant exported flat.
        pub(crate) const ERROR_CODE: &'static str = "ERR_EXAMPLE";
        /// A documented function exported flat.
        pub(crate) fn ping() -> bool {
            true
        }
    }

    #[crate::element::module]
    struct FlatConstantsOnly;

    #[crate::element::module(flat)]
    impl FlatConstantsOnly {
        /// A documented constant from a constants-only flat module.
        pub(crate) const FLAG: bool = true;
    }

    fn set() -> Registry {
        let mut r = Registry::ui_set("test/description");
        r.register::<Badge>();
        r.reexport(&["safeArea"], &["Insets"]);
        r.native_values(&["Stack"]);
        r
    }

    #[test]
    fn a_set_is_described_by_its_exports_and_declarations() {
        let set = SetDescription::of(&set()).unwrap();
        assert_eq!(set.specifier, "test/description");
        let exports: Vec<(&str, ExportKind)> = set
            .exports
            .iter()
            .map(|e| (e.name.as_str(), e.kind))
            .collect();
        assert_eq!(
            exports,
            [
                ("Badge", ExportKind::Component),
                ("safeArea", ExportKind::Value),
                ("Stack", ExportKind::Value),
            ]
        );
        assert_eq!(
            set.exports_of(ExportKind::Component).collect::<Vec<_>>(),
            ["Badge"]
        );
        assert_eq!(
            set.declarations,
            crate::element::declarations(&self::set(), &[])
        );
        assert_eq!(set.reexported_values, ["safeArea"]);
        assert_eq!(set.reexported_types, ["Insets"]);
        assert_eq!(set.native_values, ["Stack"]);
        assert!(set.undocumented.is_empty());
        // What TS sees without a doc comment, which `nsh` warns of.
        let mut plain = Registry::ui_set("test/plain");
        plain.register::<Plain>();
        assert_eq!(SetDescription::of(&plain).unwrap().undocumented, ["Plain"]);
        // A registry of no set has no description.
        assert!(SetDescription::of(&Registry::new()).is_none());
    }

    #[test]
    fn a_flat_module_describes_its_constants() {
        let mut r = Registry::ui_set("test/flat");
        r.module::<FlatWithConstants>()
            .module::<FlatConstantsOnly>();
        let set = SetDescription::of(&r).unwrap();
        let exports: Vec<(&str, ExportKind)> = set
            .exports
            .iter()
            .map(|e| (e.name.as_str(), e.kind))
            .collect();
        assert_eq!(
            exports,
            [
                ("FLAG", ExportKind::Value),
                ("ping", ExportKind::Function),
                ("ERROR_CODE", ExportKind::Value),
            ]
        );
        assert!(
            set.declarations
                .contains("export declare const ERROR_CODE: string;"),
            "{}",
            set.declarations
        );
        assert!(
            set.declarations
                .contains("export declare const FLAG: boolean;"),
            "{}",
            set.declarations
        );
        let json = Description::of(&[r]).to_json();
        assert_eq!(Description::from_json(&json).unwrap().sets, [set]);
    }

    #[test]
    fn a_description_survives_json() {
        let mut description = Description::of(&[set()]);
        description.sets[0].assets.push(AssetDescription {
            path: "@app/logo@2x.png".into(),
            source: "C:\\app\\assets\\logo@2x.png".into(),
            targets: Vec::new(),
        });
        description.sets[0].assets.push(AssetDescription {
            path: "@app/zh-CN.json".into(),
            source: "C:\\app\\assets\\zh-CN.json".into(),
            targets: vec![crate::platform::Os::Web],
        });
        let json = description.to_json();
        assert_eq!(Description::from_json(&json).unwrap(), description);
        assert_eq!(description.nsh, VERSION);
    }

    /// A description from before `assets_for` has no `targets`: its files
    /// are for every target.
    #[test]
    fn an_asset_without_targets_is_for_every_target() {
        let mut description = Description::of(&[set()]);
        description.sets[0].assets.push(AssetDescription {
            path: "@app/logo@2x.png".into(),
            source: "/app/assets/logo@2x.png".into(),
            targets: Vec::new(),
        });
        let mut json: Value = serde_json::from_str(&description.to_json()).unwrap();
        let asset = json["sets"][0]["assets"][0].as_object_mut().unwrap();
        assert!(asset.remove("targets").is_some());
        let parsed = Description::from_json(&json.to_string()).unwrap();
        assert_eq!(parsed, description);
    }

    /// A set with a file whose path the build did not keep (a release
    /// build without `declarations`).
    fn set_with_a_file_without_a_path() -> Registry {
        use super::super::{AssetFile, AssetKind};
        static FILES: &[AssetFile] = &[
            AssetFile {
                uri: "asset:/@app/a.png",
                source: Some("/app/assets/a.png"),
                kind: AssetKind::Image,
            },
            AssetFile {
                uri: "asset:/@app/b.png",
                source: None,
                kind: AssetKind::Image,
            },
        ];
        let mut registry = Registry::ui_set("test/paths");
        registry.assets(FILES);
        registry
    }

    /// The description the toolchain ships a set's files from refuses a
    /// file without a path, naming it, rather than leaving it out of the
    /// app.
    #[test]
    fn a_file_without_a_path_fails_the_description() {
        let registry = set_with_a_file_without_a_path();
        for describe in [
            (|r: &Registry| drop(SetDescription::from(r))) as fn(&Registry),
            |r: &Registry| drop(Description::of(std::slice::from_ref(r))),
        ] {
            let panic =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| describe(&registry)))
                    .unwrap_err();
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or_default();
            assert!(message.contains("asset:/@app/b.png"), "{message}");
            assert!(!message.contains("asset:/@app/a.png"), "{message}");
            assert!(message.contains("`declarations`"), "{message}");
        }
    }

    /// Files with their paths are described with them.
    #[test]
    fn files_with_a_path_are_described() {
        use super::super::{AssetFile, AssetKind};
        static FILES: &[AssetFile] = &[AssetFile {
            uri: "asset:/@app/a.png",
            source: Some("/app/assets/a.png"),
            kind: AssetKind::Image,
        }];
        let mut registry = Registry::ui_set("test/paths");
        registry.assets(FILES);
        let set = SetDescription::from(&registry);
        let described: Vec<_> = set
            .assets
            .iter()
            .map(|a| (a.path.as_str(), a.source.as_str()))
            .collect();
        assert_eq!(described, [("@app/a.png", "/app/assets/a.png")]);
    }

    /// [`SetDescription::of`] serves the JSX compiler of the web runtime,
    /// a release build without paths that ships no files: it describes the
    /// exports and leaves such files out.
    #[test]
    fn the_compilers_description_leaves_out_files_without_a_path() {
        let set = SetDescription::of(&set_with_a_file_without_a_path()).unwrap();
        let described: Vec<_> = set.assets.iter().map(|a| a.path.as_str()).collect();
        assert_eq!(described, ["@app/a.png"]);
    }

    #[test]
    fn assets_for_scopes_files_to_targets() {
        use super::super::{AssetFile, AssetKind};
        use crate::platform::Os;
        static ALL: &[AssetFile] = &[AssetFile {
            uri: "asset:/@app/a.png",
            source: Some("/app/assets/a.png"),
            kind: AssetKind::Image,
        }];
        static WEB: &[AssetFile] = &[AssetFile {
            uri: "asset:/@app/zh-CN.json",
            source: Some("/app/assets/zh-CN.json"),
            kind: AssetKind::File,
        }];
        let mut registry = Registry::ui_set("test/assets");
        registry.assets(ALL).assets_for(&[Os::Web], WEB);
        let set = SetDescription::of(&registry).unwrap();
        let scoped: Vec<_> = set
            .assets
            .iter()
            .map(|a| (a.path.as_str(), a.targets.as_slice()))
            .collect();
        assert_eq!(
            scoped,
            [("@app/a.png", &[][..]), ("@app/zh-CN.json", &[Os::Web][..])]
        );
        // Every file stays among `asset_files`, whatever its targets.
        assert_eq!(registry.asset_files().count(), 2);
    }

    #[test]
    fn another_format_or_a_broken_document_is_refused() {
        let json = Description::of(&[set()]).to_json();
        let mut value: Value = serde_json::from_str(&json).unwrap();
        value["format"] = (FORMAT + 1).into();
        let error = Description::from_json(&value.to_string()).unwrap_err();
        assert!(error.contains(&format!("format {}", FORMAT + 1)), "{error}");
        value["format"] = FORMAT.into();
        value["sets"][0]["exports"][0]["kind"] = "widget".into();
        let error = Description::from_json(&value.to_string()).unwrap_err();
        assert!(
            error.contains("sets[0] (test/description).exports[0].kind: unknown kind \"widget\""),
            "{error}"
        );
        assert!(
            Description::from_json("{")
                .unwrap_err()
                .starts_with("not JSON")
        );
        assert!(
            Description::from_json("{}")
                .unwrap_err()
                .contains("no format")
        );
    }

    /// A part of a [`SetParts`].
    fn part(name: &str, exports: &[&str], set_level: bool, submodules: &[&str]) -> PartDescription {
        PartDescription {
            name: name.into(),
            exports: exports.iter().map(|e| (*e).to_owned()).collect(),
            set_level,
            submodules: submodules.iter().map(|e| (*e).to_owned()).collect(),
        }
    }

    /// The rest of the function of the test's split set: a value and a
    /// submodule.
    fn rest(r: &mut Registry) {
        let mut charts = Registry::ui_set("test/split/charts");
        charts.register::<Plain>();
        r.native_values(&["Stack"]).submodule(charts);
    }

    fn badges(r: &mut Registry) {
        r.register::<Badge>();
    }

    /// The set of the test as its function makes it.
    fn whole() -> Registry {
        let mut set = Registry::ui_set("test/split");
        set.register::<Badge>();
        rest(&mut set);
        set
    }

    /// `whole` in parts, as `#[native_module]` splits it.
    fn split() -> Option<Split> {
        Some(("test/split", &[("__set", rest), ("Badge", badges)]))
    }

    /// `describe_split` of `sets` and `split`, each set of parts made in
    /// this process (none for `fails`).
    fn describe(sets: &[fn() -> Registry], split: &[fn() -> Option<Split>]) -> String {
        describe_with(sets, split, |i| {
            let (specifier, parts) = split[i]()?;
            (specifier != "test/fails").then(|| compared(&made_of_parts((specifier, parts))))
        })
    }

    /// The describe program keeps the parts of a set only when they
    /// register what its function does: the parts' description is the
    /// set's, submodules and all, and so is what it leaves out (a setup).
    /// Otherwise, or when making the parts fails, the set is described
    /// whole, saying so. A component's part
    /// exports what it registers, `__set` the rest. The document reads as
    /// before.
    #[test]
    fn a_split_set_keeps_its_parts_only_when_they_register_the_same() {
        fn none() -> Option<Split> {
            None
        }
        fn other() -> Option<Split> {
            Some(("test/split", &[("Badge", badges)]))
        }
        fn fails() -> Option<Split> {
            Some(("test/fails", &[("Badge", badges)]))
        }
        fn set_up(r: &mut Registry) {
            rest(r);
            r.setup(|| {});
        }
        fn setup() -> Option<Split> {
            Some(("test/split", &[("__set", set_up), ("Badge", badges)]))
        }
        let sets: [fn() -> Registry; 5] = [whole, set, whole, whole, whole];
        let json = describe(&sets, &[split, none, other, fails, setup]);
        // What any reader of the format reads.
        let made: Vec<Registry> = sets.iter().map(|set| set()).collect();
        assert_eq!(
            Description::from_json(&json).unwrap(),
            Description::of(&made)
        );
        let changes = SetParts {
            specifier: "test/split".into(),
            parts: Vec::new(),
            split_changes: true,
        };
        assert_eq!(
            parts_from_json(&json).unwrap(),
            [
                SetParts {
                    specifier: "test/split".into(),
                    parts: vec![
                        part("__set", &["Stack"], true, &["test/split/charts"]),
                        part("Badge", &["Badge"], false, &[]),
                    ],
                    split_changes: false,
                },
                changes.clone(),
                changes.clone(),
                changes,
            ]
        );
        // A set not split, and a description without parts, have none.
        let plain = Description::of(&[whole()]).to_json();
        assert!(parts_from_json(&plain).unwrap().is_empty());
        let value: serde_json::Value = serde_json::from_str(&describe(&[set], &[none])).unwrap();
        assert!(value["sets"][0].get("parts").is_none());
        assert!(value["sets"][0].get("split_changes").is_none());
    }

    /// Each set says the crate it comes from, a submodule its parent's
    /// unless it records its own; a set that records none says nothing, and
    /// the document reads as before.
    #[test]
    fn sets_say_the_crate_they_come_from() {
        fn defined() -> Registry {
            let mut set = whole();
            set.defined_by(crate::element::SetCrate::new("acme-ui", "0.3.1"));
            set
        }
        let json = describe(&[defined, set], &[split, split]);
        let krate = |specifier: &str| SetCrateDescription {
            specifier: specifier.into(),
            name: "acme-ui".into(),
            version: "0.3.1".into(),
        };
        assert_eq!(
            crates_from_json(&json).unwrap(),
            [krate("test/split"), krate("test/split/charts")]
        );
        assert_eq!(
            Description::from_json(&json).unwrap(),
            Description::of(&[defined(), set()])
        );
        assert!(
            crates_from_json(&Description::of(&[whole()]).to_json())
                .unwrap()
                .is_empty()
        );
        let mut broken: serde_json::Value = serde_json::from_str(&json).unwrap();
        broken["sets"][0]["crate"]
            .as_object_mut()
            .unwrap()
            .remove("name");
        assert!(crates_from_json(&broken.to_string()).is_err());
    }

    /// Each submodule says the set of the list that serves it, nested ones
    /// too, so a set of the list imported by a path under another's
    /// specifier is still a set of its own; a description without
    /// submodules has none.
    #[test]
    fn submodules_say_the_set_that_serves_them() {
        fn nested() -> Registry {
            let mut deep = Registry::ui_set("test/split/charts/deep");
            deep.register::<Plain>();
            let mut charts = Registry::ui_set("test/split/charts");
            charts.submodule(deep);
            let mut set = Registry::ui_set("test/split");
            set.submodule(charts);
            set
        }
        fn under() -> Registry {
            Registry::ui_set("test/split/extra")
        }
        fn none() -> Option<Split> {
            None
        }
        let json = describe(&[nested, under, whole], &[none, none, split]);
        let of = |s: &str| Some(s.to_owned());
        assert_eq!(
            submodules_from_json(&json).unwrap(),
            [
                None,
                of("test/split"),
                of("test/split"),
                None,
                None,
                of("test/split"),
            ]
        );
        // What any reader of the format reads.
        assert_eq!(
            Description::from_json(&json).unwrap(),
            Description::of(&[nested(), under(), whole()])
        );
        let plain = Description::of(&[whole()]).to_json();
        assert_eq!(submodules_from_json(&plain).unwrap(), [None, None]);
        let mut broken: serde_json::Value = serde_json::from_str(&json).unwrap();
        broken["sets"][1]["submodule_of"] = 1.into();
        assert!(submodules_from_json(&broken.to_string()).is_err());
    }

    /// A part written without what a later format added reads as one with
    /// no set-level registration.
    #[test]
    fn a_part_without_later_keys_is_read() {
        let json = describe(&[whole], &[split]);
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let badge = value["sets"][0]["parts"][1].as_object_mut().unwrap();
        badge.remove("set_level");
        badge.remove("submodules");
        let read = parts_from_json(&value.to_string()).unwrap();
        assert_eq!(read[0].parts[1], part("Badge", &["Badge"], false, &[]));
    }
}
