//! Find and replace: the matches of an [`EditorSearch`] in the text, what
//! replaces each, and stepping from one match to the next.
//!
//! A plain query is escaped into a regular expression, so both kinds run on
//! `regex`'s engine, in `regex-cursor`'s port of it that reads the rope's
//! chunks where they lie rather than a copy of the whole text: its
//! case-insensitive matching folds Unicode case (`É` finds `é`, `Σ` finds `ς`),
//! and it runs in linear time whatever the app's query is. `^` and `$` match
//! at every line's start and end, as editors' searches do. A search stops
//! at its limit of matches without reading the rest of the text.
//!
//! An active search runs again after every edit. When no match can hold a
//! line break (told once per query from the regex's syntax tree,
//! [`holds_line_break`]), each match lies on one line and depends on that
//! line alone, so after an edit only the lines it changed are searched
//! again: the matches before them stay, those after them move by the edit's
//! length ([`Found::edited`]).

use std::ops::Range;

use nsh_core::prelude::SharedString;
use regex_cursor::{
    Input, RopeyCursor,
    engines::meta::{Cache, Regex},
    regex_automata::{
        Anchored,
        util::{captures::Captures, interpolate},
    },
};
use regex_syntax::{
    ParserBuilder,
    hir::{Class, Hir, HirKind, Visitor, visit},
};
use ropey::Rope;

use super::{buffer::Buffer, data::EditorSearch};

/// A search kept from one find to the next: the regular expression of its
/// query, compiled once per query (an active search runs again after every
/// edit, and compiling its regex each time cost more than the finding), and
/// the matches it last found.
#[derive(Default)]
pub(crate) struct Compiled {
    /// The query last compiled and its regex (None for an empty query, Err
    /// with the error of an invalid one).
    regex: Option<(Query, Result<Option<Pattern>, String>)>,
    found: Found,
}

/// What a search's regex is compiled from: the query, case sensitivity and
/// whether it is a regex.
type Query = (SharedString, bool, bool);

/// A query's regex, with what its searches reuse.
struct Pattern {
    regex: Regex,
    /// The regex's scratch space.
    cache: Cache,
    /// The groups of the match a replacement expands.
    captures: Captures,
    /// Whether no match can hold a line break ([`holds_line_break`]).
    line_local: bool,
}

/// The matches last found, sorted (all of them: a search in the selection
/// keeps those in its scope afterwards), and what they were found for and in.
#[derive(Default)]
struct Found {
    key: Option<Key>,
    /// The buffer's version and length when they were found.
    version: u64,
    len: usize,
    ranges: Vec<Range<usize>>,
    /// Whether `ranges` are all the matches: the limit did not cut them off.
    complete: bool,
}

/// What matches are found for, besides the text.
#[derive(PartialEq)]
struct Key {
    query: Query,
    whole_word: bool,
    limit: usize,
}

/// Every match of `search` (at most `limit`), sorted; Err with the regex
/// error for an invalid regular expression. An empty query finds nothing. A
/// regular expression may match empty ranges (`^` finds every line's start,
/// so a replacement can prefix lines), never two at one offset.
pub(crate) fn find_all<'a>(
    buffer: &Buffer,
    search: &EditorSearch,
    compiled: &'a mut Compiled,
    limit: usize,
) -> Result<&'a [Range<usize>], String> {
    let Compiled { regex, found } = compiled;
    let Some(pattern) = regex_for(regex, search)? else {
        return Ok(&[]);
    };
    let key = Key {
        query: query_of(search),
        whole_word: search.whole_word,
        limit,
    };
    found.update(pattern, buffer, key);
    Ok(&found.ranges)
}

/// The text replacing match `range` (`$1`, `${name}` expanded for regexes;
/// `$$` is a `$`). A plain query's replacement is `with` as written.
pub(crate) fn replacement(
    buffer: &Buffer,
    range: Range<usize>,
    search: &EditorSearch,
    compiled: &mut Compiled,
    with: &str,
) -> String {
    if !search.regex {
        return with.to_owned();
    }
    let Ok(Some(pattern)) = regex_for(&mut compiled.regex, search) else {
        return with.to_owned();
    };
    expand(pattern, buffer.rope(), range.start, with)
}

/// What replacing each of `matches` (found by `search`) with `with` does:
/// the edits for one undo step.
pub(crate) fn replace_all(
    buffer: &Buffer,
    matches: &[Range<usize>],
    search: &EditorSearch,
    compiled: &mut Compiled,
    with: &str,
) -> Vec<(Range<usize>, String)> {
    let mut regex = match regex_for(&mut compiled.regex, search) {
        Ok(Some(pattern)) if search.regex => Some(pattern),
        _ => None,
    };
    matches
        .iter()
        .map(|range| {
            let replaced = match &mut regex {
                Some(pattern) => expand(pattern, buffer.rope(), range.start, with),
                None => with.to_owned(),
            };
            (range.clone(), replaced)
        })
        .collect()
}

