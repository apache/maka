//! `#[derive(Event)]`: what a variant's fields are called does not matter to
//! the code the derive makes.

#[allow(
    dead_code,
    unreachable_pub,
    reason = "macro fixtures exercised through their generated code"
)]
mod fixture {
    use nsh_core::element::{Event, IntoElement, Scope, component, view};

    /// Fields named as the derive's own locals.
    #[derive(Event)]
    pub enum Named {
        /// Dropped with a payload named as the derive's locals.
        Dropped {
            /// The host.
            host: String,
            /// The object.
            object: u32,
            /// The owned handle.
            owned: bool,
        },
    }

    /// A component emitting [`Named`].
    #[component]
    pub fn Target(_cx: Scope<Named>) -> impl IntoElement {
        view()
    }
}

#[test]
fn fields_named_as_the_derives_locals_are_events_fields() {
    let mut types = nsh_core::element::TsTypes::default();
    let specs = <fixture::Named as nsh_core::element::Event>::spec(&mut types);
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "dropped");
    if nsh_core::element::DECLARATIONS {
        assert_eq!(
            specs[0].data,
            "{ host: string; object: number; owned: boolean }"
        );
    }
}
