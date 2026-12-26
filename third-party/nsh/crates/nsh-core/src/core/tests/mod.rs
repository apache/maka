use std::cell::Cell;

use super::*;
use crate::{
    Color, EventKind, IMAGE_SCALES, ImageScales, StyleValue,
    animation::{AnimationOp, AnimationProp},
    element::{input, modal, screen, stack},
    geometry::{point, px},
};

/// 8pt per char, 16pt per line, wraps at `max_width`. Counts calls.
#[derive(Default)]
struct FakeEngine {
    prepares: Cell<u32>,
    measures: Cell<u32>,
    layouts: Cell<u32>,
    /// [`TextEngine::draws_colors_from_text`].
    colors_at_draw: bool,
    /// [`TextEngine::shapes_across_paint_spans`].
    shapes_across_paint_spans: bool,
    native_input: Cell<bool>,
    /// [`TextEngine::prepares_in_batches`].
    batches: bool,
    /// The sizes of the batches [`TextEngine::prepare_batch`] was given.
    batched: std::cell::RefCell<Vec<usize>>,
}

/// A text engine that records the options its text blocks ask for
/// ([`crate::TextOptions`]).
#[derive(Clone, Default)]
struct IndentEngine {
    indent: std::rc::Rc<std::cell::Cell<Option<Option<Points>>>>,
}

impl TextEngine for IndentEngine {
    type Prepared = ();

    fn prepare(&self, _: &AttributedText) {}

    fn prepare_with(
        &self,
        _: &AttributedText,
        _: &crate::AttachmentAlignments,
        options: &crate::TextOptions,
    ) {
        self.indent.set(Some(options.indent));
    }

    fn measure(&self, _: &(), _: Option<Points>) -> Size<Points> {
        size_pt(10.0, 20.0)
    }

    fn layout(&self, _: &(), _: Size<Points>) -> TextLayout {
        TextLayout(std::sync::Arc::new(()))
    }
}

/// [`FakeEngine`]'s layout: the characters laid out and where its
/// attachments go.
struct FakeLayout {
    chars: usize,
    width: f32,
    points: Vec<Option<Point<Points>>>,
}

impl TextEngine for FakeEngine {
    /// Characters and attachment offsets.
    type Prepared = (usize, Vec<u32>);

    fn prepare(&self, text: &AttributedText) -> (usize, Vec<u32>) {
        self.prepares.set(self.prepares.get() + 1);
        (
            text.text.chars().count(),
            text.attachments.iter().map(|a| a.index).collect(),
        )
    }

    fn measure(&self, &(chars, _): &(usize, Vec<u32>), max_width: Option<Points>) -> Size<Points> {
        self.measures.set(self.measures.get() + 1);
        let w = chars as f32 * 8.0;
        match max_width.map(|m| m.0) {
            Some(max) if w > max && max > 0.0 => size_pt(max, (w / max).ceil() * 16.0),
            _ => size_pt(w, 16.0),
        }
    }

    fn draws_colors_from_text(&self) -> bool {
        self.colors_at_draw
    }

    fn shapes_across_paint_spans(&self) -> bool {
        self.shapes_across_paint_spans
    }

    fn prepares_in_batches(&self) -> bool {
        self.batches
    }

    fn prepare_batch(&self, texts: &[crate::PrepareRequest<'_>]) -> Vec<(usize, Vec<u32>)> {
        self.batched.borrow_mut().push(texts.len());
        texts.iter().map(|t| self.prepare(t.text)).collect()
    }

    fn supports_input_font_features(&self) -> bool {
        !self.native_input.get()
    }

    fn layout(&self, (chars, attachments): &(usize, Vec<u32>), size: Size<Points>) -> TextLayout {
        self.layouts.set(self.layouts.get() + 1);
        // One line; the third attachment on is cut off.
        let points: Vec<Option<Point<Points>>> = attachments
            .iter()
            .enumerate()
            .map(|(i, &at)| {
                (i < 2).then_some(crate::geometry::point(Points(at as f32 * 8.0), Points(2.0)))
            })
            .collect();
        TextLayout(Arc::new(FakeLayout {
            chars: *chars,
            width: size.width.0,
            points,
        }))
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<Point<Points>>> {
        layout
            .downcast::<FakeLayout>()
            .map(|l| l.points.clone())
            .unwrap_or_default()
    }

    fn lines(&self, layout: &TextLayout) -> Vec<crate::TextLine> {
        let layout = layout.downcast::<FakeLayout>().unwrap();
        let columns = (layout.width / 8.0).floor().max(1.0) as usize;
        (0..layout.chars)
            .step_by(columns)
            .enumerate()
            .map(|(row, start)| crate::TextLine {
                start: start as u32,
                end: (start + columns).min(layout.chars) as u32,
                y: px(row as f32 * 16.0),
                height: px(16.0),
                ..crate::TextLine::default()
            })
            .collect()
    }
}

/// What the core hands JS, with Rust components' events, lazy children and
/// calls' results as the native events JS once heard (`$children`,
/// `$return` with `{ c, v }` or `{ c, e }`), their data as JSON.
fn js_events<M: TextEngine>(c: &mut Core<M>) -> Vec<(NodeId, EventKind, EventPayload)> {
    use crate::element::{JsEvent, json_host};
    let mut events = Vec::new();
    c.take_events(&mut events);
    let native = |id, name: &str, data| {
        (
            id,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        )
    };
    events
        .into_iter()
        .filter_map(|e| {
            Some(match e {
                JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } => {
                    c.component_layout(host, id, &listener, frame);
                    return None;
                }
                JsEvent::Event(id, kind, payload) => (id, kind, payload),
                JsEvent::Component { host, event } => native(
                    host,
                    event.name(),
                    json_host::event_data(&*event).unwrap_or(serde_json::Value::Null),
                ),
                JsEvent::Children { host, wanted } => {
                    native(host, "$children", crate::JsonValue::Bool(wanted))
                }
                JsEvent::Render {
                    host,
                    prop,
                    key,
                    value,
                    ..
                } => native(
                    host,
                    "$render",
                    serde_json::json!({
                        "prop": prop,
                        "key": key.as_str(),
                        "value": json_host::render_value(&*value),
                    }),
                ),
                JsEvent::Unrender { host, prop, key } => native(
                    host,
                    "$unrender",
                    serde_json::json!({ "prop": prop, "key": key.as_str() }),
                ),
                JsEvent::Rows(ids) => native(ROOT_ID, "$rows", serde_json::json!(ids)),
                JsEvent::Typed { .. } => return None,
                JsEvent::Reply { call, result } => native(
                    ROOT_ID,
                    "$return",
                    match json_host::result(result) {
                        Ok(v) => serde_json::json!({ "c": call, "v": v }),
                        Err(e) => serde_json::json!({ "c": call, "e": e }),
                    },
                ),
            })
        })
        .collect()
}

/// Prop `name` of a Rust component of props `P`, from JS value `value`
/// (converted as JS's assignment does).
fn rust_prop<P: crate::element::Props>(
    name: &'static str,
    value: Option<crate::JsonValue>,
) -> Prop {
    let specs = P::spec(&mut crate::element::TsTypes::default());
    let decode = specs
        .iter()
        .find(|p| p.name == name)
        .and_then(|p| p.decode)
        .expect("a value prop");
    Prop::RustProp(
        name,
        value.map(|v| crate::element::json_host::decode(decode, v).expect("the value converts")),
    )
}

fn core() -> Core<FakeEngine> {
    let mut c = Core::new(FakeEngine::default(), size_pt(320.0, 480.0));
    c.set_tokens(crate::element::tokens::sample());
    c
}

/// The tokens of a theme file of the tests' own format, `{ "key":
/// "#rrggbb", … }` over the sample's (`None`: the sample's): the core reads
/// `uiTheme` with what a UI set brings.
fn test_tokens(json: Option<&str>) -> Result<(crate::element::Tokens, Vec<String>), String> {
    let mut tokens = crate::element::tokens::sample();
    let Some(json) = json else {
        return Ok((tokens, Vec::new()));
    };
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    for (key, value) in value.as_object().ok_or("not an object")? {
        let color = value.as_str().and_then(Color::parse).ok_or("not a color")?;
        tokens.set_color(key, color.into());
    }
    Ok((tokens, Vec::new()))
}

/// Tokens with just `colors`.
fn tokens_with(colors: &[(&str, crate::element::AdaptiveColor)]) -> crate::element::Tokens {
    let mut tokens = crate::element::Tokens::default();
    for (key, color) in colors {
        tokens.set_color(key, *color);
    }
    tokens
}

/// Color token `key` of the tokens apps have.
fn token(key: &str) -> crate::element::AdaptiveColor {
    crate::element::tokens::sample().color(key).unwrap()
}

fn style(props: &[(&str, StyleValue<'_>)]) -> Box<Style> {
    let mut s = Style::default();
    for &(k, v) in props {
        s.set(k, v).unwrap();
    }
    Box::new(s)
}

fn style_op(id: NodeId, props: &[(&str, StyleValue<'_>)]) -> Op {
    let mut style = Box::<Style>::default();
    let mut patch = StylePatch::default();
    for &(k, v) in props {
        patch.set(&mut style, k, v).unwrap();
    }
    Op::SetStyle { id, style, patch }
}

fn apply<M: TextEngine>(core: &mut Core<M>, ops: Vec<Op>) {
    for op in ops {
        core.apply(op).unwrap();
    }
}

fn frame_of(batch: &MountBatch, id: NodeId) -> Option<Bounds<Points>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Frame { id: i, frame } if *i == id => Some(*frame),
        _ => None,
    })
}

/// A column styled `column` whose width comes from its content, in a parent
/// that does not stretch it, around a row or column with text: the frames of
/// the column and of the text.
fn max_width_column(
    column: &[(&str, StyleValue<'_>)],
    row: bool,
    chars: usize,
) -> (Option<Bounds<Points>>, Option<Bounds<Points>>) {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 7,
            tag: Tag::View,
        },
        style_op(7, &[("alignItems", StyleValue::Str("flex-start"))]),
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(2, column),
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(
            3,
            &[(
                "flexDirection",
                StyleValue::Str(if row { "row" } else { "column" }),
            )],
        ),
        Op::Create {
            id: 6,
            tag: Tag::View,
        },
        style_op(
            6,
            &[("width", StyleValue::Number(if row { 40.0 } else { 0.0 }))],
        ),
        Op::Create {
            id: 4,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 5,
            text: "x".repeat(chars),
        },
    ];
    if row {
        ops.push(style_op(4, &[("flex", StyleValue::Number(1.0))]));
    }
    for (parent, child) in [(4, 5), (3, 6), (3, 4), (2, 3), (7, 2), (ROOT_ID, 7)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    (frame_of(&batch, 2), frame_of(&batch, 4))
}

/// The attributed text of the first `Text` item in `batch`.
fn text_item(batch: &MountBatch) -> Option<Arc<AttributedText>> {
    batch.items.iter().find_map(|i| match i {
        MountItem::Text { text, .. } => Some(text.clone()),
        _ => None,
    })
}

/// `<Text>a <Text visibility={hidden} red pressable>b<Text bold>c</Text></Text> d</Text>`.
fn hidden_span_ops(hidden: bool) -> Vec<Op> {
    let visibility = if hidden { "hidden" } else { "visible" };
    vec![
        Op::Create {
            id: 2,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 3,
            text: "a ".into(),
        },
        Op::Create {
            id: 4,
            tag: Tag::Text,
        },
        style_op(
            4,
            &[
                ("visibility", StyleValue::Str(visibility)),
                ("color", StyleValue::Str("#ff0000")),
                ("backgroundColor", StyleValue::Str("#00ff00")),
            ],
        ),
        Op::Listen {
            id: 4,
            event: EventKind::Press,
            enabled: true,
        },
        Op::CreateText {
            id: 5,
            text: "b".into(),
        },
        Op::Create {
            id: 6,
            tag: Tag::Text,
        },
        style_op(6, &[("fontWeight", StyleValue::Str("bold"))]),
        Op::CreateText {
            id: 7,
            text: "c".into(),
        },
        Op::CreateText {
            id: 8,
            text: " d".into(),
        },
        Op::Insert {
            parent: 6,
            child: 7,
            before: None,
        },
        Op::Insert {
            parent: 4,
            child: 5,
            before: None,
        },
        Op::Insert {
            parent: 4,
            child: 6,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: 8,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ]
}

/// A text block (10) of three words, each a span of its own (12, 14, 16;
/// their raw texts 13, 15, 17), on an engine that draws colors from the
/// text or not; `ops` run before the block's first commit.
fn three_words(colors_at_draw: bool, ops: Vec<Op>) -> Core<FakeEngine> {
    three_words_with(colors_at_draw, false, ops)
}

fn three_words_with(
    colors_at_draw: bool,
    shapes_across_paint_spans: bool,
    ops: Vec<Op>,
) -> Core<FakeEngine> {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw,
            shapes_across_paint_spans,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    let mut block = vec![Op::Create {
        id: 10,
        tag: Tag::Text,
    }];
    for (i, word) in ["fade ", "in ", "words"].into_iter().enumerate() {
        let (span, raw) = (12 + i as u32 * 2, 13 + i as u32 * 2);
        block.extend([
            Op::Create {
                id: span,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: raw,
                text: word.into(),
            },
            Op::Insert {
                parent: span,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent: 10,
                child: span,
                before: None,
            },
        ]);
    }
    block.push(Op::Insert {
        parent: ROOT_ID,
        child: 10,
        before: None,
    });
    block.extend(ops);
    apply(&mut c, block);
    c
}

/// The text block 10 mounted in `batch`: its text, layout and content box.
fn mounted_words(batch: &MountBatch) -> Option<(Arc<AttributedText>, TextLayout, Bounds<Points>)> {
    batch.items.iter().find_map(|i| match i {
        MountItem::Text {
            id: 10,
            text,
            layout,
            content,
        } => Some((text.clone(), layout.clone(), *content)),
        _ => None,
    })
}

/// How many times the engine typeset, measured and laid out a text.
fn engine_counts(c: &Core<FakeEngine>) -> (u32, u32, u32) {
    let e = &c.text_engine;
    (e.prepares.get(), e.measures.get(), e.layouts.get())
}

/// A text block `id` showing `text` (its raw text is `id + 1`), in the root.
fn text_block(id: u32, text: &str) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::Text },
        Op::CreateText {
            id: id + 1,
            text: text.into(),
        },
        Op::Insert {
            parent: id,
            child: id + 1,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: id,
            before: None,
        },
    ]
}

/// The layout mounted for text block `id` in `batch`.
fn layout_of(batch: &MountBatch, id: u32) -> Option<TextLayout> {
    batch.items.iter().find_map(|i| match i {
        MountItem::Text { id: at, layout, .. } if *at == id => Some(layout.clone()),
        _ => None,
    })
}

/// A fixed-box text block `id` (its raw text is `id + 1`).
fn boxed_text(id: u32, text: &str) -> Vec<Op> {
    styled_boxed_text(id, text, &[])
}

/// `boxed_text` with more style (a style op replaces the whole style).
fn styled_boxed_text(id: u32, text: &str, more: &[(&str, StyleValue<'_>)]) -> Vec<Op> {
    let mut ops = text_block(id, text);
    let mut props = vec![
        ("width", StyleValue::Number(120.0)),
        ("height", StyleValue::Number(16.0)),
    ];
    props.extend_from_slice(more);
    ops.push(style_op(id, &props));
    ops
}

fn decoration(line: &'static str) -> (&'static str, StyleValue<'static>) {
    ("textDecorationLine", StyleValue::Str(line))
}

mod rgba_image_sizes;

/// A scroll view 236 points long on its axis with 8 points of padding
/// around one child `child` long, and `extra` ops after.
fn padded_scroll(horizontal: bool, child: f32, extra: Vec<Op>) -> Core<FakeEngine> {
    let (main, cross) = if horizontal {
        ("width", "height")
    } else {
        ("height", "width")
    };
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(
            2,
            &[
                (main, StyleValue::Number(236.0)),
                (cross, StyleValue::Number(100.0)),
                ("padding", StyleValue::Number(8.0)),
            ],
        ),
        Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(horizontal),
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(
            3,
            &[
                (main, StyleValue::Number(child)),
                ("flexShrink", StyleValue::Number(0.0)),
            ],
        ),
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
    ];
    ops.extend(extra);
    apply(&mut c, ops);
    c
}

fn scroll_content_size(batch: &MountBatch, id: NodeId) -> Option<Size<Points>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ScrollContent { id: i, size } if *i == id => Some(*size),
        _ => None,
    })
}

/// Plays JS: creates a cell per new slot, renders a fixed-height
/// row for each bind and confirms the index; the overscan too, as an
/// engine with time to spare does.
fn render_binds(
    c: &mut Core<FakeEngine>,
    next_id: &mut u32,
    cells: &mut Vec<u32>,
    row_height: f32,
) -> usize {
    render_list_binds(c, next_id, cells, row_height, usize::MAX)
}

/// [`render_binds`] with at most `paced` of the overscan's waiting binds,
/// as an engine short of time.
fn render_list_binds(
    c: &mut Core<FakeEngine>,
    next_id: &mut u32,
    cells: &mut Vec<u32>,
    row_height: f32,
    paced: usize,
) -> usize {
    render_sized_binds(c, next_id, cells, &|_| row_height, paced)
}

