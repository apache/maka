//! A Rust view's input follows its bound `value`: an edit whose handler
//! leaves the value as it was goes back to it, as does one the source is
//! written the same value for later; an edit no one writes for stays. The
//! source may be a prop JS gives the view's component.

use std::cell::{Cell, RefCell};

use serde_json::json;

use super::*;
use crate::{
    Prop,
    element::{Children, Props, Root},
    prelude::*,
};

thread_local! {
    /// What the mounted field's text comes from, written as a timer or a
    /// response writes it: with no edit to answer.
    static SOURCE: Cell<Option<Signal<String>>> = const { Cell::new(None) };
    /// What ran because the source changed.
    static RUNS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The signal a field's text comes from.
fn source() -> Signal<String> {
    let text = signal(String::new());
    SOURCE.with(|s| s.set(Some(text)));
    text
}

fn only_digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// A mounted component, and the edits the user made in its first input.
struct Field {
    core: Core<FakeEngine>,
    inputs: Vec<NodeId>,
    input: NodeId,
    count: u32,
}

impl Field {
    fn of<C: Component>() -> Self
    where
        C::Props: Default,
    {
        let mut core = core();
        core.mount_root(&Root::of::<C>());
        Self::shown(core)
    }

    /// `C` placed by JS as node 2, given `props` and, when `listened`, a
    /// handler of its events.
    fn placed<C: Component>(props: &[(&'static str, &str)], listened: bool) -> Self {
        let mut core = core();
        let mut registry = crate::element::Registry::new();
        registry.register::<C>();
        core.set_components(registry);
        let (id, tag) = (2, Tag::View);
        let component = Prop::Component(std::any::type_name::<C>().into());
        let mut ops = vec![
            Op::Create { id, tag },
            Op::SetProp {
                id,
                prop: component,
            },
            Op::SetListened { host: id, listened },
        ];
        ops.extend(props.iter().map(|(name, value)| given::<C>(name, value)));
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: id,
            before: None,
        });
        apply(&mut core, ops);
        Self::shown(core)
    }

    fn shown(mut core: Core<FakeEngine>) -> Self {
        let batch = core.commit().unwrap();
        let inputs: Vec<_> = batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: ViewKind::Input,
                } => Some(*id),
                _ => None,
            })
            .collect();
        Self {
            core,
            input: inputs[0],
            inputs,
            count: 0,
        }
    }

    /// The input shows `text` after an edit of the user's, which the engine
    /// hears of.
    fn hear(&mut self, text: &str) {
        self.count += 1;
        let payload = EventPayload::Text {
            text: text.into(),
            count: self.count,
        };
        self.core.input_changed(self.input, text, self.count);
        self.core
            .component_event(self.input, EventKind::ChangeText, &payload);
    }

    /// The text the input is told to show after what the app did, if any: as
    /// of the last edit, or a platform would drop it.
    fn told(&mut self) -> Option<String> {
        let batch = self.core.commit()?;
        batch.items.iter().find_map(|i| match i {
            MountItem::InputValue { id, text, count } => {
                assert_eq!((*id, *count), (self.input, self.count));
                Some(text.clone())
            }
            _ => None,
        })
    }

    /// The user makes its text `text`; what it is told to show instead.
    fn edit(&mut self, text: &str) -> Option<String> {
        self.hear(text);
        self.told()
    }

    /// JS gives component `C`, on node 2, `value` as its prop `name`: a
    /// text it had, too.
    fn give<C: Component>(&mut self, name: &'static str, value: &str) {
        self.core.apply(given::<C>(name, value)).unwrap();
    }

    /// What JS hears of since the last call.
    fn heard(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        self.core.take_events(&mut events);
        events.iter().map(|e| format!("{e:?}")).collect()
    }

    /// The app writes the source `text`, outside any event of the input.
    fn write(&self, text: &str) {
        let source = SOURCE.with(Cell::get).unwrap();
        let _entered = self.core.components.runtime.enter();
        source.set(text.into());
    }
}

