//! An image fits the box its part's classes give it, at its own aspect
//! ratio: a height or width the box caps shrinks the image with it, so it
//! never covers what comes after.

use nsh_base::rich_editor::view::RichEditorClasses;
use nsh_core::ViewKind;

use super::*;

#[derive(Clone, PartialEq, Props)]
struct ImagesProps {
    sessions: Vec<EditorSession>,
    classes: Vec<String>,
    /// The column is in a row that leaves its height to its content.
    loose: bool,
}

/// An editor per case in a column 400 points wide, its images' part styled
/// with the case's classes.
#[component]
fn Images(props: ImagesProps) -> impl IntoElement {
    let column = view()
        .w(px(400.0))
        .children(
            props
                .sessions
                .iter()
                .zip(&props.classes)
                .map(|(session, class)| {
                    let mut classes = RichEditorClasses::default();
                    classes.nodes =
                        Some([("image".to_owned(), class.clone())].into_iter().collect());
                    rich_editor().editor(session.clone()).classes(classes)
                }),
        );
    let column = match props.loose {
        true => view().flex_row().items_start().child(column),
        false => column,
    };
    view().child(column).child(text("Ready"))
}

/// A 200 x 100 image alone in its paragraph (or, a block, between the
/// paragraphs), then `after`.
fn image_session(block: bool) -> EditorSession {
    session_of(block, json!({"src": "a.png", "width": 200, "height": 100}))
}

fn session_of(block: bool, attrs: serde_json::Value) -> EditorSession {
    let schema = schema();
    let mut spec = schema.spec().clone();
    if block {
        let image = &mut spec.nodes.iter_mut().find(|(n, _)| n == "image").unwrap().1;
        image.inline = false;
        image.group = Some("block".into());
    }
    let schema = nsh_base::rich_editor::model::Schema::new(spec).unwrap();
    let image = json!({"type": "image", "attrs": attrs});
    let image = match block {
        true => image,
        false => json!({"type": "paragraph", "content": [image]}),
    };
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": [
            image, {"type": "paragraph", "content": [{"type": "text", "text": "after"}]}
        ]}))
        .unwrap();
    let state = EditorState::create(EditorStateConfig::new(schema).doc(doc)).unwrap();
    EditorSession::new(state, NodeViews::new())
}

