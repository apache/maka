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

/// The matches last found, sorted, and what they were found for and in (the
/// whole text, or the normalized scope of a search in the selection).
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
    scope: Option<Vec<Range<usize>>>,
    limit: usize,
}

impl Key {
    /// Whether `self` and `other` ask for the same search (same query,
    /// options, limit, and scoped vs unscoped mode), ignoring scope offsets
    /// which [`Found::edited`] validates outside the edited lines.
    fn same_query(&self, other: &Key) -> bool {
        self.query == other.query
            && self.whole_word == other.whole_word
            && self.limit == other.limit
            && self.scope.is_some() == other.scope.is_some()
    }
}

/// Every match of `search` (at most `limit`) in `scope` (or the whole text
/// when `None`), sorted; Err with the regex error for an invalid regular
/// expression. An empty query finds nothing. A regular expression may match
/// empty ranges (`^` finds every line's start, so a replacement can prefix
/// lines), never two at one offset.
pub(crate) fn find_all<'a>(
    buffer: &Buffer,
    search: &EditorSearch,
    compiled: &'a mut Compiled,
    scope: Option<&[Range<usize>]>,
    limit: usize,
) -> Result<&'a [Range<usize>], String> {
    let Compiled { regex, found } = compiled;
    let Some(pattern) = regex_for(regex, search)? else {
        return Ok(&[]);
    };
    let key = Key {
        query: query_of(search),
        whole_word: search.whole_word,
        scope: scope.map(|ranges| normalize_scope(ranges, buffer.len())),
        limit,
    };
    found.update(pattern, buffer, key);
    Ok(&found.ranges)
}

impl Compiled {
    /// Whether the matches last found are all of them: the limit did not
    /// cut them off.
    pub(crate) fn complete(&self) -> bool {
        self.found.complete
    }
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
    expand(pattern, buffer.rope(), range, with)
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
                Some(pattern) => expand(pattern, buffer.rope(), range.clone(), with),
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

/// Sorts and clamps `scope`'s ranges to `len`, merging duplicates, strictly
/// overlapping ranges, and empty ranges touching or inside another range.
/// Non-empty touching ranges (`a..b`, `b..c`) stay separate so matches cannot
/// cross between adjacent selections.
fn normalize_scope(scope: &[Range<usize>], len: usize) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = scope
        .iter()
        .map(|r| {
            let start = r.start.min(len);
            let end = r.end.min(len);
            start.min(end)..start.max(end)
        })
        .collect();
    crate::sort::sort_by_key(&mut ranges, |r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = out.last_mut() {
            if range.end <= last.end {
                continue;
            }
            if range.start < last.end || last.start == range.start {
                last.end = range.end;
                continue;
            }
        }
        out.push(range);
    }
    out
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
    /// neither changed, found again on the changed lines (cut to the scope
    /// when scoped) after one change list of a line-local search
    /// ([`Found::edited`]), else found again in the whole scope or text (up
    /// to the limit).
    fn update(&mut self, pattern: &mut Pattern, buffer: &Buffer, key: Key) {
        let version = buffer.version();
        if self.key.as_ref() == Some(&key) && self.version == version {
            return;
        }
        // A buffer's version counts its change lists, and its last line
        // span covers the last one.
        let edited = self.key.as_ref().is_some_and(|old| old.same_query(&key))
            && pattern.line_local
            && self.version + 1 == version
            && self.edited(pattern, buffer, &key);
        if !edited {
            self.ranges.clear();
            self.complete = match &key.scope {
                Some(scope) => scan_scope(
                    pattern,
                    buffer.rope(),
                    key.whole_word,
                    scope,
                    key.limit,
                    &mut self.ranges,
                ),
                None => scan(
                    pattern,
                    buffer.rope(),
                    key.whole_word,
                    0,
                    buffer.len(),
                    key.limit,
                    &mut self.ranges,
                ),
            };
        }
        self.key = Some(key);
        self.version = version;
        self.len = buffer.len();
    }