/// The index of the first match at or after `offset` (wrapping to 0).
/// `matches` are sorted, as [`find_all`] returns them.
pub(crate) fn next_match(matches: &[Range<usize>], offset: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let index = matches.partition_point(|m| m.start < offset);
    Some(if index == matches.len() { 0 } else { index })
}

/// The index of the last match starting before `offset` (wrapping to the
/// last one).
pub(crate) fn previous_match(matches: &[Range<usize>], offset: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let index = matches.partition_point(|m| m.start < offset);
    Some(if index == 0 {
        matches.len() - 1
    } else {
        index - 1
    })
}

/// The matches that lie inside one of `scope`'s ranges (a search in the
/// selection): both kinds sorted, as [`find_all`] returns matches.
pub(crate) fn within<'a>(
    matches: &[Range<usize>],
    scope: impl IntoIterator<Item = &'a Range<usize>>,
) -> Vec<Range<usize>> {
    let mut scope: Vec<&Range<usize>> = scope.into_iter().collect();
    crate::sort::sort_by_key(&mut scope, |r| (r.start, r.end));
    matches
        .iter()
        .filter(|m| {
            // The last scope starting at or before the match is the only one
            // that can hold it, unless scopes overlap: check those before it
            // that still reach the match's end.
            let index = scope.partition_point(|r| r.start <= m.start);
            scope[..index].iter().rev().any(|r| m.end <= r.end)
        })
        .cloned()
        .collect()
}

/// What `search`'s regex is compiled from.
fn query_of(search: &EditorSearch) -> Query {
    (search.query.clone(), search.case_sensitive, search.regex)
}

/// The regex `search` runs (see [`compile`]), compiled once per query.
fn regex_for<'a>(
    cached: &'a mut Option<(Query, Result<Option<Pattern>, String>)>,
    search: &EditorSearch,
) -> Result<Option<&'a mut Pattern>, String> {
    let query = query_of(search);
    if cached
        .as_ref()
        .is_some_and(|(compiled, _)| *compiled != query)
    {
        *cached = None;
    }
    let (_, regex) = cached.get_or_insert_with(|| (query, compile(search)));
    match regex {
        Ok(pattern) => Ok(pattern.as_mut()),
        Err(error) => Err(error.clone()),
    }
}

/// The regular expression `search` runs; None for an empty query.
fn compile(search: &EditorSearch) -> Result<Option<Pattern>, String> {
    let query = search.query.as_str();
    if query.is_empty() {
        return Ok(None);
    }
    let pattern = if search.regex {
        query.to_owned()
    } else {
        // The text's lines end with '\n' only: a pasted "\r\n" still finds
        // the line breaks it was copied from.
        regex::escape(&query.replace("\r\n", "\n").replace('\r', "\n"))
    };
    // Parsed as `regex` parses it (its syntax errors read the same), once
    // for the regex and for telling whether a match can hold a line break.
    let hir = ParserBuilder::new()
        .case_insensitive(!search.case_sensitive)
        .multi_line(true)
        .build()
        .parse(&pattern)
        .map_err(|error| error.to_string())?;
    let regex = Regex::builder()
        .build_many_from_hir(&[&hir])
        .map_err(|error| match error.size_limit() {
            // `regex`'s message for it, as before.
            Some(limit) => regex::Error::CompiledTooBig(limit).to_string(),
            None => error.to_string(),
        })?;
    Ok(Some(Pattern {
        cache: regex.create_cache(),
        captures: regex.create_captures(),
        line_local: !holds_line_break(&hir),
        regex,
    }))
}

