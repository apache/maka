//! A line clamp cuts its last line at the box, inside a word if need be,
//! not after the last word that fit there: a `truncate`d name in a row
//! ended at a space with the box empty past it.

use nsh_core::{
    AttributedText, Color, EllipsizeMode, EventKind, EventMask, Points, ResolvedTextStyle,
    TextEngine, TextLink,
};

use crate::text::{RunSide, WebLayout, WebTextEngine};

fn clamped(s: &str, max_lines: u32) -> AttributedText {
    let mut t = AttributedText::default();
    t.push(s, ResolvedTextStyle::default());
    t.max_lines = max_lines;
    t.ellipsize = EllipsizeMode::Tail;
    t
}

#[test]
fn middle_retains_both_ends_as_the_box_changes() {
    check_widths(EllipsizeMode::Middle, "ab…hi");
}

#[test]
fn head_retains_the_suffix_as_the_box_changes() {
    check_widths(EllipsizeMode::Head, "…fghi");
}

fn check_widths(mode: EllipsizeMode, expected: &str) {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    let mut t = clamped("abcdefghi", 1);
    t.ellipsize = mode;
    let p = engine.prepare(&t);
    for (width, want) in [
        (5.0, expected),
        (0.5, "…"),
        (10.0, "abcdefghi"),
        (5.0, expected),
    ] {
        let layout = engine.layout(&p, engine.measure(&p, Some(Points(width * w))));
        let runs = &layout.downcast::<WebLayout>().unwrap().runs;
        let shown: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(shown, want);
        assert_eq!(engine.lines(&layout)[0].end, 9);
    }
}

#[test]
fn a_middle_cut_keeps_the_suffix_style_link_and_original_offsets() {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    let mut t = clamped("ab中文👩‍💻", 1);
    t.ellipsize = EllipsizeMode::Middle;
    let style = ResolvedTextStyle {
        color: Color(0xff0000ff),
        ..Default::default()
    };
    t.push("report.pdf", style);
    let end = t.len_utf16();
    t.links.push(TextLink {
        start: end - 4,
        end,
        node: 2,
        events: EventMask::default(),
        focus_stop: true,
    });
    let p = engine.prepare(&t);
    let layout = engine.layout(&p, engine.measure(&p, Some(Points(9.0 * w))));
    let web = layout.downcast::<WebLayout>().unwrap();
    assert_eq!(web.spoken_label(&t).as_deref(), Some("ab中文👩‍💻report.pdf"));
    let suffix = web.runs.last().unwrap();
    assert_eq!(suffix.text, ".pdf");
    assert_eq!(suffix.start, Some(end - 4));
    assert_eq!(web.styles[suffix.style as usize].style.color, style.color);
    assert_eq!(suffix.links, [(0, 4, 0)]);
    let at = |x| {
        engine.hit_test(
            &layout,
            nsh_core::geometry::point(Points(x * w), Points(1.0)),
        )
    };
    assert_eq!(at(4.0).offset, 4);
    assert_eq!(at(5.0).offset, end - 4);
    assert_eq!(
        engine.caret_rect(&layout, at(5.0)).unwrap().left(),
        Points(5.0 * w)
    );
    let mut boxes = Vec::new();
    engine.range_rects(&layout, 4..end - 4, &mut boxes);
    assert!(boxes.is_empty(), "the marker is not selectable");
    engine.range_rects(&layout, end - 4..end, &mut boxes);
    assert_eq!(boxes[0].left(), Points(5.0 * w));
}

#[test]
fn suffixes_start_at_cluster_boundaries_and_keep_their_direction() {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    for (input, expected) in [
        ("longword👩‍💻z", "…z"),
        ("longworde\u{301}z", "…z"),
        ("longword👍🏻z", "…z"),
        ("longword中文", "…中文"),
        ("longwordאב", "…אב"),
    ] {
        let mut t = clamped(input, 1);
        t.ellipsize = EllipsizeMode::Head;
        let p = engine.prepare(&t);
        let layout = engine.layout(&p, engine.measure(&p, Some(Points(3.0 * w))));
        let runs = &layout.downcast::<WebLayout>().unwrap().runs;
        assert_eq!(
            runs.iter().map(|r| r.text.as_str()).collect::<String>(),
            expected
        );
        assert_eq!(runs.last().unwrap().rtl, input.ends_with("אב"));
    }
}

