//! The default keymaps, checked binding by binding on each platform:
//! every default runs its action in its context, no table binds a keystroke
//! twice in one context, every action has a key on every platform (but the
//! listed macOS-only ones), each platform keeps its own conventions, and an
//! app's table rebinds or unbinds any default in its context alone.
//!
//! `defaults.matrix` lists every default action with its keys on macOS,
//! Windows and Linux side by side; `defaults_match_the_matrix` keeps it equal
//! to the tables (`NSH_UPDATE_KEYMAP_MATRIX=1 cargo test -p nsh-core
//! defaults_match_the_matrix` writes it again after a change of a table).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::*;

/// The three desktop tables, with the OS each is for.
const TABLES: [(Os, &str, &str); 3] = [
    (Os::MacOs, "macos", include_str!("default-macos.json")),
    (Os::Windows, "windows", include_str!("default-windows.json")),
    (Os::Linux, "linux", include_str!("default-linux.json")),
];

/// Actions only macOS binds by default, each a macOS text convention with no
/// counterpart on Windows or Linux.
const MACOS_ONLY: [(&str, &str); 3] = [
    // Cmd+E: "Use Selection for Find".
    ("Editor", "editor::FindWithSelection"),
    // Ctrl+T: Cocoa's transpose.
    ("Editor", "editor::TransposeChars"),
    // Cmd+U: undo the last selection change.
    ("Editor", "editor::UndoSelection"),
];

/// One binding of a default table, as written.
struct Entry {
    context: Option<String>,
    keys: String,
    action: Option<String>,
}

fn entries(json: &str) -> Vec<Entry> {
    let sections: Vec<Value> = serde_json::from_str(json).unwrap();
    let mut out = Vec::new();
    for section in sections {
        let context = section["context"].as_str().map(str::to_owned);
        for (keys, action) in section["bindings"].as_object().unwrap() {
            let action = match action {
                Value::String(name) => Some(name.clone()),
                Value::Array(pair) => Some(pair[0].as_str().unwrap().to_owned()),
                _ => None,
            };
            out.push(Entry {
                context: context.clone(),
                keys: keys.clone(),
                action,
            });
        }
    }
    out
}

/// The smallest key context `predicate` holds for: its names and values
/// (outside a `!`), the left side of each `||`.
fn context_for(predicate: &ContextPredicate, into: &mut KeyContext) {
    match predicate {
        ContextPredicate::Name(name) => *into = std::mem::take(into).named(name),
        ContextPredicate::Equal(key, value) => *into = std::mem::take(into).with(key, value),
        ContextPredicate::NotEqual(..) | ContextPredicate::Not(_) => {}
        ContextPredicate::And(a, b) => {
            context_for(a, into);
            context_for(b, into);
        }
        ContextPredicate::Or(a, _) => context_for(a, into),
    }
}

/// The focus chain where `context` (none: the root) is the focused
/// element's.
fn chain_for(context: Option<&str>) -> Vec<KeyContext> {
    let Some(context) = context else {
        return Vec::new();
    };
    let predicate = ContextPredicate::parse(context).unwrap();
    let mut key_context = KeyContext::default();
    context_for(&predicate, &mut key_context);
    assert!(
        predicate.eval(&key_context),
        "{context:?}: no key context found that it holds for"
    );
    vec![key_context]
}

fn key(keys: &str, os: Os) -> Keystroke {
    Keystroke::parse(keys, os).unwrap_or_else(|e| panic!("{keys:?} on {os:?}: {e}"))
}

fn name_of(keymap: &ActionKeymap, keys: &str, os: Os, chain: &[KeyContext]) -> Option<String> {
    keymap
        .resolve(&key(keys, os), chain)
        .map(|a| a.name().to_owned())
}

/// Each default binding of each platform runs its action when the focused
/// element has its context (none is shadowed by another binding).
#[test]
fn every_default_runs_its_action_on_its_platform() {
    for (os, file, json) in TABLES {
        let keymap = ActionKeymap::defaults(os, false);
        let entries = entries(json);
        assert!(entries.len() > 150, "{file}: {} bindings", entries.len());
        for entry in &entries {
            let chain = chain_for(entry.context.as_deref());
            assert_eq!(
                name_of(&keymap, &entry.keys, os, &chain),
                entry.action,
                "{file}: {:?} in {:?}",
                entry.keys,
                entry.context
            );
        }
    }
}

