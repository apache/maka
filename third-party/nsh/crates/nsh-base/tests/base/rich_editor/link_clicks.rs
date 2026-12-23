//! Link clicks act only where the link's text is drawn, for mouse, touch,
//! read-only, Mod-clicks and lines after wrapping.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::rich_editor::{
    extensions::link::{self as link_ext, LinkOptions, LinkPress},
    state::{ClickEvent, Plugin, PluginKey, PluginSpec, Transaction},
};
use nsh_testing::LayoutText;

use super::*;

type Opened = Arc<Mutex<Vec<LinkPress>>>;

fn paragraph_with_link(before: &str, link: &str, after: &str) -> Value {
    let mut content = Vec::new();
    if !before.is_empty() {
        content.push(json!({"type": "text", "text": before}));
    }
    content.push(json!({
        "type": "text",
        "text": link,
        "marks": [{"type": "link", "attrs": {"href": "https://example.com/docs"}}]
    }));
    if !after.is_empty() {
        content.push(json!({"type": "text", "text": after}));
    }
    json!({"type": "doc", "content": [{"type": "paragraph", "content": content}]})
}

fn paragraph_with_links(links: &[(&str, &str)]) -> Value {
    let content: Vec<Value> = links
        .iter()
        .map(|(text, href)| {
            json!({
                "type": "text",
                "text": text,
                "marks": [{"type": "link", "attrs": {"href": href}}]
            })
        })
        .collect();
    json!({"type": "doc", "content": [{"type": "paragraph", "content": content}]})
}

fn link_session(doc: Value, editable: bool, opened: Opened, extra: Vec<Plugin>) -> EditorSession {
    let schema = schema();
    let mut plugins = markdown(Default::default());
    plugins.extend(starter::plugins(&schema));
    let seen = opened.clone();
    let mut options = LinkOptions::default();
    options.autolink = false;
    options.link_on_paste = false;
    options.open_on_click = true;
    options.enable_click_selection = true;
    options.open = Some(Arc::new(move |press| {
        seen.lock().unwrap().push(press.clone());
        true
    }));
    plugins.extend(link_ext::link(options));
    plugins.extend(extra);
    let doc = schema.node_from_json(&doc).unwrap();
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    session.set_editable(editable);
    session
}

fn link_config(session: EditorSession, os: Os, apple_keyboard: bool, idiom: Idiom) -> EngineConfig {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            HarnessProps {
                session: Some(session.clone()),
            }
        }))
    };
    config.environment.os = os;
    config.environment.apple_keyboard = apple_keyboard;
    config.environment.idiom = idiom;
    config
}

fn start_link(
    doc: Value,
    editable: bool,
    os: Os,
    apple_keyboard: bool,
    idiom: Idiom,
    wrapped: bool,
) -> (Headless, EditorSession, Opened) {
    start_link_with(
        doc,
        editable,
        os,
        apple_keyboard,
        idiom,
        wrapped,
        Vec::new(),
    )
}

fn start_link_with(
    doc: Value,
    editable: bool,
    os: Os,
    apple_keyboard: bool,
    idiom: Idiom,
    wrapped: bool,
    extra: Vec<Plugin>,
) -> (Headless, EditorSession, Opened) {
    let opened: Opened = Arc::default();
    let session = link_session(doc, editable, opened.clone(), extra);
    let config = link_config(session.clone(), os, apple_keyboard, idiom);
    let mut app = if wrapped {
        Headless::start_with_text_engine(config, || super::sizing::ProportionalWrapEngine)
    } else {
        Headless::start(config)
    }
    .expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    (app, session, opened)
}

fn desktop_link(doc: Value, editable: bool) -> (Headless, EditorSession, Opened) {
    start_link(doc, editable, Os::Linux, false, Idiom::Desktop, false)
}

fn phone_link(doc: Value, editable: bool) -> (Headless, EditorSession, Opened) {
    start_link(doc, editable, Os::Ios, true, Idiom::Phone, false)
}

fn open_count(opened: &Opened) -> usize {
    opened.lock().unwrap().len()
}

