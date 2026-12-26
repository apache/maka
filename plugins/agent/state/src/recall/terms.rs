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
use std::{borrow::Cow, collections::HashSet};
use unicode_normalization::UnicodeNormalization;
const GRAM_BITS: u32 = 21;

// Bijective prefix-free encoding within FTS5 `ascii` tokenizer's strict
// alphanumeric alphabet `[0-9a-z]` (underscore is a separator under `ascii`):
// `0-9` and `a-y` stay 1 byte, `z` is `z0`, scalars < 1224 take 3 bytes
// (`z[1-y][0-z]`), and higher Unicode scalars take 6 bytes (`zz` + 4 base36).
fn append_token(result: &mut String, key: u64) {
    const B36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    for shift in [2 * GRAM_BITS, GRAM_BITS, 0] {
        let scalar = (key >> shift) & ((1 << GRAM_BITS) - 1);
        if scalar == 0 {
            continue;
        }
        let cp = scalar - 1;
        if (b'0' as u64..=b'9' as u64).contains(&cp) || (b'a' as u64..=b'y' as u64).contains(&cp) {
            result.push(cp as u8 as char);
        } else if cp == b'z' as u64 {
            result.push('z');
            result.push('0');
        } else if cp < 34 * 36 {
            result.push('z');
            result.push(char::from(B36[1 + (cp / 36) as usize]));
            result.push(char::from(B36[(cp % 36) as usize]));
        } else {
            result.push('z');
            result.push('z');
            let mut value = cp;
            let mut encoded = [b'0'; 4];
            for digit in encoded.iter_mut().rev() {
                *digit = B36[(value % 36) as usize];
                value /= 36;
            }
            for byte in encoded {
                result.push(char::from(byte));
            }
        }
    }
}

fn gram_keys(text: &str, minimum: u32) -> Vec<u64> {
    let mut keys = {
        let mut unique = HashSet::<u64>::new();
        let mut window = 0;
        let mut available = 0;
        for scalar in text.chars() {
            // Three nonzero 21-bit lanes fit in 63 bits, including U+0000 as 1.
            window = ((window << GRAM_BITS) | (u64::from(u32::from(scalar)) + 1)) & (u64::MAX >> 1);
            available = (available + 1).min(3);
            // A repeated window already contributed all of its shorter suffixes.
            if available < minimum || !unique.insert(window) {
                continue;
            }
            for size in minimum..available {
                unique.insert(window & ((1 << (size * GRAM_BITS)) - 1));
            }
        }
        unique.into_iter().collect::<Vec<_>>()
    };
    keys.sort_unstable();
    keys
}

pub(crate) fn grams(text: &str) -> String {
    let keys = gram_keys(text, 1);
    let mut result = String::new();
    for key in keys {
        if !result.is_empty() {
            result.push(' ');
        }
        append_token(&mut result, key);
    }
    result
}

/// Union 1..3-gram tokens across multiple folded messages in one block without creating
/// cross-message boundary grams.
pub(crate) fn grams_multi<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    let mut unique = HashSet::<u64>::new();
    for text in texts {
        let mut window = 0u64;
        let mut available = 0u32;
        for scalar in text.chars() {
            window = ((window << GRAM_BITS) | (u64::from(u32::from(scalar)) + 1)) & (u64::MAX >> 1);
            available = (available + 1).min(3);
            if !unique.insert(window) {
                continue;
            }
            for size in 1..available {
                unique.insert(window & ((1 << (size * GRAM_BITS)) - 1));
            }
        }
    }
    let mut keys: Vec<u64> = unique.into_iter().collect();
    keys.sort_unstable();
    let mut result = String::new();
    for key in keys {
        if !result.is_empty() {
            result.push(' ');
        }
        append_token(&mut result, key);
    }
    result
}

