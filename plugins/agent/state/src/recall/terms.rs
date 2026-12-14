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
use std::collections::HashSet;

use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
use unicode_normalization::{
    IsNormalized, UnicodeNormalization, char::canonical_combining_class, is_nfc_quick,
};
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

pub(crate) fn expression(terms: &[String]) -> String {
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
        .join(" OR ")
}

/// Grams guaranteed to survive the Recall index's NFC and lowercase transform.
pub(super) fn find_expression(query: &str, case_sensitive: bool) -> Option<String> {
    let mut previous: Option<String> = None;
    let mut run = String::new();
    let mut longest = String::new();
    for ch in query.chars() {
        let mut class = ClassUnicode::new([ClassUnicodeRange::new(ch, ch)]);
        if !case_sensitive {
            class.case_fold_simple();
        }
        let mut equivalent = class
            .ranges()
            .iter()
            .flat_map(|range| range.start()..=range.end())
            .map(|scalar| {
                let source = scalar.to_string();
                let first = source.nfd().next().expect("nonempty decomposition");
                let boundary = canonical_combining_class(first) == 0
                    && matches!(is_nfc_quick(std::iter::once(first)), IsNormalized::Yes);
                let normalized: String = source.nfc().collect();
                // Unicode default lowercase has a context-dependent mapping for capital sigma.
                let folded = (!normalized.contains('Σ')).then(|| normalized.to_lowercase());
                (boundary, folded)
            });
        let (mut boundary, mut folded) = equivalent.next().expect("nonempty literal class");
        for (starts_segment, lowercase) in equivalent {
            boundary &= starts_segment;
            if folded != lowercase {
                folded = None;
            }
        }
        // A starter that cannot compose backwards closes the preceding normalization segment.
        if boundary && let Some(prefix) = previous.take() {
            run.push_str(&prefix);
        } else {
            if run.chars().count() > longest.chars().count() {
                std::mem::swap(&mut run, &mut longest);
            }
            run.clear();
        }
        previous = if boundary { folded } else { None };
    }
    if run.chars().count() > longest.chars().count() {
        longest = run;
    }
    // One short conjunction is enough to detect a sparse posting list.
    let prefix: String = longest.chars().take(8).collect();
    (!prefix.is_empty()).then(|| expression(&[prefix]))
}