fn selection(app: &Headless) -> (usize, usize) {
    let line = app
        .screen()
        .texts()
        .into_iter()
        .find_map(|text| text.strip_prefix("Sel ").map(str::to_owned))
        .expect("the selection line");
    let (from, to) = line.split_once('-').unwrap();
    (from.parse().unwrap(), to.parse().unwrap())
}

fn layout_text(app: &Headless, line: &str) -> LayoutText {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find_map(|node| node.text.filter(|text| text.text.text == line))
        .unwrap_or_else(|| panic!("no text {line:?}"))
}

fn char_point_at(app: &Headless, line: &str, char_index: usize, fraction: f32) -> Point<Points> {
    let text = layout_text(app, line);
    let advance = char_advance(&text.text);
    Point::new(
        px(advance * (char_index as f32 + fraction)),
        px(text.content.size.height.0 / 2.0),
    )
}

fn past_line_point(app: &Headless, line: &str) -> Point<Points> {
    let text = layout_text(app, line);
    let advance = char_advance(&text.text);
    Point::new(
        px(advance * (line.chars().count() as f32 + 2.0)),
        px(text.content.size.height.0 / 2.0),
    )
}

fn click(app: &mut Headless, selector: &str, at: Point<Points>) {
    app.wait(Duration::from_millis(600)).unwrap();
    app.press_at(selector, at).unwrap();
}

#[test]
fn clicks_outside_a_trailing_link_only_move_the_caret() {
    let doc = paragraph_with_link("See ", "docs", "");
    let (mut app, _, seen) = desktop_link(doc, false);
    let line = "See docs";
    let selector = format!("text:{line}");
    let right = past_line_point(&app, line);
    let below = Point::new(
        right.x,
        px(layout_text(&app, line).content.size.height.0 + 20.0),
    );
    let below_inside = Point::new(char_point_at(&app, line, 6, 0.5).x, below.y);

    click(&mut app, &selector, right);
    assert_eq!(open_count(&seen), 0, "right of the trailing link opened it");
    see(&mut app, "Sel 9-9");
    assert_eq!(selection(&app), (9, 9));

    click(&mut app, &selector, below);
    assert_eq!(open_count(&seen), 0, "below the paragraph opened the link");
    assert_eq!(selection(&app), (9, 9));

    click(&mut app, &selector, below_inside);
    assert_eq!(open_count(&seen), 0, "below the link opened it");
    let (from, to) = selection(&app);
    assert_eq!(from, to, "the link was selected instead of placing a caret");
}

#[test]
fn clicks_outside_a_leading_link_only_move_the_caret() {
    let doc = paragraph_with_link("", "docs", " here");
    let (mut app, _, seen) = desktop_link(doc, false);
    let line = "docs here";
    let selector = format!("text:{line}");
    let left = char_point_at(&app, line, 0, 0.5);
    let left = Point::new(px(-20.0), left.y);
    let above = Point::new(char_point_at(&app, line, 2, 0.5).x, px(-20.0));
    let after_link = char_point_at(&app, line, 4, 0.2);

    click(&mut app, &selector, left);
    assert_eq!(open_count(&seen), 0, "left margin opened the leading link");
    assert_eq!(selection(&app), (1, 1));

    click(&mut app, &selector, above);
    assert_eq!(open_count(&seen), 0, "above the paragraph opened the link");
    let (from, to) = selection(&app);
    assert_eq!(from, to, "the link was selected instead of placing a caret");

    click(&mut app, &selector, after_link);
    assert_eq!(open_count(&seen), 0, "the space after the link opened it");
    assert_eq!(selection(&app), (5, 5));
}

#[test]
fn adjacent_links_open_on_their_own_glyph_halves() {
    let doc = paragraph_with_links(&[("foo", "https://a.test"), ("bar", "https://b.test")]);
    let (mut app, _, seen) = desktop_link(doc, false);
    let line = "foobar";
    let selector = format!("text:{line}");

    let trailing = char_point_at(&app, line, 2, 0.75);
    click(&mut app, &selector, trailing);
    assert_eq!(open_count(&seen), 1);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://a.test");
    assert_eq!(selection(&app), (1, 4));

    let leading = char_point_at(&app, line, 3, 0.25);
    click(&mut app, &selector, leading);
    assert_eq!(open_count(&seen), 2);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://b.test");
    assert_eq!(selection(&app), (4, 7));
}

