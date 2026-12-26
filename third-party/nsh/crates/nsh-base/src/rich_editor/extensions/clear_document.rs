//! Tiptap's `clearDocument` plugin: when a transaction deletes the whole
//! selected document, the textblock left becomes the default one (an empty
//! heading turns back into a paragraph). Ported from `@tiptap/core`'s
//! `extensions/keymap.ts`.

use std::sync::Arc;

use super::helpers::clear_nodes;
use crate::rich_editor::{
    model::Node,
    state::{EditorState, Plugin, PluginKey, PluginSpec, Selection, Transaction},
    transform::StepError,
};

/// The transaction meta that keeps [`clear_document`] from clearing after
/// a transaction (Tiptap's `preventClearDocument`).
pub const PREVENT_CLEAR_DOCUMENT: &str = "preventClearDocument";

/// Replaces the document of `tr` with the content of `doc`, which the app
/// gave: it stays as it is, an empty heading too, even where the selection
/// held all of the document before (a lone horizontal rule is selected from
/// the start). Only a deletion is what [`clear_document`] is for.
pub(crate) fn replace_document(tr: &mut Transaction, doc: &Node) -> Result<(), StepError> {
    let size = tr.doc().content().size();
    tr.replace_with(0, size, doc.content().clone())?;
    tr.set_meta(PREVENT_CLEAR_DOCUMENT, true.into());
    Ok(())
}

struct ClearDocument;

impl PluginSpec for ClearDocument {
    fn key(&self) -> PluginKey {
        PluginKey::new("clearDocument")
    }

    fn append_transaction(
        &self,
        trs: &[Transaction],
        old: &EditorState,
        new: &EditorState,
    ) -> Option<Transaction> {
        if trs.iter().any(|tr| tr.get_meta("composition").is_some()) {
            return None;
        }
        let changed = trs.iter().any(|tr| tr.doc_changed()) && old.doc() != new.doc();
        if !changed
            || trs
                .iter()
                .any(|tr| tr.get_meta(PREVENT_CLEAR_DOCUMENT).is_some())
        {
            return None;
        }
        let selection = old.selection();
        let all = selection.from() == Selection::at_start(old.doc()).from()
            && selection.to() == Selection::at_end(old.doc()).to();
        if selection.empty() || !all || !is_node_empty(new.doc()) {
            return None;
        }
        let mut out = None;
        clear_nodes(new, Some(&mut |tr| out = Some(tr)));
        out.filter(|tr: &Transaction| !tr.steps.is_empty())
    }
}

/// Whether `node` holds nothing: no text, no leaf, only empty children
/// (Tiptap's `isNodeEmpty`).
pub fn is_node_empty(node: &Node) -> bool {
    if node.is_text() {
        return node.text().is_none_or(str::is_empty);
    }
    if node.is_atom() || node.is_leaf() {
        return false;
    }
    node.content().iter().all(is_node_empty)
}

/// The plugin.
pub fn clear_document() -> Plugin {
    Arc::new(ClearDocument)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::rich_editor::{
        extensions::{ExtensionManager, kit::starter_kit},
        state::{EditorStateConfig, TextSelection},
    };

    fn doc_json(blocks: Value) -> Value {
        json!({ "type": "doc", "content": blocks })
    }

    /// The document the app gives is not cleared, whatever was selected.
    #[test]
    fn a_document_the_app_gives_stays_as_it_is() {
        let kit = starter_kit().configure(json!({ "trailingNode": false }));
        let manager = ExtensionManager::with_core(vec![kit]).unwrap();
        let node = |blocks| manager.schema().node_from_json(&doc_json(blocks)).unwrap();
        let text = json!([{ "type": "text", "text": "a" }]);
        let rule = node(json!([{ "type": "horizontalRule" }]));
        let paragraph = node(json!([{ "type": "paragraph", "content": text }]));
        let heading = node(json!([{ "type": "heading", "attrs": { "level": 1 } }]));
        let code = node(json!([{ "type": "codeBlock" }]));
        for (before, selection) in [
            (&rule, Selection::at_start(&rule)),
            (&paragraph, TextSelection::create(&paragraph, 1, Some(2))),
        ] {
            let state = EditorState::create(
                EditorStateConfig::new(manager.schema().clone())
                    .plugins(manager.plugins())
                    .doc(before.clone())
                    .selection(selection),
            )
            .unwrap();
            for after in [&heading, &code] {
                let mut tr = state.tr();
                replace_document(&mut tr, after).unwrap();
                let state = state.apply(tr).unwrap();
                assert!(state.doc().eq(after), "{:?}", state.doc());
            }
        }
    }
}
