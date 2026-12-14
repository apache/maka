//! Collation (`Intl.Collator`, `String.prototype.localeCompare`): strings
//! compared as people sort them, not by code point.
//!
//! Not the Unicode Collation Algorithm's tables: its root table and ICU4X's
//! data would add more than a megabyte to every app. A string is compared
//! on three levels, as UCA does:
//!
//! 1. Primary: the letters without accents or case (canonical decomposition,
//!    NFD, the normalizer `url` already links), in the order spaces and
//!    punctuation, then digits, then letters; letters by the code point of
//!    their lowercase form, so Latin, Greek, Cyrillic and the other scripts
//!    each sort together. A few letters UCA treats as variants of another
//!    are folded to it (`ø` to `o`, `ß` to `ss`, `æ` to `ae`).
//! 2. Secondary: the accents, left to right (`a` < `á`).
//! 3. Tertiary: case, lowercase first unless `caseFirst: "upper"`.
//!
//! A language with letters of its own sorts them where its alphabet puts
//! them ([`tailoring`]): Swedish `å ä ö` after `z`, Spanish `ñ` after `n`,
//! Turkish `ı` before `i`. `numeric` compares runs of digits by value.
//! Not there: the order of a script's letters other than by code point
//! (Han by pinyin or stroke, Japanese kana by gojūon happen to match code
//! points only partly), contractions (Czech `ch`) and French backward
//! accents.

use std::cmp::Ordering;

use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};

/// How many levels compare (`sensitivity`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sensitivity {
    /// Letters only: `a` = `á` = `A`.
    Base,
    /// Letters and accents: `a` ≠ `á`, `a` = `A`.
    Accent,
    /// Letters and case: `a` = `á`, `a` ≠ `A`.
    Case,
    /// All three.
    Variant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CaseFirst {
    Upper,
    Lower,
    False,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Options {
    pub(crate) sensitivity: Sensitivity,
    pub(crate) numeric: bool,
    pub(crate) case_first: CaseFirst,
    pub(crate) ignore_punctuation: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            sensitivity: Sensitivity::Variant,
            numeric: false,
            case_first: CaseFirst::False,
            ignore_punctuation: false,
        }
    }
}

// Primary weight groups: spaces and punctuation < digits < letters.
const PUNCT: u32 = 0x0100_0000;
const DIGIT: u32 = 0x0200_0000;
const LETTER: u32 = 0x0300_0000;

/// How far apart letters' primaries are: room for the tailored letters a
/// language puts after one (Estonian puts four after `w`).
const LETTER_GAP: u32 = 16;

/// A letter's primary: its code point, [`LETTER_GAP`] apart so that
/// tailored letters fit after one.
fn letter(c: char) -> u32 {
    LETTER + (c as u32) * LETTER_GAP
}

/// Where a language's alphabet puts a letter of its own: after another
/// letter (`after`, a base letter), in order. Matched on the lowercase
/// letter before decomposition.
/// (letter, after, rank). Letters of the same rank are one letter told
/// apart by their accent, in the order listed (Swedish `ä` then `æ`).
type Tailored = (char, char, u32);

