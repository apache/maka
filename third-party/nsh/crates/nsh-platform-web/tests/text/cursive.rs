//! Unicode Section 9.2 cursive joining across UTF-16 run boundaries.

use crate::joining::{JOIN_END, JOIN_START, JoiningType, joining_type, joins_across, slice_join};

fn cut(before: &str, after: &str) -> bool {
    let full = format!("{before}{after}");
    let units: Vec<u16> = full.encode_utf16().collect();
    let at = before.encode_utf16().count();
    joins_across(&units, at)
}

#[test]
fn arabic_dual_and_right_joining_boundaries() {
    // `ال|قطار`: lam (D) joins forward to qaf (D).
    assert!(cut("ال", "قطار"));
    // `ا|لقطار`: alef (R) joins backward only, never forward to lam (D).
    assert!(!cut("ا", "لقطار"));
    // `قط|ار`: tah (D) joins forward to alef (R).
    assert!(cut("قط", "ار"));
    // `قطا|ر`: alef (R) does not join forward to reh (R).
    assert!(!cut("قطا", "ر"));
    // Tatweel (U+0640) is Join_Causing (C) on both sides; hamza (U+0621) is U.
    assert_eq!(joining_type('\u{0640}'), JoiningType::Causing);
    assert!(cut("ب", "\u{0640}ت"));
    assert!(cut("ب\u{0640}", "ا"));
    assert_eq!(joining_type('\u{0621}'), JoiningType::NonJoining);
    assert!(!cut("ب", "ءت"));
    assert!(!cut("بء", "ت"));
    // Extended Arabic letters: Farsi/Urdu kaf/gaf/peh (D) vs dal/reh/waw/yeh barree (R).
    assert!(cut("پ", "چ"));
    assert!(cut("گ", "ے"));
    assert!(!cut("ے", "ب"));
    assert!(!cut("ڈ", "ب"));
    assert!(!cut("ژ", "ب"));
}

#[test]
fn transparent_marks_and_join_controls() {
    // Harakat (Mn) on either side of the cut are Transparent (T).
    assert!(cut("ال\u{064E}", "قطار"));
    assert!(cut("ال\u{0651}\u{064E}", "\u{0650}قطار"));
    // ALM (U+061C), LRM/RLM (U+200E/U+200F), word joiner (U+2060), BOM (U+FEFF) are T.
    for mark in ['\u{061C}', '\u{200E}', '\u{200F}', '\u{2060}', '\u{FEFF}'] {
        assert_eq!(joining_type(mark), JoiningType::Transparent, "{mark:?}");
        assert!(cut(&format!("ال{mark}"), "قطار"), "{mark:?}");
    }
    // Persian ZWNJ (`می‌روم`, U+200C) is NonJoining (U) and blocks joining at the cut.
    assert_eq!(joining_type('\u{200C}'), JoiningType::NonJoining);
    assert!(!cut("می\u{200C}", "روم"));
    assert!(!cut("می", "\u{200C}روم"));
    assert!(cut("م", "ی\u{200C}روم"));
    // Explicit ZWJ (U+200D) is Causing (C).
    assert_eq!(joining_type('\u{200D}'), JoiningType::Causing);
    assert!(cut("ل\u{200D}", "ق"));
    // Bidi isolates (U+2066..=U+2069) and subtending Arabic marks (U+0600..=U+0605, U+06DD) are U.
    for blocker in [
        '\u{0600}', '\u{0605}', '\u{06DD}', '\u{0890}', '\u{08E2}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FFF9}', '\u{FFFC}', '\u{FFFD}',
    ] {
        assert_eq!(
            joining_type(blocker),
            JoiningType::NonJoining,
            "{blocker:?}"
        );
        assert!(!cut(&format!("ل{blocker}"), "ق"), "{blocker:?}");
        assert!(!cut("ل", &format!("{blocker}ق")), "{blocker:?}");
    }
}

#[test]
fn attachment_and_padding_spacer_block_joining() {
    // Horizontal padding wraps a span with `[U+FFFC][U+2060]...[U+2060][U+FFFC]`.
    // Scanning past U+2060 (T) hits U+FFFC (U), so adjacent cursive spans never join across padding.
    assert!(!cut("ال\u{FFFC}\u{2060}", "قطار"));
    assert!(!cut("ال", "\u{FFFC}\u{2060}قطار"));
    assert!(!cut("ال\u{2060}\u{FFFC}", "قطار"));
}