pub(crate) fn expression(terms: &[String], join: &str) -> String {
    terms
        .iter()
        .map(|term| {
            let mut tokens = String::new();
            for key in gram_keys(term, term.chars().count().min(3) as u32) {
                if !tokens.is_empty() {
                    tokens.push_str(" AND ");
                }
                append_token(&mut tokens, key);
            }
            format!("({tokens})")
        })
        .collect::<Vec<_>>()
        .join(join)
}

fn cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff | 0x20000..=0x323af)
}

fn tokens(text: &str, mut emit: impl FnMut(&str)) {
    let mut chars = text.char_indices().peekable();
    let mut last_cjk = None;
    while let Some((start, c)) = chars.next() {
        if cjk(c) {
            if let Some(previous) = last_cjk {
                emit(&text[previous..start + c.len_utf8()]);
            }
            last_cjk = Some(start);
            continue;
        }
        last_cjk = None;
        if !identifier(c) {
            continue;
        }
        while chars.next_if(|(_, ch)| identifier(*ch)).is_some() {}
        let end = chars.peek().map_or(text.len(), |(i, _)| *i);
        let word = &text[start..end];
        if word.chars().nth(1).is_some() && !word.trim_matches('_').is_empty() {
            emit(word);
        }
        for part in word.split('_') {
            if part.len() < 2 {
                continue;
            }
            if part.len() != word.len() {
                emit(part);
            }
            let mut from = 0;
            let bytes = part.as_bytes();
            for i in 1..bytes.len() {
                if bytes[i].is_ascii_uppercase()
                    && (bytes[i - 1].is_ascii_lowercase()
                        || bytes[i - 1].is_ascii_digit()
                        || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase))
                {
                    if i - from >= 2 {
                        emit(&part[from..i]);
                    }
                    from = i;
                }
            }
            if from != 0 && part.len() - from >= 2 {
                emit(&part[from..]);
            }
        }
    }
}

/// Reuses Recall's CJK bigram + identifier tokenizer (with single-CJK-char fallback
/// for lone CJK runs) so Baka memory indexing and search share the same rules.
pub(crate) fn memory_tokens(body: &str) -> Vec<String> {
    let text = if body.is_ascii() {
        Cow::Borrowed(body)
    } else {
        Cow::Owned(body.nfc().collect::<String>())
    };
    let mut out = Vec::new();
    tokens(&text, |token| out.push(token.to_lowercase()));
    // Emit lone CJK characters that have no adjacent CJK character to form a bigram.
    let mut chars = text.char_indices().peekable();
    let mut prev_cjk = false;
    while let Some((start, c)) = chars.next() {
        let is_cjk = cjk(c);
        if is_cjk {
            let next_cjk = chars.peek().is_some_and(|(_, ch)| cjk(*ch));
            if !prev_cjk && !next_cjk {
                out.push(text[start..start + c.len_utf8()].to_lowercase());
            }
        }
        prev_cjk = is_cjk;
    }
    out
}

pub(super) fn words(body: &str) -> String {
    let text = if body.is_ascii() {
        Cow::Borrowed(body)
    } else {
        Cow::Owned(body.nfc().collect::<String>())
    };
    let mut words = String::with_capacity(text.len());
    tokens(&text, |token| {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(token);
    });
    words.to_lowercase()
}

pub(super) fn word_expression(term: &str) -> Option<String> {
    let mut parts = Vec::new();
    tokens(term, |word| parts.push(format!("\"{word}\"")));
    (!parts.is_empty()).then(|| format!("({})", parts.join(" AND ")))
}

fn identifier(c: char) -> bool {
    !cjk(c) && (c.is_alphanumeric() || c == '_')
}

pub(super) fn inside_identifier(text: &str, at: usize, term: &str) -> bool {
    let joined = |c| identifier(c) && (c != '_' || term.contains('_'));
    (term.starts_with(identifier) && text[..at].ends_with(joined))
        || (term.ends_with(identifier) && text[at + term.len()..].starts_with(joined))
}
