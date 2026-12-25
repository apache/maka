//! An input with a bound `value` shows it once the app wrote what it depends
//! on, a write that leaves it as it was too; the user's edit stays while the
//! app writes nothing.

use std::path::Path;

use nsh_core::{
    element::{Prop, Registry, input},
    prelude::*,
};
use nsh_testing::{TestRun, compiler, run_file};

/// What a component library's text field takes: its text, and what it shows
/// without one.
#[derive(Clone, PartialEq, Props)]
struct FieldProps {
    label: Prop<SharedString>,
    value: Prop<Option<SharedString>>,
    placeholder: Prop<Option<SharedString>>,
}

#[derive(Event)]
enum FieldEvent {
    /// The user typed: the text.
    #[args(value)]
    Change(String),
}

/// A text field whose text is its app's.
#[component]
fn Field(props: FieldProps, cx: Scope<FieldEvent>) -> impl IntoElement {
    input()
        .label(props.label)
        .value(move || props.value.get().unwrap_or_default().to_string())
        .placeholder(move || props.placeholder.get().unwrap_or_default().to_string())
        .on_change(move |text: &str| cx.emit(FieldEvent::Change(text.to_owned())))
}

/// A [`Field`] with an edge around it: it hands on what it is given.
#[component]
fn Boxed(props: FieldProps, cx: Scope<FieldEvent>) -> impl IntoElement {
    view().p_2().child(
        field()
            .label(props.label)
            .value(move || props.value.get())
            .placeholder(props.placeholder)
            .on_change(move |text: &String| cx.emit(FieldEvent::Change(text.clone()))),
    )
}

#[derive(Clone, PartialEq, Props)]
struct AmountProps {
    label: Prop<SharedString>,
    value: Prop<u32>,
}

/// A text field that shows a number.
#[component]
fn Amount(props: AmountProps, cx: Scope<FieldEvent>) -> impl IntoElement {
    input()
        .label(props.label)
        .value(move || props.value.get().to_string())
        .on_change(move |text: &str| cx.emit(FieldEvent::Change(text.to_owned())))
}

#[derive(Clone, PartialEq, Props)]
struct GroupProps {
    children: Prop<Children>,
}

/// Sets what the app puts in it side by side.
#[component]
fn Group(props: GroupProps) -> impl IntoElement {
    view().flex_row().child(props.children)
}

fn fields() -> Registry {
    let mut fields = Registry::ui_set("test/fields");
    fields
        .register::<Field>()
        .register::<Boxed>()
        .register::<Amount>()
        .register::<Group>();
    fields
}

/// Runs the `tests` tests of `controlled-input/<file>`.
fn run(file: &str, tests: usize) {
    let sets = || vec![nsh_base::registry(), fields()];
    let run = TestRun {
        ui_sets: sets(),
        compile: compiler(sets()),
        ..super::test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/controlled-input");
    let results = run_file(&run, &dir.join(file), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), tests);
}

#[test]
fn an_input_follows_the_value_its_app_writes() {
    run("App.test.tsx", 6);
}

/// So does an input in a component written in Rust, which is given its text
/// as a prop.
#[test]
fn a_rust_components_input_follows_the_value_its_app_writes() {
    run("Fields.test.tsx", 4);
}

/// So does one that gets its text in the props a function gives, which a
/// write for another of them leaves alone.
#[test]
fn an_input_follows_the_value_a_function_gives_among_its_props() {
    run("Spreads.test.tsx", 4);
}
