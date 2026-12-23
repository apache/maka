//! `#[native_module]`: `registry()` runs the function as written; each
//! component it registers directly is a part of its own, the rest of the
//! function one more, `__set`, which `__nsh_native_module_split` lists.
//! The crate's root has a split set; the modules below have the sets of
//! other bodies, each next to the function as written (`whole`), which the
//! tests compare the set the parts make with, as nsh's describe program
//! does.

use nsh_core::element::{
    Registry,
    description::{Description, Split},
};

/// A set made by `#[native_module]` in a module of its own, and `whole`:
/// its function as written.
macro_rules! set {
    ($specifier:tt, fn native($r:ident: &mut Registry) { $($body:tt)* }) => {
        #[nsh_core::element::native_module($specifier)]
        fn native($r: &mut Registry) { $($body)* }

        /// The function as it is written.
        pub(super) fn whole($r: &mut Registry) { $($body)* }
    };
}

/// What `set` registers: its description.
fn registered(set: Registry) -> Description {
    Description::of(&[set])
}

/// The set the parts `split` lists make, one after the other, as a web
/// runtime that links them all makes it; none when the function is not
/// split.
fn made(split: fn() -> Option<Split>) -> Option<Registry> {
    let (specifier, parts) = split()?;
    let mut set = Registry::ui_set(specifier);
    for (_, register) in parts {
        register(&mut set);
    }
    Some(set)
}

/// The names of the parts `split` lists.
fn parts(split: fn() -> Option<Split>) -> Vec<&'static str> {
    split()
        .map(|(_, parts)| parts.iter().map(|(name, _)| *name).collect())
        .unwrap_or_default()
}

/// A set's specifier, its `registry()`, its parts and its function as
/// written.
type Case = (
    &'static str,
    fn() -> Registry,
    fn() -> Option<Split>,
    fn(&mut Registry),
);

/// The [`Case`] of the set in module `$m`, imported as `$specifier`.
macro_rules! case {
    ($m:ident, $specifier:literal) => {
        (
            $specifier,
            $m::registry,
            $m::__nsh_native_module_split,
            $m::whole,
        )
    };
}

/// Checks that `registry()` registers what the function does, and that
/// the parts, if any, make the same set.
fn registers_as_written((specifier, registry, split, whole): Case) {
    let mut written = Registry::ui_set(specifier);
    whole(&mut written);
    let written = registered(written);
    assert_eq!(registered(registry()), written, "{specifier}");
    if let Some(made) = made(split) {
        assert_eq!(registered(made), written, "{specifier}");
    }
}

#[test]
fn the_set_registers_everything_its_function_does() {
    use crate::ui::{Badge, Chip};
    let mut written = Registry::ui_set("macros-test/ui");
    written
        .native_values(&["First"])
        .register::<Badge>()
        .native_values(&["Second"])
        .register::<Chip>()
        .setup(|| {});
    let set = crate::registry();
    assert_eq!(set.native_value_names(), ["First", "Second"]);
    assert_eq!(registered(set), registered(written.clone()));
    // A chain of the registry's own methods is split: its components are
    // parts, its other calls `__set`'s, in order.
    assert_eq!(
        parts(crate::__nsh_native_module_split),
        ["__set", "Badge", "Chip"]
    );
    let made = made(crate::__nsh_native_module_split).unwrap();
    assert_eq!(made.native_value_names(), ["First", "Second"]);
    assert_eq!(registered(made), registered(written));
}

#[test]
fn each_part_registers_on_its_own() {
    let mut set = Registry::ui_set("macros-test/ui");
    crate::__nsh_native_part_Chip(&mut set);
    assert!(set.native_value_names().is_empty());
    let description = Description::of(&[set]);
    let names: Vec<&str> = description.sets[0]
        .exports
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["Chip"]);
}

