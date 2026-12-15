//! Line breaking (`wrap::fill`) and its line start and end rules.

use crate::wrap::{Item, Line, Piece, breaks_between, fill, fill_from, is_cjk, wide_words};

/// A piece as `WebTextEngine::prepare` cuts text: words, runs of spaces
/// and CJK characters one by one, each character 10 wide.
#[derive(Debug)]
struct Atom(String, Piece);

impl Item for Atom {
    fn piece(&self) -> Piece {
        self.1
    }
    fn width(&self) -> f32 {
        match self.1 {
            Piece::Newline => 0.0,
            Piece::Object => 10.0,
            _ => 10.0 * self.0.chars().count() as f32,
        }
    }
    fn text(&self) -> &str {
        &self.0
    }
}

fn atoms(text: &str) -> Vec<Atom> {
    let mut atoms = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, atoms: &mut Vec<Atom>| {
        if !word.is_empty() {
            atoms.push(Atom(std::mem::take(word), Piece::Text));
        }
    };
    for c in text.chars() {
        match c {
            '\n' => {
                flush(&mut word, &mut atoms);
                atoms.push(Atom(String::new(), Piece::Newline));
            }
            ' ' => {
                flush(&mut word, &mut atoms);
                match atoms.last_mut() {
                    Some(Atom(s, Piece::Space)) => s.push(c),
                    _ => atoms.push(Atom(c.to_string(), Piece::Space)),
                }
            }
            '\u{fffc}' => {
                flush(&mut word, &mut atoms);
                atoms.push(Atom(String::new(), Piece::Object));
            }
            c if is_cjk(c) => {
                flush(&mut word, &mut atoms);
                atoms.push(Atom(c.to_string(), Piece::Text));
            }
            c => word.push(c),
        }
    }
    flush(&mut word, &mut atoms);
    atoms
}

