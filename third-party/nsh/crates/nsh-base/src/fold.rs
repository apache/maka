//! Caseless text for search and typeahead.
//!
//! Lower case alone misses the Turkish and Azerbaijani pairs `I`/`ı` and
//! `İ`/`i`: `ı` has no upper case in the default mapping that gives `I`,
//! and `İ` lowers to `i` plus U+0307 COMBINING DOT ABOVE. Folding `ı` to
//! `i` and dropping a U+0307 that follows an `i` makes all four letters
//! match each other, whatever the app's language: a Turkish query finds
//! Turkish words, and nothing an English query found is lost.

/// The folded characters of `text`.
pub(crate) fn chars(text: &str) -> impl Iterator<Item = char> + '_ {
    let mut after_i = false;
    text.chars()
        .flat_map(char::to_lowercase)
        .filter_map(move |c| {
            let c = if c == 'ı' { 'i' } else { c };
            if c == '\u{307}' && after_i {
                after_i = false;
                return None;
            }
            after_i = c == 'i';
            Some(c)
        })
}

/// Whether `text`, folded, starts with `prefix` (folded).
///
/// Folds one character of `text` at a time and stops at the first
/// mismatch, so a label pays only for the characters it is compared on.
pub(crate) fn starts_with(text: &str, prefix: &str) -> bool {
    let n = prefix.len();
    // ASCII on both sides, the common case: no character to fold but A-Z.
    if prefix.is_ascii() && text.len() >= n && text.as_bytes()[..n].is_ascii() {
        return text.as_bytes()[..n].eq_ignore_ascii_case(prefix.as_bytes());
    }
    let mut prefix = prefix.chars();
    // Whether the last folded character was an `i`: a U+0307 after it is
    // dropped, as `chars` does.
    let mut after_i = false;
    for c in text.chars() {
        if c.is_ascii() || c == 'ı' || c == 'İ' {
            let l = match c {
                'ı' | 'İ' => 'i',
                c => c.to_ascii_lowercase(),
            };
            match prefix.next() {
                None => return true,
                Some(p) if p == l => {}
                Some(_) => return false,
            }
            // `İ` lowers to `i` + U+0307 and that dot is already gone.
            after_i = l == 'i' && c != 'İ';
            continue;
        }
        for l in c.to_lowercase() {
            if l == '\u{307}' && after_i {
                after_i = false;
                continue;
            }
            match prefix.next() {
                None => return true,
                Some(p) if p == l => {}
                Some(_) => return false,
            }
            after_i = l == 'i';
        }
    }
    prefix.next().is_none()
}

/// Pushes `text`, folded, onto `out`.
pub(crate) fn push(out: &mut String, text: &str) {
    if text.is_ascii() {
        out.extend(text.bytes().map(|b| b.to_ascii_lowercase() as char));
    } else {
        out.extend(chars(text));
    }
}

/// `text`, folded.
pub(crate) fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    out.extend(chars(text));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_turkish_i_letters_fold_alike() {
        for text in ["i", "I", "ı", "İ"] {
            assert_eq!(fold(text), "i", "{text}");
        }
        assert_eq!(fold("İstanbul"), "istanbul");
        assert_eq!(fold("Isparta"), "isparta");
        assert_eq!(fold("ılık"), "ilik");
        assert!(fold("İstanbul").starts_with(&fold("is")));
        assert!(fold("Isparta").starts_with(&fold("ı")));
    }

    #[test]
    fn other_text_folds_as_lower_case() {
        assert_eq!(fold("Straße ÉTÉ Ελλάδα"), "straße été ελλάδα");
        // A dot above that follows no `i` stays.
        assert_eq!(fold("A\u{307}"), "a\u{307}");
        let mut out = String::from("x");
        push(&mut out, "AbC");
        push(&mut out, "İ");
        assert_eq!(out, "xabci");
        assert_eq!(chars("İI").collect::<String>(), "ii");
        assert!(starts_with("Item", "it"));
        assert!(starts_with("İstanbul", "is"));
        assert!(starts_with("Isparta", "i"));
        assert!(!starts_with("It", "item"));
        assert!(starts_with("Şehir", "şe"));
        assert!(!starts_with("İx", "x"));
    }

    #[test]
    fn starts_with_agrees_with_chars() {
        let texts = [
            "İstanbul",
            "ılık",
            "Isparta",
            "I\u{307}x",
            "İ\u{307}",
            "ǅemal",
            "Straße",
            "ŞEHİR",
            "a\u{307}",
            "",
        ];
        let prefixes = [
            "", "i", "is", "ii", "i\u{307}", "x", "ǆ", "stras", "şehir", "a\u{307}", "straße",
        ];
        for t in texts {
            let folded: String = chars(t).collect();
            for p in prefixes {
                assert_eq!(starts_with(t, p), folded.starts_with(p), "{t:?} {p:?}");
            }
        }
    }
}

#[cfg(test)]
mod bench {
    /// `cargo test --release -p nsh-base --lib bench_fold -- --ignored
    /// --nocapture`: folding search text, against plain lower case.
    #[test]
    #[ignore]
    fn bench_fold() {
        use std::{hint::black_box, time::Instant};

        let sets: [(&str, Vec<String>); 2] = [
            (
                "ASCII",
                (0..10_000)
                    .map(|i| format!("Item {i} of the list"))
                    .collect(),
            ),
            (
                "Turkish",
                (0..10_000)
                    .map(|i| format!("İstanbul ılık şehir {i}"))
                    .collect(),
            ),
        ];
        let rounds = 50u32;
        for (name, texts) in &sets {
            let time = |f: &dyn Fn(&str) -> String| {
                let start = Instant::now();
                for _ in 0..rounds {
                    for t in texts {
                        black_box(f(black_box(t)));
                    }
                }
                start.elapsed() / rounds
            };
            let lower = time(&|t| t.to_lowercase());
            let folded = time(&|t| super::fold(t));
            let start = Instant::now();
            for _ in 0..rounds {
                for t in texts {
                    black_box(super::starts_with(black_box(t), "item"));
                }
            }
            let prefix = start.elapsed() / rounds;
            let start = Instant::now();
            for _ in 0..rounds {
                for t in texts {
                    let mut label = black_box(t).chars().flat_map(char::to_lowercase);
                    black_box("item".chars().all(|c| label.next() == Some(c)));
                }
            }
            let old_prefix = start.elapsed() / rounds;
            println!(
                "{name}, 10 000 texts: to_lowercase {lower:?}, fold {folded:?}; \
                 4-char prefix: to_lowercase {old_prefix:?}, fold {prefix:?}"
            );
        }
    }
}
