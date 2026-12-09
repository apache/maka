//! The numeric numbering systems of CLDR 49 (`numberingSystems.xml`): the
//! digits a locale tag's `-u-nu-` extension asks for (`fa-u-nu-latn`,
//! `en-US-u-nu-arab`), whatever the language. The algorithmic ones
//! (`roman`, `jpan`) spell numbers by rules and have no digits here: a tag
//! asking for one is written as if it had not, as browsers do.

/// CLDR's 78 numeric numbering systems by name, each with the first of
/// its ten digits: the nine others are the code points that follow
/// (`arabext`: U+06F0…U+06F9), but `hanidec`'s ([`HANIDEC`]).
const SYSTEMS: [(&str, char); 78] = [
    ("adlm", '\u{1e950}'),
    ("ahom", '\u{11730}'),
    ("arab", '\u{660}'),
    ("arabext", '\u{6f0}'),
    ("bali", '\u{1b50}'),
    ("beng", '\u{9e6}'),
    ("bhks", '\u{11c50}'),
    ("brah", '\u{11066}'),
    ("cakm", '\u{11136}'),
    ("cham", '\u{aa50}'),
    ("deva", '\u{966}'),
    ("diak", '\u{11950}'),
    ("fullwide", '\u{ff10}'),
    ("gara", '\u{10d40}'),
    ("gong", '\u{11da0}'),
    ("gonm", '\u{11d50}'),
    ("gujr", '\u{ae6}'),
    ("gukh", '\u{16130}'),
    ("guru", '\u{a66}'),
    ("hanidec", '\u{3007}'), // 〇一二三四五六七八九
    ("hmng", '\u{16b50}'),
    ("hmnp", '\u{1e140}'),
    ("java", '\u{a9d0}'),
    ("kali", '\u{a900}'),
    ("kawi", '\u{11f50}'),
    ("khmr", '\u{17e0}'),
    ("knda", '\u{ce6}'),
    ("krai", '\u{16d70}'),
    ("lana", '\u{1a80}'),
    ("lanatham", '\u{1a90}'),
    ("laoo", '\u{ed0}'),
    ("latn", '\u{30}'),
    ("lepc", '\u{1c40}'),
    ("limb", '\u{1946}'),
    ("mathbold", '\u{1d7ce}'),
    ("mathdbl", '\u{1d7d8}'),
    ("mathmono", '\u{1d7f6}'),
    ("mathsanb", '\u{1d7ec}'),
    ("mathsans", '\u{1d7e2}'),
    ("mlym", '\u{d66}'),
    ("modi", '\u{11650}'),
    ("mong", '\u{1810}'),
    ("mroo", '\u{16a60}'),
    ("mtei", '\u{abf0}'),
    ("mymr", '\u{1040}'),
    ("mymrepka", '\u{116da}'),
    ("mymrpao", '\u{116d0}'),
    ("mymrshan", '\u{1090}'),
    ("mymrtlng", '\u{a9f0}'),
    ("nagm", '\u{1e4f0}'),
    ("newa", '\u{11450}'),
    ("nkoo", '\u{7c0}'),
    ("olck", '\u{1c50}'),
    ("onao", '\u{1e5f1}'),
    ("orya", '\u{b66}'),
    ("osma", '\u{104a0}'),
    ("outlined", '\u{1ccf0}'),
    ("rohg", '\u{10d30}'),
    ("saur", '\u{a8d0}'),
    ("segment", '\u{1fbf0}'),
    ("shrd", '\u{111d0}'),
    ("sind", '\u{112f0}'),
    ("sinh", '\u{de6}'),
    ("sora", '\u{110f0}'),
    ("sund", '\u{1bb0}'),
    ("sunu", '\u{11bf0}'),
    ("takr", '\u{116c0}'),
    ("talu", '\u{19d0}'),
    ("tamldec", '\u{be6}'),
    ("telu", '\u{c66}'),
    ("thai", '\u{e50}'),
    ("tibt", '\u{f20}'),
    ("tirh", '\u{114d0}'),
    ("tnsa", '\u{16ac0}'),
    ("tols", '\u{11de0}'),
    ("vaii", '\u{a620}'),
    ("wara", '\u{118e0}'),
    ("wcho", '\u{1e2f0}'),
];

/// `hanidec`'s digits: `〇` then `一` to `九`, no run of code points.
const HANIDEC: [char; 10] = [
    '\u{3007}', '\u{4e00}', '\u{4e8c}', '\u{4e09}', '\u{56db}', '\u{4e94}', '\u{516d}', '\u{4e03}',
    '\u{516b}', '\u{4e5d}',
];

/// A numbering system: its name as CLDR writes it (`latn`, as
/// `resolvedOptions()` reports it) and its ten digits.
pub(crate) type System = (&'static str, [char; 10]);

/// The numbering system `name` is (`fa-u-nu-LATN`, in any case). `None`
/// for an algorithmic system, one CLDR does not have, or an empty name.
pub(crate) fn system(name: &str) -> Option<System> {
    let &(name, first) = SYSTEMS
        .iter()
        .find(|(system, _)| system.eq_ignore_ascii_case(name))?;
    let digits = if name == "hanidec" {
        HANIDEC
    } else {
        std::array::from_fn(|d| {
            char::from_u32(u32::from(first) + d as u32).expect("ten digits in a run")
        })
    };
    Some((name, digits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_numeric_system_has_ten_digits_under_any_case() {
        assert_eq!(SYSTEMS.len(), 78);
        for (name, _) in SYSTEMS {
            let (found, digits) = system(&name.to_ascii_uppercase()).expect(name);
            assert_eq!(found, name);
            let different: std::collections::BTreeSet<char> = digits.into_iter().collect();
            assert_eq!(different.len(), 10, "{name}");
        }
    }

    #[test]
    fn digits_are_cldr_49_as_node_26_writes_them() {
        assert_eq!(
            system("latn").unwrap().1,
            ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9']
        );
        assert_eq!(
            system("arabext").unwrap().1,
            [
                '\u{6f0}', '\u{6f1}', '\u{6f2}', '\u{6f3}', '\u{6f4}', '\u{6f5}', '\u{6f6}',
                '\u{6f7}', '\u{6f8}', '\u{6f9}'
            ]
        );
        // A run outside the basic plane.
        assert_eq!(
            system("adlm").unwrap().1,
            [
                '\u{1e950}',
                '\u{1e951}',
                '\u{1e952}',
                '\u{1e953}',
                '\u{1e954}',
                '\u{1e955}',
                '\u{1e956}',
                '\u{1e957}',
                '\u{1e958}',
                '\u{1e959}'
            ]
        );
        assert_eq!(system("fullwide").unwrap().1[0], '\u{ff10}');
        // `〇` then `一` to `九`.
        assert_eq!(system("hanidec").unwrap().1, HANIDEC);
        // Algorithmic systems, unknown names and an empty one write nothing.
        for name in ["roman", "jpan", "ethi", "hans", "bogus", ""] {
            assert!(system(name).is_none(), "{name}");
        }
    }
}
