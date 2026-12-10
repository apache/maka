//! Maps `script:LINE:COL` locations in JS stack traces back to the app
//! sources with source maps: the bundle's (`bundle.js`), its chunks'
//! (`Screen.js`) and, during development, those of hot updates.

use std::{fmt::Write as _, ops::Range, path::PathBuf, sync::Arc};

use nsh_js::BUNDLE_NAME;
use oxc_sourcemap::{SourceMap, Token};

/// Compact parsed source map for stack-trace symbolication.
///
/// Drops `sourcesContent`, `names`, and other unused sections immediately after
/// decoding, and caches per-line token slice ranges once so repeated `rewrite`
/// calls binary-search directly without rescanning all tokens.
struct ParsedMap {
    /// Source paths with any leading `"./"` already stripped.
    sources: Box<[Box<str>]>,
    /// Decoded tokens in `(dst_line, dst_col)` order.
    tokens: Box<[Token]>,
    /// For each 0-based `dst_line`, the half-open slice range in `tokens`.
    lines: Box<[Range<usize>]>,
}

impl ParsedMap {
    fn from_json(json: &str) -> Option<Self> {
        let parts = SourceMap::from_json_string(json).ok()?.into_parts();
        let sources: Box<[Box<str>]> = parts
            .sources
            .into_iter()
            .map(|source| source.trim_start_matches("./").into())
            .collect();
        let tokens = parts.tokens;
        let lines = build_line_table(&tokens);
        Some(Self {
            sources,
            tokens,
            lines,
        })
    }

    fn lookup(&self, line: u32, col: u32) -> Option<(&str, Token)> {
        let range = self.lines.get(line as usize)?;
        let slice = &self.tokens[range.clone()];
        let token = greatest_lower_bound(slice, col)?;
        let source = self.sources.get(token.get_source_id()? as usize)?;
        Some((source, token))
    }
}

fn build_line_table(tokens: &[Token]) -> Box<[Range<usize>]> {
    let Some(last) = tokens.last() else {
        return Box::new([]);
    };
    let mut lines = vec![0..0; last.get_dst_line() as usize + 1];
    let mut start = 0;
    let mut line = 0u32;
    for (idx, token) in tokens.iter().enumerate() {
        let dst_line = token.get_dst_line();
        if dst_line != line {
            if let Some(slot) = lines.get_mut(line as usize) {
                *slot = start..idx;
            }
            start = idx;
            line = dst_line;
        }
    }
    if let Some(slot) = lines.get_mut(line as usize) {
        *slot = start..tokens.len();
    }
    lines.into_boxed_slice()
}

/// Matches `oxc_sourcemap::SourceMap::lookup_token`: returns the first token
/// with the greatest `dst_col <= col` on the line.
fn greatest_lower_bound(slice: &[Token], col: u32) -> Option<Token> {
    let mut idx = match slice.binary_search_by_key(&col, Token::get_dst_col) {
        Ok(index) => index,
        Err(index) => return slice.get(index.checked_sub(1)?).copied(),
    };
    while idx > 0 && slice[idx - 1].get_dst_col() == col {
        idx -= 1;
    }
    slice.get(idx).copied()
}

enum SourceMapState {
    /// Raw JSON in memory; dropped on first parse attempt.
    Json(Arc<str>),
    /// Path to a sibling `.map` file on disk; read on first error and dropped.
    Path(PathBuf),
    /// Parsed tokens and cached per-line lookup table.
    Parsed(ParsedMap),
    /// Missing, unreadable, empty, or invalid; never retried.
    Unavailable,
}

impl SourceMapState {
    fn ensure_parsed(&mut self) -> Option<&ParsedMap> {
        if matches!(self, Self::Json(_) | Self::Path(_)) {
            let parsed = match std::mem::replace(self, Self::Unavailable) {
                Self::Json(json) => ParsedMap::from_json(&json),
                Self::Path(path) => std::fs::read_to_string(&path)
                    .ok()
                    .filter(|json| !json.is_empty())
                    .and_then(|json| ParsedMap::from_json(&json)),
                Self::Parsed(_) | Self::Unavailable => unreachable!(),
            };
            if let Some(map) = parsed {
                *self = Self::Parsed(map);
            }
        }
        match self {
            Self::Parsed(map) => Some(map),
            _ => None,
        }
    }
}

