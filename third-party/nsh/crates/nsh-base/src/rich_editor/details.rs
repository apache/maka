//! Collapsible details: a block whose content folds away behind a summary
//! line (`<details><summary>`), as NGA's `[collapse]` and Notion's toggles
//! are.
//!
//! Tiptap's Details shape and names: `details` holds `detailsSummary`
//! (the title line, inline content edited in place) and `detailsContent`
//! (the blocks it hides). The document's `open` attribute is the state the
//! block is first drawn in; the fold after that is the view's (a press on
//! the marker), so folding is neither an edit nor an undo step, and a
//! read-only editor folds too. The node's own keys (ahead of the base
//! keymap): Backspace in a fold that holds nothing deletes it.

use serde_json::Value;

use super::{
    commands::{BoxCommand, Dispatch, command},
    extensions::Extension,
    model::{
        AttrParse, AttrSpec, Attrs, DomOutputSpec, Node, NodeSpec, NodeType, ParseRule, Slice,
    },
    state::{EditorState, Selection, TextSelection},
    transform::replace_step,
};

/// The attribute the state a details block is first drawn in is in.
pub(crate) const OPEN: &str = "open";

/// The summary's node type.
pub(crate) const SUMMARY: &str = "detailsSummary";

/// The content's node type.
pub(crate) const CONTENT: &str = "detailsContent";

/// The extension the fold's keys are on.
pub(crate) const KEYMAP: &str = "detailsKeymap";

/// Ahead of the core keymap (Tiptap's default priority is 100).
pub(crate) const HIGH_PRIORITY: i32 = 200;

// Written by `to_dom` (as `<details open>`), not as an attribute of its
// own name: `open="true"` is not what `<details>` reads.
fn open_attr() -> AttrSpec {
    AttrSpec {
        default: Some(Value::Bool(true)),
        rendered: false,
        parse_html: Some(AttrParse::Skip),
        ..Default::default()
    }
}

/// `details`: a summary line, then the content it hides.
pub(crate) fn details() -> NodeSpec {
    let mut extra = Attrs::new();
    extra.insert("render".into(), Value::from("details"));
    NodeSpec {
        content: Some(format!("{SUMMARY} {CONTENT}")),
        group: Some("block".into()),
        defining: true,
        isolating: true,
        attrs: vec![(OPEN.into(), open_attr())],
        to_dom: Some(DomOutputSpec::render(move |src| {
            let open = src.attr(OPEN).and_then(Value::as_bool).unwrap_or(true);
            let details = DomOutputSpec::tag("details");
            let details = if open {
                details.attr("open", "")
            } else {
                details
            };
            details.hole()
        })),
        parse_dom: vec![ParseRule::tag("details").with_get_attrs(|input| {
            let element = input.element()?;
            let mut attrs = Attrs::new();
            attrs.insert(OPEN.into(), Value::Bool(element.attr("open").is_some()));
            Some(attrs)
        })],
        extra,
        ..Default::default()
    }
}

/// `detailsSummary`: the title line, edited in place (`<summary>`).
pub(crate) fn summary() -> NodeSpec {
    NodeSpec {
        content: Some("inline*".into()),
        defining: true,
        to_dom: Some(DomOutputSpec::tag("summary").hole()),
        parse_dom: vec![ParseRule {
            // A summary of its own, not one of a details inside it.
            context: Some("details/".into()),
            priority: Some(60),
            ..ParseRule::tag("summary")
        }],
        ..Default::default()
    }
}

/// `detailsContent`: what a `details` hides (`<div>`).
pub(crate) fn content() -> NodeSpec {
    NodeSpec {
        content: Some("block+".into()),
        defining: true,
        to_dom: Some(DomOutputSpec::tag("div").hole()),
        parse_dom: vec![ParseRule {
            // What the details holds, not a `div` of the content's own.
            context: Some("details/".into()),
            priority: Some(60),
            ..ParseRule::tag("div")
        }],
        ..Default::default()
    }
}