/// The lines of `text` at `max`, as text (trailing spaces dropped).
fn lines(text: &str, max: f32) -> Vec<String> {
    let atoms = atoms(text);
    fill(&atoms, Some(max))
        .iter()
        .map(|l| {
            atoms[l.start..l.end]
                .iter()
                .map(|a| a.0.as_str())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[test]
fn closing_punctuation_does_not_start_a_line() {
    // Four characters fit; "。" would start the second line.
    assert_eq!(lines("一二三四。五六", 40.0), ["一二三", "四。五六"]);
    assert_eq!(lines("一二三四，五", 40.0), ["一二三", "四，五"]);
    assert_eq!(lines("一二三「四」", 40.0), ["一二三", "「四」"]);
    // Several in a row move back together.
    assert_eq!(lines("一二三四」。", 40.0), ["一二三", "四」。"]);
    assert_eq!(lines("一二三四）、五", 40.0), ["一二三", "四）、五"]);
    // Latin punctuation after CJK text.
    assert_eq!(lines("一二三四!", 40.0), ["一二三", "四!"]);
}

#[test]
fn opening_punctuation_does_not_end_a_line() {
    assert_eq!(lines("一二三（四五", 40.0), ["一二三", "（四五"]);
    assert_eq!(lines("一二三《四》", 40.0), ["一二三", "《四》"]);
    assert_eq!(lines("一二“三四", 30.0), ["一二", "“三四"]);
}

#[test]
fn small_kana_and_the_prolonged_sound_mark_may_start_a_line() {
    assert_eq!(lines("アイウエッ", 40.0), ["アイウエ", "ッ"]);
    assert_eq!(lines("アイウエー", 40.0), ["アイウエ", "ー"]);
}

#[test]
fn a_line_without_an_opportunity_breaks_where_it_overflows() {
    assert_eq!(lines("。。。。。", 40.0), ["。。。。", "。"]);
}

#[test]
fn spaces_still_break_and_latin_text_is_unchanged() {
    assert_eq!(lines("one two three", 70.0), ["one two", "three"]);
    assert_eq!(lines("abc 「中文」", 50.0), ["abc", "「中文」"]);
    // A break after spaces stays one even before a closing mark the line
    // could not otherwise start with: only pieces that touch are glued.
    assert_eq!(lines("one ）", 40.0), ["one", "）"]);
    assert_eq!(lines("a\n。b", 100.0), ["a", "。b"]);
}

#[test]
fn widths_leave_out_trailing_spaces() {
    let spaced = atoms("ab 一二三四。");
    let filled = fill(&spaced, Some(70.0));
    assert_eq!(
        filled,
        [
            Line {
                start: 0,
                end: 5,
                width: 60.0,
                indent: 0.0
            },
            Line {
                start: 5,
                end: 7,
                width: 20.0,
                indent: 0.0
            },
        ]
    );
    // Without a width there is one line, a newline ends its own.
    let unbounded = atoms("一。\n二");
    assert_eq!(
        fill(&unbounded, None),
        [
            Line {
                start: 0,
                end: 2,
                width: 20.0,
                indent: 0.0
            },
            Line {
                start: 3,
                end: 4,
                width: 10.0,
                indent: 0.0
            },
        ]
    );
}

#[test]
fn a_paragraphs_first_line_starts_in_by_the_indent() {
    // Ten-wide characters: the indent leaves the first line of the first
    // paragraph six wide less room, and the next paragraph's own first
    // line starts in too, while the line the first wraps onto does not.
    let atoms = atoms("一二三四五六\n七八九");
    assert_eq!(
        fill_from(&atoms, Some(40.0), 10.0, 0, |_| false).lines,
        [
            Line {
                start: 0,
                end: 3,
                width: 30.0,
                indent: 10.0
            },
            Line {
                start: 3,
                end: 6,
                width: 30.0,
                indent: 0.0
            },
            Line {
                start: 7,
                end: 10,
                width: 30.0,
                indent: 10.0
            },
        ]
    );
    // Filled from a line inside a paragraph: that line is not the
    // paragraph's first.
    assert_eq!(
        fill_from(&atoms, Some(40.0), 10.0, 3, |_| false).lines[0].indent,
        0.0
    );
}

#[test]
fn break_opportunities() {
    let a = |s: &str| Atom(s.to_owned(), Piece::Text);
    let space = Atom(" ".to_owned(), Piece::Space);
    let object = Atom(String::new(), Piece::Object);
    assert!(breaks_between(&a("中"), &a("文")));
    assert!(!breaks_between(&a("中"), &a("。")));
    assert!(!breaks_between(&a("（"), &a("中")));
    assert!(!breaks_between(&a("foo("), &a("中")));
    assert!(breaks_between(&space, &a("。")));
    assert!(!breaks_between(&a("中"), &space));
    assert!(breaks_between(&object, &a("文")));
    assert!(breaks_between(&a("文"), &object));
    assert!(breaks_between(&object, &object));
    // Around attachments the line start and end rules hold as around text.
    assert!(!breaks_between(&object, &a("。")));
    assert!(!breaks_between(&object, &a("；")));
    assert!(!breaks_between(&object, &a(",")));
    assert!(!breaks_between(&a("「"), &object));
    assert!(!breaks_between(&a("("), &object));
    assert!(!breaks_between(&object, &a("\u{2060}")));
    assert!(!breaks_between(&a("\u{a0}"), &object));
}

/// Punctuation after an inline attachment (a formula in a sentence) moves to
/// the next line with it rather than starting that line alone.
#[test]
fn punctuation_after_an_attachment_does_not_start_a_line() {
    // Where each line starts, in pieces (an attachment draws no text).
    let starts = |text: &str| -> Vec<usize> {
        fill(&atoms(text), Some(40.0))
            .iter()
            .map(|line| line.start)
            .collect()
    };
    // "取值为" and the attachment (piece 3) fill the 40 wide line; "；"
    // would start the next one, so the attachment goes down with it.
    assert_eq!(starts("取值为\u{fffc}；再"), [0, 3]);
    // An opening bracket before an attachment does not end a line either.
    assert_eq!(starts("取值为（\u{fffc}）"), [0, 3]);
    // With nothing held on, the line breaks right after the attachment.
    assert_eq!(starts("取值为\u{fffc}再"), [0, 4]);
}

/// No-break spaces and word joiners hold on both sides where the text is
/// cut into pieces anyway: at the edge of a styled run ("Total:\u{a0}" in
/// one run, a bold "$660" after it) and beside a CJK character.
#[test]
fn no_break_spaces_and_word_joiners_never_wrap_where_pieces_meet() {
    let a = |s: &str| Atom(s.to_owned(), Piece::Text);
    let space = Atom(" ".to_owned(), Piece::Space);
    for glue in [
        '\u{a0}', '\u{202f}', '\u{2007}', '\u{2011}', '\u{2060}', '\u{feff}',
    ] {
        let alone = glue.to_string();
        assert!(
            !breaks_between(&a(&format!("Total:{glue}")), &a("$660")),
            "{glue:?} ending a run"
        );
        assert!(
            !breaks_between(&a("Total:"), &a(&format!("{glue}$660"))),
            "{glue:?} starting a run"
        );
        assert!(!breaks_between(&a("中"), &a(&alone)), "{glue:?} after CJK");
        assert!(!breaks_between(&a(&alone), &a("文")), "{glue:?} before CJK");
        // A space before it is still a break.
        assert!(breaks_between(&space, &a(&format!("{glue}$660"))));
    }
    // "one two\u{a0}" then a run "three": the line breaks at the space,
    // and "two\u{a0}" goes to the next line with "three".
    let runs = [
        a("one"),
        Atom(" ".to_owned(), Piece::Space),
        a("two\u{a0}"),
        a("three"),
    ];
    let filled: Vec<_> = fill(&runs, Some(100.0))
        .iter()
        .map(|l| (l.start, l.end))
        .collect();
    assert_eq!(filled, [(0, 2), (2, 4)]);
    // Inside one run, beside CJK characters (each its own piece).
    assert_eq!(lines("一二三\u{2060}四", 40.0), ["一二", "三\u{2060}四"]);
}

/// A word whose style changes inside it (a highlighted "re" in "rebounded")
/// is several pieces; the line never breaks between them, as it does not
/// inside the word in one style. Where a text is cut for a break anyway
/// (beside a CJK character, after a hyphen) it still may.
#[test]
fn a_style_change_inside_a_word_is_no_break_opportunity() {
    let a = |s: &str| Atom(s.to_owned(), Piece::Text);
    let space = || Atom(" ".to_owned(), Piece::Space);
    assert!(!breaks_between(&a("re"), &a("bounded")));
    assert!(!breaks_between(&a("foo"), &a("-bar")));
    assert!(!breaks_between(&a("v2."), &a("1")));
    assert!(breaks_between(&a("foo-"), &a("bar")));
    assert!(breaks_between(&a("abc"), &a("中")));
    assert!(breaks_between(&a("中"), &a("abc")));
    assert!(breaks_between(&a("中"), &a("文")));
    // "the rebounded" with "re" highlighted: the word moves to the next
    // line whole instead of leaving "re" at the end of the first.
    let runs = [a("the"), space(), a("re"), a("bounded")];
    let filled: Vec<_> = fill(&runs, Some(60.0))
        .iter()
        .map(|l| (l.start, l.end))
        .collect();
    assert_eq!(filled, [(0, 2), (2, 4)]);
    // A style change at a space breaks there as before.
    let runs = [a("the"), space(), a("rebounded"), space(), a("words")];
    let filled: Vec<_> = fill(&runs, Some(130.0))
        .iter()
        .map(|l| (l.start, l.end))
        .collect();
    assert_eq!(filled, [(0, 4), (4, 5)]);
    // CJK characters still break one by one.
    assert_eq!(lines("一二三四五", 30.0), ["一二三", "四五"]);
    // A word that fits a line but not the indented first one overflows it
    // whole, as in one style, rather than breaking where its style changes.
    let runs = [a("re"), a("bounded")];
    let filled: Vec<_> = fill_from(&runs, Some(100.0), 20.0, 0, |_| false)
        .lines
        .iter()
        .map(|l| (l.start, l.end))
        .collect();
    assert_eq!(filled, [(0, 2)]);
}

/// A character of a word wider than a line.
struct Split(&'static str);

impl Item for Split {
    fn piece(&self) -> Piece {
        Piece::Text
    }
    fn width(&self) -> f32 {
        10.0
    }
    fn text(&self) -> &str {
        self.0
    }
    fn in_wide_word(&self) -> bool {
        true
    }
}

/// A word is wider than a line as a whole, its style changes included, and
/// is then cut into characters the line may break between (except around
/// punctuation and glue).
#[test]
fn a_word_cut_by_style_changes_is_as_wide_as_all_its_pieces() {
    let a = |s: &str| Atom(s.to_owned(), Piece::Text);
    let space = || Atom(" ".to_owned(), Piece::Space);
    let runs = [
        a("the"),
        space(),
        a("re"),
        a("bounded"),
        space(),
        a("中"),
        a("文"),
    ];
    let wide = |max| -> Vec<_> {
        wide_words(&runs, max)
            .iter()
            .map(|r| (r.start, r.end))
            .collect()
    };
    assert_eq!(wide(80.0), [(2, 4)]);
    assert!(wide(90.0).is_empty());
    assert_eq!(wide(15.0), [(0, 1), (2, 4)]);
    assert!(breaks_between(&Split("r"), &Split("e")));
    assert!(breaks_between(&a("the"), &Split("r")));
    assert!(!breaks_between(&Split("a"), &Split(".")));
    assert!(!breaks_between(&Split("("), &Split("a")));
    assert!(!breaks_between(&Split("a"), &Split("\u{a0}")));
}

/// A piece with its own width and wide-word mark, for padding glued to a
/// word split into characters.
struct Weighted(&'static str, Piece, f32, bool);

impl Item for Weighted {
    fn piece(&self) -> Piece {
        self.1
    }
    fn width(&self) -> f32 {
        self.2
    }
    fn text(&self) -> &str {
        self.0
    }
    fn in_wide_word(&self) -> bool {
        self.3
    }
}

/// Padding glued to a word counts in the width that decides whether the
/// word is wider than a line; only its text pieces are split, never the
/// attachment.
#[test]
fn glued_padding_counts_toward_a_wide_word() {
    let padding = || Weighted("", Piece::Object, 16.0, false);
    let items = [
        padding(),
        Weighted("\u{2060}foo\u{2060}", Piece::Text, 24.0, false),
        padding(),
    ];
    // The word fits in 40 on its own; with its two pieces of padding it
    // does not, so its text is the wide word.
    assert_eq!(wide_words(&items, 40.0), vec![1..2]);
}

/// Once such a word is split, the fallback that cuts where punctuation
/// rules hold a line together still never cuts across the padding's
/// attachment or its word joiner: no empty first or last line of padding.
#[test]
fn split_padding_never_breaks_away_from_its_word() {
    let padding = || Weighted("", Piece::Object, 16.0, false);
    let glue = || Weighted("\u{2060}", Piece::Text, 0.0, true);
    let letter = |c| Weighted(c, Piece::Text, 10.0, true);
    let items = [
        padding(),
        glue(),
        letter("f"),
        letter("o"),
        letter("o"),
        glue(),
        padding(),
    ];
    let lines: Vec<_> = fill(&items, Some(20.0))
        .iter()
        .map(|line| (line.start, line.end))
        .collect();
    assert_eq!(lines, [(0, 3), (3, 4), (4, 7)]);
}
