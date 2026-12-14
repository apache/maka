//! The plural category a language puts a number in, which picks the form
//! of a relative time pattern ("in 1 hour", "in 2 hours") and of a unit
//! ("1 Stunde", "2 Stunden"). Only the categories the shipped languages
//! need are selected (`one`, `other`, and `few` / `many` for Russian and
//! Polish), from the CLDR cardinal rules, so `Intl.PluralRules` stays out
//! of the runtime.

use serde::Deserialize;

/// The plural categories the shipped languages' patterns use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Category {
    One,
    Few,
    Many,
    Other,
}

/// A number as CLDR's plural rules read it, as it is written: `i`, its
/// integer digits; `v`, how many fraction digits are shown (`1.0`: 1);
/// whether those digits are all zero (`n = 1` holds for `1.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Operands {
    pub(crate) i: u64,
    pub(crate) v: usize,
    pub(crate) zero_fraction: bool,
}

impl Operands {
    /// `value` as its shortest digits write it (`1.5`, `2`).
    pub(crate) fn of_f64(value: f64) -> Self {
        let value = value.abs();
        let fraction = value.fract() != 0.0;
        Operands {
            i: value.trunc() as u64,
            v: usize::from(fraction),
            zero_fraction: !fraction,
        }
    }
}

/// A pattern by plural category. A language without a category's own
/// pattern uses its `other` one.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Forms {
    #[serde(default)]
    pub(crate) one: Option<String>,
    #[serde(default)]
    pub(crate) few: Option<String>,
    #[serde(default)]
    pub(crate) many: Option<String>,
    pub(crate) other: String,
}

impl Forms {
    pub(crate) fn get(&self, category: Category) -> &str {
        match category {
            Category::One => self.one.as_deref().unwrap_or(&self.other),
            Category::Few => self.few.as_deref().unwrap_or(&self.other),
            Category::Many => self.many.as_deref().unwrap_or(&self.other),
            Category::Other => &self.other,
        }
    }
}

/// The category of `n` in `tag`'s language: the CLDR cardinal rules of
/// the shipped languages. European Portuguese (`pt-PT`) counts as English
/// does, Brazilian (`pt`) as French.
pub(crate) fn category(tag: &str, n: Operands) -> Category {
    let mut subtags = tag.split(['-', '_']);
    let language = subtags.next().unwrap_or("en");
    let portugal = language == "pt" && subtags.any(|s| s.eq_ignore_ascii_case("PT"));
    let Operands {
        i,
        v,
        zero_fraction,
    } = n;
    let exactly_one = i == 1 && zero_fraction;
    match language {
        // One ends in 1 but not 11; few ends in 2 to 4 but not 12 to 14;
        // a fraction is other.
        "ru" | "pl" => {
            let (ten, hundred) = (i % 10, i % 100);
            if v != 0 {
                Category::Other
            } else if language == "ru" && ten == 1 && hundred != 11 || language == "pl" && i == 1 {
                // Polish has one only for exactly 1.
                Category::One
            } else if (2..=4).contains(&ten) && !(12..=14).contains(&hundred) {
                Category::Few
            } else {
                Category::Many
            }
        }
        // `i = 0,1`: 0 and 1, fractions included (`1,5 heure`).
        "fr" | "pt" if !portugal => {
            if i <= 1 {
                Category::One
            } else {
                Category::Other
            }
        }
        // `i = 0 or n = 1`.
        "fa" | "hi" => {
            if i == 0 || exactly_one {
                Category::One
            } else {
                Category::Other
            }
        }
        // `n = 1`: `1,0 hora` too.
        "es" | "tr" => {
            if exactly_one {
                Category::One
            } else {
                Category::Other
            }
        }
        // These have one form for every number.
        "id" | "ja" | "ko" | "th" | "vi" | "zh" => Category::Other,
        // `i = 1 and v = 0`: `1.0 hours`.
        _ => {
            if i == 1 && v == 0 {
                Category::One
            } else {
                Category::Other
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(i: u64, v: usize) -> Operands {
        Operands {
            i,
            v,
            zero_fraction: true,
        }
    }

    /// As `Intl.PluralRules` selects (Chrome, CLDR 49).
    #[test]
    fn categories_follow_cldr() {
        use Category::*;
        let cases: &[(&str, Operands, Category)] = &[
            ("en", of(1, 0), One),
            ("en", of(1, 1), Other),
            ("en", of(0, 0), Other),
            ("de", of(2, 0), Other),
            ("es", of(1, 1), One),
            ("tr", of(1, 0), One),
            ("fr", of(0, 0), One),
            ("fr", Operands::of_f64(1.5), One),
            ("pt", of(0, 0), One),
            ("pt-PT", of(0, 0), Other),
            ("pt-PT", of(1, 0), One),
            ("hi", of(0, 0), One),
            ("hi", of(1, 1), One),
            ("hi", Operands::of_f64(1.5), Other),
            ("ru", of(1, 0), One),
            ("ru", of(21, 0), One),
            ("ru", of(11, 0), Many),
            ("ru", of(3, 0), Few),
            ("ru", of(12, 0), Many),
            ("ru", of(5, 0), Many),
            ("ru", Operands::of_f64(1.5), Other),
            ("pl", of(1, 0), One),
            ("pl", of(21, 0), Many),
            ("pl", of(22, 0), Few),
            ("ja", of(1, 0), Other),
            ("zh-TW", of(1, 0), Other),
        ];
        for &(tag, n, want) in cases {
            assert_eq!(category(tag, n), want, "{tag} {n:?}");
        }
    }
}
