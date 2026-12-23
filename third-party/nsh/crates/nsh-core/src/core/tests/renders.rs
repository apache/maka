use serde_json::json;

use super::*;
use crate::{
    Prop,
    element::{AnyValue, Props, Registry, Rendered, Renderer, Root, dynamic},
    prelude::*,
};

/// Renders each item (`key:label`) with the app's function, keyed by
/// its key; in one paragraph when `inline`.
#[derive(Clone, PartialEq, Props)]
struct ShelfProps {
    #[prop(default)]
    items: crate::element::Prop<Vec<String>>,
    #[prop(default)]
    inline: bool,
    render_item: crate::element::Prop<Option<Renderer<String>>>,
}

fn split(item: &str) -> (String, String) {
    let (key, label) = item.split_once(':').unwrap_or((item, item));
    (key.to_owned(), label.to_owned())
}

#[component]
fn Shelf(props: ShelfProps) -> impl IntoElement {
    let rows = each(
        props.items,
        |item: &String| split(item).0,
        move |item, _| {
            // (A row's root is a node: an `Each` keeps rows by it.)
            view().child(dynamic(move || -> Option<Rendered> {
                let (key, label) = split(&item.get());
                props.render_item.get().map(|r| r.render(key, label))
            }))
        },
    );
    if props.inline {
        text("on the shelf: ").child(rows).into_element()
    } else {
        view().child(rows).into_element()
    }
}

fn core_with_shelf(inline: bool) -> Core<FakeEngine> {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Shelf>();
    c.set_components(registry);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Component(std::any::type_name::<Shelf>().into()),
        },
        Op::SetProp {
            id: 2,
            prop: Prop::RustProp(
                "renderItem",
                Some(AnyValue::new(Some(Renderer::<String>::__js_of(
                    "renderItem",
                    2,
                )))),
            ),
        },
        items(&["a:Apple", "b:Banana"]),
    ];
    if inline {
        ops.push(Op::SetProp {
            id: 2,
            prop: rust_prop::<ShelfProps>("inline", Some(json!(true))),
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    c
}

fn items(items: &[&str]) -> Op {
    Op::SetProp {
        id: 2,
        prop: rust_prop::<ShelfProps>("items", Some(json!(items))),
    }
}

/// What the core asked JS: `$render key value` / `$unrender key`.
fn asked(c: &mut Core<FakeEngine>) -> Vec<String> {
    js_events(c)
        .into_iter()
        .filter_map(|(host, _, payload)| match payload {
            EventPayload::Native { name, data } if name.starts_with("$") => {
                assert_eq!(host, 2);
                assert_eq!(data["prop"], "renderItem");
                let key = data["key"].as_str().unwrap().to_owned();
                Some(match data.get("value") {
                    Some(v) => format!("{name} {key} {}", v.as_str().unwrap()),
                    None => format!("{name} {key}"),
                })
            }
            _ => None,
        })
        .collect()
}

/// JS's answer to `$render key`: holder `holder` with a text of
/// `label`, inserted into the host.
fn holder(holder: NodeId, key: &str, label: &str) -> Vec<Op> {
    vec![
        Op::Create {
            id: holder,
            tag: Tag::View,
        },
        Op::SetProp {
            id: holder,
            prop: Prop::ComponentRender(format!("renderItem\u{1f}{key}").into()),
        },
        Op::Create {
            id: holder + 2,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: holder + 4,
            text: label.into(),
        },
        Op::Insert {
            parent: holder + 2,
            child: holder + 4,
            before: None,
        },
        Op::Insert {
            parent: holder,
            child: holder + 2,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: holder,
            before: None,
        },
    ]
}

fn parent_of(c: &Core<FakeEngine>, id: NodeId) -> Option<NodeId> {
    let key = c.key(id).ok()?;
    let parent = c.nodes[key as usize].parent;
    (parent != NO_KEY).then(|| c.nodes[parent as usize].id)
}

#[test]
fn js_renders_each_key_once_per_value_and_releases_it() {
    let mut c = core_with_shelf(false);
    c.commit().unwrap();
    assert_eq!(asked(&mut c), ["$render a Apple", "$render b Banana"]);
    apply(&mut c, holder(10, "a", "Apple"));
    apply(&mut c, holder(20, "b", "Banana"));
    c.commit().unwrap();
    // Each holder is the only child of its placeholder, a view of the
    // core's in the component's view.
    let (a, b) = (parent_of(&c, 10).unwrap(), parent_of(&c, 20).unwrap());
    assert_eq!((a % 2, b % 2), (1, 1));
    assert_ne!(a, b);
    // In their rows.
    let row = |p| parent_of(&c, p).and_then(|r| parent_of(&c, r));
    assert_eq!(row(a), row(b));
    assert!(asked(&mut c).is_empty());
    // An equal value asks nothing; a new one asks again; the holder of
    // the new render replaces the old one.
    apply(&mut c, vec![items(&["a:Apple", "b:Banana"])]);
    let _ = c.commit();
    assert!(asked(&mut c).is_empty());
    apply(&mut c, vec![items(&["a:Avocado", "b:Banana"])]);
    let _ = c.commit();
    assert_eq!(asked(&mut c), ["$render a Avocado"]);
    apply(&mut c, holder(30, "a", "Avocado"));
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 10,
            },
            Op::Release { id: 10 },
        ],
    );
    c.commit().unwrap();
    assert_eq!(parent_of(&c, 30), Some(a));
    // A key that leaves is released once.
    apply(&mut c, vec![items(&["b:Banana"])]);
    let _ = c.commit();
    assert_eq!(asked(&mut c), ["$unrender a"]);
    assert_eq!(parent_of(&c, 30), None, "out of the tree");
    assert!(c.key(a).is_err(), "the placeholder went");
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 30,
            },
            Op::Release { id: 30 },
        ],
    );
    let _ = c.commit();
    assert!(asked(&mut c).is_empty());
    // Back: rendered again.
    apply(&mut c, vec![items(&["a:Apple", "b:Banana"])]);
    let _ = c.commit();
    assert_eq!(asked(&mut c), ["$render a Apple"]);
    // The host goes: nothing is left of its renders.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Release { id: 2 },
        ],
    );
    let _ = c.commit();
    assert!(c.components.renders.is_empty());
}