/// Whether a match of `hir` can hold a line break: one of its literals or
/// classes has `\n` (`\s`, `[^a]`, `\W`, `\D`, `(?s:.)`, a pasted line break).
/// Without one, each match lies on one line and depends on that line alone: a
/// look-around (`^`, `$`, `\b`, `\A`, `\z`) sees one char past either end,
/// a line break or the text's edge, which an edit of other lines leaves as it
/// was.
fn holds_line_break(hir: &Hir) -> bool {
    /// Stops the walk (on the heap: a deeply nested query cannot overflow
    /// the stack) at a part that matches `\n`.
    struct LineBreak;

    impl Visitor for LineBreak {
        type Output = ();
        type Err = ();

        fn finish(self) -> Result<(), ()> {
            Ok(())
        }

        fn visit_pre(&mut self, hir: &Hir) -> Result<(), ()> {
            let line_break = match hir.kind() {
                HirKind::Literal(literal) => literal.0.contains(&b'\n'),
                HirKind::Class(Class::Unicode(class)) => class
                    .ranges()
                    .iter()
                    .any(|r| r.start() <= '\n' && '\n' <= r.end()),
                HirKind::Class(Class::Bytes(class)) => class
                    .ranges()
                    .iter()
                    .any(|r| r.start() <= b'\n' && b'\n' <= r.end()),
                HirKind::Empty
                | HirKind::Look(_)
                | HirKind::Repetition(_)
                | HirKind::Capture(_)
                | HirKind::Concat(_)
                | HirKind::Alternation(_) => false,
            };
            if line_break { Err(()) } else { Ok(()) }
        }
    }

    visit(hir, LineBreak).is_err()
}

impl Found {
    /// Brings the matches up to date with `buffer` for `key`: kept while
    /// neither changed, found again on the changed lines after one change
    /// list of a line-local search ([`Found::edited`]), else found again in
    /// the whole text (up to the limit).
    fn update(&mut self, pattern: &mut Pattern, buffer: &Buffer, key: Key) {
        let version = buffer.version();
        let same = self.key.as_ref() == Some(&key);
        if same && self.version == version {
            return;
        }
        // A buffer's version counts its change lists, and its last line
        // span covers the last one.
        let edited = same
            && pattern.line_local
            && self.version + 1 == version
            && self.edited(pattern, buffer, key.whole_word, key.limit);
        if !edited {
            self.ranges.clear();
            self.complete = scan(
                pattern,
                buffer.rope(),
                key.whole_word,
                0,
                buffer.len(),
                key.limit,
                &mut self.ranges,
            );
        }
        self.key = Some(key);
        self.version = version;
        self.len = buffer.len();
    }

    /// Brings the matches found in the buffer's previous version up to date
    /// with its last change list, searching again only the lines it changed
    /// (`pattern` is line-local): the matches before them stay, those after
    /// them move by the change's length. When the limit had cut the matches
    /// off and fewer are left, the search goes on from the last one. False
    /// when the buffer has no line span for the change.
    fn edited(
        &mut self,
        pattern: &mut Pattern,
        buffer: &Buffer,
        whole_word: bool,
        limit: usize,
    ) -> bool {
        let Some(span) = buffer.last_line_span() else {
            return false;
        };
        let rope = buffer.rope();
        let len = buffer.len();
        let start = buffer.line_start(span.first);
        let end = buffer.line_end(span.first + span.new_count - 1);
        // Past the lines the text is what it was, moved: the lines ended at
        // `old_end` before.
        let old_end = end + self.len - len;
        let first = self.ranges.partition_point(|m| m.start < start);
        let after = self.ranges.partition_point(|m| m.start <= old_end);
        let mut lines = Vec::new();
        let reached = scan(
            pattern,
            rope,
            whole_word,
            start,
            end,
            limit - first,
            &mut lines,
        );
        for m in &mut self.ranges[after..] {
            *m = m.start - old_end + end..m.end - old_end + end;
        }
        self.ranges.splice(first..after, lines);
        if !reached || self.ranges.len() > limit {
            self.ranges.truncate(limit);
            self.complete = false;
        } else if !self.complete && self.ranges.len() < limit {
            // Matches are missing past the last one the limit let in: none
            // before `start` when there is no last one.
            let at = self.ranges.last().map_or(start, |m| {
                if m.is_empty() {
                    next_char(rope, m.end)
                } else {
                    m.end
                }
            });
            self.complete = scan(pattern, rope, whole_word, at, len, limit, &mut self.ranges);
        }
        true
    }
}

