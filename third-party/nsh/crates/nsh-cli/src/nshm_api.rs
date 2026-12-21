//! What a package uses of the API of each Rust nshm it requires, and the
//! lowest version of that nshm that offers it, read from the API record the
//! nshm ships (`nsh compat record`, [`crate::compat`]).
//!
//! The bundle tells what the app uses ([`nsh_bundler::NativeUse`]): the
//! exports it imports, the props it passes each component and the members
//! it reads off each export. Each use is looked up in the declarations the
//! record ships (`nsh-api/types/`) by the names the declarations generator
//! gives them, together with the types it takes and returns: an object a
//! function returns or an event hands over may be used in any way, so
//! those types count whole, and so does a class, whose objects escape
//! through its members. What the bundle cannot tell (a spread, a computed
//! key, a module taken whole) counts as every name there, and a file the
//! record has no declarations for as every name of it. The lowest version
//! is the newest version among the names used, and no lower than the
//! oldest version of the line a requirement takes (`^0.3.4` takes `0.3.0`
//! and newer): hosts on another line refuse the package anyway (a caret on
//! the version numbers), so a name dated before the line began counts
//! from its start. A record cannot date what it has no name for (a member
//! declared inline counts as its export's, a value added to an existing
//! type), nor a change in behavior.
//!
//! `nsh publish` fails when a package requires less than that lowest
//! version, and says when it could require less ([`check_requires`]).
//! `nsh check` warns when `nsh.json` accepts versions below it
//! ([`check_dependencies`]). Both warn of a Git nshm locked at a commit
//! that is not its version's tag, which hosts cannot tell from the tag.
//! An nshm that ships no record changes nothing but a note.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::Context as _;
use nsh_bundler::{Imported, NativeUse};
use nsh_package::NshmRequirement;
use semver::Version;

use crate::{compat, nshm::LockedRust};

/// The API record of an nshm: the version that first offered each name,
/// and the declarations it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    since: BTreeMap<String, Version>,
    /// The declarations of each file of `nsh-api/types/`, by path
    /// (`<specifier>.d.ts`).
    files: BTreeMap<String, BTreeMap<String, Declared>>,
}

/// A declaration of the record, by the names it refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Declared {
    /// What it is ([`nsh_js::surface::Declaration::kind`]).
    kind: &'static str,
    /// What its head refers to (`extends`).
    head: BTreeSet<String>,
    /// What each member refers to; a declaration that is not a container
    /// has itself as its only member, `""`.
    members: BTreeMap<String, BTreeSet<String>>,
    /// What each member of the object types written inline in a constant
    /// refers to (`const X: … & { m(): T }`), which the record has no
    /// names for.
    inline: BTreeMap<String, BTreeSet<String>>,
}

impl Declared {
    /// Whether it is a type that what an app uses may refer to.
    fn is_type(&self) -> bool {
        matches!(self.kind, "interface" | "class" | "type" | "enum")
    }

    /// Whether it is a value an app may import.
    fn is_value(&self) -> bool {
        matches!(self.kind, "const" | "function" | "class" | "enum")
    }

    /// Its members named `member`, an accessor's and a static's too
    /// (`get m`, `static m`).
    fn members_named<'d>(
        &'d self,
        member: &'d str,
    ) -> impl Iterator<Item = (&'d str, &'d BTreeSet<String>)> {
        self.members.iter().filter_map(move |(name, refers)| {
            let bare = name.rsplit(' ').next().unwrap_or(name);
            (bare == member).then_some((name.as_str(), refers))
        })
    }
}

/// The declarations of `text`, a declaration file, by what they refer to.
fn declared(text: &str) -> BTreeMap<String, Declared> {
    nsh_js::surface::declarations(text)
        .into_iter()
        .map(|(name, d)| {
            let members: BTreeMap<String, BTreeSet<String>> = d
                .members
                .iter()
                .map(|(member, texts)| {
                    (
                        member.clone(),
                        texts.iter().flat_map(|t| words(t)).collect(),
                    )
                })
                .collect();
            let inline = match (d.kind, d.members.get("")) {
                ("const", Some(texts)) => texts.iter().flat_map(|t| inline_members(t)).collect(),
                _ => BTreeMap::new(),
            };
            let declared = Declared {
                kind: d.kind,
                head: words(&d.header),
                members,
                inline,
            };
            (name, declared)
        })
        .collect()
}

/// The identifiers `text` spells outside its strings.
fn words(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    for c in text.chars().chain([' ']) {
        if let Some(q) = quote {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                _ if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        if c.is_alphanumeric() || c == '_' || c == '$' {
            word.push(c);
            continue;
        }
        if word.starts_with(|c: char| !c.is_ascii_digit()) {
            out.insert(std::mem::take(&mut word));
        }
        word.clear();
        if matches!(c, '"' | '\'' | '`') {
            quote = Some(c);
        }
    }
    out
}

/// The members of the object types written inline in `text`, a constant's
/// declaration, by what each refers to.
fn inline_members(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut bodies = String::new();
    let (mut depth, mut start, mut quote) = (0usize, 0, None);
    for (i, c) in text.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '{' => {
                if depth == 0 {
                    start = i + 1;
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    bodies.push_str(&text[start..i]);
                    bodies.push_str(";\n");
                }
            }
            _ => {}
        }
    }
    if bodies.is_empty() {
        return BTreeMap::new();
    }
    let object = format!("interface Inline {{\n{bodies}}}\n");
    nsh_js::surface::declarations(&object)
        .remove("Inline")
        .map(|d| {
            d.members
                .into_iter()
                .map(|(member, texts)| (member, texts.iter().flat_map(|t| words(t)).collect()))
                .collect()
        })
        .unwrap_or_default()
}

