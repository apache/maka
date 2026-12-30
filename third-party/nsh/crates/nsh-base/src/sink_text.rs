//! The text editors' sink: the invisible native input at the caret that
//! takes typed text and input methods for `Editor` and `RichEditor`. Its
//! changes are replayed at the editor's caret, which stands at a place in
//! the sink's text: its end, unless the platform moved the sink's own caret
//! (an input method that types a pair of brackets and puts its caret
//! between them).

use std::{cell::RefCell, rc::Rc, time::Duration};

use nsh_core::{EventPayload, PayloadValue};
use unicode_segmentation::UnicodeSegmentation;

/// How long a press waits for the platform to report the end of the
/// composition it was told to end ([`HeldPress`]). One that does not (a
/// backend that cannot end it) leaves the press to go on without it.
pub(crate) const COMPOSITION_END_WAIT: Duration = Duration::from_millis(100);

/// A press on an editor while an input method composes in its sink. As in a
/// native text field, the composition ends first, where it was typed, and
/// the press is then made in the text that leaves. The input method ends it
/// on the platform's side and may commit another text than it showed
/// (Microsoft Pinyin commits "nihao" for "ni'hao"), so the press is held
/// until the commit is reported.
pub(crate) struct HeldPress<T>(Rc<RefCell<Option<Held<T>>>>);

struct Held<T> {
    /// Makes the press on the editor `T`, which it does not hold.
    press: Box<dyn FnOnce(&T)>,
    /// What the pointer let go meanwhile does after it.
    up: Option<fn(&T)>,
    turn: Turn,
}

/// Which press is held: a wait that began for one does not make a later one.
#[derive(Clone)]
pub(crate) struct Turn(Rc<()>);

impl<T> Clone for HeldPress<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Default for HeldPress<T> {
    fn default() -> Self {
        Self(Rc::default())
    }
}

impl<T> HeldPress<T> {
    /// Holds `press`, in place of one held already, whose turn it takes: the
    /// same composition ends for both.
    pub(crate) fn hold(&self, press: impl FnOnce(&T) + 'static) -> Turn {
        let turn = self.turn().unwrap_or_else(|| Turn(Rc::new(())));
        *self.0.borrow_mut() = Some(Held {
            press: Box::new(press),
            up: None,
            turn: turn.clone(),
        });
        turn
    }

    /// The press held, if any.
    pub(crate) fn turn(&self) -> Option<Turn> {
        self.0.borrow().as_ref().map(|held| held.turn.clone())
    }

    pub(crate) fn is_held(&self) -> bool {
        self.0.borrow().is_some()
    }

    /// The pointer was let go: `up` runs after the press held. False when
    /// none is.
    pub(crate) fn let_go(&self, up: fn(&T)) -> bool {
        self.0
            .borrow_mut()
            .as_mut()
            .map(|held| held.up = Some(up))
            .is_some()
    }

    /// Drops the press held: it is not made.
    pub(crate) fn forget(&self) {
        self.0.take();
    }

    /// Makes the press held, if it is still that of `turn`.
    pub(crate) fn make(&self, editor: &T, turn: &Turn) {
        // Not borrowed while it is made.
        let held = self
            .0
            .borrow_mut()
            .take_if(|held| Rc::ptr_eq(&held.turn.0, &turn.0));
        let Some(held) = held else {
            return;
        };
        (held.press)(editor);
        if let Some(up) = held.up {
            up(editor);
        }
    }
}

/// Reads a sink's `CompositionChange` payload: `(composing, text, start)`,
/// where `start` is the marked range's UTF-16 offset in the native field
/// when the platform supplies it (macOS).
pub(crate) fn sink_composition(payload: &EventPayload) -> Option<(bool, &str, Option<usize>)> {
    let EventPayload::Map(fields) = payload else {
        return None;
    };
    let (mut composing, mut text, mut start) = (None, None, None);
    for (key, value) in fields {
        match (*key, value) {
            ("composing", PayloadValue::Bool(b)) => composing = Some(*b),
            ("text", PayloadValue::Str(s)) => text = Some(s.as_str()),
            ("start", PayloadValue::Number(n)) if *n >= 0.0 => start = Some(*n as usize),
            _ => {}
        }
    }
    Some((composing?, text.unwrap_or(""), start))
}