/// Appends to `found` the matches of `pattern` in `rope` that start in
/// `at..=end`, until `found` holds `limit`; the last match in `found` is the one
/// before them. Whether it got to `end` rather than to the limit.
fn scan(
    pattern: &mut Pattern,
    rope: &Rope,
    whole_word: bool,
    mut at: usize,
    end: usize,
    limit: usize,
    found: &mut Vec<Range<usize>>,
) -> bool {
    let Pattern { regex, cache, .. } = pattern;
    // Where the last match ended: an empty match right there is the empty
    // rest of that match, not one of its own (as `find_iter` skips it).
    let mut last_end = found.last().map(|m| m.end);
    let mut input = input_at(rope, at, end);
    while at <= end {
        if found.len() >= limit {
            return false;
        }
        // A literal's search goes on from where the last search left the
        // cursor, which can be a chunk past `at`: one that read a literal
        // across a seam, or a rejected match retried one char in. The cursor
        // starts at `at` again then; forward, the search moves it.
        if at < input.chunk_offset() {
            input = input_at(rope, at, end);
        }
        input.set_start(at);
        let Some(m) = regex.search_with(cache, &mut input) else {
            break;
        };
        let range = m.range();
        let accepted = !(range.is_empty() && last_end == Some(range.start))
            && (!whole_word || is_whole_word(rope, &range));
        if accepted {
            last_end = Some(range.end);
            found.push(range.clone());
            at = if range.is_empty() {
                next_char(rope, range.end)
            } else {
                range.end
            };
        } else {
            // A rejected match may hide one starting inside it (`ab` in
            // "xab ab" for the word "ab"): try again one char further.
            at = next_char(rope, range.start);
        }
    }
    true
}

/// A search of `rope` from `at` to `end`, reading the chunks from the one `at`
/// is in (and before and past them, for `^`, `$`, `\b` and the like).
fn input_at(rope: &Rope, at: usize, end: usize) -> Input<RopeyCursor<'_>> {
    let at = at.min(end);
    Input::new(RopeyCursor::at(rope.slice(..), at)).range(at..end)
}

/// `with` expanded with the captures of the match of `pattern` at `start` in
/// `rope` (as `regex` expands them); `with` as written when the regex no
/// longer matches there.
fn expand(pattern: &mut Pattern, rope: &Rope, start: usize, with: &str) -> String {
    let Pattern {
        regex,
        cache,
        captures,
        ..
    } = pattern;
    let mut input = Input::new(RopeyCursor::at(rope.slice(..), start)).range(start..);
    input.set_anchored(Anchored::Yes);
    regex.search_captures_with(cache, &mut input, captures);
    if !captures.is_match() {
        return with.to_owned();
    }
    let mut out = String::new();
    interpolate::string(
        with,
        |index, dst| {
            if let Some(span) = captures.get_group(index) {
                dst.extend(rope.byte_slice(span.range()).chunks());
            }
        },
        |name| captures.group_info().to_index(captures.pattern()?, name),
        &mut out,
    );
    out
}

/// Whether `range` starts and ends at a word boundary: a non-word char (or
/// the text's edge) on at least one side of each end, so a query starting or
/// ending with punctuation (`.len`, `foo(`) still finds whole-word matches.
fn is_whole_word(rope: &Rope, range: &Range<usize>) -> bool {
    let (first, last) = if range.is_empty() {
        (None, None)
    } else {
        (char_at(rope, range.start), char_before(rope, range.end))
    };
    let left = !char_before(rope, range.start).is_some_and(is_word) || !first.is_some_and(is_word);
    let right = !char_at(rope, range.end).is_some_and(is_word) || !last.is_some_and(is_word);
    left && right
}

/// A word character, for every language: letters, digits and `_`.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The offset after the char at `offset` (past the text's end at its end).
fn next_char(rope: &Rope, offset: usize) -> usize {
    char_at(rope, offset).map_or(offset + 1, |c| offset + c.len_utf8())
}

/// The char starting at `offset`, a char boundary (None at the end).
fn char_at(rope: &Rope, offset: usize) -> Option<char> {
    if offset >= rope.len_bytes() {
        return None;
    }
    let (chunk, start, _, _) = rope.chunk_at_byte(offset);
    chunk[offset - start..].chars().next()
}