/// [`render_list_binds`] with row `index` `row_height(index)` points
/// tall.
fn render_sized_binds(
    c: &mut Core<FakeEngine>,
    next_id: &mut u32,
    cells: &mut Vec<u32>,
    row_height: &dyn Fn(u32) -> f32,
    paced: usize,
) -> usize {
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(paced, &mut binds);
    let mut count = 0;
    for bind in binds {
        for (slot, index) in bind.binds {
            count += 1;
            while cells.len() <= slot as usize {
                let id = *next_id;
                *next_id += 1;
                apply(
                    c,
                    vec![
                        Op::Create { id, tag: Tag::Cell },
                        Op::SetProp {
                            id,
                            prop: Prop::Slot(CellSlot::Item(cells.len() as u32)),
                        },
                        Op::Insert {
                            parent: bind.list,
                            child: id,
                            before: None,
                        },
                    ],
                );
                cells.push(id);
            }
            // New content for the item, then the confirmation, as the
            // runtime does.
            let cell = cells[slot as usize];
            c.apply(style_op(
                cell,
                &[("height", StyleValue::Number(row_height(index)))],
            ))
            .unwrap();
            c.apply(Op::SetProp {
                id: cell,
                prop: Prop::CellIndex(index),
            })
            .unwrap();
        }
    }
    count
}

/// The node id of the cell list `id` has showing item `index`.
fn cell_showing(c: &Core<FakeEngine>, id: NodeId, index: u32) -> NodeId {
    let list = c.nodes[c.key(id).unwrap() as usize].list.as_ref().unwrap();
    let slot = list
        .slots
        .iter()
        .find(|slot| slot.index == Some(index))
        .expect("the item is bound");
    assert_ne!(slot.cell, u32::MAX, "the cell is made");
    c.nodes[slot.cell as usize].id
}

/// Plays a list's scroll view on the platform: applies the scrolls the
/// core sends it, clamped to its content, counting them as a platform
/// does.
#[derive(Default)]
struct ScrollingPlatform {
    y: f32,
    applied: u32,
    content: f32,
}

impl ScrollingPlatform {
    /// Applies what `batch` sends list `id` of `viewport` points;
    /// whether it scrolled.
    fn apply(&mut self, batch: &MountBatch, id: NodeId, viewport: f32) -> bool {
        let mut scrolled = false;
        for item in &batch.items {
            match item {
                MountItem::ScrollContent { id: i, size } if *i == id => {
                    self.content = size.height.0;
                }
                MountItem::ScrollBy { id: i, dy, .. } if *i == id => {
                    self.y += dy.0;
                    self.applied += 1;
                    scrolled = true;
                }
                MountItem::Command {
                    id: i,
                    command: Command::ScrollTo { y, .. },
                } if *i == id => {
                    self.y = y.0;
                    self.applied += 1;
                    scrolled = true;
                }
                _ => {}
            }
            self.y = self.y.clamp(0.0, (self.content - viewport).max(0.0));
        }
        scrolled
    }

    /// Commits and renders the rows list 2 binds, row `index`
    /// `row_height(index)` tall, reporting the scrolls it applies, until
    /// nothing changes.
    fn settle(
        &mut self,
        c: &mut Core<FakeEngine>,
        next_id: &mut u32,
        cells: &mut Vec<u32>,
        row_height: &dyn Fn(u32) -> f32,
    ) {
        for _ in 0..50 {
            let batch = c.commit();
            let scrolled = batch.as_ref().is_some_and(|b| self.apply(b, 2, 400.0));
            if scrolled {
                c.set_scroll_offset(2, point(px(0.0), px(self.y)), self.applied);
            }
            let bound = render_sized_binds(c, next_id, cells, row_height, usize::MAX);
            if batch.is_none() && !scrolled && bound == 0 {
                return;
            }
        }
        panic!("the list never settled");
    }
}

/// What `ref.measureScrollPosition()` of node `id` answers.
fn scroll_position(c: &mut Core<FakeEngine>, id: NodeId) -> crate::JsonValue {
    c.apply(Op::Command {
        id,
        command: Command::MeasureScrollPosition { call: 7 },
    })
    .unwrap();
    c.commit();
    js_events(c)
        .into_iter()
        .find_map(|(_, _, payload)| match payload {
            EventPayload::Native { name, data } if &*name == "$return" && data["c"] == 7 => {
                Some(data["v"].clone())
            }
            _ => None,
        })
        .expect("an answer")
}

/// The row list 2 lays out at content offset `y`, and how far into it
/// `y` is, from the frames of its cells.
fn row_laid_out_at(c: &Core<FakeEngine>, y: f32) -> (u32, f32) {
    let list = c.nodes[c.key(2).unwrap() as usize].list.as_ref().unwrap();
    list.slots
        .iter()
        .filter_map(|s| s.ready().map(|index| (index, s.cell)))
        .find_map(|(index, cell)| {
            let frame = c.nodes[cell as usize].frame;
            let (top, height) = (frame.origin.y.0, frame.size.height.0);
            (top <= y && y < top + height).then_some((index, y - top))
        })
        .expect("a row at the offset")
}

/// Whether `batch` last hid view `id` from sight (`visibility: hidden`)
/// and from screen readers, if it sent either.
fn hidden_in(batch: &MountBatch, id: NodeId) -> (Option<bool>, Option<bool>) {
    let style = batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewStyle { id: i, style } if *i == id => Some(style.hidden),
        _ => None,
    });
    let props = batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { id: i, props } if *i == id => Some(props.accessibility.hidden),
        _ => None,
    });
    (style, props)
}

/// A list of 1000 rows estimated at 50 pt in a 400 pt viewport.
fn thousand_rows(c: &mut Core<FakeEngine>) {
    apply(
        c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1000),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
}

mod reclaimed_cells;

/// A list of 100 rows estimated at 50 pt in a 400 pt viewport.
fn estimated_list(c: &mut Core<FakeEngine>) {
    apply(
        c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(100),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
}

/// Where list 2 is after `batch`: from `start`, its `ScrollTo` commands
/// and `ScrollBy` items in order.
fn scrolled(batch: &MountBatch, start: f32) -> f32 {
    batch.items.iter().fold(start, |at, item| match item {
        MountItem::Command {
            id: 2,
            command: Command::ScrollTo { y, .. },
        } => y.0,
        MountItem::ScrollBy { id: 2, dy, .. } => at + dy.0,
        _ => at,
    })
}

/// List 2 (follow_end 80 pt) at its end, then its last row grows by
/// 300 pt, under its own layout animation when `revealing`: where the list
/// is after that commit, and the end it could follow to.
fn last_row_grows_at_end(revealing: bool) -> (f32, f32) {
    let mut c = core();
    estimated_list(&mut c);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FollowEnd(Some(px(80.0)), false),
        }],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    let mut at = scrolled(&c.commit().unwrap(), 0.0);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
    c.commit();
    assert_eq!(at, 100.0 * 50.0 - 400.0, "at the end");
    // The cell placed last shows the last row.
    let last = *cells
        .iter()
        .max_by(|&&a, &&b| {
            let y = |id| c.nodes[c.key(id).unwrap() as usize].frame.origin.y.0;
            y(a).total_cmp(&y(b))
        })
        .unwrap();
    let mut ops = vec![style_op(last, &[("height", StyleValue::Number(350.0))])];
    if revealing {
        ops.push(Op::Command {
            id: last,
            command: Command::LayoutAnimation(crate::LayoutAnimation {
                update: Some(crate::LayoutTransition::new(
                    crate::LayoutCurve::FittedSpring { damping_ratio: 1.0 },
                    265.0,
                )),
                ..Default::default()
            }),
        });
    }
    apply(&mut c, ops);
    let after = c.commit().map_or(at, |b| scrolled(&b, at));
    (after, 100.0 * 50.0 + 300.0 - 400.0)
}

/// List 2 (follow_end 80 pt, `animated` as given) at its end with 100
/// rows of 50 pt; returns the core and the cell showing the last row.
fn list_following_its_end(animated: bool) -> (Core<FakeEngine>, u32) {
    let mut c = core();
    estimated_list(&mut c);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FollowEnd(Some(px(80.0)), animated),
        }],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    let mut at = scrolled(&c.commit().unwrap(), 0.0);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
    c.commit();
    assert_eq!(at, 100.0 * 50.0 - 400.0, "at the end");
    let last = *cells
        .iter()
        .max_by(|&&a, &&b| {
            let y = |id| c.nodes[c.key(id).unwrap() as usize].frame.origin.y.0;
            y(a).total_cmp(&y(b))
        })
        .unwrap();
    (c, last)
}

/// List 2's scrolls in the commit after the last row (`cell`) becomes
/// `height` tall: its `ScrollTo` commands (offset, animated) and its
/// `ScrollBy` items.
fn last_row_resized(
    c: &mut Core<FakeEngine>,
    cell: u32,
    height: f32,
) -> (Vec<(f32, bool)>, Vec<f32>) {
    apply(
        c,
        vec![style_op(cell, &[("height", StyleValue::Number(height))])],
    );
    let (mut to, mut by) = (Vec::new(), Vec::new());
    for item in c.commit().map(|b| b.items).unwrap_or_default() {
        match item {
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { y, animated, .. },
            } => to.push((y.0, animated)),
            MountItem::ScrollBy { id: 2, dy, .. } => by.push(dy.0),
            _ => {}
        }
    }
    (to, by)
}

/// The animated `ScrollTo`s for list 2 in `batch`.
fn scroll_tos(batch: &MountBatch) -> Vec<f32> {
    batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { y, animated, .. },
            } => {
                assert!(animated);
                Some(y.0)
            }
            _ => None,
        })
        .collect()
}

fn input_core() -> Core<FakeEngine> {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Placeholder("Name".into()),
            },
            style_op(2, &[("padding", StyleValue::Number(6.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c
}

/// An input with `style`, in a row with `flex: 1` when `flex`, or alone, in a
/// view its content sizes.
fn hugged_input(style: &[(&str, StyleValue<'_>)], flex: bool) -> Core<FakeEngine> {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 7,
            tag: Tag::View,
        },
        style_op(7, &[("alignItems", StyleValue::Str("flex-start"))]),
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(3, &[("flexDirection", StyleValue::Str("row"))]),
        Op::Create {
            id: 2,
            tag: Tag::Input,
        },
        style_op(2, style),
    ];
    if flex {
        ops.push(style_op(2, &[("flex", StyleValue::Number(1.0))]));
    }
    for (parent, child) in [(3, 2), (7, 3), (ROOT_ID, 7)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    c
}

fn insert_items(batch: &MountBatch) -> Vec<(NodeId, NodeId, Option<NodeId>)> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Insert {
                parent,
                child,
                before,
            } => Some((*parent, *child, *before)),
            _ => None,
        })
        .collect()
}

/// A region (2) over a view after it (4) and a fixed board (6) whose row
/// (8) changes too: what each frame item of `batch` animates with.
fn scoped_layout_commit(root_too: bool) -> Vec<(NodeId, Option<crate::LayoutTransition>)> {
    let mut c = core();
    let mut ops = Vec::new();
    for (id, parent, height) in [(2, 1, 10.0), (4, 1, 10.0), (6, 1, 40.0), (8, 6, 10.0)] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, &[("height", StyleValue::Number(height))]));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    let spring = crate::LayoutTransition::new(
        crate::LayoutCurve::FittedSpring { damping_ratio: 1.0 },
        265.0,
    );
    let mut ops = vec![
        style_op(2, &[("height", StyleValue::Number(30.0))]),
        style_op(8, &[("height", StyleValue::Number(20.0))]),
        Op::Command {
            id: 2,
            command: Command::LayoutAnimation(crate::LayoutAnimation {
                update: Some(spring),
                ..Default::default()
            }),
        },
    ];
    if root_too {
        ops.push(Op::Command {
            id: 1,
            command: Command::LayoutAnimation(crate::LayoutAnimation::EASE_IN_EASE_OUT),
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let mut current = None;
    let mut frames = Vec::new();
    for item in &batch.items {
        match item {
            MountItem::LayoutAnimation(a) => current = a.update,
            MountItem::Frame { id, .. } => frames.push((*id, current)),
            _ => {}
        }
    }
    frames
}

/// The relations of one view's last `ViewProps` in `batch`: its active
/// descendant and what it controls.
fn relations_in(batch: &MountBatch, id: NodeId) -> Option<(Option<NodeId>, Option<NodeId>)> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { id: at, props } if *at == id => Some((
            props.accessibility.active_descendant,
            props.accessibility.controls.first().copied(),
        )),
        _ => None,
    })
}

fn controls_op(id: NodeId, targets: &[NodeId]) -> Op {
    let t = targets
        .iter()
        .copied()
        .map(crate::element::ElementTarget::of_node)
        .collect();
    Op::SetProp {
        id,
        prop: Prop::Accessibility(AccessibilityProp::Controls(t)),
    }
}

fn a11y_in(batch: &MountBatch, id: NodeId) -> Option<&crate::Accessibility> {
    batch.items.iter().rev().find_map(|item| match item {
        MountItem::ViewProps { id: at, props } if *at == id => Some(&props.accessibility),
        _ => None,
    })
}

fn add_root_node(id: NodeId, tag: Tag) -> Vec<Op> {
    vec![
        Op::Create { id, tag },
        Op::Insert {
            parent: ROOT_ID,
            child: id,
            before: None,
        },
    ]
}

/// The description and the view `accessibilityDescribedBy` names in one
/// view's last `ViewProps` in `batch`.
fn described_in(batch: &MountBatch, id: NodeId) -> Option<(Option<String>, Option<NodeId>)> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { id: at, props } if *at == id => Some((
            props
                .accessibility
                .description
                .as_deref()
                .map(str::to_owned),
            props.accessibility.described_by,
        )),
        _ => None,
    })
}

/// The scroll view a view's `ios={{ scrollEdgeElement }}` names, as the
/// platform gets it in the view's props (the last ones in `batch`).
fn scroll_edge_in(batch: &MountBatch, id: NodeId) -> Option<Option<crate::ScrollEdgeElement>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { id: at, props } if *at == id => Some(props.scroll_edge_element),
        _ => None,
    })
}

fn class_op(id: NodeId, classes: &str) -> Op {
    Op::SetProp {
        id,
        prop: Prop::Class(classes.into()),
    }
}

fn view_style_of(batch: &MountBatch, id: NodeId) -> Option<ViewStyle> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewStyle { id: i, style } if *i == id => Some((**style).clone()),
        _ => None,
    })
}

fn view_with_classes(c: &mut Core<FakeEngine>, id: NodeId, classes: &str) {
    apply(
        c,
        vec![
            Op::Create { id, tag: Tag::View },
            class_op(id, classes),
            Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ],
    );
}

/// A JS value for the host decoders in these tests, with the shapes they
/// read: objects of fields, arrays, strings, numbers, booleans and null.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    dead_code,
    reason = "a test input implements the whole HostInput trait"
)]
enum HostTestValue<'a> {
    Null,
    Bool(bool),
    Number(f64),
    String(&'a str),
    Object(Vec<(&'a str, HostTestValue<'a>)>),
    Array(Vec<HostTestValue<'a>>),
}

impl<'a> HostTestValue<'a> {
    fn object(fields: impl IntoIterator<Item = (&'a str, HostTestValue<'a>)>) -> Self {
        Self::Object(fields.into_iter().collect())
    }
}

struct HostTestList<'a>(Vec<HostTestValue<'a>>);

impl<'a> crate::js::host::HostList for HostTestList<'a> {
    type Item = HostTestValue<'a>;

    fn len(&self) -> usize {
        self.0.len()
    }

    fn item(&self, index: usize) -> Option<Self::Item> {
        self.0.get(index).cloned()
    }
}

impl<'a> crate::js::host::HostInput for HostTestValue<'a> {
    type List = HostTestList<'a>;

    fn is_nullish(&self) -> bool {
        matches!(self, Self::Null)
    }

    fn is_object(&self) -> bool {
        matches!(self, Self::Object(_) | Self::Array(_))
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    fn as_number(&self) -> Option<f64> {
        match self {
            Self::Number(v) => Some(*v),
            _ => None,
        }
    }

    fn as_string(&self) -> Option<String> {
        match self {
            Self::String(v) => Some((*v).to_owned()),
            _ => None,
        }
    }

    fn field(&self, key: &str) -> Option<Self> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.clone()),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<Self::List> {
        match self {
            Self::Array(items) => Some(HostTestList(items.clone())),
            _ => None,
        }
    }

    fn entries(&self) -> Vec<(String, Self)> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(v) => *v,
            Self::Number(v) => *v != 0.0 && !v.is_nan(),
            Self::String(v) => !v.is_empty(),
            Self::Object(_) | Self::Array(_) => true,
        }
    }
}

