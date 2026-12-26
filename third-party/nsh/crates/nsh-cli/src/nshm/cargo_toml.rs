//! The app's own crate depending on its Rust nshm: the `[dependencies]`
//! line `nsh add` writes (from crates.io at the resolved version, from Git
//! at the locked commit, or from a directory), and the crate's features.

use std::path::Path;

use anyhow::{Context as _, bail};

use crate::rust_app;

/// How the app's crate depends on an nshm: from where, with which
/// features.
#[derive(Debug)]
pub(crate) struct Dependency {
    pub place: Place,
    pub features: Vec<String>,
}

/// Where the app's crate takes an nshm from.
#[derive(Debug, Clone)]
pub(crate) enum Place {
    Git { url: String, commit: String },
    Crate { version: String },
    Path { path: String },
}

impl Dependency {
    /// Its value in `[dependencies]`, without the crate's default features
    /// when `default_features` is false.
    fn value_with(&self, default_features: bool) -> String {
        let mut features = String::new();
        if !default_features {
            features.push_str(", default-features = false");
        }
        features.push_str(&rust_app::features_value(&self.features));
        match &self.place {
            Place::Git { url, commit } => {
                format!("{{ git = {url:?}, rev = {commit:?}{features} }}")
            }
            Place::Crate { version } if features.is_empty() => format!("{version:?}"),
            Place::Crate { version } => format!("{{ version = {version:?}{features} }}"),
            Place::Path { path } => format!("{{ path = {path:?}{features} }}"),
        }
    }

    /// Whether the dependency `line` takes the crate from the same place.
    fn same_place(&self, line: &str) -> bool {
        let git = toml_value(line, "git")
            .and_then(unquote_string)
            .map(|(_, s)| s);
        let path = toml_value(line, "path")
            .and_then(unquote_string)
            .map(|(_, s)| s);
        match &self.place {
            Place::Git { url, .. } => git == Some(url.as_str()),
            Place::Crate { .. } => git.is_none() && path.is_none(),
            Place::Path { .. } => path.is_some(),
        }
    }
}

/// `line` before the first `#` outside a TOML string (`"..."` with `\`
/// escapes, or `'...'` literally).
fn strip_comment(line: &str) -> &str {
    let mut i = 0;
    while let Some(c) = line[i..].chars().next() {
        match c {
            '"' | '\'' => match quoted_prefix(&line[i..]) {
                Some(q) => i += q.len(),
                None => return line,
            },
            '#' => return &line[..i],
            _ => i += c.len_utf8(),
        }
    }
    line
}

/// The leading TOML basic (`"..."`, with `\` escapes) or literal (`'...'`)
/// string in `s`, including its quotes, when properly closed.
fn quoted_prefix(s: &str) -> Option<&str> {
    let mut chars = s.char_indices();
    let (_, quote) = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut escaped = false;
    for (i, c) in chars {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote == '"' {
            escaped = true;
        } else if c == quote {
            return Some(&s[..i + c.len_utf8()]);
        }
    }
    None
}

/// The delimiter and inner text of a single closed TOML basic or literal
/// string.
fn unquote_string(s: &str) -> Option<(char, &str)> {
    let quoted = quoted_prefix(s)?;
    let quote = quoted.chars().next()?;
    (quoted.len() == s.len()).then_some((quote, &quoted[1..quoted.len() - 1]))
}

/// The leading TOML inline array `[...]` in `s`, respecting quoted strings
/// and nested arrays, when properly closed.
fn array_prefix(s: &str) -> Option<&str> {
    if !s.starts_with('[') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        match c {
            '"' | '\'' => i += quoted_prefix(&s[i..])?.len(),
            '[' => {
                depth += 1;
                i += 1;
            }
            ']' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(&s[..i]);
                }
            }
            _ => i += c.len_utf8(),
        }
    }
    None
}

/// The trimmed table name when `line` is a TOML `[table]` header (after
/// stripping any trailing `#` comment).
fn table_name(line: &str) -> Option<&str> {
    let header = strip_comment(line).trim();
    header.strip_prefix('[')?.strip_suffix(']').map(str::trim)
}