impl Record {
    /// The record the crate in `dir` ships: `None` when it has none.
    pub(crate) fn read(dir: &Path) -> anyhow::Result<Option<Self>> {
        let dir = dir.join(compat::DIR);
        let path = dir.join(compat::SINCE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let mut types = Vec::new();
        let types_dir = dir.join(compat::TYPES);
        if types_dir.is_dir() {
            compat::read_types(&types_dir, "", &mut types)?;
        }
        Self::parse(&text, &types)
            .with_context(|| crate::ui::path(&path))
            .map(Some)
    }

    /// The record of `since.txt`'s text `since`, which names the
    /// declarations of `types` (`nsh-api/types/`, by path).
    fn parse(since: &str, types: &[(String, String)]) -> anyhow::Result<Self> {
        let since = compat::parse_since(since)?
            .into_iter()
            .map(|(name, version)| {
                let version = Version::parse(&version).expect("parse_since checks versions");
                (name, numbers(&version))
            })
            .collect();
        let files = types
            .iter()
            .map(|(path, text)| (path.clone(), declared(text)))
            .collect();
        Ok(Record { since, files })
    }

    /// The names of the record that a bundle using `uses` uses of the
    /// nshm whose specifier is `module` (its submodules are under it).
    fn used(&self, module: &str, uses: &NativeUse) -> BTreeSet<&str> {
        let mut walk = Walk {
            record: self,
            out: BTreeSet::new(),
            whole: BTreeSet::new(),
        };
        for (specifier, imported) in &uses.imports {
            if !(specifier == module || is_under(specifier, module)) {
                continue;
            }
            let file = format!("{specifier}.d.ts");
            let Imported::Names(exports) = imported else {
                walk.file(&file);
                continue;
            };
            for export in exports {
                let used = |of: &BTreeMap<String, BTreeMap<String, Imported>>| {
                    of.get(specifier)
                        .and_then(|e| e.get(export))
                        .cloned()
                        .unwrap_or(Imported::All)
                };
                walk.export(&file, export, &used(&uses.props), &used(&uses.members));
            }
        }
        walk.out
    }

    /// `name`, when the record has it.
    fn name(&self, name: &str) -> Option<&str> {
        self.since.get_key_value(name).map(|(k, _)| k.as_str())
    }

    /// The names of the record that start with `prefix`.
    fn under(&self, prefix: &str) -> Vec<&str> {
        self.since
            .range::<str, _>((
                std::ops::Bound::Included(prefix),
                std::ops::Bound::Unbounded,
            ))
            .map(|(k, _)| k.as_str())
            .take_while(|k| k.starts_with(prefix))
            .collect()
    }

    /// Declaration `key` of `file`.
    fn declared(&self, file: &str, key: &str) -> Option<&Declared> {
        self.files.get(file)?.get(key)
    }

    /// The declarations of `file` named `name` (`X`, `X (namespace)`) that
    /// `keep` keeps, by key.
    fn named<'r>(
        &'r self,
        file: &str,
        name: &str,
        keep: impl Fn(&Declared) -> bool,
    ) -> Vec<&'r str> {
        let Some(declarations) = self.files.get(file) else {
            return Vec::new();
        };
        declarations
            .range::<str, _>((std::ops::Bound::Included(name), std::ops::Bound::Unbounded))
            .take_while(|(key, _)| key.starts_with(name))
            .filter(|(key, d)| {
                (key.len() == name.len() || key[name.len()..].starts_with(" (")) && keep(d)
            })
            .map(|(key, _)| key.as_str())
            .collect()
    }

    /// The types named `name` that declarations of `file` refer to, by file
    /// and key: in `file`, else in another file of the nshm, which `file`
    /// imports it from.
    fn types_named<'r>(&'r self, file: &str, name: &str) -> Vec<(&'r str, &'r str)> {
        let of = |file: &'r str| {
            self.named(file, name, Declared::is_type)
                .into_iter()
                .map(move |key| (file, key))
        };
        let Some((own, _)) = self.files.get_key_value(file) else {
            return Vec::new();
        };
        let found: Vec<_> = of(own).collect();
        if !found.is_empty() {
            return found;
        }
        self.files
            .keys()
            .filter(|f| *f != own)
            .flat_map(|f| of(f))
            .collect()
    }

    /// The lowest version of nshm `module` that offers what `uses` uses of
    /// it, for a requirement on `declared`'s line ([`floor`]).
    pub(crate) fn lowest(&self, module: &str, uses: &NativeUse, declared: &Version) -> Lowest {
        let mut used: Vec<(String, Version)> = self
            .used(module, uses)
            .into_iter()
            .map(|name| (shown(name, module), self.since[name].clone()))
            .collect();
        used.sort_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
        let version = used
            .first()
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| Version::new(0, 0, 0))
            .max(floor(declared));
        Lowest { version, used }
    }
}

/// The names of a record that a bundle uses, as they are found.
struct Walk<'r> {
    record: &'r Record,
    out: BTreeSet<&'r str>,
    /// The declarations counted whole, as `<file>: <key>`.
    whole: BTreeSet<String>,
}

impl<'r> Walk<'r> {
    /// Name `name` of `file`, when the record has it.
    fn name(&mut self, file: &str, name: &str) {
        if let Some(name) = self.record.name(&format!("{file}: {name}")) {
            self.out.insert(name);
        }
    }

    /// Every name of `file`.
    fn file(&mut self, file: &str) {
        let record = self.record;
        self.out.extend(record.under(&format!("{file}: ")));
    }

    /// Export `export` of `file`, used with props `props` and members
    /// `members` ([`NativeUse`]).
    fn export(&mut self, file: &str, export: &str, props: &Imported, members: &Imported) {
        let record = self.record;
        if !record.files.contains_key(file) {
            // Nothing tells what its names are.
            self.file(file);
            return;
        }
        if export == "default" {
            // The generator's `declare const defaultExport: …; export
            // default defaultExport;`.
            self.name(file, export);
            self.value(file, "defaultExport", members, true);
            return;
        }
        self.name(file, export);
        let Some(key) = record
            .named(file, export, Declared::is_value)
            .first()
            .copied()
        else {
            // Not declared by the nshm (a host prop's, a value of nsh's).
            return;
        };
        let declared = &record.files[file][key];
        match declared.kind {
            // Its objects escape through its members and the functions
            // that make them: all of it.
            "class" => self.whole(file, key),
            "function" => {
                // What it takes and returns, and the members it has as a
                // namespace of the same name.
                for refers in declared.members.values() {
                    self.refer(file, refers);
                }
                let namespace = format!("{export} (namespace)");
                match members {
                    Imported::All => self.whole(file, &namespace),
                    Imported::Names(members) => {
                        for m in members {
                            self.member(file, &namespace, m);
                        }
                    }
                }
            }
            _ => {
                let component = format!("{export}Props");
                if record.declared(file, &component).is_some() {
                    match props {
                        Imported::All => self.whole(file, &component),
                        Imported::Names(props) => {
                            for p in props {
                                self.member(file, &component, p);
                            }
                        }
                    }
                }
                self.value(file, key, members, false);
            }
        }
    }

