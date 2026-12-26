//! The input being typed in keeps the keyboard focus across a hot update.
//!
//! A hot update renders a component whose code changed from scratch, so its
//! views are other nodes than before, and the platform takes the focus (and
//! a phone's keyboard) off the input it removes. The core has both trees at
//! hand: it notes the surface's inputs before the update runs, and once the
//! commit made the new ones it finds the one that stands where the focused
//! input stood ([`successor`]) and gives it the focus and the caret, in the
//! batch that removes the old one, so the keyboard stays up.
//!
//! The platform alone knows the caret. An app that takes hot updates (a
//! development bundle) has its inputs report it, whether or not the app
//! listens ([`crate::Op::TakeHotUpdates`]); a released app's inputs do not.

use super::*;
use crate::ops::{EventPayload, PayloadValue};

/// The inputs as a hot update starts, and the focused one among them.
#[derive(Debug)]
pub(super) struct HotFocus {
    inputs: Vec<InputMark>,
    focused: usize,
    /// Its selection, in UTF-16 units, when it reported one.
    selection: Option<(u32, u32)>,
}

/// What tells an input from the others, across an update that makes them
/// anew.
#[derive(Debug, Clone, PartialEq)]
struct InputMark {
    name: InputName,
    value: String,
}

/// What the app calls an input.
#[derive(Debug, Clone, PartialEq)]
struct InputName {
    test_id: Option<Arc<str>>,
    native_id: Option<Arc<str>>,
    label: Option<Arc<str>>,
    placeholder: String,
    multiline: bool,
}

impl InputName {
    /// Whether an edit may have made one of the other: an input given
    /// another id is another input.
    fn may_become(&self, other: &Self) -> bool {
        let same = |a: &Option<Arc<str>>, b: &Option<Arc<str>>| match (a, b) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        same(&self.test_id, &other.test_id) && same(&self.native_id, &other.native_id)
    }
}

/// Which of the `new` inputs the input `old[at]` became, both in tree order;
/// `None` when it is gone.
///
/// The inputs the update left alone are equal at the start and the end of
/// both lists. Among the others, the one input of the same name is it.
/// Failing that, as many inputs before as after were edited in place, each
/// where it was, unless either is known by its name elsewhere (one came as
/// another went, or they changed places).
fn successor(old: &[InputMark], new: &[InputMark], at: usize) -> Option<usize> {
    let focused = old.get(at)?;
    let shorter = old.len().min(new.len());
    let start = (0..shorter).take_while(|&i| old[i] == new[i]).count();
    if at < start {
        return Some(at);
    }
    let end = (1..=shorter - start)
        .take_while(|&i| old[old.len() - i] == new[new.len() - i])
        .count();
    if at >= old.len() - end {
        return Some(at + new.len() - old.len());
    }
    let named = |marks: &[InputMark], name: &InputName| {
        let found = (0..marks.len()).filter(|&i| marks[i].name == *name);
        found.collect::<Vec<_>>()
    };
    let same = named(new, &focused.name);
    if let ([_], [one]) = (&named(old, &focused.name)[..], &same[..]) {
        return Some(*one);
    }
    if old.len() != new.len() {
        return None;
    }
    let there = &new[at].name;
    let edited = same.is_empty() && named(old, there).is_empty() && focused.name.may_become(there);
    (*there == focused.name || edited).then_some(at)
}

impl<M: TextEngine> Core<M> {
    /// A hot update is about to run ([`crate::Op::HotUpdate`]): notes the
    /// input with the focus, for the one made in its place.
    ///
    /// Of several updates in one turn, the first finds it: the later ones
    /// run with its views gone and the new ones not made yet.
    pub(super) fn note_hot_focus(&mut self) {
        let Some(focused) = self.focused_input() else {
            return;
        };
        let inputs = self.inputs_in_order();
        let Some(at) = inputs.iter().position(|&key| key == focused) else {
            return;
        };
        self.hot_focus = Some(Box::new(HotFocus {
            focused: at,
            selection: self.nodes[focused as usize]
                .input
                .as_ref()
                .and_then(|input| input.selection),
            inputs: inputs.into_iter().map(|k| self.input_mark(k)).collect(),
        }));
    }

