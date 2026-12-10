//! The built-in syntax highlighting of code blocks (feature `highlight`):
//! syntect with bat's syntaxes (two-face), in Allsum's reading palette.
//!
//! The tokens, their colors and the mapping of TextMate scopes to them are
//! `crate::syntax`'s, which the `Editor` shares. What maps to nothing keeps
//! the code's own color (the app's, from its `codeBlockCode` part).
//!
//! Parsing is slow (a fresh 500-line TSX block takes over 100 ms, the first
//! block of a language also compiles its regexes) and the engine thread
//! must not wait for it. A block is highlighted on the spot only when that
//! is cheap: it was highlighted before, it grew by what costs little to
//! parse (an AI reply streaming its code), or it is small in a language
//! measured fast. Otherwise its code shows plain at once and is highlighted
//! on a blocking thread; the colors then arrive through a signal, and only
//! that text changes (same characters, so no layout moves). The syntaxes
//! themselves load on that thread too, on the first block with a language;
//! on the web they come from the page then (`nsh-syntaxes.bin`, which the
//! runtime leaves out).
//!
//! The last blocks highlighted are kept (for every engine of the process)
//! with the parser's state at the start of their last line, so a block seen
//! before costs nothing and a block that grew is parsed from its last line
//! on. Their tokens are handed out shared, not copied.

use std::{ops::Range, rc::Rc};

use nsh_core::element::AnyElement;

#[cfg(feature = "highlight")]
pub(super) use self::syntect_highlighter::{built_in, highlighted_now};
#[cfg(all(feature = "highlight", feature = "rich-editor"))]
pub(crate) use self::syntect_highlighter::{tokens_later, tokens_now};
use crate::syntax::Token;

/// Tokens of a block's code: byte ranges in order, not overlapping, on
/// character boundaries, adjacent equal tokens merged.
#[cfg_attr(not(feature = "highlight"), allow(dead_code))]
pub(crate) type Tokens = Vec<(std::ops::Range<usize>, crate::syntax::Token)>;

/// Tokens as the cache keeps them and hands them out: shared, not copied
/// (across threads: blocks are highlighted on blocking threads too).
pub(super) type SharedTokens = std::sync::Arc<[(Range<usize>, Token)]>;

/// Without the feature code is plain: no tokens.
#[cfg(all(not(feature = "highlight"), feature = "rich-editor"))]
pub(crate) fn tokens_now(_: &str, _: &str) -> Option<Result<Tokens, Tokens>> {
    crate::syntax::warn_no_highlight();
    None
}

/// Without the feature code is plain: no tokens.
#[cfg(all(not(feature = "highlight"), feature = "rich-editor"))]
pub(crate) async fn tokens_later(_: String, _: String) -> Option<Tokens> {
    None
}

/// No built-in highlighter without the feature: code blocks are plain.
#[cfg(not(feature = "highlight"))]
pub(super) fn built_in(_: &super::CodeBlock) -> Option<Vec<nsh_core::element::AnyElement>> {
    crate::syntax::warn_no_highlight();
    None
}

/// Without the feature no block has tokens: code blocks are made whole.
#[cfg(not(feature = "highlight"))]
pub(super) fn highlighted_now(_: &super::CodeBlock) -> Option<SharedTokens> {
    None
}

/// `code` in spans styled by its `tokens` (byte ranges of it, in order, not
/// overlapping); what lies between them is plain.
pub(super) fn spans(code: &str, tokens: &[(Range<usize>, Token)]) -> Vec<AnyElement> {
    use nsh_core::prelude::{IntoElement, Styled, text};
    let mut out = Vec::with_capacity(tokens.len() * 2 + 1);
    let mut at = 0;
    for (range, token) in tokens {
        if range.start > at {
            out.push(text(code[at..range.start].to_owned()).into_element());
        }
        let mut span = text(code[range.clone()].to_owned());
        *span.style() = token.style();
        out.push(span.into_element());
        at = range.end;
    }
    if at < code.len() {
        out.push(text(code[at..].to_owned()).into_element());
    }
    out
}

/// The runs a streamed code block's lines are shown in ([`CodeParts`]), by
/// the number of lines each ends at a whole multiple of: the first run's
/// spans are made again every 256 lines, the second's every 16, and the
/// last's, the lines still being written, with every token.
const PART_LINES: [usize; 2] = [256, 16];

