//! The `[patch]` tables of the generated workspace root: nsh's own (its
//! crates from a checkout, the app's nshm) and the app's, which Cargo only
//! reads from the root (#6636).

use std::path::Path;

/// An entry accumulated inside a `[patch.<source>]` table.
enum Entry {
    /// A complete value (`crate = { ... }`).
    Value(String),
    /// Dotted-key fields accumulated for one crate (`crate.path = "..."`).
    Dotted(Vec<String>),
}

/// The table being read: `[patch.<source>]` or `[patch.<source>.<name>]`.
enum Table {
    /// `[patch.<source>]`, preserving entry order until the table ends.
    Source {
        source: String,
        entries: Vec<(String, Entry)>,
    },
    /// `[patch.<source>.<name>]`, collecting its fields until the table ends.
    Sub {
        source: String,
        name: String,
        keys: Vec<String>,
    },
}

impl Table {
    fn push(&mut self, keys: Vec<String>, value: String) {
        match self {
            Self::Source { entries, .. } => {
                let mut iter = keys.into_iter();
                let Some(name) = iter.next() else {
                    return;
                };
                let rest: Vec<String> = iter.collect();
                if rest.is_empty() {
                    if !entries.iter().any(|(n, _)| n == &name) {
                        entries.push((name, Entry::Value(value)));
                    }
                } else {
                    let field = format!("{} = {value}", format_keys(&rest));
                    match entries.iter_mut().find(|(n, _)| n == &name) {
                        Some((_, Entry::Dotted(fields))) => fields.push(field),
                        Some((_, Entry::Value(_))) => {}
                        None => entries.push((name, Entry::Dotted(vec![field]))),
                    }
                }
            }
            Self::Sub { keys: fields, .. } => {
                fields.push(format!("{} = {value}", format_keys(&keys)));
            }
        }
    }

    fn flush(self, patches: &mut Patches, dir: &Path) {
        match self {
            Self::Source { source, entries } => {
                for (name, entry) in entries {
                    let value = match entry {
                        Entry::Value(v) => v,
                        Entry::Dotted(fields) => format!("{{ {} }}", fields.join(", ")),
                    };
                    patches.add(&source, &name, absolute_paths(&value, dir));
                }
            }
            Self::Sub { source, name, keys } => {
                let value = format!("{{ {} }}", keys.join(", "));
                patches.add(&source, &name, absolute_paths(&value, dir));
            }
        }
    }
}

/// The `[patch.<source>]` tables of a manifest, in order: each source
/// (`crates-io` or a registry or Git URL, unquoted) with its entries, a
/// crate name and its inline value.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Patches(Vec<(String, Vec<(String, String)>)>);

impl Patches {
    /// Patches `name` from `source` with `value`, unless it is patched
    /// there already: the patch kept is returned then.
    pub(super) fn add(&mut self, source: &str, name: &str, value: String) -> Option<&str> {
        let index = match self.0.iter().position(|(s, _)| s == source) {
            Some(i) => i,
            None => {
                self.0.push((source.to_owned(), Vec::new()));
                self.0.len() - 1
            }
        };
        let entries = &mut self.0[index].1;
        if let Some(i) = entries.iter().position(|(n, _)| n == name) {
            return Some(entries[i].1.as_str());
        }
        entries.push((name.to_owned(), value));
        None
    }

    /// The tables as TOML.
    pub(super) fn to_toml(&self) -> String {
        let mut out = String::new();
        for (source, entries) in &self.0 {
            if entries.is_empty() {
                continue;
            }
            out.push_str(&format!("\n[patch.{}]\n", table_key(source)));
            for (name, value) in entries {
                out.push_str(&format!("{} = {value}\n", table_key(name)));
            }
        }
        out
    }

