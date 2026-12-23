//! Words in text written without spaces between them (Chinese, Japanese):
//! the platform's own segmenter finds them, with its dictionary, so that a
//! double click or a long press selects 选择 in 选择这一句话 as the system's
//! text views do, not 择 alone. Apple platforms and Android install one at
//! startup (`CFStringTokenizer`, `BreakIterator`); elsewhere, and before one
//! is installed, each caller keeps its own rule.

use std::ops::Range;
use std::sync::OnceLock;

/// A platform's segmenter: the byte range of the word that holds the
/// character at byte offset `at` of `text` (on a character boundary), if
/// that character is in a word.
pub type Segmenter = fn(text: &str, at: usize) -> Option<Range<usize>>;

static SEGMENTER: OnceLock<Segmenter> = OnceLock::new();

/// The most characters on each side of the pressed one handed to the
/// segmenter: a word is far shorter, and a long paragraph of Chinese stays
/// cheap to press in.
const REACH: usize = 64;

/// Installs the platform's segmenter (once; later calls are ignored).
pub fn install(segmenter: Segmenter) {
    let _ = SEGMENTER.set(segmenter);
}

/// The byte range of the word that holds the character at byte offset `at`
/// of `text`, when that character is a CJK ideograph or kana and the
/// platform has a segmenter; `None` otherwise (and when the segmenter finds
/// no word there). The word never reaches past the run of such characters
/// around `at`.
pub fn spaceless_word_at(text: &str, at: usize) -> Option<Range<usize>> {
    let segmenter = SEGMENTER.get()?;
    word_with(*segmenter, text, at)
}

fn word_with(segmenter: Segmenter, text: &str, at: usize) -> Option<Range<usize>> {
    let c = text.get(at..)?.chars().next()?;
    if !is_spaceless(c) {
        return None;
    }
    let start = text[..at]
        .char_indices()
        .rev()
        .take(REACH)
        .take_while(|&(_, c)| in_run(c))
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .take(REACH + 1)
        .find(|&(_, c)| !in_run(c))
        .map_or_else(
            || {
                text[at..]
                    .char_indices()
                    .nth(REACH + 1)
                    .map_or(text.len(), |(i, _)| at + i)
            },
            |(i, _)| at + i,
        );
    let run = &text[start..end];
    let word = segmenter(run, at - start)?;
    let ok = word.start <= at - start
        && at - start < word.end
        && word.end <= run.len()
        && run.is_char_boundary(word.start)
        && run.is_char_boundary(word.end);
    if !ok {
        return None;
    }
    // A variation selector stays with its ideograph (葛 and U+E0100).
    let tail: usize = run[word.end..]
        .chars()
        .take_while(|&c| is_selector(c))
        .map(char::len_utf8)
        .sum();
    Some(start + word.start..start + word.end + tail)
}

/// A character of the run handed to the segmenter: a spaceless one, or a
/// variation selector on one.
fn in_run(c: char) -> bool {
    is_spaceless(c) || is_selector(c)
}

/// Variation selectors (standardized and ideographic).
fn is_selector(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// Characters of scripts written without spaces between words: CJK
/// ideographs (with the iteration and closing marks 々 〆 〇 〻) and kana.
pub fn is_spaceless(c: char) -> bool {
    matches!(c,
        '\u{3005}'..='\u{3007}'     // 々 〆 〇
        | '\u{303B}'                 // 〻
        | '\u{3040}'..='\u{30FF}'   // Hiragana, Katakana
        | '\u{31F0}'..='\u{31FF}'   // Katakana phonetic extensions
        | '\u{3400}'..='\u{4DBF}'   // CJK extension A
        | '\u{4E00}'..='\u{9FFF}'   // CJK unified ideographs
        | '\u{F900}'..='\u{FAFF}'   // CJK compatibility ideographs
        | '\u{FF66}'..='\u{FF9F}'   // Half-width Katakana
        | '\u{20000}'..='\u{3FFFF}' // CJK extensions B and on
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A segmenter that knows the words 选择 and 一句话, and pairs the other
    /// characters from the start of the text it is given.
    pub(crate) fn pairs(text: &str, at: usize) -> Option<Range<usize>> {
        for word in ["选择", "一句话"] {
            if let Some(i) = text.find(word)
                && (i..i + word.len()).contains(&at)
            {
                return Some(i..i + word.len());
            }
        }
        let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        let n = starts.iter().position(|&i| i == at)? / 2 * 2;
        Some(starts[n]..starts.get(n + 2).copied().unwrap_or(text.len()))
    }

    #[test]
    fn the_segmenters_word_holds_the_pressed_character() {
        let text = "请选择这一句话";
        // 择 is the third character.
        assert_eq!(word_with(pairs, text, 6), Some(3..9));
        assert_eq!(word_with(pairs, text, 3), Some(3..9));
        // 一句话 is one word.
        assert_eq!(word_with(pairs, text, 15), Some(12..21));
    }

    #[test]
    fn only_the_run_of_spaceless_characters_goes_to_the_segmenter() {
        // The run 选择 starts after "ab "; offsets come back in `text`'s.
        let text = "ab 选择, cd";
        assert_eq!(word_with(pairs, text, 6), Some(3..9));
        // Not a CJK character: no word from here.
        assert_eq!(word_with(pairs, text, 0), None);
        assert_eq!(word_with(pairs, text, 9), None);
        assert_eq!(word_with(pairs, text, text.len()), None);
    }

    #[test]
    fn a_variation_selector_stays_with_its_ideograph() {
        let text = "葛\u{E0100}城市";
        fn first(_: &str, _: usize) -> Option<Range<usize>> {
            Some(0..3)
        }
        assert_eq!(word_with(first, text, 0), Some(0..7));
    }

    #[test]
    fn iteration_marks_are_in_the_run() {
        let text = "佐々木さん";
        fn whole(text: &str, _: usize) -> Option<Range<usize>> {
            Some(0..text.len())
        }
        assert_eq!(word_with(whole, text, 0), Some(0..text.len()));
    }

    #[test]
    fn a_word_that_misses_the_pressed_character_is_dropped() {
        fn wrong(_: &str, _: usize) -> Option<Range<usize>> {
            Some(0..1)
        }
        assert_eq!(word_with(wrong, "选择", 3), None);
    }

    #[test]
    fn a_long_run_is_cut_around_the_pressed_character() {
        let text = "字".repeat(1000);
        let at = 500 * 3;
        fn whole(text: &str, _: usize) -> Option<Range<usize>> {
            Some(0..text.len())
        }
        let word = word_with(whole, &text, at).unwrap();
        assert_eq!(word, at - REACH * 3..at + (REACH + 1) * 3);
    }
}