/// The letters a language sorts apart from the base letter (CLDR's
/// collation tailorings, their single letters).
fn tailoring(language: &str) -> &'static [Tailored] {
    match language {
        "sv" => &[
            ('å', 'z', 1),
            ('ä', 'z', 2),
            ('æ', 'z', 2),
            ('ö', 'z', 3),
            ('ø', 'z', 3),
        ],
        "fi" => &[
            ('å', 'z', 1),
            ('ä', 'z', 2),
            ('æ', 'z', 2),
            ('ö', 'z', 3),
            ('ø', 'z', 3),
        ],
        "da" | "nb" | "nn" | "no" => &[
            ('æ', 'z', 1),
            ('ä', 'z', 1),
            ('ø', 'z', 2),
            ('ö', 'z', 2),
            ('å', 'z', 3),
        ],
        "es" => &[('ñ', 'n', 1)],
        "tr" | "az" => &[
            ('ç', 'c', 1),
            ('ğ', 'g', 1),
            // Dotless ı before i: i is moved after it.
            ('i', 'ı', 1),
            ('ö', 'o', 1),
            ('ş', 's', 1),
            ('ü', 'u', 1),
        ],
        "pl" => &[
            ('ą', 'a', 1),
            ('ć', 'c', 1),
            ('ę', 'e', 1),
            ('ł', 'l', 1),
            ('ń', 'n', 1),
            ('ó', 'o', 1),
            ('ś', 's', 1),
            ('ź', 'z', 1),
            ('ż', 'z', 2),
        ],
        "cs" | "sk" => &[('č', 'c', 1), ('ř', 'r', 1), ('š', 's', 1), ('ž', 'z', 1)],
        "et" => &[
            ('š', 's', 1),
            ('ž', 'z', 1),
            ('õ', 'w', 1),
            ('ä', 'w', 2),
            ('ö', 'w', 3),
            ('ü', 'w', 4),
        ],
        "hu" => &[('ö', 'o', 1), ('ő', 'o', 1), ('ü', 'u', 1), ('ű', 'u', 1)],
        "ro" => &[
            ('ă', 'a', 1),
            ('â', 'a', 2),
            ('î', 'i', 1),
            ('ș', 's', 1),
            ('ş', 's', 1),
            ('ț', 't', 1),
            ('ţ', 't', 1),
        ],
        "is" => &[
            ('á', 'a', 1),
            ('ð', 'd', 1),
            ('é', 'e', 1),
            ('í', 'i', 1),
            ('ó', 'o', 1),
            ('ú', 'u', 1),
            ('ý', 'y', 1),
            ('þ', 'z', 1),
            ('æ', 'z', 2),
            ('ö', 'z', 3),
        ],
        "lt" => &[('č', 'c', 1), ('š', 's', 1), ('ž', 'z', 1)],
        "lv" => &[
            ('č', 'c', 1),
            ('ģ', 'g', 1),
            ('ķ', 'k', 1),
            ('ļ', 'l', 1),
            ('ņ', 'n', 1),
            ('š', 's', 1),
            ('ž', 'z', 1),
        ],
        "hr" | "bs" | "sl" => &[
            ('č', 'c', 1),
            ('ć', 'c', 2),
            ('đ', 'd', 1),
            ('š', 's', 1),
            ('ž', 'z', 1),
        ],
        _ => &[],
    }
}

/// Letters UCA sorts as variants of other letters, which NFD does not
/// decompose: the base letters and the secondary weight that tells them
/// apart.
fn fold(c: char) -> Option<(&'static str, u32)> {
    Some(match c {
        'ø' => ("o", 0x0338),
        'đ' | 'ð' => ("d", 0x0335),
        'ł' => ("l", 0x0337),
        'ħ' => ("h", 0x0335),
        'ŧ' => ("t", 0x0335),
        'ı' => ("i", 0x0131),
        'ß' => ("ss", 0x00DF),
        'æ' => ("ae", 0x00E6),
        'œ' => ("oe", 0x0153),
        'þ' => ("th", 0x00FE),
        _ => return None,
    })
}

/// A combining mark: an accent of the letter before it.
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A
        | 0x064B..=0x065F | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0x302A..=0x302F
        | 0x3099..=0x309A | 0xFE20..=0xFE2F)
}

/// A string's sort key, by level.
#[derive(Default, Debug)]
struct Key {
    primary: Vec<u32>,
    /// One entry per primary: the accents of that letter (0: none).
    secondary: Vec<u32>,
    /// One entry per primary: 0 lowercase or caseless, 1 uppercase.
    tertiary: Vec<u8>,
}

impl Key {
    fn push(&mut self, primary: u32, upper: bool) {
        self.primary.push(primary);
        self.secondary.push(0);
        self.tertiary.push(u8::from(upper));
    }

    fn accent(&mut self, mark: u32) {
        if let Some(last) = self.secondary.last_mut() {
            // Several accents: the later ones weigh less.
            *last = last.wrapping_mul(0x400).wrapping_add(mark);
        }
    }
}