    /// The members `members` of constant `key` of `file`, found in the
    /// types it refers to (`const Haptics: HapticsModule`) or in the object
    /// types written inline in it. For the default export (`default`), a
    /// member is the flat module's export of its name first, and nothing
    /// that tells what it is counts every name of the file.
    fn value(&mut self, file: &str, key: &str, members: &Imported, default: bool) {
        let record = self.record;
        let Some(declared) = record.declared(file, key) else {
            if default {
                self.file(file);
            }
            return;
        };
        self.name(file, key);
        let types: Vec<(&str, &str)> = declared
            .members
            .values()
            .flatten()
            .flat_map(|name| record.types_named(file, name))
            .collect();
        let export = |m: &str| default && !record.named(file, m, Declared::is_value).is_empty();
        match members {
            Imported::All => {
                for (file, key) in types {
                    self.whole(file, key);
                }
                for (m, refers) in &declared.inline {
                    if export(m) {
                        self.export(file, m, &Imported::All, &Imported::All);
                    }
                    self.refer(file, refers);
                }
            }
            Imported::Names(members) => {
                for m in members {
                    let mut found = false;
                    for &(file, key) in &types {
                        let of = &record.files[file][key];
                        if of.kind == "class" {
                            self.whole(file, key);
                            found = true;
                        } else if of.members_named(m).next().is_some() {
                            self.member(file, key, m);
                            found = true;
                        }
                    }
                    if found {
                        continue;
                    }
                    if export(m) {
                        self.export(file, m, &Imported::All, &Imported::All);
                    } else if let Some(refers) = declared.inline.get(m.as_str()) {
                        // Declared inline: the record dates it as its
                        // export, and what it refers to.
                        self.refer(file, refers);
                    }
                }
            }
        }
    }

    /// Declaration `key` of `file`, every member of it, and the types they
    /// refer to.
    fn whole(&mut self, file: &str, key: &str) {
        if !self.whole.insert(format!("{file}: {key}")) {
            return;
        }
        let record = self.record;
        self.name(file, key);
        self.out.extend(record.under(&format!("{file}: {key}.")));
        if let Some(declared) = record.declared(file, key) {
            self.refer(file, &declared.head);
            for refers in declared.members.values().chain(declared.inline.values()) {
                self.refer(file, refers);
            }
        }
    }

    /// Member `member` of declaration `key` of `file` (an accessor's and a
    /// static's too), and the types it refers to: an object it returns or
    /// hands an event handler may be used in any way.
    fn member(&mut self, file: &str, key: &str, member: &str) {
        let record = self.record;
        self.name(file, key);
        let Some(declared) = record.declared(file, key) else {
            return;
        };
        for (name, refers) in declared.members_named(member) {
            self.name(file, &format!("{key}.{name}"));
            self.refer(file, refers);
        }
    }

    /// The types of the names `names`, which a declaration of `file` refers
    /// to, whole.
    fn refer(&mut self, file: &str, names: &BTreeSet<String>) {
        let record = self.record;
        for name in names {
            for (file, key) in record.types_named(file, name) {
                self.whole(file, key);
            }
        }
    }
}

/// The lowest version of an nshm that offers what a package uses of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lowest {
    pub version: Version,
    /// The names used, newest first, as messages show them.
    used: Vec<(String, Version)>,
}

impl Lowest {
    /// The names used that are newer than `version`, for a message:
    /// `GaugeProps.size (since 0.3.0)`, at most a few.
    fn newer_than(&self, version: &Version) -> String {
        const SHOWN: usize = 3;
        let newer: Vec<&(String, Version)> =
            self.used.iter().filter(|(_, v)| v > version).collect();
        let mut text: Vec<String> = newer
            .iter()
            .take(SHOWN)
            .map(|(name, v)| format!("{name} (since {v})"))
            .collect();
        if newer.len() > SHOWN {
            text.push(format!("{} more", newer.len() - SHOWN));
        }
        text.join(", ")
    }
}

/// Whether `specifier` is a submodule's of `module`.
fn is_under(specifier: &str, module: &str) -> bool {
    specifier
        .strip_prefix(module)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// `name` as a message shows it: without the file when it is the nshm's
/// root one (`GaugeProps.size`).
fn shown(name: &str, module: &str) -> String {
    name.strip_prefix(&format!("{module}.d.ts: "))
        .unwrap_or(name)
        .to_owned()
}

/// `version`'s numbers, as hosts compare them (`nsh_package::version_at_least`).
fn numbers(version: &Version) -> Version {
    Version::new(version.major, version.minor, version.patch)
}

/// The oldest version of `version`'s caret line: what a host linking any
/// version a requirement on it accepts has of every line before.
fn floor(version: &Version) -> Version {
    match (version.major, version.minor) {
        (0, 0) => Version::new(0, 0, version.patch),
        (0, minor) => Version::new(0, minor, 0),
        (major, _) => Version::new(major, 0, 0),
    }
}

/// The lowest version `req` accepts (`^1.2` → 1.2.0, `>=1, <2` → 1.0.0).
fn lower_bound(req: &semver::VersionReq) -> Version {
    use semver::Op;
    req.comparators
        .iter()
        .map(|c| {
            let (minor, patch) = (c.minor.unwrap_or(0), c.patch.unwrap_or(0));
            match c.op {
                Op::Less | Op::LessEq => Version::new(0, 0, 0),
                Op::Greater => match (c.minor, c.patch) {
                    (Some(_), Some(p)) => Version::new(c.major, minor, p + 1),
                    (Some(m), None) => Version::new(c.major, m + 1, 0),
                    _ => Version::new(c.major + 1, 0, 0),
                },
                _ => Version::new(c.major, minor, patch),
            }
        })
        .max()
        .unwrap_or_else(|| Version::new(0, 0, 0))
}

/// The warning for a Git nshm `n` locked at another commit than its
/// version's tag ([`crate::nshm::untagged_commit`]).
fn untagged(n: &LockedRust) -> Option<String> {
    let root = nsh_bundler::nshm::installed_dir()?;
    let tag = crate::nshm::untagged_commit(&root, n)?;
    let commit = n.commit.as_deref().unwrap_or_default();
    Some(format!(
        "{} {} is commit {}, not tag {tag}: hosts report both as {}, so a package's \
         requirement cannot tell them apart; tag a new version",
        n.name,
        n.version,
        &commit[..commit.len().min(7)],
        n.version
    ))
}

/// What an nshm's record says of what a package uses of it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Finding {
    /// It ships no record.
    NoRecord,
    /// It has a record, which `uses` needs `lowest` of.
    Lowest(Lowest),
}

