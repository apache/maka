//! What an edit costs follows what it changes: typing before a block's
//! inline node views moves them, without making their views again.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// How many inline `tag` views [`CountedTag`] made.
static MADE: AtomicUsize = AtomicUsize::new(0);

/// [`TagView`], counting the views it makes.
struct CountedTag;

impl NodeView for CountedTag {
    fn create(&self, cx: &NodeViewCx, node: &Node) -> AnyElement {
        MADE.fetch_add(1, Ordering::SeqCst);
        TagView.create(cx, node)
    }
}

/// A paragraph of `n` inline tags, each after some text.
fn tags(n: usize) -> Value {
    let mut content = Vec::new();
    for _ in 0..n {
        content.push(json!({"type": "text", "text": " and "}));
        content.push(json!({"type": "tag"}));
    }
    json!({"type": "doc", "content": [{"type": "paragraph", "content": content}]})
}

/// An editor of `doc` whose tags are [`CountedTag`]s.
fn start_counted(doc: Value) -> Headless {
    start_session(
        move || {
            let session = session(doc.clone());
            session.set_node_views(
                NodeViews::new()
                    .with("stock", Arc::new(StockCard))
                    .with("tag", Arc::new(CountedTag)),
            );
            session
        },
        Os::Linux,
        false,
        Idiom::Desktop,
    )
}

#[test]
fn typing_before_inline_node_views_makes_none_again() {
    let n = 40;
    let mut app = start_counted(tags(n));
    see(&mut app, "Tag Some(6) false");
    let first = MADE.load(Ordering::SeqCst);
    assert!(first >= n, "{first} views made for {n} tags");
    app.type_text("id:editor", "cd").unwrap();
    see(&mut app, &doc(&format!("cd{}", " and @".repeat(n))));
    assert_eq!(
        MADE.load(Ordering::SeqCst),
        first,
        "views made again by typing"
    );
}

#[test]
fn a_kept_inline_node_view_answers_its_new_position() {
    let mut app = start(tags(2));
    see(&mut app, "Tag Some(6) false");
    app.type_text("id:editor", "c").unwrap();
    see(&mut app, &doc("c and @ and @"));
    // The second tag, kept, is selected where it now is.
    app.press("id:tag >> nth=1").unwrap();
    see(&mut app, "Sel 13-14");
    see(&mut app, "Tag Some(13) true");
}