#[test]
fn the_set_records_the_crate_that_defines_it() {
    use nsh_core::element::SetCrate;
    // The test binary stands in for an app's crate: the set reports the
    // crate it was made in, at that crate's version.
    let defining = SetCrate::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
    assert_eq!(crate::registry().defining_crate(), Some(defining));
    assert_eq!(crate::__NSH_NATIVE_MODULE_CRATE, defining);
    // A set made of any one of its parts reports it too.
    let mut set = Registry::ui_set("macros-test/ui");
    crate::__nsh_native_part_Chip(&mut set);
    assert_eq!(set.defining_crate(), Some(defining));
    assert_eq!(
        made(crate::__nsh_native_module_split)
            .unwrap()
            .defining_crate(),
        Some(defining)
    );
    // A set made by hand records none.
    assert_eq!(Registry::ui_set("macros-test/ui").defining_crate(), None);
}

mod side_effect {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    use nsh_core::element::Registry;

    use crate::ui::*;

    pub(super) static INIT: AtomicUsize = AtomicUsize::new(0);

    set!(
        "macros-test/side-effect",
        fn native(registry: &mut Registry) {
            INIT.fetch_add(1, SeqCst);
            registry.register::<Badge>();
        }
    );
}

/// `__set` is kept whenever the function does anything else, even only a
/// side effect. Each way of making the set runs it once.
#[test]
fn the_rest_of_the_function_is_kept_with_the_set() {
    use std::sync::atomic::Ordering::SeqCst;
    let before = side_effect::INIT.load(SeqCst);
    side_effect::registry();
    assert_eq!(side_effect::INIT.load(SeqCst), before + 1);
    assert_eq!(
        parts(side_effect::__nsh_native_module_split),
        ["__set", "Badge"]
    );
    made(side_effect::__nsh_native_module_split);
    assert_eq!(side_effect::INIT.load(SeqCst), before + 2);
    registers_as_written(case!(side_effect, "macros-test/side-effect"));
}

mod in_block {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/in-block",
        fn native(registry: &mut Registry) {
            {
                registry.register::<Chip>();
            }
            registry.register::<Badge>();
        }
    );
}

/// A component registered in a block is `__set`'s, which any import of
/// the set keeps.
#[test]
fn a_component_registered_in_a_block_is_kept_with_the_set() {
    assert_eq!(
        parts(in_block::__nsh_native_module_split),
        ["__set", "Badge"]
    );
    registers_as_written(case!(in_block, "macros-test/in-block"));
}

mod early_return {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    use nsh_core::element::Registry;

    use crate::ui::*;

    pub(super) static SKIP: AtomicBool = AtomicBool::new(false);

    set!(
        "macros-test/early-return",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            if SKIP.load(SeqCst) {
                return;
            }
            registry.register::<Chip>();
        }
    );
}

mod rebinding {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/rebinding",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            let main = registry;
            let mut sub = Registry::ui_set("macros-test/rebinding/sub");
            let registry = &mut sub;
            registry.register::<Chip>();
            main.submodule(sub);
        }
    );
}

mod local_items {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/local-items",
        fn native(registry: &mut Registry) {
            type Local = Badge;
            const NAMES: &[&str] = &["Local"];
            struct Marker;
            let _ = Marker;
            registry.native_values(NAMES);
            registry.register::<Local>();
        }
    );
}

mod block_macro_rules {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    use nsh_core::element::Registry;

    use crate::ui::*;

    pub(super) static SKIP: AtomicBool = AtomicBool::new(true);

    set!(
        "macros-test/block-macro-rules",
        fn native(registry: &mut Registry) {
            {
                macro_rules! warn {
                    () => {
                        return
                    };
                }
                if SKIP.load(SeqCst) {
                    warn!();
                }
            }
            registry.register::<Badge>();
        }
    );
}

mod macro_first {
    use nsh_core::element::Registry;

    /// Declares the type the statement after it registers.
    macro_rules! alias {
        () => {
            type Local = crate::ui::Badge;
        };
    }