/// Lines of a streamed code block and their tokens (byte ranges in those
/// lines), compared by pointer: their spans are made again only for a new
/// part.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
pub(super) struct CodePart(Rc<(String, Tokens)>);

impl PartialEq for CodePart {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl CodePart {
    /// The lines of `code` in `range`, with what `tokens` (of all of
    /// `code`) has of them.
    fn new(code: &str, range: Range<usize>, tokens: &[(Range<usize>, Token)]) -> Self {
        let from = tokens.partition_point(|(r, _)| r.end <= range.start);
        let tokens = tokens[from..]
            .iter()
            .take_while(|(r, _)| r.start < range.end)
            .map(|(r, token)| {
                let start = r.start.max(range.start) - range.start;
                let end = r.end.min(range.end) - range.start;
                (start..end, *token)
            })
            .collect();
        Self(Rc::new((code[range].to_owned(), tokens)))
    }

    /// Its lines in spans styled by their tokens.
    pub(super) fn spans(&self) -> Vec<AnyElement> {
        spans(&self.0.0, &self.0.1)
    }

    #[cfg(test)]
    fn text(&self) -> &str {
        &self.0.0
    }

    #[cfg(test)]
    fn tokens(&self) -> &[(Range<usize>, Token)] {
        &self.0.1
    }
}

/// A streamed code block's lines in the runs [`PART_LINES`] cuts them in,
/// kept from one version of its code to the next (`Cx::streaming_code`). A
/// part is the one made before while it and every line before it read the
/// same: its tokens are then the same too, as the parser reads a line from
/// the state the lines before it leave.
#[derive(Default)]
pub(super) struct CodeParts(Vec<(Range<usize>, CodePart)>);

impl CodeParts {
    /// How many parts a block's lines are in.
    pub(super) const COUNT: usize = PART_LINES.len() + 1;

    /// The parts of `code`, whose tokens are `tokens`.
    pub(super) fn update(&mut self, code: &str, tokens: &[(Range<usize>, Token)]) -> Vec<CodePart> {
        let [first, second] = part_ends(code);
        let ranges = [0..first, first..second, second..code.len()];
        let mut same = true;
        for (i, range) in ranges.into_iter().enumerate() {
            same = same
                && self
                    .0
                    .get(i)
                    .is_some_and(|(kept, part)| *kept == range && part.0.0 == code[range.clone()]);
            if !same {
                let part = (range.clone(), CodePart::new(code, range, tokens));
                match self.0.get_mut(i) {
                    Some(kept) => *kept = part,
                    None => self.0.push(part),
                }
            }
        }
        self.current()
    }

    /// The parts made last.
    pub(super) fn current(&self) -> Vec<CodePart> {
        self.0.iter().map(|(_, part)| part.clone()).collect()
    }
}

/// Where the parts of `code` before its last end: after the last line whose
/// number is a whole multiple of each of [`PART_LINES`] (0 before there is
/// one).
fn part_ends(code: &str) -> [usize; 2] {
    let mut ends = [0; 2];
    for (line, (at, _)) in code.match_indices('\n').enumerate() {
        for (end, lines) in ends.iter_mut().zip(PART_LINES) {
            if (line + 1) % lines == 0 {
                *end = at + 1;
            }
        }
    }
    ends
}

#[cfg(feature = "highlight")]
mod syntect_highlighter {
    use std::{
        ops::Range,
        sync::{Mutex, MutexGuard},
    };

    use nsh_core::{prelude::*, time::Instant};
    use syntect::{
        parsing::{ScopeStack, SyntaxReference},
        util::LinesWithEndings,
    };

    use super::{SharedTokens, spans};
    use crate::{
        syntax::{Parse, find_syntax, loaded, plain, scope_token, syntaxes},
        text_view::CodeBlock,
    };

    static CACHE: Mutex<Cache> = Mutex::new(Cache {
        entries: Vec::new(),
        rates: Vec::new(),
    });

    /// How many blocks are remembered: more than a long reply holds.
    const CACHE_SIZE: usize = 64;

