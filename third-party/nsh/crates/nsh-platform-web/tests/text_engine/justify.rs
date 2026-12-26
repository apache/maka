//! `textAlign: "justify"`: a line that wrapped spreads the width it leaves
//! over its spaces, and carets, hit testing, ranges, backgrounds and
//! attachments go with them. Characters are 10 wide (`ffi`).

use nsh_core::{
    Affinity, AttributedText, EllipsizeMode, Points, ResolvedTextStyle, Size, TextAlign,
    TextEngine, TextLayout, TextLink, TextOptions, TextPosition, geometry::point,
};

use crate::text::{WebLayout, WebTextEngine};

fn text(s: &str) -> AttributedText {
    let mut t = AttributedText {
        align: TextAlign::Justify,
        ..AttributedText::default()
    };
    t.push(s, ResolvedTextStyle::default());
    t
}

fn lay(t: &AttributedText, width: f32) -> (WebTextEngine, TextLayout) {
    let engine = WebTextEngine::default();
    let p = engine.prepare(t);
    let size = engine.measure(&p, Some(Points(width)));
    let layout = engine.layout(&p, Size::new(Points(width), size.height));
    (engine, layout)
}

/// Each run's text, x and what its spaces are wider by.
fn runs(layout: &TextLayout) -> Vec<(String, f32, f32)> {
    let layout = layout.downcast::<WebLayout>().unwrap();
    let run = |r: &crate::text::Run| (r.text.clone(), r.x, r.word_spacing);
    layout.runs.iter().map(run).collect()
}

fn run(text: &str, x: f32, spread: f32) -> (String, f32, f32) {
    (text.to_owned(), x, spread)
}

fn caret(engine: &WebTextEngine, layout: &TextLayout, offset: u32, affinity: Affinity) -> f32 {
    let caret = engine.caret_rect(layout, TextPosition::new(offset, affinity));
    caret.expect("lines").origin.x.0
}

#[test]
fn a_wrapped_line_fills_the_width_and_the_last_one_does_not() {
    // "a b c" is 50 wide, and leaves 30 for its two spaces.
    let (engine, layout) = lay(&text("a b c dddd e"), 80.0);
    assert_eq!(
        runs(&layout),
        [run("a b c", 0.0, 15.0), run("dddd e", 0.0, 0.0)]
    );
    // The space the wrap dropped still hangs past the line.
    assert_eq!(engine.lines(&layout)[0].width, Points(90.0));
}

#[test]
fn a_line_before_a_hard_break_and_a_line_of_one_word_are_not_spread() {
    let (_, layout) = lay(&text("a b\nc d eeee"), 60.0);
    assert_eq!(
        runs(&layout),
        [
            run("a b", 0.0, 0.0),
            run("c d", 0.0, 30.0),
            run("eeee", 0.0, 0.0)
        ]
    );
    let (_, layout) = lay(&text("aaaa bbbb"), 60.0);
    assert_eq!(
        runs(&layout),
        [run("aaaa", 0.0, 0.0), run("bbbb", 0.0, 0.0)]
    );
}

#[test]
fn carets_hits_and_ranges_follow_the_spread_spaces() {
    let (engine, layout) = lay(&text("a b c dddd e"), 80.0);
    let xs: Vec<_> = (0..=5)
        .map(|i| caret(&engine, &layout, i, Affinity::Upstream))
        .collect();
    assert_eq!(xs, [0.0, 10.0, 35.0, 45.0, 70.0, 80.0]);
    // Either side of the middle of the first space, and in "b".
    for (x, offset) in [
        (12.0, 1),
        (22.0, 1),
        (23.0, 2),
        (36.0, 2),
        (44.0, 3),
        (79.0, 5),
    ] {
        let hit = engine.hit_test(&layout, point(Points(x), Points(1.0)));
        assert_eq!(hit.offset, offset, "at {x}");
    }
    let mut rects = Vec::new();
    engine.range_rects(&layout, 2..5, &mut rects);
    let [rect] = &rects[..] else {
        panic!("one line: {rects:?}")
    };
    assert_eq!((rect.origin.x.0, rect.size.width.0), (35.0, 45.0));
}