/// The char ending at `offset`, a char boundary (None at the start).
fn char_before(rope: &Rope, offset: usize) -> Option<char> {
    let before = offset.checked_sub(1)?;
    // Chunks hold whole chars: the one with the byte before `offset` holds
    // the char that ends there.
    let (chunk, start, _, _) = rope.chunk_at_byte(before);
    chunk[..offset - start].chars().next_back()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{
        buffer::EditKind,
        types::{Selection, Selections},
    };

    fn search(query: &str) -> EditorSearch {
        EditorSearch::new(query.to_owned())
    }

    fn find(text: &str, search: &EditorSearch) -> Vec<Range<usize>> {
        find_all(
            &Buffer::new(text),
            search,
            &mut Compiled::default(),
            usize::MAX,
        )
        .unwrap()
        .to_vec()
    }

    /// The texts matched (in a text without '\r', whose offsets the
    /// buffer keeps).
    fn found<'a>(text: &'a str, search: &EditorSearch) -> Vec<&'a str> {
        find(text, search).into_iter().map(|r| &text[r]).collect()
    }

    /// The regex finding ran before it read the rope: `regex` on the
    /// whole text built as one string.
    fn string_regex(search: &EditorSearch) -> regex::Regex {
        let query = search.query.as_str();
        let pattern = if search.regex {
            query.to_owned()
        } else {
            regex::escape(&query.replace("\r\n", "\n").replace('\r', "\n"))
        };
        regex::RegexBuilder::new(&pattern)
            .case_insensitive(!search.case_sensitive)
            .multi_line(true)
            .build()
            .unwrap()
    }

    /// The matches finding found before it read the rope (what the tests
    /// check against, and what the benchmark times against).
    fn string_matches(
        regex: &regex::Regex,
        text: &str,
        whole_word: bool,
        limit: usize,
    ) -> Vec<Range<usize>> {
        let next_char = |offset: usize| {
            text[offset..]
                .chars()
                .next()
                .map_or(offset + 1, |c| offset + c.len_utf8())
        };
        let mut found = Vec::new();
        let mut at = 0;
        let mut last_end = None;
        while at <= text.len() && found.len() < limit {
            let Some(m) = regex.find_at(text, at) else {
                break;
            };
            let range = m.range();
            let before = text[..range.start].chars().next_back();
            let first = text[range.start..range.end].chars().next();
            let last = text[range.start..range.end].chars().next_back();
            let after = text[range.end..].chars().next();
            let whole = (!before.is_some_and(is_word) || !first.is_some_and(is_word))
                && (!after.is_some_and(is_word) || !last.is_some_and(is_word));
            if !(range.is_empty() && last_end == Some(range.start)) && (!whole_word || whole) {
                last_end = Some(range.end);
                at = if range.is_empty() {
                    next_char(range.end)
                } else {
                    range.end
                };
                found.push(range);
            } else {
                at = next_char(range.start);
            }
        }
        found
    }

    #[test]
    fn empty_query_and_empty_text_find_nothing() {
        assert!(find("abc", &search("")).is_empty());
        assert!(find("", &search("a")).is_empty());
        let mut regex = search("");
        regex.regex = true;
        assert!(find("abc", &regex).is_empty());
    }

    #[test]
    fn plain_queries_are_literal_and_ignore_case() {
        assert_eq!(find("a.b aXb A.B", &search("a.b")), vec![0..3, 8..11]);
        assert_eq!(
            found("Foo foo FOO", &search("foo")),
            vec!["Foo", "foo", "FOO"]
        );
        let mut sensitive = search("foo");
        sensitive.case_sensitive = true;
        assert_eq!(find("Foo foo FOO", &sensitive), vec![4..7]);
        assert_eq!(find("(a+b)*", &search("(a+b)")), vec![0..5]);
        assert_eq!(find("$1 $1", &search("$1")), vec![0..2, 3..5]);
    }

    #[test]
    fn case_folding_is_unicode() {
        assert_eq!(
            found("École école ÉCOLE", &search("école")),
            vec!["École", "école", "ÉCOLE"]
        );
        // Σ, σ and the final ς fold together.
        assert_eq!(found("ΣΊΣΥΦΟΣ σίσυφος", &search("σίσυφοσ")).len(), 2);
        assert_eq!(found("Straße STRASSE", &search("straße")), vec!["Straße"]);
    }

    #[test]
    fn multibyte_offsets_are_byte_offsets() {
        let text = "你好，世界。世界！";
        let ranges = find(text, &search("世界"));
        assert_eq!(ranges, vec![9..15, 18..24]);
        assert_eq!(&text[ranges[1].clone()], "世界");
        let emoji = "👋🏽 hi 👋🏽";
        assert_eq!(find(emoji, &search("👋🏽")), vec![0..8, 12..20]);
    }

    #[test]
    fn whole_words() {
        let mut word = search("ab");
        word.whole_word = true;
        assert_eq!(find("ab xab abx ab_ ab", &word), vec![0..2, 15..17]);
        // A rejected match does not hide one starting inside it.
        let mut aa = search("aa");
        aa.whole_word = true;
        assert_eq!(find("aaa aa", &aa), vec![4..6]);
        // Ends that are punctuation are boundaries themselves.
        let mut dot = search(".len");
        dot.whole_word = true;
        assert_eq!(find("s.len() s.length", &dot), vec![1..5]);
        // Letters of any script are word chars.
        let mut cjk = search("世界");
        cjk.whole_word = true;
        assert!(find("你好世界", &cjk).is_empty());
        assert_eq!(find("你好 世界", &cjk), vec![7..13]);
        let mut e = search("é");
        e.whole_word = true;
        assert_eq!(find("café é", &e), vec![6..8]);
    }

    #[test]
    // The invalid pattern is the point: the expected message comes from `regex` itself.
    #[allow(clippy::invalid_regex)]
    fn regexes_and_their_errors() {
        let mut digits = search(r"\d+");
        digits.regex = true;
        assert_eq!(found("a1 b22\nc333", &digits), vec!["1", "22", "333"]);
        let mut bad = search("(a");
        bad.regex = true;
        let error = find_all(&Buffer::new("a"), &bad, &mut Compiled::default(), 10).unwrap_err();
        // The error reads as `regex`'s.
        let pattern = String::from("(a");
        assert_eq!(error, regex::Regex::new(&pattern).unwrap_err().to_string());
        let mut lines = search("^\\w+$");
        lines.regex = true;
        assert_eq!(found("one\ntwo three\nfour", &lines), vec!["one", "four"]);
        let mut insensitive = search("[a-z]+");
        insensitive.regex = true;
        assert_eq!(found("ABC", &insensitive), vec!["ABC"]);
    }

    #[test]
    fn empty_regex_matches_once_per_offset() {
        let mut starts = search("^");
        starts.regex = true;
        assert_eq!(find("a\nb\n", &starts), vec![0..0, 2..2, 4..4]);
        assert_eq!(find("", &starts), vec![0..0]);
        let mut stars = search("a*");
        stars.regex = true;
        assert_eq!(find("aab", &stars), vec![0..2, 3..3]);
        // Empty matches step over multibyte chars.
        let mut empty = search("x*");
        empty.regex = true;
        assert_eq!(find("é", &empty), vec![0..0, 2..2]);
    }

    #[test]
    fn limits_and_line_breaks() {
        assert_eq!(
            find_all(
                &Buffer::new("aaaa"),
                &search("a"),
                &mut Compiled::default(),
                2
            )
            .unwrap()
            .to_vec(),
            vec![0..1, 1..2]
        );
        // The buffer's "\r\n" are '\n'; a query with "\r\n" still finds them.
        assert_eq!(find("a\r\nb\r\n", &search("a\r\nb")), vec![0..3]);
        assert_eq!(find("tab\there", &search("\t")), vec![3..4]);
        assert_eq!(find("end", &search("end")), vec![0..3]);
    }

    #[test]
    fn replacements() {
        let buffer = Buffer::new("let a = 1;\nlet bb = 22;");
        let mut assign = search(r"let (?P<name>\w+) = (\d+)");
        assign.regex = true;
        let matches = find_all(&buffer, &assign, &mut Compiled::default(), 10)
            .unwrap()
            .to_vec();
        assert_eq!(matches.len(), 2);
        assert_eq!(
            replacement(
                &buffer,
                matches[1].clone(),
                &assign,
                &mut Compiled::default(),
                "const ${name}: i32 = $2 $$"
            ),
            "const bb: i32 = 22 $"
        );
        let plain = search("a");
        assert_eq!(
            replacement(&buffer, 4..5, &plain, &mut Compiled::default(), "$1"),
            "$1"
        );
        let edits = replace_all(
            &buffer,
            &matches,
            &assign,
            &mut Compiled::default(),
            "${name}=$2",
        );
        assert_eq!(
            edits,
            vec![(0..9, "a=1".to_owned()), (11..22, "bb=22".to_owned())]
        );
    }

    #[test]
    fn replacement_sees_the_line_around_the_match() {
        let buffer = Buffer::new("xfoo\nfoo bar");
        let mut start = search("^(foo)");
        start.regex = true;
        let matches = find_all(&buffer, &start, &mut Compiled::default(), 10)
            .unwrap()
            .to_vec();
        assert_eq!(matches, vec![5..8]);
        assert_eq!(
            replacement(&buffer, 5..8, &start, &mut Compiled::default(), "[$1]"),
            "[foo]"
        );
        // A range the regex does not match (the text changed) keeps `with`.
        assert_eq!(
            replacement(&buffer, 1..4, &start, &mut Compiled::default(), "[$1]"),
            "[$1]"
        );
        let mut prefix = search("^");
        prefix.regex = true;
        let lines = find_all(&buffer, &prefix, &mut Compiled::default(), 10)
            .unwrap()
            .to_vec();
        let edits = replace_all(&buffer, &lines, &prefix, &mut Compiled::default(), "// ");
        assert_eq!(
            edits,
            vec![(0..0, "// ".to_owned()), (5..5, "// ".to_owned())]
        );
    }

    #[test]
    fn stepping_wraps() {
        let matches = vec![2..4, 6..8, 10..12];
        assert_eq!(next_match(&matches, 0), Some(0));
        assert_eq!(next_match(&matches, 2), Some(0));
        assert_eq!(next_match(&matches, 3), Some(1));
        assert_eq!(next_match(&matches, 11), Some(0));
        assert_eq!(previous_match(&matches, 6), Some(0));
        assert_eq!(previous_match(&matches, 7), Some(1));
        assert_eq!(previous_match(&matches, 2), Some(2));
        assert_eq!(previous_match(&matches, 100), Some(2));
        assert_eq!(next_match(&[], 0), None);
        assert_eq!(previous_match(&[], 0), None);
    }

    #[test]
    fn matches_within_a_scope() {
        let matches = vec![0..2, 3..5, 6..8, 9..9, 10..12];
        let scope = [9..12, 2..6];
        assert_eq!(within(&matches, &scope), vec![3..5, 9..9, 10..12]);
        assert_eq!(within(&matches, &[]), Vec::<Range<usize>>::new());
    }

    #[test]
    fn line_breaks_are_told_from_the_syntax() {
        let breaks = |pattern: &str| {
            let hir = ParserBuilder::new()
                .case_insensitive(true)
                .multi_line(true)
                .build()
                .parse(pattern)
                .unwrap();
            holds_line_break(&hir)
        };
        for pattern in [
            "foo", r"\w+", "^a.c$", r"\bfoo\b", r"\Afoo\z", "[a-z]+", "straße", r"\t", "a|b",
        ] {
            assert!(!breaks(pattern), "{pattern:?}");
        }
        for pattern in [
            r"\s",
            "[^a]",
            r"\W",
            r"\D",
            "(?s:.)",
            "\n",
            r"\n",
            "a\nb",
            "[[:space:]]",
            r"\pC",
            r"a|\n",
            r"(a(b|\s))*",
        ] {
            assert!(breaks(pattern), "{pattern:?}");
        }
    }

    /// The rope's chunks hold about a kilobyte each: matches across their
    /// seams, multibyte chars at them, and searches over many of them find
    /// what `regex` finds in the whole text as one string.
    #[test]
    fn finds_what_a_string_search_finds() {
        let text = "café foo bar\nÉcole ééé foo_bar foo\n\n  barfoo é\n".repeat(400);
        let buffer = Buffer::new(&text);
        // (query, regex, whole word)
        let cases: &[(&str, bool, bool)] = &[
            ("foo", false, false),
            ("foo", false, true),
            ("é", false, true),
            ("école", false, false),
            ("o\nb", false, false),
            ("bar\nécole", false, false),
            (r"\w+$", true, false),
            (r"^\s*", true, false),
            (r"\bfoo\b", true, false),
            (r"bar\s+\w", true, false),
            ("a*", true, false),
            ("^", true, false),
            ("$", true, false),
            ("[^f]+", true, false),
            ("(?s).", true, false),
        ];
        for &(query, regex, whole_word) in cases {
            let mut options = search(query);
            options.regex = regex;
            options.whole_word = whole_word;
            for limit in [usize::MAX, 7] {
                let expected = string_matches(&string_regex(&options), &text, whole_word, limit);
                let found = find_all(&buffer, &options, &mut Compiled::default(), limit)
                    .unwrap()
                    .to_vec();
                assert_eq!(
                    found, expected,
                    "{query:?} (regex {regex}, whole word {whole_word}, limit {limit})"
                );
            }
        }
    }

    /// After each change list (edits at one or two places, undo, redo, an
    /// edit that changes nothing), the matches a search keeps up to date are
    /// those it finds in the whole text again: on the changed lines only for
    /// a line-local search, past the old last match when the limit had cut
    /// them off.
    #[test]
    fn edits_keep_the_matches_finding_again_finds() {
        let texts = [
            "foo bar\nbaz foo\n\nfoo",
            "café é\nééé é\n",
            "aaa\naa a\n",
            "",
        ];
        // (query, regex, whole word)
        let cases: &[(&str, bool, bool)] = &[
            ("foo", false, false),
            ("a", false, false),
            ("aa", false, true),
            ("é", false, true),
            ("^", true, false),
            ("$", true, false),
            (r"\w+$", true, false),
            (r"\bfoo\b", true, false),
            ("a*", true, false),
            (r"\Afoo|foo\z", true, false),
            // Can hold a line break: found again in the whole text.
            (r"a\s+a", true, false),
            ("o\nb", false, false),
        ];
        let inserts = ["", "a", "foo", "\n", "a\nfoo\n", "é", "\n\n"];
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut random = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let caret = Selections::single(Selection::caret(0));
        for text in texts {
            for &(query, regex, whole_word) in cases {
                for limit in [usize::MAX, 3] {
                    let mut options = search(query);
                    options.regex = regex;
                    options.whole_word = whole_word;
                    let mut buffer = Buffer::new(text);
                    let mut compiled = Compiled::default();
                    find_all(&buffer, &options, &mut compiled, limit).unwrap();
                    for _ in 0..30 {
                        match random(8) {
                            0 => {
                                buffer.undo();
                            }
                            1 => {
                                buffer.redo();
                            }
                            _ => {
                                let len = buffer.len();
                                let mut edits = Vec::new();
                                let mut floor = 0;
                                for _ in 0..1 + random(2) {
                                    if floor > len {
                                        break;
                                    }
                                    let start = buffer.clip(floor + random(len - floor + 1));
                                    let end = buffer.clip(start + random(len - start + 1));
                                    let insert = inserts[random(inserts.len())];
                                    edits.push((start..end, insert.to_owned()));
                                    floor = end + 1;
                                }
                                buffer.edit(edits, &caret, &caret, EditKind::Other);
                            }
                        }
                        let kept = find_all(&buffer, &options, &mut compiled, limit)
                            .unwrap()
                            .to_vec();
                        let again = find_all(&buffer, &options, &mut Compiled::default(), limit)
                            .unwrap()
                            .to_vec();
                        assert_eq!(
                            kept,
                            again,
                            "{query:?} (limit {limit}) in {:?}",
                            buffer.text()
                        );
                    }
                }
            }
        }
    }

    /// What finding costs in a 200 000 line text (ignored; it prints): the
    /// text built as one string and searched as before, against the rope
    /// searched where it lies; at first, and after typing a char in the
    /// middle (the edit's own cost is in both).
    ///
    /// `cargo test --release -p nsh-base --lib bench_find_200k -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_find_200k() {
        use std::time::Instant;

        use crate::editor::state::MATCH_LIMIT;

        let mut text = String::new();
        for i in 0..200_000 {
            text.push_str(&format!(
                "    let value_{i} = compute({i}, \"row {i}\") + offset; // line {i}\n"
            ));
        }
        eprintln!("{} bytes", text.len());
        // The median of 9 runs.
        let time = |label: &str, run: &mut dyn FnMut() -> usize| {
            let mut times = Vec::new();
            let mut count = 0;
            for _ in 0..9 {
                let start = Instant::now();
                count = run();
                times.push(start.elapsed());
            }
            times.sort();
            eprintln!("{label}: {:?} ({count} matches)", times[times.len() / 2]);
        };
        // (what, query, regex, whole word)
        let cases: &[(&str, &str, bool, bool)] = &[
            ("a rare word", "value_199999", false, false),
            ("a common word (past the limit)", "offset", false, false),
            ("a whole word (past the limit)", "row", false, true),
            ("a regex on one line", r"compute\(19\d+, ", true, false),
            ("a regex across lines", r";\s+let value_19\d+ ", true, false),
        ];
        for &(what, query, regex, whole_word) in cases {
            let mut options = search(query);
            options.regex = regex;
            options.whole_word = whole_word;
            let mut buffer = Buffer::new(&text);
            let string = string_regex(&options);
            time(&format!("{what}: string, find"), &mut || {
                string_matches(&string, &buffer.text(), whole_word, MATCH_LIMIT).len()
            });
            time(&format!("{what}: rope, find"), &mut || {
                find_all(&buffer, &options, &mut Compiled::default(), MATCH_LIMIT)
                    .unwrap()
                    .len()
            });
            let middle = buffer.len() / 2;
            let caret = Selections::single(Selection::caret(middle));
            time(&format!("{what}: string, type and find"), &mut || {
                buffer.edit(
                    vec![(middle..middle, "x".to_owned())],
                    &caret,
                    &caret,
                    EditKind::Typing,
                );
                string_matches(&string, &buffer.text(), whole_word, MATCH_LIMIT).len()
            });
            let mut compiled = Compiled::default();
            find_all(&buffer, &options, &mut compiled, MATCH_LIMIT).unwrap();
            time(&format!("{what}: rope, type and find"), &mut || {
                buffer.edit(
                    vec![(middle..middle, "x".to_owned())],
                    &caret,
                    &caret,
                    EditKind::Typing,
                );
                find_all(&buffer, &options, &mut compiled, MATCH_LIMIT)
                    .unwrap()
                    .len()
            });
        }
    }
}