#[test]
fn adjacent_one_character_links_keep_their_own_halves() {
    let doc = paragraph_with_links(&[("a", "https://a.test"), ("b", "https://b.test")]);
    let (mut app, _, seen) = desktop_link(doc, false);
    let line = "ab";
    let selector = format!("text:{line}");

    let trailing = char_point_at(&app, line, 0, 0.75);
    click(&mut app, &selector, trailing);
    assert_eq!(open_count(&seen), 1);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://a.test");
    assert_eq!(selection(&app), (1, 2));

    let leading = char_point_at(&app, line, 1, 0.25);
    click(&mut app, &selector, leading);
    assert_eq!(open_count(&seen), 2);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://b.test");
    assert_eq!(selection(&app), (2, 3));
}

#[test]
fn adjacent_links_step_back_over_a_surrogate_pair() {
    let doc = paragraph_with_links(&[("a😀", "https://a.test"), ("bar", "https://b.test")]);
    let (mut app, _, seen) = desktop_link(doc, false);
    let line = "a😀bar";
    let selector = format!("text:{line}");

    let trailing = char_point_at(&app, line, 1, 0.75);
    click(&mut app, &selector, trailing);
    assert_eq!(open_count(&seen), 1);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://a.test");
    assert_eq!(selection(&app), (1, 4));

    let leading = char_point_at(&app, line, 2, 0.25);
    click(&mut app, &selector, leading);
    assert_eq!(open_count(&seen), 2);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://b.test");
    assert_eq!(selection(&app), (4, 7));
}

#[test]
fn adjacent_links_step_back_across_nested_marks() {
    let doc = json!({
        "type": "doc",
        "content": [{
            "type": "paragraph",
            "content": [
                {
                    "type": "text",
                    "text": "foo",
                    "marks": [{"type": "link", "attrs": {"href": "https://a.test"}}]
                },
                {
                    "type": "text",
                    "text": "bar",
                    "marks": [
                        {"type": "link", "attrs": {"href": "https://a.test"}},
                        {"type": "bold"}
                    ]
                },
                {
                    "type": "text",
                    "text": "baz",
                    "marks": [{"type": "link", "attrs": {"href": "https://b.test"}}]
                }
            ]
        }]
    });
    let (mut app, _, seen) = desktop_link(doc, false);
    let line = "foobarbaz";
    let selector = format!("text:{line}");

    let trailing = char_point_at(&app, line, 5, 0.75);
    click(&mut app, &selector, trailing);
    assert_eq!(open_count(&seen), 1);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://a.test");
    assert_eq!(selection(&app), (1, 7));

    let leading = char_point_at(&app, line, 6, 0.25);
    click(&mut app, &selector, leading);
    assert_eq!(open_count(&seen), 2);
    assert_eq!(seen.lock().unwrap().last().unwrap().href, "https://b.test");
    assert_eq!(selection(&app), (7, 10));
}

#[test]
fn links_open_inside_their_glyphs_in_read_only_and_with_mod_click() {
    let doc = paragraph_with_link("See ", "docs", "");
    let line = "See docs";
    let selector = format!("text:{line}");
    let link = (5, 9);
    let glyphs = [(4, 0.25), (6, 0.5), (7, 0.75)];

    let (mut app, _, seen) = desktop_link(doc.clone(), false);
    let mut inside = Vec::new();
    for (n, (index, fraction)) in glyphs.into_iter().enumerate() {
        let at = char_point_at(&app, line, index, fraction);
        inside.push(at);
        click(&mut app, &selector, at);
        assert_eq!(open_count(&seen), n + 1, "inside glyph {index}");
        assert_eq!(selection(&app), link);
    }

    let (mut app, _, seen) = desktop_link(doc, true);
    app.hold_keys("ctrl", true).unwrap();
    for (n, at) in inside.into_iter().enumerate() {
        click(&mut app, &selector, at);
        assert_eq!(open_count(&seen), n + 1, "Mod-click inside glyph {n}");
        assert_eq!(selection(&app), link);
    }
    let right = past_line_point(&app, line);
    click(&mut app, &selector, right);
    assert_eq!(
        open_count(&seen),
        3,
        "Mod-click right of the link opened it"
    );
    assert_eq!(selection(&app), (9, 9));
    app.hold_keys("ctrl", false).unwrap();
}