struct Script {
    /// `name:` as it appears in stack traces.
    needle: String,
    /// Loaded and parsed on first use: errors are rare, reading/parsing is not free.
    state: SourceMapState,
}

pub(crate) struct Symbolicator {
    scripts: Vec<Script>,
}

impl Symbolicator {
    pub(crate) fn new(json: Option<Arc<str>>) -> Self {
        let mut s = Self {
            scripts: Vec::new(),
        };
        if let Some(json) = json {
            s.add(BUNDLE_NAME, json);
        }
        s
    }

    /// Creates a symbolicator for `bundle`, preferring an explicit in-memory
    /// source map and otherwise deferring disk reads via `source_map_path`.
    pub(crate) fn from_bundle(bundle: &crate::Bundle) -> Self {
        let mut s = Self::new(None);
        if let Some(json) = &bundle.source_map {
            s.add(BUNDLE_NAME, json.clone());
        } else if let Some(path) = &bundle.source_map_path {
            s.add_path(BUNDLE_NAME, path.clone());
        }
        s
    }

    /// Adds the source map of the script `name`.
    pub(crate) fn add(&mut self, name: &str, json: Arc<str>) {
        self.scripts.push(Script {
            needle: format!("{name}:"),
            state: SourceMapState::Json(json),
        });
    }

    /// Registers a lazily-read source map file for the script `name`.
    pub(crate) fn add_path(&mut self, name: &str, path: PathBuf) {
        self.scripts.push(Script {
            needle: format!("{name}:"),
            state: SourceMapState::Path(path),
        });
    }

    /// Rewrites every `script:L:C` of a known script in `text` to
    /// `source:L:C`.
    pub(crate) fn rewrite(&mut self, text: &str) -> String {
        let mut text = text.to_owned();
        for script in &mut self.scripts {
            if text.contains(&script.needle) {
                text = rewrite(script, &text);
            }
        }
        text
    }
}