    /// The `[patch.*]` tables of the manifest `text` in `dir`, relative
    /// `path`s made absolute. Reads `[patch.<source>]` inline tables and
    /// dotted-key entries as well as `[patch.<source>.<name>]` subtables.
    pub(super) fn of_manifest(text: &str, dir: &Path) -> Self {
        let mut patches = Self::default();
        let mut table: Option<Table> = None;
        let mut pending: Option<(Vec<String>, String)> = None;
        for line in text.lines() {
            let t = line.trim();
            if let Some((_, value)) = &mut pending {
                let part = strip_comment(t);
                if !part.is_empty() {
                    value.push(' ');
                    value.push_str(part);
                }
                if balanced(value) {
                    let (keys, value) = pending.take().unwrap();
                    if let Some(current) = &mut table {
                        current.push(keys, value);
                    }
                }
                continue;
            }
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if t.starts_with('[') {
                if let Some(prev) = table.take() {
                    prev.flush(&mut patches, dir);
                }
                table = strip_comment(t)
                    .strip_prefix('[')
                    .and_then(|h| h.trim_end().strip_suffix(']'))
                    .filter(|h| !h.starts_with('['))
                    .and_then(|h| parse_keys(h.trim()))
                    .and_then(|keys| {
                        let mut iter = keys.into_iter();
                        if iter.next().as_deref() != Some("patch") {
                            return None;
                        }
                        let source = iter.next()?;
                        match (iter.next(), iter.next()) {
                            (None, None) => Some(Table::Source {
                                source,
                                entries: Vec::new(),
                            }),
                            (Some(name), None) => Some(Table::Sub {
                                source,
                                name,
                                keys: Vec::new(),
                            }),
                            _ => None,
                        }
                    });
                continue;
            }
            let Some(current) = &mut table else {
                continue;
            };
            let Some((key, value)) = split_assignment(t) else {
                continue;
            };
            let Some(keys) = parse_keys(key.trim()) else {
                continue;
            };
            let value = strip_comment(value.trim()).to_owned();
            if balanced(&value) {
                current.push(keys, value);
            } else {
                pending = Some((keys, value));
            }
        }
        if let Some(prev) = table.take() {
            prev.flush(&mut patches, dir);
        }
        patches
    }

    /// Its entries: source, crate and value.
    pub(super) fn entries(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.0.iter().flat_map(|(source, entries)| {
            entries
                .iter()
                .map(move |(name, value)| (source.as_str(), name.as_str(), value.as_str()))
        })
    }
}

/// A TOML key: bare when it can be.
fn table_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        key.to_owned()
    } else {
        format!("{key:?}")
    }
}

/// Formats a sequence of key segments as a TOML bare, quoted, or dotted key.
fn format_keys(keys: &[String]) -> String {
    keys.iter()
        .map(|k| table_key(k))
        .collect::<Vec<_>>()
        .join(".")
}

/// Splits `line` on the first `=` outside quotes.
fn split_assignment(line: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '=') => return Some((&line[..i], &line[i + 1..])),
            _ => {}
        }
    }
    None
}

/// Splits a TOML bare, quoted, or dotted key into its unquoted segments.
fn parse_keys(mut s: &str) -> Option<Vec<String>> {
    let mut keys = Vec::new();
    loop {
        let (key, rest) = first_key(s)?;
        keys.push(key);
        let rest = rest.trim_start();
        if rest.is_empty() {
            return Some(keys);
        }
        s = rest.strip_prefix('.')?;
    }
}

/// The first key of a dotted TOML key, unquoted, and the rest.
fn first_key(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if let Some(q) = s.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let end = s[1..].find(q)? + 1;
        return Some((s[1..end].to_owned(), s[end + 1..].trim_start()));
    }
    let end = s.find('.').unwrap_or(s.len());
    let key = s[..end].trim();
    (!key.is_empty()).then(|| (key.to_owned(), &s[end..]))
}

/// Whether `value` closes every `{` and `[` it opens, quotes aside.
fn balanced(value: &str) -> bool {
    let mut depth = 0i32;
    let mut quote = None;
    for c in value.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '{' | '[') => depth += 1,
            (None, '}' | ']') => depth -= 1,
            _ => {}
        }
    }
    depth <= 0
}

/// `value` up to a `#` outside quotes.
fn strip_comment(value: &str) -> &str {
    let mut quote = None;
    for (i, c) in value.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') => return value[..i].trim_end(),
            _ => {}
        }
    }
    value
}

