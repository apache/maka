//! A text sized by its content, given less room than its longest word,
//! keeps its words whole (#5252): the core measures it no narrower than
//! that word, as this engine measures the word on its own, and the engine
//! breaks no word in that width.

use nsh_core::{
    Core, MountItem, Op, Points, ROOT_ID, Size, Style, StylePatch, StyleValue, Tag, TextEngine,
};

use crate::text::WebTextEngine;

/// The first offsets of the lines `words` is drawn in, and its frame's
/// size, absolutely placed `left` points into a view of no size: the room
/// it has is that view's zero width less `left`.
fn drawn(words: &str, left: f32) -> (Vec<u32>, Size<Points>) {
    let mut core = Core::new(
        WebTextEngine::default(),
        Size::new(Points(320.0), Points(480.0)),
    );
    let style = |id, props: &[(&str, StyleValue<'_>)]| {
        let mut style = Box::<Style>::default();
        let mut patch = StylePatch::default();
        for &(key, value) in props {
            patch.set(&mut style, key, value).unwrap();
        }
        Op::SetStyle { id, style, patch }
    };
    let absolute = |left| {
        [
            ("position", StyleValue::Str("absolute")),
            ("top", StyleValue::Number(0.0)),
            ("left", StyleValue::Number(left)),
        ]
    };
    let ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        Op::Create {
            id: 3,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 4,
            text: words.into(),
        },
        Op::Insert {
            parent: 3,
            child: 4,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
        style(2, &absolute(0.0)),
        style(3, &absolute(left)),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for op in ops {
        core.apply(op).unwrap();
    }
    let batch = core.commit().unwrap();
    let mut starts = None;
    let mut size = None;
    for item in &batch.items {
        match item {
            MountItem::Text { id: 3, layout, .. } => {
                starts = Some(
                    WebTextEngine::default()
                        .lines(layout)
                        .iter()
                        .map(|line| line.start)
                        .collect(),
                );
            }
            MountItem::Frame { id: 3, frame } => size = Some(frame.size),
            _ => {}
        }
    }
    (starts.expect("text"), size.expect("frame"))
}

#[test]
fn a_text_sized_by_its_content_keeps_its_words_whole() {
    // Room for all of it, then for one word: the sizes to compare with.
    let (_, event) = drawn("event", -300.0);
    let (_, world) = drawn("world", -300.0);
    let (_, han) = drawn("你", -300.0);
    // 0, 1 and 8 points of room.
    for left in [48.0, -1.0, -8.0] {
        assert_eq!(drawn("event", left), (vec![0], event), "left {left}");
        let (starts, size) = drawn("hello world", left);
        assert_eq!(starts, [0, 6], "left {left}");
        assert_eq!(size.width, world.width, "left {left}");
        // CJK characters break between each other, as a word ends.
        let (starts, size) = drawn("你好世界", left);
        assert_eq!(starts, [0, 1, 2, 3], "left {left}");
        assert_eq!(size.width, han.width, "left {left}");
    }
}