struct ClickProbe(Arc<Mutex<Vec<usize>>>);

impl PluginSpec for ClickProbe {
    fn key(&self) -> PluginKey {
        PluginKey::new("linkClickProbe")
    }

    fn handle_click(
        &self,
        _: &EditorState,
        pos: usize,
        _: &ClickEvent,
        _: &mut dyn FnMut(Transaction),
    ) -> bool {
        self.0.lock().unwrap().push(pos);
        false
    }
}

#[test]
fn non_link_click_hooks_keep_the_clamped_position() {
    let doc = paragraph_with_link("See ", "docs", "");
    let probe: Arc<Mutex<Vec<usize>>> = Arc::default();
    let (mut app, _, opened) = start_link_with(
        doc,
        false,
        Os::Linux,
        false,
        Idiom::Desktop,
        false,
        vec![Arc::new(ClickProbe(probe.clone()))],
    );
    let line = "See docs";
    let selector = format!("text:{line}");
    let right = past_line_point(&app, line);

    click(&mut app, &selector, right);
    assert_eq!(open_count(&opened), 0);
    assert_eq!(*probe.lock().unwrap(), [9]);
    assert_eq!(selection(&app), (9, 9));
}

#[test]
fn touch_taps_use_the_same_link_bounds() {
    let doc = paragraph_with_link("See ", "docs", "");
    let line = "See docs";
    let selector = format!("text:{line}");
    let link = (5, 9);
    let (mut app, _, seen) = phone_link(doc, false);

    let right = past_line_point(&app, line);
    click(&mut app, &selector, right);
    assert_eq!(open_count(&seen), 0, "a tap right of the link opened it");
    assert_eq!(selection(&app), (9, 9));

    let first = char_point_at(&app, line, 4, 0.25);
    click(&mut app, &selector, first);
    assert_eq!(open_count(&seen), 1, "a tap on the first glyph missed");
    assert_eq!(selection(&app), link);

    let last = char_point_at(&app, line, 7, 0.75);
    click(&mut app, &selector, last);
    assert_eq!(open_count(&seen), 2, "a tap on the last glyph missed");
    assert_eq!(selection(&app), link);
}

#[test]
fn a_wrapped_link_uses_the_drawn_box_of_each_line() {
    const LINK: &str = "0123456789012345678901234567890123456789";
    let doc = paragraph_with_link("", LINK, "");
    let (mut app, _, seen) = start_link(doc, false, Os::Linux, false, Idiom::Desktop, true);
    let selector = format!("text:{LINK}");
    let text = layout_text(&app, LINK);
    assert!(
        text.content.size.height.0 >= 39.5,
        "the link should wrap onto two lines: {:?}",
        text.content.size
    );
    let per_line = (text.content.size.width.0 / 20.0).floor() as usize;
    let second_line = LINK.chars().count() - per_line;
    assert!(second_line > 2, "the second line is too short to test");
    let link = (1, 1 + LINK.chars().count());

    click(&mut app, &selector, Point::new(px(20.0 * 5.5), px(10.0)));
    assert_eq!(open_count(&seen), 1, "the first line missed the link");
    assert_eq!(selection(&app), link);

    click(&mut app, &selector, Point::new(px(20.0 * 4.5), px(30.0)));
    assert_eq!(open_count(&seen), 2, "the second line missed the link");
    assert_eq!(selection(&app), link);

    click(
        &mut app,
        &selector,
        Point::new(px(20.0 * (second_line as f32 + 2.0)), px(30.0)),
    );
    assert_eq!(
        open_count(&seen),
        2,
        "empty space past the wrapped link opened it"
    );
    let end = 1 + LINK.chars().count();
    assert_eq!(selection(&app), (end, end));
}