fn key(text: &str, language: &str, options: &Options) -> Key {
    let tailoring = tailoring(language);
    let turkic = matches!(language, "tr" | "az");
    let lower_of = |c: char| match c {
        // Turkish and Azeri: `I` is the capital of `ı`, `İ` of `i`.
        'I' if turkic => 'ı',
        'İ' if turkic => 'i',
        _ => c.to_lowercase().next().unwrap_or(c),
    };
    // The letter and its secondary: its place among the letters of the
    // same rank.
    let tailored = |c: char| {
        let t = tailoring.iter().find(|t| t.0 == c)?;
        let variant = tailoring
            .iter()
            .take_while(|o| o.0 != c)
            .filter(|o| o.1 == t.1 && o.2 == t.2)
            .count() as u32;
        Some((t, variant))
    };
    let tailored_primary = |t: &Tailored| -> u32 {
        // An anchor that is itself tailored (Turkish `i` after `ı`).
        let base = match fold(t.1) {
            Some((s, _)) if s.len() == 1 => s.chars().next().unwrap(),
            _ => t.1,
        };
        letter(base) + t.2
    };
    let nfd = DecomposingNormalizerBorrowed::new_nfd();
    let mut key = Key::default();
    // Composed first, so that a letter typed as base and mark (`a\u{308}`)
    // is the language's letter as its precomposed form is.
    let text = ComposingNormalizerBorrowed::new_nfc().normalize(text);
    let mut chars = text.chars().peekable();
    let mut buf = [0u8; 4];
    while let Some(c) = chars.next() {
        let lower = lower_of(c);
        let upper = lower != c;
        // A language's own letter, as one letter.
        if let Some((t, variant)) = tailored(lower) {
            key.push(tailored_primary(t), upper);
            key.accent(variant);
            continue;
        }
        // Digits: by value, as a number when `numeric`.
        if let Some(d) = c.to_digit(10).filter(|_| c.is_ascii_digit()) {
            if options.numeric {
                let mut digits = vec![d];
                while let Some(&n) = chars.peek() {
                    let Some(d) = n.to_digit(10).filter(|_| n.is_ascii_digit()) else {
                        break;
                    };
                    digits.push(d);
                    chars.next();
                }
                let start = digits
                    .iter()
                    .position(|&d| d != 0)
                    .unwrap_or(digits.len() - 1);
                let digits = &digits[start..];
                // The length first: more digits is a larger number.
                key.push(DIGIT + 0x10000 + digits.len() as u32, false);
                for &d in digits {
                    key.push(DIGIT + d, false);
                }
            } else {
                key.push(DIGIT + d, false);
            }
            continue;
        }
        let one = lower.encode_utf8(&mut buf);
        for d in nfd.normalize(one).chars() {
            if is_mark(d) {
                key.accent(d as u32);
            } else if let Some((base, mark)) = fold(d) {
                for b in base.chars() {
                    key.push(letter(b), upper);
                }
                key.accent(mark);
            } else if d.is_alphabetic() {
                // A letter whose base is tailored (`Ç` in Turkish is `ç`).
                match tailored(d) {
                    Some((t, variant)) => {
                        key.push(tailored_primary(t), upper);
                        key.accent(variant);
                    }
                    None => key.push(letter(d), upper),
                }
            } else if d.is_numeric() {
                key.push(DIGIT + 0x20000 + d as u32, false);
            } else if !options.ignore_punctuation {
                key.push(PUNCT + d as u32, false);
            }
        }
    }
    key
}