/// What a change of the sink's text does at the editor's caret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SinkEdit {
    /// Graphemes deleted before the caret: `Editor`'s Backspace deletes
    /// one. For `RichEditor`, the Backspaces that take them
    /// (`replayed_backspaces`, `exact_deletion`).
    pub backspaces: usize,
    /// Graphemes deleted after it.
    pub deletes: usize,
    /// The text typed in their place.
    pub inserted: String,
    /// Where the editor's caret is in the new text afterwards (bytes).
    pub caret: usize,
}

/// The change from `old` to `new` with the editor's caret at byte `caret`
/// of `old`: what the two have in common at their start (up to the caret)
/// and at their end (from the caret on) stays, the rest is replaced. Text
/// that reads the same either way is kept on the caret's side, so a
/// character typed at the caret is inserted there, not where a prefix-only
/// comparison would put it.
pub(crate) fn sink_edit(old: &str, caret: usize, new: &str) -> SinkEdit {
    let caret = floor_char(old, caret.min(old.len()));
    let prefix = common_prefix(old, new).min(caret);
    let room = old.len() - caret;
    let suffix = common_suffix(&old[prefix..], &new[prefix..]).min(room);
    let (deleted, inserted) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    let before = caret - prefix;
    SinkEdit {
        backspaces: deleted[..before].graphemes(true).count(),
        deletes: deleted[before..].graphemes(true).count(),
        inserted: inserted.to_owned(),
        caret: prefix + inserted.len(),
    }
}

/// The text of `old` that `edit` deletes, before the caret and after it:
/// `edit` is [`sink_edit`] of `old`, with the caret at byte `caret`, to
/// `new`, which keeps what the two share at their start and at their end.
#[cfg(any(feature = "rich-editor", test))]
pub(crate) fn deleted_text<'a>(
    old: &'a str,
    caret: usize,
    new: &str,
    edit: &SinkEdit,
) -> (&'a str, &'a str) {
    let caret = floor_char(old, caret.min(old.len()));
    let start = edit.caret - edit.inserted.len();
    let end = old.len() - (new.len() - edit.caret);
    (&old[start..caret], &old[caret..end])
}

/// A deletion the platform said it makes in `old` (`range`, UTF-16), with
/// the editor's caret at byte `caret` of `old`, if `new` is `old` without
/// that range: the Backspaces that take it, made at the caret, which is
/// where the user saw the caret and pressed Delete. Whether the range ended
/// at the caret comes with it. If it did, the Backspaces are counted in
/// `document`, the text before the editor's caret, when that ends with the
/// range's text ([`backspaces_taking`]). If not, the platform's caret and
/// the editor's had parted, and the sink no longer holds what is before the
/// caret: they are counted in the sink's text, where the platform took
/// them.
///
/// No guess, as [`sink_edit`] has to make from the texts alone: "hello"
/// to "helo" reads the same whichever "l" went, and read from the start
/// it is the one after the caret.
#[cfg(any(feature = "rich-editor", test))]
pub(crate) fn exact_deletion(
    old: &str,
    caret: usize,
    range: (usize, usize),
    new: &str,
    document: Option<&str>,
) -> Option<(SinkEdit, bool)> {
    let start = utf16_to_byte(old, range.0)?;
    let end = utf16_to_byte(old, range.1)?;
    if start >= end
        || old.len() - (end - start) != new.len()
        || !new.starts_with(&old[..start])
        || !new.ends_with(&old[end..])
    {
        return None;
    }
    let caret = floor_char(old, caret.min(old.len()));
    let aligned = end == caret;
    let edit = SinkEdit {
        backspaces: if aligned {
            backspaces_taking(&old[..end], start, document)
        } else {
            backspaces_to(&old[..end], start)
        },
        deletes: 0,
        inserted: String::new(),
        caret: if aligned { start } else { new.len() },
    };
    Some((edit, aligned))
}