#[test]
fn a_head_cut_does_not_move_a_retained_attachment_into_a_hidden_slot() {
    let engine = WebTextEngine::default();
    let mut t = clamped("", 1);
    t.ellipsize = EllipsizeMode::Head;
    let size = nsh_core::Size::new(Points(10.0), Points(10.0));
    t.push_attachment(size, Default::default());
    t.push("a long paragraph of words", Default::default());
    t.push_attachment(size, Default::default());
    let p = engine.prepare(&t);
    let layout = engine.layout(&p, engine.measure(&p, Some(Points(40.0))));
    assert!(matches!(&engine.attachments(&layout)[..], [None, Some(_)]));
}

#[test]
fn a_middle_cut_inside_two_words_measures_only_their_edges() {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    let input = format!(
        "{} {} {}",
        "a".repeat(80),
        "word ".repeat(2000),
        "b".repeat(80)
    );
    let mut t = clamped(&input, 1);
    t.ellipsize = EllipsizeMode::Middle;
    let p = engine.prepare(&t);
    let size = engine.measure(&p, Some(Points(81.0 * w)));
    crate::ffi::reset_measure_counts();
    let layout = engine.layout(&p, size);
    let runs = &layout.downcast::<WebLayout>().unwrap().runs;
    assert_eq!(
        runs.iter().map(|r| r.text.as_str()).collect::<String>(),
        format!("{}…{}", "a".repeat(40), "b".repeat(40))
    );
    assert_eq!(runs.last().unwrap().start, Some(t.len_utf16() - 40));
    // Two binary searches and the marker, independent of the hidden words.
    assert!(crate::ffi::measure_counts().0 <= 17);
}

#[test]
fn a_middle_cut_on_the_last_visible_line_preserves_rtl_order() {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    let mut t = clamped("א\nאבגדהוזחט", 2);
    t.rtl = true;
    t.ellipsize = EllipsizeMode::Middle;
    let p = engine.prepare(&t);
    let layout = engine.layout(&p, engine.measure(&p, Some(Points(5.0 * w))));
    let runs = &layout.downcast::<WebLayout>().unwrap().runs;
    assert_eq!(
        runs.iter().map(|r| r.text.as_str()).collect::<String>(),
        "אאב…חט"
    );
    let suffix = runs.last().unwrap();
    assert_eq!(suffix.start, Some(9));
    assert!(suffix.rtl && suffix.x < runs[1].x);
}

#[test]
fn clamped_last_line_is_cut_at_the_box() {
    let engine = WebTextEngine::default();
    // The stub measures every character equally wide.
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    let box_width = 150.0;
    for (long, max_lines) in [
        ("Christopher Montgomery Wellington", 1),
        ("Karl Anton Hohenzollern-Sigmaringen", 1),
        (
            "Christopher Montgomery-Wellington the Third, Senior Equity Strategist",
            2,
        ),
    ] {
        let t = clamped(long, max_lines);
        let p = engine.prepare(&t);
        let size = engine.measure(&p, Some(Points(box_width)));
        assert_eq!(size.width.0, box_width, "{long}");
        let layout = engine.layout(&p, size);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), max_lines as usize, "{long}");
        let last = lines.last().unwrap();
        let shown: String = layout
            .downcast::<WebLayout>()
            .unwrap()
            .runs
            .iter()
            .filter(|r| r.y >= last.y.0 - 0.01)
            .map(|r| r.text.as_str())
            .collect();
        // As many characters as fit with the ellipsis, spaces before it
        // dropped.
        let start = last.start as usize;
        let keep = ((box_width + 0.01) / w).floor() as usize - 1;
        let expected = format!("{}…", long[start..start + keep].trim_end());
        assert_eq!(shown, expected, "{long}");
        assert!(
            last.x.0 + last.width.0 <= box_width + 0.01,
            "{long}: {last:?}"
        );
        // The ellipsis stands for the rest of the text.
        assert_eq!(last.end as usize, long.len(), "{long}");
    }
}