#[test]
fn a_holder_coming_after_its_key_left_stays_out_of_the_tree() {
    let mut c = core_with_shelf(false);
    c.commit().unwrap();
    asked(&mut c);
    apply(&mut c, vec![items(&["b:Banana"])]);
    let _ = c.commit();
    assert_eq!(asked(&mut c), ["$unrender a"]);
    // JS answers the first ask after the core moved on.
    apply(&mut c, holder(10, "a", "Apple"));
    let _ = c.commit();
    assert_eq!(parent_of(&c, 10), None);
}

#[test]
fn renders_in_a_paragraph_are_inline_views() {
    let mut c = core_with_shelf(true);
    c.commit().unwrap();
    assert_eq!(asked(&mut c), ["$render a Apple", "$render b Banana"]);
    apply(&mut c, holder(10, "a", "Apple"));
    let batch = c.commit().unwrap();
    let place = parent_of(&c, 10).unwrap();
    // The row is an inline view of the paragraph.
    let paragraph = parent_of(&c, parent_of(&c, place).unwrap()).unwrap();
    let key = c.key(paragraph).unwrap();
    assert_eq!(c.nodes[key as usize].kind, Kind::Text);
    // Laid out as an attachment of the paragraph: it has a frame.
    assert!(frame_of(&batch, place).is_some(), "{:?}", batch.items);
}

/// One render placed straight in a paragraph (as `TextView` places
/// `renderCustom`'s inline nodes).
#[derive(Clone, PartialEq, Props)]
struct MentionProps {
    render_item: crate::element::Prop<Option<Renderer<String>>>,
}

#[component]
fn Mention(props: MentionProps) -> impl IntoElement {
    text("Hi ").child(dynamic(move || -> Option<Rendered> {
        props
            .render_item
            .get()
            .map(|r| r.render("a", "Ann".to_owned()))
    }))
}