/// Whether `new` is `old` with its `range` (UTF-16) replaced by `text`: a
/// replacement the platform said it makes (a correction, on iOS), borne out
/// by the text it reports after it. False for a range past the end of
/// `old` or inside a character of it.
#[cfg(any(feature = "rich-editor", test))]
pub(crate) fn is_replacement(old: &str, range: (usize, usize), text: &str, new: &str) -> bool {
    let (Some(start), Some(end)) = (utf16_to_byte(old, range.0), utf16_to_byte(old, range.1))
    else {
        return false;
    };
    start <= end
        && new.len() == start + text.len() + (old.len() - end)
        && new.starts_with(&old[..start])
        && new.ends_with(&old[end..])
        && new.get(start..start + text.len()) == Some(text)
}

/// The length in bytes of what `RichEditor`'s Backspace takes at the end of
/// `before`, the text before the caret: its last grapheme cluster, or the
/// last code point alone in a script typed a code point per key, so that
/// Backspace undoes one key (a Tamil vowel sign, a virama, an Arabic
/// haraka) and leaves the letter, as text fields on GTK, Chromium, Android
/// and Windows do there. A Latin letter goes with its combining mark, and
/// an emoji sequence and a flag go whole. A cluster is judged by its first
/// code point: one that starts with a prepended sign of these scripts (the
/// Arabic number sign U+0600) loses a code point at a time, whatever
/// follows the sign. 0 for no text.
///
/// `before` ends at the caret, which can be inside a cluster of the whole
/// text: what a Backspace leaves of a conjunct joins the consonant after it.
#[cfg(any(feature = "rich-editor", test))]
pub(crate) fn backspace_len(before: &str) -> usize {
    let Some(cluster) = before.graphemes(true).next_back() else {
        return 0;
    };
    let mut chars = cluster.chars();
    match (chars.next(), chars.next_back()) {
        (Some(first), Some(last)) if typed_by_code_point(first) => last.len_utf8(),
        _ => cluster.len(),
    }
}

/// How many Backspaces ([`backspace_len`]) at the end of `before` take it
/// back to byte `to`. The last may take more, where the platform deleted
/// part of a cluster that goes whole.
#[cfg(any(feature = "rich-editor", test))]
fn backspaces_to(before: &str, to: usize) -> usize {
    let (mut end, mut count) = (before.len(), 0);
    while end > to {
        end -= backspace_len(&before[..end]);
        count += 1;
    }
    count
}

/// How many Backspaces take `held[to..]`, the text the sink lost at the end
/// of what it held: counted in `document`, the text before the editor's
/// caret, when that ends with the text lost, as each Backspace is judged
/// there. The sink can start inside a cluster of the document (it holds
/// the last bytes before the caret, or what was typed since it was
/// emptied): two Thai marks read alone go one at a time, and with the
/// dotted circle they stand on in the document they go with it, whole.
/// Else counted in `held`.
#[cfg(any(feature = "rich-editor", test))]
fn backspaces_taking(held: &str, to: usize, document: Option<&str>) -> usize {
    let lost = &held[to..];
    match document {
        Some(document) if document.ends_with(lost) => {
            backspaces_to(document, document.len() - lost.len())
        }
        _ => backspaces_to(held, to),
    }
}

/// The Backspaces that take what `edit` deletes before the caret, as
/// `RichEditor` deletes: `edit` is [`sink_edit`] of `old`, with the caret at
/// byte `caret`, and `document` the text before the editor's caret
/// ([`backspaces_taking`]).
#[cfg(any(feature = "rich-editor", test))]
pub(crate) fn replayed_backspaces(
    old: &str,
    caret: usize,
    edit: &SinkEdit,
    document: Option<&str>,
) -> usize {
    let caret = floor_char(old, caret.min(old.len()));
    backspaces_taking(&old[..caret], edit.caret - edit.inserted.len(), document)
}