    /// The parsing a block may cost on the engine thread, in nanoseconds.
    const BUDGET: f64 = 2_000_000.0;

    /// The spans of a code block highlighted by the built-in highlighter,
    /// or `None` for a block it leaves plain (no language, or one syntect
    /// does not know).
    pub(in crate::text_view) fn built_in(code: &CodeBlock) -> Option<Vec<AnyElement>> {
        let language = code.language.as_deref()?.trim();
        if plain(language) {
            return None;
        }
        let partial = if loaded() {
            match now(find_syntax(language)?, &code.code) {
                Ok(tokens) => return Some(spans(&code.code, &tokens)),
                Err(partial) => partial,
            }
        } else {
            Tokens::new()
        };
        let source = code.code.clone();
        let highlighted = signal(SharedTokens::from(partial));
        later(language.to_owned(), source.clone(), highlighted);
        Some(vec![dynamic(move || {
            highlighted.with(|tokens| spans(&source, tokens))
        })])
    }

    /// The tokens of `code` when the built-in highlighter has them at once,
    /// on `built_in`'s terms (a streamed block's parts,
    /// `Cx::streaming_code`); `None` for a block it leaves plain or would
    /// color later.
    pub(in crate::text_view) fn highlighted_now(code: &CodeBlock) -> Option<SharedTokens> {
        let language = code.language.as_deref()?.trim();
        if plain(language) || !loaded() {
            return None;
        }
        now(find_syntax(language)?, &code.code).ok()
    }

    /// The tokens of `code` when they cost little to get here, else the
    /// tokens known so far (those of a part it starts with).
    fn now(syntax: &'static SyntaxReference, code: &str) -> Result<SharedTokens, Tokens> {
        let mut cache = lock();
        if let Some(tokens) = cache.get(syntax, code) {
            return Ok(tokens);
        }
        let mut job = cache.job(syntax, code);
        let cost = cache
            .rate(syntax)
            .map(|rate| rate * (code.len() - job.from) as f64);
        if cost.is_none_or(|cost| cost > BUDGET) {
            return Err(job.tokens);
        }
        drop(cache);
        job.run();
        Ok(lock().finish(job))
    }

    /// Highlights `code` off the engine thread and sets `highlighted`.
    #[cfg(not(target_arch = "wasm32"))]
    fn later(language: String, code: String, highlighted: Signal<SharedTokens>) {
        spawn(async move {
            if let Ok(tokens) = blocking(move || tokens(&language, &code)).await {
                highlighted.set(tokens);
            }
        });
    }

    /// WebAssembly has no threads: the block is highlighted after the
    /// frame that shows it plain, once the syntaxes have come from the
    /// page; without them it stays plain.
    #[cfg(target_arch = "wasm32")]
    fn later(language: String, code: String, highlighted: Signal<SharedTokens>) {
        spawn(async move {
            if crate::syntax::load_async().await {
                highlighted.set(tokens(&language, &code));
            }
        });
    }

    pub(super) use super::Tokens;

    /// The tokens of `code` in `language` for a view that colors code of
    /// its own (`RichEditor`'s code blocks), on the same terms as
    /// `TextView`'s: `Ok` when they cost little to get here, else `Err`
    /// with the tokens known so far ([`tokens_later`] gets the rest);
    /// `None` for code left plain (no language, or one syntect does not
    /// know).
    #[cfg(feature = "rich-editor")]
    pub(crate) fn tokens_now(language: &str, code: &str) -> Option<Result<Tokens, Tokens>> {
        let language = language.trim();
        if language.is_empty() || plain(language) {
            return None;
        }
        if !loaded() {
            return Some(Err(Tokens::new()));
        }
        Some(now(find_syntax(language)?, code).map(|tokens| tokens.to_vec()))
    }

    /// The tokens of `code` in `language` off the engine thread (on the
    /// web once the page's syntaxes have come; `None` without them).
    #[cfg(all(feature = "rich-editor", not(target_arch = "wasm32")))]
    pub(crate) async fn tokens_later(language: String, code: String) -> Option<Tokens> {
        blocking(move || tokens(&language, &code).to_vec())
            .await
            .ok()
    }