    set!(
        "macros-test/macro-first",
        fn native(registry: &mut Registry) {
            alias!();
            registry.register::<Local>();
        }
    );
}

mod cfg_helper {
    use nsh_core::element::Registry;

    use crate::ui::*;

    /// Registers `Chip` when the set has no component yet.
    pub(super) fn fallback(registry: &mut Registry) {
        if registry.specs().is_empty() {
            registry.register::<Chip>();
        }
    }

    set!(
        "macros-test/cfg-helper",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            #[cfg(not(any()))]
            fallback(registry);
        }
    );
}

mod if_cfg_helper {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/if-cfg-helper",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            if cfg!(not(any())) {
                super::cfg_helper::fallback(registry);
            }
        }
    );
}

/// A body the split could change in a way the parts would not compile
/// with, or one nsh's describe program would not see, is not split: it is
/// one part, linked whole, and it registers what it does as written. Code
/// that names the registry under a `cfg` may run on one target only, where
/// the describe program does not make the set.
#[test]
fn a_body_the_split_could_change_is_one_part() {
    use std::sync::atomic::Ordering::SeqCst;
    for skip in [false, true] {
        early_return::SKIP.store(skip, SeqCst);
        registers_as_written(case!(early_return, "macros-test/early-return"));
        assert!(early_return::__nsh_native_module_split().is_none());
    }
    let sets: [Case; 6] = [
        case!(rebinding, "macros-test/rebinding"),
        case!(local_items, "macros-test/local-items"),
        case!(block_macro_rules, "macros-test/block-macro-rules"),
        // A macro statement could declare what a component's names.
        case!(macro_first, "macros-test/macro-first"),
        case!(cfg_helper, "macros-test/cfg-helper"),
        case!(if_cfg_helper, "macros-test/if-cfg-helper"),
    ];
    for case in sets {
        assert!((case.2)().is_none(), "{}", case.0);
        registers_as_written(case);
    }
}

mod unknown_macro {
    use nsh_core::element::Registry;

    use crate::ui::*;

    macro_rules! register {
        ($registry:ident, $component:ty) => {
            $registry.register::<$component>();
        };
    }

    set!(
        "macros-test/unknown-macro",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            register!(registry, Chip);
        }
    );
}

mod format_capture {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/format-capture",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            let _ = format!("{registry:?}");
        }
    );
}

mod log_capture {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/log-capture",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            log::warn!("set {registry:?}");
        }
    );
}

mod alias_read {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/alias-read",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            let r = &*registry;
            let _ = r.specs().len();
        }
    );
}

mod ufcs_read {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/ufcs-read",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            let _ = Registry::specs(registry).len();
        }
    );
}

/// Reads of the set, a macro after the components: the parts make the
/// same set, and nsh's describe program keeps them.
#[test]
fn a_body_that_only_reads_the_set_is_split() {
    let sets: [Case; 5] = [
        case!(unknown_macro, "macros-test/unknown-macro"),
        case!(format_capture, "macros-test/format-capture"),
        case!(log_capture, "macros-test/log-capture"),
        case!(alias_read, "macros-test/alias-read"),
        case!(ufcs_read, "macros-test/ufcs-read"),
    ];
    for case in sets {
        assert_eq!(parts(case.2), ["__set", "Badge"], "{}", case.0);
        registers_as_written(case);
    }
}

mod reads {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/reads",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            if registry.specs().is_empty() {
                registry.native_values(&["Empty"]);
            }
        }
    );
}

mod closure_read {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/closure-read",
        fn native(registry: &mut Registry) {
            let count = |r: &Registry| r.specs().len();
            registry.register::<Badge>();
            if count(registry) == 0 {
                registry.native_values(&["Empty"]);
            }
        }
    );
}

mod clone_from {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/clone-from",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            Clone::clone_from(registry, &Registry::ui_set("macros-test/clone-from"));
        }
    );
}

mod assert_capture {
    use nsh_core::element::Registry;

    use crate::ui::*;