/// Whether a cluster that starts with `c` loses one code point per
/// Backspace: Hebrew, Arabic and the scripts beside them up to U+08FF, the
/// Indic scripts from Devanagari to Sinhala, Thai, Lao, Tibetan, Myanmar
/// and Khmer. A subset of the scripts Pango sets
/// `backspace_deletes_character` for (every base character but Latin,
/// Cyrillic, Greek, Kana, Hangul, emoji and math).
#[cfg(any(feature = "rich-editor", test))]
fn typed_by_code_point(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0590..=0x08FF      // Hebrew, Arabic, Syriac, Thaana, N'Ko, Samaritan, Mandaic
            | 0x0900..=0x0DFF // Devanagari to Sinhala
            | 0x0E00..=0x0EFF // Thai, Lao
            | 0x0F00..=0x0FFF // Tibetan
            | 0x1000..=0x109F // Myanmar
            | 0x1780..=0x17FF // Khmer
    )
}

/// The byte offset of UTF-16 offset `units` in `text`, or `None` past its
/// end or inside a character.
pub(crate) fn utf16_to_byte(text: &str, units: usize) -> Option<usize> {
    let mut at = 0;
    for (i, c) in text.char_indices() {
        if at == units {
            return Some(i);
        }
        at += c.len_utf16();
        if at > units {
            return None;
        }
    }
    (at == units).then_some(text.len())
}

/// The length in bytes of the common start of `a` and `b`, on a character
/// boundary.
pub(crate) fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map(|((i, _), _)| i)
        .unwrap_or_else(|| a.len().min(b.len()))
}

/// What of an input method's composition `composed` the editor draws at
/// its caret: the part the document does not hold yet. The sink holds
/// `held`, the composition at its end, over `set`, the text before the
/// caret the editor set it to (Android, iOS): a keyboard that composes
/// the word before the caret again (FlorisBoard's `setComposingRegion`
/// over "notes" in "Release notes") marks text the document already
/// shows, which drawn whole after the caret reads twice ("notesnotes").
/// The document takes the composition's change when it ends, from `held`.
#[cfg(any(feature = "rich-editor", test))]
pub(crate) fn composed_beyond<'a>(set: &str, held: &str, composed: &'a str) -> &'a str {
    let Some(start) = held.len().checked_sub(composed.len()) else {
        return composed;
    };
    if !held.ends_with(composed) {
        return composed;
    }
    let kept = common_prefix(set, held);
    // `kept` stands on a character boundary of `held`, past `start`, which
    // is one too: so the cut is one of `composed`.
    composed
        .get(kept.saturating_sub(start)..)
        .unwrap_or(composed)
}

