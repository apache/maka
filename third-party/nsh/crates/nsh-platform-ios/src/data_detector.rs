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

use std::ops::Range;

use nsh_core::{AttributedText, FamilyName, font_families};
use objc2::rc::Retained;
use objc2_foundation::{
    NSDataDetector, NSMatchingOptions, NSRange, NSString, NSTextCheckingType as Kind,
};

thread_local! {
    static DETECTOR: Retained<NSDataDetector> = NSDataDetector::dataDetectorWithTypes_error(
        (Kind::PhoneNumber | Kind::Link | Kind::Date | Kind::Address).bits(),
    ).expect("supported NSDataDetector types");
}

pub(crate) fn detect(text: &AttributedText, offset: u32) -> Option<Range<u32>> {
    let string = NSString::from_str(&text.text);
    // Bound the system scan on the gesture thread, even for very long messages.
    let at = (offset as usize).min(string.length());
    let start = at.saturating_sub(512);
    let end = (at + 512).min(string.length());
    let window = string.rangeOfComposedCharacterSequencesForRange(NSRange::new(start, end - start));
    let matches = DETECTOR.with(|detector| {
        detector.matchesInString_options_range(&string, NSMatchingOptions::empty(), window)
    });
    for result in matches.iter() {
        let hit = result.range();
        let range = hit.location as u32..(hit.location + hit.length) as u32;
        if !range.contains(&offset) && !(at == string.length() && range.end == offset) {
            continue;
        }
        if result.resultType() == Kind::Link
            && !result
                .URL()?
                .scheme()?
                .isEqualToString(&NSString::from_str("mailto"))
        {
            return None;
        }
        let overlaps = |start, end| start < range.end && end > range.start;
        if text.links.iter().any(|link| overlaps(link.start, link.end))
            || text.spans.iter().any(|span| {
                overlaps(span.start, span.end)
                    && span.style.font_family.is_some_and(|f| {
                        font_families(f.name().as_ref())
                            .any(|family| family == FamilyName::Monospace)
                    })
            })
        {
            return None;
        }
        return Some(range);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::{
        Bounds, FontFamily, Point, Points, ResolvedTextStyle, TextLink, TextSpan,
        geometry::{bounds, point, px, size},
        selection::{SelectionModel, SelectionTexts, TextPosition},
    };

    struct Message(AttributedText);

    impl SelectionTexts for Message {
        fn len(&self) -> usize {
            1
        }
        fn content(&self, _: usize) -> &str {
            &self.0.text
        }
        fn frame(&self, _: usize) -> Bounds<Points> {
            bounds(point(px(0.), px(0.)), size(px(200.), px(20.)))
        }
        fn offset_at(&self, _: usize, at: Point<Points>) -> u32 {
            at.x.0 as u32
        }
        fn detected_data(&self, pos: TextPosition) -> Option<Range<u32>> {
            detect(&self.0, pos.offset)
        }
    }

    #[test]
    fn long_press_selects_system_data_but_preserves_paths_links_and_code() {
        let mut model = SelectionModel::new();
        for value in [
            "+1 (415) 555-0123",
            "alice@example.com",
            "January 15, 2030",
            "1 Infinite Loop, Cupertino, CA 95014",
        ] {
            let message = Message(AttributedText {
                text: format!("🙂 {value}"),
                ..Default::default()
            });
            let end = message.0.text.encode_utf16().count() as u32;
            assert_eq!(detect(&message.0, 8), Some(3..end), "{value}");
            model.select_word_at(&message, point(px(8.), px(5.)));
            assert_eq!(model.text(&message), value);
        }
        let mut message = Message(AttributedText {
            text: "January 15, 2030".into(),
            ..Default::default()
        });
        assert_eq!(detect(&message.0, u32::MAX), None);
        message.0.links.push(TextLink {
            start: 0,
            end: 7,
            node: 1,
            events: Default::default(),
            focus_stop: false,
        });
        assert_eq!(detect(&message.0, 9), None);
        message.0.links.clear();
        for family in ["monospace", "Brand Mono, ui-monospace"] {
            message.0.spans.push(TextSpan {
                start: 0,
                end: 16,
                style: ResolvedTextStyle {
                    font_family: Some(FontFamily::new(family)),
                    ..Default::default()
                },
            });
            assert_eq!(detect(&message.0, 9), None);
            message.0.spans.clear();
        }
        let path = Message(AttributedText {
            text: "/tmp/2028-05-15/log".into(),
            ..Default::default()
        });
        model.select_word_at(&path, point(px(9.), px(5.)));
        assert_eq!(model.text(&path), path.0.text);
    }
}
