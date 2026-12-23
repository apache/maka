/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Terminal keystroke encoder (xterm / DECCKM / Option-as-Alt) and shell-safe path escaping.

use nsh_core::picker::PickedFile;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KeySpec {
    pub stroke: String,
    pub normal: &'static str,
    pub app_cursor: Option<&'static str>,
}

/// Keybindings active while the terminal canvas has keyboard focus.
/// App-level shortcuts (Cmd+W/T/D/F/G/K/C/V/A/+/-/0, Opt+Cmd+Arrows,
/// Shift+Cmd+Enter, Ctrl+`, Ctrl+Shift+Space) are intentionally omitted
/// so they propagate to the workbench keymap.
pub(super) fn key_specs(apple: bool, option_as_alt: bool) -> Vec<KeySpec> {
    let mut out = Vec::with_capacity(140);
    let mut push = |stroke: &str, normal: &'static str, app_cursor: Option<&'static str>| {
        out.push(KeySpec {
            stroke: stroke.to_owned(),
            normal,
            app_cursor,
        });
    };

    // Core navigation & editing keys.
    push("enter", "\r", None);
    push("shift+enter", "\r", None);
    push("tab", "\t", None);
    push("shift+tab", "\x1b[Z", None);
    push("backspace", "\x7f", None);
    push("shift+backspace", "\x7f", None);
    push("ctrl+backspace", "\x08", None);
    push("alt+backspace", "\x1b\x7f", None);
    push("escape", "\x1b", None);

    push("up", "\x1b[A", Some("\x1bOA"));
    push("down", "\x1b[B", Some("\x1bOB"));
    push("right", "\x1b[C", Some("\x1bOC"));
    push("left", "\x1b[D", Some("\x1bOD"));
    push("home", "\x1b[H", Some("\x1bOH"));
    push("end", "\x1b[F", Some("\x1bOF"));
    push("insert", "\x1b[2~", None);
    push("delete", "\x1b[3~", None);
    push("pageup", "\x1b[5~", None);
    push("pagedown", "\x1b[6~", None);

    // Modified arrows & navigation (xterm modifier encoding: 2=Shift, 3=Alt, 5=Ctrl, 6=Ctrl+Shift).
    push("shift+up", "\x1b[1;2A", None);
    push("shift+down", "\x1b[1;2B", None);
    push("shift+right", "\x1b[1;2C", None);
    push("shift+left", "\x1b[1;2D", None);
    push("shift+home", "\x1b[1;2H", None);
    push("shift+end", "\x1b[1;2F", None);
    push("shift+delete", "\x1b[3;2~", None);

    push("alt+up", "\x1b[1;3A", None);
    push("alt+down", "\x1b[1;3B", None);
    push("alt+right", "\x1bf", None);
    push("alt+left", "\x1bb", None);
    push("alt+home", "\x1b[1;3H", None);
    push("alt+end", "\x1b[1;3F", None);
    push("alt+delete", "\x1b[3;3~", None);

    push("ctrl+up", "\x1b[1;5A", None);
    push("ctrl+down", "\x1b[1;5B", None);
    push("ctrl+right", "\x1b[1;5C", None);
    push("ctrl+left", "\x1b[1;5D", None);
    push("ctrl+home", "\x1b[1;5H", None);
    push("ctrl+end", "\x1b[1;5F", None);
    push("ctrl+delete", "\x1b[3;5~", None);

    // macOS Cmd+Left / Cmd+Right / Cmd+Backspace readline ergonomics.
    if apple {
        push("cmd+left", "\x01", None);
        push("cmd+right", "\x05", None);
        push("cmd+backspace", "\x15", None);
    }

    // Function keys F1-F12.
    push("f1", "\x1bOP", None);
    push("f2", "\x1bOQ", None);
    push("f3", "\x1bOR", None);
    push("f4", "\x1bOS", None);
    push("f5", "\x1b[15~", None);
    push("f6", "\x1b[17~", None);
    push("f7", "\x1b[18~", None);
    push("f8", "\x1b[19~", None);
    push("f9", "\x1b[20~", None);
    push("f10", "\x1b[21~", None);
    push("f11", "\x1b[23~", None);
    push("f12", "\x1b[24~", None);

    // Control characters Ctrl+A..Z and common control punctuation.
    const CTRL_LETTERS: [(&str, &str); 26] = [
        ("ctrl+a", "\x01"),
        ("ctrl+b", "\x02"),
        ("ctrl+c", "\x03"),
        ("ctrl+d", "\x04"),
        ("ctrl+e", "\x05"),
        ("ctrl+f", "\x06"),
        ("ctrl+g", "\x07"),
        ("ctrl+h", "\x08"),
        ("ctrl+i", "\x09"),
        ("ctrl+j", "\x0a"),
        ("ctrl+k", "\x0b"),
        ("ctrl+l", "\x0c"),
        ("ctrl+m", "\x0d"),
        ("ctrl+n", "\x0e"),
        ("ctrl+o", "\x0f"),
        ("ctrl+p", "\x10"),
        ("ctrl+q", "\x11"),
        ("ctrl+r", "\x12"),
        ("ctrl+s", "\x13"),
        ("ctrl+t", "\x14"),
        ("ctrl+u", "\x15"),
        ("ctrl+v", "\x16"),
        ("ctrl+w", "\x17"),
        ("ctrl+x", "\x18"),
        ("ctrl+y", "\x19"),
        ("ctrl+z", "\x1a"),
    ];
    for (stroke, seq) in CTRL_LETTERS {
        push(stroke, seq, None);
    }
    push("ctrl+space", "\x00", None);
    push("ctrl+[", "\x1b", None);
    push("ctrl+\\", "\x1c", None);
    push("ctrl+]", "\x1d", None);
    push("ctrl+-", "\x1f", None);
    push("ctrl+/", "\x1f", None);

    // Alt / Option-as-Alt (Opt+B, Opt+F, Opt+D, Opt+., etc.).
    if !apple || option_as_alt {
        const ALT_KEYS: [(&str, &str); 41] = [
            ("alt+a", "\x1ba"),
            ("alt+b", "\x1bb"),
            ("alt+c", "\x1bc"),
            ("alt+d", "\x1bd"),
            ("alt+e", "\x1be"),
            ("alt+f", "\x1bf"),
            ("alt+g", "\x1bg"),
            ("alt+h", "\x1bh"),
            ("alt+i", "\x1bi"),
            ("alt+j", "\x1bj"),
            ("alt+k", "\x1bk"),
            ("alt+l", "\x1bl"),
            ("alt+m", "\x1bm"),
            ("alt+n", "\x1bn"),
            ("alt+o", "\x1bo"),
            ("alt+p", "\x1bp"),
            ("alt+q", "\x1bq"),
            ("alt+r", "\x1br"),
            ("alt+s", "\x1bs"),
            ("alt+t", "\x1bt"),
            ("alt+u", "\x1bu"),
            ("alt+v", "\x1bv"),
            ("alt+w", "\x1bw"),
            ("alt+x", "\x1bx"),
            ("alt+y", "\x1by"),
            ("alt+z", "\x1bz"),
            ("alt+0", "\x1b0"),
            ("alt+1", "\x1b1"),
            ("alt+2", "\x1b2"),
            ("alt+3", "\x1b3"),
            ("alt+4", "\x1b4"),
            ("alt+5", "\x1b5"),
            ("alt+6", "\x1b6"),
            ("alt+7", "\x1b7"),
            ("alt+8", "\x1b8"),
            ("alt+9", "\x1b9"),
            ("alt+.", "\x1b."),
            ("alt+,", "\x1b,"),
            ("alt+/", "\x1b/"),
            ("alt+-", "\x1b-"),
            ("alt+=", "\x1b="),
        ];
        for (stroke, seq) in ALT_KEYS {
            push(stroke, seq, None);
        }
    }

    out
}