/// The text after `key =` in the TOML `line`, `key` being a whole key
/// (`features` is not the end of `default-features`).
fn toml_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let line = strip_comment(line);
    let mut array_depth = 0usize;
    let mut i = 0;
    while let Some(c) = line[i..].chars().next() {
        match c {
            '"' | '\'' => {
                i += quoted_prefix(&line[i..])?.len();
                continue;
            }
            '[' => {
                array_depth += 1;
                i += 1;
                continue;
            }
            ']' => {
                array_depth = array_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if array_depth == 0 && line[i..].starts_with(key) {
            let before = line[..i].trim_end();
            if (before.is_empty() || before.ends_with('{') || before.ends_with(','))
                && let Some(value) = line[i + key.len()..].trim_start().strip_prefix('=')
            {
                let value = value.trim_start();
                // Arrays run to their `]`, quoted strings to their closing quote,
                // and unquoted scalars to the next `,` or `}`.
                return Some(if value.starts_with('[') {
                    array_prefix(value).unwrap_or_else(|| value.trim_end())
                } else if value.starts_with(['"', '\'']) {
                    quoted_prefix(value).unwrap_or_else(|| value.trim_end())
                } else {
                    value
                        .split([',', '}'])
                        .next()
                        .unwrap_or_default()
                        .trim_end()
                });
            }
        }
        i += c.len_utf8();
    }
    None
}

/// The features of the crate in `dir`, as Cargo reads them: its
/// `[features]` and the optional dependencies no feature names as
/// `dep:<name>`, in whichever form its manifest writes them.
pub(crate) fn crate_features(dir: &Path) -> anyhow::Result<Vec<String>> {
    let manifest = dir.join("Cargo.toml");
    let output = rust_app::cargo_command()
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .context("run cargo metadata (is Rust installed?)")?;
    if !output.status.success() {
        bail!(
            "cargo cannot read {}:\n{}",
            manifest.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("cargo metadata's output")?;
    let package = rust_app::package_name(&manifest)?;
    Ok(features_of(&metadata, &package))
}

/// The features of `package` in the `cargo metadata` output `metadata`
/// (a crate of a workspace lists the workspace's packages), sorted.
fn features_of(metadata: &serde_json::Value, package: &str) -> Vec<String> {
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["name"].as_str() == Some(package))
        .and_then(|p| p["features"].as_object())
        .map(|features| {
            let mut names: Vec<String> = features.keys().cloned().collect();
            names.sort_unstable();
            names
        })
        .unwrap_or_default()
}

/// The strings of the inline array `key = [...]` in the TOML `line`.
fn toml_strings(line: &str, key: &str) -> Vec<String> {
    let Some(list) = toml_value(line, key).and_then(|v| v.strip_prefix('[')) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut rest = list.strip_suffix(']').unwrap_or(list);
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if let Some(quoted) = quoted_prefix(rest) {
            if let Some((_, inner)) = unquote_string(quoted)
                && !inner.is_empty()
            {
                out.push(inner.to_owned());
            }
            rest = &rest[quoted.len()..];
        } else if let Some(comma) = rest.find(',') {
            rest = &rest[comma + 1..];
        } else {
            break;
        }
    }
    out
}

/// `to` relative to `from`, with `/`.
pub(crate) fn relative(from: &Path, to: &Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".into(); from.len() - common];
    parts.extend(
        to[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

/// The manifest `text` as its entries: an entry spanning several lines (an
/// inline table or array opened on its first line) is one item, with its
/// comment-stripped trimmed lines joined by spaces and its raw lines.
fn entries(text: &str) -> Vec<(String, Vec<&str>)> {
    let mut out: Vec<(String, Vec<&str>)> = Vec::new();
    let mut depth = 0i32;
    for l in text.lines() {
        let code = strip_comment(l).trim();
        if depth > 0
            && let Some((joined, raw)) = out.last_mut()
        {
            if !code.is_empty() {
                if !joined.is_empty() {
                    joined.push(' ');
                }
                joined.push_str(code);
            }
            raw.push(l);
        } else {
            out.push((code.to_owned(), vec![l]));
        }
        depth = (depth + open_brackets(code)).max(0);
    }
    out
}

/// How many more `{`/`[` than `}`/`]` the TOML `line` has outside strings
/// and comments; table headers (`[dependencies]`) balance themselves.
fn open_brackets(line: &str) -> i32 {
    let line = strip_comment(line);
    let mut depth = 0;
    let mut i = 0;
    while let Some(c) = line[i..].chars().next() {
        match c {
            '"' | '\'' => match quoted_prefix(&line[i..]) {
                Some(q) => i += q.len(),
                None => break,
            },
            '{' | '[' => {
                depth += 1;
                i += 1;
            }
            '}' | ']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += c.len_utf8(),
        }
    }
    depth
}

/// The manifest `text` depending on `package` as `dependency` says, or
/// `None` when it does already; an error when it takes `package` from
/// elsewhere.
pub(crate) fn with_dependency(
    text: &str,
    package: &str,
    dependency: &Dependency,
) -> anyhow::Result<Option<String>> {
    // Features the manifest turns on already stay on, and so does turning
    // the default ones off.
    let mut features = dependency.features.clone();
    let mut default_features = true;
    let mut table = String::new();
    for (t, _) in entries(text) {
        let t = t.as_str();
        if let Some(name) = table_name(t) {
            table = name.to_owned();
        }
        if table == "dependencies"
            && t.split(['=', ' ']).next() == Some(package)
            && dependency.same_place(t)
        {
            for feature in toml_strings(t, "features") {
                if !features.contains(&feature) {
                    features.push(feature);
                }
            }
            if toml_value(t, "default-features") == Some("false") {
                default_features = false;
            }
        }
    }
    let dependency = &Dependency {
        place: dependency.place.clone(),
        features,
    };
    let line = format!("{package} = {}", dependency.value_with(default_features));
    let mut out = Vec::new();
    let mut found = false;
    let mut table = String::new();
    for (t, lines) in entries(text) {
        let t = t.as_str();
        if let Some(name) = table_name(t) {
            table = name.to_owned();
        }
        if table == "dependencies" && t.split(['=', ' ']).next() == Some(package) {
            if dependency.same_place(t) {
                // The same place: as now, written under the table's header.
                continue;
            }
            bail!("Cargo.toml: [dependencies] already has {package} from elsewhere: `{t}`");
        }
        out.extend(lines.iter().map(|l| (*l).to_owned()));
        if table_name(t) == Some("dependencies") && !found {
            out.push(line.clone());
            found = true;
        }
    }
    if !found {
        out.push(String::new());
        out.push("[dependencies]".to_owned());
        out.push(line);
    }
    let new = out.join("\n") + "\n";
    Ok((new != text).then_some(new))
}

/// The manifest `text` without `package` in its `[dependencies]`, or
/// `None` when it has no such line.
pub(crate) fn without_dependency(text: &str, package: &str) -> Option<String> {
    let mut table = String::new();
    let mut found = false;
    let mut out = Vec::new();
    for (t, lines) in entries(text) {
        if let Some(name) = table_name(&t) {
            table = name.to_owned();
        }
        if table == "dependencies" && t.split(['=', ' ']).next() == Some(package) {
            found = true;
            continue;
        }
        out.extend(lines);
    }
    found.then(|| out.join("\n") + "\n")
}

/// The manifest `text` with its requirements on `crates` (nsh's own
/// crates) that `version` does not meet raised to `version`'s
/// `major.minor`, in every dependency table (`[dependencies]`,
/// `[target.'…'.dependencies]`, `[workspace.dependencies]`, dev and build),
/// written as a string or an inline table's `version`; with what changed as
/// `name old -> new`. `None` when nothing needs raising. A crate taken by
/// path or Git without a version is left as it is.
pub(crate) fn with_nsh_raised(
    text: &str,
    crates: &[&str],
    version: &semver::Version,
) -> Option<(String, Vec<String>)> {
    let wanted = format!("{}.{}", version.major, version.minor);
    let mut table = String::new();
    let mut out = Vec::new();
    let mut raised = Vec::new();
    for (t, lines) in entries(text) {
        if let Some(name) = table_name(&t) {
            table = name.to_owned();
        }
        let in_deps = table.ends_with("dependencies");
        let key = t.split(['=', ' ']).next().unwrap_or("");
        let req = if !in_deps || !crates.contains(&key) {
            None
        } else if let Some(v) = t.split_once('=').map(|(_, v)| v.trim()) {
            if v.starts_with(['"', '\'']) {
                quoted_prefix(v)
                    .and_then(unquote_string)
                    .map(|(q, s)| (q, s.to_owned()))
            } else {
                toml_value(v.trim_start_matches('{'), "version")
                    .and_then(unquote_string)
                    .map(|(q, s)| (q, s.to_owned()))
            }
        } else {
            None
        };
        let stale = req.as_ref().filter(|(_, r)| {
            semver::VersionReq::parse(r).is_ok_and(|parsed| !parsed.matches(version))
        });
        match stale {
            Some((quote, old)) => {
                let quoted = format!("{quote}{old}{quote}");
                let replacement = format!("{quote}{wanted}{quote}");
                let mut done = false;
                for l in lines {
                    let code = strip_comment(l);
                    if !done && code.contains(&quoted) {
                        let comment = &l[code.len()..];
                        out.push(format!(
                            "{}{comment}",
                            code.replacen(&quoted, &replacement, 1)
                        ));
                        done = true;
                    } else {
                        out.push(l.to_owned());
                    }
                }
                if done {
                    raised.push(format!("{key} {old} -> {wanted}"));
                }
            }
            None => out.extend(lines.iter().map(|l| (*l).to_owned())),
        }
    }
    if raised.is_empty() {
        return None;
    }
    let mut new = out.join("\n");
    if text.ends_with('\n') {
        new.push('\n');
    }
    Some((new, raised))
}

/// The manifest `text` with its Git dependencies on `crates` (nsh's own
/// crates) pointed at `built`, the revision this `nsh` was built from, when
/// they pin another one: a `rev` that is not `built` (or a prefix of it), or
/// a release tag (`tag = "v0.10.0"`) that is not this `nsh`'s `version`,
/// becomes `rev = "<built>"`; with what changed as `name old -> new`.
/// `None` when nothing needs changing. A Git dependency on a branch or a
/// moving tag (`tag = "nightly"`) is left as it is: its lock is moved
/// instead.
pub(crate) fn with_nsh_rev(
    text: &str,
    crates: &[&str],
    built: &str,
    version: &str,
) -> Option<(String, Vec<String>)> {
    let short = built.get(..7).unwrap_or(built);
    let mut table = String::new();
    let mut out = Vec::new();
    let mut changed = Vec::new();
    for (t, lines) in entries(text) {
        if let Some(name) = table_name(&t) {
            table = name.to_owned();
        }
        let key = t.split(['=', ' ']).next().unwrap_or("");
        let value = t
            .split_once('=')
            .map(|(_, v)| v.trim().trim_start_matches('{'));
        let stale = value
            .filter(|_| table.ends_with("dependencies") && crates.contains(&key))
            .filter(|v| toml_value(v, "git").is_some())
            .and_then(|v| {
                let field = |name: &'static str| {
                    toml_value(v, name)
                        .and_then(unquote_string)
                        .map(|(q, s)| (name, q, s.to_owned()))
                };
                match (field("rev"), field("tag")) {
                    (Some(rev), _) if rev.2.is_empty() || !built.starts_with(&rev.2) => Some(rev),
                    (None, Some(tag))
                        if tag
                            .2
                            .strip_prefix('v')
                            .is_some_and(|v| semver::Version::parse(v).is_ok() && v != version) =>
                    {
                        Some(tag)
                    }
                    _ => None,
                }
            });
        let Some((name, quote, old)) = stale else {
            out.extend(lines.iter().map(|l| (*l).to_owned()));
            continue;
        };
        let mut done = false;
        for l in lines {
            let code = strip_comment(l);
            let at = (!done)
                .then(|| {
                    [" = ", "="].iter().find_map(|eq| {
                        let pin = format!("{name}{eq}{quote}{old}{quote}");
                        code.find(&pin).map(|i| (i, pin.len()))
                    })
                })
                .flatten();
            match at {
                Some((i, len)) => {
                    let comment = &l[code.len()..];
                    out.push(format!(
                        "{}rev = {quote}{built}{quote}{}{comment}",
                        &code[..i],
                        &code[i + len..]
                    ));
                    done = true;
                }
                None => out.push(l.to_owned()),
            }
        }
        if done {
            changed.push(format!("{key} {name} {old} -> rev {short}"));
        }
    }
    if changed.is_empty() {
        return None;
    }
    let mut new = out.join("\n");
    if text.ends_with('\n') {
        new.push('\n');
    }
    Some((new, changed))
}

/// The first Git dependency on one of `crates` in manifest `text` that still
/// pins a `rev` other than `built` (or a prefix of it), whether written as an
/// inline table or as a subtable such as `[dependencies.nsh-core]`.
pub(crate) fn stale_nsh_rev(text: &str, crates: &[&str], built: &str) -> Option<String> {
    let mut table = String::new();
    let mut subtable_crate: Option<&str> = None;
    let mut subtable_git = false;
    let mut subtable_stale = false;
    let flush = |crate_name: Option<&str>, git: bool, stale: bool| -> Option<String> {
        (git && stale)
            .then(|| crate_name.map(str::to_owned))
            .flatten()
    };
    for (t, _) in entries(text) {
        if let Some(name) = table_name(&t) {
            if let Some(found) = flush(subtable_crate, subtable_git, subtable_stale) {
                return Some(found);
            }
            table = name.to_owned();
            subtable_crate = table.rsplit_once('.').and_then(|(parent, leaf)| {
                let leaf = unquote_string(leaf).map_or(leaf, |(_, s)| s);
                (parent.ends_with("dependencies") && crates.contains(&leaf))
                    .then(|| crates.iter().copied().find(|&c| c == leaf))
                    .flatten()
            });
            subtable_git = false;
            subtable_stale = false;
            continue;
        }
        if subtable_crate.is_some() {
            if toml_value(&t, "git").is_some() {
                subtable_git = true;
            }
            if let Some((_, rev)) = toml_value(&t, "rev").and_then(unquote_string)
                && (rev.is_empty() || !built.starts_with(rev))
            {
                subtable_stale = true;
            }
            continue;
        }
        let key = t.split(['=', ' ']).next().unwrap_or("");
        let value = t
            .split_once('=')
            .map(|(_, v)| v.trim().trim_start_matches('{'));
        if let Some(v) = value
            .filter(|_| table.ends_with("dependencies") && crates.contains(&key))
            .filter(|v| toml_value(v, "git").is_some())
            && let Some((_, rev)) = toml_value(v, "rev").and_then(unquote_string)
            && (rev.is_empty() || !built.starts_with(rev))
        {
            return Some(key.to_owned());
        }
    }
    flush(subtable_crate, subtable_git, subtable_stale)
}

#[cfg(test)]
mod tests {
    #[test]
    fn nsh_git_pins_move_to_this_nsh() {
        let built = "b799cb02bf7b01ffec81b2d2df6b42fee56f9b74";
        let text = "[dependencies]\nnsh-core = { git = \"https://github.com/longbridge/nsh\", rev = \"f930f60\" } # pinned\nnsh-base = { git = \"https://github.com/longbridge/nsh\", tag = \"v0.10.0\", features = [\"a\"] }\nnsh-js = { git = \"https://github.com/longbridge/nsh\", tag = \"nightly\" }\nnsh-macros = { git = \"https://github.com/longbridge/nsh\", rev = \"b799cb0\" }\nnsh-icon = { git = \"https://x/icon\", rev = \"1234567\" }\n";
        let (new, changed) = with_nsh_rev(
            text,
            &["nsh-core", "nsh-base", "nsh-js", "nsh-macros"],
            built,
            "0.10.1",
        )
        .unwrap();
        assert!(
            new.contains(&format!("nsh-core = {{ git = \"https://github.com/longbridge/nsh\", rev = \"{built}\" }} # pinned\n")),
            "{new}"
        );
        assert!(
            new.contains(&format!("nsh-base = {{ git = \"https://github.com/longbridge/nsh\", rev = \"{built}\", features = [\"a\"] }}")),
            "{new}"
        );
        assert!(new.contains("tag = \"nightly\""), "{new}");
        assert!(new.contains("rev = \"b799cb0\""), "{new}");
        assert!(new.contains("rev = \"1234567\""), "{new}");
        assert_eq!(
            changed,
            [
                "nsh-core rev f930f60 -> rev b799cb0",
                "nsh-base tag v0.10.0 -> rev b799cb0"
            ]
        );
        assert!(with_nsh_rev(&new, &["nsh-core", "nsh-base"], built, "0.10.1").is_none());
        // This nsh's own release tag stays.
        let tagged = "[dependencies]\nnsh-core = { git = \"https://github.com/longbridge/nsh\", tag = \"v0.10.1\" }\n";
        assert!(with_nsh_rev(tagged, &["nsh-core"], built, "0.10.1").is_none());
    }

    #[test]
    fn stale_nsh_rev_detects_inline_and_subtable_pins() {
        let built = "b799cb02bf7b01ffec81b2d2df6b42fee56f9b74";
        let crates = &["nsh-core", "nsh-base"];
        assert_eq!(
            stale_nsh_rev(
                "[dependencies]\nnsh-core = { git = \"https://example/nsh\", rev = \"f930f60\" }\n",
                crates,
                built
            ),
            Some("nsh-core".to_owned())
        );
        assert_eq!(
            stale_nsh_rev(
                "[dependencies.nsh-core]\ngit = \"https://example/nsh\"\nrev = \"f930f60\"\n",
                crates,
                built
            ),
            Some("nsh-core".to_owned())
        );
        assert_eq!(
            stale_nsh_rev(
                "[workspace.dependencies.\"nsh-base\"]\ngit = \"https://example/nsh\"\nrev = \"f930f60\"\n",
                crates,
                built
            ),
            Some("nsh-base".to_owned())
        );
        // Matching full SHA, prefix SHA, or branch (no rev) are not stale.
        assert_eq!(
            stale_nsh_rev(
                "[dependencies.nsh-core]\ngit = \"https://example/nsh\"\nrev = \"b799cb0\"\n",
                crates,
                built
            ),
            None
        );
        assert_eq!(
            stale_nsh_rev(
                "[dependencies]\nnsh-core = { git = \"https://example/nsh\", branch = \"main\" }\n",
                crates,
                built
            ),
            None
        );
    }

    use super::*;

    #[test]
    fn nsh_crates_are_raised_to_this_nsh() {
        let version = semver::Version::new(0, 9, 0);
        let text = "[package]\nname = \"app\"\nversion = \"0.8.0\"\n\n[dependencies]\nnsh-core = \"0.8.0\"\nnsh-icon = \"0.2.3\"\nnsh-base = { version = \"^0.8\", features = [\"a\"] }\nnsh-js = { path = \"../js\" }\n\n[target.'cfg(unix)'.dependencies]\nnsh-macros = \"0.9\"\n\n[dev-dependencies]\nnsh-testing = \"0.7\"\n";
        let (new, raised) = with_nsh_raised(
            text,
            &[
                "nsh-core",
                "nsh-base",
                "nsh-js",
                "nsh-macros",
                "nsh-testing",
            ],
            &version,
        )
        .unwrap();
        assert!(new.contains("nsh-core = \"0.9\"\n"), "{new}");
        assert!(new.contains("nsh-icon = \"0.2.3\""), "{new}");
        assert!(
            new.contains("nsh-base = { version = \"0.9\", features = [\"a\"] }"),
            "{new}"
        );
        assert!(new.contains("nsh-js = { path = \"../js\" }"), "{new}");
        assert!(new.contains("nsh-macros = \"0.9\""), "{new}");
        assert!(new.contains("nsh-testing = \"0.9\""), "{new}");
        // The package's own version is not a dependency.
        assert!(
            new.contains("version = \"0.8.0\"\n\n[dependencies]"),
            "{new}"
        );
        assert_eq!(
            raised,
            [
                "nsh-core 0.8.0 -> 0.9",
                "nsh-base ^0.8 -> 0.9",
                "nsh-testing 0.7 -> 0.9"
            ]
        );
        assert!(with_nsh_raised(&new, &["nsh-core"], &version).is_none());
    }

    #[test]
    fn workspace_dependencies_are_raised() {
        let version = semver::Version::new(0, 9, 1);
        let text = "[workspace]\nmembers = [\"a\"]\n\n[workspace.dependencies]\nnsh-core = { version = \"0.8\",\n  default-features = false }\n";
        let (new, _) = with_nsh_raised(text, &["nsh-core"], &version).unwrap();
        assert!(
            new.contains("nsh-core = { version = \"0.9\",\n  default-features = false }"),
            "{new}"
        );
    }

    #[test]
    fn the_app_crate_depends_on_the_nshm() {
        let manifest = "[package]\nname = \"app\"\n\n[dependencies]\nnsh-core = \"0.6\"\n";
        let at = |commit: &str| Dependency {
            place: Place::Git {
                url: "https://x/ui".into(),
                commit: commit.into(),
            },
            features: Vec::new(),
        };
        let new = with_dependency(manifest, "acme-ui", &at("abc"))
            .unwrap()
            .unwrap();
        assert!(
            new.contains(
                "[dependencies]\nacme-ui = { git = \"https://x/ui\", rev = \"abc\" }\nnsh-core"
            ),
            "{new}"
        );
        // Again at another commit: the line is replaced.
        let newer = with_dependency(&new, "acme-ui", &at("def"))
            .unwrap()
            .unwrap();
        assert!(
            newer.contains("rev = \"def\"") && !newer.contains("abc"),
            "{newer}"
        );
        assert_eq!(newer.matches("acme-ui").count(), 1, "{newer}");
        assert!(
            with_dependency(&newer, "acme-ui", &at("def"))
                .unwrap()
                .is_none()
        );
        // Taken from elsewhere: an error, not a second source.
        let other = "[dependencies]\nacme-ui = \"1\"\n";
        assert!(with_dependency(other, "acme-ui", &at("abc")).is_err());
        // From crates.io and a directory.
        let krate = Dependency {
            place: Place::Crate {
                version: "1.2.0".into(),
            },
            features: Vec::new(),
        };
        let new = with_dependency(manifest, "acme-ui", &krate)
            .unwrap()
            .unwrap();
        assert!(new.contains("acme-ui = \"1.2.0\""), "{new}");
        let path = Dependency {
            place: Place::Path {
                path: "../ui".into(),
            },
            features: Vec::new(),
        };
        assert!(with_dependency(&new, "acme-ui", &path).is_err());
        let new = with_dependency(manifest, "acme-ui", &path)
            .unwrap()
            .unwrap();
        assert!(new.contains("acme-ui = { path = \"../ui\" }"), "{new}");
        // With the features the app turns on.
        let featured = Dependency {
            place: Place::Crate {
                version: "0.6.0".into(),
            },
            features: vec!["camera".into()],
        };
        let new = with_dependency(manifest, "nsh-extra", &featured)
            .unwrap()
            .unwrap();
        assert!(
            new.contains("nsh-extra = { version = \"0.6.0\", features = [\"camera\"] }"),
            "{new}"
        );
        let featured = Dependency {
            place: Place::Git {
                url: "https://x/extra".into(),
                commit: "abc".into(),
            },
            features: vec!["camera".into(), "push".into()],
        };
        // Features the manifest has already stay on.
        let manifest =
            "[dependencies]\nnsh-extra = { version = \"0.6.0\", features = [\"push\"] }\n";
        let more = Dependency {
            place: Place::Crate {
                version: "0.6.0".into(),
            },
            features: vec!["camera".into()],
        };
        let new = with_dependency(manifest, "nsh-extra", &more)
            .unwrap()
            .unwrap();
        assert!(
            new.contains("nsh-extra = { version = \"0.6.0\", features = [\"camera\", \"push\"] }"),
            "{new}"
        );
        assert_eq!(
            toml_strings(r#"x = { git = "u", features = ['a', "b"] }"#, "features"),
            ["a", "b"]
        );
        // `default-features` is not `features`, and stays off.
        let manifest = "[dependencies]\nacme-ui = { version = \"1.0.0\", default-features = false, features = [\"push\"] }\n";
        let camera = Dependency {
            place: Place::Crate {
                version: "1.0.0".into(),
            },
            features: vec!["camera".into()],
        };
        let new = with_dependency(manifest, "acme-ui", &camera)
            .unwrap()
            .unwrap();
        assert!(
            new.contains(
                "acme-ui = { version = \"1.0.0\", default-features = false, features = [\"camera\", \"push\"] }"
            ),
            "{new}"
        );
        assert!(toml_strings("x = { default-features = false }", "features").is_empty());
        assert_eq!(
            featured.value_with(true),
            "{ git = \"https://x/extra\", rev = \"abc\", features = [\"camera\", \"push\"] }"
        );
    }

    #[test]
    fn a_crates_features_are_read_from_its_metadata() {
        // `cargo metadata` lists a workspace's packages, implicit features
        // of optional dependencies included.
        let metadata = serde_json::json!({ "packages": [
            { "name": "acme-core", "features": { "fast": [] } },
            { "name": "acme-ui", "features": {
                "default": [],
                "camera": ["dep:tokio"],
                "serde": ["dep:serde"],
            } },
        ] });
        assert_eq!(
            features_of(&metadata, "acme-ui"),
            ["camera", "default", "serde"]
        );
        assert!(features_of(&metadata, "acme-gauge").is_empty());
        assert!(features_of(&serde_json::json!({}), "acme-ui").is_empty());
    }

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative(Path::new("/a/app/rust"), Path::new("/a/ext/ui")),
            "../../ext/ui"
        );
        assert_eq!(relative(Path::new("/a"), Path::new("/a/b")), "b");
    }

    #[test]
    fn a_dependency_is_taken_out() {
        let text = "[package]\nname = \"app\"\n\n[dependencies]\nacme-ui = \"1.2.0\"\nnsh-core = \"0.6\"\n";
        assert_eq!(
            without_dependency(text, "acme-ui").unwrap(),
            "[package]\nname = \"app\"\n\n[dependencies]\nnsh-core = \"0.6\"\n"
        );
        assert_eq!(without_dependency(text, "acme"), None);
    }

    /// #5149: a multi-line inline table is replaced whole, keeping its
    /// features, and the manifest stays valid TOML.
    #[test]
    fn a_multi_line_dependency_is_replaced_whole() {
        let manifest = "[package]\nname = \"repro\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nnsh-extra = { version = \"0.8.1\", features = [\n\t\"speech\",\n\t\"camera\",\n\t\"photos\",\n\t\"share\",\n] }\nnsh-core = \"0.8.1\"\nnsh-base = \"0.8.1\"\n";
        let krate = Dependency {
            place: Place::Crate {
                version: "0.9.0".into(),
            },
            features: vec![],
        };
        let new = with_dependency(manifest, "nsh-extra", &krate)
            .unwrap()
            .unwrap();
        assert_eq!(
            new,
            "[package]\nname = \"repro\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nnsh-extra = { version = \"0.9.0\", features = [\"speech\", \"camera\", \"photos\", \"share\"] }\nnsh-core = \"0.8.1\"\nnsh-base = \"0.8.1\"\n"
        );
        assert_eq!(
            without_dependency(manifest, "nsh-extra").unwrap(),
            "[package]\nname = \"repro\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nnsh-core = \"0.8.1\"\nnsh-base = \"0.8.1\"\n"
        );
    }

    #[test]
    fn multi_line_comments_do_not_corrupt_features_default_features_or_version() {
        let manifest = concat!(
            "[dependencies]\n",
            "nsh-extra = {\n",
            "    version = \"0.8\", # pinned\n",
            "    default-features = false, # off\n",
            "    features = [\n",
            "        # voice features\n",
            "        \"speech\", # voice\n",
            "        \"camera\",\n",
            "        \"foo#bar\", # hash in basic string\n",
            "        '#tag', # hash in literal string\n",
            "    ],\n",
            "}\n",
        );
        let krate = Dependency {
            place: Place::Crate {
                version: "0.9.0".into(),
            },
            features: vec!["push".into()],
        };
        let new = with_dependency(manifest, "nsh-extra", &krate)
            .unwrap()
            .unwrap();
        assert_eq!(
            new,
            "[dependencies]\nnsh-extra = { version = \"0.9.0\", default-features = false, features = [\"push\", \"speech\", \"camera\", \"foo#bar\", \"#tag\"] }\n"
        );

        // Trailing comment on `default-features = false` without a comma.
        let no_comma = concat!(
            "[dependencies]\n",
            "nsh-extra = {\n",
            "    version = \"0.8\",\n",
            "    default-features = false # off\n",
            "}\n",
        );
        let new = with_dependency(no_comma, "nsh-extra", &krate)
            .unwrap()
            .unwrap();
        assert_eq!(
            new,
            "[dependencies]\nnsh-extra = { version = \"0.9.0\", default-features = false, features = [\"push\"] }\n"
        );

        // Multi-line `version` followed by a comment (without trailing comma)
        // and a comment line mentioning the old version string.
        let version = semver::Version::new(0, 9, 0);
        let commented = concat!(
            "[dependencies]\n",
            "nsh-core = {\n",
            "    # previously \"0.8\"\n",
            "    default-features = false,\n",
            "    version = \"0.8\" # pinned\n",
            "}\n",
        );
        let (raised_text, raised) = with_nsh_raised(commented, &["nsh-core"], &version).unwrap();
        assert_eq!(
            raised_text,
            concat!(
                "[dependencies]\n",
                "nsh-core = {\n",
                "    # previously \"0.8\"\n",
                "    default-features = false,\n",
                "    version = \"0.9\" # pinned\n",
                "}\n",
            )
        );
        assert_eq!(raised, ["nsh-core 0.8 -> 0.9"]);
    }

    #[test]
    fn quoted_commas_and_braces_in_toml_values() {
        let version = semver::Version::new(0, 9, 0);
        let manifest = concat!(
            "[dependencies]\n",
            "nsh-core = { version = \">=0.7, <0.8\", features = [\"a\"] }\n",
            "nsh-base = { version = '>=0.7, <0.8', features = [\"b\"] }\n",
        );
        let (new, raised) = with_nsh_raised(manifest, &["nsh-core", "nsh-base"], &version).unwrap();
        assert_eq!(
            new,
            concat!(
                "[dependencies]\n",
                "nsh-core = { version = \"0.9\", features = [\"a\"] }\n",
                "nsh-base = { version = '0.9', features = [\"b\"] }\n",
            )
        );
        assert_eq!(
            raised,
            ["nsh-core >=0.7, <0.8 -> 0.9", "nsh-base >=0.7, <0.8 -> 0.9"]
        );

        assert_eq!(
            toml_value(
                r#"x = { version = ">=0.7, <0.8", features = ["a"] }"#,
                "version"
            ),
            Some(r#"">=0.7, <0.8""#)
        );
        assert_eq!(
            toml_value(r#"x = { path = "../a,b}c", features = ["a"] }"#, "path"),
            Some(r#""../a,b}c""#)
        );
        assert_eq!(
            toml_value(r#"x = { path = "../a\",b}c", features = ["a"] }"#, "path"),
            Some(r#""../a\",b}c""#)
        );
        assert_eq!(
            toml_value(r#"x = { path = "../a\\", features = ["a"] }"#, "path"),
            Some(r#""../a\\""#)
        );
        assert_eq!(
            toml_value(r#"x = { path = '..\a,b}\', features = ["a"] }"#, "path"),
            Some(r#"'..\a,b}\'"#)
        );
        assert_eq!(
            toml_value(r#"x = { path = "../a#b" } # comment"#, "path"),
            Some(r#""../a#b""#)
        );
        assert_eq!(
            toml_value(r#"x = { path = '../a#b' } # comment"#, "path"),
            Some(r#"'../a#b'"#)
        );
        assert_eq!(
            toml_value(
                r#"x = { path = "../a, version = \"9.9\"", version = "0.8" }"#,
                "version"
            ),
            Some(r#""0.8""#)
        );
    }

    #[test]
    fn braces_and_brackets_inside_comments_and_strings_do_not_skew_entries() {
        let manifest = concat!(
            "[dependencies]\n",
            "acme-ui = { # { unclosed in comment\n",
            "    path = \"../dir{1}[2]#hash\", # } ] in comment\n",
            "    features = [\"a\"] # [ in comment\n",
            "} # { trailing\n",
            "other = { path = '..\\dir\\{', features = [\"b\"] } # }\n",
            "escaped = { path = \"../dir\\\\\" } # {\n",
            "nsh-core = \"0.8\"\n",
        );
        let parsed = entries(manifest);
        assert_eq!(parsed.len(), 5, "{parsed:?}");
        assert!(
            parsed[1].0.contains("\"../dir{1}[2]#hash\""),
            "{:?}",
            parsed[1].0
        );
        assert!(!parsed[1].0.contains("unclosed"), "{:?}", parsed[1].0);

        let updated = with_dependency(
            manifest,
            "acme-ui",
            &Dependency {
                place: Place::Path {
                    path: "../dir{1}[2]#hash".into(),
                },
                features: vec!["c".into()],
            },
        )
        .unwrap()
        .unwrap();
        assert!(
            updated.contains(
                "acme-ui = { path = \"../dir{1}[2]#hash\", features = [\"c\", \"a\"] }\n"
            ),
            "{updated}"
        );
        assert!(
            updated.contains("other = { path = '..\\dir\\{', features = [\"b\"] } # }\n"),
            "{updated}"
        );
        assert!(
            updated.contains("escaped = { path = \"../dir\\\\\" } # {\n"),
            "{updated}"
        );
        assert!(updated.contains("nsh-core = \"0.8\"\n"), "{updated}");

        let removed = without_dependency(manifest, "acme-ui").unwrap();
        assert_eq!(
            removed,
            concat!(
                "[dependencies]\n",
                "other = { path = '..\\dir\\{', features = [\"b\"] } # }\n",
                "escaped = { path = \"../dir\\\\\" } # {\n",
                "nsh-core = \"0.8\"\n",
            )
        );
    }

    #[test]
    fn dependencies_header_with_comment_is_recognized() {
        let manifest = concat!(
            "[package]\n",
            "name = \"app\"\n",
            "\n",
            "[dependencies] # app deps\n",
            "nsh-core = \"0.6\"\n",
        );
        let krate = Dependency {
            place: Place::Crate {
                version: "1.2.0".into(),
            },
            features: vec!["camera".into()],
        };
        let added = with_dependency(manifest, "acme-ui", &krate)
            .unwrap()
            .unwrap();
        assert_eq!(
            added,
            concat!(
                "[package]\n",
                "name = \"app\"\n",
                "\n",
                "[dependencies] # app deps\n",
                "acme-ui = { version = \"1.2.0\", features = [\"camera\"] }\n",
                "nsh-core = \"0.6\"\n",
            )
        );

        let updated = with_dependency(
            &added,
            "acme-ui",
            &Dependency {
                place: Place::Crate {
                    version: "1.3.0".into(),
                },
                features: vec!["push".into()],
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            updated,
            concat!(
                "[package]\n",
                "name = \"app\"\n",
                "\n",
                "[dependencies] # app deps\n",
                "acme-ui = { version = \"1.3.0\", features = [\"push\", \"camera\"] }\n",
                "nsh-core = \"0.6\"\n",
            )
        );

        let removed = without_dependency(&updated, "acme-ui").unwrap();
        assert_eq!(removed, manifest);

        // Quoted `#` inside a target table header is not treated as a comment.
        let target_manifest = concat!(
            "[target.'cfg(feature = \"a#b\")'.dependencies] # target deps\n",
            "nsh-core = \"0.8\"\n",
        );
        let (raised_text, raised) = with_nsh_raised(
            target_manifest,
            &["nsh-core"],
            &semver::Version::new(0, 9, 0),
        )
        .unwrap();
        assert_eq!(
            raised_text,
            concat!(
                "[target.'cfg(feature = \"a#b\")'.dependencies] # target deps\n",
                "nsh-core = \"0.9\"\n",
            )
        );
        assert_eq!(raised, ["nsh-core 0.8 -> 0.9"]);
    }

    #[test]
    fn strip_comment_respects_toml_strings() {
        assert_eq!(strip_comment("nsh-core = \"0.8\""), "nsh-core = \"0.8\"");
        assert_eq!(strip_comment("  # full-line comment"), "  ");
        assert_eq!(
            strip_comment("[dependencies] # app deps"),
            "[dependencies] "
        );
        assert_eq!(
            strip_comment(r#"path = "../foo#bar" # local"#),
            r#"path = "../foo#bar" "#
        );
        assert_eq!(
            strip_comment(r#"tag = '#tag' # literal"#),
            r#"tag = '#tag' "#
        );
        assert_eq!(
            strip_comment(r##"escaped = "a\"#b" # real"##),
            r##"escaped = "a\"#b" "##
        );
        assert_eq!(
            strip_comment(r#"slash = "a\\" # real"#),
            r#"slash = "a\\" "#
        );
        assert_eq!(
            strip_comment(r#"literal_slash = 'a\' # real"#),
            r#"literal_slash = 'a\' "#
        );
    }
}