/// An end ellipsis follows no whitespace on any backend (#4681). The web
/// cuts its clamped line itself, so the rule is its own: at every width the
/// line shows the text up to a word's end or inside a word, never up to a
/// space, and the ellipsis stands against it.
#[test]
fn a_clamped_line_never_ends_in_a_space_before_the_ellipsis() {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    let long = "Cache layer for the catalogue  service and the details of it";
    let (mut word_end, mut inside) = (0, 0);
    for half in 6..=70 {
        let box_width = half as f32 * w / 2.0;
        for max_lines in [1, 2] {
            let t = clamped(long, max_lines);
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(Points(box_width)));
            let layout = engine.layout(&p, size);
            let lines = engine.lines(&layout);
            let last = lines.last().unwrap();
            let shown: String = layout
                .downcast::<WebLayout>()
                .unwrap()
                .runs
                .iter()
                .filter(|r| r.y >= last.y.0 - 0.01)
                .map(|r| r.text.as_str())
                .collect();
            let Some(text) = shown.strip_suffix('…') else {
                continue;
            };
            assert!(
                !text.ends_with(char::is_whitespace),
                "{box_width}pt, {max_lines} lines: {shown:?}"
            );
            // The next character the line cut is a space when the line
            // ends at a word.
            let start = last.start as usize;
            if long[start..]
                .get(text.len()..)
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
            {
                word_end += 1;
            } else {
                inside += 1;
            }
        }
    }
    assert!(
        word_end >= 10 && inside >= 10,
        "{word_end} cuts at a word's end, {inside} inside one: the widths prove nothing"
    );
}

/// What of a link a clamped line shows is the link's, and the ellipsis is
/// no link's: a link the box cuts keeps its drawn characters (a press there
/// is the link's, as on the native backends), one wholly past the box draws
/// none, and the ellipsis standing for either takes no press.
#[test]
fn a_clamped_line_links_only_the_characters_it_shows() {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    // Twenty characters wide: nineteen beside the ellipsis.
    let box_width = 20.0 * w;
    let mut events = EventMask::default();
    events.set(EventKind::Press, true);
    let link_style = ResolvedTextStyle {
        color: Color(0x0000_ffff),
        ..Default::default()
    };
    // (characters before the link, the link's, how many of the link show)
    for (before, linked, shown) in [(4, 30, 15), (25, 8, 0)] {
        let mut t = AttributedText::default();
        t.push(&"A".repeat(before), ResolvedTextStyle::default());
        t.push(&"W".repeat(linked), link_style);
        t.links.push(TextLink {
            start: before as u32,
            end: (before + linked) as u32,
            node: 2,
            events,
            focus_stop: true,
        });
        t.max_lines = 1;
        t.ellipsize = EllipsizeMode::Tail;
        let p = engine.prepare(&t);
        let size = engine.measure(&p, Some(Points(box_width)));
        let layout = engine.layout(&p, size);
        let runs = &layout.downcast::<WebLayout>().unwrap().runs;
        let drawn: String = runs.iter().map(|r| r.text.as_str()).collect();
        let expected = format!("{}{}…", "A".repeat(before.min(19)), "W".repeat(shown));
        assert_eq!(drawn, expected, "{before} + {linked}");
        // ASCII: a run's UTF-16 offsets are its byte offsets.
        let in_links: String = runs
            .iter()
            .flat_map(|r| {
                r.links
                    .iter()
                    .map(|&(from, to, _)| &r.text[from as usize..to as usize])
            })
            .collect();
        assert_eq!(in_links, "W".repeat(shown), "{before} + {linked}");
    }
}