/// The op that gives `C`, on node 2, `value` as its prop `name`.
fn given<C: Component>(name: &'static str, value: &str) -> Op {
    Op::SetProp {
        id: 2,
        prop: rust_prop::<C::Props>(name, Some(json!(value))),
    }
}

/// Keeps the digits of an edit; says what it holds in a text.
#[component]
fn Digits() -> impl IntoElement {
    let code = source();
    view()
        .child(
            input()
                .value(move || code.get())
                .on_change(move |text: &str| code.set(only_digits(text))),
        )
        .child(text(move || {
            let code = code.get();
            RUNS.with(|r| r.borrow_mut().push(code.clone()));
            code
        }))
}

#[test]
fn an_edit_its_handler_leaves_the_value_for_goes_back_to_it() {
    let mut field = Field::of::<Digits>();
    RUNS.with(|r| r.borrow_mut().clear());
    assert_eq!(field.edit("1"), None, "it shows what was accepted");
    assert_eq!(field.edit("12"), None);
    assert_eq!(field.edit("12a").as_deref(), Some("12"));
    // Again, from what it was told to show.
    assert_eq!(field.edit("b12").as_deref(), Some("12"));
    assert_eq!(field.edit("123"), None);
    // The value did not change, so what else reads it does not run.
    let runs = RUNS.with(|r| r.borrow().clone());
    assert_eq!(runs, ["1", "12", "123"]);
}

/// Keeps the first three characters of an edit, in place.
#[component]
fn Three() -> impl IntoElement {
    let name = signal(String::new());
    input()
        .value(move || name.get())
        .on_change(move |text: &str| {
            name.update(|name| {
                text.clone_into(name);
                name.truncate(3);
            })
        })
}

/// [`Three`], whose view is another component's: one node for both.
#[component]
fn AroundThree() -> impl IntoElement {
    three()
}

#[test]
fn a_text_cut_to_its_limit_shows_the_limit() {
    let mut field = Field::of::<Three>();
    assert_eq!(field.edit("abc"), None);
    assert_eq!(field.edit("abcd").as_deref(), Some("abc"));
    let mut field = Field::of::<AroundThree>();
    assert_eq!(field.edit("abc"), None);
    assert_eq!(field.edit("abcd").as_deref(), Some("abc"));
}

/// Takes no edit itself.
#[component]
fn Silent() -> impl IntoElement {
    let text = source();
    input().value(move || text.get())
}

#[test]
fn an_edit_stays_until_the_source_is_written() {
    let mut field = Field::of::<Silent>();
    assert_eq!(field.edit("ab"), None, "no one wrote the source");
    // Late, as after a check: the same value.
    field.write("");
    assert_eq!(field.told().as_deref(), Some(""));
    field.write("");
    assert_eq!(field.told(), None, "it shows the value already");
}

#[test]
fn a_write_for_one_edit_leaves_the_next_as_typed() {
    let mut field = Field::of::<Silent>();
    // Typed on before the write for the first edit was passed on.
    field.hear("a");
    field.write("");
    field.hear("ab");
    assert_eq!(field.told(), None, "nothing was written since");
    field.write("");
    assert_eq!(field.told().as_deref(), Some(""));
    // Each edit answered: once, as of the last.
    let mut field = Field::of::<Digits>();
    field.edit("1");
    field.hear("1a");
    field.hear("1ab");
    assert_eq!(field.told().as_deref(), Some("1"));
}

/// Shows what it keeps with a sign before it: the digits of an edit.
#[component]
fn Signed() -> impl IntoElement {
    let code = signal(String::new());
    let signed = computed(move || format!("#{}", code.get()));
    input()
        .value(move || signed.get())
        .on_change(move |text: &str| code.set(only_digits(text)))
}