/// Compares `a` and `b` in `language` (`"de"`).
pub(crate) fn compare(a: &str, b: &str, language: &str, options: &Options) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (ka, kb) = (key(a, language, options), key(b, language, options));
    let mut order = ka.primary.cmp(&kb.primary);
    if order.is_eq()
        && matches!(
            options.sensitivity,
            Sensitivity::Accent | Sensitivity::Variant
        )
    {
        order = ka.secondary.cmp(&kb.secondary);
    }
    if order.is_eq()
        && matches!(
            options.sensitivity,
            Sensitivity::Case | Sensitivity::Variant
        )
    {
        order = ka.tertiary.cmp(&kb.tertiary);
        if options.case_first == CaseFirst::Upper {
            order = order.reverse();
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(words: &[&str], language: &str, options: Options) -> Vec<String> {
        let mut words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        words.sort_by(|a, b| compare(a, b, language, &options));
        words
    }

    #[test]
    fn accents_sort_with_their_letter() {
        let o = Options::default();
        assert_eq!(sorted(&["z", "ä", "a", "b"], "de", o), ["a", "ä", "b", "z"]);
        assert_eq!(
            sorted(&["Äpfel", "Zebra", "Apfel", "apfel"], "de", o),
            ["apfel", "Apfel", "Äpfel", "Zebra"]
        );
        assert_eq!(
            sorted(&["côte", "cote", "coté", "côté"], "fr", o),
            ["cote", "coté", "côte", "côté"]
        );
        assert_eq!(
            sorted(&["Straße", "Strasse", "Strasze"], "de", o),
            ["Strasse", "Straße", "Strasze"]
        );
    }

    #[test]
    fn languages_sort_their_own_letters() {
        let o = Options::default();
        assert_eq!(
            sorted(&["ö", "z", "å", "ä", "a"], "sv", o),
            ["a", "z", "å", "ä", "ö"]
        );
        assert_eq!(sorted(&["ø", "z", "å", "æ"], "da", o), ["z", "æ", "ø", "å"]);
        assert_eq!(sorted(&["ñu", "nz", "o"], "es", o), ["nz", "ñu", "o"]);
        assert_eq!(sorted(&["ñu", "nz", "o"], "en", o), ["ñu", "nz", "o"]);
        assert_eq!(sorted(&["i", "ı", "h", "j"], "tr", o), ["h", "ı", "i", "j"]);
        assert_eq!(sorted(&["Ç", "d", "c"], "tr", o), ["c", "Ç", "d"]);
        assert_eq!(sorted(&["a\u{308}", "z"], "sv", o), ["z", "a\u{308}"]);
        let base = Options {
            sensitivity: Sensitivity::Base,
            ..o
        };
        assert_eq!(compare("I", "ı", "tr", &base), Ordering::Equal);
        // Letters tailored after the same letter keep their own places.
        assert_eq!(
            sorted(&["ü", "x", "ö", "ä", "õ", "w"], "et", o),
            ["w", "õ", "ä", "ö", "ü", "x"]
        );
        assert_eq!(compare("ü", "x", "et", &o), Ordering::Less);
        // Letters sharing a place differ by accent, in the language's order.
        for lang in ["sv", "fi"] {
            assert_eq!(compare("ä", "æ", lang, &o), Ordering::Less);
            assert_eq!(compare("ö", "ø", lang, &o), Ordering::Less);
            assert_eq!(compare("ä", "æ", lang, &base), Ordering::Equal);
        }
        for lang in ["da", "nb", "nn", "no"] {
            assert_eq!(compare("æ", "ä", lang, &o), Ordering::Less);
            assert_eq!(compare("ø", "ö", lang, &o), Ordering::Less);
            assert_eq!(compare("æ", "ä", lang, &base), Ordering::Equal);
        }
        assert_eq!(sorted(&["äb", "æa"], "sv", o), ["æa", "äb"]);
        assert_eq!(compare("İ", "i", "tr", &base), Ordering::Equal);
    }

    #[test]
    fn sensitivity_picks_the_levels() {
        let at = |sensitivity| Options {
            sensitivity,
            ..Options::default()
        };
        let eq = |a, b, s| compare(a, b, "de", &at(s));
        assert_eq!(eq("a", "á", Sensitivity::Base), Ordering::Equal);
        assert_eq!(eq("a", "A", Sensitivity::Base), Ordering::Equal);
        assert_eq!(eq("a", "á", Sensitivity::Accent), Ordering::Less);
        assert_eq!(eq("a", "A", Sensitivity::Accent), Ordering::Equal);
        assert_eq!(eq("a", "á", Sensitivity::Case), Ordering::Equal);
        assert_eq!(eq("a", "A", Sensitivity::Case), Ordering::Less);
        assert_eq!(eq("a", "b", Sensitivity::Base), Ordering::Less);
    }

    #[test]
    fn numeric_compares_numbers() {
        let numeric = Options {
            numeric: true,
            ..Options::default()
        };
        assert_eq!(
            sorted(
                &["Datei 10", "Datei 2", "Datei 1", "Datei 02"],
                "de",
                numeric
            ),
            ["Datei 1", "Datei 2", "Datei 02", "Datei 10"]
        );
        assert_eq!(
            sorted(&["Datei 10", "Datei 2"], "de", Options::default()),
            ["Datei 10", "Datei 2"]
        );
    }

    #[test]
    fn case_first_upper_puts_uppercase_first() {
        let upper = Options {
            case_first: CaseFirst::Upper,
            ..Options::default()
        };
        assert_eq!(sorted(&["a", "A", "b"], "en", upper), ["A", "a", "b"]);
        assert_eq!(
            sorted(&["a", "A", "b"], "en", Options::default()),
            ["a", "A", "b"]
        );
    }

    #[test]
    fn punctuation_digits_letters() {
        let o = Options::default();
        assert_eq!(
            sorted(&["b", "1", "-", "a", " "], "en", o),
            [" ", "-", "1", "a", "b"]
        );
        let ignore = Options {
            ignore_punctuation: true,
            ..o
        };
        assert_eq!(compare("a-b", "ab", "en", &ignore), Ordering::Equal);
    }
}