    set!(
        "macros-test/assert-capture",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            assert!(format!("{registry:?}").contains("Badge"), "Badge missing");
        }
    );
}

mod helper_cond {
    use nsh_core::element::Registry;

    use crate::ui::*;

    /// Registers `Chip` when the set has no component yet.
    fn fallback(registry: &mut Registry) {
        if registry.specs().is_empty() {
            registry.register::<Chip>();
        }
    }

    set!(
        "macros-test/helper-cond",
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            fallback(registry);
        }
    );
}

mod own_info {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    use nsh_core::element::Registry;

    use crate::ui::*;

    pub(super) static SKIP: AtomicBool = AtomicBool::new(true);

    /// The crate's own `info!`, of `log`'s name.
    macro_rules! info {
        () => {
            return
        };
    }

    set!(
        "macros-test/own-info",
        fn native(registry: &mut Registry) {
            if SKIP.load(SeqCst) {
                info!();
            }
            registry.register::<Badge>();
        }
    );
}

/// A body whose parts register otherwise (it reads the set to decide what
/// to register, replaces it, returns early through a macro, or asserts
/// what it has) is split, but the set its parts make differs from the
/// function's, or making it panics: nsh's describe program finds it, and
/// links the set whole.
#[test]
fn a_split_that_registers_otherwise_is_found_when_described() {
    let sets: [Case; 6] = [
        case!(reads, "macros-test/reads"),
        case!(closure_read, "macros-test/closure-read"),
        case!(clone_from, "macros-test/clone-from"),
        case!(helper_cond, "macros-test/helper-cond"),
        case!(own_info, "macros-test/own-info"),
        case!(assert_capture, "macros-test/assert-capture"),
    ];
    for (specifier, registry, split, whole) in sets {
        let mut written = Registry::ui_set(specifier);
        whole(&mut written);
        assert_eq!(registered(registry()), registered(written), "{specifier}");
        let made = std::panic::catch_unwind(|| made(split).map(registered));
        assert!(
            made.is_err() || made.unwrap() != Some(registered(registry())),
            "{specifier}"
        );
    }
}

#[deny(warnings)]
mod lints {
    //! The function's lint attributes hold for its parts, before
    //! `#[native_module]` or after, in a module that denies warnings.

    use nsh_core::element::Registry;

    #[allow(deprecated)]
    use crate::ui::OldBadge;
    use crate::ui::{Badge, Chip};

    pub(super) mod before {
        use super::*;

        #[allow(deprecated)]
        #[nsh_core::element::native_module("macros-test/lints-before")]
        fn native(registry: &mut Registry) {
            registry.register::<OldBadge>();
            registry.register::<Chip>();
        }
    }

    pub(super) mod after {
        use super::*;

        #[nsh_core::element::native_module("macros-test/lints-after")]
        #[allow(deprecated)]
        fn native(registry: &mut Registry) {
            registry.register::<OldBadge>().register::<Chip>();
        }
    }

    pub(super) mod cfg_off {
        use super::*;

        // `__set` names the registry only under a `cfg` that is off: it is
        // not an unused variable there.
        #[nsh_core::element::native_module("macros-test/lints-cfg-off")]
        fn native(registry: &mut Registry) {
            registry.register::<Badge>();
            #[cfg(any())]
            registry.register::<Chip>();
        }
    }

    pub(super) mod expect {
        use super::*;

        // `unused_mut` in the function and `__set`, not in `Badge`'s part.
        #[nsh_core::element::native_module("macros-test/lints-expect")]
        #[expect(unused_mut, reason = "what the test expects")]
        fn native(registry: &mut Registry) {
            let mut values: &[&str] = &["Values"];
            registry.native_values(values);
            registry.register::<Badge>();
        }
    }

    pub(super) mod forbid {
        use super::*;

        // A `deny` on the parts, which allow lints of the code the macro
        // adds.
        #[nsh_core::element::native_module("macros-test/lints-forbid")]
        #[forbid(non_snake_case)]
        #[forbid(unused_variables)]
        fn native(registry: &mut Registry) {
            registry.native_values(&["Values"]);
            registry.register::<Badge>();
        }
    }
}