    /// The turn that ran a hot update is over: what it did not make again
    /// is gone, and its focus with it.
    #[doc(hidden)]
    pub fn end_hot_update(&mut self) {
        self.hot_focus = None;
    }

    /// Input `id` reported its selection (`onSelectionChange`).
    pub fn input_selected(&mut self, id: NodeId, payload: &EventPayload) {
        let EventPayload::Map(fields) = payload else {
            return;
        };
        let number = |name| {
            fields.iter().find_map(|(key, value)| match value {
                PayloadValue::Number(n) if *key == name && *n >= 0.0 => Some(*n as u32),
                _ => None,
            })
        };
        if let Ok(key) = self.key(id)
            && let Some(input) = self.nodes[key as usize].input.as_mut()
        {
            input.selection = number("start").zip(number("end"));
        }
    }

    /// Gives the focus a hot update took off an input to the input made in
    /// its place; whether it did. Until then it is asked again in each
    /// commit of the turn, as content comes a commit after what holds it.
    /// The app's own word on the focus (`focus()`) is the last one.
    pub(super) fn keep_hot_focus(&mut self) -> bool {
        if self.focus_asked() {
            self.hot_focus = None;
        }
        // Still there, or another one the user moved on to. One a ref keeps
        // out of the window may not have lost its focus yet.
        if self
            .focused_input()
            .is_some_and(|key| !self.out_of_window(key))
        {
            return false;
        }
        let keys = self.inputs_in_order();
        let marks: Vec<_> = keys.iter().map(|&k| self.input_mark(k)).collect();
        let Some(kept) = &self.hot_focus else {
            return false;
        };
        let Some(at) = successor(&kept.inputs, &marks, kept.focused) else {
            return false;
        };
        let selection = kept.selection;
        let node = &self.nodes[keys[at] as usize];
        let (id, Some(input)) = (node.id, &node.input) else {
            return false;
        };
        if !node.created || !input.config.editable || self.disabled_in_tree(keys[at]) {
            return false;
        }
        let length = input.value.encode_utf16().count() as u32;
        let caret = selection.filter(|_| !input.config.caret_hidden);
        self.hot_focus = None;
        self.commands.push((id, Command::Focus));
        // An editor's sink has no caret of its own: the editor places it.
        if let Some((start, end)) = caret {
            let (start, end) = (start.min(length), end.min(length));
            self.commands
                .push((id, Command::SetSelection { start, end }));
        }
        // The fields made again do not open the form anew: the user is in
        // the middle of it.
        for item in &mut self.mount {
            if let MountItem::Input { config, .. } = item {
                config.auto_focus = false;
            }
        }
        true
    }

    /// The input with the keyboard focus.
    pub(super) fn focused_input(&self) -> Option<Key> {
        let (key, id) = self.focus?;
        // Its id and key may be another view's since: that one never had
        // the focus.
        let node = self.nodes.get(key as usize)?;
        (node.id == id
            && node.kind == Kind::Input
            && node.states & crate::tailwind::state::FOCUSED != 0)
            .then_some(key)
    }

    /// Whether the app moves the focus in this commit. The first control of
    /// a dialog made again is the core's choice, not the app's.
    fn focus_asked(&self) -> bool {
        let asks = |id: NodeId, command: &Command| {
            matches!(command, Command::Focus | Command::FocusInPlace)
                && self.modal_focus_given != Some(id)
        };
        self.commands.iter().any(|(id, c)| asks(*id, c))
            || self
                .mount
                .iter()
                .any(|m| matches!(m, MountItem::Command { id, command } if asks(*id, command)))
    }