fn rewrite(script: &mut Script, text: &str) -> String {
    let Some(map) = script.state.ensure_parsed() else {
        return text.to_owned();
    };
    let needle = script.needle.as_str();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(needle) {
        out.push_str(&rest[..at]);
        let after = &rest[at + needle.len()..];
        // The end of a longer name (`bundle.js:` for chunk `e.js`).
        let inside = rest[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || "_-.".contains(c));
        match parse_position(after).filter(|_| !inside) {
            Some((line, col, used)) => {
                // Stack positions are 1-based; source maps are 0-based.
                match map.lookup(line.saturating_sub(1), col.saturating_sub(1)) {
                    Some((source, token)) => {
                        let _ = write!(
                            out,
                            "{}:{}:{}",
                            source,
                            token.get_src_line() + 1,
                            token.get_src_col() + 1
                        );
                    }
                    None => out.push_str(&rest[at..at + needle.len() + used]),
                }
                rest = &after[used..];
            }
            None => {
                out.push_str(needle);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Parses `LINE:COL` at the start of `s`; returns both and the bytes used.
fn parse_position(s: &str) -> Option<(u32, u32, usize)> {
    let line_len = s.bytes().take_while(u8::is_ascii_digit).count();
    let line = s[..line_len].parse().ok()?;
    let rest = s[line_len..].strip_prefix(':')?;
    let col_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    let col = rest[..col_len].parse().ok()?;
    Some((line, col, line_len + 1 + col_len))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn parses_positions() {
        assert_eq!(parse_position("12:7)"), Some((12, 7, 4)));
        assert_eq!(parse_position("12)"), None);
    }

    #[test]
    fn maps_only_whole_script_names() {
        // `e.js:1:1` -> `e.ts:1:1`.
        let map = r#"{"version":3,"sources":["e.ts"],"names":[],"mappings":"AAAA"}"#;
        let mut s = Symbolicator::new(None);
        s.add("e.js", map.into());
        assert_eq!(
            s.rewrite("at f (e.js:1:1)\nat g (bundle.js:1:1)"),
            "at f (e.ts:1:1)\nat g (bundle.js:1:1)"
        );
    }

    #[test]
    fn leaves_text_without_map_alone() {
        let mut s = Symbolicator::new(None);
        assert_eq!(s.rewrite("at f (bundle.js:1:2)"), "at f (bundle.js:1:2)");
    }

    #[test]
    fn drops_raw_json_after_first_parse_and_caches_table() {
        let raw: Arc<str> = Arc::from(
            r#"{"version":3,"sources":["./src/App.tsx"],"sourcesContent":["export default 1;"],"names":["App"],"mappings":"AAAA"}"#,
        );
        let mut s = Symbolicator::new(Some(raw.clone()));
        assert_eq!(Arc::strong_count(&raw), 2);

        // Unrelated stack frames do not trigger parsing yet.
        assert_eq!(s.rewrite("at f (other.js:1:1)"), "at f (other.js:1:1)");
        assert_eq!(Arc::strong_count(&raw), 2);

        // First matching rewrite parses, drops raw JSON, and caches lookup state.
        let first = s.rewrite("at f (bundle.js:1:1)");
        assert_eq!(first, "at f (src/App.tsx:1:1)");
        assert_eq!(Arc::strong_count(&raw), 1);

        // Subsequent rewrites reuse the cached table and return identical output.
        let second = s.rewrite("at f (bundle.js:1:1)");
        assert_eq!(second, first);
    }

    #[test]
    fn loads_source_map_from_path_lazily_and_caches() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-symbolicate-lazy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let map_path = dir.join("bundle.js.map");
        std::fs::write(
            &map_path,
            r#"{"version":3,"sources":["./src/Screen.tsx"],"names":[],"mappings":";AAAA,CAAC"}"#,
        )
        .unwrap();

        let mut s = Symbolicator::new(None);
        s.add_path(BUNDLE_NAME, map_path.clone());
        assert!(matches!(s.scripts[0].state, SourceMapState::Path(_)));

        // Non-matching text does not read the file.
        assert_eq!(s.rewrite("plain message"), "plain message");
        assert!(matches!(s.scripts[0].state, SourceMapState::Path(_)));

        // First matching rewrite reads and parses the file, then caches it.
        let first = s.rewrite("at render (bundle.js:2:2)");
        assert_eq!(first, "at render (src/Screen.tsx:1:2)");
        assert!(matches!(s.scripts[0].state, SourceMapState::Parsed(_)));

        // Deleting the file proves subsequent rewrites use the cached map + table.
        std::fs::remove_dir_all(&dir).unwrap();
        let second = s.rewrite("at render (bundle.js:2:2)");
        assert_eq!(second, first);
    }

    #[test]
    fn matches_oxc_sourcemap_lookup_across_edge_cases() {
        // Line 0 empty; line 1 has col 4, duplicate col 4, col 10; line 2 empty; line 3 has col 0.
        let json = r#"{"version":3,"sources":["./a.ts","././b.ts"],"names":[],"mappings":";IAAI,AAAK,MACC;;ACCD"}"#;
        let oxc_map = SourceMap::from_json_string(json).unwrap();
        let oxc_table = oxc_map.generate_lookup_table();
        let parsed = ParsedMap::from_json(json).unwrap();

        for line in 0..6 {
            for col in 0..16 {
                let expected = oxc_map.lookup_token(&oxc_table, line, col).and_then(|t| {
                    let src = oxc_map
                        .get_source(t.get_source_id()?)?
                        .trim_start_matches("./");
                    Some((src.to_owned(), t.get_src_line(), t.get_src_col()))
                });
                let actual = parsed
                    .lookup(line, col)
                    .map(|(src, t)| (src.to_owned(), t.get_src_line(), t.get_src_col()));
                assert_eq!(actual, expected, "mismatch at line={line} col={col}");
            }
        }
    }

    #[test]
    fn invalid_source_map_transitions_to_unavailable() {
        let mut s = Symbolicator::new(Some(Arc::from("not-json")));
        assert_eq!(s.rewrite("at f (bundle.js:1:1)"), "at f (bundle.js:1:1)");
        assert!(matches!(s.scripts[0].state, SourceMapState::Unavailable));
        assert_eq!(s.rewrite("at f (bundle.js:1:1)"), "at f (bundle.js:1:1)");
    }

    /// Benchmarks `Bundle::read_trusted` with a ~4 MB sibling `bundle.js.map`
    /// plus cold and warm `Symbolicator::rewrite`.
    ///
    /// Run with:
    /// `cargo test --release -p nsh-engine --lib bench_trusted_bundle_and_symbolicate -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_trusted_bundle_and_symbolicate() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-bench-sourcemap-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle_path = dir.join("bundle.js");
        let map_path = dir.join("bundle.js.map");
        std::fs::write(
            &bundle_path,
            "export default function App() { return null; }\n",
        )
        .unwrap();

        // Build a ~4 MB realistic source map with sourcesContent + 20,000 mapped lines.
        let mut mappings = String::with_capacity(1_200_000);
        for line in 0..20_000u32 {
            if line > 0 {
                mappings.push(';');
            }
            mappings.push_str(if line == 0 {
                "AAAA,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC"
            } else {
                "AACA,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC,CAAC"
            });
        }
        let filler = "x".repeat(3 * 1024 * 1024);
        let map_json = format!(
            r#"{{"version":3,"sources":["./src/App.tsx"],"sourcesContent":["{filler}"],"names":[],"mappings":"{mappings}"}}"#
        );
        std::fs::write(&map_path, &map_json).unwrap();
        let map_bytes = map_json.len();
        drop(map_json);

        // 1. `Bundle::read_trusted` (should not read the 4 MB map).
        let read_rounds = 50;
        let mut best_read = Duration::MAX;
        let mut last_bundle = None;
        for _ in 0..read_rounds {
            let start = Instant::now();
            // SAFETY: JS source file, not bytecode.
            let bundle = unsafe { crate::Bundle::read_trusted(&bundle_path) }.unwrap();
            best_read = best_read.min(start.elapsed());
            assert!(bundle.source_map.is_none());
            last_bundle = Some(bundle);
        }
        let bundle = last_bundle.unwrap();

        // 2. First (cold) symbolication: reads & parses the 4 MB map + builds line table.
        let stack = "Error: boom\n    at f (bundle.js:15000:5)\n    at g (bundle.js:19999:9)";
        let mut symbolicator = Symbolicator::from_bundle(&bundle);
        let cold_start = Instant::now();
        let cold_out = symbolicator.rewrite(stack);
        let cold_elapsed = cold_start.elapsed();
        assert!(cold_out.contains("src/App.tsx:15000:"));

        // 3. Repeated (warm) symbolication: reuses cached lookup table.
        let warm_rounds = 1000;
        let warm_start = Instant::now();
        for _ in 0..warm_rounds {
            let out = std::hint::black_box(symbolicator.rewrite(stack));
            debug_assert_eq!(out, cold_out);
        }
        let warm_per_call = warm_start.elapsed() / warm_rounds;

        eprintln!(
            "source_map: {:.2} MiB | read_trusted min: {:.1} µs | cold rewrite: {:.2} ms | warm rewrite: {:.2} µs/call",
            map_bytes as f64 / (1024.0 * 1024.0),
            best_read.as_secs_f64() * 1e6,
            cold_elapsed.as_secs_f64() * 1e3,
            warm_per_call.as_secs_f64() * 1e6,
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