#[test]
fn clamped_truncation_keeps_whole_clusters_and_counts_ellipsis_letter_spacing() {
    let engine = WebTextEngine::default();
    let style = ResolvedTextStyle {
        letter_spacing: Points(4.0),
        ..Default::default()
    };
    let measure_spaced = |s: &str| {
        let mut t = AttributedText::default();
        t.push(s, style);
        engine.measure(&engine.prepare(&t), None).width.0
    };
    let a_w = measure_spaced("A");
    let thumb_w = measure_spaced("👍🏻");
    let ellipsis_w = measure_spaced("…");
    let url_prefix = "https://example.com/👍🏻";
    let url_prefix_w = measure_spaced(url_prefix);

    // `box_width` fits "A" + "…" (both with letter-spacing), not "A" + "👨‍👩‍👧‍👦" + "…".
    // Truncating must drop the whole ZWJ cluster instead of slicing code points out of it,
    // including on long unbroken tokens (> 16 clusters) and non-breaking spaces before `…`.
    for (input, box_width, expected) in [
        ("A👨‍👩‍👧‍👦", a_w + ellipsis_w + 0.5, "A…"),
        ("👍🏻👨‍👩‍👧‍👦", thumb_w + ellipsis_w + 0.5, "👍🏻…"),
        (
            "https://example.com/👍🏻👨‍👩‍👧‍👦/very/long/path/segment",
            url_prefix_w + ellipsis_w + 0.5,
            "https://example.com/👍🏻…",
        ),
        ("A\u{00A0}👨‍👩‍👧‍👦", a_w + ellipsis_w + 0.5, "A…"),
    ] {
        let mut t = AttributedText::default();
        t.push(input, style);
        t.max_lines = 1;
        t.ellipsize = EllipsizeMode::Tail;
        let p = engine.prepare(&t);
        let size = engine.measure(&p, Some(Points(box_width)));
        let layout = engine.layout(&p, size);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 1, "{input}");
        let runs = &layout.downcast::<WebLayout>().unwrap().runs;
        let shown: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(shown, expected, "{input}");
        assert!(
            lines[0].width.0 <= box_width + 0.01,
            "{input}: line overflowed {box_width}: {:?}",
            lines[0]
        );
    }
}

/// A text a line limit cut is named by all of it (`op_t`'s label), as
/// iOS and macOS name theirs, not by the lines left and their `…`;
/// one nothing cut by its runs.
#[test]
fn a_cut_text_is_spoken_whole() {
    let engine = WebTextEngine::default();
    let spoken = |t: &AttributedText, width: f32| {
        let p = engine.prepare(t);
        let size = engine.measure(&p, Some(Points(width)));
        let layout = engine.layout(&p, size);
        layout.downcast::<WebLayout>().unwrap().spoken_label(t)
    };
    let long = "The quick brown fox jumps over the lazy dog";
    assert_eq!(spoken(&clamped(long, 1), 150.0).as_deref(), Some(long));
    assert_eq!(spoken(&clamped(long, 2), 60.0).as_deref(), Some(long));
    // Clipped with no ellipsis, the lines past the limit are cut too.
    let mut clip = clamped(long, 1);
    clip.ellipsize = EllipsizeMode::Clip;
    assert_eq!(spoken(&clip, 150.0).as_deref(), Some(long));
    // Nothing cut: no line limit, or one the text fits in.
    assert_eq!(spoken(&clamped(long, 0), 150.0), None);
    assert_eq!(spoken(&clamped("The quick", 1), 150.0), None);
    // Hidden runs and attachments are not spoken.
    let mut t = clamped("", 1);
    t.push("The quick ", ResolvedTextStyle::default());
    t.push_attachment(
        nsh_core::Size::new(Points(10.0), Points(10.0)),
        ResolvedTextStyle::default(),
    );
    let hidden = ResolvedTextStyle {
        hidden: true,
        ..ResolvedTextStyle::default()
    };
    t.push("secret ", hidden);
    t.push(
        "brown fox jumps over the lazy dog",
        ResolvedTextStyle::default(),
    );
    assert_eq!(
        spoken(&t, 150.0).as_deref(),
        Some("The quick brown fox jumps over the lazy dog")
    );
}