/// Keeps an edit whole and shows its digits.
#[component]
fn Shown() -> impl IntoElement {
    let typed = signal(String::new());
    let digits = computed(move || only_digits(&typed.get()));
    input()
        .value(move || digits.get())
        .on_change(move |text: &str| typed.set(text.to_owned()))
}

#[test]
fn a_value_through_a_memo_follows_what_the_memo_reads() {
    // The signal is written what it held.
    let mut field = Field::of::<Signed>();
    assert_eq!(field.edit("#1"), None);
    assert_eq!(field.edit("#1a").as_deref(), Some("#1"));
    // The signal changes, and the memo gives what it gave.
    let mut field = Field::of::<Shown>();
    assert_eq!(field.edit("1"), None);
    assert_eq!(field.edit("1a").as_deref(), Some("1"));
}

/// What a form keeps of a field: its text and how often it was edited.
#[derive(Clone, PartialEq)]
struct Entry {
    text: String,
    edits: u32,
}

#[component]
fn Counted() -> impl IntoElement {
    let entry = signal(Entry {
        text: String::new(),
        edits: 0,
    });
    view()
        .child(
            input()
                .value(move || entry.with(|e| e.text.clone()))
                .on_change(move |text: &str| {
                    entry.set(Entry {
                        text: only_digits(text),
                        edits: entry.get_untracked().edits + 1,
                    })
                }),
        )
        .child(text(move || format!("{} edits", entry.get().edits)))
}

#[test]
fn a_new_object_with_the_same_text_puts_it_back() {
    let mut field = Field::of::<Counted>();
    assert_eq!(field.edit("1"), None);
    assert_eq!(field.edit("1a").as_deref(), Some("1"));
}

/// Writes something else, then what it held, in one handler.
#[component]
fn Undone() -> impl IntoElement {
    let text = signal(String::from("ab"));
    input()
        .value(move || text.get())
        .on_change(move |typed: &str| {
            text.set(typed.to_owned());
            text.set("ab".into());
        })
}

#[test]
fn a_value_written_away_and_back_puts_it_back() {
    let mut field = Field::of::<Undone>();
    assert_eq!(field.edit("abc").as_deref(), Some("ab"));
}

/// A labeled input a parent controls.
#[derive(Clone, PartialEq, Props)]
struct LabeledProps {
    value: crate::element::Prop<String>,
    #[prop(default)]
    hint: crate::element::Prop<String>,
}

#[derive(Event)]
enum LabeledEvent {
    Change(String),
}

#[component]
fn Labeled(props: LabeledProps, cx: Scope<LabeledEvent>) -> impl IntoElement {
    view().child(text("Code")).child(
        input()
            .value(props.value)
            .placeholder(props.hint)
            .on_change(move |text: &str| cx.emit(LabeledEvent::Change(text.to_owned()))),
    )
}

#[component]
fn LabeledDigits() -> impl IntoElement {
    let code = signal(String::new());
    labeled()
        .value(move || code.get())
        .on_change(move |text: &String| code.set(only_digits(text)))
}

#[test]
fn a_value_given_a_component_follows_its_parents_signal() {
    let mut field = Field::of::<LabeledDigits>();
    assert_eq!(field.edit("1"), None);
    assert_eq!(field.edit("1a").as_deref(), Some("1"));
}

/// [`Labeled`] in a component of its own, which hands on what it is given.
#[component]
fn Nested(props: LabeledProps, cx: Scope<LabeledEvent>) -> impl IntoElement {
    view().child(
        labeled()
            .value(move || props.value.get())
            .hint(props.hint)
            .on_change(move |text: &String| cx.emit(LabeledEvent::Change(text.clone()))),
    )
}

