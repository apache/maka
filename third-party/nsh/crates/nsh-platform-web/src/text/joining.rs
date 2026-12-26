//! Unicode cursive joining across styled run boundaries (Unicode Standard
//! Section 9.2, `ArabicShaping.txt` / `DerivedJoiningType.txt`). It depends
//! on nothing of the browser, so its tests run on the host (`tests/text`).
//!
//! Styled spans become independent absolutely positioned DOM runs, which the
//! browser shapes in isolation. When a span boundary splits two characters
//! that cursively join across it, each side records an edge bit ([`JOIN_START`],
//! [`JOIN_END`]) so measurement, cluster boxes and DOM rendering attach a
//! synthetic U+200D (ZERO WIDTH JOINER) without polluting logical text.

use std::ops::Range;

/// The run joins cursively with what precedes it (`"\u{200d}"` before).
pub(crate) const JOIN_START: u8 = 1;

/// The run joins cursively with what follows it (`"\u{200d}"` after).
pub(crate) const JOIN_END: u8 = 2;

/// Unicode `Joining_Type` (Section 9.2, Table 9-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoiningType {
    /// `D`: joins on both sides.
    Dual,
    /// `L`: joins to a following character (left in RTL; downward in vertical).
    Left,
    /// `R`: joins to a preceding character only (e.g. Arabic alef, dal, reh, waw).
    Right,
    /// `C`: causes joining on both sides without changing shape itself (ZWJ, tatweel, nirugu).
    Causing,
    /// `T`: combining marks and format controls skipped when resolving joining neighbors.
    Transparent,
    /// `U`: does not join and blocks joining across it (spaces, ZWNJ, isolates, attachments, Latin/CJK).
    NonJoining,
}

impl JoiningType {
    /// Whether a preceding character of this type can join forward to a following character.
    #[inline]
    pub(crate) fn joins_next(self) -> bool {
        matches!(self, Self::Dual | Self::Left | Self::Causing)
    }

    /// Whether a following character of this type can join backward to a preceding character.
    #[inline]
    pub(crate) fn joins_prev(self) -> bool {
        matches!(self, Self::Dual | Self::Right | Self::Causing)
    }
}