/// Inline views are found among the runs in text order, for the page to read
/// them in their place: not the padding of spans nor hidden views, and those a
/// line limit cut off are still counted.
#[test]
fn inline_views_are_placed_among_the_runs() {
    let engine = WebTextEngine::default();
    let style = ResolvedTextStyle::default();
    let size = nsh_core::Size::new(Points(10.0), Points(10.0));
    let text = |max_lines| {
        let mut t = clamped("", max_lines);
        t.push("Take the ", style);
        t.push_attachment(size, style);
        t.push(" line ", style);
        // The padding of a span.
        t.push_attachment(nsh_core::Size::new(Points(4.0), Points(0.0)), style);
        t.push_attachment(
            size,
            ResolvedTextStyle {
                hidden: true,
                ..style
            },
        );
        t.push("north and then west to ", style);
        t.push_attachment(size, style);
        t
    };
    let places = |t: &AttributedText, width| {
        let p = engine.prepare(t);
        let layout = engine.layout(&p, engine.measure(&p, width));
        let web = layout.downcast::<WebLayout>().unwrap();
        web.inline_views(t)
            .iter()
            .map(|v| v.map(|v| (web.runs[v.run].text.trim().to_owned(), v.side)))
            .collect::<Vec<_>>()
    };
    let views = places(&text(0), None);
    assert_eq!(views.len(), 2);
    assert_eq!(views[0], Some(("Take the".to_owned(), RunSide::After)));
    assert!(
        views[1]
            .as_ref()
            .is_some_and(|(run, side)| run.ends_with("west to") && *side == RunSide::After)
    );
    let cut = places(&text(1), Some(Points(120.0)));
    assert_eq!(cut, [Some(("Take the".to_owned(), RunSide::After)), None]);
    // First in the text, a view comes before the first run.
    let mut first = clamped("", 0);
    first.push_attachment(size, style);
    first.push(" north", style);
    assert_eq!(
        places(&first, None),
        [Some(("north".to_owned(), RunSide::Before))]
    );
    // Alone on the last line, after the break that led to it.
    let mut last = clamped("", 0);
    last.push("north\n", style);
    last.push_attachment(size, style);
    assert_eq!(
        places(&last, None),
        [Some(("north".to_owned(), RunSide::AfterBreak))]
    );
}

/// A clamp whose last line ends its paragraph (a preview holding a line
/// break) is measured with room for the ellipsis `layout` puts after it,
/// so the line's own words are not cut: "First line,…", not "First li…".
#[test]
fn a_clamped_line_ending_its_paragraph_keeps_its_words() {
    let engine = WebTextEngine::default();
    let w = engine
        .measure(&engine.prepare(&clamped("x", 0)), None)
        .width
        .0;
    let box_width = 40.0 * w;
    let t = clamped("First line,\n\nthe second paragraph goes on", 1);
    let p = engine.prepare(&t);
    let size = engine.measure(&p, Some(Points(box_width)));
    assert!(size.width.0 < box_width, "the box hugs its line: {size:?}");
    let layout = engine.layout(&p, size);
    let lines = engine.lines(&layout);
    assert_eq!(lines.len(), 1);
    let shown: String = layout
        .downcast::<WebLayout>()
        .unwrap()
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(shown, "First line,…");
    assert!(
        lines[0].x.0 + lines[0].width.0 <= size.width.0 + 0.01,
        "{:?}",
        lines[0]
    );
}

/// The same without a width (a text sized to its content): the line is
/// measured with its ellipsis too.
#[test]
fn a_clamped_line_ending_its_paragraph_keeps_its_words_without_a_width() {
    let engine = WebTextEngine::default();
    let t = clamped("First line,\n\nthe second paragraph goes on", 1);
    let p = engine.prepare(&t);
    let size = engine.measure(&p, None);
    let layout = engine.layout(&p, size);
    let lines = engine.lines(&layout);
    assert_eq!(lines.len(), 1);
    let shown: String = layout
        .downcast::<WebLayout>()
        .unwrap()
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(shown, "First line,…");
    assert!(
        lines[0].x.0 + lines[0].width.0 <= size.width.0 + 0.01,
        "{:?}",
        lines[0]
    );
}
