//! A task's notes: a rich text editor, the heaviest part of the app. It is
//! a component of the app's UI set, which the task page makes by name, so
//! the web build loads its code, the editor's with it, when a task first
//! opens rather than before the list shows.

use nsh_base::rich_editor::view::rich_editor;
use nsh_core::prelude::*;

/// A task's notes.
#[component]
pub fn TaskNotes() -> impl IntoElement {
    rich_editor().flex_1()
}