/// What [`Record::lowest`] gives for nshm `n` for a requirement on
/// `declared`: the nshm's record read from its crate.
fn finding(n: &LockedRust, uses: &NativeUse, declared: &Version) -> anyhow::Result<Finding> {
    let Some(dir) = &n.dir else {
        return Ok(Finding::NoRecord);
    };
    Ok(match Record::read(dir)? {
        Some(record) => Finding::Lowest(record.lowest(&n.module, uses, declared)),
        None => Finding::NoRecord,
    })
}

/// `nsh publish`: checks requirements `requires`, worked out for a bundle
/// using `uses` (`None`: not read) from `linked` ([`crate::requires`]),
/// against the API records of those nshm. Fails when one requires a
/// version below the lowest that has what the package uses; says when it
/// could require less, and when an nshm ships no record.
pub(crate) fn check_requires(
    uses: Option<&NativeUse>,
    linked: &[LockedRust],
    requires: &BTreeMap<String, NshmRequirement>,
) -> anyhow::Result<()> {
    let Some(uses) = uses else {
        return Ok(());
    };
    let mut errors = Vec::new();
    for (name, requirement) in requires {
        let Some(n) = linked.iter().find(|n| &n.name == name) else {
            continue;
        };
        if let Some(warning) = untagged(n) {
            crate::ui::warn(warning);
        }
        match publish_finding(n, uses, &requirement.version) {
            Ok(Verdict::Fine) => {}
            Ok(Verdict::Note(note)) => crate::ui::note(note),
            Ok(Verdict::Error(error)) => errors.push(error),
            Err(e) => crate::ui::warn(format!(
                "{name}: its API record cannot be read, so what the package uses of it is not \
                 checked: {e:#}"
            )),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "{}\nA host that links the required version lacks what the package uses: build \
             against a version that has it (`nsh update`), or use only what the required version \
             offers",
            errors.join("\n")
        )
    }
}

/// What `nsh publish` says of a requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Fine,
    Note(String),
    Error(String),
}

/// What `nsh publish` says of a requirement on `required` of nshm `n`,
/// for a bundle using `uses`.
fn publish_finding(n: &LockedRust, uses: &NativeUse, required: &str) -> anyhow::Result<Verdict> {
    let Some(declared) = Version::parse(required).ok().map(|v| numbers(&v)) else {
        return Ok(Verdict::Fine);
    };
    Ok(match finding(n, uses, &declared)? {
        Finding::NoRecord => Verdict::Note(format!(
            "{} {} ships no API record: the package requires ^{required} without checking \
             what it uses of it",
            n.name, n.version
        )),
        Finding::Lowest(lowest) if declared < lowest.version => {
            let whose = if required == n.version {
                "the locked version"
            } else {
                "the prebuilt runner's"
            };
            Verdict::Error(format!(
                "{}: the package uses {} but requires ^{required} ({whose})",
                n.name,
                lowest.newer_than(&declared)
            ))
        }
        Finding::Lowest(lowest) if lowest.version < declared => Verdict::Note(format!(
            "{}: by its API, the package runs on {} {} and newer (it requires ^{required})",
            n.name, n.name, lowest.version
        )),
        Finding::Lowest(_) => Verdict::Fine,
    })
}

/// A warning of `nsh check` on an nshm the app depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Warning {
    /// Its stable code (`nsh check --format json`).
    pub code: &'static str,
    pub message: String,
}

/// `nsh check`: the warnings on the Rust nshm `linked` the app in `dir`
/// locks, against `nsh.json`'s requirements on them; `uses` gives what
/// the app's bundle uses, read only when an nshm ships a record (`None`:
/// it could not be read). Prints a note for each nshm with no record, and
/// warns of a record it cannot read: a check never fails on them.
pub(crate) fn check_dependencies(
    dir: &Path,
    linked: &[LockedRust],
    uses: impl FnOnce() -> Option<NativeUse>,
) -> anyhow::Result<Vec<Warning>> {
    let required = crate::nshm::required_versions(dir)?;
    let mut warnings = Vec::new();
    let mut uses = Lazy::new(uses);
    for n in linked {
        if let Some(message) = untagged(n) {
            warnings.push(Warning {
                code: "nsh-nshm-untagged",
                message,
            });
        }
        let Some(req) = required.get(&n.name) else {
            continue;
        };
        let Ok(req) = semver::VersionReq::parse(req) else {
            continue;
        };
        let record = match n.dir.as_deref().map(Record::read).transpose() {
            Ok(record) => record.flatten(),
            Err(e) => {
                crate::ui::warn(format!(
                    "{}: its API record cannot be read, so nsh.json's requirement on it is not \
                     checked: {e:#}",
                    n.name
                ));
                continue;
            }
        };
        let Some(record) = record else {
            crate::ui::note(format!(
                "{} {} ships no API record: nsh.json's requirement on it is not checked against \
                 what the app uses",
                n.name, n.version
            ));
            continue;
        };
        let Some(uses) = uses.get() else {
            continue;
        };
        if let Some(message) = dependency_warning(&n.name, &n.module, &req, &record, uses) {
            warnings.push(Warning {
                code: "nsh-nshm-requirement",
                message,
            });
        }
    }
    Ok(warnings)
}

/// The warning when requirement `req` of `nsh.json` on nshm `name` (whose
/// module is `module`) accepts versions older than the lowest that offers
/// what `uses` uses of it, by `record`. Resolution takes the newest version
/// a requirement accepts, so only a deliberate downgrade would pick one of
/// them: a warning, not an error.
fn dependency_warning(
    name: &str,
    module: &str,
    req: &semver::VersionReq,
    record: &Record,
    uses: &NativeUse,
) -> Option<String> {
    let bound = lower_bound(req);
    let lowest = record.lowest(module, uses, &bound);
    (bound < lowest.version).then(|| {
        format!(
            "nsh.json asks for {name} {req}, but the app uses {}, which older versions lack",
            lowest.newer_than(&bound)
        )
    })
}