pub(super) fn encode_spec(spec: &KeySpec, app_cursor: bool) -> &'static str {
    if app_cursor {
        spec.app_cursor.unwrap_or(spec.normal)
    } else {
        spec.normal
    }
}

pub(super) fn escape_shell_path(path: &str, powershell: bool) -> String {
    if path.is_empty() {
        return "''".to_owned();
    }
    if powershell {
        let safe = path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || r"\/:._-+".contains(c));
        if safe {
            path.to_owned()
        } else {
            let mut quoted = String::with_capacity(path.len() + 2);
            quoted.push('\'');
            for c in path.chars() {
                // PowerShell also treats U+2018 through U+201B as single-quote delimiters.
                if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
                    quoted.push(c);
                }
                quoted.push(c);
            }
            quoted.push('\'');
            quoted
        }
    } else {
        let safe = path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c));
        if safe {
            path.to_owned()
        } else {
            format!("'{}'", path.replace('\'', "'\\''"))
        }
    }
}

pub(super) fn escape_file_uris(uris: &[String], powershell: bool) -> String {
    let mut out = Vec::new();
    for uri in uris {
        let path = if uri.to_ascii_lowercase().starts_with("file://") {
            url::Url::parse(uri)
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            Some(uri.clone())
        };
        if let Some(p) = path
            && !p.is_empty()
        {
            out.push(escape_shell_path(&p, powershell));
        }
    }
    out.join(" ")
}

