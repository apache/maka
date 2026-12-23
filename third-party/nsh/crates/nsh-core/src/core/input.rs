//! Native input text changes and composition.

use super::*;

impl<M: TextEngine> Core<M> {
    /// A paste into input `id` (`onPaste`): its files larger than the
    /// input's `pasteMaxSize` go to [`crate::PasteEvent::too_large`],
    /// whichever platform read them, so every platform gives the app the
    /// same files.
    pub fn limit_paste(&self, id: NodeId, payload: &mut EventPayload) {
        let EventPayload::Paste(paste) = payload else {
            return;
        };
        let max = self
            .key(id)
            .ok()
            .and_then(|key| self.nodes[key as usize].input.as_ref())
            .and_then(|input| input.config.paste_max_size);
        if let Some(max) = max {
            paste.limit_files(max);
        }
    }

    /// The user edited input `id` (before JS sees the edit): keeps the text
    /// for layout and for stale-value detection.
    pub fn input_changed(&mut self, id: NodeId, text: &str, count: u32) {
        let Ok(key) = self.key(id) else { return };
        let Some(input) = self.nodes[key as usize].input.as_mut() else {
            return;
        };
        input.count = count;
        if input.value != text {
            input.value.clear();
            input.value.push_str(text);
            self.measure_input(key);
        }
    }

    /// An input method composes in input `id`: `shown` is what the input
    /// shows meanwhile (its text with the composition at the caret), `None`
    /// once the composition ends. The input is measured with it, so it
    /// grows as the composition wraps; its value and edit count stay as
    /// they are (the platform reports the committed text as an edit).
    pub fn input_composing(&mut self, id: NodeId, shown: Option<&str>) {
        let Ok(key) = self.key(id) else { return };
        let Some(input) = self.nodes[key as usize].input.as_mut() else {
            return;
        };
        if input.composing.as_deref() == shown {
            return;
        }
        // The size a composition ends with is reported again, even when
        // its text measures as the composition did (no new layout).
        let settle = shown.is_none() && input.composed_size;
        input.composing = shown.map(str::to_owned);
        self.measure_input(key);
        let node = &self.nodes[key as usize];
        if settle
            && node.created
            && let Some(layout) = node.layout
        {
            self.layout.mark_dirty(layout);
            self.needs_layout = true;
        }
    }
}