/// The inline value with its `path = "…"` made absolute (relative to `dir`,
/// the manifest's): the generated workspace is elsewhere.
fn absolute_paths(value: &str, dir: &Path) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(i) = rest.find("path") {
        let before = rest[..i].trim_end();
        let boundary = before.is_empty() || before.ends_with('{') || before.ends_with(',');
        let after = rest[i + 4..].trim_start();
        let quoted = after.strip_prefix('=').map(str::trim_start).and_then(|v| {
            let q = v.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let end = v[1..].find(q)? + 1;
            Some((&v[1..end], &v[end + 1..]))
        });
        match (boundary, quoted) {
            (true, Some((path, tail))) => {
                let full = dir.join(path);
                out.push_str(&rest[..i]);
                // Forward slashes: Cargo accepts them everywhere, and a
                // Windows `dir` joined with `a/b` would otherwise mix both.
                let full = full.to_string_lossy().replace('\\', "/");
                out.push_str(&format!("path = {full:?}"));
                rest = tail;
            }
            _ => {
                out.push_str(&rest[..i + 4]);
                rest = &rest[i + 4..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_table_forms_and_rewrites_paths() {
        let text = r#"
[package]
name = "app"

[dependencies]
wgpu = "=29.0.3"

[patch.crates-io]
wgpu-hal = { path = "../forks/wgpu-hal" } # fork
"naga" = { git = "https://example.com/naga", rev = "abc" }
multi = {
  path = "vendor/multi", # vendored
}

[patch."https://github.com/o/r"]
dep = { path = "/abs/dep" }

[patch.crates-io.zeta]
path = "z"

[profile.dev]
opt-level = 1
"#;
        let p = Patches::of_manifest(text, Path::new("/app"));
        let entries: Vec<_> = p.entries().collect();
        assert_eq!(
            entries,
            vec![
                (
                    "crates-io",
                    "wgpu-hal",
                    r#"{ path = "/app/../forks/wgpu-hal" }"#
                ),
                (
                    "crates-io",
                    "naga",
                    r#"{ git = "https://example.com/naga", rev = "abc" }"#
                ),
                ("crates-io", "multi", r#"{ path = "/app/vendor/multi", }"#),
                ("crates-io", "zeta", r#"{ path = "/app/z" }"#),
                ("https://github.com/o/r", "dep", r#"{ path = "/abs/dep" }"#),
            ]
        );
        let toml = p.to_toml();
        assert!(toml.contains("\n[patch.crates-io]\nwgpu-hal = "));
        assert!(toml.contains("\n[patch.\"https://github.com/o/r\"]\ndep = "));
    }

    #[test]
    fn first_patch_wins() {
        let mut p = Patches::default();
        assert_eq!(p.add("crates-io", "a", "{ path = \"/nsh\" }".into()), None);
        assert_eq!(
            p.add("crates-io", "a", "{ path = \"/app\" }".into()),
            Some("{ path = \"/nsh\" }")
        );
        assert_eq!(
            p.to_toml(),
            "\n[patch.crates-io]\na = { path = \"/nsh\" }\n"
        );
    }

    #[test]
    fn no_patch_tables() {
        assert_eq!(
            Patches::of_manifest("[package]\nname = \"x\"\npath = \"y\"\n", Path::new("/")),
            Patches::default()
        );
    }

    #[test]
    fn dotted_keys_rewrite_paths_and_merge_fields() {
        let text = r#"
[patch.crates-io]
wgpu-hal.path = "../vendor/wgpu-hal" # local fork
abs-dep . path = '/abs/dep'
foo.git = "https://example.com/foo.git"
bar.git = "https://example.com/bar.git"
foo.branch = "fix"
bar.rev = "deadbeef"
nested.a.b = "v"
arr.git = "https://example.com/arr.git"
arr.features = [
  "x",
]
"#;
        let p = Patches::of_manifest(text, Path::new("/app"));
        let entries: Vec<_> = p.entries().collect();
        assert_eq!(
            entries,
            vec![
                (
                    "crates-io",
                    "wgpu-hal",
                    r#"{ path = "/app/../vendor/wgpu-hal" }"#,
                ),
                ("crates-io", "abs-dep", r#"{ path = "/abs/dep" }"#),
                (
                    "crates-io",
                    "foo",
                    r#"{ git = "https://example.com/foo.git", branch = "fix" }"#,
                ),
                (
                    "crates-io",
                    "bar",
                    r#"{ git = "https://example.com/bar.git", rev = "deadbeef" }"#,
                ),
                ("crates-io", "nested", r#"{ a.b = "v" }"#),
                (
                    "crates-io",
                    "arr",
                    r#"{ git = "https://example.com/arr.git", features = [ "x", ] }"#,
                ),
            ]
        );
        let toml = p.to_toml();
        assert!(toml.contains("wgpu-hal = { path = \"/app/../vendor/wgpu-hal\" }\n"));
        assert!(
            toml.contains("foo = { git = \"https://example.com/foo.git\", branch = \"fix\" }\n")
        );
    }

    #[test]
    fn quoted_dotted_keys() {
        let text = r#"
[patch.crates-io]
"foo.bar".path = "../vendor/foo-bar"
'baz.qux'.git = "https://example.com/baz.git"
'baz.qux'.rev = "1234"
quoted-field."path" = "vendor/qf"

[patch."https://github.com/o/r"]
"dep.x".path = "vendor/depx"
"#;
        let p = Patches::of_manifest(text, Path::new("/app"));
        let entries: Vec<_> = p.entries().collect();
        assert_eq!(
            entries,
            vec![
                (
                    "crates-io",
                    "foo.bar",
                    r#"{ path = "/app/../vendor/foo-bar" }"#,
                ),
                (
                    "crates-io",
                    "baz.qux",
                    r#"{ git = "https://example.com/baz.git", rev = "1234" }"#,
                ),
                (
                    "crates-io",
                    "quoted-field",
                    r#"{ path = "/app/vendor/qf" }"#,
                ),
                (
                    "https://github.com/o/r",
                    "dep.x",
                    r#"{ path = "/app/vendor/depx" }"#,
                ),
            ]
        );
        let toml = p.to_toml();
        assert!(toml.contains("\"foo.bar\" = { path = \"/app/../vendor/foo-bar\" }\n"));
        assert!(
            toml.contains(
                "\"baz.qux\" = { git = \"https://example.com/baz.git\", rev = \"1234\" }\n"
            )
        );
    }

    #[test]
    fn dotted_keys_precedence_and_cross_manifest_dedup() {
        // Within one manifest, the first patch wins across inline/dotted/subtable forms.
        let m1 = r#"
[patch.crates-io.d]
path = "../d1"

[patch.crates-io]
a = { path = "../a1" }
a.branch = "ignored"
b.path = "../b1"
b = { path = "../b2" }
c.path = "../c1"
d.path = "../d2"
foo.git = "https://example.com/foo.git"
foo.branch = "m1"
baz = { path = "../m1-baz" }

[patch.crates-io.c]
path = "../c2"
"#;
        let m2 = r#"
[patch.crates-io]
foo.path = "../m2-foo"
b = { path = "../m2-b" }
baz.git = "https://example.com/baz.git"
baz.branch = "m2"
only2.path = "vendor/only2"
"#;
        let p1 = Patches::of_manifest(m1, Path::new("/m1"));
        let p2 = Patches::of_manifest(m2, Path::new("/m2"));

        let mut merged = Patches::default();
        for (source, name, value) in p1.entries() {
            assert_eq!(merged.add(source, name, value.to_owned()), None);
        }
        let mut ignored = Vec::new();
        for (source, name, value) in p2.entries() {
            if let Some(kept) = merged.add(source, name, value.to_owned()) {
                ignored.push((name.to_owned(), kept.to_owned()));
            }
        }
        assert_eq!(
            ignored,
            vec![
                (
                    "foo".to_owned(),
                    r#"{ git = "https://example.com/foo.git", branch = "m1" }"#.to_owned(),
                ),
                ("b".to_owned(), r#"{ path = "/m1/../b1" }"#.to_owned()),
                ("baz".to_owned(), r#"{ path = "/m1/../m1-baz" }"#.to_owned()),
            ]
        );
        let entries: Vec<_> = merged.entries().collect();
        assert_eq!(
            entries,
            vec![
                ("crates-io", "d", r#"{ path = "/m1/../d1" }"#),
                ("crates-io", "a", r#"{ path = "/m1/../a1" }"#),
                ("crates-io", "b", r#"{ path = "/m1/../b1" }"#),
                ("crates-io", "c", r#"{ path = "/m1/../c1" }"#),
                (
                    "crates-io",
                    "foo",
                    r#"{ git = "https://example.com/foo.git", branch = "m1" }"#,
                ),
                ("crates-io", "baz", r#"{ path = "/m1/../m1-baz" }"#),
                ("crates-io", "only2", r#"{ path = "/m2/vendor/only2" }"#),
            ]
        );
    }
}