#[test]
fn a_value_js_gives_a_component_again_puts_it_back() {
    fn check<C: Component>() {
        let mut field = Field::placed::<C>(&[("value", "12"), ("hint", "Code")], true);
        // JS judges the app's answer against the edit, so it hears of that
        // first.
        field.hear("12a");
        assert_eq!(field.heard(), ["Typed(2)", "Component(2, change)"]);
        assert_eq!(field.told(), None, "it was given nothing since");
        field.give::<C>("hint", "Code");
        assert_eq!(field.told(), None, "the text does not read the hint");
        field.give::<C>("hint", "Number");
        assert_eq!(field.told(), None);
        field.give::<C>("value", "12");
        assert_eq!(field.told().as_deref(), Some("12"));
        field.give::<C>("value", "12");
        assert_eq!(field.told(), None, "it shows the value already");
    }
    check::<Labeled>();
    check::<Nested>();
}

#[test]
fn js_hears_of_an_edit_only_from_a_component_it_gives_props_and_listens_to() {
    // Its own event is sent all the same: JS drops it.
    let mut field = Field::placed::<Nested>(&[("value", "12")], false);
    field.hear("12a");
    assert_eq!(field.heard(), ["Component(2, change)"]);
    // The field in it is given its text by Rust.
    let mut field = Field::placed::<LabeledDigits>(&[], true);
    field.hear("a");
    assert!(field.heard().is_empty(), "it gives nothing");
    assert_eq!(field.told().as_deref(), Some(""));
}

/// Holds its content.
#[derive(Clone, PartialEq, Props)]
struct FrameProps {
    children: Children,
}

#[component]
fn Frame(props: FrameProps) -> impl IntoElement {
    view().p_2().child(props.children)
}

#[component]
fn Framed() -> impl IntoElement {
    let code = signal(String::new());
    frame().child(
        input()
            .value(move || code.get())
            .on_change(move |text: &str| code.set(only_digits(text))),
    )
}

#[test]
fn an_input_in_another_components_content_goes_back_to_its_value() {
    let mut field = Field::of::<Framed>();
    assert_eq!(field.edit("1"), None);
    assert_eq!(field.edit("1a").as_deref(), Some("1"));
}

/// Two inputs of one signal, which takes digits.
#[component]
fn Twins() -> impl IntoElement {
    let code = signal(String::new());
    let field = move || {
        input()
            .value(move || code.get())
            .on_change(move |text: &str| code.set(only_digits(text)))
    };
    view().child(field()).child(field())
}

#[test]
fn of_two_inputs_of_one_signal_the_one_typed_into_goes_back() {
    // `told` checks that no other input is told anything.
    let mut field = Field::of::<Twins>();
    assert_eq!(field.edit("a").as_deref(), Some(""));
}

/// Keeps its text empty, and goes once `x` is typed.
#[component]
fn Closing() -> impl IntoElement {
    let text = source();
    let open = signal(true);
    view().child(when(
        move || open.get(),
        move || {
            input()
                .value(move || text.get())
                .on_change(move |typed: &str| {
                    open.set(typed != "x");
                    text.set(String::new());
                })
        },
    ))
}

#[test]
fn an_input_its_handler_takes_out_is_told_nothing() {
    let mut field = Field::of::<Closing>();
    assert_eq!(field.edit("a").as_deref(), Some(""));
    assert_eq!(field.edit("x"), None);
    assert!(field.core.key(field.input).is_err(), "it is gone");
    field.write("");
    assert_eq!(field.told(), None);
}

/// An input that keeps its own text beside one that is bound; each writes
/// the bound one's text.
#[component]
fn Mixed() -> impl IntoElement {
    let bound = signal(String::new());
    let write = move |_: &str| bound.set(String::new());
    view()
        .child(input().value(move || bound.get()).on_change(write))
        .child(input().default_value("a").on_change(write))
}

#[test]
fn an_input_without_a_value_keeps_its_own_text() {
    let mut field = Field::of::<Mixed>();
    assert_eq!(field.edit("b").as_deref(), Some(""));
    (field.input, field.count) = (field.inputs[1], 0);
    assert_eq!(field.edit("ab"), None);
}