/// The placeholder and JS's holder are not the app's views: the
/// content's `verticalAlign` places the render in its line.
#[test]
fn a_render_in_a_paragraph_sits_by_its_contents_vertical_align() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Mention>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Mention>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::RustProp(
                    "renderItem",
                    Some(AnyValue::new(Some(Renderer::<String>::__js_of(
                        "renderItem",
                        2,
                    )))),
                ),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert_eq!(asked(&mut c), ["$render a Ann"]);
    // JS's holder (10) of the content, a chip (12) set in the middle.
    let chip = |align: &'static str| {
        style_op(
            12,
            &[
                ("width", StyleValue::Number(30.0)),
                ("height", StyleValue::Number(20.0)),
                ("verticalAlign", StyleValue::Str(align)),
            ],
        )
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 10,
                prop: Prop::ComponentRender("renderItem\u{1f}a".into()),
            },
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            chip("middle"),
            Op::Insert {
                parent: 10,
                child: 12,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 10,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let place = parent_of(&c, 10).unwrap();
    let paragraph = parent_of(&c, place).unwrap();
    let align = |c: &mut Core<FakeEngine>| {
        let layout = c.nodes[c.key(paragraph).unwrap() as usize].layout.unwrap();
        let cx = c.text_cx(layout);
        assert_eq!(cx.text.attachments.len(), 1);
        cx.alignments.get(cx.text.attachments[0].index)
    };
    assert_eq!(align(&mut c), crate::VerticalAlign::Middle);
    // A change of the content's builds the text again.
    apply(&mut c, vec![chip("text-top")]);
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Text { id, .. } if *id == paragraph)),
        "{:?}",
        batch.items
    );
    assert_eq!(align(&mut c), crate::VerticalAlign::TextTop);
}

#[component]
fn InlineSpanMention(props: MentionProps) -> impl IntoElement {
    text("Hi ").child(dynamic(move || -> Option<Rendered> {
        props
            .render_item
            .get()
            .map(|r| r.__render_inline("a", "Ann".to_owned()))
    }))
}

