/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Arithmetic over read values. A script has it done here, with exact decimal arithmetic, so
//! that no model adds in its head: `{1+2+3}` in a `type` or `say` line is the sum of the values
//! that were read first, second and third.
//!
//! Inside the braces a plain whole number is the number of a read value. A constant is written
//! with a decimal point: `{1*2.0}` doubles the first value. The signs are `+ - * /` and brackets.

/// What stands between a pair of braces in the text of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark<'a> {
    /// `{2}`: the value that was read second.
    Slot(usize),
    /// `{1+2}`: an expression over read values.
    Sum(&'a str),
}

/// Reads a mark from the text that follows an opening brace. Returns it with its length in
/// bytes, the closing brace included. Braces around anything else are plain text.
pub fn mark(after: &str) -> Option<(Mark<'_>, usize)> {
    let close = after.find('}')?;
    let inside = &after[..close];
    if !inside.is_empty() && inside.bytes().all(|b| b.is_ascii_digit()) {
        return Some((Mark::Slot(inside.parse().ok()?), close + 1));
    }
    let signs = |c: char| "+-*/×÷".contains(c);
    let fits = inside
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || signs(c) || "().".contains(c));
    let whole = fits && inside.chars().any(|c| c.is_ascii_digit()) && inside.chars().any(signs);
    whole.then_some((Mark::Sum(inside), close + 1))
}

/// A number as a fraction in lowest terms, with the decimal places it was written with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Number {
    top: i128,
    bottom: i128,
    places: u32,
}

const TOO_LARGE: &str = "the numbers are too large to compute with";

fn gcd(a: i128, b: i128) -> i128 {
    let (mut a, mut b) = (a.abs(), b.abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

impl Number {
    fn new(top: i128, bottom: i128, places: u32) -> Self {
        let by = gcd(top, bottom) * if bottom < 0 { -1 } else { 1 };
        Self {
            top: top / by,
            bottom: bottom / by,
            places,
        }
    }

    fn join(self, other: Self, sign: char) -> Result<Self, String> {
        let large = || TOO_LARGE.to_owned();
        let mul = |a: i128, b: i128| a.checked_mul(b).ok_or_else(large);
        let places = self.places.max(other.places);
        Ok(match sign {
            '+' | '-' => {
                let (left, right) = (mul(self.top, other.bottom)?, mul(other.top, self.bottom)?);
                let top = if sign == '+' {
                    left.checked_add(right)
                } else {
                    left.checked_sub(right)
                }
                .ok_or_else(large)?;
                Self::new(top, mul(self.bottom, other.bottom)?, places)
            }
            '*' => Self::new(
                mul(self.top, other.top)?,
                mul(self.bottom, other.bottom)?,
                0,
            ),
            _ if other.top == 0 => return Err("the expression divides by 0".into()),
            _ => Self::new(
                mul(self.top, other.bottom)?,
                mul(self.bottom, other.top)?,
                0,
            ),
        })
    }

    /// The number in digits: exact when it has a last decimal place, and to 6 places when it has
    /// none, as a third has. A sum of amounts keeps the places of its amounts: 41.20 + 1.30 is 42.50.
    fn written(self) -> String {
        const MOST: u32 = 6;
        let mut needed = 0;
        let mut rest = self.bottom;
        while needed < MOST && rest != 1 {
            needed += 1;
            rest /= gcd(rest, 10);
        }
        let places = needed.max(self.places.min(MOST));
        let scale = 10i128.pow(places);
        // Half away from zero, as a person rounds an amount.
        let scaled = self.top.unsigned_abs() * scale.unsigned_abs();
        let bottom = self.bottom.unsigned_abs();
        let rounded = (scaled + bottom / 2) / bottom;
        let (whole, part) = (
            rounded / scale.unsigned_abs(),
            rounded % scale.unsigned_abs(),
        );
        let sign = if self.top < 0 && rounded != 0 {
            "-"
        } else {
            ""
        };
        match places {
            0 => format!("{sign}{whole}"),
            _ => format!("{sign}{whole}.{part:0width$}", width = places as usize),
        }
    }
}

/// The number that a text is: digits with an optional decimal part, in groups of three or not.
fn digits(text: &str) -> Option<Number> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let grouped = whole.contains(',');
    if grouped
        && !whole.split(',').enumerate().all(|(at, group)| {
            if at == 0 {
                (1..=3).contains(&group.len())
            } else {
                group.len() == 3
            }
        })
    {
        return None;
    }
    let all: String = whole
        .chars()
        .filter(|c| *c != ',')
        .chain(part.chars())
        .collect();
    if all.is_empty()
        || whole.is_empty()
        || !all.bytes().all(|b| b.is_ascii_digit())
        || text.ends_with('.')
    {
        return None;
    }
    let places = u32::try_from(part.len())
        .ok()
        .filter(|places| *places <= 18)?;
    Some(Number::new(
        all.parse().ok()?,
        10i128.checked_pow(places)?,
        places,
    ))
}

/// The one number that a read value shows: "41.20", "¥1,250.50", "12 items", "-3". A value
/// with two numbers in it, as a date has, is no number to compute with.
fn number_of(value: &str) -> Option<Number> {
    let chars: Vec<(usize, char)> = value.char_indices().collect();
    let numeric = |c: char| c.is_ascii_digit() || c == '.' || c == ',';
    let start = chars.iter().position(|(_, c)| c.is_ascii_digit())?;
    let end = (start..chars.len())
        .find(|&at| !numeric(chars[at].1))
        .unwrap_or(chars.len());
    let from = chars[start].0;
    let to = chars.get(end).map_or(value.len(), |(at, _)| *at);
    let text = value[from..to].trim_end_matches(['.', ',']);
    if value[from + text.len()..]
        .chars()
        .any(|c| c.is_ascii_digit())
    {
        return None;
    }
    let number = digits(text)?;
    let before = value[..from].trim_end();
    let negative = before.ends_with(['-', '−'])
        && !before[..before.len() - before.chars().next_back().map_or(0, char::len_utf8)]
            .ends_with(|c: char| c.is_alphanumeric());
    Some(if negative {
        Number {
            top: -number.top,
            ..number
        }
    } else {
        number
    })
}

struct Parser<'a> {
    rest: &'a str,
    reads: &'a [String],
}