    /// The tokens of `code` in `language` after the frame that shows it
    /// plain, once the page's syntaxes have come; `None` without them.
    #[cfg(all(feature = "rich-editor", target_arch = "wasm32"))]
    pub(crate) async fn tokens_later(language: String, code: String) -> Option<Tokens> {
        if crate::syntax::load_async().await {
            Some(tokens(&language, &code).to_vec())
        } else {
            None
        }
    }

    /// The tokens of `code` in `language`, however long they take; none for
    /// a language syntect does not know.
    pub(super) fn tokens(language: &str, code: &str) -> SharedTokens {
        syntaxes();
        let Some(syntax) = find_syntax(language) else {
            return Tokens::new().into();
        };
        let mut cache = lock();
        if let Some(tokens) = cache.get(syntax, code) {
            return tokens;
        }
        let mut job = cache.job(syntax, code);
        drop(cache);
        job.run();
        lock().finish(job)
    }

    fn lock() -> MutexGuard<'static, Cache> {
        CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The last blocks highlighted, the most recent last, and how fast each
    /// syntax parses.
    struct Cache {
        entries: Vec<Entry>,
        /// Nanoseconds per byte, as last measured.
        rates: Vec<(&'static str, f64)>,
    }

    struct Entry {
        syntax: &'static str,
        code: String,
        tokens: SharedTokens,
        /// Where the last line starts, and the parser there: a block that
        /// grew past it is parsed on from it.
        resume: Option<(usize, Parse)>,
    }

    impl Cache {
        fn get(&mut self, syntax: &SyntaxReference, code: &str) -> Option<SharedTokens> {
            let i = self
                .entries
                .iter()
                .rposition(|e| e.syntax == syntax.name && e.code == code)?;
            let entry = self.entries.remove(i);
            let tokens = entry.tokens.clone();
            self.entries.push(entry);
            Some(tokens)
        }

        fn rate(&self, syntax: &SyntaxReference) -> Option<f64> {
            self.rates
                .iter()
                .find(|(name, _)| *name == syntax.name)
                .map(|(_, rate)| *rate)
        }

        /// The parsing of `code`: on from the entry whose code up to its
        /// last line starts it (the longest, if several do), else from its
        /// start.
        fn job(&self, syntax: &'static SyntaxReference, code: &str) -> Job {
            let grown = self
                .entries
                .iter()
                .filter(|e| e.syntax == syntax.name)
                .filter_map(|e| {
                    let (at, parse) = e.resume.as_ref()?;
                    code.starts_with(&e.code[..*at]).then_some((e, *at, parse))
                })
                .max_by_key(|(_, at, ..)| *at);
            match grown {
                Some((entry, at, parse)) => {
                    let mut tokens: Tokens = entry
                        .tokens
                        .iter()
                        .filter(|(range, _)| range.start < at)
                        .cloned()
                        .collect();
                    if let Some((last, _)) = tokens.last_mut() {
                        last.end = last.end.min(at);
                    }
                    Job {
                        syntax,
                        code: code.to_owned(),
                        from: at,
                        parse: parse.clone(),
                        tokens,
                        resume: None,
                        took: 0.0,
                    }
                }
                None => Job {
                    syntax,
                    code: code.to_owned(),
                    from: 0,
                    parse: Parse::new(syntax),
                    tokens: Tokens::new(),
                    resume: None,
                    took: 0.0,
                },
            }
        }