/// A value made once, when it is first needed.
struct Lazy<T, F> {
    make: Option<F>,
    value: Option<T>,
}

impl<T, F: FnOnce() -> Option<T>> Lazy<T, F> {
    fn new(make: F) -> Self {
        Lazy {
            make: Some(make),
            value: None,
        }
    }

    fn get(&mut self) -> Option<&T> {
        if let Some(make) = self.make.take() {
            self.value = make();
        }
        self.value.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use nsh_core::element::description::SetDescription;

    use super::*;

    /// The nshm `my-gauge`, as the declarations generator declares it: a
    /// component with a ref, a module, a class, a flat module that is also
    /// the default export with a function that has members and one that
    /// returns an object, and a submodule.
    mod my_gauge {
        use nsh_core::{element::Registry, prelude::*};

        #[derive(Default)]
        pub(crate) struct Gauge;

        /// What `Gauge` shows.
        #[derive(Clone, PartialEq, Props)]
        pub(crate) struct GaugeProps {
            /// The value.
            value: f64,
            /// Its size.
            size: Option<f64>,
        }

        // Only declared: nothing runs the component.
        #[allow(dead_code)]
        #[derive(Event)]
        pub(crate) enum GaugeEvent {
            /// The value changed.
            Change { value: f64 },
        }

        struct GaugeApi;

        #[methods]
        impl GaugeApi {
            /// Starts over.
            pub(crate) fn reset(&self) {}
        }

        impl Component for Gauge {
            type Props = GaugeProps;
            type Event = GaugeEvent;
            const METHODS: Methods = Methods::of::<GaugeApi>();
            const DOC: &'static str = "Shows a value.";

            fn view(_: GaugeProps, _: Scope<GaugeEvent>) -> impl IntoElement {
                view()
            }
        }

        /// Haptic feedback.
        #[module]
        pub(crate) struct Haptics;

        #[module]
        impl Haptics {
            /// A tap.
            pub(crate) fn impact() {}

            /// A tick.
            pub(crate) fn selection() {}
        }

        /// A count.
        #[class]
        pub(crate) struct Tally {
            count: u32,
        }

        #[class]
        impl Tally {
            /// The count `text` spells.
            pub(crate) fn parse(text: String) -> Instance<Tally> {
                Instance::new(Tally {
                    count: text.parse().unwrap_or(0),
                })
            }

            /// The count.
            #[getter]
            pub(crate) fn count(&self) -> u32 {
                self.count
            }

            /// Starts over.
            pub(crate) fn reset(&mut self) {
                self.count = 0;
            }
        }

        /// An open session.
        #[class(interface)]
        pub(crate) struct Session;

        #[class]
        impl Session {
            /// Ends it.
            pub(crate) fn close(&self) {}
        }

        /// The device.
        #[module]
        pub(crate) struct Device;

        #[module(flat, default)]
        impl Device {
            /// Vibrates.
            pub(crate) fn vibrate() {}

            /// Opens a session.
            pub(crate) fn open() -> Instance<Session> {
                Instance::new(Session)
            }
        }

        /// The kinds of vibration.
        #[module]
        pub(crate) struct Vibrations;

        #[module(name = "vibrate")]
        impl Vibrations {
            /// A strong one.
            pub(crate) fn strong() {}
        }

        /// Charts.
        #[module]
        pub(crate) struct Charts;

        #[module(flat)]
        impl Charts {
            /// Draws.
            pub(crate) fn draw() {}
        }

        /// `my-gauge` and `my-gauge/charts`.
        pub(crate) fn registries() -> Vec<Registry> {
            let mut root = Registry::ui_set("my-gauge");
            root.register::<Gauge>()
                .module::<Haptics>()
                .class::<Tally>()
                .module::<Device>()
                .module::<Vibrations>();
            let mut charts = Registry::ui_set("my-gauge/charts");
            charts.module::<Charts>();
            vec![root, charts]
        }
    }

    fn sets() -> Vec<SetDescription> {
        my_gauge::registries()
            .iter()
            .map(|r| SetDescription::of(r).unwrap())
            .collect()
    }

    /// The versions of the names of `my-gauge`'s record that are not 0.1.0.
    const NEWER: &[(&str, &str)] = &[
        ("my-gauge.d.ts: GaugeProps.onChange", "0.2.0"),
        ("my-gauge.d.ts: GaugeProps.ref", "0.2.0"),
        ("my-gauge.d.ts: GaugeProps.size", "0.3.0"),
        ("my-gauge.d.ts: GaugeRef", "0.2.0"),
        ("my-gauge.d.ts: GaugeRef.node", "0.2.0"),
        ("my-gauge.d.ts: GaugeRef.reset", "0.3.1"),
        ("my-gauge.d.ts: Haptics", "0.2.0"),
        ("my-gauge.d.ts: HapticsModule", "0.2.0"),
        ("my-gauge.d.ts: HapticsModule.impact", "0.2.0"),
        ("my-gauge.d.ts: HapticsModule.selection", "0.3.0"),
        ("my-gauge.d.ts: Session.close", "0.3.1"),
        ("my-gauge.d.ts: Tally.static parse", "0.3.0"),
        ("my-gauge.d.ts: vibrate (namespace)", "0.3.0"),
        ("my-gauge.d.ts: vibrate (namespace).strong", "0.3.0"),
        ("my-gauge/charts.d.ts: draw", "0.3.1"),
    ];

    /// The record `nsh compat record` writes for `my-gauge`: its
    /// declarations (`nsh-api/types/`) and `since.txt`, with [`NEWER`].
    fn recorded() -> (Vec<(String, String)>, String) {
        let files = compat::files(&sets());
        let mut since = String::from("# The version of my-gauge that first offered each one\n");
        for name in compat::names(&files) {
            let version = NEWER
                .iter()
                .find(|(n, _)| *n == name)
                .map_or("0.1.0", |(_, v)| v);
            since.push_str(&format!("{name} {version}\n"));
        }
        (files, since)
    }

    fn record() -> Record {
        let (files, since) = recorded();
        Record::parse(&since, &files).unwrap()
    }

    fn uses(code: &str) -> NativeUse {
        let mut uses = NativeUse::default();
        uses.add(code, |s| s.starts_with("my-gauge") || s == "nsh:rt");
        uses
    }

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    /// The names a bundle uses, as messages show them.
    fn used(code: &str) -> Vec<String> {
        record()
            .used("my-gauge", &uses(code))
            .into_iter()
            .map(|n| shown(n, "my-gauge"))
            .collect()
    }

    /// The lowest version for a bundle on `^0.2.4`.
    fn lowest(code: &str) -> Version {
        record()
            .lowest("my-gauge", &uses(code), &v("0.2.4"))
            .version
    }

    const RT: &str = r#"import { component as c, merge as m } from "nsh:rt";"#;

    #[test]
    fn the_record_names_what_the_generator_declares() {
        let (_, since) = recorded();
        for (name, _) in NEWER {
            assert!(
                since
                    .lines()
                    .any(|l| l.rsplit_once(' ').unwrap().0 == *name),
                "{name} is not in\n{since}"
            );
        }
    }

    #[test]
    fn uses_are_named_as_the_record_names_them() {
        // An export, the props passed (one the record lacks is the
        // export's own), the members read off a module.
        assert_eq!(
            used(&format!(
                r#"{RT} import {{ Gauge, Haptics }} from "my-gauge";
                c(Gauge, {{ value: 1, style: s }}); Haptics.impact();"#
            )),
            [
                "Gauge",
                "GaugeProps",
                "GaugeProps.value",
                "Haptics",
                "HapticsModule",
                "HapticsModule.impact",
            ]
        );
        // A `ref` reaches every method of the component's ref.
        assert_eq!(
            used(&format!(
                r#"{RT} import {{ Gauge }} from "my-gauge"; c(Gauge, {{ ref(r) {{ g = r; }} }});"#
            )),
            [
                "Gauge",
                "GaugeProps",
                "GaugeProps.ref",
                "GaugeRef",
                "GaugeRef.node",
                "GaugeRef.reset"
            ]
        );
        // A submodule's names are in its file.
        assert_eq!(
            used(r#"import { draw } from "my-gauge/charts"; draw();"#),
            ["my-gauge/charts.d.ts: draw"]
        );
        // Another module's are not the nshm's.
        assert!(used(r#"import { Gauge } from "my-gaugex"; use(Gauge);"#).is_empty());
    }

    /// The default export is the flat module's object: a member is the
    /// export of its name.
    #[test]
    fn a_default_imports_members_are_the_flat_modules_exports() {
        let code = r#"import device from "my-gauge"; device.vibrate();"#;
        assert_eq!(
            used(code),
            [
                "default",
                "defaultExport",
                "vibrate",
                "vibrate (namespace)",
                "vibrate (namespace).strong"
            ]
        );
        assert_eq!(lowest(code), v("0.3.0"));
        assert_eq!(
            lowest(r#"import device from "my-gauge"; device.open().close();"#),
            v("0.3.1")
        );
    }

    /// A class counts whole: its statics and accessors, and what its
    /// objects offer, as they escape through its members.
    #[test]
    fn a_class_counts_whole() {
        for code in [
            r#"import { Tally } from "my-gauge"; Tally.parse("1");"#,
            r#"import { Tally } from "my-gauge"; const t = Tally.parse("1"); t.reset();"#,
        ] {
            assert_eq!(
                used(code),
                // As `nsh_js::surface` names the members.
                [
                    "Tally",
                    "Tally.[Symbol.dispose",
                    "Tally.dispose",
                    "Tally.get count",
                    "Tally.private",
                    "Tally.reset",
                    "Tally.static parse"
                ],
                "{code}"
            );
            assert_eq!(lowest(code), v("0.3.0"), "{code}");
        }
    }

    /// A flat module's function with members: a namespace of its name.
    #[test]
    fn a_functions_members_are_its_namespaces() {
        let code = r#"import { vibrate } from "my-gauge"; vibrate.strong();"#;
        assert_eq!(
            used(code),
            [
                "vibrate",
                "vibrate (namespace)",
                "vibrate (namespace).strong"
            ]
        );
        assert_eq!(lowest(code), v("0.3.0"));
        assert_eq!(
            used(r#"import { vibrate } from "my-gauge"; vibrate();"#),
            ["vibrate"]
        );
    }

    /// What a function returns may be used in any way.
    #[test]
    fn an_object_a_function_returns_counts_whole() {
        let code = r#"import { open } from "my-gauge"; open().close();"#;
        assert_eq!(used(code), ["Session", "Session.close", "open"]);
        assert_eq!(lowest(code), v("0.3.1"));
    }

    /// A module that is the default export, as the generator declares
    /// one that is not flat, read by hand-written declarations.
    #[test]
    fn a_default_imports_members_are_its_modules() {
        let dts = "export interface HapticsModule {\n  impact(): void;\n  selection(): void;\n}\n\n\
                   export declare const Haptics: HapticsModule;\n\n\
                   declare const defaultExport: HapticsModule;\nexport default defaultExport;\n";
        let record = record_of(dts, &["HapticsModule.selection"]);
        for code in [
            r#"import { Haptics } from "my-gauge"; Haptics.selection();"#,
            r#"import H from "my-gauge"; H.selection();"#,
        ] {
            let lowest = record.lowest("my-gauge", &uses(code), &v("0.2.4")).version;
            assert_eq!(lowest, v("0.3.0"), "{code}");
        }
    }

    /// The record of hand-written declarations `dts` of `my-gauge`, as
    /// `compat::names` names them: every name at 0.2.0, `newer` at 0.3.0.
    fn record_of(dts: &str, newer: &[&str]) -> Record {
        let files = vec![("my-gauge.d.ts".to_owned(), dts.to_owned())];
        let mut since = String::new();
        for name in compat::names(&files) {
            let bare = name.strip_prefix("my-gauge.d.ts: ").unwrap();
            let version = if newer.contains(&bare) {
                "0.3.0"
            } else {
                "0.2.0"
            };
            since.push_str(&format!("{name} {version}\n"));
        }
        Record::parse(&since, &files).unwrap()
    }

    /// A class's static, and a member of an object a static makes, by
    /// hand-written declarations.
    #[test]
    fn a_classs_statics_and_its_objects_members_are_used() {
        let dts = "export declare class Tally {\n  private constructor();\n  \
                   static parse(text: string): Tally;\n  reset(): void;\n  dispose(): void;\n}\n";
        for (newer, code) in [
            (
                "Tally.static parse",
                r#"import { Tally } from "my-gauge"; Tally.parse("1");"#,
            ),
            (
                "Tally.reset",
                r#"import { Tally } from "my-gauge"; const t = Tally.parse("1"); t.reset();"#,
            ),
        ] {
            let lowest = record_of(dts, &[newer])
                .lowest("my-gauge", &uses(code), &v("0.2.4"))
                .version;
            assert_eq!(lowest, v("0.3.0"), "{code}");
        }
    }

    #[test]
    fn what_the_bundle_cannot_tell_is_every_name() {
        // Every prop and ref method, every member.
        assert_eq!(
            used(&format!(
                r#"{RT} import {{ Gauge, Haptics }} from "my-gauge"; c(Gauge, rest); Haptics[k]();"#
            )),
            [
                "Gauge",
                "GaugeProps",
                "GaugeProps.onChange",
                "GaugeProps.ref",
                "GaugeProps.size",
                "GaugeProps.value",
                "GaugeRef",
                "GaugeRef.node",
                "GaugeRef.reset",
                "Haptics",
                "HapticsModule",
                "HapticsModule.impact",
                "HapticsModule.selection"
            ]
        );
        // The module taken whole: every name of its file.
        let (files, since) = recorded();
        let in_root = compat::names(&files)
            .iter()
            .filter(|n| n.starts_with("my-gauge.d.ts: "))
            .count();
        assert_eq!(
            used(r#"import * as g from "my-gauge"; use(g);"#).len(),
            in_root
        );
        // An export with no entry for its props or members (a uses made
        // by an older bundler): every one.
        let mut old = uses(r#"import { Haptics } from "my-gauge"; Haptics.impact();"#);
        old.members.clear();
        let record = record();
        let names = record.used("my-gauge", &old);
        assert!(
            names.contains("my-gauge.d.ts: HapticsModule.selection"),
            "{names:?}"
        );
        // A record without declarations: every name of the file used.
        let bare = Record::parse(&since, &[]).unwrap();
        let code = uses(r#"import { Haptics } from "my-gauge"; Haptics.impact();"#);
        assert_eq!(bare.used("my-gauge", &code).len(), in_root);
    }

    #[test]
    fn the_lowest_version_is_the_newest_name_used_from_the_lines_start() {
        let code = format!(
            r#"{RT} import {{ Gauge, Haptics }} from "my-gauge";
            c(Gauge, {{ size: "sm", value: 1 }}); Haptics.selection();"#
        );
        let lowest = record().lowest("my-gauge", &uses(&code), &v("0.3.1"));
        assert_eq!(lowest.version, v("0.3.0"));
        assert_eq!(
            lowest.newer_than(&v("0.2.4")),
            "GaugeProps.size (since 0.3.0), HapticsModule.selection (since 0.3.0)"
        );
        // Names older than the requirement's line count from its start.
        let old = uses(r#"import { Haptics } from "my-gauge"; Haptics.impact();"#);
        assert_eq!(
            record().lowest("my-gauge", &old, &v("0.3.1")).version,
            v("0.3.0")
        );
        assert_eq!(floor(&v("1.4.2")), v("1.0.0"));
        assert_eq!(floor(&v("0.0.3")), v("0.0.3"));
        // Many names: the first few.
        let all = uses(r#"import * as g from "my-gauge"; use(g);"#);
        let lowest = record().lowest("my-gauge", &all, &v("0.3.1"));
        assert_eq!(lowest.version, v("0.3.1"));
        assert!(
            lowest.newer_than(&v("0.1.0")).ends_with(" more"),
            "{}",
            lowest.newer_than(&v("0.1.0"))
        );
    }

    #[test]
    fn requirements_have_lower_bounds() {
        let bound = |req: &str| lower_bound(&semver::VersionReq::parse(req).unwrap());
        assert_eq!(bound("^1.2"), v("1.2.0"));
        assert_eq!(bound("~0.3.4"), v("0.3.4"));
        assert_eq!(bound("=2.0.1"), v("2.0.1"));
        assert_eq!(bound(">=1, <2"), v("1.0.0"));
        assert_eq!(bound(">1.2.3"), v("1.2.4"));
        assert_eq!(bound(">1.2"), v("1.3.0"));
        assert_eq!(bound("<2"), v("0.0.0"));
        assert_eq!(bound("1.*"), v("1.0.0"));
    }

    fn gauge(dir: Option<PathBuf>, version: &str) -> LockedRust {
        LockedRust {
            name: "my-gauge".into(),
            version: version.into(),
            source: Some("crates.io".into()),
            module: "my-gauge".into(),
            dir,
            commit: None,
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nsh-api-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Writes `my-gauge`'s record into crate `dir`.
    fn with_record(dir: &Path) {
        let (files, since) = recorded();
        for (path, text) in &files {
            let path = dir.join("nsh-api/types").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::write(dir.join("nsh-api/since.txt"), since).unwrap();
    }

    #[test]
    fn publish_fails_below_the_lowest_version_and_notes_above_it() {
        let dir = temp("publish");
        with_record(&dir);
        let n = gauge(Some(dir.clone()), "0.3.1");
        let code = format!(r#"{RT} import {{ Gauge }} from "my-gauge"; c(Gauge, {{ size: 1 }});"#);
        let uses = uses(&code);
        // The prebuilt runner's version, lower than the lock's.
        assert_eq!(
            publish_finding(&n, &uses, "0.2.4").unwrap(),
            Verdict::Error(
                "my-gauge: the package uses GaugeProps.size (since 0.3.0) but requires ^0.2.4 \
                 (the prebuilt runner's)"
                    .into()
            )
        );
        assert_eq!(
            publish_finding(&gauge(Some(dir.clone()), "0.2.4"), &uses, "0.2.4").unwrap(),
            Verdict::Error(
                "my-gauge: the package uses GaugeProps.size (since 0.3.0) but requires ^0.2.4 \
                 (the locked version)"
                    .into()
            )
        );
        assert_eq!(
            publish_finding(&n, &uses, "0.3.1").unwrap(),
            Verdict::Note(
                "my-gauge: by its API, the package runs on my-gauge 0.3.0 and newer (it \
                 requires ^0.3.1)"
                    .into()
            )
        );
        assert_eq!(publish_finding(&n, &uses, "0.3.0").unwrap(), Verdict::Fine);
        // No record: a note, as before otherwise.
        let none = gauge(Some(temp("publish-none")), "0.3.1");
        assert!(matches!(
            publish_finding(&none, &uses, "0.2.4").unwrap(),
            Verdict::Note(n) if n.contains("ships no API record")
        ));
        assert!(matches!(
            publish_finding(&gauge(None, "0.3.1"), &uses, "0.2.4").unwrap(),
            Verdict::Note(_)
        ));
        // A record it cannot read is an error to report, not a pass.
        fs::write(dir.join("nsh-api/since.txt"), "my-gauge.d.ts: Gauge\n").unwrap();
        assert!(publish_finding(&n, &uses, "0.3.1").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_warns_when_nsh_json_accepts_too_old_a_version() {
        let uses = uses(&format!(
            r#"{RT} import {{ Gauge }} from "my-gauge"; c(Gauge, {{ size: 1 }});"#
        ));
        let req = |r: &str| semver::VersionReq::parse(r).unwrap();
        assert_eq!(
            dependency_warning("my-gauge", "my-gauge", &req("^0.2"), &record(), &uses).as_deref(),
            Some(
                "nsh.json asks for my-gauge ^0.2, but the app uses GaugeProps.size (since 0.3.0), \
                 which older versions lack"
            )
        );
        assert_eq!(
            dependency_warning("my-gauge", "my-gauge", &req("^0.3"), &record(), &uses),
            None
        );
        assert_eq!(
            dependency_warning("my-gauge", "my-gauge", &req(">=0.3.0"), &record(), &uses),
            None
        );
    }

    /// A Git nshm is ambiguous when its lock pins another commit than the
    /// tag of its version: a commit after `v0.3.0` that still says 0.3.0.
    #[test]
    fn a_git_nshm_past_its_versions_tag_is_ambiguous() {
        let root = temp("untagged");
        let url = "https://example.com/acme/gauge";
        let repo = root.join(".git").join("example.com/acme/gauge");
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&["tag", "-a", "v0.3.0", "-m", "0.3.0"]);
        let tagged = git(&["rev-parse", "HEAD"]);
        git(&["commit", "-q", "--allow-empty", "-m", "two"]);
        let after = git(&["rev-parse", "HEAD"]);
        let locked = |version: &str, commit: &str| LockedRust {
            name: "acme-gauge".into(),
            version: version.into(),
            source: Some(format!("git+{url}")),
            module: "acme/gauge".into(),
            dir: None,
            commit: Some(commit.into()),
        };
        assert_eq!(
            crate::nshm::untagged_commit(&root, &locked("0.3.0", &after)).as_deref(),
            Some("v0.3.0")
        );
        // At the tag, with no tag of its version, or not from Git: fine.
        assert_eq!(
            crate::nshm::untagged_commit(&root, &locked("0.3.0", &tagged)),
            None
        );
        assert_eq!(
            crate::nshm::untagged_commit(&root, &locked("0.3.1", &after)),
            None
        );
        let mut registry = locked("0.3.0", &after);
        registry.source = Some("crates.io".into());
        assert_eq!(crate::nshm::untagged_commit(&root, &registry), None);
        let _ = fs::remove_dir_all(&root);
    }

    /// An app built with an nshm from a local directory, bundled, its
    /// requirements worked out and checked as `nsh publish` and `nsh check`
    /// do: offline, against the record the nshm ships.
    #[test]
    fn a_package_requires_what_its_bundle_uses() {
        let root = temp("e2e");
        let (app, nshm) = (root.join("app"), root.join("my-gauge"));
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&nshm).unwrap();
        with_record(&nshm);
        fs::write(
            app.join("nsh.json"),
            serde_json::json!({ "dependencies": {
                "my-gauge": { "path": "../my-gauge", "version": "^0.2" }
            } })
            .to_string(),
        )
        .unwrap();
        fs::write(
            app.join(crate::nshm::LOCK),
            serde_json::json!({ "version": 2, "packages": [
                { "name": "my-gauge", "version": "0.3.1", "path": "../my-gauge",
                  "module": "my-gauge" }
            ] })
            .to_string(),
        )
        .unwrap();
        fs::write(
            app.join("App.tsx"),
            "import { mount } from \"nsh\";\n\
             import { Gauge, Haptics } from \"my-gauge\";\n\
             mount(() => { Haptics.impact(\"light\"); return <Gauge value={0.5} size=\"sm\" />; });\n",
        )
        .unwrap();
        for minify in [false, true] {
            let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
                entry: app.join("App.tsx"),
                minify,
                ui_sets: sets(),
                ..Default::default()
            })
            .unwrap();
            let uses = &bundle.native_use;
            let linked = crate::nshm::locked_rust(&app).unwrap();
            assert_eq!(
                linked[0].dir.as_deref(),
                Some(app.join("../my-gauge").as_path())
            );
            let needs = crate::requires::needs(Some(uses), &linked);
            assert_eq!(needs.requires["my-gauge"], NshmRequirement::new("0.3.1"));
            // At the locked version: published, with a note that 0.3.0
            // would do.
            check_requires(Some(uses), &linked, &needs.requires).unwrap();
            // At a version without `size`: refused, naming it.
            let lower = BTreeMap::from([("my-gauge".to_owned(), NshmRequirement::new("0.2.4"))]);
            let error = check_requires(Some(uses), &linked, &lower)
                .unwrap_err()
                .to_string();
            assert!(
                error.starts_with(
                    "my-gauge: the package uses GaugeProps.size (since 0.3.0) but requires ^0.2.4"
                ),
                "{error}"
            );
            // `nsh check`: nsh.json's `^0.2` accepts versions without it.
            let warnings = check_dependencies(&app, &linked, || Some(uses.clone())).unwrap();
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert_eq!(warnings[0].code, "nsh-nshm-requirement");
            assert!(
                warnings[0]
                    .message
                    .contains("GaugeProps.size (since 0.3.0)"),
                "{}",
                warnings[0].message
            );
        }
        // Without a record: as before, a note, never a failure, and the
        // app is not bundled for `nsh check`.
        fs::remove_dir_all(nshm.join("nsh-api")).unwrap();
        let linked = crate::nshm::locked_rust(&app).unwrap();
        let lower = BTreeMap::from([("my-gauge".to_owned(), NshmRequirement::new("0.2.4"))]);
        check_requires(Some(&NativeUse::default()), &linked, &lower).unwrap();
        let warnings =
            check_dependencies(&app, &linked, || panic!("bundled with no record to check"))
                .unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let _ = fs::remove_dir_all(&root);
    }
}