    /// Brings the matches found in the buffer's previous version up to date
    /// with its last change list, searching again only the lines it changed
    /// (`pattern` is line-local), cut to `key.scope` when scoped: the matches
    /// before them stay, those after them move by the change's length. When
    /// the limit had cut the matches off and fewer are left, the search goes
    /// on past the last kept match (or past the changed lines). False when the
    /// buffer has no line span for the change or the scope moved outside the
    /// edited lines.
    fn edited(&mut self, pattern: &mut Pattern, buffer: &Buffer, key: &Key) -> bool {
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
        if let (Some(old_scope), Some(new_scope)) = (
            self.key.as_ref().and_then(|k| k.scope.as_deref()),
            key.scope.as_deref(),
        ) && !scopes_match_outside_edit(old_scope, new_scope, start, old_end, end)
        {
            return false;
        }
        let first = self.ranges.partition_point(|m| m.start < start);
        let after = self.ranges.partition_point(|m| m.start <= old_end);
        let had_after = after < self.ranges.len();
        let mut lines = Vec::new();
        let reached = match key.scope.as_deref() {
            Some(scope) => scan_scope_in(
                pattern,
                rope,
                key.whole_word,
                scope,
                start,
                end,
                key.limit - first,
                &mut lines,
            ),
            None => scan(
                pattern,
                rope,
                key.whole_word,
                start,
                end,
                key.limit - first,
                &mut lines,
            ),
        };
        for m in &mut self.ranges[after..] {
            *m = m.start - old_end + end..m.end - old_end + end;
        }
        self.ranges.splice(first..after, lines);
        if !reached || self.ranges.len() > key.limit {
            self.ranges.truncate(key.limit);
            self.complete = false;
        } else if !self.complete && self.ranges.len() < key.limit {
            self.complete = if had_after {
                let last = self.ranges.last().expect("had_after keeps a match");
                match key.scope.as_deref() {
                    // Start at `last.end` (not `next_char`) so an empty match at
                    // the seam of touching scopes still lets the next scope find
                    // a non-empty match starting there; `scan` skips duplicates
                    // via `last_end`.
                    Some(scope) => scan_scope_from(
                        pattern,
                        rope,
                        key.whole_word,
                        scope,
                        last.end,
                        key.limit,
                        &mut self.ranges,
                    ),
                    None => {
                        let at = if last.is_empty() {
                            next_char(rope, last.end)
                        } else {
                            last.end
                        };
                        scan(
                            pattern,
                            rope,
                            key.whole_word,
                            at,
                            len,
                            key.limit,
                            &mut self.ranges,
                        )
                    }
                }
            } else if end == len {
                true
            } else {
                match key.scope.as_deref() {
                    Some(scope) => scan_scope_from(
                        pattern,
                        rope,
                        key.whole_word,
                        scope,
                        end + 1,
                        key.limit,
                        &mut self.ranges,
                    ),
                    None => scan(
                        pattern,
                        rope,
                        key.whole_word,
                        end + 1,
                        len,
                        key.limit,
                        &mut self.ranges,
                    ),
                }
            };
        }
        true
    }
}

/// Whether two normalized scopes cover the exact same ranges outside the
/// edited line span (`< start` and `> old_end` / `> end`), with the tail
/// shifted by `end - old_end`.
fn scopes_match_outside_edit(
    old: &[Range<usize>],
    new: &[Range<usize>],
    start: usize,
    old_end: usize,
    end: usize,
) -> bool {
    let old_prefix = old
        .iter()
        .take_while(|r| r.start < start)
        .map(|r| r.start..r.end.min(start));
    let new_prefix = new
        .iter()
        .take_while(|r| r.start < start)
        .map(|r| r.start..r.end.min(start));
    if !old_prefix.eq(new_prefix) {
        return false;
    }

    let old_after = old.partition_point(|r| r.end <= old_end);
    let new_after = new.partition_point(|r| r.end <= end);
    let old_suffix = old[old_after..]
        .iter()
        .map(|r| (r.start.max(old_end) - old_end + end)..(r.end - old_end + end));
    let new_suffix = new[new_after..].iter().map(|r| r.start.max(end)..r.end);
    old_suffix.eq(new_suffix)
}

/// Appends to `found` the matches of `pattern` in `rope` inside each range of
/// the normalized `scope`, stopping once `found` holds `limit`. Whether it
/// finished every range rather than stopping at the limit.
fn scan_scope(
    pattern: &mut Pattern,
    rope: &Rope,
    whole_word: bool,
    scope: &[Range<usize>],
    limit: usize,
    found: &mut Vec<Range<usize>>,
) -> bool {
    for range in scope {
        if !scan(
            pattern,
            rope,
            whole_word,
            range.start,
            range.end,
            limit,
            found,
        ) {
            return false;
        }
    }
    true
}