/// No table binds one keystroke twice in one context (the second would
/// hide the first without a word).
#[test]
fn no_keystroke_is_bound_twice_in_a_context() {
    for (os, file, json) in TABLES {
        let mut seen = BTreeMap::new();
        for entry in entries(json) {
            let keystroke = key(&entry.keys, os).to_string();
            if let Some(before) = seen.insert(
                (entry.context.clone(), keystroke.clone()),
                entry.keys.clone(),
            ) {
                panic!(
                    "{file}: {:?} and {before:?} are both {keystroke} in {:?}",
                    entry.keys, entry.context
                );
            }
        }
    }
}

/// Every action a platform binds in a context, the others bind there too,
/// but for the macOS-only text commands.
#[test]
fn every_action_has_a_key_on_every_platform() {
    let actions: Vec<BTreeSet<(Option<String>, String)>> = TABLES
        .iter()
        .map(|(_, _, json)| {
            entries(json)
                .into_iter()
                .filter_map(|e| Some((e.context, e.action?)))
                .collect()
        })
        .collect();
    let all: BTreeSet<_> = actions.iter().flatten().cloned().collect();
    for (context, action) in &all {
        let missing: Vec<&str> = TABLES
            .iter()
            .zip(&actions)
            .filter(|(_, set)| !set.contains(&(context.clone(), action.clone())))
            .map(|((_, file, _), _)| *file)
            .collect();
        let macos_only = MACOS_ONLY
            .iter()
            .any(|(c, a)| context.as_deref() == Some(*c) && a == action);
        if macos_only {
            assert_eq!(missing, ["windows", "linux"], "{action} in {context:?}");
        } else {
            assert!(
                missing.is_empty(),
                "{action} in {context:?} has no key on {missing:?}"
            );
        }
    }
}

/// macOS uses Command and no function keys; Windows and Linux use Ctrl and
/// no Command (Windows) key; `mod` is each platform's command key.
#[test]
fn each_platform_keeps_its_conventions() {
    let is_fkey = |k: &str| k.len() > 1 && k.starts_with('f') && k[1..].parse::<u8>().is_ok();
    for (os, file, json) in TABLES {
        for entry in entries(json) {
            let parts: Vec<&str> = entry.keys.split('+').collect();
            let last = parts.last().unwrap();
            if os == Os::MacOs {
                assert!(
                    !is_fkey(last),
                    "macOS default {} uses a function key",
                    entry.keys
                );
            } else {
                for modifier in &parts[..parts.len() - 1] {
                    assert!(
                        !matches!(*modifier, "cmd" | "super" | "win" | "meta"),
                        "{file} default {} uses the Command key",
                        entry.keys
                    );
                }
            }
        }
        let keymap = ActionKeymap::defaults(os, false);
        let editor = [KeyContext::new("Editor")];
        let command = if os == Os::MacOs { "cmd" } else { "ctrl" };
        assert_eq!(key("mod+z", os), key(&format!("{command}+z"), os), "{file}");
        for (keys, action) in [
            ("mod+z", "editor::Undo"),
            ("mod+a", "editor::SelectAll"),
            ("mod+c", "editor::Copy"),
            ("mod+x", "editor::Cut"),
            ("mod+v", "editor::Paste"),
            ("mod+f", "editor::Find"),
        ] {
            assert_eq!(
                name_of(&keymap, keys, os, &editor).as_deref(),
                Some(action),
                "{file}: {keys}"
            );
        }
        // The other platforms' command key runs nothing.
        let other = if os == Os::MacOs { "ctrl+z" } else { "alt+z" };
        assert_eq!(
            name_of(&keymap, other, os, &editor),
            None,
            "{file}: {other}"
        );
        assert_eq!(
            name_of(&keymap, "mod+shift+p", os, &[]).as_deref(),
            Some("command::Toggle"),
            "{file}"
        );
    }
    let mac = ActionKeymap::defaults(Os::MacOs, false);
    let editor = [KeyContext::new("Editor")];
    for (keys, action) in [
        ("cmd+left", "editor::LineStart"),
        ("cmd+right", "editor::LineEnd"),
        ("cmd+up", "editor::DocumentStart"),
        ("cmd+down", "editor::DocumentEnd"),
        ("alt+left", "editor::WordLeft"),
        ("ctrl+cmd+e", "editor::Rename"),
        ("cmd+shift+z", "editor::Redo"),
    ] {
        assert_eq!(
            name_of(&mac, keys, Os::MacOs, &editor).as_deref(),
            Some(action),
            "macos: {keys}"
        );
    }
    for os in [Os::Windows, Os::Linux] {
        let keymap = ActionKeymap::defaults(os, false);
        for (keys, action) in [
            ("home", "editor::LineStart"),
            ("end", "editor::LineEnd"),
            ("ctrl+home", "editor::DocumentStart"),
            ("ctrl+end", "editor::DocumentEnd"),
            ("ctrl+left", "editor::WordLeft"),
            ("f2", "editor::Rename"),
            ("ctrl+shift+z", "editor::Redo"),
        ] {
            assert_eq!(
                name_of(&keymap, keys, os, &editor).as_deref(),
                Some(action),
                "{os:?}: {keys}"
            );
        }
    }
    let win = ActionKeymap::defaults(Os::Windows, false);
    assert_eq!(
        name_of(&win, "ctrl+y", Os::Windows, &editor).as_deref(),
        Some("editor::Redo")
    );
    let linux = ActionKeymap::defaults(Os::Linux, false);
    assert_eq!(name_of(&linux, "ctrl+y", Os::Linux, &editor), None);
}