/// Views of `(id, parent, classes)` made and inserted in order.
fn views_in(c: &mut Core<FakeEngine>, views: &[(NodeId, NodeId, &str)]) {
    let mut ops = Vec::new();
    for &(id, parent, classes) in views {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(class_op(id, classes));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(c, ops);
}

/// The opacity `batch` restyles view `id` to, if it does.
fn opacity_of(batch: &Option<MountBatch>, id: NodeId) -> Option<f32> {
    batch
        .as_ref()
        .and_then(|b| view_style_of(b, id))
        .map(|s| s.opacity)
}

/// A control (2), already pressed, and a view (5) out of it.
fn pressed_control() -> Core<FakeEngine> {
    let mut c = core();
    view_with_classes(&mut c, 2, "group/held");
    view_with_classes(&mut c, 5, "h-8");
    c.commit().unwrap();
    c.set_states(2, crate::tailwind::state::PRESSED);
    c.commit();
    c
}

/// Part 3 with `classes`, holding view 4 with `inner`, joins control 2;
/// `projected`: it shows the control's press from the start.
fn part_joins(c: &mut Core<FakeEngine>, classes: &str, inner: &str, projected: bool) {
    let mut ops = vec![
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        class_op(3, classes),
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        class_op(4, inner),
        Op::Insert {
            parent: 3,
            child: 4,
            before: None,
        },
    ];
    if projected {
        ops.push(Op::SetProp {
            id: 3,
            prop: Prop::ProjectedActive(Some("held")),
        });
    }
    ops.push(Op::Insert {
        parent: 2,
        child: 3,
        before: None,
    });
    apply(c, ops);
}

/// A style patch of `decls` (`activeStyle={{ … }}`).
fn patch(decls: &[(&str, crate::StyleValue<'_>)]) -> Option<std::rc::Rc<crate::StylePatch>> {
    let mut style = crate::Style::default();
    let mut patch = crate::StylePatch::default();
    for (key, value) in decls {
        patch.set(&mut style, key, *value).unwrap();
    }
    Some(std::rc::Rc::new(patch))
}

/// A view and the views inside it, `id`'s first: (id, parent, classes).
fn views(c: &mut Core<FakeEngine>, views: &[(NodeId, NodeId, &str)]) {
    let mut ops = Vec::new();
    for &(id, parent, classes) in views {
        ops.push(Op::Create { id, tag: Tag::View });
        if !classes.is_empty() {
            ops.push(class_op(id, classes));
        }
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(c, ops);
}

/// The items each step of Tab sends, through `n` focusable views in a
/// frame that reads `focus-within:`: the focus coming in, then moving
/// from view to view (the new one's focus reported first, then the old
/// one's blur), then reported again where it is.
fn tab_steps(n: usize) -> Vec<usize> {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    let ids: Vec<NodeId> = (0..n as NodeId).map(|i| 4 + 2 * i).collect();
    let mut tree = vec![(2, ROOT_ID, "opacity-50 focus-within:opacity-100")];
    tree.extend(ids.iter().map(|&id| (id, 2, "h-8")));
    views(&mut c, &tree);
    c.commit();
    let mut steps = Vec::new();
    let count = |c: &mut Core<FakeEngine>| c.commit().map_or(0, |b| b.items.len());
    c.set_states(ids[0], FOCUSED);
    steps.push(count(&mut c));
    for pair in ids.windows(2) {
        c.set_states(pair[1], FOCUSED);
        c.set_states(pair[0], 0);
        steps.push(count(&mut c));
    }
    c.set_states(ids[n - 1], FOCUSED);
    steps.push(count(&mut c));
    steps
}

/// Whether view `id` is in the `FOCUS_VISIBLE` state.
fn focus_visible(c: &Core<FakeEngine>, id: NodeId) -> bool {
    let key = c.key(id).unwrap();
    c.nodes[key as usize].states & crate::tailwind::state::FOCUS_VISIBLE != 0
}

/// One line of characters 8pt wide, where each attachment takes its own
/// width (as CoreText's run delegates do): a text's width follows its
/// attachments'.
struct AttachmentWidthEngine;

impl TextEngine for AttachmentWidthEngine {
    type Prepared = f32;

    fn prepare(&self, text: &AttributedText) -> f32 {
        let chars = text.text.chars().count() - text.attachments.len();
        chars as f32 * 8.0 + text.attachments.iter().map(|a| a.width.0).sum::<f32>()
    }

    fn measure(&self, w: &f32, _: Option<Points>) -> Size<Points> {
        size_pt(*w, 16.0)
    }

    fn layout(&self, _: &f32, _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

/// Views `ids` in a chain, the first under `under`, each under the one
/// before.
fn chain(c: &mut Core<FakeEngine>, under: NodeId, ids: std::ops::Range<NodeId>) {
    let mut parent = under;
    for id in ids {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        c.apply(Op::Insert {
            parent,
            child: id,
            before: None,
        })
        .unwrap();
        parent = id;
    }
}

/// View 2 under the root holding views 3 and 4, then `n` views each
/// inserted by `place` (given the view and its number); what placing
/// them looked at ([`Components::placing_work`]).
fn placing_work(n: u32, place: impl Fn(&mut Core<FakeEngine>, NodeId, u32)) -> usize {
    let mut c = core();
    for id in 2..5 {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
    }
    for (parent, child) in [(ROOT_ID, 2), (2, 3), (2, 4)] {
        c.apply(Op::Insert {
            parent,
            child,
            before: None,
        })
        .unwrap();
    }
    c.commit();
    c.components.placing_work.set(0);
    for i in 0..n {
        let id = 10 + i;
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        place(&mut c, id, i);
    }
    c.commit();
    c.components.placing_work.get()
}

/// Views 10, 11, … nested `depth` deep, the first in `under`: made from
/// `under` down (`top_down`), or from the deepest up and put in `under`
/// last. The first insert refused, if one is.
fn nest(
    c: &mut Core<FakeEngine>,
    under: NodeId,
    depth: u32,
    top_down: bool,
) -> Result<(), ApplyError> {
    for id in 10..10 + depth {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
    }
    let mut inserts: Vec<(NodeId, NodeId)> = (0..depth)
        .map(|i| (if i == 0 { under } else { 9 + i }, 10 + i))
        .collect();
    if !top_down {
        inserts.reverse();
    }
    for (parent, child) in inserts {
        c.apply(Op::Insert {
            parent,
            child,
            before: None,
        })?;
    }
    Ok(())
}

/// Runs `f` on a thread with room for the depth quota's recursion, sized
/// past the engine's own (`a test thread's is smaller`, and a Windows
/// debug build drops a deep tree with deeper frames than a release one).
fn on_engine_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

fn views_nest_to_the_depth_quota() {
    let max = MAX_TREE_DEPTH as u32;
    for top_down in [true, false] {
        // As deep as the quota allows: laid out and mounted.
        let mut c = core();
        assert_eq!(nest(&mut c, ROOT_ID, max, top_down), Ok(()));
        let batch = c.commit().expect("mounted");
        assert!(frame_of(&batch, 9 + max).is_some());

        // One deeper: refused, and the app is stopped.
        let mut c = core();
        let err = nest(&mut c, ROOT_ID, max + 1, top_down).unwrap_err();
        assert_eq!(err, ApplyError::TooDeep(MAX_TREE_DEPTH));
        assert!(err.is_fatal());
        // The refused view stays out of the tree, which still commits.
        c.commit().expect("mounted");
        let refused = if top_down { 10 + max } else { 10 };
        assert_eq!(c.measure(refused), None);
    }
}

fn a_view_that_held_a_deep_tree() {
    let max = MAX_TREE_DEPTH as u32;
    let mut c = core();
    // View 2 holds views nested nearly to the quota, then lets them go.
    c.apply(Op::Create {
        id: 2,
        tag: Tag::View,
    })
    .unwrap();
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    })
    .unwrap();
    nest(&mut c, 2, max - 1, true).unwrap();
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 10,
        before: None,
    })
    .unwrap();
    // Alone, it goes at the bottom of them: as deep as the quota.
    c.apply(Op::Insert {
        parent: 9 + max - 1,
        child: 2,
        before: None,
    })
    .unwrap();
    // And nothing goes under it there.
    c.apply(Op::Create {
        id: 3,
        tag: Tag::View,
    })
    .unwrap();
    assert_eq!(
        c.apply(Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        }),
        Err(ApplyError::TooDeep(MAX_TREE_DEPTH))
    );
}

/// Draws `uris` on canvas 2 (made on the first call), the frame's number
/// in the destination so each draw differs: the image URIs it sent.
fn drawn_on_canvas(c: &mut Core<FakeEngine>, uris: &[&str], frame: f32) -> Vec<String> {
    let mut ops = Vec::new();
    if c.key(2).is_err() {
        ops.extend([
            Op::Create {
                id: 2,
                tag: Tag::Canvas,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ]);
    }
    ops.push(Op::Draw {
        id: 2,
        drawing: Arc::new(crate::canvas::Drawing {
            ops: uris
                .iter()
                .map(|uri| crate::canvas::CanvasOp::DrawImage {
                    image: crate::canvas::CanvasImage { uri: (*uri).into() },
                    source: None,
                    dest: [crate::canvas::Num::Const(frame); 4],
                })
                .collect(),
            ..Default::default()
        }),
    });
    apply(c, ops);
    let batch = c.commit().unwrap();
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Canvas { drawing, .. } => Some(drawing),
            _ => None,
        })
        .flat_map(|d| d.ops.iter())
        .filter_map(|op| match op {
            crate::canvas::CanvasOp::DrawImage { image, .. } => Some(image.uri.to_string()),
            _ => None,
        })
        .collect()
}

/// The source a web view's mount items last gave.
fn web_source(batch: &MountBatch, view: NodeId) -> Option<crate::WebSource> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::NativeProps {
            id,
            props: crate::NativeProps::WebView(p),
        } if *id == view => Some(p.source.clone()),
        _ => None,
    })
}

/// A core whose app declares `capabilities`, with web view 2 made from
/// `props` in one render (its errors listened to): the source the platform
/// receives, its `allowOrigin`, and the access errors it heard.
fn web_view_with_access(
    capabilities: serde_json::Value,
    props: Vec<Prop>,
) -> (
    Core<FakeEngine>,
    Option<crate::WebSource>,
    Option<crate::access::WebOrigin>,
    Vec<String>,
) {
    let mut c = core();
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&capabilities).unwrap(),
        granted: None,
    }));
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::WebView,
        },
        Op::Listen {
            id: 2,
            event: EventKind::Error,
            enabled: true,
        },
    ];
    ops.extend(props.into_iter().map(|prop| Op::SetProp { id: 2, prop }));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let origin = batch.items.iter().rev().find_map(|i| match i {
        MountItem::NativeProps {
            id: 2,
            props: crate::NativeProps::WebView(p),
        } => Some(p.allow_origin.clone()),
        _ => None,
    });
    let denied = access_errors(&mut c, 2);
    (c, web_source(&batch, 2), origin.flatten(), denied)
}

/// The messages of the access errors node `view` heard.
fn access_errors(c: &mut Core<FakeEngine>, view: NodeId) -> Vec<String> {
    js_events(c)
        .into_iter()
        .filter_map(|e| match e {
            (id, EventKind::Error, EventPayload::Map(fields))
                if id == view
                    && fields.iter().any(|(k, v)| {
                        *k == "code" && *v == crate::PayloadValue::Str("ERR_ACCESS_DENIED".into())
                    }) =>
            {
                fields.into_iter().find_map(|(k, v)| match (k, v) {
                    ("message", crate::PayloadValue::Str(m)) => Some(m.to_string()),
                    _ => None,
                })
            }
            _ => None,
        })
        .collect()
}

mod components;

/// Rust components' touches and responder (`touch.rs`).
mod touch;

/// Rust components' drawings (`ui::Painter`).
mod painter;

fn overflow(batch: &MountBatch, id: NodeId) -> Option<Option<Bounds<Points>>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Overflow { id: i, extent } if *i == id => Some(*extent),
        _ => None,
    })
}

/// A scroll view 300pt high (2) over content 1000pt high with a padding of
/// 20 (4), holding view 6 at `top` below the padding, `height` high.
fn scroll_around_view(top: f32, height: f32) -> Core<FakeEngine> {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(2, &[("height", StyleValue::Number(300.0))]),
            style_op(
                4,
                &[
                    ("padding", StyleValue::Number(20.0)),
                    ("height", StyleValue::Number(1000.0)),
                ],
            ),
            style_op(
                6,
                &[
                    ("marginTop", StyleValue::Number(top)),
                    ("height", StyleValue::Number(height)),
                ],
            ),
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c
}

/// The offsets the commit's `ScrollTo` commands send scroll view 2 to,
/// on both axes.
fn scroll_offsets_of_scroll_view(c: &mut Core<FakeEngine>) -> Vec<(f32, f32)> {
    c.commit().map_or(Vec::new(), |batch| {
        batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { x, y, .. },
                } => Some((x.0, y.0)),
                _ => None,
            })
            .collect()
    })
}

/// The main-axis offsets the commit's `ScrollTo` commands send scroll
/// view 2 to.
fn scrolls_of_scroll_view(c: &mut Core<FakeEngine>) -> Vec<f32> {
    scroll_offsets_of_scroll_view(c)
        .into_iter()
        .map(|(_, y)| y)
        .collect()
}

fn nearest_into_view() -> Op {
    Op::Command {
        id: 6,
        command: Command::Reveal(crate::RevealOptions {
            vertical: crate::ScrollAlignment::Nearest,
            animated: false,
            ..Default::default()
        }),
    }
}

/// Components that run once: their views mounted with bindings.
#[cfg(not(target_arch = "wasm32"))]
mod videos;
mod views;

mod rust_desktop;

mod rust_windows;

mod rust_menus;

mod rust_shared_elements;

/// A container `2` with `style` and empty children `4`, `6`, ... with
/// theirs, laid out at the root; the children's frames.
fn grid_frames(
    container: &[(&str, StyleValue<'_>)],
    children: &[&[(&str, StyleValue<'_>)]],
) -> Vec<Bounds<Points>> {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(2, container),
    ];
    for (i, child) in children.iter().enumerate() {
        let id = 4 + 2 * i as NodeId;
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, child));
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    (0..children.len())
        .map(|i| frame_of(&batch, 4 + 2 * i as NodeId).expect("a frame"))
        .collect()
}

/// A container `2` with `classes` and empty children `4`, `6`, ... with
/// theirs, laid out at the root; the children's frames.
fn class_frames(classes: &str, children: &[&str]) -> Vec<Bounds<Points>> {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        class_op(2, classes),
    ];
    for (i, child) in children.iter().enumerate() {
        let id = 4 + 2 * i as NodeId;
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(class_op(id, child));
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    (0..children.len())
        .map(|i| frame_of(&batch, 4 + 2 * i as NodeId).expect("a frame"))
        .collect()
}

/// What builders take: listeners without arguments, children in an
/// `Option`, a `Vec`, an array or an iterator.
mod builders;

/// Render functions (`Option<Renderer<T>>` props) and the app's classes on
/// a view's elements (`app_class`).
mod renders;

mod rust_selectable_view;

mod rust_continues_text;

/// Creates `id` of `tag` with `style`, in `parent`.
fn add<M: TextEngine>(
    c: &mut Core<M>,
    id: NodeId,
    tag: Tag,
    parent: NodeId,
    s: &[(&str, StyleValue<'_>)],
) {
    apply(
        c,
        vec![
            Op::Create { id, tag },
            style_op(id, s),
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ],
    );
}

fn inserts(batch: &MountBatch) -> Vec<(NodeId, NodeId, Option<NodeId>)> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Insert {
                parent,
                child,
                before,
            } => Some((*parent, *child, *before)),
            _ => None,
        })
        .collect()
}

fn overlay_prop(id: NodeId, prop: crate::OverlayProp) -> Op {
    Op::SetProp {
        id,
        prop: Prop::Overlay(prop),
    }
}

/// Each character half its font size wide (or the full size for tabular
/// figures), one line: lengths in `ch`.
struct SizedEngine;

impl TextEngine for SizedEngine {
    type Prepared = f32;

    fn prepare(&self, text: &AttributedText) -> f32 {
        text.spans
            .iter()
            .map(|s| {
                let tabular = s
                    .style
                    .font_feature_settings
                    .effective(s.style.font_variant)
                    .any(|(tag, value)| tag == *b"tnum" && value != 0);
                let advance = if tabular { 1.0 } else { 0.5 };
                (s.end - s.start) as f32 * s.style.font_size.0 * advance
            })
            .sum()
    }

    fn measure(&self, w: &f32, _: Option<Points>) -> Size<Points> {
        size_pt(*w, 16.0)
    }

    fn layout(&self, _: &f32, _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

/// The `tab_after` overlay `id`'s view was last mounted with in `batch`
/// (`None` when its props were not mounted).
fn tab_after_in(batch: &MountBatch, id: NodeId) -> Option<Option<NodeId>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { id: at, props } if *at == id => Some(props.tab_after),
        _ => None,
    })
}

/// The `available` the last `onPosition` of overlay `id` told it.
fn told_room(
    events: &[(NodeId, EventKind, EventPayload)],
    id: NodeId,
) -> Option<(String, Size<Points>)> {
    events
        .iter()
        .rev()
        .find_map(|(at, kind, payload)| match payload {
            EventPayload::Map(m) if *at == id && *kind == EventKind::Position => {
                let placement = m.iter().find_map(|(k, v)| match (k, v) {
                    (&"placement", PayloadValue::Str(s)) => Some(s.to_string()),
                    _ => None,
                })?;
                let available = m.iter().find_map(|(k, v)| match (k, v) {
                    (&"available", PayloadValue::Size(s)) => Some(*s),
                    _ => None,
                })?;
                Some((placement, available))
            }
            _ => None,
        })
}

fn touch_down(path: Vec<NodeId>) -> EventPayload {
    EventPayload::Touch(Box::new(crate::TouchEvent {
        phase: crate::TouchPhase::Start,
        timestamp: 0.0,
        points: vec![crate::TouchPoint {
            id: 1,
            target: path[0],
            path,
            page: point(px(5.0), px(6.0)),
            location: point(px(5.0), px(6.0)),
            changed: true,
            pointer_type: crate::PointerType::Touch,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
        modifiers: Default::default(),
        activated: None,
    }))
}

/// The texts a batch lays out.
fn texts_of(batch: &MountBatch) -> Vec<String> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.clone()),
            _ => None,
        })
        .collect()
}

/// Whether the batch mounts `id` listening to `kind`.
fn mounts_listening(batch: &MountBatch, id: NodeId, kind: EventKind) -> Option<bool> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Events { id: i, events } if *i == id => Some(events.contains(kind)),
        _ => None,
    })
}