pub(super) fn persist_dropped_files(files: &[PickedFile]) -> Vec<String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut uris = Vec::new();
    for f in files {
        let dir: PathBuf = std::env::temp_dir().join(format!(
            "maka-term-drop-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let name = Path::new(&f.name).file_name().unwrap_or("file".as_ref());
        let path = dir.join(name);
        if std::fs::write(&path, &*f.data).is_ok()
            && let Ok(u) = url::Url::from_file_path(&path)
        {
            uris.push(u.to_string());
        }
    }
    uris
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_arrows_decckm_and_option_as_alt() {
        let specs = key_specs(true, true);
        let find = |k: &str| specs.iter().find(|s| s.stroke == k).unwrap();
        assert_eq!(encode_spec(find("up"), false), "\x1b[A");
        assert_eq!(encode_spec(find("up"), true), "\x1bOA");
        assert_eq!(encode_spec(find("alt+b"), false), "\x1bb");
        assert_eq!(encode_spec(find("alt+f"), false), "\x1bf");
        assert_eq!(encode_spec(find("alt+d"), false), "\x1bd");
        assert_eq!(encode_spec(find("alt+."), false), "\x1b.");
        assert_eq!(encode_spec(find("cmd+left"), false), "\x01");
        assert_eq!(encode_spec(find("ctrl+c"), false), "\x03");

        let no_alt = key_specs(true, false);
        assert!(!no_alt.iter().any(|s| s.stroke == "alt+b"));
    }

    #[test]
    fn escapes_unix_and_windows_paths_safely() {
        assert_eq!(escape_shell_path("/a/b-1.png", false), "/a/b-1.png");
        assert_eq!(
            escape_shell_path("/a/My File (1).rs", false),
            "'/a/My File (1).rs'"
        );
        assert_eq!(
            escape_shell_path("https://example.com/?a=1&b=$(id)", false),
            "'https://example.com/?a=1&b=$(id)'"
        );
        assert_eq!(escape_shell_path("/a/it's.txt", false), "'/a/it'\\''s.txt'");
        assert_eq!(
            escape_shell_path(r"C:\tmp\report.txt", false),
            r"'C:\tmp\report.txt'"
        );
        assert_eq!(
            escape_shell_path(r"C:\tmp\O'Brien.txt", false),
            r"'C:\tmp\O'\''Brien.txt'"
        );
        for quote in ['\'', '‘', '’', '‚', '‛'] {
            let path = format!(r"C:\tmp\O{quote}Brien.txt");
            assert_eq!(
                escape_shell_path(&path, true),
                format!(r"'C:\tmp\O{quote}{quote}Brien.txt'")
            );
        }
        assert_eq!(
            escape_shell_path(r"C:\My Files\$env:PATH's.txt", true),
            r"'C:\My Files\$env:PATH''s.txt'"
        );
    }
}