/// Sorted inclusive Unicode 17.0 code point ranges with `Joining_Type = T`
/// (`General_Category` `Mn`, `Me`, or `Cf`, excluding Table 9-3 `U`/`C` format
/// characters, plus `U+1E94B` ADLAM NASALIZATION MARK) for scalars `>= U+0300`.
const TRANSPARENT: &[(u32, u32)] = &[
    (0x0300, 0x036F),
    (0x0483, 0x0489),
    (0x0591, 0x05BD),
    (0x05BF, 0x05BF),
    (0x05C1, 0x05C2),
    (0x05C4, 0x05C5),
    (0x05C7, 0x05C7),
    (0x0610, 0x061A),
    (0x061C, 0x061C),
    (0x064B, 0x065F),
    (0x0670, 0x0670),
    (0x06D6, 0x06DC),
    (0x06DF, 0x06E4),
    (0x06E7, 0x06E8),
    (0x06EA, 0x06ED),
    (0x070F, 0x070F),
    (0x0711, 0x0711),
    (0x0730, 0x074A),
    (0x07A6, 0x07B0),
    (0x07EB, 0x07F3),
    (0x07FD, 0x07FD),
    (0x0816, 0x0819),
    (0x081B, 0x0823),
    (0x0825, 0x0827),
    (0x0829, 0x082D),
    (0x0859, 0x085B),
    (0x0897, 0x089F),
    (0x08CA, 0x08E1),
    (0x08E3, 0x0902),
    (0x093A, 0x093A),
    (0x093C, 0x093C),
    (0x0941, 0x0948),
    (0x094D, 0x094D),
    (0x0951, 0x0957),
    (0x0962, 0x0963),
    (0x0981, 0x0981),
    (0x09BC, 0x09BC),
    (0x09C1, 0x09C4),
    (0x09CD, 0x09CD),
    (0x09E2, 0x09E3),
    (0x09FE, 0x09FE),
    (0x0A01, 0x0A02),
    (0x0A3C, 0x0A3C),
    (0x0A41, 0x0A42),
    (0x0A47, 0x0A48),
    (0x0A4B, 0x0A4D),
    (0x0A51, 0x0A51),
    (0x0A70, 0x0A71),
    (0x0A75, 0x0A75),
    (0x0A81, 0x0A82),
    (0x0ABC, 0x0ABC),
    (0x0AC1, 0x0AC5),
    (0x0AC7, 0x0AC8),
    (0x0ACD, 0x0ACD),
    (0x0AE2, 0x0AE3),
    (0x0AFA, 0x0AFF),
    (0x0B01, 0x0B01),
    (0x0B3C, 0x0B3C),
    (0x0B3F, 0x0B3F),
    (0x0B41, 0x0B44),
    (0x0B4D, 0x0B4D),
    (0x0B55, 0x0B56),
    (0x0B62, 0x0B63),
    (0x0B82, 0x0B82),
    (0x0BC0, 0x0BC0),
    (0x0BCD, 0x0BCD),
    (0x0C00, 0x0C00),
    (0x0C04, 0x0C04),
    (0x0C3C, 0x0C3C),
    (0x0C3E, 0x0C40),
    (0x0C46, 0x0C48),
    (0x0C4A, 0x0C4D),
    (0x0C55, 0x0C56),
    (0x0C62, 0x0C63),
    (0x0C81, 0x0C81),
    (0x0CBC, 0x0CBC),
    (0x0CBF, 0x0CBF),
    (0x0CC6, 0x0CC6),
    (0x0CCC, 0x0CCD),
    (0x0CE2, 0x0CE3),
    (0x0D00, 0x0D01),
    (0x0D3B, 0x0D3C),
    (0x0D41, 0x0D44),
    (0x0D4D, 0x0D4D),
    (0x0D62, 0x0D63),
    (0x0D81, 0x0D81),
    (0x0DCA, 0x0DCA),
    (0x0DD2, 0x0DD4),
    (0x0DD6, 0x0DD6),
    (0x0E31, 0x0E31),
    (0x0E34, 0x0E3A),
    (0x0E47, 0x0E4E),
    (0x0EB1, 0x0EB1),
    (0x0EB4, 0x0EBC),
    (0x0EC8, 0x0ECE),
    (0x0F18, 0x0F19),
    (0x0F35, 0x0F35),
    (0x0F37, 0x0F37),
    (0x0F39, 0x0F39),
    (0x0F71, 0x0F7E),
    (0x0F80, 0x0F84),
    (0x0F86, 0x0F87),
    (0x0F8D, 0x0F97),
    (0x0F99, 0x0FBC),
    (0x0FC6, 0x0FC6),
    (0x102D, 0x1030),
    (0x1032, 0x1037),
    (0x1039, 0x103A),
    (0x103D, 0x103E),
    (0x1058, 0x1059),
    (0x105E, 0x1060),
    (0x1071, 0x1074),
    (0x1082, 0x1082),
    (0x1085, 0x1086),
    (0x108D, 0x108D),
    (0x109D, 0x109D),
    (0x135D, 0x135F),
    (0x1712, 0x1714),
    (0x1732, 0x1733),
    (0x1752, 0x1753),
    (0x1772, 0x1773),
    (0x17B4, 0x17B5),
    (0x17B7, 0x17BD),
    (0x17C6, 0x17C6),
    (0x17C9, 0x17D3),
    (0x17DD, 0x17DD),
    (0x180B, 0x180D),
    (0x180F, 0x180F),
    (0x1885, 0x1886),
    (0x18A9, 0x18A9),
    (0x1920, 0x1922),
    (0x1927, 0x1928),
    (0x1932, 0x1932),
    (0x1939, 0x193B),
    (0x1A17, 0x1A18),
    (0x1A1B, 0x1A1B),
    (0x1A56, 0x1A56),
    (0x1A58, 0x1A5E),
    (0x1A60, 0x1A60),
    (0x1A62, 0x1A62),
    (0x1A65, 0x1A6C),
    (0x1A73, 0x1A7C),
    (0x1A7F, 0x1A7F),
    (0x1AB0, 0x1ADD),
    (0x1AE0, 0x1AEB),
    (0x1B00, 0x1B03),
    (0x1B34, 0x1B34),
    (0x1B36, 0x1B3A),
    (0x1B3C, 0x1B3C),
    (0x1B42, 0x1B42),
    (0x1B6B, 0x1B73),
    (0x1B80, 0x1B81),
    (0x1BA2, 0x1BA5),
    (0x1BA8, 0x1BA9),
    (0x1BAB, 0x1BAD),
    (0x1BE6, 0x1BE6),
    (0x1BE8, 0x1BE9),
    (0x1BED, 0x1BED),
    (0x1BEF, 0x1BF1),
    (0x1C2C, 0x1C33),
    (0x1C36, 0x1C37),
    (0x1CD0, 0x1CD2),
    (0x1CD4, 0x1CE0),
    (0x1CE2, 0x1CE8),
    (0x1CED, 0x1CED),
    (0x1CF4, 0x1CF4),
    (0x1CF8, 0x1CF9),
    (0x1DC0, 0x1DFF),
    (0x200B, 0x200B),
    (0x200E, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0x206A, 0x206F),
    (0x20D0, 0x20F0),
    (0x2CEF, 0x2CF1),
    (0x2D7F, 0x2D7F),
    (0x2DE0, 0x2DFF),
    (0x302A, 0x302D),
    (0x3099, 0x309A),
    (0xA66F, 0xA672),
    (0xA674, 0xA67D),
    (0xA69E, 0xA69F),
    (0xA6F0, 0xA6F1),
    (0xA802, 0xA802),
    (0xA806, 0xA806),
    (0xA80B, 0xA80B),
    (0xA825, 0xA826),
    (0xA82C, 0xA82C),
    (0xA8C4, 0xA8C5),
    (0xA8E0, 0xA8F1),
    (0xA8FF, 0xA8FF),
    (0xA926, 0xA92D),
    (0xA947, 0xA951),
    (0xA980, 0xA982),
    (0xA9B3, 0xA9B3),
    (0xA9B6, 0xA9B9),
    (0xA9BC, 0xA9BD),
    (0xA9E5, 0xA9E5),
    (0xAA29, 0xAA2E),
    (0xAA31, 0xAA32),
    (0xAA35, 0xAA36),
    (0xAA43, 0xAA43),
    (0xAA4C, 0xAA4C),
    (0xAA7C, 0xAA7C),
    (0xAAB0, 0xAAB0),
    (0xAAB2, 0xAAB4),
    (0xAAB7, 0xAAB8),
    (0xAABE, 0xAABF),
    (0xAAC1, 0xAAC1),
    (0xAAEC, 0xAAED),
    (0xAAF6, 0xAAF6),
    (0xABE5, 0xABE5),
    (0xABE8, 0xABE8),
    (0xABED, 0xABED),
    (0xFB1E, 0xFB1E),
    (0xFE00, 0xFE0F),
    (0xFE20, 0xFE2F),
    (0xFEFF, 0xFEFF),
    (0x101FD, 0x101FD),
    (0x102E0, 0x102E0),
    (0x10376, 0x1037A),
    (0x10A01, 0x10A03),
    (0x10A05, 0x10A06),
    (0x10A0C, 0x10A0F),
    (0x10A38, 0x10A3A),
    (0x10A3F, 0x10A3F),
    (0x10AE5, 0x10AE6),
    (0x10D24, 0x10D27),
    (0x10D69, 0x10D6D),
    (0x10EAB, 0x10EAC),
    (0x10EFA, 0x10EFF),
    (0x10F46, 0x10F50),
    (0x10F82, 0x10F85),
    (0x11001, 0x11001),
    (0x11038, 0x11046),
    (0x11070, 0x11070),
    (0x11073, 0x11074),
    (0x1107F, 0x11081),
    (0x110B3, 0x110B6),
    (0x110B9, 0x110BA),
    (0x110C2, 0x110C2),
    (0x11100, 0x11102),
    (0x11127, 0x1112B),
    (0x1112D, 0x11134),
    (0x11173, 0x11173),
    (0x11180, 0x11181),
    (0x111B6, 0x111BE),
    (0x111C9, 0x111CC),
    (0x111CF, 0x111CF),
    (0x1122F, 0x11231),
    (0x11234, 0x11234),
    (0x11236, 0x11237),
    (0x1123E, 0x1123E),
    (0x11241, 0x11241),
    (0x112DF, 0x112DF),
    (0x112E3, 0x112EA),
    (0x11300, 0x11301),
    (0x1133B, 0x1133C),
    (0x11340, 0x11340),
    (0x11366, 0x1136C),
    (0x11370, 0x11374),
    (0x113BB, 0x113C0),
    (0x113CE, 0x113CE),
    (0x113D0, 0x113D0),
    (0x113D2, 0x113D2),
    (0x113E1, 0x113E2),
    (0x11438, 0x1143F),
    (0x11442, 0x11444),
    (0x11446, 0x11446),
    (0x1145E, 0x1145E),
    (0x114B3, 0x114B8),
    (0x114BA, 0x114BA),
    (0x114BF, 0x114C0),
    (0x114C2, 0x114C3),
    (0x115B2, 0x115B5),
    (0x115BC, 0x115BD),
    (0x115BF, 0x115C0),
    (0x115DC, 0x115DD),
    (0x11633, 0x1163A),
    (0x1163D, 0x1163D),
    (0x1163F, 0x11640),
    (0x116AB, 0x116AB),
    (0x116AD, 0x116AD),
    (0x116B0, 0x116B5),
    (0x116B7, 0x116B7),
    (0x1171D, 0x1171D),
    (0x1171F, 0x1171F),
    (0x11722, 0x11725),
    (0x11727, 0x1172B),
    (0x1182F, 0x11837),
    (0x11839, 0x1183A),
    (0x1193B, 0x1193C),
    (0x1193E, 0x1193E),
    (0x11943, 0x11943),
    (0x119D4, 0x119D7),
    (0x119DA, 0x119DB),
    (0x119E0, 0x119E0),
    (0x11A01, 0x11A0A),
    (0x11A33, 0x11A38),
    (0x11A3B, 0x11A3E),
    (0x11A47, 0x11A47),
    (0x11A51, 0x11A56),
    (0x11A59, 0x11A5B),
    (0x11A8A, 0x11A96),
    (0x11A98, 0x11A99),
    (0x11B60, 0x11B60),
    (0x11B62, 0x11B64),
    (0x11B66, 0x11B66),
    (0x11C30, 0x11C36),
    (0x11C38, 0x11C3D),
    (0x11C3F, 0x11C3F),
    (0x11C92, 0x11CA7),
    (0x11CAA, 0x11CB0),
    (0x11CB2, 0x11CB3),
    (0x11CB5, 0x11CB6),
    (0x11D31, 0x11D36),
    (0x11D3A, 0x11D3A),
    (0x11D3C, 0x11D3D),
    (0x11D3F, 0x11D45),
    (0x11D47, 0x11D47),
    (0x11D90, 0x11D91),
    (0x11D95, 0x11D95),
    (0x11D97, 0x11D97),
    (0x11EF3, 0x11EF4),
    (0x11F00, 0x11F01),
    (0x11F36, 0x11F3A),
    (0x11F40, 0x11F40),
    (0x11F42, 0x11F42),
    (0x11F5A, 0x11F5A),
    (0x13440, 0x13440),
    (0x13447, 0x13455),
    (0x1611E, 0x16129),
    (0x1612D, 0x1612F),
    (0x16AF0, 0x16AF4),
    (0x16B30, 0x16B36),
    (0x16F4F, 0x16F4F),
    (0x16F8F, 0x16F92),
    (0x16FE4, 0x16FE4),
    (0x1BC9D, 0x1BC9E),
    (0x1BCA0, 0x1BCA3),
    (0x1CF00, 0x1CF2D),
    (0x1CF30, 0x1CF46),
    (0x1D167, 0x1D169),
    (0x1D173, 0x1D182),
    (0x1D185, 0x1D18B),
    (0x1D1AA, 0x1D1AD),
    (0x1D242, 0x1D244),
    (0x1DA00, 0x1DA36),
    (0x1DA3B, 0x1DA6C),
    (0x1DA75, 0x1DA75),
    (0x1DA84, 0x1DA84),
    (0x1DA9B, 0x1DA9F),
    (0x1DAA1, 0x1DAAF),
    (0x1E000, 0x1E006),
    (0x1E008, 0x1E018),
    (0x1E01B, 0x1E021),
    (0x1E023, 0x1E024),
    (0x1E026, 0x1E02A),
    (0x1E08F, 0x1E08F),
    (0x1E130, 0x1E136),
    (0x1E2AE, 0x1E2AE),
    (0x1E2EC, 0x1E2EF),
    (0x1E4EC, 0x1E4EF),
    (0x1E5EE, 0x1E5EF),
    (0x1E6E3, 0x1E6E3),
    (0x1E6E6, 0x1E6E6),
    (0x1E6EE, 0x1E6EF),
    (0x1E6F5, 0x1E6F5),
    (0x1E8D0, 0x1E8D6),
    (0x1E944, 0x1E94B),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
    (0xE0100, 0xE01EF),
];