#[test]
fn a_render_inline_text_holder_flattens_into_its_paragraph_and_a_view_stays_an_attachment() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<InlineSpanMention>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<InlineSpanMention>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::RustProp(
                    "renderItem",
                    Some(AnyValue::new(Some(Renderer::<String>::__js_of(
                        "renderItem",
                        2,
                    )))),
                ),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let mut events = Vec::new();
    c.take_events(&mut events);
    let asked_events = events
        .into_iter()
        .filter_map(|e| match e {
            crate::element::JsEvent::Render {
                host,
                prop,
                key,
                inline,
                ..
            } => Some((host, prop, key.to_string(), inline)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(asked_events, [(2, "renderItem", "a".to_owned(), true)]);

    // Case 1: JS creates a Tag::Text holder (10) containing a Tag::Text span (12) -> zero attachments.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 10,
                tag: Tag::Text,
            },
            Op::SetProp {
                id: 10,
                prop: Prop::ComponentRender("renderItem\u{1f}a".into()),
            },
            Op::Create {
                id: 12,
                tag: Tag::Text,
            },
            Op::SetProp {
                id: 12,
                prop: Prop::TestId(Some("inline-span".into())),
            },
            Op::CreateText {
                id: 14,
                text: "Ann".into(),
            },
            Op::Insert {
                parent: 12,
                child: 14,
                before: None,
            },
            Op::Insert {
                parent: 10,
                child: 12,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 10,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let place = parent_of(&c, 10).unwrap();
    let paragraph = parent_of(&c, place).unwrap();
    let p_key = c.key(paragraph).unwrap();
    let layout = c.nodes[p_key as usize].layout.unwrap();
    {
        let cx = c.text_cx(layout);
        assert_eq!(cx.text.text, "Hi Ann");
        assert!(
            cx.text.attachments.is_empty(),
            "inline <Text> inside render_inline must not create an attachment: {:?}",
            cx.text.attachments
        );
        assert_eq!(cx.text.test_ids.len(), 1);
        assert_eq!(cx.text.test_ids[0].test_id.as_ref(), "inline-span");
        assert_eq!((cx.text.test_ids[0].start, cx.text.test_ids[0].end), (3, 6));
    }

    // Case 2: Returning a <View> chip (20) inside the Tag::Text holder still renders as an attachment.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 10,
                child: 12,
            },
            Op::Release { id: 12 },
            Op::Release { id: 14 },
            Op::Create {
                id: 20,
                tag: Tag::View,
            },
            style_op(
                20,
                &[
                    ("width", StyleValue::Number(30.0)),
                    ("height", StyleValue::Number(20.0)),
                    ("verticalAlign", StyleValue::Str("middle")),
                ],
            ),
            Op::Insert {
                parent: 10,
                child: 20,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let cx = c.text_cx(layout);
    assert_eq!(cx.text.attachments.len(), 1);
    assert_eq!(
        cx.alignments.get(cx.text.attachments[0].index),
        crate::VerticalAlign::Middle
    );
}

#[test]
fn rust_renderer_render_inline_flattens_text_span_without_attachment() {
    #[component]
    fn Host() -> impl IntoElement {
        let r = Renderer::new(|name: &String| text(name.clone()).test_id("rust-inline"));
        view().child(text("Hi ").child(r.__render_inline("k", "World".to_owned())))
    }
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Host>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Host>().into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let host_key = c.key(2).unwrap();
    let para_key = c.nodes[host_key as usize].children[0];
    assert_eq!(c.nodes[para_key as usize].kind, Kind::Text);
    let layout = c.nodes[para_key as usize].layout.unwrap();
    let cx = c.text_cx(layout);
    assert_eq!(cx.text.text, "Hi World");
    assert!(cx.text.attachments.is_empty());
    assert_eq!(cx.text.test_ids.len(), 1);
    assert_eq!(cx.text.test_ids[0].test_id.as_ref(), "rust-inline");
}

/// A popup's list: a scroll view as long as its rows (up to 300 pt),
/// the rows in its viewport, each drawn by the app's function, keyed by
/// their items' keys.
#[derive(Clone, PartialEq, Props)]
struct PickerProps {
    #[prop(default)]
    items: crate::element::Prop<Vec<String>>,
    render_item: crate::element::Prop<Option<Renderer<String>>>,
}

#[component]
fn Picker(props: PickerProps) -> impl IntoElement {
    let (items, render) = (props.items, props.render_item);
    view().max_h(px(300.0)).child(
        scroll().flex_shrink(1.0).min_h(px(0.0)).child(
            list(
                move || items.with(Vec::len),
                move |at| {
                    view().child(dynamic(move || -> Option<Rendered> {
                        let (key, label) = items.with(|i| split(&i[at.index()]));
                        render.get().map(|r| r.render(key, label))
                    }))
                },
            )
            .keys(move || items.with(|i| i.iter().map(|i| split(i).0).collect::<Vec<_>>()))
            .viewport(ListViewport::Parent),
        ),
    )
}

#[test]
fn a_lists_rows_drawn_by_js_are_measured_once_their_drawing_arrives() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Picker>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Picker>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::RustProp(
                    "renderItem",
                    Some(AnyValue::new(Some(Renderer::<String>::__js_of(
                        "renderItem",
                        2,
                    )))),
                ),
            },
            Op::SetProp {
                id: 2,
                prop: rust_prop::<PickerProps>("items", Some(json!(["a:Apple", "b:Banana"]))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // Asked in no particular order.
    let mut renders = asked(&mut c);
    renders.sort();
    assert_eq!(renders, ["$render a Apple", "$render b Banana"]);
    let scroll = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: crate::ViewKind::Scroll,
            } => Some(*id),
            _ => None,
        })
        .expect("the scroll view");
    // The rows hold only their placeholders: they keep their estimates
    // (50 pt) instead of measuring nothing, which would leave the
    // scroll view no viewport to render them in.
    let height = |batch: &MountBatch| frame_of(batch, scroll).map(|f| f.size.height.0);
    assert_eq!(height(&batch), Some(100.0), "{:?}", batch.items);

    // JS's drawings arrive: the rows are measured in this commit (16 pt
    // each), the scroll view follows and the rows are placed.
    apply(&mut c, holder(10, "a", "Apple"));
    apply(&mut c, holder(20, "b", "Banana"));
    let batch = c.commit().unwrap();
    assert_eq!(height(&batch), Some(32.0), "{:?}", batch.items);
    let cell = |holder: NodeId| {
        let mut key = c.key(holder).unwrap();
        loop {
            let parent = c.nodes[key as usize].parent;
            assert_ne!(parent, NO_KEY, "in a cell");
            if c.nodes[parent as usize].list.is_some() {
                return c.nodes[key as usize].id;
            }
            key = parent;
        }
    };
    let rows: Vec<(f32, f32)> = [10, 20]
        .into_iter()
        .map(|h| {
            let frame = frame_of(&batch, cell(h)).expect("the row is placed");
            (frame.origin.y.0, frame.size.height.0)
        })
        .collect();
    assert_eq!(rows, [(0.0, 16.0), (16.0, 16.0)], "{:?}", batch.items);
    // What JS drew is laid out in them.
    for holder in [10, 20] {
        let frame = frame_of(&batch, holder).expect("the holder is laid out");
        assert_eq!(frame.size.height.0, 16.0);
    }
}