/// A function's lints hold for its parts: they build where the function
/// does, and split.
#[test]
fn the_parts_keep_the_functions_lints() {
    /// A set's `registry()` and its parts.
    type Ways = (fn() -> Registry, fn() -> Option<Split>);
    let sets: [Ways; 5] = [
        (
            lints::before::registry,
            lints::before::__nsh_native_module_split,
        ),
        (
            lints::after::registry,
            lints::after::__nsh_native_module_split,
        ),
        (
            lints::cfg_off::registry,
            lints::cfg_off::__nsh_native_module_split,
        ),
        (
            lints::expect::registry,
            lints::expect::__nsh_native_module_split,
        ),
        (
            lints::forbid::registry,
            lints::forbid::__nsh_native_module_split,
        ),
    ];
    for (registry, split) in sets {
        assert!(parts(split).len() > 1);
        assert_eq!(registered(made(split).unwrap()), registered(registry()));
    }
    assert_eq!(
        parts(lints::cfg_off::__nsh_native_module_split),
        ["__set", "Badge"]
    );
}

mod twice {
    use nsh_core::element::Registry;

    use crate::ui::*;

    /// The line of the second `register` below.
    pub(super) const LINE: u32 = line!() + 8;

    set!(
        "macros-test/twice",
        fn native(registry: &mut Registry) {
            {
                registry.register::<Badge>();
            }
            registry.register::<Badge>();
        }
    );
}

/// A component registered twice panics at the line that registers it the
/// second time, in its part as in the function.
#[test]
fn a_part_panics_at_the_line_as_written() {
    use std::{
        panic,
        sync::{Arc, Mutex},
    };
    let at: Arc<Mutex<Vec<u32>>> = Arc::default();
    let hook = panic::take_hook();
    let seen = at.clone();
    panic::set_hook(Box::new(move |info| {
        let message = info.payload().downcast_ref::<String>();
        if message.is_some_and(|m| m.contains("macros-test/twice"))
            && let Some(location) = info.location()
        {
            seen.lock().unwrap().push(location.line());
        }
    }));
    let written = panic::catch_unwind(|| twice::whole(&mut Registry::ui_set("macros-test/twice")));
    let whole = panic::catch_unwind(twice::registry);
    let split = panic::catch_unwind(|| made(twice::__nsh_native_module_split));
    panic::set_hook(hook);
    assert!(written.is_err() && whole.is_err() && split.is_err());
    assert_eq!(*at.lock().unwrap(), [twice::LINE; 3]);
}

mod names {
    #![allow(non_camel_case_types, reason = "a part named after a keyword")]

    use nsh_core::element::Registry;

    use crate::ui::{Dot as Pünktchen, Tag as r#type};

    pub(super) mod alias {
        pub(crate) use crate::ui::Chip as Badge;
    }

    pub(super) type Of<T> = T;

    set!(
        "macros-test/names",
        fn native(registry: &mut Registry) {
            registry
                .register::<crate::ui::Badge>()
                .register::<alias::Badge>()
                .register::<r#type>()
                .register::<Pünktchen>()
                .register::<Of<crate::ui::Pin>>();
        }
    );
}

/// A part is named after the type its component is registered by, as
/// written: a second of a name gets a number, a raw identifier its name,
/// a name not in ASCII `component`, a generic type its own name.
#[test]
fn parts_are_named_after_the_types_registered() {
    assert_eq!(
        parts(names::__nsh_native_module_split),
        ["Badge", "Badge_2", "type", "component", "Of"]
    );
    let mut set = Registry::ui_set("macros-test/names");
    names::__nsh_native_part_type(&mut set);
    assert_eq!(registered(set).sets[0].exports[0].name, "Tag");
    registers_as_written(case!(names, "macros-test/names"));
}