#[inline]
fn is_transparent(cp: u32) -> bool {
    TRANSPARENT
        .binary_search_by(|&(lo, hi)| {
            if cp < lo {
                std::cmp::Ordering::Greater
            } else if cp > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Fast non-joining check for BMP UTF-16 code units, excluding surrogates
/// (`0xD800..=0xDFFF`), CJK/Kana/Hangul transparent marks (`0x302A..=0x302D`,
/// `0x3099..=0x309A`), `0xA66F..=0xA872`, `0xFB1E`, and `0xFE00..=0xFEFF`.
#[inline]
fn is_fast_non_joining_u16(u: u16) -> bool {
    u < 0x00AD
        || matches!(
            u,
            0x3040..=0x3098
                | 0x30A0..=0xA66E
                | 0xAC00..=0xD7FF
                | 0xE000..=0xFB1D
                | 0xFF00..=0xFFFF
        )
}

/// The Unicode cursive [`JoiningType`] of `c`.
pub(crate) fn joining_type(c: char) -> JoiningType {
    let cp = c as u32;
    if cp < 0x0300 {
        return if cp == 0x00AD {
            JoiningType::Transparent
        } else {
            JoiningType::NonJoining
        };
    }
    if matches!(
        cp,
        0x3040..=0x3098
            | 0x30A0..=0xA66E
            | 0xAC00..=0xFB1D
            | 0xFF00..=0xFFFF
            | 0x20000..=0x3FFFF
    ) {
        return JoiningType::NonJoining;
    }
    match cp {
        // Join_Causing (C): Arabic tatweel, N'Ko lajanyalan, Mongolian nirugu, ZWJ.
        0x0640 | 0x07FA | 0x180A | 0x200D => JoiningType::Causing,

        // Left_Joining (L): Phags-pa superfixed ra, Manichaean heth/nun, Hanifi Rohingya a.
        0xA872 | 0x10ACD | 0x10AD7 | 0x10D00 => JoiningType::Left,

        // Right_Joining (R):
        // Arabic (U+0600..=U+06FF)
        0x0622..=0x0625
        | 0x0627
        | 0x0629
        | 0x062F..=0x0632
        | 0x0648
        | 0x0671..=0x0673
        | 0x0675..=0x0677
        | 0x0688..=0x0699
        | 0x06C0
        | 0x06C3..=0x06CB
        | 0x06CD
        | 0x06CF
        | 0x06D2..=0x06D3
        | 0x06D5
        | 0x06EE..=0x06EF
        // Syriac (U+0700..=U+074F) & Syriac Supplement (U+0860..=U+086F)
        | 0x0710
        | 0x0715..=0x0719
        | 0x071E
        | 0x0728
        | 0x072A
        | 0x072C
        | 0x072F
        | 0x074D
        | 0x0867
        | 0x0869..=0x086A
        // Arabic Supplement (U+0750..=U+077F)
        | 0x0759..=0x075B
        | 0x076B..=0x076C
        | 0x0771
        | 0x0773..=0x0774
        | 0x0778..=0x0779
        // Mandaic (U+0840..=U+085F)
        | 0x0840
        | 0x0846..=0x0847
        | 0x0849
        | 0x0854
        // Arabic Extended-B (U+0870..=U+089F)
        | 0x0870..=0x0882
        | 0x088E
        // Arabic Extended-A (U+08A0..=U+08FF)
        | 0x08AA..=0x08AC
        | 0x08AE
        | 0x08B1..=0x08B2
        | 0x08B9
        // Manichaean (U+10AC0..=U+10AFF)
        | 0x10AC5
        | 0x10AC7
        | 0x10AC9..=0x10ACA
        | 0x10ACE..=0x10AD2
        | 0x10ADD
        | 0x10AE1
        | 0x10AE4
        | 0x10AEF
        // Psalter Pahlavi (U+10B80..=U+10BAF)
        | 0x10B81
        | 0x10B83..=0x10B85
        | 0x10B89
        | 0x10B8C
        | 0x10B8E..=0x10B8F
        | 0x10B91
        | 0x10BA9..=0x10BAC
        // Hanifi Rohingya (U+10D00..=U+10D3F)
        | 0x10D22
        // Arabic Extended-C (U+10EC0..=U+10EFF)
        | 0x10EC2
        // Sogdian (U+10F30..=U+10F6F)
        | 0x10F33
        | 0x10F54
        // Old Uyghur (U+10F70..=U+10FAF)
        | 0x10F74..=0x10F75 => JoiningType::Right,

        // Dual_Joining (D):
        // Arabic (U+0600..=U+06FF)
        0x0620
        | 0x0626
        | 0x0628
        | 0x062A..=0x062E
        | 0x0633..=0x063F
        | 0x0641..=0x0647
        | 0x0649..=0x064A
        | 0x066E..=0x066F
        | 0x0678..=0x0687
        | 0x069A..=0x06BF
        | 0x06C1..=0x06C2
        | 0x06CC
        | 0x06CE
        | 0x06D0..=0x06D1
        | 0x06FA..=0x06FC
        | 0x06FF
        // Syriac (U+0700..=U+074F) & Syriac Supplement (U+0860..=U+086F)
        | 0x0712..=0x0714
        | 0x071A..=0x071D
        | 0x071F..=0x0727
        | 0x0729
        | 0x072B
        | 0x072D..=0x072E
        | 0x074E..=0x074F
        | 0x0860
        | 0x0862..=0x0865
        | 0x0868
        // Arabic Supplement (U+0750..=U+077F)
        | 0x0750..=0x0758
        | 0x075C..=0x076A
        | 0x076D..=0x0770
        | 0x0772
        | 0x0775..=0x0777
        | 0x077A..=0x077F
        // N'Ko (U+07C0..=U+07FF)
        | 0x07CA..=0x07EA
        // Mandaic (U+0840..=U+085F)
        | 0x0841..=0x0845
        | 0x0848
        | 0x084A..=0x0853
        | 0x0855
        // Arabic Extended-B (U+0870..=U+089F)
        | 0x0883..=0x0886
        | 0x0889..=0x088D
        | 0x088F
        // Arabic Extended-A (U+08A0..=U+08FF)
        | 0x08A0..=0x08A9
        | 0x08AF..=0x08B0
        | 0x08B3..=0x08B8
        | 0x08BA..=0x08C8
        // Mongolian (U+1800..=U+18AF)
        | 0x1807
        | 0x1820..=0x1878
        | 0x1887..=0x18A8
        | 0x18AA
        // Phags-pa (U+A840..=U+A87F)
        | 0xA840..=0xA871
        // Manichaean (U+10AC0..=U+10AFF)
        | 0x10AC0..=0x10AC4
        | 0x10AD3..=0x10AD6
        | 0x10AD8..=0x10ADC
        | 0x10ADE..=0x10AE0
        | 0x10AEB..=0x10AEE
        // Psalter Pahlavi (U+10B80..=U+10BAF)
        | 0x10B80
        | 0x10B82
        | 0x10B86..=0x10B88
        | 0x10B8A..=0x10B8B
        | 0x10B8D
        | 0x10B90
        | 0x10BAD..=0x10BAE
        // Hanifi Rohingya (U+10D00..=U+10D3F)
        | 0x10D01..=0x10D21
        | 0x10D23
        // Arabic Extended-C (U+10EC0..=U+10EFF)
        | 0x10EC3..=0x10EC4
        | 0x10EC6..=0x10EC7
        // Sogdian (U+10F30..=U+10F6F)
        | 0x10F30..=0x10F32
        | 0x10F34..=0x10F44
        | 0x10F51..=0x10F53
        // Old Uyghur (U+10F70..=U+10FAF)
        | 0x10F70..=0x10F73
        | 0x10F76..=0x10F81
        // Adlam (U+1E900..=U+1E95F)
        | 0x1E900..=0x1E943 => JoiningType::Dual,

        _ if is_transparent(cp) => JoiningType::Transparent,
        _ => JoiningType::NonJoining,
    }
}

/// Decodes the UTF-16 scalar immediately before `at`, returning `(start, char)`.
#[inline]
pub(crate) fn prev_char(units: &[u16], at: usize) -> Option<(usize, char)> {
    if at == 0 {
        return None;
    }
    let u = units[at - 1];
    if (0xDC00..=0xDFFF).contains(&u) && at >= 2 {
        let hi = units[at - 2];
        if (0xD800..=0xDBFF).contains(&hi) {
            let cp = 0x10000 + (((u32::from(hi) - 0xD800) << 10) | (u32::from(u) - 0xDC00));
            if let Some(c) = char::from_u32(cp) {
                return Some((at - 2, c));
            }
        }
    }
    Some((at - 1, char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}')))
}

/// Decodes the UTF-16 scalar starting at `at`, returning `(end, char)`.
#[inline]
pub(crate) fn next_char(units: &[u16], at: usize) -> Option<(usize, char)> {
    let &u = units.get(at)?;
    if (0xD800..=0xDBFF).contains(&u)
        && let Some(&lo) = units.get(at + 1)
        && (0xDC00..=0xDFFF).contains(&lo)
    {
        let cp = 0x10000 + (((u32::from(u) - 0xD800) << 10) | (u32::from(lo) - 0xDC00));
        if let Some(c) = char::from_u32(cp) {
            return Some((at + 2, c));
        }
    }
    Some((at + 1, char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}')))
}

/// Whether the characters on either side of UTF-16 offset `at` in `units`
/// cursively join across `at` after skipping [`JoiningType::Transparent`]
/// characters in both directions.
pub(crate) fn joins_across(units: &[u16], at: usize) -> bool {
    if at == 0
        || at >= units.len()
        || is_fast_non_joining_u16(units[at - 1])
        || is_fast_non_joining_u16(units[at])
    {
        return false;
    }
    let mut back = at;
    let prev = loop {
        let Some((pos, c)) = prev_char(units, back) else {
            return false;
        };
        let jt = joining_type(c);
        if jt != JoiningType::Transparent {
            break jt;
        }
        back = pos;
    };
    if !prev.joins_next() {
        return false;
    }
    let mut fwd = at;
    let next = loop {
        let Some((pos, c)) = next_char(units, fwd) else {
            return false;
        };
        let jt = joining_type(c);
        if jt != JoiningType::Transparent {
            break jt;
        }
        fwd = pos;
    };
    next.joins_prev()
}

/// Edge join mask (`JOIN_START | JOIN_END`) for byte subslice `bytes` of
/// `text`, whose full outer boundaries have join mask `outer_join`.
pub(crate) fn slice_join(text: &str, outer_join: u8, bytes: Range<usize>) -> u8 {
    if bytes.start == 0 && bytes.end == text.len() {
        return outer_join;
    }
    let last_non_transparent = |s: &str| {
        s.chars()
            .rev()
            .map(joining_type)
            .find(|&jt| jt != JoiningType::Transparent)
    };
    let first_non_transparent = |s: &str| {
        s.chars()
            .map(joining_type)
            .find(|&jt| jt != JoiningType::Transparent)
    };
    let start_join = if bytes.start == 0 {
        outer_join & JOIN_START
    } else {
        let prev = last_non_transparent(&text[..bytes.start])
            .map_or((outer_join & JOIN_START) != 0, JoiningType::joins_next);
        let next = first_non_transparent(&text[bytes.start..])
            .map_or((outer_join & JOIN_END) != 0, JoiningType::joins_prev);
        if prev && next { JOIN_START } else { 0 }
    };
    let end_join = if bytes.end == text.len() {
        outer_join & JOIN_END
    } else {
        let prev = last_non_transparent(&text[..bytes.end])
            .map_or((outer_join & JOIN_START) != 0, JoiningType::joins_next);
        let next = first_non_transparent(&text[bytes.end..])
            .map_or((outer_join & JOIN_END) != 0, JoiningType::joins_prev);
        if prev && next { JOIN_END } else { 0 }
    };
    start_join | end_join
}