/// The length in bytes of the common end of `a` and `b`, on a character
/// boundary.
fn common_suffix(a: &str, b: &str) -> usize {
    a.chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

fn floor_char(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(backspaces: usize, deletes: usize, inserted: &str, caret: usize) -> SinkEdit {
        SinkEdit {
            backspaces,
            deletes,
            inserted: inserted.to_owned(),
            caret,
        }
    }

    #[test]
    fn typing_at_the_end() {
        assert_eq!(sink_edit("ab", 2, "abc"), edit(0, 0, "c", 3));
        assert_eq!(sink_edit("", 0, "（）"), edit(0, 0, "（）", 6));
        assert_eq!(sink_edit("abc", 3, "ab"), edit(1, 0, "", 2));
        // Autocorrection replaces the word before the caret.
        assert_eq!(sink_edit("teh", 3, "the"), edit(2, 0, "he", 3));
    }

    #[test]
    fn typing_where_the_sink_caret_was_moved() {
        // An input method typed "（）" and put its caret between them.
        assert_eq!(sink_edit("（）", 3, "（中）"), edit(0, 0, "中", 6));
        assert_eq!(sink_edit("（中）", 6, "（中文）"), edit(0, 0, "文", 9));
        // A character equal to the closing one goes in at the caret too.
        assert_eq!(sink_edit("（）", 3, "（））"), edit(0, 0, "）", 6));
        // Backspace between them.
        assert_eq!(sink_edit("（中）", 6, "（）"), edit(1, 0, "", 3));
    }

    #[test]
    fn deleting_after_the_caret() {
        // The sink's caret moved left before its text lost the end.
        assert_eq!(sink_edit("abc", 2, "ab"), edit(0, 1, "", 2));
        assert_eq!(sink_edit("abc", 1, "axc"), edit(0, 1, "x", 2));
    }

    #[test]
    fn a_replacement_reads_the_text_it_deletes() {
        let replaced = |old: &str, caret: usize, new: &str| {
            let edit = sink_edit(old, caret, new);
            let (before, after) = deleted_text(old, caret, new, &edit);
            [before.to_owned(), after.to_owned(), edit.inserted]
        };
        // Autocorrection: the end of the word before the caret, or all of it.
        assert_eq!(replaced("x teh", 5, "x the"), ["eh", "", "he"]);
        assert_eq!(replaced("x hte", 5, "x the"), ["hte", "", "the"]);
        // On either side of a caret the platform moved.
        assert_eq!(replaced("abc", 1, "axc"), ["", "b", "x"]);
        assert_eq!(replaced("abcd", 2, "aXYd"), ["b", "c", "XY"]);
        // Typing deletes nothing; a deletion, whole graphemes.
        assert_eq!(replaced("ab", 2, "abc"), ["", "", "c"]);
        assert_eq!(replaced("a👍🏽", 9, "a"), ["👍🏽", "", ""]);
    }

    #[test]
    fn deleting_counts_graphemes() {
        // A thumbs up with a skin tone modifier, a decomposed accented
        // letter and a family (joined by ZWJ) are one grapheme each.
        assert_eq!(sink_edit("a👍🏽", 9, "a"), edit(1, 0, "", 1));
        assert_eq!(sink_edit("ae\u{301}", 4, "a"), edit(1, 0, "", 1));
        assert_eq!(
            sink_edit("a👨\u{200d}👩\u{200d}👧", 19, "a"),
            edit(1, 0, "", 1)
        );
        assert_eq!(sink_edit("a👍🏽b", 9, "ab"), edit(1, 0, "", 1));
        assert_eq!(sink_edit("a👍🏽b", 1, "ab"), edit(0, 1, "", 1));
    }

    #[test]
    fn a_backspace_takes_a_code_point_or_a_cluster() {
        // Tamil KA with a vowel sign, a Malayalam conjunct, an Arabic
        // letter with a haraka: the last code point.
        assert_eq!(backspace_len("a\u{b95}\u{bbf}"), 3);
        assert_eq!(backspace_len("\u{d15}\u{d4d}\u{d15}"), 3);
        assert_eq!(backspace_len("\u{628}\u{64e}"), 2);
        // Everything else whole.
        assert_eq!(backspace_len("ae\u{301}"), 3);
        assert_eq!(backspace_len("a👍🏽"), 8);
        assert_eq!(backspace_len("中文"), 3);
        assert_eq!(backspace_len(""), 0);
    }

    #[test]
    fn backspaces_are_counted_as_they_delete() {
        let ka_i = "a\u{b95}\u{bbf}";
        // The vowel sign, the cluster, all of it.
        assert_eq!(backspaces_to(ka_i, 4), 1);
        assert_eq!(backspaces_to(ka_i, 1), 2);
        assert_eq!(backspaces_to(ka_i, 0), 3);
        assert_eq!(backspaces_to(ka_i, ka_i.len()), 0);
        // Part of a cluster that goes whole is one Backspace.
        assert_eq!(backspaces_to("ae\u{301}", 2), 1);
        assert_eq!(backspaces_to("a👍🏽", 5), 1);
        // The range a platform said it deletes, at the caret and away
        // from it: there too, the keys it is worth.
        assert_eq!(
            exact_deletion(ka_i, 7, (1, 3), "a", None),
            Some((edit(2, 0, "", 1), true))
        );
        assert_eq!(
            exact_deletion(ka_i, 7, (2, 3), "a\u{b95}", None),
            Some((edit(1, 0, "", 4), true))
        );
        assert_eq!(
            exact_deletion("a\u{b95}\u{bbf}b", 8, (1, 3), "ab", None),
            Some((edit(2, 0, "", 2), false))
        );
        // What the sink's text lost, read from the two texts.
        let lost =
            |new: &str, document| replayed_backspaces(ka_i, 7, &sink_edit(ka_i, 7, new), document);
        assert_eq!(lost("a\u{b95}", None), 1);
        assert_eq!(lost("a", None), 2);
        assert_eq!(lost("a", Some(ka_i)), 2);
        // The end of a family alone reads as two graphemes: one Backspace,
        // which takes the family and not the letter before it too.
        let family = "a👨\u{200d}👩\u{200d}👧";
        let ended = sink_edit(family, 19, "a👨\u{200d}👩");
        assert_eq!(ended.backspaces, 2);
        assert_eq!(replayed_backspaces(family, 19, &ended, None), 1);
    }

    #[test]
    fn backspaces_are_counted_in_the_document_the_sink_is_the_end_of() {
        // The sink holds two Thai marks, the document the dotted circle
        // they stand on too: alone the marks go one at a time, in the
        // document with the circle, whole.
        let (marks, document) = ("\u{e34}\u{e49}", "x\u{25cc}\u{e34}\u{e49}");
        let lost = |document| replayed_backspaces(marks, 6, &sink_edit(marks, 6, ""), document);
        assert_eq!(lost(None), 2);
        assert_eq!(lost(Some(document)), 1);
        assert_eq!(
            exact_deletion(marks, 6, (0, 2), "", Some(document)),
            Some((edit(1, 0, "", 0), true))
        );
        // A range away from the caret is not the document's end, though
        // the two read alike: counted where it was taken, after KO KAI.
        assert_eq!(
            exact_deletion(
                "\u{e01}\u{e34}\u{e49}b",
                10,
                (1, 3),
                "\u{e01}b",
                Some(document)
            ),
            Some((edit(2, 0, "", 4), false))
        );
        // A zero width non-joiner and a virama after KA: alone one cluster
        // that goes whole, in the document two code points of KA's.
        let (signs, document) = ("\u{200c}\u{94d}", "x\u{915}\u{200c}\u{94d}");
        let lost = |document| replayed_backspaces(signs, 6, &sink_edit(signs, 6, ""), document);
        assert_eq!(lost(None), 1);
        assert_eq!(lost(Some(document)), 2);
        // A document that does not end with the text lost is not read.
        assert_eq!(
            replayed_backspaces(marks, 6, &sink_edit(marks, 6, ""), Some("x")),
            2
        );
    }

    #[test]
    fn a_deletion_the_platform_placed_is_taken_where_it_was() {
        // "hel|lo": the "l" before the caret, not the one after it, which
        // the texts alone would say.
        assert_eq!(
            exact_deletion("hello", 3, (2, 3), "helo", None),
            Some((edit(1, 0, "", 2), true))
        );
        assert_eq!(sink_edit("hello", 3, "helo"), edit(0, 1, "", 3));
        // A word at a time (a held Delete), and whole graphemes.
        assert_eq!(
            exact_deletion("hi you", 6, (3, 6), "hi ", None),
            Some((edit(3, 0, "", 3), true))
        );
        assert_eq!(
            exact_deletion("a👍🏽", 9, (1, 5), "a", None),
            Some((edit(1, 0, "", 1), true))
        );
        // In "你好": UTF-16 offsets, bytes in the result.
        assert_eq!(
            exact_deletion("你好", 6, (1, 2), "你", None),
            Some((edit(1, 0, "", 3), true))
        );
    }

    #[test]
    fn a_deletion_away_from_the_caret_is_made_at_it() {
        // The platform's caret was at 2 while the editor's was at the end:
        // one Backspace at the editor's, and the two parted.
        assert_eq!(
            exact_deletion("hello", 5, (1, 2), "hllo", None),
            Some((edit(1, 0, "", 4), false))
        );
    }

    #[test]
    fn a_range_the_text_does_not_bear_out_is_not_taken() {
        assert_eq!(exact_deletion("hello", 5, (1, 2), "hello", None), None);
        assert_eq!(exact_deletion("hello", 5, (4, 5), "help", None), None);
        assert_eq!(exact_deletion("hello", 5, (4, 9), "hell", None), None);
        // Inside a surrogate pair.
        assert_eq!(exact_deletion("a😀", 5, (2, 3), "a", None), None);
    }

    #[test]
    fn a_replacement_the_platform_announced_is_borne_out_by_the_text() {
        // Corrections, one sharing nothing with the word it replaces.
        assert!(is_replacement("i", (0, 1), "I", "I"));
        assert!(is_replacement("hte you", (0, 3), "the", "the you"));
        assert!(is_replacement("x teh", (2, 5), "the", "x the"));
        // UTF-16 offsets: an emoji is two units (a surrogate pair), a
        // Chinese character one.
        assert!(is_replacement("a😀b", (1, 3), "x", "axb"));
        assert!(is_replacement("你好", (1, 2), "们", "你们"));
        // A text the replacement does not make: the word typed after the
        // one it would replace, or not replaced.
        assert!(!is_replacement("i", (0, 1), "I", "iI"));
        assert!(!is_replacement("hte", (0, 3), "the", "hte"));
        assert!(!is_replacement("x teh", (2, 5), "the", "x thee"));
        // A range inside the surrogate pair, past the text's end, or
        // reversed.
        assert!(!is_replacement("a😀b", (1, 2), "x", "axb"));
        assert!(!is_replacement("hte", (0, 4), "the", "the"));
        assert!(!is_replacement("ab", (2, 1), "x", "axb"));
    }

    #[test]
    fn utf16_offsets() {
        assert_eq!(utf16_to_byte("（中）", 1), Some(3));
        assert_eq!(utf16_to_byte("（中）", 3), Some(9));
        assert_eq!(utf16_to_byte("（中）", 4), None);
        assert_eq!(utf16_to_byte("a😀b", 2), None);
        assert_eq!(utf16_to_byte("a😀b", 3), Some(5));
        assert_eq!(utf16_to_byte("", 0), Some(0));
    }

    #[test]
    fn a_composition_over_held_text_draws_only_what_is_new() {
        // FlorisBoard composes the word before the caret again.
        assert_eq!(
            composed_beyond("Release notes", "Release notes", "notes"),
            ""
        );
        // Then types on it.
        assert_eq!(
            composed_beyond("Release notes", "Release notesx", "notesx"),
            "x"
        );
        // Or deletes in it: what it deleted shows until the commit.
        assert_eq!(composed_beyond("Release notes", "Release note", "note"), "");
        // A composition typed after the text the sink was set to is drawn whole.
        assert_eq!(composed_beyond("Release ", "Release no", "no"), "no");
        assert_eq!(composed_beyond("aa", "aaa", "a"), "a");
        assert_eq!(composed_beyond("", "にほ", "にほ"), "にほ");
        assert_eq!(composed_beyond("中文", "中文字", "文字"), "字");
        // A composition the sink does not hold at its end (reported before
        // its text) is drawn whole.
        assert_eq!(
            composed_beyond("Release notes", "Release notes", "notesx"),
            "notesx"
        );
        assert_eq!(composed_beyond("ab", "ab", "abc"), "abc");
    }

    #[test]
    fn common_prefixes_stop_on_char_boundaries() {
        assert_eq!(common_prefix("abc", "abd"), 2);
        assert_eq!(common_prefix("ab", "abc"), 2);
        assert_eq!(common_prefix("中a", "中b"), 3);
        assert_eq!(common_prefix("", "x"), 0);
    }
}
