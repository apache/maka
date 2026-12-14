//! `nsh/base`'s components in a Rust app, run headless (`nsh_testing`):
//! what a user does with them and what the app hears and shows.

mod accordion;
mod alert_dialog;
mod avatar;
mod button;
mod calendar;
mod carousel;
mod checkbox;
mod collapsible;
mod color_picker;
mod combobox;
mod command;
mod component_host;
mod data_table;
mod date_picker;
mod dialog;
mod diff;
mod diff_highlight;
mod dock;
mod dropdown_presence;
mod editor;
mod editor_completion;
mod editor_definition;
mod editor_diagnostics;
mod editor_languages;
#[cfg(feature = "emoji-picker")]
mod emoji_picker;
mod focus_within;
mod hover_card;
mod link;
mod menu;
mod menu_bar;
mod menu_list;
mod menu_presentation;
mod menu_room;
mod menu_typeahead;
mod number_input;
mod otp_input;
mod pagination;
mod plot;
mod plot_moves;
mod popups;
mod radio;
mod resizable;
mod rich_editor;
mod rust_root;
mod scrollbar;
mod select;
mod sheet;
mod slider;
mod split_view;
mod submenu;
mod switch;
mod tabs;
#[cfg(feature = "term")]
mod term;
#[cfg(feature = "term")]
mod term_cells;
#[cfg(feature = "term")]
mod term_input;
#[cfg(feature = "term")]
mod term_updates;
mod terminal;
mod text_view;
mod text_view_search;
mod time_field;
mod title_bar;
mod toast;
mod toggle;
mod toolbar;
mod tree;

use std::time::Duration;

use nsh_core::{EventKind, EventPayload, PayloadValue};
use nsh_testing::Headless;

/// An input method's composition in the editor's sink: started or
/// changed (`composing`) with `text`, or ended. The headless driver has
/// no composition step and does not expose an input's node id, so the
/// event goes to every node; only the sink listens to it.
fn compose(app: &mut Headless, composing: bool, text: &str) {
    composition_event(app, composing, text, None);
}

fn composition_event(app: &mut Headless, composing: bool, text: &str, start: Option<u32>) {
    let mut fields = vec![
        ("composing", PayloadValue::Bool(composing)),
        ("text", PayloadValue::Str(text.to_owned())),
    ];
    if let Some(start) = start {
        fields.push(("start", PayloadValue::Number(f64::from(start))));
    }
    for id in 1..4096 {
        app.engine().control().dispatch_event(
            id,
            EventKind::CompositionChange,
            EventPayload::Map(fields.clone()),
        );
    }
    app.wait(Duration::from_millis(50)).unwrap();
}