#[test]
fn js_rendered_rust_list_rows_defer_content_size_change_until_holders_arrive() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Picker>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Picker>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::RustProp(
                    "renderItem",
                    Some(AnyValue::new(Some(Renderer::<String>::__js_of(
                        "renderItem",
                        2,
                    )))),
                ),
            },
            Op::SetProp {
                id: 2,
                prop: rust_prop::<PickerProps>("items", Some(json!(["a:Apple", "b:Banana"]))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let _ = batch;
    let list_id = c
        .nodes
        .iter()
        .find_map(|(_, n)| n.list.as_ref().map(|_| n.id))
        .expect("the list");
    // Attach `onContentSizeChange` to the parent-viewport list while the
    // render-slot holders are still pending.
    apply(
        &mut c,
        vec![Op::Listen {
            id: list_id,
            event: EventKind::ContentSizeChange,
            enabled: true,
        }],
    );
    let content_sizes = |c: &mut Core<FakeEngine>| {
        js_events(c)
            .into_iter()
            .filter_map(|(id, kind, p)| match (kind, p) {
                (EventKind::ContentSizeChange, EventPayload::Map(fields)) => fields
                    .iter()
                    .find(|(k, _)| *k == "height")
                    .and_then(|(_, v)| match v {
                        PayloadValue::Number(h) => Some((id, *h)),
                        _ => None,
                    }),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // Still awaiting JS holders: the list does not leak the transient 100 pt estimate.
    c.commit();
    assert!(content_sizes(&mut c).is_empty());

    // JS holders arrive (16 pt each): the list reports the exact 32 pt height.
    apply(&mut c, holder(10, "a", "Apple"));
    apply(&mut c, holder(20, "b", "Banana"));
    c.commit().unwrap();
    let reported = content_sizes(&mut c);
    assert_eq!(reported, vec![(list_id, 32.0)]);
}

#[test]
fn a_row_drawn_by_js_stays_in_its_cell_when_rows_before_it_go() {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Picker>();
    c.set_components(registry);
    let fruits = [
        "a:Apple", "b:Banana", "c:Cherry", "d:Date", "e:Elder", "f:Fig",
    ];
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Picker>().into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::RustProp(
                    "renderItem",
                    Some(AnyValue::new(Some(Renderer::<String>::__js_of(
                        "renderItem",
                        2,
                    )))),
                ),
            },
            Op::SetProp {
                id: 2,
                prop: rust_prop::<PickerProps>("items", Some(json!(fruits))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert_eq!(asked(&mut c).len(), 6);
    for (i, fruit) in fruits.iter().enumerate() {
        let (key, label) = split(fruit);
        apply(&mut c, holder(10 * (i as NodeId + 1), &key, &label));
    }
    c.commit().unwrap();
    let (elder, fig) = (parent_of(&c, 50).unwrap(), parent_of(&c, 60).unwrap());

    // A filter keeps the last two: their cells move up to rows 0 and 1.
    // The freed cells of Apple and Banana read the rows now at their
    // old indices, Elder and Fig, and place them too; the rows' own
    // cells keep showing them.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: rust_prop::<PickerProps>("items", Some(json!(["e:Elder", "f:Fig"]))),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        (parent_of(&c, 50), parent_of(&c, 60)),
        (Some(elder), Some(fig)),
        "{:?}",
        batch.items
    );
    let mut renders = asked(&mut c);
    renders.sort();
    assert_eq!(
        renders,
        ["$unrender a", "$unrender b", "$unrender c", "$unrender d"]
    );
}

/// A Rust view passing a closure: rendered on the spot.
#[derive(Clone, PartialEq, Props)]
struct ShelvesProps {}

#[component]
fn Shelves(_props: ShelvesProps) -> impl IntoElement {
    shelf()
        .items(vec!["a:Apple".to_owned(), "b:Banana".to_owned()])
        .render_item(|label| text(format!("[{label}]")))
}

#[test]
fn a_rust_renderer_renders_in_place() {
    let mut c = core();
    c.mount_root(&Root::new::<Shelves>(|| ShelvesProps {}));
    let batch = c.commit().unwrap();
    let texts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["[Apple]", "[Banana]"]);
    assert!(js_events(&mut c).is_empty());
}

/// A view styling a part with the app's classes.
#[derive(Clone, PartialEq, Props)]
struct CardProps {
    #[prop(default)]
    heading_class: crate::element::Prop<Option<SharedString>>,
}

#[component]
fn Card(props: CardProps) -> impl IntoElement {
    view().child(
        view()
            .bg(crate::element::palette::RED.shade(500))
            .border_2()
            .app_class(props.heading_class),
    )
}

fn core_with_card(class: &str) -> Core<FakeEngine> {
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<Card>();
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component(std::any::type_name::<Card>().into()),
            },
            card_class(class),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c
}

fn card_class(class: &str) -> Op {
    Op::SetProp {
        id: 2,
        prop: rust_prop::<CardProps>("headingClass", Some(json!(class))),
    }
}

/// The heading's view: the host's only child.
fn heading(c: &Core<FakeEngine>) -> NodeId {
    let key = c.key(2).unwrap();
    let child = c.nodes[key as usize].children[0];
    c.nodes[child as usize].id
}

#[test]
fn the_apps_classes_go_after_an_elements_own_styles() {
    let mut c = core_with_card("bg-white dark:bg-black");
    let batch = c.commit().unwrap();
    let id = heading(&c);
    let style = view_style_of(&batch, id).unwrap();
    // The app's background wins; the view's own border stays.
    assert_eq!(style.background_color, Color(0xffff_ffff));
    assert_eq!(style.borders.widths.to_array().map(|w| w.0), [2.0; 4]);
    // Dark: the app's dark variant.
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, id).unwrap().background_color,
        Color(0x0000_00ff)
    );
    // Another class from the app: applied again, on the same node.
    apply(&mut c, vec![card_class("bg-red-500 dark:bg-white")]);
    let batch = c.commit().unwrap();
    assert_eq!(heading(&c), id);
    assert_eq!(
        view_style_of(&batch, id).unwrap().background_color,
        Color(0xffff_ffff)
    );
    // None: the view's own.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: rust_prop::<CardProps>("headingClass", None),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, id).unwrap().background_color,
        Color::from(crate::element::palette::RED.shade(500))
    );
}

#[component]
fn TokenChild() -> impl IntoElement {
    view().w(px(9.0)).h(px(2.0))
}

#[component]
fn TokenParent() -> impl IntoElement {
    view().child(token_child().app_class(Some(SharedString::from("w-(--width)"))))
}

#[test]
fn token_values_restyle_classes_given_to_nested_components() {
    let mut tokens = crate::element::tokens::sample();
    tokens.set_number("width", -1.0);
    let mut c = core();
    c.set_tokens(tokens);
    c.mount_root(&Root::of::<TokenParent>());
    let batch = c.commit().unwrap();
    let child = c
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.children.is_empty() && node.frame.size.width.0 == 9.0).then_some(node.id)
        })
        .expect("the child keeps its own 9pt width");
    assert_eq!(
        frame_of(&batch, child).map(|frame| frame.size.width.0),
        Some(9.0),
        "{:?}",
        batch.items
    );

    let mut tokens = crate::element::tokens::sample();
    tokens.set_number("width", 4.0);
    c.set_tokens(tokens);
    let batch = c
        .commit()
        .expect("the token value change restyles the child");
    assert_eq!(
        frame_of(&batch, child).map(|frame| frame.size.width.0),
        Some(4.0),
        "{:?}",
        batch.items
    );
}