/// `Details`: `details` with its summary and content. Not part of the
/// starter kit: an app that does not write them leaves them out.
pub(crate) fn extension() -> Extension {
    Extension::node("details", |_| details()).add_extensions(|_| {
        vec![
            Extension::node(SUMMARY, |_| summary()),
            Extension::node(CONTENT, |_| content()),
            // The fold's own keys, ahead of the core keymap's: ProseMirror's
            // `joinBackward` leaves an isolating node alone, so an empty fold
            // needs a binding of its own — and the core keymap's Backspace
            // must not get there first (it would only select the summary
            // line). It stays on `details`: an app's other isolating nodes
            // (a table's cells, say) keep the base behaviour.
            Extension::new(KEYMAP)
                .with_priority(HIGH_PRIORITY)
                .add_keyboard_shortcuts(|cx| {
                    cx.schema
                        .node_type("details")
                        .map(|ty| details_keymap(&ty))
                        .unwrap_or_default()
                }),
        ]
    })
}

/// What `details` binds, ahead of the base keymap: Backspace in a fold that
/// holds nothing deletes the fold.
///
/// It is the node's own behaviour, not the base keymap's: ProseMirror's
/// `joinBackward` leaves an isolating node alone, and an app's other
/// isolating nodes (a table's cells, say) must keep that. Binding it here
/// keeps it to `details` and lets the base keymap run for everything else.
fn details_keymap(ty: &NodeType) -> Vec<(String, BoxCommand)> {
    let fold = ty.clone();
    vec![(
        "Backspace".into(),
        command(move |state, dispatch| backspace_in_an_empty_fold(state, dispatch, &fold)),
    )]
}

/// Whether the node holds nothing to keep: no characters and no leaf of
/// its own (a rule, an image, a mention), only empty textblocks.
fn holds_nothing(node: &Node) -> bool {
    let mut nothing = true;
    node.descendants(&mut |child: &Node, _: usize, _: Option<&Node>, _: usize| {
        nothing &= match child.text() {
            Some(text) => text.is_empty(),
            None => !child.is_leaf() || child.is_textblock(),
        };
        nothing
    });
    nothing
}

/// Whether the node's last child, on down its last children, is a textblock.
fn ends_in_a_textblock(node: &Node) -> bool {
    let mut scan = Some(node.clone());
    while let Some(node) = scan {
        if node.is_textblock() {
            return true;
        }
        scan = node.last_child().cloned();
    }
    false
}

/// Backspace with the caret at the start of an empty fold: the fold goes.
///
/// Nothing inside it can be joined — there is nothing to join — and its
/// parts cannot stand on their own, so nothing else would ever take it
/// away. A paragraph takes its place (a document cannot be empty), joined
/// into the textblock before when there is one, which takes the caret.
fn backspace_in_an_empty_fold(state: &EditorState, dispatch: Dispatch<'_>, ty: &NodeType) -> bool {
    let Some(cursor) = state.selection().cursor().cloned() else {
        return false;
    };
    if cursor.parent_offset > 0 {
        return false;
    }
    let Some(depth) = (1..=cursor.depth).rev().find(|&depth| {
        let node = cursor.node(depth);
        node.ty().name() == ty.name()
            && holds_nothing(node)
            // The caret's own line or the first block of the content, not
            // something nested inside a list or a quote in there: those have
            // keys of their own, and the fold is not what they edit.
            && (depth + 1..cursor.depth).all(|d| {
                let name = cursor.node(d).ty().name();
                name == SUMMARY || name == CONTENT
            })
    }) else {
        return false;
    };
    let (from, to) = (cursor.before(depth), cursor.after(depth));
    let before = match cursor.index(depth - 1) {
        0 => None,
        index => Some(cursor.node(depth - 1).child(index - 1).clone()),
    };
    if dispatch.is_none() {
        return true;
    }
    let mut tr = state.tr();
    if tr.delete(from, to).is_err() {
        return false;
    }
    let at = tr.mapping.map(from, -1);
    if before.is_some_and(|before| ends_in_a_textblock(&before)) {
        // Joined into the textblock before, which takes the caret, as a
        // deleted block does anywhere else.
        let Ok(inside) = tr.doc().resolve(at + 1) else {
            return false;
        };
        let size = inside.parent().node_size();
        let Some(step) = replace_step(tr.doc(), at, at + size, &Slice::empty()) else {
            return false;
        };
        if tr.step(step).is_err() {
            return false;
        }
        if let Ok(gap) = tr.doc().resolve(at)
            && let Some(selection) = Selection::find_from(&gap, -1, false)
        {
            tr.set_selection(selection);
        }
    } else {
        tr.set_selection(TextSelection::create(tr.doc(), at + 1, None));
    }
    if let Some(dispatch) = dispatch {
        tr.scroll_into_view();
        dispatch(tr);
    }
    true
}