        /// Keeps a finished job's tokens, in place of the entries it grew
        /// from, and how fast it parsed; returns the tokens, shared with the
        /// entry.
        fn finish(&mut self, job: Job) -> SharedTokens {
            let name = job.syntax.name.as_str();
            let parsed = job.code.len() - job.from;
            // A few bytes say more about the call than about the syntax.
            if parsed >= 256 {
                let rate = job.took / parsed as f64;
                match self.rates.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, r)) => *r = rate,
                    None => self.rates.push((name, rate)),
                }
            }
            self.entries
                .retain(|e| !(e.syntax == name && job.code.starts_with(&e.code)));
            if self.entries.len() >= CACHE_SIZE {
                self.entries.remove(0);
            }
            let tokens: SharedTokens = job.tokens.into();
            self.entries.push(Entry {
                syntax: name,
                code: job.code,
                tokens: tokens.clone(),
                resume: job.resume,
            });
            tokens
        }
    }

    /// Parsing `code` from byte `from` (a line's start) with the parser's
    /// state there, adding to `tokens`.
    struct Job {
        syntax: &'static SyntaxReference,
        code: String,
        from: usize,
        parse: Parse,
        tokens: Tokens,
        resume: Option<(usize, Parse)>,
        /// Nanoseconds it took.
        took: f64,
    }

    impl Job {
        fn run(&mut self) {
            let start = Instant::now();
            let set = syntaxes();
            let mut offset = self.from;
            let mut lines = LinesWithEndings::from(&self.code[self.from..]).peekable();
            while let Some(line) = lines.next() {
                if lines.peek().is_none() {
                    self.resume = Some((offset, self.parse.clone()));
                }
                // A line syntect cannot parse keeps the scopes it started
                // with; the next line starts over from them.
                let Parse { state, scopes } = &mut self.parse;
                if let Ok(operations) = state.parse_line(line, set) {
                    let mut cursor = 0;
                    for (index, operation) in operations {
                        let range = offset + cursor..offset + index;
                        push(&mut self.tokens, range, &self.code, scopes);
                        let _ = scopes.apply(&operation);
                        cursor = index;
                    }
                    let range = offset + cursor..offset + line.len();
                    push(&mut self.tokens, range, &self.code, scopes);
                }
                offset += line.len();
            }
            self.took = start.elapsed().as_nanos() as f64;
        }
    }

    /// Adds `range` with the token of its innermost scope that has one.
    fn push(tokens: &mut Tokens, range: Range<usize>, code: &str, scopes: &ScopeStack) {
        if range.is_empty() {
            return;
        }
        let Some(token) = scope_token(scopes, &code[range.clone()]) else {
            return;
        };
        match tokens.last_mut() {
            Some((last, last_token)) if last.end == range.start && *last_token == token => {
                last.end = range.end;
            }
            _ => tokens.push((range, token)),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::syntax::Token;

        fn check(language: &str, code: &str) -> SharedTokens {
            let tokens = tokens(language, code);
            assert!(!tokens.is_empty(), "{language}: no tokens");
            let mut at = 0;
            for (range, _) in tokens.iter() {
                assert!(range.start >= at, "{language}: out of order or overlapping");
                assert!(range.start < range.end, "{language}: empty range");
                assert!(code.is_char_boundary(range.start) && code.is_char_boundary(range.end));
                assert!(range.end <= code.len());
                at = range.end;
            }
            tokens
        }

        fn token_of(tokens: &[(Range<usize>, Token)], code: &str, word: &str) -> Option<Token> {
            let start = code.find(word).unwrap();
            tokens
                .iter()
                .find(|(range, _)| range.start <= start && start + word.len() <= range.end)
                .map(|(_, token)| *token)
        }

        #[test]
        fn typescript_and_rust_keywords_are_colored() {
            let ts = "// 注释 ✓\nexport async function load(id: number): Promise<string> {\n  const s = \"héllo\";\n  return s;\n}";
            let tokens = check("ts", ts);
            assert_eq!(token_of(&tokens, ts, "function"), Some(Token::Keyword));
            assert_eq!(token_of(&tokens, ts, "load"), Some(Token::Title));
            assert_eq!(token_of(&tokens, ts, "\"héllo\""), Some(Token::String));
            assert_eq!(token_of(&tokens, ts, "// 注释"), Some(Token::Comment));
            assert_eq!(check("TSX", ts), tokens, "case-insensitive");

            let rs = "fn main() {\n    let x: u32 = 42; // ünïcode\n}\n";
            let tokens = check("rust", rs);
            assert_eq!(token_of(&tokens, rs, "fn"), Some(Token::Keyword));
            assert_eq!(token_of(&tokens, rs, "main"), Some(Token::Title));
            assert_eq!(token_of(&tokens, rs, "u32"), Some(Token::Built));
            assert_eq!(token_of(&tokens, rs, "42"), Some(Token::Number));
            assert_eq!(check("rs", rs), tokens);
        }

        #[test]
        fn aliases_find_syntaxes() {
            for language in [
                "ts",
                "tsx",
                "typescript",
                "js",
                "jsx",
                "sh",
                "bash",
                "shell",
                "zsh",
                "py",
                "python",
                "rs",
                "json",
                "toml",
                "yaml",
                "yml",
                "md",
                "diff",
                "Rust",
            ] {
                assert!(find_syntax(language).is_some(), "{language}");
            }
        }

        #[test]
        fn highlight_js_names_find_their_syntaxes() {
            for (language, syntax) in [
                ("objectivec", "Objective-C"),
                ("obj-c", "Objective-C"),
                ("obj-c++", "Objective-C++"),
                ("plist", "XML"),
                ("xsl", "XML"),
                ("atom", "XML"),
                ("shellsession", "Bourne Again Shell (bash)"),
                ("fsharp", "F#"),
                ("f#", "F#"),
                ("mkd", "Markdown"),
                ("ipython", "Python"),
                ("php-template", "PHP"),
                ("nginxconf", "nginx"),
                ("apacheconf", "Apache Conf"),
                ("fortran", "Fortran (Modern)"),
                ("scheme", "Lisp"),
                ("delphi", "Pascal"),
                ("x86asm", "Assembly (x86_64)"),
                ("dos", "Batch File"),
                ("osascript", "AppleScript"),
                ("django", "Jinja2"),
            ] {
                assert_eq!(
                    find_syntax(language).map(|s| s.name.as_str()),
                    Some(syntax),
                    "{language}"
                );
            }
            // Names without a syntax here stay plain.
            for language in ["vbnet", "wasm", "powershell"] {
                assert!(find_syntax(language).is_none(), "{language}");
            }
        }

        #[test]
        fn an_info_string_names_its_language_by_its_first_word() {
            for (language, syntax) in [
                ("ts title=\"a.ts\"", "TypeScript"),
                ("rust,ignore", "Rust"),
                ("rust, no_run", "Rust"),
                ("objectivec {1-3}", "Objective-C"),
                // A whole name with spaces comes first.
                ("Git Commit", "Git Commit"),
            ] {
                assert_eq!(
                    find_syntax(language).map(|s| s.name.as_str()),
                    Some(syntax),
                    "{language}"
                );
            }
            for language in ["text title=\"a.txt\"", "no-such-language rust", ","] {
                assert!(find_syntax(language).is_none(), "{language}");
            }
        }

        #[test]
        fn unknown_languages_are_plain() {
            assert!(tokens("no-such-language", "let x = 1").is_empty());
            assert!(tokens("", "let x = 1").is_empty());
            assert!(tokens("text", "let x = 1").is_empty());
        }

        #[test]
        fn a_growing_block_is_highlighted_as_a_whole_one() {
            let code = "fn main() {\n    let s = \"a\nb\";\n    /* c\n d */ let y = 2;\n}\n";
            let syntax = find_syntax("rust").unwrap();
            for end in (0..=code.len()).filter(|&i| code.is_char_boundary(i)) {
                // As it streams: on from what the cache holds.
                let grown = tokens("rust", &code[..end]);
                // Fresh, without the cache.
                let mut job = Cache {
                    entries: Vec::new(),
                    rates: Vec::new(),
                }
                .job(syntax, &code[..end]);
                job.run();
                assert_eq!(&grown[..], &job.tokens[..], "at {end}");
            }
        }

        /// A block seen before is handed its tokens without a copy: the
        /// cache's own, shared.
        #[test]
        fn cached_tokens_are_shared_not_copied() {
            let syntax = find_syntax("rust").unwrap();
            let code = "fn main() {\n    let x = 1;\n}\n";
            let mut cache = Cache {
                entries: Vec::new(),
                rates: Vec::new(),
            };
            let mut job = cache.job(syntax, code);
            job.run();
            let made = cache.finish(job);
            let again = cache.get(syntax, code).expect("kept");
            assert!(std::sync::Arc::ptr_eq(&made, &again));
            assert!(std::sync::Arc::ptr_eq(
                &again,
                &cache.get(syntax, code).unwrap()
            ));
        }

        #[test]
        fn rust_declarations_and_types_share_a_scope() {
            let rs = "let a: f32 = 1.0 as f32; const B: u8 = 2;";
            let tokens = check("rust", rs);
            assert_eq!(token_of(&tokens, rs, "let"), Some(Token::Keyword));
            assert_eq!(token_of(&tokens, rs, "const"), Some(Token::Keyword));
            assert_eq!(token_of(&tokens, rs, "f32"), Some(Token::Built));
            assert_eq!(token_of(&tokens, rs, "as"), Some(Token::Keyword));
            assert_eq!(token_of(&tokens, rs, "="), None);
            assert!(spans(rs, &tokens).len() >= tokens.len());
        }

        /// `cargo test --release -p nsh-base bench_highlight -- --ignored --nocapture`
        #[test]
        #[ignore]
        fn bench_highlight() {
            let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");
            for (language, path) in [
                ("tsx", "examples/gallery/demos/Chat.tsx"),
                ("rust", "crates/nsh-base/src/text_view/view.rs"),
                ("python", ".github/ci/paths.py"),
            ] {
                let source = std::fs::read_to_string(format!("{root}{path}")).unwrap();
                let code: String = source.split_inclusive('\n').take(500).collect();
                let lines = code.lines().count();
                let time = |code: &str| {
                    let start = std::time::Instant::now();
                    let tokens = tokens(language, code);
                    (start.elapsed(), tokens.len())
                };
                let (first, count) = time(&code);
                let (cached, _) = time(&code);
                let (grown, _) = time(&format!("{code}let x = 1;"));
                // The regexes are compiled as the parser first meets them.
                let (again, _) = time(&format!("// changed\n{code}"));
                // What the engine thread pays for a block it leaves to a
                // blocking thread.
                let fresh = format!("// fresh\n{code}");
                let start = std::time::Instant::now();
                let deferred = now(find_syntax(language).unwrap(), &fresh).is_err();
                let engine = start.elapsed();
                println!(
                    "{language}, {lines} lines: first {first:?} ({count} tokens), again \
                     {again:?}, cached {cached:?}, grown by a line {grown:?}, fresh on the \
                     engine thread {engine:?} (deferred: {deferred})"
                );
            }
        }

        /// A code block streamed 24 bytes at a time: the spans made on each
        /// update for all of its code (`Cx::code_block`), or only for the
        /// parts that changed (`CodeParts`, `Cx::streaming_code`) with the
        /// parts' own upkeep. The tokens are the same both ways and not
        /// timed; the core's reconciling of the spans made is not included.
        /// `cargo test --release -p nsh-base --lib bench_streamed_code -- --ignored --nocapture`
        #[test]
        #[ignore]
        fn bench_streamed_code() {
            use std::time::{Duration, Instant};

            use super::super::{CodePart, CodeParts};
            let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");
            let source =
                std::fs::read_to_string(format!("{root}crates/nsh-base/src/text_view/view.rs"))
                    .unwrap();
            println!("ms over the stream and spans made: all spans | changed parts");
            for lines in [100, 400, 1_000] {
                let code: String = source.split_inclusive('\n').take(lines).collect();
                let mut cuts: Vec<usize> = (24..code.len())
                    .step_by(24)
                    .filter(|&cut| code.is_char_boundary(cut))
                    .collect();
                cuts.push(code.len());
                let (mut all, mut all_spans) = (Duration::ZERO, 0);
                let (mut parted, mut parted_spans) = (Duration::ZERO, 0);
                let mut parts = CodeParts::default();
                let mut shown: Vec<CodePart> = Vec::new();
                for &cut in &cuts {
                    let code = &code[..cut];
                    let tokens = tokens("rust", code);
                    let start = Instant::now();
                    let made = spans(code, &tokens);
                    all += start.elapsed();
                    all_spans += made.len();
                    drop(made);
                    let start = Instant::now();
                    let now = parts.update(code, &tokens);
                    let made: Vec<AnyElement> = now
                        .iter()
                        .enumerate()
                        .filter(|(i, part)| shown.get(*i) != Some(*part))
                        .flat_map(|(_, part)| part.spans())
                        .collect();
                    parted += start.elapsed();
                    parted_spans += made.len();
                    drop(made);
                    shown = now;
                }
                let ms = |d: Duration| d.as_secs_f64() * 1000.0;
                println!(
                    "{lines:>5} lines, {:>5} updates | {:>9.1} ms, {all_spans:>9} spans | {:>7.1} ms, {parted_spans:>7} spans",
                    cuts.len(),
                    ms(all),
                    ms(parted)
                );
            }
        }
    }
}