/// Appends to `found` the matches of `pattern` in `rope` inside the
/// intersections of the normalized `scope` with `start..=end`, stopping once
/// `found` holds `limit`. Whether it finished those ranges rather than
/// stopping at the limit.
#[allow(clippy::too_many_arguments)]
fn scan_scope_in(
    pattern: &mut Pattern,
    rope: &Rope,
    whole_word: bool,
    scope: &[Range<usize>],
    start: usize,
    end: usize,
    limit: usize,
    found: &mut Vec<Range<usize>>,
) -> bool {
    let first = scope.partition_point(|r| r.end < start);
    for range in &scope[first..] {
        if range.start > end {
            break;
        }
        if !scan(
            pattern,
            rope,
            whole_word,
            range.start.max(start),
            range.end.min(end),
            limit,
            found,
        ) {
            return false;
        }
    }
    true
}

/// Appends to `found` the matches of `pattern` in `rope` inside the normalized
/// `scope` from `from` onward, stopping once `found` holds `limit`. Whether it
/// finished every range rather than stopping at the limit.
fn scan_scope_from(
    pattern: &mut Pattern,
    rope: &Rope,
    whole_word: bool,
    scope: &[Range<usize>],
    from: usize,
    limit: usize,
    found: &mut Vec<Range<usize>>,
) -> bool {
    let first = scope.partition_point(|r| r.end < from);
    for range in &scope[first..] {
        if !scan(
            pattern,
            rope,
            whole_word,
            range.start.max(from),
            range.end,
            limit,
            found,
        ) {
            return false;
        }
    }
    true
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

/// `with` expanded with the captures of the match of `pattern` over `range` in
/// `rope` (as `regex` expands them); `with` as written when the regex no
/// longer matches there.
fn expand(pattern: &mut Pattern, rope: &Rope, range: Range<usize>, with: &str) -> String {
    let Pattern {
        regex,
        cache,
        captures,
        ..
    } = pattern;
    // Bound the match to `range` while keeping the full rope as the haystack so
    // look-arounds still see surrounding text without capturing past the scope.
    let mut input = Input::new(RopeyCursor::at(rope.slice(..), range.start)).range(range);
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
            None,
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
        let error =
            find_all(&Buffer::new("a"), &bad, &mut Compiled::default(), None, 10).unwrap_err();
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
                None,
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
        let matches = find_all(&buffer, &assign, &mut Compiled::default(), None, 10)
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
        let matches = find_all(&buffer, &start, &mut Compiled::default(), None, 10)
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
        let lines = find_all(&buffer, &prefix, &mut Compiled::default(), None, 10)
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
    fn scoped_search_normalizes_scopes_and_applies_limit_inside_them() {
        // Unsorted, duplicate, nested, overlapping, and touching scopes.
        assert_eq!(
            normalize_scope(
                &[
                    9..12,
                    2..6,
                    3..5,
                    4..7,
                    7..9,
                    2..2,
                    7..7,
                    9..9,
                    12..12,
                    10..20
                ],
                15
            ),
            vec![2..7, 7..9, 9..15]
        );
        assert_eq!(
            normalize_scope(&[Range { start: 5, end: 2 }, 2..2], 10),
            vec![2..5]
        );

        // Touching non-empty scopes do not match across their seam or duplicate
        // zero-length matches at the seam.
        let buffer = Buffer::new("abcd");
        let seam = [0..2, 2..4];
        assert!(
            find_all(
                &buffer,
                &search("bc"),
                &mut Compiled::default(),
                Some(&seam),
                10
            )
            .unwrap()
            .is_empty()
        );
        let mut empty = search("x*");
        empty.regex = true;
        assert_eq!(
            find_all(&buffer, &empty, &mut Compiled::default(), Some(&seam), 10)
                .unwrap()
                .to_vec(),
            vec![0..0, 1..1, 2..2, 3..3, 4..4]
        );
        assert!(
            find_all(
                &buffer,
                &search("a"),
                &mut Compiled::default(),
                Some(&[]),
                10
            )
            .unwrap()
            .is_empty()
        );

        // The limit applies within the scope, not to earlier buffer matches.
        let text = "x\n".repeat(12);
        let buffer = Buffer::new(&text);
        let scope_range = 18..text.len();
        let mut compiled = Compiled::default();
        let found = find_all(
            &buffer,
            &search("x"),
            &mut compiled,
            Some(std::slice::from_ref(&scope_range)),
            5,
        )
        .unwrap()
        .to_vec();
        assert_eq!(found, vec![18..19, 20..21, 22..23]);
        assert!(compiled.complete());

        let wide_range = 10..text.len();
        let mut capped = Compiled::default();
        let found = find_all(
            &buffer,
            &search("x"),
            &mut capped,
            Some(std::slice::from_ref(&wide_range)),
            5,
        )
        .unwrap()
        .to_vec();
        assert_eq!(found.len(), 5);
        assert!(found.iter().all(|r| r.start >= 10));
        assert!(!capped.complete());
    }

    #[test]
    fn scoped_search_sees_surrounding_text_and_bounds_captures() {
        let find_in = |buffer: &Buffer, options: &EditorSearch, range: Range<usize>| {
            find_all(
                buffer,
                options,
                &mut Compiled::default(),
                Some(std::slice::from_ref(&range)),
                10,
            )
            .unwrap()
            .to_vec()
        };
        // Whole-word, `\b`, `^`, and `$` still see surrounding text outside the scope.
        let buffer = Buffer::new("foobar\nfoo bar");
        let mut word = search("foo");
        word.whole_word = true;
        assert!(find_in(&buffer, &word, 0..3).is_empty());
        assert_eq!(find_in(&buffer, &word, 7..10), vec![7..10]);
        let mut bounded = search(r"\bfoo\b");
        bounded.regex = true;
        assert!(find_in(&buffer, &bounded, 0..3).is_empty());
        assert_eq!(find_in(&buffer, &bounded, 7..10), vec![7..10]);
        let mut start = search("^foo");
        start.regex = true;
        assert_eq!(find_in(&buffer, &start, 7..10), vec![7..10]);
        assert!(find_in(&buffer, &start, 11..14).is_empty());
        let mut end = search("bar$");
        end.regex = true;
        assert_eq!(find_in(&buffer, &end, 3..6), vec![3..6]);
        assert!(find_in(&buffer, &end, 1..4).is_empty());

        // Replacement expansion does not capture past the matched range end.
        let line = Buffer::new("foo bar");
        let mut greedy = search("(foo.*)");
        greedy.regex = true;
        let matches = find_in(&line, &greedy, 0..3);
        assert_eq!(matches, vec![0..3]);
        assert_eq!(
            replacement(
                &line,
                matches[0].clone(),
                &greedy,
                &mut Compiled::default(),
                "[$1]"
            ),
            "[foo]"
        );
        assert_eq!(
            replace_all(&line, &matches, &greedy, &mut Compiled::default(), "[$1]"),
            vec![(0..3, "[foo]".to_owned())]
        );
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
                let found = find_all(&buffer, &options, &mut Compiled::default(), None, limit)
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
                    find_all(&buffer, &options, &mut compiled, None, limit).unwrap();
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
                        let kept = find_all(&buffer, &options, &mut compiled, None, limit)
                            .unwrap()
                            .to_vec();
                        let again =
                            find_all(&buffer, &options, &mut Compiled::default(), None, limit)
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

    /// Same as [`edits_keep_the_matches_finding_again_finds`], with scopes
    /// carried through `diagnostics::adjust` (single, disjoint, and touching
    /// scopes, plus occasional scope replacement to exercise the fallback).
    #[test]
    fn edits_in_scopes_keep_the_matches_finding_again_finds() {
        use crate::editor::diagnostics::{self, Mark};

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
            // Can hold a line break: found again in the whole scope.
            (r"a\s+a", true, false),
            ("o\nb", false, false),
        ];
        let inserts = ["", "a", "foo", "\n", "a\nfoo\n", "é", "\n\n"];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let marks_of = |ranges: Vec<Range<usize>>| -> Vec<Mark<()>> {
            ranges
                .into_iter()
                .map(|range| Mark { range, item: () })
                .collect()
        };
        let ranges_of = |marks: &[Mark<()>]| -> Vec<Range<usize>> {
            marks.iter().map(|m| m.range.clone()).collect()
        };
        let caret = Selections::single(Selection::caret(0));
        for text in texts {
            let buffer = Buffer::new(text);
            let len = buffer.len();
            let mid = buffer.clip(len / 2);
            let q1 = buffer.clip(len / 3);
            let q2 = buffer.clip((len * 2) / 3);
            let initial_scopes = [
                std::iter::once(buffer.clip(len / 4)..buffer.clip((len * 3) / 4)).collect(),
                vec![0..q1, q2..len],
                vec![0..mid, mid..len],
            ];
            for initial_scope in initial_scopes {
                for &(query, regex, whole_word) in cases {
                    for limit in [usize::MAX, 3] {
                        let mut options = search(query);
                        options.regex = regex;
                        options.whole_word = whole_word;
                        let mut buffer = Buffer::new(text);
                        let mut marks = marks_of(initial_scope.clone());
                        let mut compiled = Compiled::default();
                        let scope = ranges_of(&marks);
                        find_all(&buffer, &options, &mut compiled, Some(&scope), limit).unwrap();
                        for _ in 0..30 {
                            let changes = match random(10) {
                                0 => buffer.undo().map(|(c, _)| c).unwrap_or_default(),
                                1 => buffer.redo().map(|(c, _)| c).unwrap_or_default(),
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
                                    buffer.edit(edits, &caret, &caret, EditKind::Other)
                                }
                            };
                            if random(12) == 0 {
                                // Replace with a fresh scope to verify incompatible scope edits fall back.
                                let len = buffer.len();
                                let a = buffer.clip(random(len + 1));
                                let b = buffer.clip(a + random(len - a + 1));
                                marks = marks_of(std::iter::once(a..b).collect());
                            } else {
                                diagnostics::adjust(&mut marks, usize::MAX, &changes);
                            }
                            let scope = ranges_of(&marks);
                            let kept =
                                find_all(&buffer, &options, &mut compiled, Some(&scope), limit)
                                    .unwrap()
                                    .to_vec();
                            let again = find_all(
                                &buffer,
                                &options,
                                &mut Compiled::default(),
                                Some(&scope),
                                limit,
                            )
                            .unwrap()
                            .to_vec();
                            assert_eq!(
                                kept,
                                again,
                                "{query:?} (limit {limit}, scope {scope:?}) in {:?}",
                                buffer.text()
                            );
                            if compiled.complete() {
                                let all = find_all(
                                    &buffer,
                                    &options,
                                    &mut Compiled::default(),
                                    Some(&scope),
                                    usize::MAX,
                                )
                                .unwrap()
                                .to_vec();
                                assert_eq!(
                                    kept,
                                    all,
                                    "complete claimed with missing matches for {query:?} (limit {limit}, scope {scope:?}) in {:?}",
                                    buffer.text()
                                );
                            } else {
                                assert_eq!(
                                    kept.len(),
                                    limit,
                                    "incomplete below limit for {query:?} (limit {limit}, scope {scope:?}) in {:?}",
                                    buffer.text()
                                );
                            }
                        }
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
                find_all(
                    &buffer,
                    &options,
                    &mut Compiled::default(),
                    None,
                    MATCH_LIMIT,
                )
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
            find_all(&buffer, &options, &mut compiled, None, MATCH_LIMIT).unwrap();
            time(&format!("{what}: rope, type and find"), &mut || {
                buffer.edit(
                    vec![(middle..middle, "x".to_owned())],
                    &caret,
                    &caret,
                    EditKind::Typing,
                );
                find_all(&buffer, &options, &mut compiled, None, MATCH_LIMIT)
                    .unwrap()
                    .len()
            });
            let mut scope = vec![crate::editor::diagnostics::Mark {
                range: buffer.line_start(1)..buffer.len(),
                item: (),
            }];
            let mut compiled = Compiled::default();
            let initial: Vec<Range<usize>> = scope.iter().map(|m| m.range.clone()).collect();
            find_all(
                &buffer,
                &options,
                &mut compiled,
                Some(&initial),
                MATCH_LIMIT,
            )
            .unwrap();
            time(&format!("{what}: rope scoped, type and find"), &mut || {
                let changes = buffer.edit(
                    vec![(middle..middle, "x".to_owned())],
                    &caret,
                    &caret,
                    EditKind::Typing,
                );
                crate::editor::diagnostics::adjust(&mut scope, usize::MAX, &changes);
                let ranges: Vec<Range<usize>> = scope.iter().map(|m| m.range.clone()).collect();
                find_all(&buffer, &options, &mut compiled, Some(&ranges), MATCH_LIMIT)
                    .unwrap()
                    .len()
            });
        }
    }
}
