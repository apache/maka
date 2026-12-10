//! Collapsible details: a block whose content folds away behind a summary
//! line (`<details><summary>`), as NGA's `[collapse]` and Notion's toggles
//! are.
//!
//! Tiptap's Details shape and names: `details` holds `detailsSummary`
//! (the title line, inline content edited in place) and `detailsContent`
//! (the blocks it hides). The document's `open` attribute is the state the
//! block is first drawn in; the fold after that is the view's (a press on
//! the marker), so folding is neither an edit nor an undo step, and a
//! read-only editor folds too.

use serde_json::Value;

use super::{
    extensions::Extension,
    model::{AttrParse, AttrSpec, Attrs, DomOutputSpec, NodeSpec, ParseRule},
};

/// The attribute the state a details block is first drawn in is in.
pub(crate) const OPEN: &str = "open";

/// The summary's node type.
pub(crate) const SUMMARY: &str = "detailsSummary";

/// The content's node type.
pub(crate) const CONTENT: &str = "detailsContent";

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
        ]
    })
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