#[test]
fn an_image_shrinks_with_the_box_its_classes_give() {
    let cases = [
        ("", (200.0, 100.0)),
        ("max-h-[40px]", (80.0, 40.0)),
        ("h-[40px]", (80.0, 40.0)),
        ("max-w-[50px]", (50.0, 25.0)),
        ("w-[50px]", (50.0, 25.0)),
        ("max-w-[50px] max-h-[10px]", (20.0, 10.0)),
        ("max-w-full max-h-[40px]", (80.0, 40.0)),
        ("max-h-[400px]", (200.0, 100.0)),
    ];
    let mut wrong = Vec::new();
    for (block, loose) in [(false, false), (false, true), (true, false), (true, true)] {
        let sessions: Vec<_> = cases.iter().map(|_| image_session(block)).collect();
        let config = EngineConfig {
            viewport: Size::new(px(800.0), px(2000.0)),
            ..EngineConfig::new(nsh_testing::windowed_root_with::<Images>(move || {
                ImagesProps {
                    sessions: sessions.clone(),
                    loose,
                    classes: cases.iter().map(|(class, _)| (*class).to_owned()).collect(),
                }
            }))
        };
        let mut app = Headless::start(config).expect("the engine starts");
        app.wait_for("text:Ready").unwrap();
        let nodes = app.screen().layout_nodes();
        let images: Vec<_> = nodes.iter().filter(|n| n.kind == ViewKind::Image).collect();
        assert_eq!(images.len(), cases.len());
        let afters: Vec<_> = nodes
            .iter()
            .filter(|n| n.text.as_ref().is_some_and(|t| t.text.text == "after"))
            .collect();
        for (((class, size), image), after) in cases.iter().zip(images).zip(afters) {
            let got = (image.bounds.size.width.0, image.bounds.size.height.0);
            // The node's box: around the image's own fitting box.
            let parent = |n: &nsh_testing::LayoutNode| {
                nodes.iter().find(|p| p.id == n.parent).expect("a parent")
            };
            let outer = parent(parent(image)).bounds;
            // An inline box is the image's size (capped on both sides, it is
            // the caps'); a block box is as wide as the text, and ends where
            // the next block starts.
            let both = *class == "max-w-[50px] max-h-[10px]";
            let fits = match block {
                true => (image.bounds.bottom() - after.bounds.top()).0.abs() <= 0.5,
                false => {
                    outer.size.height == image.bounds.size.height
                        && (both || outer.size.width == image.bounds.size.width)
                }
            };
            if got != *size || !fits {
                wrong.push(format!(
                    "block={block} loose={loose} {class:?}: {got:?} rather than {size:?}, image {:?}, box {outer:?}, after {:?}",
                    image.bounds, after.bounds
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn an_image_stands_where_its_box_places_it() {
    let sized = json!({"src": "a.png", "width": 200, "height": 100});
    // Its height is not known until it loads.
    let loading = json!({"src": "a.png", "width": 200});
    // Nor its width.
    let unknown = json!({"src": "a.png"});
    // In the box: the image's x, y, width and height; then the box's size.
    let cases = [
        (false, &sized, "w-full", [0, 0, 200, 100, 400, 100]),
        (
            false,
            &sized,
            "w-full justify-center items-center",
            [100, 0, 200, 100, 400, 100],
        ),
        (
            false,
            &sized,
            "md:w-full flex-row justify-center",
            [100, 0, 200, 100, 400, 100],
        ),
        (
            false,
            &sized,
            "w-full max-h-[40px]",
            [0, 0, 80, 40, 400, 40],
        ),
        (
            false,
            &sized,
            "items-center max-h-[40px]",
            [0, 0, 80, 40, 80, 40],
        ),
        (false, &loading, "", [0, 0, 200, 0, 200, 0]),
        (false, &loading, "h-[24px]", [0, 0, 200, 0, 200, 24]),
        (false, &loading, "min-h-[24px]", [0, 0, 200, 0, 200, 24]),
        (false, &unknown, "h-[24px]", [0, 0, 0, 0, 0, 24]),
        (true, &sized, "items-center", [100, 0, 200, 100, 400, 100]),
        (true, &sized, "items-end", [200, 0, 200, 100, 400, 100]),
        (
            true,
            &sized,
            "max-h-[40px] flex-row",
            [0, 0, 80, 40, 400, 40],
        ),
        (true, &loading, "", [0, 0, 200, 0, 400, 0]),
    ];
    let sessions: Vec<_> = cases
        .iter()
        .map(|(block, attrs, ..)| session_of(*block, (*attrs).clone()))
        .collect();
    let classes: Vec<_> = cases.iter().map(|case| case.2.to_owned()).collect();
    let config = EngineConfig {
        viewport: Size::new(px(800.0), px(2000.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Images>(move || {
            ImagesProps {
                sessions: sessions.clone(),
                loose: false,
                classes: classes.clone(),
            }
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let nodes = app.screen().layout_nodes();
    let images: Vec<_> = nodes.iter().filter(|n| n.kind == ViewKind::Image).collect();
    assert_eq!(images.len(), cases.len());
    for ((block, _, class, expected), image) in cases.iter().zip(images) {
        let parent = |n: &nsh_testing::LayoutNode| {
            nodes.iter().find(|p| p.id == n.parent).expect("a parent")
        };
        let (image, around) = (image.bounds, parent(parent(image)).bounds);
        let got = [
            image.origin.x - around.origin.x,
            image.origin.y - around.origin.y,
            image.size.width,
            image.size.height,
            around.size.width,
            around.size.height,
        ]
        .map(|side| side.0.round() as i32);
        assert_eq!(got, *expected, "block={block} {class:?}");
    }
}