#[test]
fn other_unicode_cursive_scripts_and_non_joining_scripts() {
    // Syriac: beth (U+0712, D) + taw (U+072C, R) joins; alaph (U+0710, R) + beth (D) does not.
    assert!(cut("\u{0712}", "\u{072C}"));
    assert!(!cut("\u{0710}", "\u{0712}"));
    // N'Ko: letters (U+07CA..=U+07EA, D) and lajanyalan (U+07FA, C).
    assert!(cut("\u{07DE}", "\u{07CA}"));
    assert!(cut("\u{07DE}\u{07EB}", "\u{07FA}"));
    // Mandaic: hal (U+0840, R) vs ab (U+0841, D).
    assert!(cut("\u{0841}", "\u{0840}"));
    assert!(!cut("\u{0840}", "\u{0841}"));
    // Mongolian: letters (D), nirugu (U+180A, C), FVS1 (U+180B, T), MVS (U+180E, U).
    assert!(cut("\u{182E}", "\u{1823}"));
    assert!(cut("\u{182E}\u{180B}", "\u{1823}"));
    assert!(cut("\u{182E}", "\u{180A}"));
    assert!(!cut("\u{182E}\u{180E}", "\u{1820}"));
    // Phags-pa: superfixed ra (U+A872) is Left_Joining (L): joins forward, not backward.
    assert_eq!(joining_type('\u{A872}'), JoiningType::Left);
    assert!(cut("\u{A872}", "\u{A840}"));
    assert!(!cut("\u{A840}", "\u{A872}"));
    // Hanifi Rohingya (SMP UTF-16 surrogates): U+10D00 is L, U+10D01 is D, U+10D22 is R.
    assert!(cut("\u{10D00}", "\u{10D01}"));
    assert!(!cut("\u{10D01}", "\u{10D00}"));
    assert!(cut("\u{10D01}", "\u{10D22}"));
    assert!(!cut("\u{10D22}", "\u{10D01}"));
    // Manichaean, Psalter Pahlavi, Sogdian, Old Uyghur, Adlam (SMP UTF-16 surrogates).
    assert!(cut("\u{10AC0}", "\u{10AC5}"));
    assert!(!cut("\u{10AC5}", "\u{10AC0}"));
    assert!(cut("\u{10B80}", "\u{10B81}"));
    assert!(!cut("\u{10B81}", "\u{10B80}"));
    assert!(cut("\u{10F30}", "\u{10F33}"));
    assert!(!cut("\u{10F33}", "\u{10F30}"));
    assert!(cut("\u{10F70}", "\u{10F74}"));
    assert!(!cut("\u{10F74}", "\u{10F70}"));
    // Adlam letters (D) and nasalization mark (U+1E94B, T).
    assert!(cut("\u{1E922}", "\u{1E923}"));
    assert!(cut("\u{1E922}\u{1E94B}", "\u{1E923}"));
    // Latin, CJK, digits (ASCII and Arabic-Indic), spaces and string ends never join.
    assert!(!cut("ab", "cd"));
    assert!(!cut("中", "文"));
    assert!(!cut("12", "34"));
    assert!(!cut("\u{0661}", "\u{0662}"));
    assert!(!cut("ال ", "قطار"));
    let units: Vec<u16> = "القطار".encode_utf16().collect();
    assert!(!joins_across(&units, 0));
    assert!(!joins_across(&units, units.len()));
}

#[test]
fn slice_join_tracks_outer_and_internal_edges() {
    let word = "القطار";
    // Each Arabic letter here is 2 UTF-8 bytes: ا(0..2) ل(2..4) ق(4..6) ط(6..8) ا(8..10) ر(10..12).
    assert_eq!(slice_join(word, 0, 0..2), 0);
    assert_eq!(slice_join(word, 0, 2..4), JOIN_END);
    assert_eq!(slice_join(word, 0, 4..6), JOIN_START | JOIN_END);
    assert_eq!(slice_join(word, 0, 6..8), JOIN_START | JOIN_END);
    assert_eq!(slice_join(word, 0, 8..10), JOIN_START);
    assert_eq!(slice_join(word, 0, 10..12), 0);
    // Outer join flags are preserved at slice edges 0 and text.len().
    let piece = "قط";
    assert_eq!(
        slice_join(piece, JOIN_START | JOIN_END, 0..2),
        JOIN_START | JOIN_END
    );
    assert_eq!(slice_join(piece, JOIN_START, 0..2), JOIN_START | JOIN_END);
    assert_eq!(slice_join(piece, JOIN_END, 2..4), JOIN_START | JOIN_END);
}

#[test]
fn cjk_fast_exit_ranges_contain_only_non_joining_scalars() {
    for range in [
        0x3040u32..=0x3098,
        0x30A0..=0xA66E,
        0xAC00..=0xFB1D,
        0xFF00..=0xFFFF,
    ] {
        for cp in range {
            if let Some(c) = char::from_u32(cp) {
                assert_eq!(
                    joining_type(c),
                    JoiningType::NonJoining,
                    "U+{cp:04X} must be NonJoining"
                );
            }
        }
    }
    assert!(!cut("中", "文"));
    assert!(!cut("あ", "い"));
    assert!(!cut("한", "글"));
    assert!(!cut("ال", "中"));
    assert!(!cut("中", "قطار"));
    // Combining marks adjacent to the fast-exit ranges remain Transparent.
    assert!(cut("ال\u{3099}", "قطار"));
    assert!(cut("ال\u{309A}", "قطار"));
}