#[test]
fn runs_backgrounds_and_attachments_after_a_space_move_with_it() {
    let mut t = text("a ");
    let marked = ResolvedTextStyle {
        font_size: Points(20.0),
        background: Some(nsh_core::TextBackground {
            color: nsh_core::Color::BLACK,
            radius: Points(0.0),
            node: 1,
            top: Points(0.0),
            bottom: Points(0.0),
        }),
        ..ResolvedTextStyle::default()
    };
    t.push("b c", marked);
    t.push(" ", ResolvedTextStyle::default());
    t.push_attachment(Size::new(Points(10.0), Points(10.0)), Default::default());
    t.push(" dddddddd", ResolvedTextStyle::default());
    // "a b c @" is 70 wide, and leaves 30 for its three spaces.
    let (engine, layout) = lay(&t, 100.0);
    assert_eq!(
        runs(&layout)[..3],
        [
            run("a ", 0.0, 10.0),
            run("b c", 30.0, 10.0),
            run(" ", 70.0, 10.0)
        ]
    );
    let web = layout.downcast::<WebLayout>().unwrap();
    let [b] = &web.backgrounds[..] else {
        panic!("one box: {:?}", web.backgrounds)
    };
    assert_eq!((b.x, b.width), (30.0, 40.0));
    let place = engine.attachments(&layout)[0].expect("placed");
    assert_eq!(place.x, Points(90.0));
    assert_eq!(caret(&engine, &layout, 6, Affinity::Downstream), 90.0);
}

#[test]
fn a_link_keeps_its_characters() {
    let mut t = text("a b c dddd e");
    t.links.push(TextLink {
        start: 2,
        end: 5,
        node: 2,
        events: Default::default(),
        focus_stop: true,
    });
    let (_, layout) = lay(&t, 80.0);
    let web = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(web.runs[0].links, [(2, 5, 0)]);
    assert_eq!(web.runs[0].word_spacing, 15.0);
}

#[test]
fn right_to_left_lines_fill_the_width() {
    let mut t = text("אב גד הוזחט");
    t.rtl = true;
    let (engine, layout) = lay(&t, 70.0);
    assert_eq!(
        runs(&layout),
        [run("אב גד", 0.0, 20.0), run("הוזחט", 20.0, 0.0)]
    );
    let xs: Vec<_> = (0..=5)
        .map(|i| caret(&engine, &layout, i, Affinity::Upstream))
        .collect();
    assert_eq!(xs, [70.0, 60.0, 50.0, 20.0, 10.0, 0.0]);
}

#[test]
fn a_line_ending_in_an_ellipsis_is_not_spread_and_a_clipped_one_is() {
    let mut t = text("a b c dddd e ffff");
    t.max_lines = 1;
    let (_, layout) = lay(&t, 80.0);
    assert!(runs(&layout)[0].0.ends_with('…'), "{:?}", runs(&layout));
    assert!(runs(&layout).iter().all(|r| r.2 == 0.0));
    t.ellipsize = EllipsizeMode::Clip;
    let (_, layout) = lay(&t, 80.0);
    assert_eq!(runs(&layout), [run("a b c", 0.0, 15.0)]);
}

#[test]
fn no_break_spaces_are_spread_and_a_line_with_a_tab_is_not() {
    let (_, layout) = lay(&text("a\u{a0}b c dddd"), 80.0);
    assert_eq!(runs(&layout)[0], run("a\u{a0}b c", 0.0, 15.0));
    let (_, layout) = lay(&text("a\tb c dddd"), 80.0);
    assert_eq!(runs(&layout)[0], run("a\tb c", 0.0, 0.0));
}

#[test]
fn an_indented_line_fills_what_the_indent_leaves() {
    let engine = WebTextEngine::default();
    let options = TextOptions::default().indent(Points(20.0));
    let p = engine.prepare_with(&text("a b c dddd e"), &Default::default(), &options);
    let height = engine.measure(&p, Some(Points(80.0))).height;
    let layout = engine.layout(&p, Size::new(Points(80.0), height));
    assert_eq!(runs(&layout)[0], run("a b c", 20.0, 5.0));
}

#[test]
fn other_alignments_are_not_spread() {
    for align in [
        TextAlign::Auto,
        TextAlign::Left,
        TextAlign::Center,
        TextAlign::Right,
    ] {
        let mut t = text("a b c dddd e");
        t.align = align;
        let (_, layout) = lay(&t, 80.0);
        assert!(runs(&layout).iter().all(|r| r.2 == 0.0), "{align:?}");
    }
}

/// What spreading costs a long paragraph:
/// `cargo test -p nsh-platform-web --release --test text_engine -- --ignored --nocapture justify`
#[test]
#[ignore = "a benchmark: prints paragraph layout timings"]
fn justified_layout_timings() {
    for (name, s) in [
        (
            "ltr",
            "The quick brown fox jumps over the lazy dog. ".repeat(100),
        ),
        (
            "mixed",
            "Hello \u{2067}עברית ועוד 2026\u{2069} world, price 1,234.56. ".repeat(100),
        ),
    ] {
        for align in [TextAlign::Left, TextAlign::Justify] {
            let mut t = text(&s);
            t.align = align;
            let engine = WebTextEngine::default();
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, Some(Points(600.0)));
            let mut times: Vec<_> = (0..501)
                .map(|_| {
                    let start = std::time::Instant::now();
                    let _ = engine.layout(&prepared, Size::new(Points(600.0), size.height));
                    start.elapsed()
                })
                .collect();
            times.sort();
            println!("{name} {align:?}: {:?}", times[times.len() / 2]);
        }
    }
}