/// iOS takes macOS's table, Android Linux's, a browser the table of the
/// platform it runs on.
#[test]
fn other_platforms_take_a_desktop_table() {
    let keys = |os, apple| -> Vec<String> {
        ActionKeymap::defaults(os, apple)
            .keystrokes()
            .iter()
            .map(|k| k.to_string())
            .collect()
    };
    assert_eq!(keys(Os::Ios, false), keys(Os::MacOs, false));
    assert_eq!(keys(Os::Android, false), keys(Os::Linux, false));
    assert_eq!(keys(Os::Web, true), keys(Os::MacOs, false));
    assert_eq!(keys(Os::Web, false), keys(Os::Windows, false));
}

/// On each platform, an app's table rebinds every default in its context
/// and `null` unbinds it, leaving the same keystroke in other contexts and
/// the other defaults as they were.
#[test]
fn an_app_rebinds_and_unbinds_every_default() {
    for (os, file, json) in TABLES {
        let entries = entries(json);
        let base = ActionKeymap::defaults(os, false);
        for (i, entry) in entries.iter().enumerate() {
            if entry.action.is_none() {
                continue;
            }
            let chain = chain_for(entry.context.as_deref());
            let section = |action: &str| match &entry.context {
                Some(context) => format!(
                    r#"[{{ "context": {context:?}, "bindings": {{ {:?}: {action} }} }}]"#,
                    entry.keys
                ),
                None => format!(r#"[{{ "bindings": {{ {:?}: {action} }} }}]"#, entry.keys),
            };
            let what = format!("{file}: {:?} in {:?}", entry.keys, entry.context);

            let mut keymap = base.clone();
            keymap.load_json(&section(r#""app::Other""#)).unwrap();
            assert_eq!(
                name_of(&keymap, &entry.keys, os, &chain).as_deref(),
                Some("app::Other"),
                "rebind {what}"
            );
            // The rest stay: the neighbouring default, and the same
            // keystroke in the other contexts.
            let others = entries.iter().enumerate().filter(|(j, e)| {
                *j != i
                    && e.action.is_some()
                    && (*j + 1 == i
                        || j == &(i + 1)
                        || (e.context != entry.context && key(&e.keys, os) == key(&entry.keys, os)))
            });
            for (_, other) in others {
                let other_chain = chain_for(other.context.as_deref());
                if base
                    .resolve(&key(&other.keys, os), &other_chain)
                    .map(|a| a.name())
                    != other.action.as_deref()
                {
                    continue;
                }
                // A rebinding in a context the other chain also holds for
                // reaches it by design (`Editor` under `Editor && completing`).
                let reaches = match (entry.context.as_deref(), other_chain.first()) {
                    (Some(c), Some(other)) => ContextPredicate::parse(c).unwrap().eval(other),
                    (None, None) => true,
                    _ => false,
                };
                if reaches && key(&other.keys, os) == key(&entry.keys, os) {
                    continue;
                }
                assert_eq!(
                    name_of(&keymap, &other.keys, os, &other_chain),
                    other.action,
                    "rebinding {what} changed {:?} in {:?}",
                    other.keys,
                    other.context
                );
            }

            keymap.load_json(&section("null")).unwrap();
            assert_eq!(
                name_of(&keymap, &entry.keys, os, &chain),
                None,
                "unbind {what}"
            );
            // A later table binds it again.
            keymap.load_json(&section(r#""app::Again""#)).unwrap();
            assert_eq!(
                name_of(&keymap, &entry.keys, os, &chain).as_deref(),
                Some("app::Again"),
                "bind again {what}"
            );
        }
    }
}

/// An overlay's Escape is `overlay::Dismiss` in each overlay on each
/// platform, and unbinding it in one overlay keeps it in the others.
#[test]
fn escape_dismisses_each_overlay_and_unbinds_per_overlay() {
    let overlays = ["Dialog", "Popover", "Sheet", "Tooltip", "Menu", "MenuBar"];
    for (os, file, _) in TABLES {
        let mut keymap = ActionKeymap::defaults(os, false);
        for overlay in overlays {
            assert_eq!(
                name_of(&keymap, "escape", os, &[KeyContext::new(overlay)]).as_deref(),
                Some("overlay::Dismiss"),
                "{file}: {overlay}"
            );
        }
        keymap
            .load_json(r#"[{ "context": "Sheet", "bindings": { "escape": null } }]"#)
            .unwrap();
        assert_eq!(
            name_of(&keymap, "escape", os, &[KeyContext::new("Sheet")]),
            None
        );
        // A dialog in a sheet still closes, the sheet under it does not.
        assert_eq!(
            name_of(
                &keymap,
                "escape",
                os,
                &[KeyContext::new("Dialog"), KeyContext::new("Sheet")]
            )
            .as_deref(),
            Some("overlay::Dismiss"),
            "{file}"
        );
        // An open completion list takes Escape before its editor's dialog.
        let chain = [
            KeyContext::new("Editor").named("completing"),
            KeyContext::new("Dialog"),
        ];
        assert_eq!(
            name_of(&keymap, "escape", os, &chain).as_deref(),
            Some("completion::Dismiss"),
            "{file}"
        );
    }
}

/// The matrix of every default action and its keys per platform.
fn matrix() -> String {
    // (context, action) -> keys per table.
    let mut rows: BTreeMap<(String, String), [Vec<String>; 3]> = BTreeMap::new();
    for (i, (_, _, json)) in TABLES.iter().enumerate() {
        for entry in entries(json) {
            let Some(action) = entry.action else { continue };
            let context = entry.context.unwrap_or_else(|| "(root)".into());
            rows.entry((context, action)).or_default()[i].push(entry.keys);
        }
    }
    let mut out = String::from(
        "# Every default action and its keys: context | action | macOS | Windows | Linux.\n\
         # Written by `NSH_UPDATE_KEYMAP_MATRIX=1 cargo test -p nsh-core defaults_match_the_matrix`.\n",
    );
    for ((context, action), mut keys) in rows {
        // JSON object order depends on serde_json's features; sort for a stable file.
        keys.iter_mut().for_each(|k| k.sort());
        let cell = |k: &Vec<String>| {
            if k.is_empty() {
                "-".to_owned()
            } else {
                k.join(", ")
            }
        };
        out.push_str(&format!(
            "{context} | {action} | {} | {} | {}\n",
            cell(&keys[0]),
            cell(&keys[1]),
            cell(&keys[2])
        ));
    }
    out
}

#[test]
fn defaults_match_the_matrix() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/actions/defaults.matrix");
    let now = matrix();
    if std::env::var_os("NSH_UPDATE_KEYMAP_MATRIX").is_some() {
        std::fs::write(path, &now).unwrap();
        return;
    }
    let written = include_str!("defaults.matrix");
    if written != now {
        let diff: Vec<String> = now
            .lines()
            .filter(|l| !written.lines().any(|w| w == *l))
            .map(|l| format!("+ {l}"))
            .chain(
                written
                    .lines()
                    .filter(|w| !now.lines().any(|l| l == *w))
                    .map(|l| format!("- {l}")),
            )
            .collect();
        panic!(
            "the default tables changed; check the rows below, then write the matrix again \
             with NSH_UPDATE_KEYMAP_MATRIX=1:\n{}",
            diff.join("\n")
        );
    }
}
