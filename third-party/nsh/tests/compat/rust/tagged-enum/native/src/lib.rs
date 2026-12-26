//! A native module exercising `#[derive(JsObject)]` tagged enums across the
//! Rust ↔ TypeScript boundary.

use nsh_core::prelude::*;

#[native_module("app/native")]
fn native(registry: &mut Registry) {
    registry.module::<Changes>();
}

/// A tagged change event passed between TSX and Rust.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[prop(tag = "kind", exact)]
pub enum RowChange {
    /// Updates a row's note and version.
    #[prop(alias = "edit")]
    Update {
        /// Row identifier.
        id: u32,
        /// Optional note omitted when `None`.
        #[prop(skip_none)]
        note: Option<String>,
        /// Version number, defaulting to 1.
        #[prop(default = 1)]
        version: u32,
    },
    /// Clears all rows.
    Reset,
}

/// An adjacently tagged cell value passed between TSX and Rust.
#[derive(Debug, Clone, PartialEq, JsObject)]
#[prop(tag = "type", content = "value", exact)]
pub enum CellValue {
    /// SQL NULL.
    Null,
    /// Signed 64-bit integer.
    Int(i64),
    /// Inclusive integer range.
    Range(i64, i64),
    /// Structured error payload.
    Error {
        /// Numeric error code.
        code: u32,
        /// Human-readable message.
        message: String,
    },
}

/// Native module bridging [`RowChange`] and [`CellValue`] values.
#[module]
pub struct Changes;

#[module]
impl Changes {
    /// Echoes a tagged enum value back to JS.
    pub fn echo(change: RowChange) -> RowChange {
        change
    }

    /// Echoes an adjacently tagged cell value back to JS.
    pub fn echo_cell(cell: CellValue) -> CellValue {
        cell
    }

    /// Formats a tagged enum value as a short summary string.
    pub fn describe(change: RowChange) -> String {
        match change {
            RowChange::Update { id, note, version } => {
                format!(
                    "update:{id}:{}:v{version}",
                    note.as_deref().unwrap_or("none")
                )
            }
            RowChange::Reset => "reset".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::element::{Registry, declarations, from_json, to_json};

    use super::{Changes, RowChange};

    #[test]
    fn compat_tagged_enum_round_trips_and_declares() {
        let mut registry = Registry::ui_set("app/native");
        registry.module::<Changes>();
        let decl = declarations(&registry, &[]);
        assert!(decl.contains("export type RowChange ="), "{decl}");

        let edited: RowChange = from_json(&serde_json::json!({ "kind": "edit", "id": 7 })).unwrap();
        assert_eq!(
            edited,
            RowChange::Update {
                id: 7,
                note: None,
                version: 1,
            }
        );
        assert_eq!(Changes::describe(edited.clone()), "update:7:none:v1");
        assert_eq!(
            to_json(&Changes::echo(edited)).unwrap(),
            serde_json::json!({ "kind": "update", "id": 7, "version": 1 })
        );
        assert!(
            from_json::<RowChange>(&serde_json::json!({ "kind": "reset", "extra": 1 }))
                .unwrap_err()
                .0
                .contains("unknown field `extra`")
        );
    }
}