/// Whether `attrs` say a details block is drawn open.
pub(crate) fn is_open(attrs: &Attrs) -> bool {
    attrs.get(OPEN).and_then(Value::as_bool).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_editor::model::{Schema, SchemaSpec};

    fn schema() -> Schema {
        let mut spec = SchemaSpec {
            nodes: vec![
                (
                    "doc".to_owned(),
                    NodeSpec {
                        content: Some("block+".into()),
                        ..Default::default()
                    },
                ),
                (
                    "paragraph".to_owned(),
                    NodeSpec {
                        content: Some("inline*".into()),
                        group: Some("block".into()),
                        ..Default::default()
                    },
                ),
                (
                    "text".to_owned(),
                    NodeSpec {
                        group: Some("inline".into()),
                        ..Default::default()
                    },
                ),
            ],
            ..Default::default()
        };
        let resolved = crate::rich_editor::extensions::ExtensionManager::resolve(vec![extension()])
            .expect("the details extension resolves");
        spec.nodes
            .extend(crate::rich_editor::extensions::ExtensionManager::schema_spec(&resolved).nodes);
        Schema::new(spec).expect("the schema builds")
    }

    fn details_json(open: bool, summary: &str, text: &str) -> Value {
        serde_json::json!({
            "type": "details",
            "attrs": { "open": open },
            "content": [
                {
                    "type": "detailsSummary",
                    "content": [{ "type": "text", "text": summary }],
                },
                {
                    "type": "detailsContent",
                    "content": [{
                        "type": "paragraph",
                        "content": [{ "type": "text", "text": text }],
                    }],
                },
            ],
        })
    }

    /// `doc` with `content` inserted at `at`, as `insertContentAt` does.
    fn insert_at(doc: &Value, at: usize, content: Value) -> Value {
        use crate::rich_editor::{
            commands::tiptap::{InsertContentOptions, insert_content_in},
            model::Fragment,
            state::{EditorState, EditorStateConfig, TextSelection},
        };

        let schema = schema();
        let doc = schema.node_from_json(doc).expect("the document builds");
        let content = schema.node_from_json(&content).expect("the content builds");
        let selection = TextSelection::create(&doc, at, Some(at));
        let config = EditorStateConfig::new(schema).doc(doc).selection(selection);
        let state = EditorState::create(config).expect("the state builds");
        let mut tr = state.tr();
        let options = InsertContentOptions {
            update_selection: false,
        };
        let done = insert_content_in(&mut tr, at, at, &Fragment::from(content), options);
        assert!(done, "inserting at {at} goes through");
        tr.doc().to_json()
    }

    fn an_empty_details() -> Value {
        serde_json::json!({
            "type": "details",
            "attrs": { "open": true },
            "content": [
                { "type": "detailsSummary" },
                { "type": "detailsContent", "content": [{ "type": "paragraph" }] }
            ]
        })
    }

    #[test]
    fn a_block_put_in_a_summary_goes_after_the_fold() {
        // A block does not fit in a title line, and splitting the fold to
        // make room leaves each half short of the children it requires: the
        // halves come out with invented content, so the fold turns into two
        // and the text the user wrote splits between them.
        let doc = serde_json::json!({
            "type": "doc",
            "content": [details_json(true, "近况", "正文")]
        });
        let expected = serde_json::json!({
            "type": "doc",
            "content": [details_json(true, "近况", "正文"), an_empty_details()]
        });
        // In the title's text, at either end of it, and in an empty title.
        for at in [3, 4, 5] {
            assert_eq!(insert_at(&doc, at, an_empty_details()), expected, "at {at}");
        }
        let empty_title = serde_json::json!({
            "type": "doc",
            "content": [{
                "type": "details",
                "attrs": { "open": true },
                "content": [
                    { "type": "detailsSummary" },
                    { "type": "detailsContent", "content": [{ "type": "paragraph" }] }
                ]
            }]
        });
        assert_eq!(
            insert_at(&empty_title, 3, an_empty_details()),
            serde_json::json!({
                "type": "doc",
                "content": [empty_title["content"][0].clone(), an_empty_details()]
            })
        );
    }

    #[test]
    fn a_block_put_in_the_content_stays_inside_the_fold() {
        // The content holds blocks: what is inserted there goes in it, and
        // the fold around it stays one fold.
        let doc = serde_json::json!({
            "type": "doc",
            "content": [details_json(true, "近况", "正文")]
        });
        let next = insert_at(&doc, 6, an_empty_details());
        assert_eq!(
            next,
            serde_json::json!({
                "type": "doc",
                "content": [{
                    "type": "details",
                    "attrs": { "open": true },
                    "content": [
                        { "type": "detailsSummary", "content": [{ "type": "text", "text": "近况" }] },
                        { "type": "detailsContent", "content": [
                            an_empty_details(),
                            { "type": "paragraph", "content": [{ "type": "text", "text": "正文" }] }
                        ] }
                    ]
                }]
            })
        );
    }

    #[test]
    fn a_details_holds_a_summary_then_its_content() {
        let schema = schema();
        let node = schema
            .node_from_json(&details_json(false, "标题", "里"))
            .expect("the node builds");
        let children: Vec<String> = node
            .content()
            .iter()
            .map(|child| child.ty().name().to_owned())
            .collect();
        assert_eq!(children, [SUMMARY, CONTENT]);
        assert!(!is_open(node.attrs()));
    }

    #[test]
    fn html_reads_back_as_the_same_document() {
        use crate::rich_editor::formats::{DomParser, ParseOptions, doc_to_html};

        let schema = schema();
        for open in [true, false] {
            let doc = schema
                .node_from_json(&serde_json::json!({
                    "type": "doc",
                    "content": [details_json(open, "标题", "里")],
                }))
                .expect("the document builds");
            let html = doc_to_html(&doc);
            // The state is `<details open>`, not an attribute of our name.
            assert_eq!(html.contains("<details open"), open, "{html}");
            let parsed = DomParser::from_schema(&schema).parse(&html, &ParseOptions::default());
            assert_eq!(parsed.to_json(), doc.to_json(), "{html}");
        }
    }

    #[test]
    fn a_summary_reads_its_spaces_as_any_text_block_does() {
        use crate::rich_editor::formats::{DomParser, ParseOptions};

        // Leading and trailing spaces go, as they do in every text block:
        // the parser's whitespace rules, not a title's own trimming.
        let schema = schema();
        let parser = DomParser::from_schema(&schema);
        let summary = parser
            .parse(
                "<details><summary> 两边 </summary><div></div></details>",
                &ParseOptions::default(),
            )
            .content()
            .child(0)
            .content()
            .child(0)
            .text_content();
        let paragraph = parser
            .parse("<p> 两边 </p>", &ParseOptions::default())
            .content()
            .child(0)
            .text_content();
        assert_eq!(summary, paragraph);
    }

    #[test]
    fn a_nested_details_keeps_its_own_summary() {
        use crate::rich_editor::formats::{DomParser, ParseOptions};

        let schema = schema();
        let parsed = DomParser::from_schema(&schema).parse(
            "<details><summary>外</summary><div><details><summary>里</summary><div><p>x</p></div></details></div></details>",
            &ParseOptions::default(),
        );
        let outer = parsed.content().child(0);
        assert_eq!(outer.content().child(0).text_content(), "外");
        let inner = outer.content().child(1).content().child(0);
        assert_eq!(inner.ty().name(), "details");
        assert_eq!(inner.content().child(0).text_content(), "里");
    }

    #[test]
    fn a_details_without_a_summary_does_not_take_the_one_inside_it() {
        use crate::rich_editor::formats::{DomParser, ParseOptions};

        let schema = schema();
        let parsed = DomParser::from_schema(&schema).parse(
            "<details><details><summary>里</summary><div><p>x</p></div></details></details>",
            &ParseOptions::default(),
        );
        // Only the nested one has a summary, and it keeps it: the outer
        // one, which has none, was given an empty one, not the nested's.
        let outer = parsed.content().child(0);
        assert_eq!(outer.content().child(0).ty().name(), SUMMARY);
        assert_eq!(
            outer.content().child(0).text_content(),
            "",
            "{}",
            parsed.to_json()
        );
        let inner = parsed.content().child(1);
        assert_eq!(inner.content().child(0).text_content(), "里");
    }
}
