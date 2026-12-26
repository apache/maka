//! App-owned checked rows composed with the table's existing focus and keys.
use nsh_base::{
    DataTableCell, DataTableColumn, DataTableRows, DataTableSelection, DataTableSort, checkbox,
    data_table, input,
};
use nsh_core::{
    Checked, Size,
    keymap::{OverFocused, When},
    platform::{Environment, Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

fn column(key: &str) -> DataTableColumn {
    let mut column = DataTableColumn::default();
    column.key = key.to_owned().into();
    column
}

/// The checked-row set is separate from the table's keyboard cursor.
/// All cell controls in this fixture are selection checkboxes, not editors.
#[component]
fn CheckboxKeyboard() -> impl IntoElement {
    let checked = signal(vec![false; 2]);
    let cursor = signal(None::<DataTableSelection>);
    let within = signal(false);
    let next = signal(false);
    let activated = signal(None::<u32>);
    let sorted = signal(None::<DataTableSort>);
    let area = element_ref();
    area.on_focus_in(move || within.set(true));
    area.on_focus_out(move || within.set(false));
    effect(move || {
        if !within.get() {
            return;
        }
        let Some(row) = cursor.get().and_then(|s| {
            // A selected column keeps the table's Space-to-sort behavior.
            if s.column.is_none() { s.row } else { None }
        }) else {
            return;
        };
        on_key_with(
            "space",
            KeyOptions {
                when: When::NotEditing,
                for_focus: true,
                over_focused: OverFocused::Always,
                ..Default::default()
            },
            move |_| checked.update(|values| values[row as usize] = !values[row as usize]),
        );
    });
    let mut select = column("select");
    select.selectable = Some(false);
    select.width = Some(px(80.0));
    let mut name = column("name");
    name.sortable = true;
    view()
        .child(
            view().element_ref(&area).child(
                data_table()
                    .h(px(140.0))
                    .row_header(false)
                    .columns(vec![select, name])
                    .data(DataTableRows::new(2).texts("name", ["Pear", "Apple"]))
                    .sort(move || sorted.get())
                    .on_sort_change(move |s: &Option<DataTableSort>| sorted.set(s.clone()))
                    .on_selection_change(move |s: &Option<DataTableSelection>| cursor.set(*s))
                    .on_row_activate(move |row: &u32| activated.set(Some(*row)))
                    .render_cell(move |cell: &DataTableCell| {
                        if cell.key == "select" {
                            let row = cell.row as usize;
                            checkbox()
                                .focusable(false)
                                .accessibility_label(format!("Check row {row}"))
                                .checked(move || checked.get()[row])
                                .on_change(move |value: &bool| {
                                    checked.update(|values| values[row] = *value)
                                })
                                .child(text("Check"))
                                .into_element()
                        } else {
                            text(cell.text.clone()).into_element()
                        }
                    }),
            ),
        )
        // This checkbox keeps the default focus stop and keyboard press.
        .child(
            checkbox()
                .accessibility_label("Next checkbox")
                .checked(next)
                .on_change(move |value: &bool| next.set(*value))
                .child(text("Next checkbox")),
        )
        .child(input().test_id("outside-input"))
        .child(text(move || {
            format!(
                "Checks {:?} next {} within {} activated {:?} sorted {:?}",
                checked.get(),
                next.get(),
                within.get(),
                activated.get(),
                sorted.get().map(|s| s.direction),
            )
        }))
}

fn start<C: Component<Props = ()>>() -> Headless {
    let viewport = Size::new(px(600.0), px(300.0));
    let mut app = Headless::start(EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Linux,
            idiom: Idiom::Desktop,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    })
    .unwrap();
    app.first_render().unwrap();
    app
}

#[test]
fn checkbox_cells_leave_tab_and_space_to_the_table_composition() {
    let mut app = start::<CheckboxKeyboard>();
    // No cursor on entry: Space must not invent a checked row.
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Checks [false, false] next false within true activated None sorted None")
        .unwrap();
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Checks [true, false] next false within true activated None sorted None")
        .unwrap();
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("Checks [true, true] next false within true activated Some(1) sorted None")
        .unwrap();
    // Cell checkboxes are not separate stops; the default checkbox is.
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Checks [true, true] next true within false activated Some(1) sorted None")
        .unwrap();
    app.press_key("shift+tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Checks [true, false] next true within true activated Some(1) sorted None")
        .unwrap();
    // Escape clears the cursor, then leaves the table's focus.
    app.press_key("escape").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Checks [true, false] next true within true activated Some(1) sorted None")
        .unwrap();
    app.press_key("escape").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Checks [true, false] next true within false activated Some(1) sorted None")
        .unwrap();
    // Opting out of Tab does not disable mouse presses or accessibility.
    assert_eq!(
        app.screen()
            .accessibility_state("label:Check row 1")
            .unwrap()
            .checked,
        Some(Checked::False)
    );
    app.press("label:Check row 1").unwrap();
    assert_eq!(
        app.screen()
            .accessibility_state("label:Check row 1")
            .unwrap()
            .checked,
        Some(Checked::True)
    );
    app.type_text("id:outside-input", " ").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Checks [true, true] next true within false activated Some(1) sorted None")
        .unwrap();
}

#[test]
fn checkbox_composition_keeps_space_sorting_selected_columns() {
    let mut app = start::<CheckboxKeyboard>();
    app.press("text:name").unwrap();
    app.press_key("space").unwrap();
    app.wait_for(
        "Checks [false, false] next false within true activated None sorted Some(Ascending)",
    )
    .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for(
        "Checks [false, false] next false within true activated None sorted Some(Descending)",
    )
    .unwrap();
}

#[component]
fn CheckboxStops() -> impl IntoElement {
    let stop = signal(false);
    let first = signal(false);
    let next = signal(false);
    on_key("f6", move |_| stop.set(true));
    view()
        .child(
            checkbox()
                .focusable(move || stop.get())
                .checked(first)
                .accessibility_label("Optional stop")
                .on_change(move |value: &bool| first.set(*value))
                .child(text("Optional stop")),
        )
        .child(
            checkbox()
                .checked(next)
                .on_change(move |value: &bool| next.set(*value))
                .child(text("Default stop")),
        )
        .child(text(move || {
            format!("First {} default {}", first.get(), next.get())
        }))
}

#[test]
fn checkbox_focusable_is_inherited_reactive_and_keeps_the_default() {
    let mut app = start::<CheckboxStops>();
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("First false default true").unwrap();
    app.press_key("f6").unwrap();
    app.press_key("shift+tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("First true default true").unwrap();
}