/// Gives element `id` a `tooltip` saying `says`: the app's element, a
/// text `content` out of the tree (its run `content + 2`).
fn give_tooltip(c: &mut Core<FakeEngine>, id: NodeId, content: NodeId, says: &str) {
    apply(
        c,
        vec![
            Op::Create {
                id: content,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: content + 2,
                text: says.into(),
            },
            Op::Insert {
                parent: content,
                child: content + 2,
                before: None,
            },
            Op::SetProp {
                id,
                prop: Prop::Tooltip(crate::overlay::TooltipContent::Node(content)),
            },
        ],
    );
}

/// The name element `id` has for assistive technologies, as the platform
/// gets it in the view's props or label (the last ones in `batch`).
fn named_in(batch: &MountBatch, id: NodeId) -> Option<Option<String>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ViewProps { id: at, props } if *at == id => {
            Some(props.accessibility.label.as_deref().map(str::to_owned))
        }
        MountItem::AccessibilityLabel { id: at, label } if *at == id => {
            Some(label.as_deref().map(str::to_owned))
        }
        _ => None,
    })
}

/// A core on `os`'s desktop.
fn core_on(os: crate::platform::Os) -> Core<FakeEngine> {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    c
}

/// Whether the `tooltip` of element `id` is shown: its hint overlay is
/// in a root view.
fn tooltip_shown(c: &Core<FakeEngine>, id: NodeId) -> bool {
    let overlay = c.overlay_state.tooltips[&id].overlay;
    c.key(overlay)
        .ok()
        .and_then(|k| c.overlay(k))
        .is_some_and(|s| s.host.is_some())
}

/// Gives element `id` a `tooltip` that is hint overlay `overlay` itself (as
/// `nsh-base`'s `Tooltip` makes it), waiting `delay`.
fn give_hint_tooltip(
    c: &mut Core<FakeEngine>,
    id: NodeId,
    overlay: NodeId,
    delay: std::time::Duration,
) {
    apply(
        c,
        vec![
            Op::Create {
                id: overlay,
                tag: Tag::Overlay,
            },
            overlay_prop(overlay, crate::OverlayProp::Hint(Some(delay))),
            Op::SetProp {
                id,
                prop: Prop::Tooltip(crate::overlay::TooltipContent::Node(overlay)),
            },
        ],
    );
}

/// A core on a desktop with the tools of a toolbar: views `ids` in the
/// root.
fn toolbar_core(ids: &[NodeId]) -> Core<FakeEngine> {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    for &id in ids {
        add(
            &mut c,
            id,
            Tag::View,
            ROOT_ID,
            &[
                ("width", StyleValue::Number(40.0)),
                ("height", StyleValue::Number(40.0)),
            ],
        );
    }
    c
}

/// Those of views `ids` that a hint watches for the pointer.
fn hint_watched(c: &Core<FakeEngine>, ids: &[NodeId]) -> Vec<NodeId> {
    ids.iter()
        .copied()
        .filter(|&id| {
            c.key(id).is_ok_and(|k| {
                c.nodes[k as usize].overlay_watched & super::overlay::watch::HINT != 0
            })
        })
        .collect()
}

/// What telling the anchors of `n` tooltips in the view which listen
/// looked at over two commits, one changing none of them and one hiding
/// one ([`Components::watch_work`]).
fn hint_watch_work(n: u32) -> usize {
    let ids: Vec<NodeId> = (0..n).map(|i| 2 + i * 8).collect();
    let mut c = toolbar_core(&ids);
    for &id in &ids {
        give_tooltip(&mut c, id, id + 2, "Link");
    }
    c.commit();
    c.components.watch_work.set(0);
    c.commit();
    apply(
        &mut c,
        vec![style_op(
            ids[ids.len() / 2],
            &[("display", StyleValue::Str("none"))],
        )],
    );
    c.commit();
    c.components.watch_work.get()
}

/// The ops attaching `rows` chains of `depth` views below `parent`, deepest
/// first as a reconciler builds a subtree and attaches it upward.
fn deep_rows_ops(rows: u32, depth: u32, parent: NodeId, first: NodeId) -> Vec<Op> {
    let mut ops = Vec::new();
    for row in 0..rows {
        let base = first + row * depth;
        for level in 0..depth {
            ops.push(Op::Create {
                id: base + level,
                tag: Tag::View,
            });
        }
        for level in (1..depth).rev() {
            ops.push(Op::Insert {
                parent: base + level - 1,
                child: base + level,
                before: None,
            });
        }
        ops.push(Op::Insert {
            parent,
            child: base,
            before: None,
        });
    }
    ops
}

/// Rust rows each of a width of its own, as a chart's bars are: the core
/// keeps each style's lowered rules, found by the style's hash
/// (`Components::lowered`).
mod own_widths;

/// A field (8) and a button (2) with a tooltip on Windows, whose tooltips
/// follow the keyboard's focus too, for the tests of Escape with a tooltip
/// up.
fn escape_tooltip_core() -> Core<FakeEngine> {
    let mut c = toolbar_core(&[2, 8]);
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Windows,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    give_tooltip(&mut c, 2, 4, "Close search");
    c
}

/// Commits `c`, keeping the last keymap it mounts in `mounted`.
fn commit_keymap(c: &mut Core<FakeEngine>, mounted: &mut Option<Arc<crate::keymap::Keymap>>) {
    let Some(batch) = c.commit() else { return };
    for item in &batch.items {
        if let MountItem::Keymap(keymap) = item {
            *mounted = Some(keymap.clone());
        }
    }
}

/// What Escape does with the `mounted` keymap, the focus `editing` text or
/// on a `control`.
fn escape_match(
    mounted: &Option<Arc<crate::keymap::Keymap>>,
    editing: bool,
    control: bool,
) -> crate::keymap::KeyMatch {
    let escape = crate::keymap::Keystroke::parse_with("escape", false).unwrap();
    mounted.as_ref().map_or(crate::keymap::KeyMatch::None, |k| {
        k.find_at(ROOT_ID, escape, editing, control, false)
    })
}

/// The app's (JS's) keymap: Escape as binding 1 when `bound`.
fn app_escape(bound: bool) -> Op {
    use crate::keymap::{KeyBinding, Keymap, Keystroke, When};
    let escape = Keystroke::parse_with("escape", false).unwrap();
    Op::SetProp {
        id: ROOT_ID,
        prop: Prop::Keymap(Arc::new(Keymap::new(if bound {
            vec![KeyBinding::new(1, escape, When::Always, false)]
        } else {
            Vec::new()
        }))),
    }
}

/// The pointer comes to rest on `id` for the tooltip's delay.
fn rest_pointer(
    c: &mut Core<FakeEngine>,
    clock: &crate::time::Clock,
    id: NodeId,
    mounted: &mut Option<Arc<crate::keymap::Keymap>>,
) {
    let mouse = EventPayload::Mouse(crate::MouseEvent::default());
    c.component_event(id, EventKind::MouseEnter, &mouse);
    commit_keymap(c, mounted);
    clock.advance_to(crate::time::now() + std::time::Duration::from_millis(500));
    c.run_component_tasks();
    commit_keymap(c, mounted);
}

/// The platform reports binding `id` fired; whether the core took it (JS's
/// go on to JS).
fn fire_binding(c: &mut Core<FakeEngine>, id: u32) -> bool {
    c.component_event(
        ROOT_ID,
        EventKind::KeyCommand,
        &EventPayload::Value(PayloadValue::Number(f64::from(id))),
    )
}

/// An image node `id` showing `source` (and `placeholder`), in the root.
fn image_ops(id: NodeId, source: ImageSource, placeholder: Option<ImageSource>) -> Vec<Op> {
    let mut ops = vec![
        Op::Create {
            id,
            tag: Tag::Image,
        },
        Op::SetProp {
            id,
            prop: Prop::Source(Some(source)),
        },
    ];
    if placeholder.is_some() {
        ops.push(Op::SetProp {
            id,
            prop: Prop::Image(ImageProp::Placeholder(placeholder)),
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: id,
        before: None,
    });
    ops
}

fn asset(uri: &str, scales: &[f32]) -> ImageSource {
    ImageSource {
        uri: uri.into(),
        size: Some(crate::geometry::size_pt(40.0, 30.0)),
        scales: scales.iter().copied().collect(),
        data: None,
    }
}

/// The source and placeholder URIs of `id`'s last image item.
fn image_uris(batch: &MountBatch, id: NodeId) -> Option<(Option<String>, Option<String>)> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Image {
            id: i,
            source,
            options,
            ..
        } if *i == id => Some((
            source.as_ref().map(|s| s.uri.to_string()),
            options.placeholder.as_ref().map(|s| s.uri.to_string()),
        )),
        _ => None,
    })
}

fn at_ratio<M: TextEngine>(c: &mut Core<M>, pixel_ratio: f32) {
    c.set_environment(crate::element::Environment {
        pixel_ratio,
        ..Default::default()
    });
}

/// A JSON stand-in for JS values, for the host decoding.
struct J(serde_json::Value);

/// A JSON array as [`J`]'s list.
struct L(Vec<serde_json::Value>);

impl crate::js::host::HostList for L {
    type Item = J;
    fn len(&self) -> usize {
        self.0.len()
    }
    fn item(&self, i: usize) -> Option<J> {
        self.0.get(i).cloned().map(J)
    }
}

impl crate::js::host::HostInput for J {
    type List = L;
    fn is_nullish(&self) -> bool {
        self.0.is_null()
    }
    fn is_object(&self) -> bool {
        self.0.is_object() || self.0.is_array()
    }
    fn as_bool(&self) -> Option<bool> {
        self.0.as_bool()
    }
    fn as_number(&self) -> Option<f64> {
        self.0.as_f64()
    }
    fn as_string(&self) -> Option<String> {
        self.0.as_str().map(str::to_owned)
    }
    fn field(&self, key: &str) -> Option<J> {
        self.0.get(key).cloned().map(J)
    }
    fn as_list(&self) -> Option<L> {
        self.0.as_array().cloned().map(L)
    }
    fn entries(&self) -> Vec<(String, J)> {
        Vec::new()
    }
    fn truthy(&self) -> bool {
        !self.0.is_null()
    }
    fn node(&self) -> Option<NodeId> {
        self.0
            .get("$node")
            .and_then(|v| v.as_u64())
            .map(|id| id as NodeId)
    }
}

/// The JS shapes, through the host decoding.
#[derive(Clone)]
enum TestJs {
    Number(f64),
    String(&'static str),
    Object(Vec<(&'static str, TestJs)>),
}

struct EmptyList;

impl crate::js::host::HostList for EmptyList {
    type Item = TestJs;

    fn len(&self) -> usize {
        0
    }

    fn item(&self, _: usize) -> Option<TestJs> {
        None
    }
}

impl crate::js::host::HostInput for TestJs {
    type List = EmptyList;

    fn is_nullish(&self) -> bool {
        false
    }

    fn is_object(&self) -> bool {
        matches!(self, TestJs::Object(_))
    }

    fn as_bool(&self) -> Option<bool> {
        None
    }

    fn as_number(&self) -> Option<f64> {
        match self {
            TestJs::Number(n) => Some(*n),
            _ => None,
        }
    }

    fn as_string(&self) -> Option<String> {
        match self {
            TestJs::String(s) => Some((*s).to_owned()),
            _ => None,
        }
    }

    fn field(&self, key: &str) -> Option<Self> {
        match self {
            TestJs::Object(fields) => fields
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.clone()),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<Self::List> {
        None
    }

    fn entries(&self) -> Vec<(String, Self)> {
        match self {
            TestJs::Object(fields) => fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn truthy(&self) -> bool {
        true
    }
}

/// One line `.0` points wide, as a platform engine measures a short label;
/// in a narrower width it takes two lines.
struct HairEngine(f32);

impl TextEngine for HairEngine {
    type Prepared = ();

    fn prepare(&self, _: &AttributedText) {}

    fn measure(&self, _: &(), max_width: Option<Points>) -> Size<Points> {
        match max_width {
            Some(max) if max.0 < self.0 => size_pt(max.0, 32.0),
            _ => size_pt(self.0, 16.0),
        }
    }

    fn layout(&self, _: &(), _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

/// One line at `.0` points or wider, two in anything narrower; its layout
/// keeps the width it was typeset in.
struct BorderlineEngine(f32);

impl TextEngine for BorderlineEngine {
    type Prepared = ();

    fn prepare(&self, _: &AttributedText) {}

    fn measure(&self, _: &(), max_width: Option<Points>) -> Size<Points> {
        match max_width {
            Some(max) if max.0 + 0.01 < self.0 => size_pt(max.0, 32.0),
            _ => size_pt(self.0, 16.0),
        }
    }

    fn layout(&self, _: &(), size: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(size.width.0))
    }
}

/// Two lines whose last one holds a lone word at `.0` or wider, and a
/// longer one below it: the word moves down a fraction of a point inside
/// the width the text is measured in.
struct LoneWordEngine(f32);

impl TextEngine for LoneWordEngine {
    type Prepared = ();

    fn prepare(&self, _: &AttributedText) {}

    fn measure(&self, _: &(), max_width: Option<Points>) -> Size<Points> {
        size_pt(max_width.map_or(self.0, |m| m.0.min(self.0)), 32.0)
    }

    fn layout(&self, _: &(), size: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(size.width.0))
    }

    fn lines(&self, layout: &TextLayout) -> Vec<crate::TextLine> {
        let width = *layout.downcast::<f32>().expect("typeset width");
        let last = if width >= self.0 { 8.0 } else { width * 0.5 };
        [width, last]
            .into_iter()
            .map(|w| crate::TextLine {
                width: Points(w),
                ..crate::TextLine::default()
            })
            .collect()
    }
}

/// Half point rules at `ratio`: a column 200 wide holding a block 10.5
/// tall (4), a horizontal rule 0.5 tall (5) and a block below (6), and a
/// vertical rule 0.5 wide pinned to its right edge from 40 down (7), around
/// a child as wide as itself (8).
fn half_point_rules(ratio: f32) -> MountBatch {
    let mut c = core();
    at_ratio(&mut c, ratio);
    let mut ops = Vec::new();
    for (id, parent) in [(3, ROOT_ID), (4, 3), (5, 3), (6, 3), (7, 3), (8, 7)] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    ops.push(style_op(
        3,
        &[
            ("position", StyleValue::Str("relative")),
            ("width", StyleValue::Number(200.0)),
            ("height", StyleValue::Number(300.0)),
        ],
    ));
    ops.push(style_op(4, &[("height", StyleValue::Number(10.5))]));
    ops.push(style_op(5, &[("height", StyleValue::Number(0.5))]));
    ops.push(style_op(6, &[("height", StyleValue::Number(10.0))]));
    ops.push(style_op(
        7,
        &[
            ("position", StyleValue::Str("absolute")),
            ("top", StyleValue::Number(40.0)),
            ("bottom", StyleValue::Number(0.0)),
            ("right", StyleValue::Number(0.0)),
            ("width", StyleValue::Number(0.5)),
        ],
    ));
    ops.push(style_op(8, &[("height", StyleValue::Number(10.0))]));
    apply(&mut c, ops);
    c.commit().unwrap()
}

/// Rust components: an `asset!` image with variants (`ImageAsset::scales`)
/// is picked as an imported one.
mod asset_variants;

mod rust_lazy_context;

/// What a component places in a slot of its own reads the context of the
/// component that places it, as its children and TSX's slot content do,
/// and so the context of what is above that one (its placing component's,
/// and the app's own around them).
mod rust_slot_context;

/// A page: scroll view 2 (400 tall) holding a header (view 3, `header`
/// tall) and, for each of `lists`, a list in its parent's viewport (ids 4,
/// 5, …) of that many rows estimated at 50, then a footer (view 9, 10
/// tall).
fn page(c: &mut Core<FakeEngine>, header: f32, lists: &[u32]) {
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(3, &[("height", StyleValue::Number(header))]),
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
    ];
    for (i, &count) in lists.iter().enumerate() {
        let id = 4 + i as u32;
        ops.extend([
            Op::Create { id, tag: Tag::List },
            Op::SetProp {
                id,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id,
                prop: Prop::Count(count),
            },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    ops.extend([
        Op::Create {
            id: 9,
            tag: Tag::View,
        },
        style_op(9, &[("height", StyleValue::Number(10.0))]),
        Op::Insert {
            parent: 2,
            child: 9,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ]);
    apply(c, ops);
}

/// The items list `id` has bound, in order.
fn bound_items(c: &Core<FakeEngine>, id: NodeId) -> Vec<u32> {
    let list = c.nodes[c.key(id).unwrap() as usize].list.as_ref().unwrap();
    let mut items: Vec<u32> = list.slots.iter().filter_map(|s| s.index).collect();
    items.sort_unstable();
    items
}

fn scroll_content(batch: &MountBatch, id: NodeId) -> Option<f32> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ScrollContent { id: i, size } if *i == id => Some(size.height.0),
        _ => None,
    })
}

/// The slot list `id` bound item `index` to.
fn bound_slot(c: &Core<FakeEngine>, id: NodeId, index: u32) -> u32 {
    let list = c.nodes[c.key(id).unwrap() as usize].list.as_ref().unwrap();
    list.slots
        .iter()
        .position(|s| s.index == Some(index))
        .unwrap() as u32
}

/// The scrolls of page 2 in `batch`: `ScrollBy` deltas and `ScrollTo`
/// offsets, in order.
fn page_scrolls(batch: &MountBatch) -> Vec<(bool, f32)> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ScrollBy { id: 2, dy, .. } => Some((false, dy.0)),
            MountItem::Command {
                id: 2,
                command: Command::ScrollTo { y, .. },
            } => Some((true, y.0)),
            _ => None,
        })
        .collect()
}

/// The sticky cells sent to view `id` in `batch` (the last set), by cell.
fn sticky_of(batch: &MountBatch, id: NodeId) -> Option<Vec<(NodeId, f32, f32)>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::StickyCells { id: v, cells } if *v == id => {
            Some(cells.iter().map(|c| (c.cell, c.start.0, c.end.0)).collect())
        }
        _ => None,
    })
}