    /// The inputs of every window, in tree order.
    fn inputs_in_order(&self) -> Vec<Key> {
        let mut windows: Vec<_> = self
            .windows
            .keys()
            .filter_map(|&id| self.key(id).ok())
            .filter(|&key| self.nodes[key as usize].parent == NO_KEY)
            .collect();
        windows.sort_unstable_by_key(|&key| std::cmp::Reverse(self.nodes[key as usize].id));
        windows.push(self.root);
        let mut inputs = Vec::new();
        while let Some(key) = windows.pop() {
            let node = &self.nodes[key as usize];
            if node.kind == Kind::Input {
                inputs.push(key);
            }
            windows.extend(node.children.iter().rev().copied());
        }
        inputs
    }

    fn input_mark(&self, key: Key) -> InputMark {
        let node = &self.nodes[key as usize];
        let (props, input) = (node.props.as_deref(), node.input.as_deref());
        InputMark {
            name: InputName {
                test_id: props.and_then(|p| p.test_id.clone()),
                native_id: props.and_then(|p| p.native_id.clone()),
                label: props.and_then(|p| p.accessibility.label.clone()),
                placeholder: input.map_or_else(String::new, |i| i.config.placeholder.clone()),
                multiline: input.is_some_and(|i| i.config.multiline),
            },
            value: input.map_or_else(String::new, |i| i.value.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ApproxTextEngine, Prop};

    /// Inputs by their test ids and values.
    type Inputs = &'static [(&'static str, &'static str)];

    fn marks(inputs: Inputs) -> Vec<InputMark> {
        inputs
            .iter()
            .map(|(id, value)| InputMark {
                name: InputName {
                    test_id: (!id.is_empty()).then(|| Arc::from(*id)),
                    native_id: None,
                    label: None,
                    placeholder: String::new(),
                    multiline: false,
                },
                value: (*value).to_owned(),
            })
            .collect()
    }

    #[test]
    fn an_input_is_found_again_after_an_update() {
        let cases: &[(Inputs, usize, Inputs, Option<usize>)] = &[
            // The same inputs, named or not.
            (&[("", "abc")], 0, &[("", "abc")], Some(0)),
            (
                &[("", ""), ("", "abc")],
                1,
                &[("", ""), ("", "abc")],
                Some(1),
            ),
            // One came before it, or after it.
            (&[("", "abc")], 0, &[("", ""), ("", "abc")], Some(1)),
            (&[("", "abc")], 0, &[("", "abc"), ("", "")], Some(0)),
            // It was edited where it is; its text went with its state.
            (&[("a", "abc")], 0, &[("a", "")], Some(0)),
            (&[("", "abc")], 0, &[("a", "abc")], Some(0)),
            // Others came and went, or they changed places.
            (
                &[("a", "abc"), ("b", "")],
                0,
                &[("b", ""), ("a", "abc")],
                Some(1),
            ),
            (&[("", "abc"), ("b", "")], 0, &[("b", ""), ("c", "")], None),
            (&[("", "abc"), ("", "")], 0, &[("", ""), ("", "")], Some(0)),
            // It is another input, or gone.
            (&[("a", "abc")], 0, &[("b", "abc")], None),
            (&[("", "abc"), ("", "")], 0, &[("", "")], None),
            (&[("a", "abc")], 0, &[], None),
            // Known by its name alone.
            (
                &[("a", "abc")],
                0,
                &[("b", ""), ("a", ""), ("c", "")],
                Some(1),
            ),
            (&[("a", "abc")], 0, &[("a", ""), ("a", "")], None),
        ];
        for (old, at, new, found) in cases {
            assert_eq!(
                successor(&marks(old), &marks(new), *at),
                *found,
                "{old:?}[{at}] in {new:?}"
            );
        }
    }

    /// Only an app that takes hot updates has its inputs report their
    /// carets unasked.
    #[test]
    fn a_released_apps_inputs_report_no_selection_unasked() {
        for hot in [false, true] {
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(800.0)));
            if hot {
                core.apply(Op::TakeHotUpdates).unwrap();
            }
            core.apply(Op::Create {
                id: 2,
                tag: Tag::Input,
            })
            .unwrap();
            core.apply(Op::SetProp {
                id: 2,
                prop: Prop::Value(String::new()),
            })
            .unwrap();
            assert_eq!(core.listens(2, EventKind::SelectionChange), hot);
        }
    }
}