impl Parser<'_> {
    fn sign(&mut self, of: &str) -> Option<char> {
        self.rest = self.rest.trim_start();
        let sign = self.rest.chars().next().filter(|c| of.contains(*c))?;
        self.rest = &self.rest[sign.len_utf8()..];
        Some(match sign {
            '×' => '*',
            '÷' => '/',
            other => other,
        })
    }

    fn sum(&mut self) -> Result<Number, String> {
        let mut value = self.product()?;
        while let Some(sign) = self.sign("+-") {
            value = value.join(self.product()?, sign)?;
        }
        Ok(value)
    }

    fn product(&mut self) -> Result<Number, String> {
        let mut value = self.factor()?;
        while let Some(sign) = self.sign("*/×÷") {
            value = value.join(self.factor()?, sign)?;
        }
        Ok(value)
    }

    fn factor(&mut self) -> Result<Number, String> {
        if self.sign("-").is_some() {
            let value = self.factor()?;
            return Ok(Number {
                top: -value.top,
                ..value
            });
        }
        if self.sign("(").is_some() {
            let value = self.sum()?;
            return self
                .sign(")")
                .map(|_| value)
                .ok_or_else(|| "a bracket is not closed".to_owned());
        }
        self.rest = self.rest.trim_start();
        let length = self
            .rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        let (text, rest) = self.rest.split_at(length);
        self.rest = rest;
        if text.contains('.') {
            return digits(text).ok_or_else(|| format!("{text} is not a number"));
        }
        let slot: usize = text
            .parse()
            .map_err(|_| "a sign has no number after it".to_owned())?;
        let Some(value) = slot.checked_sub(1).and_then(|at| self.reads.get(at)) else {
            return Err(format!(
                "there is no {{{slot}}}: {} values were read so far. Between braces a whole number is the number of a read value; a constant has a decimal point, as {slot}.0",
                self.reads.len()
            ));
        };
        number_of(value).ok_or_else(|| format!("{{{slot}}} is {value:?}, which is not one number: read the element that shows only the number"))
    }
}

/// Computes an expression over the values that were read, and writes the result in digits.
pub fn evaluate(expression: &str, reads: &[String]) -> Result<String, String> {
    let mut parser = Parser {
        rest: expression,
        reads,
    };
    let value = parser.sum()?;
    if !parser.rest.trim().is_empty() {
        return Err(format!(
            "{{{expression}}} cannot be computed: {:?} is not expected there",
            parser.rest.trim()
        ));
    }
    Ok(value.written())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn braces_hold_a_slot_or_an_expression_and_anything_else_is_text() {
        assert_eq!(mark("2} and"), Some((Mark::Slot(2), 2)));
        assert_eq!(mark("1+2+3}"), Some((Mark::Sum("1+2+3"), 6)));
        assert_eq!(
            mark("(1 + 2) × 2.5} x"),
            Some((Mark::Sum("(1 + 2) × 2.5"), 15))
        );
        for text in ["x}", "}", "1+a}", "1.5}", "name", "1 2}"] {
            assert_eq!(mark(text), None, "{text}");
        }
    }

    #[test]
    fn read_values_are_added_exactly_and_a_sum_of_amounts_keeps_their_places() {
        let values = reads(&[
            "12",
            "36",
            "58",
            "41.20",
            "¥1,250.50",
            "0.1",
            "0.2",
            "7 items",
            "-3",
        ]);
        let is = |expression: &str| evaluate(expression, &values).unwrap();
        assert_eq!(is("1+2+3"), "106");
        assert_eq!(is("4+4"), "82.40");
        assert_eq!(is("5 - 4"), "1209.30");
        assert_eq!(is("6+7"), "0.3");
        assert_eq!(is("1*2"), "432");
        assert_eq!(is("(1+2)*2.0"), "96");
        assert_eq!(is("1/3"), "0.206897");
        assert_eq!(is("2/1"), "3");
        assert_eq!(is("4*2.0"), "82.4");
        assert_eq!(is("8+9"), "4");
        assert_eq!(is("-1+2"), "24");
        assert_eq!(is("1 × 2 ÷ 3"), "7.448276");
    }

    #[test]
    fn what_cannot_be_computed_says_why() {
        let values = reads(&["12", "2026-01-07", "Paper", ""]);
        let fails = |expression: &str| evaluate(expression, &values).unwrap_err();
        assert!(fails("1+6").contains("there is no {6}") && fails("1+6").contains("6.0"));
        assert!(fails("1+2").contains("not one number"));
        assert!(fails("1+3").contains("not one number") && fails("1+4").contains("not one number"));
        assert!(fails("1/0.0").contains("divides by 0"));
        assert!(fails("(1+1").contains("bracket"));
        assert!(fails("1+").contains("no number after it"));
    }
}
