//! A native module exercising generic `BTreeMap<String, V>` and
//! `HashMap<String, V>` `JsValue` conversions across the Rust ↔ TypeScript
//! boundary.

use std::collections::{BTreeMap, HashMap};

use nsh_core::prelude::*;

#[native_module("app/native")]
fn native(registry: &mut Registry) {
    registry.module::<Maps>();
}

/// Native module bridging generic string-keyed maps.
#[module]
pub struct Maps;

#[module]
impl Maps {
    /// Counts items per group and returns sorted counts.
    pub fn count_items(groups: HashMap<String, Vec<String>>) -> BTreeMap<String, u32> {
        groups
            .into_iter()
            .map(|(k, v)| (k, v.len() as u32))
            .collect()
    }

    /// Joins each group's items with commas as UTF-8 bytes (`Uint8Array`).
    pub fn encode_groups(groups: HashMap<String, Vec<String>>) -> BTreeMap<String, Vec<u8>> {
        groups
            .into_iter()
            .map(|(k, v)| (k, v.join(",").into_bytes()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use nsh_core::element::{Registry, declarations, from_json, to_json};

    use super::Maps;

    #[test]
    fn compat_generic_maps_round_trips_and_declares() {
        let mut registry = Registry::ui_set("app/native");
        registry.module::<Maps>();
        let decl = declarations(&registry, &[]);
        assert!(decl.contains("Record<string, (string)[]>"), "{decl}");
        assert!(decl.contains("Record<string, number>"), "{decl}");
        assert!(decl.contains("Record<string, Uint8Array>"), "{decl}");

        let input: HashMap<String, Vec<String>> = from_json(&serde_json::json!({
            "b": ["x", "y"],
            "a": ["z"],
        }))
        .unwrap();
        let counts = Maps::count_items(input.clone());
        assert_eq!(
            to_json(&counts).unwrap(),
            serde_json::json!({ "a": 1, "b": 2 })
        );
        let encoded = Maps::encode_groups(input);
        assert_eq!(
            encoded,
            BTreeMap::from([
                ("a".to_owned(), b"z".to_vec()),
                ("b".to_owned(), b"x,y".to_vec()),
            ])
        );
    }
}