#[cfg(test)]
mod part_tests {
    use super::*;

    /// `count` lines of code, three of every seven a comment.
    fn program(count: usize) -> String {
        (0..count)
            .map(|n| {
                if n % 7 < 3 {
                    format!("// note {n}\n")
                } else {
                    format!("let value_{n} = {n};\n")
                }
            })
            .collect()
    }

    /// Tokens of `code` as the highlighter gives them: `let` at a line's
    /// start a keyword, a line of `//` a comment, adjacent comments merged
    /// across lines (so a token can grow over a part's last line).
    fn tokens(code: &str) -> Tokens {
        let mut tokens: Tokens = Vec::new();
        let mut at = 0;
        for line in code.split_inclusive('\n') {
            let token = if line.starts_with("//") {
                Some((at..at + line.len(), Token::Comment))
            } else if line.starts_with("let") {
                Some((at..at + 3, Token::Keyword))
            } else {
                None
            };
            if let Some((range, token)) = token {
                match tokens.last_mut() {
                    Some((last, kind)) if last.end == range.start && *kind == token => {
                        last.end = range.end;
                    }
                    _ => tokens.push((range, token)),
                }
            }
            at += line.len();
        }
        tokens
    }

    /// Each byte's token.
    fn styled(code: &str, tokens: &[(Range<usize>, Token)]) -> Vec<Option<Token>> {
        let mut out = vec![None; code.len()];
        for (range, token) in tokens {
            for byte in range.clone() {
                out[byte] = Some(*token);
            }
        }
        out
    }