/// [`render_binds`] for the lists of a page: each list's cells by slot.
fn render_lists_binds(
    c: &mut Core<FakeEngine>,
    next_id: &mut u32,
    cells: &mut rustc_hash::FxHashMap<NodeId, Vec<u32>>,
    row_height: f32,
) {
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    // The overscan too, as an engine with time to spare binds it.
    c.take_paced_list_binds(usize::MAX, &mut binds);
    for bind in binds {
        let list_cells = cells.entry(bind.list).or_default();
        for (slot, index) in bind.binds {
            while list_cells.len() <= slot as usize {
                let id = *next_id;
                *next_id += 1;
                apply(
                    c,
                    vec![
                        Op::Create { id, tag: Tag::Cell },
                        Op::SetProp {
                            id,
                            prop: Prop::Slot(CellSlot::Item(list_cells.len() as u32)),
                        },
                        Op::Insert {
                            parent: bind.list,
                            child: id,
                            before: None,
                        },
                    ],
                );
                list_cells.push(id);
            }
            let cell = list_cells[slot as usize];
            c.apply(style_op(
                cell,
                &[("height", StyleValue::Number(row_height))],
            ))
            .unwrap();
            c.apply(Op::SetProp {
                id: cell,
                prop: Prop::CellIndex(index),
            })
            .unwrap();
        }
    }
}

/// Stacks the children of view `parent` as `batch` inserts and removes
/// them (`stacked`, bottom to top).
fn stack_children(stacked: &mut Vec<NodeId>, parent: NodeId, batch: Option<&MountBatch>) {
    for item in batch.iter().flat_map(|b| &b.items) {
        match *item {
            MountItem::Insert {
                parent: p,
                child,
                before,
            } if p == parent => {
                stacked.retain(|&v| v != child);
                let at = before
                    .and_then(|b| stacked.iter().position(|&v| v == b))
                    .unwrap_or(stacked.len());
                stacked.insert(at, child);
            }
            MountItem::Remove { id } => stacked.retain(|&v| v != id),
            _ => {}
        }
    }
}

/// The layout an incremental commit gives equals the one a core laid out
/// from scratch gives the same tree: random trees of views and texts,
/// changed by random insertions, moves, removals, style and text changes,
/// compared node by node after each commit. What makes layout incremental
/// (caches, dirty propagation, partial walks) is held to this.
mod layout_consistency;

