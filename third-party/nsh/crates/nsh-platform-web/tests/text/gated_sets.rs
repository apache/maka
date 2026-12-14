//! The app's UI sets as their gates add them (`src/app_sets.rs`): the
//! parts of one set make up one set in the set's order, each part
//! registers once, and a part added after the app started grows the set it
//! belongs to.

use nsh_core::element::Registry;

use crate::app_sets::AppSets;

fn theme(registry: &mut Registry) {
    registry.native_values(&["Theme"]);
}

fn button(registry: &mut Registry) {
    registry.native_values(&["Button"]);
}

fn dialog(registry: &mut Registry) {
    registry.native_values(&["Dialog"]);
}

fn names(sets: &mut AppSets) -> Vec<(Option<&'static str>, Vec<&'static str>)> {
    sets.sets()
        .iter()
        .map(|s| (s.specifier(), s.native_value_names().to_vec()))
        .collect()
}

#[test]
fn the_parts_of_a_set_make_up_one_set() {
    let mut sets = AppSets::new();
    assert!(sets.add_part("app/ui", "button", 1, button));
    assert!(sets.add_part("app/ui", "dialog", 2, dialog));
    assert_eq!(
        names(&mut sets),
        [(Some("app/ui"), vec!["Button", "Dialog"])]
    );
}

/// The page calls the gates of its main module in no order of the set's:
/// the set registers its parts in its own order, as native runners do, so
/// what a later part sets over an earlier one (tokens, a GPU renderer of
/// the same name) is the same everywhere.
#[test]
fn the_parts_of_a_set_register_in_the_set_s_order() {
    let mut sets = AppSets::new();
    sets.add_part("app/ui", "dialog", 2, dialog);
    sets.add_part("app/ui", "theme", 0, theme);
    sets.add_part("app/ui", "button", 1, button);
    assert_eq!(
        names(&mut sets),
        [(Some("app/ui"), vec!["Theme", "Button", "Dialog"])]
    );
}

#[test]
fn a_part_added_again_registers_nothing() {
    let mut sets = AppSets::new();
    assert!(sets.add_part("app/ui", "button", 0, button));
    assert!(!sets.add_part("app/ui", "button", 0, button));
    assert_eq!(names(&mut sets), [(Some("app/ui"), vec!["Button"])]);
    // The same name in another set is another part.
    assert!(sets.add_part("app/charts", "button", 0, button));
    assert_eq!(sets.sets().len(), 2);
}

#[test]
fn a_part_added_later_grows_its_set_beside_the_others() {
    let mut sets = AppSets::new();
    sets.add_part("app/ui", "theme", 0, theme);
    sets.add_part("app/ui", "dialog", 2, dialog);
    let mut whole = Registry::ui_set("app/storage");
    whole.native_values(&["Storage"]);
    sets.add(whole);
    assert_eq!(
        names(&mut sets)[0],
        (Some("app/ui"), vec!["Theme", "Dialog"])
    );
    // A side module's gate, once the app runs: the set of the parts grows
    // in its place, the new part last; the set added whole stays as it
    // was.
    sets.add_part("app/ui", "button", 1, button);
    assert_eq!(
        names(&mut sets),
        [
            (Some("app/ui"), vec!["Theme", "Dialog", "Button"]),
            (Some("app/storage"), vec!["Storage"]),
        ]
    );
    // A set added whole again replaces nothing.
    sets.add(Registry::ui_set("app/storage"));
    assert_eq!(names(&mut sets)[1], (Some("app/storage"), vec!["Storage"]));
}

/// A part a side module brings once the app runs grows the set the core
/// has: the core runs that part's setup, not again those it ran when the
/// app started (`nsh_after_gate`: `Core::extend_components`).
#[test]
fn a_part_added_later_runs_only_its_own_setup() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SETUP: AtomicUsize = AtomicUsize::new(0);
    static LATE_SETUP: AtomicUsize = AtomicUsize::new(0);
    fn setup(registry: &mut Registry) {
        registry.setup(|| {
            SETUP.fetch_add(1, Ordering::SeqCst);
        });
    }
    fn late(registry: &mut Registry) {
        registry.native_values(&["Late"]).setup(|| {
            LATE_SETUP.fetch_add(1, Ordering::SeqCst);
        });
    }
    let mut sets = AppSets::new();
    sets.add_part("app/ui", "setup", 0, setup);
    sets.add_part("app/ui", "button", 1, button);
    let mut core = nsh_core::Core::new(
        nsh_core::ApproxTextEngine,
        nsh_core::Size::new(nsh_core::Points(320.0), nsh_core::Points(480.0)),
    );
    core.set_components(Registry::merged(&sets.sets()));
    assert_eq!(SETUP.load(Ordering::SeqCst), 1);
    // Two side modules' gates, one after the other.
    sets.add_part("app/ui", "dialog", 2, dialog);
    core.extend_components(Registry::merged(&sets.sets()));
    sets.add_part("app/ui", "late", 3, late);
    core.extend_components(Registry::merged(&sets.sets()));
    assert_eq!(SETUP.load(Ordering::SeqCst), 1);
    assert_eq!(LATE_SETUP.load(Ordering::SeqCst), 1);
}
