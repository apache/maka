//! A UI set registered in parts, one per component: the TSX entry imports
//! [`Shell`], which makes [`Page`] only by name (`ComponentElement::by_name`),
//! as an app that picks its pages by name does. On the web, `Page`'s part is
//! a side module the page loads the first time it is made (#6538).

use nsh_core::prelude::*;

/// The set `App.tsx` imports `Shell` from.
#[native_module("fixture/by-name")]
fn native(registry: &mut Registry) {
    registry.register::<Shell>();
    registry.register::<Page>();
}

/// What the entry mounts: [`Page`], made by name.
#[component]
pub fn Shell() -> impl IntoElement {
    view().child(ComponentElement::<Page>::by_name(()))
}

/// Made only by name: no TSX imports it.
#[component]
pub fn Page() -> impl IntoElement {
    text("made by name").test_id("page")
}