/// A view of `height` in `parent`, with `style` on top.
fn child_view(
    id: NodeId,
    parent: NodeId,
    height: f32,
    style: &[(&str, StyleValue<'_>)],
) -> Vec<Op> {
    let mut props = vec![("height", StyleValue::Number(height))];
    props.extend_from_slice(style);
    vec![
        Op::Create { id, tag: Tag::View },
        style_op(id, &props),
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

/// The ids of the views `batch` makes.
fn created_in(batch: &MountBatch) -> Vec<NodeId> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Create { id, .. } => Some(*id),
            _ => None,
        })
        .collect()
}

/// The content box `batch` sends input `id`, when it sends one.
fn input_content_of(batch: &MountBatch, id: NodeId) -> Option<Bounds<Points>> {
    batch.items.iter().find_map(|i| match i {
        MountItem::InputContent { id: input, content } if *input == id => Some(*content),
        _ => None,
    })
}

/// A list 400 tall of eight cells 100 tall, each bound with a column of
/// 40 views: the cells in sight make more views than a turn's budget, so
/// the views of the cells out of sight wait (`pace.rs`). Returns the core
/// with views waiting, the last that waits and its parent's id.
fn paced_cells() -> (Core<FakeEngine>, NodeId, NodeId) {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(100.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(8),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(usize::MAX, &mut binds);
    let mut ops = Vec::new();
    for (slot, index) in binds.iter().flat_map(|b| b.binds.iter().copied()) {
        let cell = 100 + slot * 100;
        ops.extend([
            Op::Create {
                id: cell,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: cell,
                prop: Prop::Slot(CellSlot::Item(slot)),
            },
            Op::Insert {
                parent: 2,
                child: cell,
                before: None,
            },
        ]);
        ops.push(style_op(cell, &[("height", StyleValue::Number(100.0))]));
        for v in 1..=40 {
            ops.extend(child_view(cell + v, cell, 2.5, &[]));
        }
        ops.push(Op::SetProp {
            id: cell,
            prop: Prop::CellIndex(index),
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    let &(key, view) = c.pace.waiting.last().expect("views wait");
    let parent = c.nodes[c.nodes[key as usize].parent as usize].id;
    (c, view, parent)
}

/// Commits until nothing waits; `view` is never made.
fn drain_paced_without(c: &mut Core<FakeEngine>, view: NodeId) {
    for _ in 0..200 {
        let batch = c.commit().unwrap();
        assert!(!created_in(&batch).contains(&view));
        if !c.has_paced_mounts() {
            return;
        }
    }
    panic!("views still wait");
}

/// A scroll view of height 100 holding `rows` rows of `height` points in a
/// wrapper (id 4), the rows' ids `10 + 2 * i`, committed (and what waits
/// made) at the top.
fn culled_rows(rows: u32, height: f32) -> Core<FakeEngine> {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    ops.extend(child_view(4, 2, rows as f32 * height, &[]));
    for i in 0..rows {
        ops.extend(child_view(10 + 2 * i, 4, height, &[]));
    }
    apply(&mut c, ops);
    for _ in 0..200 {
        c.commit();
        if !c.has_paced_mounts() {
            break;
        }
    }
    c
}

/// The style of the group of [`rows_with_escaping_views`]: hidden or not.
fn group(shown: bool) -> &'static [(&'static str, StyleValue<'static>)] {
    if shown {
        &[]
    } else {
        &[("display", StyleValue::Str("none"))]
    }
}

/// A scroll view (2) of height 100 scrolled to `offset`, at pixel ratio
/// 2, over a column (4) of rows `10 + 8 * i` as high as `heights[i]`, the
/// first 20 in a group (6) hidden unless `shown`. Each row is static and
/// holds a static view (`+ 1`, off a whole device pixel in it) with a view
/// in it placed absolutely in the row's parent (`+ 2`), and a text
/// (`+ 3`). Committed until nothing waits.
fn rows_with_escaping_views(heights: &[f32], shown: bool, offset: f32) -> Core<FakeEngine> {
    let settle = |c: &mut Core<FakeEngine>| {
        for _ in 0..200 {
            c.commit();
            if !c.has_paced_mounts() {
                break;
            }
        }
    };
    let mut c = core();
    at_ratio(&mut c, 2.0);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
    ];
    ops.extend(styled_view(6, 4, group(shown)));
    let fixed = StyleValue::Str("static");
    for (i, &height) in heights.iter().enumerate() {
        let row = 10 + 8 * i as NodeId;
        let parent = if i < 20 { 6 } else { 4 };
        ops.extend(child_view(row, parent, height, &[("position", fixed)]));
        ops.extend(child_view(
            row + 1,
            row,
            10.0,
            &[("position", fixed), ("marginTop", StyleValue::Number(3.3))],
        ));
        ops.extend(child_view(
            row + 2,
            row + 1,
            5.0,
            &[
                ("position", StyleValue::Str("absolute")),
                ("top", StyleValue::Number(2.0)),
                ("left", StyleValue::Number(4.0)),
                ("width", StyleValue::Number(5.0)),
            ],
        ));
        ops.extend([
            Op::Create {
                id: row + 3,
                tag: Tag::Text,
            },
            Op::Insert {
                parent: row,
                child: row + 3,
                before: None,
            },
            Op::CreateText {
                id: row + 4,
                text: format!("row {i}"),
            },
            Op::Insert {
                parent: row + 3,
                child: row + 4,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    settle(&mut c);
    c.set_scroll_offset(2, point(Points::ZERO, Points(offset)), 0);
    settle(&mut c);
    c
}

/// The rows JS is asked to render (`$rows`), in order.
fn asked_rows<M: TextEngine>(c: &mut Core<M>) -> Vec<NodeId> {
    js_events(c)
        .into_iter()
        .filter_map(|(_, _, payload)| match payload {
            EventPayload::Native { name, data } if &*name == "$rows" => {
                Some(serde_json::from_value::<Vec<NodeId>>(data).unwrap())
            }
            _ => None,
        })
        .flatten()
        .collect()
}

/// A scroll view 100 high (2) holding ten rows of 50 (10, 12, ...) and
/// then `count` placeholders of rows not rendered yet (100, 102, ...).
fn rows_and_placeholders(count: u32) -> Vec<Op> {
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for i in 0..10u32 {
        ops.extend(child_view(10 + 2 * i, 2, 50.0, &[]));
    }
    for i in 0..count {
        let id = 100 + 2 * i;
        ops.extend([
            Op::Create { id, tag: Tag::View },
            Op::Placeholder { id },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    ops
}

/// Rows of 50 in a 100-high scroll view (2) holding a wrapper (4), each
/// row (`10 + 2 * i`) moved along y by animation node `100 + i` when
/// `moved`, else made to fade by it.
fn animated_rows(rows: u32, moved: bool) -> Vec<Op> {
    use crate::{
        style::{Style, StyleDecl, StylePatch},
        transform::TransformKind,
    };
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    ops.extend(child_view(4, 2, rows as f32 * 50.0, &[]));
    for i in 0..rows {
        let (id, value) = (10 + 2 * i, 100 + i);
        ops.push(Op::Animation(AnimationOp::CreateValue {
            node: value,
            value: 0.0,
        }));
        let mut style = Box::<Style>::default();
        let mut patch = StylePatch::default();
        patch
            .set(&mut style, "height", StyleValue::Number(50.0))
            .unwrap();
        if moved {
            patch
                .push(
                    &mut style,
                    StyleDecl::Transform(TransformKind::TranslateY, 0.0, Some(value)),
                )
                .unwrap();
        } else {
            patch
                .push(
                    &mut style,
                    StyleDecl::Animated(AnimationProp::Opacity, value),
                )
                .unwrap();
        }
        ops.extend([
            Op::Create { id, tag: Tag::View },
            Op::SetStyle { id, style, patch },
            Op::Insert {
                parent: 4,
                child: id,
                before: None,
            },
        ]);
    }
    ops
}

fn start(value: u32, driver: crate::animation::Driver) -> Op {
    Op::Animation(AnimationOp::Start {
        node: value,
        animation: value,
        driver,
    })
}

fn timing_to(to: f32) -> crate::animation::Driver {
    crate::animation::Driver::Timing {
        to,
        duration_ms: 300.0,
        easing: crate::animation::Easing::EaseOut,
        delay_ms: 0.0,
        frame_rate: None,
    }
}

/// How far a sticky range from `start` to `end` moves at `offset`.
fn sticky_shift_at(start: f32, end: f32, offset: f32) -> f32 {
    crate::scroll::sticky_shift(Points(offset), Points(start), Points(end)).0
}

/// A 400 pt scroll view: a 100 pt header, 1000 pt of content, and a 40 pt
/// footer at 1100 whose style is `footer`.
fn scroll_with_footer(c: &mut Core<FakeEngine>, footer: &[(&str, StyleValue<'_>)]) -> MountBatch {
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
    ];
    ops.extend(child_view(3, 2, 100.0, &[]));
    ops.extend(child_view(4, 2, 1000.0, &[]));
    ops.extend(child_view(5, 2, 40.0, footer));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(c, ops);
    c.commit().unwrap()
}

/// The animated offsets of the sticky cells sent to view `id` in `batch`.
fn sticky_offsets_of(batch: &MountBatch, id: NodeId) -> Option<Vec<(NodeId, Option<u32>)>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::StickyCells { id: v, cells } if *v == id => {
            Some(cells.iter().map(|c| (c.cell, c.offset)).collect())
        }
        _ => None,
    })
}

/// A view in `parent` styled `props`.
fn styled_view(id: NodeId, parent: NodeId, props: &[(&str, StyleValue<'_>)]) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::View },
        style_op(id, props),
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

/// What a node's `env()` terms came to: its padding and margin insets.
fn env_applied(c: &Core<FakeEngine>, id: NodeId) -> [EdgeInsets; 2] {
    let key = c.key(id).unwrap();
    c.nodes[key as usize]
        .rare()
        .env
        .as_deref()
        .map(|(_, applied)| *applied)
        .unwrap_or_default()
}

fn env_with_keyboard(height: f32, duration: f32) -> crate::element::Environment {
    crate::element::Environment {
        window: size_pt(320.0, 480.0),
        keyboard_height: px(height),
        keyboard_duration: duration,
        ..Default::default()
    }
}

/// A native element with `component` and, optionally, a bound `progress`.
fn native_with_animated_prop(c: &mut Core<FakeEngine>, node: Option<crate::animation::NodeId>) {
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Native,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Component("com.example.thing".into()),
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    if let Some(node) = node {
        ops.push(Op::SetProp {
            id: 2,
            prop: Prop::ComponentPropBinding("progress".into(), Some(node)),
        });
    }
    apply(c, ops);
}

fn component_prop_op(name: &str, value: Option<crate::JsonValue>) -> Op {
    Op::SetProp {
        id: 2,
        prop: Prop::ComponentProp(name.into(), value),
    }
}

fn animated_prop_op(name: &str, node: Option<crate::animation::NodeId>) -> Op {
    Op::SetProp {
        id: 2,
        prop: Prop::ComponentPropBinding(name.into(), node),
    }
}

fn component_props_of(
    batch: &crate::mount::MountBatch,
) -> Vec<(Arc<str>, Option<crate::JsonValue>)> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ComponentProps { id: 2, props } => Some(props.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn component_bindings_of(batch: &crate::mount::MountBatch) -> Option<Vec<Arc<str>>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::ComponentPropSlots { id: 2, names } => Some(names.clone()),
        _ => None,
    })
}

fn animation_bindings_of(
    batch: &crate::mount::MountBatch,
) -> Option<Vec<(AnimationProp, crate::animation::NodeId)>> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::AnimationBindings { id: 2, bindings } => Some(bindings.clone()),
        _ => None,
    })
}

mod remount;

mod built_in_scrollbars;

/// A view that follows another one (`follow.rs`): a row (2: 10 of padding
/// at the start, 30 high) of tabs 50 (4) and 70 (6) wide, its follower (8)
/// laid out first, absolute, 2 high at the bottom; then a view (10) after
/// the row, 10 high.
fn follow_row(c: &mut Core<FakeEngine>, column: bool) {
    use StyleValue::{Number, Str};
    let list: &[(&str, StyleValue<'_>)] = if column {
        &[("flexDirection", Str("column")), ("width", Number(100.0))]
    } else {
        &[
            ("flexDirection", Str("row")),
            ("paddingLeft", Number(10.0)),
            ("height", Number(30.0)),
        ]
    };
    let follower: &[(&str, StyleValue<'_>)] = if column {
        &[
            ("position", Str("absolute")),
            ("left", Number(0.0)),
            ("width", Number(3.0)),
            ("marginTop", Number(2.0)),
            ("marginBottom", Number(2.0)),
        ]
    } else {
        &[
            ("position", Str("absolute")),
            ("bottom", Number(0.0)),
            ("height", Number(2.0)),
        ]
    };
    let tab = |n: f32| -> Vec<(&str, StyleValue<'_>)> {
        if column {
            vec![("height", Number(n))]
        } else {
            vec![("width", Number(n)), ("height", Number(30.0))]
        }
    };
    let (first, second) = if column { (30.0, 40.0) } else { (50.0, 70.0) };
    let mut ops = Vec::new();
    for (id, parent, style) in [
        (2, 1, list.to_vec()),
        (8, 2, follower.to_vec()),
        (4, 2, tab(first)),
        (6, 2, tab(second)),
        (10, 1, vec![("height", Number(10.0))]),
    ] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, &style));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    ops.push(Op::SetProp {
        id: 8,
        prop: Prop::Follow(Some(crate::element::FollowTarget::of_node(6))),
    });
    apply(c, ops);
}

/// The frames of `batch`, each with the layout animation it runs with.
fn animated_frames(batch: &MountBatch) -> Vec<(NodeId, Option<crate::LayoutTransition>)> {
    let mut current = None;
    let mut frames = Vec::new();
    for item in &batch.items {
        match item {
            MountItem::LayoutAnimation(a) => current = a.update,
            MountItem::Frame { id, .. } => frames.push((*id, current)),
            _ => {}
        }
    }
    frames
}

/// A column (2) of a follower (8: absolute, at the left, 3 wide), a
/// header (3, 40 high) and a list (20, 400 high, 30 rows of 50); `nested`
/// puts the list in a scroll view (30, 300 high) after a view 100 high,
/// with a second follower (9) in the scroll view's content. Both follow
/// 50, a view 20 high 10 down row 3's cell: the cell at 150 in the list's
/// content, so the view at 160 there.
fn follow_list(c: &mut Core<FakeEngine>, nested: bool) -> Vec<u32> {
    use StyleValue::{Number, Str};
    let follower = vec![
        ("position", Str("absolute")),
        ("left", Number(0.0)),
        ("width", Number(3.0)),
    ];
    type ViewSpec<'a> = (NodeId, Tag, NodeId, Vec<(&'a str, StyleValue<'a>)>);
    let mut views: Vec<ViewSpec<'_>> = vec![
        (
            2,
            Tag::View,
            ROOT_ID,
            vec![("flexDirection", Str("column"))],
        ),
        (8, Tag::View, 2, follower.clone()),
        (3, Tag::View, 2, vec![("height", Number(40.0))]),
    ];
    let list_parent = if nested {
        views.extend([
            (30, Tag::Scroll, 2, vec![("height", Number(300.0))]),
            (9, Tag::View, 30, follower),
            (31, Tag::View, 30, vec![("height", Number(100.0))]),
        ]);
        30
    } else {
        2
    };
    views.push((20, Tag::List, list_parent, vec![("height", Number(400.0))]));
    let mut ops = Vec::new();
    for (id, tag, parent, style) in views {
        ops.push(Op::Create { id, tag });
        ops.push(style_op(id, &style));
        if tag == Tag::List {
            ops.push(Op::SetProp {
                id,
                prop: Prop::EstimatedItemSize(px(50.0)),
            });
            ops.push(Op::SetProp {
                id,
                prop: Prop::Count(30),
            });
        }
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(c, ops);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(c, &mut next_id, &mut cells, 50.0);
    c.commit();
    let mut ops = vec![
        Op::Create {
            id: 50,
            tag: Tag::View,
        },
        style_op(50, &[("height", Number(20.0)), ("marginTop", Number(10.0))]),
        Op::Insert {
            parent: cells[3],
            child: 50,
            before: None,
        },
    ];
    for id in if nested { vec![8, 9] } else { vec![8] } {
        ops.push(Op::SetProp {
            id,
            prop: Prop::Follow(Some(crate::element::FollowTarget::of_node(50))),
        });
    }
    apply(c, ops);
    cells
}

/// Layout in a terminal (`core::terminal_layout`): ratatui's splits in a
/// terminal's 8×16 point Cells.
mod terminal_layout;

mod audio;

/// Words of eight points a character that wrap at spaces, each line taking
/// all that fits.
#[derive(Default)]
struct WordsEngine {
    greedy: bool,
    measures: Cell<u32>,
}

impl TextEngine for WordsEngine {
    type Prepared = String;

    fn prepare(&self, text: &AttributedText) -> String {
        text.text.clone()
    }

    fn measure(&self, text: &String, max_width: Option<Points>) -> Size<Points> {
        self.measures.set(self.measures.get() + 1);
        let max = max_width.map_or(f32::INFINITY, |m| m.0);
        let (mut line, mut widest, mut lines) = (0.0f32, 0.0f32, 1.0);
        for word in text.split(' ') {
            let width = word.chars().count() as f32 * 8.0;
            let wider = if line > 0.0 {
                line + 8.0 + width
            } else {
                width
            };
            if line > 0.0 && wider > max {
                widest = widest.max(line);
                line = width;
                lines += 1.0;
            } else {
                line = wider;
            }
        }
        size_pt(widest.max(line), lines * 16.0)
    }

    fn breaks_lines_greedily(&self) -> bool {
        self.greedy
    }

    fn layout(&self, _: &String, _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

fn words_context(text: &str, max_lines: u32) -> TextContext<String> {
    TextContext::new(Arc::new(AttributedText {
        text: text.into(),
        max_lines,
        ..AttributedText::default()
    }))
}

/// Words of eight points a character that wrap at spaces, and a word
/// wider than the line broken between its characters, as the platform
/// engines break it (CoreText, `StaticLayout`, DirectWrite, Pango, the web
/// engine's lines).
struct BreaksWordsEngine;

impl TextEngine for BreaksWordsEngine {
    type Prepared = String;

    fn prepare(&self, text: &AttributedText) -> String {
        text.text.clone()
    }

    fn measure(&self, text: &String, max_width: Option<Points>) -> Size<Points> {
        // The characters a line holds, one at least.
        let fit = max_width.map_or(f32::INFINITY, |m| (m.0 / 8.0).floor().max(1.0));
        let (mut line, mut widest, mut lines) = (0.0f32, 0.0f32, 1.0f32);
        for word in text.split(' ') {
            let mut chars = word.chars().count() as f32;
            if line > 0.0 && line + 1.0 + chars <= fit {
                line += 1.0 + chars;
                continue;
            }
            if line > 0.0 {
                widest = widest.max(line);
                lines += 1.0;
            }
            while chars > fit {
                widest = widest.max(fit);
                lines += 1.0;
                chars -= fit;
            }
            line = chars;
        }
        size_pt(widest.max(line) * 8.0, lines * 16.0)
    }

    fn layout(&self, _: &String, _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

/// A text `style`d in a view that has no size of its own (only an
/// absolutely positioned child), as #5252 shows it: the room the text is
/// measured in is the zero width of that view less the text's inset.
fn text_in_empty_view(words: &str, style: &[(&str, StyleValue<'_>)]) -> Size<Points> {
    let mut c = Core::new(BreaksWordsEngine, size_pt(320.0, 480.0));
    apply(
        &mut c,
        vec![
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
            style_op(
                2,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("top", StyleValue::Number(0.0)),
                    ("left", StyleValue::Number(0.0)),
                ],
            ),
            style_op(3, style),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    frame_of(&batch, 3).expect("frame").size
}

/// `text` in one run of the default style.
fn styled_words(text: &str) -> TextContext<String> {
    let mut styled = AttributedText::default();
    styled.push(text, ResolvedTextStyle::default());
    TextContext::new(Arc::new(styled))
}

/// Characters half their font size wide, on one line: a word's width
/// follows its spans' styles.
#[derive(Default)]
struct HalfEmEngine {
    measures: Cell<u32>,
}

impl TextEngine for HalfEmEngine {
    type Prepared = f32;

    fn prepare(&self, text: &AttributedText) -> f32 {
        text.spans
            .iter()
            .map(|s| (s.end - s.start) as f32 * s.style.font_size.0 * 0.5)
            .sum()
    }

    fn measure(&self, width: &f32, _: Option<Points>) -> Size<Points> {
        self.measures.set(self.measures.get() + 1);
        size_pt(*width, 16.0)
    }

    fn layout(&self, _: &f32, _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

/// Runs of text in font sizes.
fn sized_runs(runs: &[(&str, f32)]) -> Arc<AttributedText> {
    let mut text = AttributedText::default();
    for &(run, size) in runs {
        text.push(
            run,
            ResolvedTextStyle {
                font_size: Points(size),
                ..ResolvedTextStyle::default()
            },
        );
    }
    Arc::new(text)
}

/// The longest word of `text` walked from its start.
fn fresh_min_content(text: &Arc<AttributedText>, indent: Points) -> Points {
    let mut cx = TextContext::new(text.clone());
    cx.options = crate::TextOptions::default().indent(indent);
    min_content_width(
        &HalfEmEngine::default(),
        &mut MeasureCache::default(),
        &mut cx,
    )
}

/// A backdrop reader (2, holding 6) between a view under it (5) and one
/// over it (7, holding 8), all children of the root.
fn backdrop_between() -> Core<FakeEngine> {
    let mut c = core();
    let source = "fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }";
    let size = |id| {
        style_op(
            id,
            &[
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(50.0)),
            ],
        )
    };
    let mut ops = Vec::new();
    for (id, tag) in [
        (5, Tag::View),
        (2, Tag::ShaderEffect),
        (6, Tag::View),
        (7, Tag::View),
        (8, Tag::View),
    ] {
        ops.push(Op::Create { id, tag });
        ops.push(size(id));
    }
    ops.push(Op::SetProp {
        id: 2,
        prop: Prop::ShaderSource(Some(source.into())),
    });
    for (parent, child) in [(ROOT_ID, 5), (2, 6), (ROOT_ID, 2), (7, 8), (ROOT_ID, 7)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    c
}

fn pictures_backdrop_again(c: &mut Core<FakeEngine>, id: NodeId, color: &'static str) -> bool {
    apply(
        c,
        vec![style_op(id, &[("backgroundColor", StyleValue::Str(color))])],
    );
    let batch = c.commit().unwrap();
    batch
        .items
        .iter()
        .any(|i| matches!(i, MountItem::ShaderInput { id: 2 }))
}

mod each_order;

/// Long keyed regions reordered in one batch: order equivalence with the
/// row-by-row path, native protocol order, and the batch's cost guards.
mod live_row_reorders;

/// What an update of an [`each`] costs and sends for the rows it keeps.
mod each_updates;

/// The default `evaluate` timeout.
const T: std::time::Duration = std::time::Duration::from_secs(30);

fn evaluation_core() -> Core<FakeEngine> {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Ios,
        web_evaluate: true,
        ..Default::default()
    });
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::WebView,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    c
}

/// #1614: a card whose header / `flex: 1` body / footer sit along `main`,
/// inside a parent along the other axis that doesn't stretch it. Returns
/// the card's and the body's frames.
type CardFrame = Option<Bounds<Points>>;

fn flex_one_card(vertical: bool, align: &str) -> (CardFrame, CardFrame, CardFrame) {
    let (main, cross) = if vertical {
        ("height", "width")
    } else {
        ("width", "height")
    };
    let min = if vertical { "minHeight" } else { "minWidth" };
    let (dir, outer) = if vertical {
        ("column", "row")
    } else {
        ("row", "column")
    };
    let mut c = core();
    let fixed = |id| style_op(id, &[(main, StyleValue::Number(20.0))]);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(
            2,
            &[
                ("flexDirection", StyleValue::Str(outer)),
                ("alignItems", StyleValue::Str(align)),
            ],
        ),
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(
            3,
            &[
                ("flexDirection", StyleValue::Str(dir)),
                ("gap", StyleValue::Number(12.0)),
                ("padding", StyleValue::Number(16.0)),
                (cross, StyleValue::Number(280.0)),
            ],
        ),
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        fixed(4),
        Op::Create {
            id: 5,
            tag: Tag::View,
        },
        style_op(
            5,
            &[
                ("flexDirection", StyleValue::Str(dir)),
                ("flex", StyleValue::Number(1.0)),
                ("gap", StyleValue::Number(4.0)),
                (min, StyleValue::Str("auto")),
            ],
        ),
        Op::Create {
            id: 6,
            tag: Tag::View,
        },
        fixed(6),
    ];
    for i in 0..5 {
        ops.push(Op::Create {
            id: 10 + i,
            tag: Tag::View,
        });
        ops.push(fixed(10 + i));
        ops.push(Op::Insert {
            parent: 5,
            child: 10 + i,
            before: None,
        });
    }
    for child in [4, 5, 6] {
        ops.push(Op::Insert {
            parent: 3,
            child,
            before: None,
        });
    }
    ops.push(Op::Insert {
        parent: 2,
        child: 3,
        before: None,
    });
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    (
        frame_of(&batch, 3),
        frame_of(&batch, 5),
        frame_of(&batch, 6),
    )
}

/// Texts whose first baseline is 0.95 of their largest font size below their
/// top, in lines 1.25 of it tall, 10 points a character wide: a font with
/// half-leading as CSS sets it.
struct BaselineEngine;

impl TextEngine for BaselineEngine {
    /// Characters and the largest font size.
    type Prepared = (usize, f32);

    fn prepare(&self, text: &AttributedText) -> (usize, f32) {
        let size = text
            .spans
            .iter()
            .fold(0.0f32, |max, s| max.max(s.style.font_size.0));
        (text.text.chars().count(), size)
    }

    fn measure(&self, &(chars, size): &(usize, f32), _: Option<Points>) -> Size<Points> {
        size_pt(chars as f32 * 10.0, size * 1.25)
    }

    fn first_baseline(&self, &(_, size): &(usize, f32), _: Points) -> Option<Points> {
        Some(Points(size * 0.95))
    }

    fn layout(&self, _: &(usize, f32), _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

/// A long keyed region reordered in one batch (`LayoutTree::replace_children`)
/// syncs baseline alignment for the rows joining it: a detached row holding
/// text stands on the row's baseline like the rows it joins.
mod baseline_reorder_batch;

/// A component's first fill and later changes of its children.
mod first_mount;

/// A part's classes (a page's `headerClass`, a list's `contentClass`) that
/// name design tokens follow the tokens, as a view's `class` does.
mod part_class_tokens;

/// A style set on a view whose layout style stays what it was (a change
/// of colors: a token, the appearance, a state) lays nothing out again;
/// one that changes the layout style still does.
mod layout_kept_by_restyle;

/// Web view downloads: the core's state machine, the files it stages and
/// publishes (the file work is a real thread here, never an inline stub),
/// and the platform transport.
mod download_decisions;

mod reconciliation_cleanup;

mod renewed_views;

mod component_host;

mod host_children;

mod each_placeholder;

mod canvas_draw;

mod drag;

mod ui_scale;

// Structural variants share positions without changing immediate restyling.
mod positional_regressions;

/// #1345: a text block's only raw text run has no node of its own.
mod folded_runs;

/// [`WordsEngine`]'s lines, kept by its layout for [`TextEngine::lines`].
struct LinesEngine;

fn word_lines(text: &str, max: f32) -> Vec<f32> {
    let mut lines = vec![0.0f32];
    for word in text.split(' ') {
        let width = word.chars().count() as f32 * 8.0;
        let line = lines.last_mut().unwrap();
        if *line > 0.0 && *line + 8.0 + width > max {
            lines.push(width);
        } else if *line > 0.0 {
            *line += 8.0 + width;
        } else {
            *line = width;
        }
    }
    lines
}

impl TextEngine for LinesEngine {
    type Prepared = String;

    fn prepare(&self, text: &AttributedText) -> String {
        text.text.clone()
    }

    fn measure(&self, text: &String, max_width: Option<Points>) -> Size<Points> {
        let lines = word_lines(text, max_width.map_or(f32::INFINITY, |m| m.0));
        let widest = lines.iter().copied().fold(0.0, f32::max);
        size_pt(widest, lines.len() as f32 * 16.0)
    }

    fn layout(&self, text: &String, size: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(word_lines(text, size.width.0)))
    }

    fn lines(&self, layout: &TextLayout) -> Vec<crate::TextLine> {
        layout.downcast::<Vec<f32>>().map_or_else(Vec::new, |l| {
            l.iter()
                .map(|&w| crate::TextLine {
                    width: Points(w),
                    ..crate::TextLine::default()
                })
                .collect()
        })
    }
}

/// [`LinesEngine`] counting the texts it prepares.
#[derive(Default)]
struct CountedLines(std::cell::Cell<usize>);

impl TextEngine for CountedLines {
    type Prepared = String;

    fn prepare(&self, text: &AttributedText) -> String {
        self.0.set(self.0.get() + 1);
        LinesEngine.prepare(text)
    }

    fn measure(&self, text: &String, max_width: Option<Points>) -> Size<Points> {
        LinesEngine.measure(text, max_width)
    }

    fn layout(&self, text: &String, size: Size<Points>) -> TextLayout {
        LinesEngine.layout(text, size)
    }

    fn lines(&self, layout: &TextLayout) -> Vec<crate::TextLine> {
        LinesEngine.lines(layout)
    }
}

mod by_name;

/// Resolved class style cache (`Core::resolved_styles`) equivalence, sharing,
/// invalidation, and mount/restyle benchmarks.
mod resolved_style_cache;

/// A clipping parent (`overflow-hidden`, 200×100) holding a focusable view
/// with `classes`, placed by the parent's `padding`.
fn focus_ring_in_clip(classes: &str, padding: f32) -> Core<FakeEngine> {
    let mut c = core();
    add(
        &mut c,
        2,
        Tag::View,
        ROOT_ID,
        &[
            ("width", StyleValue::Number(200.0)),
            ("height", StyleValue::Number(100.0)),
            ("padding", StyleValue::Number(padding)),
            ("overflow", StyleValue::Str("hidden")),
        ],
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, classes),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c
}

/// A bubble sized by its content in a 200pt column, holding wrapping text
/// above a horizontal scroll (or a plain view) of `wide` points: the frames
/// of the bubble and of the text (#4182).
fn widened_bubble(scroll: bool, wide: f32) -> (Bounds<Points>, Bounds<Points>) {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(
            2,
            &[
                ("maxWidth", StyleValue::Number(200.0)),
                ("alignItems", StyleValue::Str("flex-start")),
            ],
        ),
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(3, &[("padding", StyleValue::Number(10.0))]),
        Op::Create {
            id: 4,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 5,
            text: "x".repeat(50),
        },
        Op::Create {
            id: 6,
            tag: if scroll { Tag::Scroll } else { Tag::View },
        },
        Op::Create {
            id: 7,
            tag: Tag::View,
        },
        style_op(
            7,
            &[
                ("width", StyleValue::Number(wide)),
                ("height", StyleValue::Number(20.0)),
            ],
        ),
    ];
    if scroll {
        ops.push(Op::SetProp {
            id: 6,
            prop: Prop::Horizontal(true),
        });
    }
    for (parent, child) in [(4, 5), (6, 7), (3, 4), (3, 6), (2, 3), (ROOT_ID, 2)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    (frame_of(&batch, 3).unwrap(), frame_of(&batch, 4).unwrap())
}

/// Asserts that two frames are the same within the rounding a zoomed
/// coordinate round trip can carry.
fn assert_frame_close(actual: Bounds<Points>, expected: Bounds<Points>) {
    const EPSILON: f32 = 0.001;
    for (actual, expected, part) in [
        (actual.origin.x.0, expected.origin.x.0, "x"),
        (actual.origin.y.0, expected.origin.y.0, "y"),
        (actual.size.width.0, expected.size.width.0, "width"),
        (actual.size.height.0, expected.size.height.0, "height"),
    ] {
        assert!(
            (actual - expected).abs() <= EPSILON,
            "{part}: actual {actual}, expected {expected}"
        );
    }
}

fn assert_frames_close(actual: &[Bounds<Points>], expected: &[Bounds<Points>]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (&actual, &expected) in actual.iter().zip(expected) {
        assert_frame_close(actual, expected);
    }
}

type StyleProps<'a> = &'a [(&'a str, StyleValue<'a>)];

/// Create, style and insert one element.
fn tagged(id: NodeId, parent: NodeId, tag: Tag, props: StyleProps) -> Vec<Op> {
    vec![
        Op::Create { id, tag },
        style_op(id, props),
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

/// A shared view (`sharedBounds` when `bounds`) in `parent`.
fn shared_view(id: NodeId, parent: NodeId, props: StyleProps, key: &str, bounds: bool) -> Vec<Op> {
    let prop = if bounds {
        Prop::SharedBounds(Some(key.into()))
    } else {
        Prop::SharedElement(Some(key.into()))
    };
    let mut ops = tagged(id, parent, Tag::View, props);
    ops.push(prop_op(id, prop));
    ops
}

fn apply_parts(c: &mut Core<FakeEngine>, parts: impl IntoIterator<Item = Vec<Op>>) {
    apply(c, parts.into_iter().flatten().collect());
}

fn prop_op(id: NodeId, prop: Prop) -> Op {
    Op::SetProp { id, prop }
}

/// Absolute position and size style properties.
fn at(x: f32, y: f32, width: f32, height: f32) -> [(&'static str, StyleValue<'static>); 5] {
    use StyleValue::{Number, Str};
    [
        ("position", Str("absolute")),
        ("left", Number(x)),
        ("top", Number(y)),
        ("width", Number(width)),
        ("height", Number(height)),
    ]
}

/// In-flow margins and size style properties.
fn placed(x: f32, y: f32, width: f32, height: f32) -> [(&'static str, StyleValue<'static>); 4] {
    use StyleValue::Number;
    [
        ("marginLeft", Number(x)),
        ("marginTop", Number(y)),
        ("width", Number(width)),
        ("height", Number(height)),
    ]
}

/// A row of two cells (50 wide each) with an image-like box (20×20) in the
/// first, keyed `photo`.
fn shared_scene(c: &mut Core<FakeEngine>) {
    use StyleValue::{Number, Str};
    let mut ops = Vec::new();
    for (id, parent, style) in [
        (
            2,
            1,
            vec![("flexDirection", Str("row")), ("height", Number(100.0))],
        ),
        (
            4,
            2,
            vec![("width", Number(50.0)), ("paddingTop", Number(10.0))],
        ),
        (
            6,
            2,
            vec![("width", Number(50.0)), ("paddingTop", Number(30.0))],
        ),
        (
            8,
            4,
            vec![("width", Number(20.0)), ("height", Number(20.0))],
        ),
    ] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, &style));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    ops.push(Op::SetProp {
        id: 8,
        prop: Prop::SharedElement(Some("photo".into())),
    });
    apply(c, ops);
}

/// Moves the keyed box out of the first cell into the second as a new
/// view (10), 40×40, `key`ed.
fn move_shared(c: &mut Core<FakeEngine>, key: Option<&str>) -> MountBatch {
    use StyleValue::Number;
    apply(
        c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
            Op::SetProp {
                id: 10,
                prop: Prop::SharedElement(key.map(Into::into)),
            },
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    c.commit().unwrap()
}

/// A stack (2) whose page 3 holds the thumbnail 4 (40×40, 10 and 20 in
/// from its content's corner), keyed `photo`.
fn hero_scene(c: &mut Core<FakeEngine>) {
    use StyleValue::Number;
    apply(
        c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Stack,
            },
            style_op(2, &[("flex", Number(1.0))]),
            Op::Create {
                id: 3,
                tag: Tag::Screen,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", Number(40.0)),
                    ("height", Number(40.0)),
                    ("marginLeft", Number(10.0)),
                    ("marginTop", Number(20.0)),
                ],
            ),
            Op::SetProp {
                id: 4,
                prop: Prop::SharedElement(Some("photo".into())),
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
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
}

/// Pushes page 5 with `animation`, holding the photo 6 (200×200), keyed
/// `photo`.
fn push_hero(c: &mut Core<FakeEngine>, animation: crate::ScreenAnimation) -> MountBatch {
    use StyleValue::Number;
    apply(
        c,
        vec![
            Op::Create {
                id: 5,
                tag: Tag::Screen,
            },
            Op::SetProp {
                id: 5,
                prop: Prop::Screen(ScreenProp::Animation(animation)),
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("width", Number(200.0)), ("height", Number(200.0))]),
            Op::SetProp {
                id: 6,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    c.commit().unwrap()
}

fn frames_of(batch: &MountBatch, of: NodeId) -> Vec<Bounds<Points>> {
    batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::Frame { id, frame } if *id == of => Some(*frame),
            _ => None,
        })
        .collect()
}

/// `in_parent` is the inverse of the window projection for `child`'s
/// laid-out frame.
fn assert_window_inverse_round_trip(c: &Core<FakeEngine>, child: NodeId) {
    let key = c.key(child).unwrap();
    let parent = c.nodes[key as usize].parent;
    let local = c.nodes[key as usize].frame;
    let window = c.window_frame_unclipped(key).unwrap();
    let back = c.in_parent(parent, window).unwrap();
    assert_frame_close(back, local);
}

/// Independent overlapping containers at (50, 60), so their expected frames
/// isolate the scroll/zoom transform rather than layout placement:
///
/// - 2: direct destination scroll, zoom 2;
/// - 4 → 6: plain wrapper in a zoomed scroll;
/// - 8 → 10: nested zoomed scrolls;
/// - 12: horizontal RTL scroll, zoomed out;
/// - 14: scroll with content insets and a negative offset;
/// - 16 → 18: modal below a zoomed-out scroll.
fn zoom_coordinate_scene(c: &mut Core<FakeEngine>) {
    let mut rtl = at(50.0, 60.0, 200.0, 100.0).to_vec();
    rtl.push(("direction", StyleValue::Str("rtl")));
    let middle = placed(5.0, 7.0, 160.0, 300.0);
    // Probes are absolute so they do not move the in-flow pair targets.
    let probe = at(11.0, 13.0, 24.0, 18.0);
    let source = at(7.0, 11.0, 20.0, 20.0);
    apply_parts(
        c,
        [
            tagged(2, ROOT_ID, Tag::Scroll, &at(50.0, 60.0, 200.0, 150.0)),
            tagged(4, ROOT_ID, Tag::Scroll, &at(50.0, 60.0, 220.0, 180.0)),
            tagged(6, 4, Tag::View, &middle),
            tagged(8, ROOT_ID, Tag::Scroll, &at(50.0, 60.0, 220.0, 180.0)),
            tagged(10, 8, Tag::Scroll, &middle),
            tagged(12, ROOT_ID, Tag::Scroll, &rtl),
            tagged(14, ROOT_ID, Tag::Scroll, &at(50.0, 60.0, 200.0, 150.0)),
            tagged(16, ROOT_ID, Tag::Scroll, &at(50.0, 60.0, 220.0, 180.0)),
            tagged(18, 16, Tag::Modal, &middle),
            tagged(101, 2, Tag::View, &probe),
            tagged(102, 6, Tag::View, &probe),
            tagged(103, 10, Tag::View, &probe),
            tagged(104, 12, Tag::View, &probe),
            tagged(105, 14, Tag::View, &probe),
            tagged(106, 18, Tag::View, &probe),
            shared_view(20, ROOT_ID, &source, "direct", false),
            shared_view(22, ROOT_ID, &source, "wrapped", false),
            shared_view(24, ROOT_ID, &source, "nested", false),
            shared_view(40, 6, &at(20.0, 30.0, 20.0, 20.0), "card", true),
            vec![
                prop_op(12, Prop::Horizontal(true)),
                prop_op(
                    14,
                    Prop::Scroll(ScrollProp::ContentInset(crate::props::EdgeInsets {
                        left: px(3.0),
                        top: px(20.0),
                        ..Default::default()
                    })),
                ),
            ],
        ],
    );
    c.commit().unwrap();
    for (id, offset, zoom) in [
        (2, point(px(30.0), px(40.0)), 2.0),
        (4, point(px(30.0), px(40.0)), 2.0),
        (8, point(px(10.0), px(20.0)), 2.0),
        (10, point(px(30.0), px(40.0)), 2.0),
        (12, point(px(33.25), px(0.0)), 0.75),
        (14, point(px(-3.0), px(-20.0)), 1.3),
        (16, point(px(10.0), px(20.0)), 0.75),
    ] {
        c.set_scroll_offset(id, offset, u32::MAX);
        c.set_zoom(id, zoom);
    }
}

/// Ops replacing `old` with a shared view in the same commit.
fn replacement_ops(
    old: NodeId,
    old_parent: NodeId,
    new: NodeId,
    new_parent: NodeId,
    props: StyleProps,
    key: &str,
    bounds: bool,
) -> Vec<Op> {
    let mut ops = vec![
        Op::Remove {
            parent: old_parent,
            child: old,
        },
        Op::Release { id: old },
    ];
    ops.extend(shared_view(new, new_parent, props, key, bounds));
    ops
}

fn replace_shared(
    c: &mut Core<FakeEngine>,
    old: NodeId,
    old_parent: NodeId,
    new: NodeId,
    new_parent: NodeId,
    props: StyleProps,
    key: &str,
) -> MountBatch {
    apply(
        c,
        replacement_ops(old, old_parent, new, new_parent, props, key, false),
    );
    c.commit().unwrap()
}

/// Lays out the first cell of a list, with view 200 in it.
fn bind_cell_with_child(c: &mut Core<FakeEngine>) -> NodeId {
    let (mut next_id, mut cells) = (100, Vec::new());
    assert!(render_binds(c, &mut next_id, &mut cells, 50.0) > 0);
    let cell = cells[0];
    apply(
        c,
        tagged(200, cell, Tag::View, &placed(11.0, 13.0, 24.0, 18.0)),
    );
    c.commit().unwrap();
    cell
}

/// The round trip of a cell and its child in a list. In parent-viewport
/// mode the list's own scroll state is present but must stay unused.
fn list_round_trip(parent_viewport: bool) {
    use StyleValue::Number;
    let mut c = core();
    let list = if parent_viewport { 4 } else { 2 };
    if parent_viewport {
        apply_parts(
            &mut c,
            [
                tagged(2, ROOT_ID, Tag::Scroll, &[("height", Number(150.0))]),
                tagged(list, 2, Tag::List, &[]),
                vec![
                    prop_op(list, Prop::ListViewport(crate::ListViewport::Parent)),
                    prop_op(list, Prop::EstimatedItemSize(px(50.0))),
                    prop_op(list, Prop::Count(20)),
                ],
            ],
        );
    } else {
        thousand_rows(&mut c);
    }
    c.commit().unwrap();
    let cell = bind_cell_with_child(&mut c);
    if parent_viewport {
        c.set_scroll_offset(2, point(px(0.0), px(73.5)), u32::MAX);
        c.set_zoom(2, 1.4);
        c.set_scroll_offset(list, point(px(500.0), px(600.0)), u32::MAX);
        c.set_zoom(list, 8.0);
    } else {
        c.set_scroll_offset(list, point(px(0.0), px(73.5)), u32::MAX);
        c.set_zoom(list, 1.25);
    }
    assert_window_inverse_round_trip(&c, cell);
    assert_window_inverse_round_trip(&c, 200);
}

/// Plays `batch`'s inserts and removals onto `tree` (each parent's native
/// subviews, bottom to top).
fn play_native(tree: &mut rustc_hash::FxHashMap<NodeId, Vec<NodeId>>, batch: &MountBatch) {
    let detach = |tree: &mut rustc_hash::FxHashMap<NodeId, Vec<NodeId>>, id: NodeId| {
        for kids in tree.values_mut() {
            kids.retain(|&k| k != id);
        }
    };
    for item in &batch.items {
        match *item {
            MountItem::Insert {
                parent,
                child,
                before,
            } => {
                detach(tree, child);
                let kids = tree.entry(parent).or_default();
                let at = before
                    .and_then(|b| kids.iter().position(|&k| k == b))
                    .unwrap_or(kids.len());
                kids.insert(at, child);
            }
            MountItem::Remove { id } | MountItem::Delete { id } => detach(tree, id),
            _ => {}
        }
    }
}

/// Builds the gallery's shared element card
/// ([`an_opening_shared_element_draws_above_the_row_it_leaves`]) and
/// opens tile 4 into the large view (22, in a new row 20), playing the
/// batches on `tree`. Returns the opening commit's batch.
fn open_tile_card(
    c: &mut Core<FakeEngine>,
    tree: &mut rustc_hash::FxHashMap<NodeId, Vec<NodeId>>,
) -> MountBatch {
    use StyleValue::{Number, Str};
    let tile = |id: NodeId, n: u32| {
        vec![
            Op::Create { id, tag: Tag::View },
            style_op(
                id,
                &[
                    ("height", Number(64.0)),
                    ("flexGrow", Number(1.0)),
                    ("flexBasis", Number(0.0)),
                    ("padding", Number(10.0)),
                ],
            ),
            Op::SetProp {
                id,
                prop: Prop::SharedElement(Some(format!("tile-{n}").into())),
            },
            Op::Insert {
                parent: 6,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = Vec::new();
    for (id, parent, style) in [
        (2, 1, vec![("padding", Number(14.0)), ("gap", Number(12.0))]),
        (4, 2, vec![("height", Number(160.0))]),
        (
            6,
            2,
            vec![("flexDirection", Str("row")), ("gap", Number(8.0))],
        ),
        (8, 4, vec![("flex", Number(1.0))]),
    ] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, &style));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    for (i, n) in (1..=4).enumerate() {
        ops.extend(tile(10 + 2 * i as NodeId, n));
    }
    apply(c, ops);
    play_native(tree, &c.commit().unwrap());
    assert_eq!(tree[&2], vec![4, 6]);

    // Open tile 4.
    let mut ops = vec![
        Op::Remove {
            parent: 4,
            child: 8,
        },
        Op::Release { id: 8 },
    ];
    for id in [10, 12, 14, 16] {
        ops.push(Op::Remove {
            parent: 6,
            child: id,
        });
        ops.push(Op::Release { id });
    }
    ops.extend([
        Op::Create {
            id: 20,
            tag: Tag::View,
        },
        style_op(20, &[("flex", Number(1.0)), ("flexDirection", Str("row"))]),
        Op::Create {
            id: 22,
            tag: Tag::View,
        },
        style_op(22, &[("height", Number(160.0)), ("flexGrow", Number(1.0))]),
        Op::SetProp {
            id: 22,
            prop: Prop::SharedElement(Some("tile-4".into())),
        },
        Op::Insert {
            parent: 20,
            child: 22,
            before: None,
        },
        Op::Insert {
            parent: 4,
            child: 20,
            before: None,
        },
    ]);
    for (i, n) in (1..=3).enumerate() {
        ops.extend(tile(30 + 2 * i as NodeId, n));
    }
    ops.extend([
        Op::Create {
            id: 36,
            tag: Tag::View,
        },
        style_op(
            36,
            &[
                ("height", Number(64.0)),
                ("flexGrow", Number(1.0)),
                ("flexBasis", Number(0.0)),
            ],
        ),
        Op::Insert {
            parent: 6,
            child: 36,
            before: None,
        },
    ]);
    apply(c, ops);
    let batch = c.commit().unwrap();
    play_native(tree, &batch);
    batch
}

/// Plays `batch` onto `tree` as a platform shows it: a view removed under
/// a layout animation with a delete phase stays where it is, drawn, until
/// it is deleted (its fade). Returns each item with the layout animation
/// in effect for it.
fn play_fading(
    tree: &mut rustc_hash::FxHashMap<NodeId, Vec<NodeId>>,
    batch: &MountBatch,
) -> Vec<(MountItem, crate::LayoutAnimation)> {
    let detach = |tree: &mut rustc_hash::FxHashMap<NodeId, Vec<NodeId>>, id: NodeId| {
        for kids in tree.values_mut() {
            kids.retain(|&k| k != id);
        }
    };
    let mut current = crate::LayoutAnimation::default();
    let mut out = Vec::new();
    for item in &batch.items {
        match *item {
            MountItem::LayoutAnimation(a) => current = a,
            MountItem::Insert {
                parent,
                child,
                before,
            } => {
                detach(tree, child);
                let kids = tree.entry(parent).or_default();
                let at = before
                    .and_then(|b| kids.iter().position(|&k| k == b))
                    .unwrap_or(kids.len());
                kids.insert(at, child);
            }
            MountItem::Remove { id } if current.delete.is_none() => detach(tree, id),
            MountItem::Delete { id } => detach(tree, id),
            _ => {}
        }
        out.push((item.clone(), current));
    }
    out
}

/// The font data a [`FontEngine`] was given to register, in order.
type RegisteredFonts = std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>>;

/// A text engine that keeps the font data it is given to register.
#[derive(Clone, Default)]
struct FontEngine {
    fonts: RegisteredFonts,
}

impl TextEngine for FontEngine {
    type Prepared = ();

    fn prepare(&self, _: &AttributedText) {}

    fn measure(&self, _: &(), _: Option<Points>) -> Size<Points> {
        size_pt(10.0, 20.0)
    }

    fn layout(&self, _: &(), _: Size<Points>) -> TextLayout {
        TextLayout(std::sync::Arc::new(()))
    }

    fn register_font(&self, data: &[u8]) -> Result<(), String> {
        self.fonts.borrow_mut().push(data.to_vec());
        Ok(())
    }
}

fn pacifico_ttf() -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/compat/cases/layout/fonts/Pacifico-Regular.ttf"),
    )
    .expect("Pacifico-Regular.ttf fixture")
}

fn pacifico_woff2() -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/compat/cases/layout/fonts/Pacifico-Regular.woff2"),
    )
    .expect("Pacifico-Regular.woff2 fixture")
}

thread_local! {
    /// How often the core asked this thread's platform for the WOFF decoder.
    static WOFF_REQUESTS: Cell<u32> = const { Cell::new(0) };
}

fn request_woff() {
    WOFF_REQUESTS.with(|r| r.set(r.get() + 1));
}

/// A core whose runtime has no WOFF decoder until it asks for it, as a web
/// runtime published without the decoder's gate; the fonts it registers.
fn core_without_woff_decoder() -> (Core<FontEngine>, RegisteredFonts) {
    crate::text::woff::reset_for_test(None, Some(request_woff));
    WOFF_REQUESTS.with(|r| r.set(0));
    let engine = FontEngine::default();
    let fonts = engine.fonts.clone();
    (Core::new(engine, size_pt(320.0, 480.0)), fonts)
}

/// What `answer` resolved to, if it did.
fn answer_now<T>(answer: &mut crate::element::Answer<T>) -> Option<T> {
    use std::{future::Future as _, pin::Pin, task::Context};
    match Pin::new(answer).poll(&mut Context::from_waker(std::task::Waker::noop())) {
        std::task::Poll::Ready(value) => Some(value),
        std::task::Poll::Pending => None,
    }
}

/// `register_font(data)` in a task of `c`'s, as `registerFont` asks for it
/// (`Action::RegisterFont`, applied as the core runs its tasks).
fn register_font_answer(
    c: &mut Core<FontEngine>,
    data: &[u8],
) -> crate::element::Answer<Result<String, String>> {
    let answer = {
        let _entered = c.components.runtime.enter();
        crate::element::register_font(data)
    };
    c.run_component_tasks();
    answer
}

/// One line 22.75 points tall, as a label with `lineHeight: 22.75`.
struct FractionalLineEngine;

impl TextEngine for FractionalLineEngine {
    type Prepared = ();

    fn prepare(&self, _: &AttributedText) {}

    fn measure(&self, _: &(), _: Option<Points>) -> Size<Points> {
        size_pt(10.0, 22.75)
    }

    fn layout(&self, _: &(), _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

/// Exact brute-force reference for `Core::native_before_at`, scanning every
/// sibling in `parent.children`. Used to pin equivalence of the indexed
/// `ranked_children` + `created_end` fast paths across arbitrary mutations.
fn reference_native_before(c: &Core<FakeEngine>, parent: Key, child: Key) -> Option<NodeId> {
    let children = &c.nodes[parent as usize].children;
    let pos = children.iter().position(|&k| k == child)?;
    let z = c.nodes[child as usize].stack_rank();
    let in_parent = !c.nodes[child as usize].kind.is_root();
    let anchors = |n: &Node| {
        n.created
            && n.layout.is_some()
            && !n.is_overlay()
            && !(n.kind.is_root() && (in_parent || n.root.as_ref().is_some_and(|r| r.held)))
    };
    let mut best: Option<((i32, bool), usize, NodeId)> = None;
    for (i, &k) in children.iter().enumerate() {
        let n = &c.nodes[k as usize];
        if k == child || !anchors(n) {
            continue;
        }
        let rank = n.stack_rank();
        if (rank, i) > (z, pos) && best.is_none_or(|b| (rank, i) < (b.0, b.1)) {
            best = Some((rank, i, n.id));
        }
    }
    match best {
        Some(b) => Some(b.2),
        None if !c.overlays.is_empty() => c.first_overlay_in(parent),
        None => None,
    }
}

fn assert_parent_rank_and_created_invariants(c: &Core<FakeEngine>, parent: Key) {
    let p = &c.nodes[parent as usize];
    assert!(
        !p.detached_children,
        "parent {parent} still has uncompacted detached children"
    );
    let expected_ranked: Vec<Key> = p
        .children
        .iter()
        .copied()
        .filter(|&k| c.nodes[k as usize].stack_rank() != (0, false))
        .collect();
    let got_ranked = p.ranked_children();
    if p.rare.as_deref().is_none_or(|r| r.ranked_ordered) {
        assert_eq!(
            got_ranked,
            expected_ranked.as_slice(),
            "ordered ranked_children drift"
        );
    } else {
        let mut got_sorted = got_ranked.to_vec();
        let mut exp_sorted = expected_ranked.clone();
        got_sorted.sort_unstable();
        exp_sorted.sort_unstable();
        assert_eq!(got_sorted, exp_sorted, "unordered ranked_children drift");
    }
    for (idx, &k) in p.children.iter().enumerate() {
        let n = &c.nodes[k as usize];
        if idx >= p.created_end as usize {
            assert!(
                !(n.created && n.stack_rank() == (0, false)),
                "created rank-0 child at {idx} past created_end={}",
                p.created_end
            );
        }
    }
}

#[derive(Clone, Default)]
struct CountingPreparedEngine {
    live: std::rc::Rc<Cell<usize>>,
    total_prepares: std::rc::Rc<Cell<usize>>,
}

struct TrackedPrepared {
    chars: usize,
    live: std::rc::Rc<Cell<usize>>,
}

impl Drop for TrackedPrepared {
    fn drop(&mut self) {
        self.live.set(self.live.get() - 1);
    }
}

impl TextEngine for CountingPreparedEngine {
    type Prepared = TrackedPrepared;

    fn prepare(&self, text: &AttributedText) -> Self::Prepared {
        self.total_prepares.set(self.total_prepares.get() + 1);
        self.live.set(self.live.get() + 1);
        TrackedPrepared {
            chars: text.text.chars().count(),
            live: self.live.clone(),
        }
    }

    fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
        let natural = prepared.chars as f32 * 8.0;
        let width = max_width.map_or(natural, |m| natural.min(m.0.max(8.0)));
        let per_line = (width / 8.0).floor().max(1.0);
        let lines = ((prepared.chars as f32) / per_line).ceil().max(1.0);
        size_pt(width, lines * 20.0)
    }

    fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
        TextLayout(Arc::new((prepared.chars, size)))
    }
}

/// `count` one-line texts in a column 400 points wide, laid out, for the
/// kept-typesetting tests: the ids of each text and of its string.
fn kept_text_column(
    engine: &CountingPreparedEngine,
    count: u32,
) -> (Core<CountingPreparedEngine>, Vec<(NodeId, NodeId)>) {
    let mut c = Core::new(engine.clone(), Size::new(Points(400.0), Points(300.0)));
    let mut ops = Vec::new();
    let mut ids = Vec::new();
    for i in 0..count {
        let (text_id, leaf_id) = (2 + i * 2, 3 + i * 2);
        ids.push((text_id, leaf_id));
        ops.extend([
            Op::Create {
                id: text_id,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: leaf_id,
                text: format!("Order row {i:04} status: settled!!"),
            },
            Op::Insert {
                parent: text_id,
                child: leaf_id,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: text_id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    c.commit().expect("initial commit");
    assert_eq!(engine.live.get(), 0);
    (c, ids)
}

/// An engine that prepares as [`crate::ApproxTextEngine`] does and counts
/// its blocks' preparations (`prepare_with`; `prepare` measures a sample).
#[derive(Clone, Default)]
struct CountingEngine {
    prepares: Arc<std::sync::atomic::AtomicUsize>,
}

impl CountingEngine {
    fn prepares(&self) -> usize {
        self.prepares.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl TextEngine for CountingEngine {
    type Prepared = crate::ApproxPrepared;

    fn prepare(&self, text: &AttributedText) -> Self::Prepared {
        crate::ApproxTextEngine.prepare(text)
    }

    fn prepare_with(
        &self,
        text: &AttributedText,
        alignments: &crate::AttachmentAlignments,
        options: &crate::TextOptions,
    ) -> Self::Prepared {
        self.prepares
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::ApproxTextEngine.prepare_with(text, alignments, options)
    }

    fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
        crate::ApproxTextEngine.measure(prepared, max_width)
    }

    fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> TextLayout {
        crate::ApproxTextEngine.layout(prepared, size)
    }
}

/// A list of `count` rows, each a cell holding a text that says
/// `label(index)`, bound as the runtime binds them: the mount batch of
/// the commit that laid the rows out.
fn list_of_labels<M: TextEngine>(
    c: &mut Core<M>,
    count: u32,
    label: &dyn Fn(u32) -> String,
) -> MountBatch {
    apply(
        c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Str("100%"))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(20.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(count),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(usize::MAX, &mut binds);
    let mut next_id = 100;
    for bind in binds {
        for (slot, index) in bind.binds {
            let (cell, text, leaf) = (next_id, next_id + 1, next_id + 2);
            next_id += 3;
            apply(
                c,
                vec![
                    Op::Create {
                        id: cell,
                        tag: Tag::Cell,
                    },
                    Op::SetProp {
                        id: cell,
                        prop: Prop::Slot(CellSlot::Item(slot)),
                    },
                    Op::Insert {
                        parent: bind.list,
                        child: cell,
                        before: None,
                    },
                    Op::Create {
                        id: text,
                        tag: Tag::Text,
                    },
                    Op::CreateText {
                        id: leaf,
                        text: label(index),
                    },
                    Op::Insert {
                        parent: text,
                        child: leaf,
                        before: None,
                    },
                    Op::Insert {
                        parent: cell,
                        child: text,
                        before: None,
                    },
                    Op::SetProp {
                        id: cell,
                        prop: Prop::CellIndex(index),
                    },
                ],
            );
        }
    }
    c.commit().expect("the rows are laid out")
}

/// Rows of one view, each a text saying `labels[i]`, inserted into the root.
fn rows_of(c: &mut Core<FakeEngine>, first: u32, labels: &[String]) {
    let mut ops = vec![Op::Create {
        id: first,
        tag: Tag::View,
    }];
    for (i, label) in labels.iter().enumerate() {
        let i = i as u32;
        let (text, chars) = (first + 1 + 2 * i, first + 2 + 2 * i);
        ops.push(Op::Create {
            id: text,
            tag: Tag::Text,
        });
        ops.push(Op::CreateText {
            id: chars,
            text: label.as_str().into(),
        });
        ops.push(Op::Insert {
            parent: text,
            child: chars,
            before: None,
        });
        ops.push(Op::Insert {
            parent: first,
            child: text,
            before: None,
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: first,
        before: None,
    });
    apply(c, ops);
}

/// The sizes of the text contents of a batch, by node.
fn text_sizes(batch: MountBatch) -> Vec<(NodeId, Size<Points>)> {
    batch
        .items
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Text { id, content, .. } => Some((id, content.size)),
            _ => None,
        })
        .collect()
}

/// View 2 holding 40 rows (100..140), with an overlay (300, 310, ...,
/// each holding a view) in each of `overlay_rows`, committed. Releasing a middle row defers taking
/// it out of 2's children (more than `DETACH_DEFER_MIN`).
fn long_view_with_overlays(c: &mut Core<FakeEngine>, overlay_rows: &[NodeId]) {
    let mut rows: Vec<(NodeId, NodeId, &str)> = vec![(2, ROOT_ID, "")];
    rows.extend((0..40).map(|i| (100 + i, 2, "")));
    views(c, &rows);
    for (i, &row) in overlay_rows.iter().enumerate() {
        let overlay = 300 + 10 * i as NodeId;
        apply(
            c,
            vec![
                Op::Create {
                    id: overlay,
                    tag: Tag::Overlay,
                },
                Op::Insert {
                    parent: row,
                    child: overlay,
                    before: None,
                },
            ],
        );
        views(c, &[(overlay + 2, overlay, "")]);
    }
    c.commit().unwrap();
}

/// Group reader 3 (`classes`), holding 40 rows, in hovered group 2; a
/// middle row released, then 3 taken out of the group: restyled, as it
/// reads the group's hover no more.
fn group_reader_leaves_after_a_row_is_released(classes: &str) -> Core<FakeEngine> {
    use crate::tailwind::state::HOVERED;
    let mut c = core();
    view_with_classes(&mut c, 2, "group");
    let mut rows = vec![(3, 2, classes)];
    rows.extend((0..40).map(|i| (100 + i, 3, "h-4")));
    views_in(&mut c, &rows);
    c.commit().unwrap();
    c.set_states(2, HOVERED);
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Release { id: 105 },
            Op::Remove {
                parent: 2,
                child: 3,
            },
        ],
    );
    c.commit();
    apply(
        &mut c,
        vec![Op::Insert {
            parent: ROOT_ID,
            child: 3,
            before: None,
        }],
    );
    c.commit();
    let key = c.key(3).unwrap();
    assert_eq!(c.nodes[key as usize].children.len(), 39);
    c
}

/// A scroll view 100 high (2) over `rows` texts long enough to wrap
/// (10, 12, ...): far from the viewport they are estimated.
fn long_document(rows: u32) -> Core<FakeEngine> {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for i in 0..rows {
        let id = 10 + 2 * i;
        ops.extend([
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: id + 1,
                text: format!(
                    "Row {i} {}",
                    "Variable width body. ".repeat(1 + (i % 9) as usize)
                ),
            },
            Op::Insert {
                parent: id,
                child: id + 1,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    c
}

/// The offset the scrolls of `batch` leave scroll view 2 at, from `from`.
fn scrolled_from(batch: &MountBatch, from: f32) -> f32 {
    batch.items.iter().fold(from, |y, item| match item {
        MountItem::ScrollBy { id: 2, dy, .. } => y + dy.0,
        MountItem::Command {
            id: 2,
            command: Command::ScrollTo { y, .. },
        } => y.0,
        _ => y,
    })
}

/// Scroll view 2 of [`long_document`] after End, pinned, with the last
/// row's id.
fn pinned_at_end() -> (Core<FakeEngine>, NodeId) {
    let mut c = long_document(400);
    let batch = c.commit().unwrap();
    let content = scroll_content_size(&batch, 2).unwrap().height.0;
    c.set_scroll_offset(2, point(Points::ZERO, Points(content - 100.0)), 0);
    c.commit();
    (c, 10 + 2 * 399)
}

mod lazy_rows_reading_their_position;

fn desktop_keys(c: &mut Core<FakeEngine>, reduce_motion: bool) {
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        reduce_motion,
        ..c.components.environment
    });
}

fn scroll_throttle_after_prop(ms: f32) -> f32 {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Listen {
                id: 2,
                event: EventKind::Scroll,
                enabled: true,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Scroll(crate::ScrollProp::EventThrottle(ms)),
            },
        ],
    );
    c.commit();
    c.scroll_listener(2).expect("the scroll view listens").0
}

/// Moves the shared `photo` with a 100 ms transition delayed by `ms`.
fn shared_move_with_delay(ms: f32) -> (Core<FakeEngine>, MountBatch) {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let mut transition = crate::LayoutTransition::new(crate::LayoutCurve::EaseInEaseOut, 100.0);
    transition.delay_ms = ms;
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 10,
                prop: Prop::SharedTransition(Some(transition)),
            },
            Op::SetProp {
                id: 10,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    (c, batch)
}

/// List `id`'s `ScrollOwnership`.
fn ownership_of(c: &Core<FakeEngine>, id: NodeId) -> list::ScrollOwnership {
    c.nodes[c.key(id).unwrap() as usize]
        .list
        .as_ref()
        .unwrap()
        .ownership()
}

/// A row sized by its content, around a text with a maximum width and a
/// fixed 24pt sibling: the frames of the row and of the text (#6322).
fn row_around_max_width_text(
    text_style: &[(&str, StyleValue<'_>)],
    class: Option<&str>,
) -> (Bounds<Points>, Bounds<Points>) {
    let mut c = core();
    let mut style = vec![("maxWidth", StyleValue::Number(120.0))];
    style.extend_from_slice(text_style);
    let mut ops = vec![
        Op::Create {
            id: 7,
            tag: Tag::View,
        },
        style_op(7, &[("alignItems", StyleValue::Str("flex-start"))]),
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(2, &[("flexDirection", StyleValue::Str("row"))]),
        Op::Create {
            id: 4,
            tag: Tag::Text,
        },
        style_op(4, &style),
        Op::CreateText {
            id: 5,
            text: "x".repeat(50),
        },
        Op::Create {
            id: 6,
            tag: Tag::View,
        },
        style_op(
            6,
            &[
                ("width", StyleValue::Number(24.0)),
                ("height", StyleValue::Number(24.0)),
                ("flexShrink", StyleValue::Number(0.0)),
            ],
        ),
    ];
    if let Some(class) = class {
        ops.push(class_op(4, class));
    }
    for (parent, child) in [(4, 5), (2, 4), (2, 6), (7, 2), (ROOT_ID, 7)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    (frame_of(&batch, 2).unwrap(), frame_of(&batch, 4).unwrap())
}

mod animation;
mod controlled_inputs;
mod events;
mod focus;
mod hero_links;
mod images;
mod inputs;
mod layout;
mod lists;
mod maka_local;
mod misc;
mod overlays;
mod scroll;
mod shared_crossfade;
mod shared_layout;
mod shared_motion;
mod shared_scope;
mod styles;
mod text_1;
mod text_2;
mod tree_1;
mod tree_2;
mod web;
mod windows;
