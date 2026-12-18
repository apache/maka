//! `#[class]`'s names for what it exports.

#[allow(
    dead_code,
    unreachable_pub,
    reason = "macro fixtures exercised through their generated definitions"
)]
mod fixture {
    use nsh_core::element::class;

    /// A class with a property whose name starts with `set`.
    #[class]
    pub struct Preset;

    #[class]
    impl Preset {
        /// The preset's point.
        #[getter]
        pub fn set_point(&self) -> u32 {
            0
        }

        /// Sets the preset's point.
        #[setter]
        pub fn set_set_point(&mut self, value: u32) {
            let _ = value;
        }
    }
}

use fixture::Preset;
use nsh_core::element::{Class, MemberKind};

/// A setter is `set_<name>`: only the first `set_` is the prefix, so the
/// property `setPoint` has the setter `set_set_point`.
#[test]
fn setter_name_keeps_a_property_that_starts_with_set() {
    let names: Vec<_> = Preset::DEF
        .members
        .iter()
        .map(|m| (m.name, m.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("setPoint", MemberKind::Getter),
            ("setPoint", MemberKind::Setter)
        ]
    );
}