    #[test]
    fn parts_end_after_whole_runs_of_lines() {
        let code = program(600);
        let after = |n: usize| {
            code.match_indices('\n')
                .nth(n - 1)
                .map_or(0, |(i, _)| i + 1)
        };
        assert_eq!(part_ends(""), [0, 0]);
        assert_eq!(part_ends(&code[..after(15)]), [0, 0]);
        assert_eq!(part_ends(&code[..after(16)]), [0, after(16)]);
        assert_eq!(part_ends(&code[..after(16) + 3]), [0, after(16)]);
        assert_eq!(part_ends(&code[..after(255)]), [0, after(240)]);
        assert_eq!(part_ends(&code[..after(256)]), [after(256), after(256)]);
        assert_eq!(part_ends(&code[..after(300)]), [after(256), after(288)]);
    }

    /// A block streamed a few bytes at a time: its parts spell it, each
    /// byte with its token, and a part whose lines did not move is the one
    /// made before.
    #[test]
    fn streamed_parts_spell_the_code_and_keep_settled_lines() {
        let code = program(600);
        let mut parts = CodeParts::default();
        let mut before: Vec<CodePart> = Vec::new();
        let mut ends_before = [0; 2];
        for end in (1..code.len()).step_by(7).chain([code.len()]) {
            let shown = &code[..end];
            let tokens = tokens(shown);
            let now = parts.update(shown, &tokens);
            assert_eq!(now.len(), CodeParts::COUNT);
            let text: String = now.iter().map(|part| part.text()).collect();
            assert_eq!(text, shown);
            let bytes: Vec<Option<Token>> = now
                .iter()
                .flat_map(|part| styled(part.text(), part.tokens()))
                .collect();
            assert_eq!(bytes, styled(shown, &tokens), "at {end}");
            let ends = part_ends(shown);
            if !before.is_empty() {
                assert_eq!(
                    now[0] == before[0],
                    ends[0] == ends_before[0],
                    "first part at {end}"
                );
                assert_eq!(
                    now[1] == before[1],
                    ends == ends_before,
                    "second part at {end}"
                );
            }
            before = now;
            ends_before = ends;
        }
        // An edit before the parts' lines makes them all again.
        let edited = format!("x{}", &code[1..]);
        let now = parts.update(&edited, &tokens(&edited));
        assert!(now.iter().zip(&before).all(|(a, b)| a != b));
        // The same code again keeps them all.
        assert_eq!(parts.update(&edited, &tokens(&edited)), now);
    }
}
