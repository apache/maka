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

use crate::contract::RecallHighlight;
use tokio_util::sync::CancellationToken;
use unicode_normalization::UnicodeNormalization;

// The search dialog shows three lines in a column at most 760px wide with
// 12px text: about 120 Latin characters per line.
const DISPLAY_CHARACTERS: usize = 3 * 120;
const TOOL_CHARACTERS: usize = 720;

pub(super) fn tool_messages(
    messages: &mut [maka_agent_state::recall::Message],
    anchor: Option<(&str, usize)>,
    stop: &CancellationToken,
) -> Result<(), String> {
    for message in messages {
        check(stop)?;
        let Some((end, _)) = message.body.char_indices().nth(TOOL_CHARACTERS) else {
            continue;
        };
        if let Some((id, at)) = anchor
            && message.message_id == id
        {
            let (shown, prefix, suffix) = window(&message.body, at, TOOL_CHARACTERS, stop)?;
            message.body = decorate(&shown, prefix, suffix, false);
        } else {
            message.body.truncate(end);
            message.body.push('…');
        }
    }
    Ok(())
}

fn check(stop: &CancellationToken) -> Result<(), String> {
    if stop.is_cancelled() {
        Err("Recall cancelled".into())
    } else {
        Ok(())
    }
}

// Poll with the history reader's 8 KiB source granularity, keeping cancellation
// checks out of each scalar's mutex path while allowing arbitrarily long input.
fn characters<'a>(text: &'a str, stop: &'a CancellationToken) -> impl Iterator<Item = char> + 'a {
    let mut next_check = 0;
    text.char_indices()
        .take_while(move |(at, _)| {
            if *at < next_check {
                return true;
            }
            next_check = at.saturating_add(8 * 1024);
            !stop.is_cancelled()
        })
        .map(|(_, ch)| ch)
}

fn window(
    text: &str,
    first_match_folded_byte: usize,
    limit: usize,
    stop: &CancellationToken,
) -> Result<(String, bool, bool), String> {
    check(stop)?;
    let mut normalized = characters(text, stop).nfc().peekable();
    let mut offset = 0;
    let mut previous = None;
    let mut prefix = false;
    while let Some(&ch) = normalized.peek() {
        let next = offset + ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if next > first_match_folded_byte {
            break;
        }
        prefix = previous.is_some();
        previous = normalized.next();
        offset = next;
    }
    let shown = previous
        .into_iter()
        .chain(&mut normalized)
        .take(limit)
        .collect();
    let suffix = normalized.next().is_some();
    check(stop)?;
    Ok((shown, prefix, suffix))
}

fn decorate(shown: &str, prefix: bool, suffix: bool, single_line: bool) -> String {
    let mut excerpt = String::new();
    if prefix {
        excerpt.push('…');
    }
    excerpt.extend(shown.chars().map(|ch| {
        if single_line && ch.is_whitespace() {
            ' '
        } else {
            ch
        }
    }));
    if suffix {
        excerpt.push('…');
    }
    excerpt
}

pub(super) fn excerpt(
    text: &str,
    first_match_folded_byte: usize,
    terms: &[String],
    stop: &CancellationToken,
) -> Result<(String, Vec<RecallHighlight>), String> {
    let (shown, prefix, suffix) = window(text, first_match_folded_byte, DISPLAY_CHARACTERS, stop)?;
    let excerpt = decorate(&shown, prefix, suffix, true);
    let prefix = usize::from(prefix);

    // Lowercasing can expand a scalar; map matches back to the displayed
    // UTF-16 boundaries instead of applying folded byte offsets to JS text.
    let mut units = Vec::new();
    let mut folded_offset = 0;
    let mut display_offset = prefix;
    for ch in self::characters(&shown, stop) {
        let next_folded = folded_offset + ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        let next_display = display_offset
            + if ch.is_whitespace() {
                1
            } else {
                ch.len_utf16()
            };
        units.push((folded_offset, next_folded, display_offset, next_display));
        folded_offset = next_folded;
        display_offset = next_display;
    }
    let folded = shown.to_lowercase();
    let mut ranges = Vec::new();
    for term in terms {
        check(stop)?;
        for (at, _) in folded.match_indices(term.as_str()) {
            let first = units.partition_point(|unit| unit.1 <= at);
            let after = units.partition_point(|unit| unit.0 < at + term.len());
            if first < after {
                ranges.push((units[first].2, units[after - 1].3));
            }
        }
    }
    ranges.sort_unstable();
    let mut highlights: Vec<RecallHighlight> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = highlights.last_mut()
            && start <= last.end
        {
            last.end = last.end.max(end);
        } else {
            highlights.push(RecallHighlight { start, end });
        }
    }
    check(stop)?;
    Ok((excerpt, highlights))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_excerpt_maps_a_folded_match_back_to_normalized_utf16() {
        let text = "İx😀e\u{301}\t中文";
        let (value, ranges) = excerpt(
            text,
            "i\u{307}x😀".len(),
            &["é".into(), "中文".into()],
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(value, "…😀é 中文");
        assert_eq!(
            ranges.iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(),
            [(3, 4), (5, 7)]
        );
    }

    #[test]
    fn recall_excerpt_preserves_composition_at_the_display_boundary() {
        let text = format!("{}e\u{301}tail", "a".repeat(DISPLAY_CHARACTERS - 1));
        let (value, ranges) = excerpt(
            &text,
            0,
            &["a".into(), "é".into()],
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(value.ends_with("é…"));
        assert_eq!(ranges.len(), 1);
        assert_eq!((ranges[0].start, ranges[0].end), (0, DISPLAY_CHARACTERS));
    }
}
