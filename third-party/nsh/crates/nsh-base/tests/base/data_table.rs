//! `DataTable` with rows a Rust app makes a column at a time, each of one
//! type: the texts, numbers and booleans the table shows; its column
//! handles are the pointer's alone, in a terminal too, and draw no line
//! there until the pointer is on them; a title's sort is one glyph there.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use nsh_base::{
    DataTableApi, DataTableCell, DataTableCellPosition, DataTableCellRange, DataTableColumn,
    DataTableColumnGroup, DataTableColumnMove, DataTableRows, DataTableSelection, DataTableSort,
    DataTableSortDirection, data_table, resize_handle,
};
use nsh_core::{
    Command, Cursor, MountItem, NodeId, Size,
    platform::{Environment, Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, TouchAction, TouchPointer};

fn start<C: Component<Props = ()>>() -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(600.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app
}

fn column(key: &str) -> DataTableColumn {
    let mut c = DataTableColumn::default();
    c.key = key.to_owned().into();
    c
}

/// Quotes: a text, two number and a boolean column.
fn quotes_table() -> nsh_base::DataTableElement {
    let rows = DataTableRows::new(2)
        .texts("symbol", ["AAPL", "MSFT"])
        .numbers("last", [231.5, 412.0])
        .numbers("change", [1.2, -0.4])
        .bools("open", [true, false]);
    data_table()
        .h(px(200.0))
        .columns(vec![
            column("symbol"),
            column("last"),
            column("change"),
            column("open"),
        ])
        .data(rows)
}

#[component]
fn Quotes() -> impl IntoElement {
    quotes_table()
}

#[test]
fn rows_made_in_rust_show_their_cells() {
    let mut app = start::<Quotes>();
    for shown in [
        "AAPL", "231.5", "1.2", "MSFT", "412", "-0.4", "true", "false",
    ] {
        app.wait_for(shown).unwrap();
    }
}

fn group(label: &str, span: u32) -> DataTableColumnGroup {
    let mut group = DataTableColumnGroup::default();
    group.label = label.to_owned().into();
    group.span = span;
    group
}

/// [`Quotes`] under two levels of group labels: three header rows.
#[component]
fn GroupedQuotes() -> impl IntoElement {
    quotes_table().groups(vec![
        vec![group("Prices", 2), group("State", 2)],
        vec![group("Quote", 2)],
    ])
}

#[test]
fn header_and_body_rows_carry_the_row_role() {
    let mut app = start::<GroupedQuotes>();
    app.wait_for("AAPL").unwrap();
    let grid = app
        .screen()
        .accessibility(Some("role:grid"))
        .unwrap()
        .expect("the grid");
    let rows: Vec<_> = grid
        .children
        .iter()
        .filter(|node| node.role == Some(AccessibilityRole::Row))
        .collect();
    assert_eq!(
        rows.len(),
        5,
        "two group rows, the titles' row and two body rows"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row
                .children
                .iter()
                .any(|cell| cell.role == Some(AccessibilityRole::ColumnHeader)))
            .count(),
        1,
        "the titles' row"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| {
                row.children
                    .iter()
                    .any(|cell| cell.role == Some(AccessibilityRole::Cell))
            })
            .count(),
        2,
        "one row for each data row"
    );
    assert!(
        !grid.children.iter().any(|node| matches!(
            node.role,
            Some(AccessibilityRole::Cell | AccessibilityRole::ColumnHeader)
        )),
        "no cell or title stands outside a row"
    );
}

/// VoiceOver passes over what is in a view without an area, and a view it
/// stops at hides what it holds: on iOS the rows and titles lie in views
/// with one, and neither the rows nor the hit layer are elements. The
/// other platforms read rows by their role.
#[test]
fn voiceover_reaches_the_cells_and_titles() {
    #[derive(Default)]
    struct Seen {
        parents: HashMap<NodeId, NodeId>,
        areas: HashMap<NodeId, bool>,
        roles: HashMap<NodeId, AccessibilityRole>,
        no_elements: HashMap<NodeId, bool>,
    }
    for os in [Os::Ios, Os::MacOs] {
        let viewport = Size::new(px(600.0), px(300.0));
        let mut app = Headless::start(EngineConfig {
            viewport,
            environment: Environment {
                window: viewport,
                os,
                ..Environment::default()
            },
            ..EngineConfig::new(nsh_testing::windowed_root::<Quotes>())
        })
        .unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let into = seen.clone();
        app.observe(move |_, batch| {
            let mut seen = into.lock().unwrap();
            for item in &batch.items {
                match item {
                    MountItem::Insert { parent, child, .. } => {
                        seen.parents.insert(*child, *parent);
                    }
                    MountItem::Frame { id, frame, .. } => {
                        let area = frame.size.width.0 > 0.0 && frame.size.height.0 > 0.0;
                        seen.areas.insert(*id, area);
                    }
                    MountItem::ViewProps { id, props } => {
                        seen.roles.insert(*id, props.accessibility.role);
                        let no_element = props.accessibility.accessible == Some(false);
                        seen.no_elements.insert(*id, no_element);
                    }
                    _ => {}
                }
            }
        });
        app.first_render().unwrap();
        app.wait_for("AAPL").unwrap();
        let seen = seen.lock().unwrap();
        let ios = os == Os::Ios;
        let rows: Vec<_> = seen
            .roles
            .iter()
            .filter(|(_, role)| **role == AccessibilityRole::Row)
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(rows.len(), 3, "{os:?}: the titles' row and two body rows");
        if ios {
            for row in &rows {
                let mut view = *row;
                while let Some(&parent) = seen.parents.get(&view) {
                    assert_ne!(seen.areas.get(&parent), Some(&false), "above row {row}");
                    view = parent;
                }
            }
        }
        let no_elements = seen.no_elements.values().filter(|no| **no).count();
        let expected = if ios { 3 } else { 0 };
        assert_eq!(
            no_elements, expected,
            "{os:?}: two body rows, the hit layer"
        );
    }
}

/// Android's host reads a row group that takes no pointer in the scroll
/// view over it (`Box.rowsLayer`), so a screen reader reads the rows in view
/// before it scrolls on; the box over them is then no element. Elsewhere
/// the layers have no accessibility of their own.
#[test]
fn android_reads_the_rows_in_the_scroll_view_over_them() {
    for os in [Os::Android, Os::MacOs] {
        let viewport = Size::new(px(600.0), px(300.0));
        let mut app = Headless::start(EngineConfig {
            viewport,
            environment: Environment {
                window: viewport,
                os,
                ..Environment::default()
            },
            ..EngineConfig::new(nsh_testing::windowed_root::<Quotes>())
        })
        .unwrap();
        let (groups, no_elements) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(0)));
        let (into_groups, into_no_elements) = (groups.clone(), no_elements.clone());
        app.observe(move |_, batch| {
            for item in &batch.items {
                let MountItem::ViewProps { props, .. } = item else {
                    continue;
                };
                if props.accessibility.role == AccessibilityRole::RowGroup {
                    assert_eq!(props.pointer_events, PointerEvents::None);
                    *into_groups.lock().unwrap() += 1;
                }
                if props.accessibility.accessible == Some(false) {
                    *into_no_elements.lock().unwrap() += 1;
                }
            }
        });
        app.first_render().unwrap();
        app.wait_for("AAPL").unwrap();
        let expected = usize::from(os == Os::Android);
        assert_eq!(*groups.lock().unwrap(), expected, "{os:?}: the rows' layer");
        assert_eq!(
            *no_elements.lock().unwrap(),
            expected,
            "{os:?}: the hit layer"
        );
    }
}

#[test]
fn a_hidden_column_shows_no_title_or_cells() {
    let mut app = start::<HiddenQuote>();
    app.wait_for("AAPL").unwrap();
    for shown in [
        "MSFT", "symbol", "change", "open", "1.2", "-0.4", "true", "false",
    ] {
        assert!(app.shows(shown), "{shown} shows");
    }
    for gone in ["last", "231.5", "412"] {
        assert!(!app.shows(gone), "{gone} does not show");
    }
}

/// [`Quotes`] with the `last` column hidden.
#[component]
fn HiddenQuote() -> impl IntoElement {
    let mut last = column("last");
    last.hidden = true;
    quotes_table().columns(vec![
        column("symbol"),
        last,
        column("change"),
        column("open"),
    ])
}

/// A hidden column is left out of keyboard movement, by its definition
/// index: `change` is still column 2.
#[component]
fn KeysPastHidden() -> impl IntoElement {
    let chosen = signal(String::from("none"));
    let mut hidden = column("last");
    hidden.hidden = true;
    view()
        .child(
            data_table()
                .h(px(120.0))
                .cell_selectable(true)
                .columns(vec![column("symbol"), hidden, column("change")])
                .data(
                    DataTableRows::new(1)
                        .texts("symbol", ["AAPL"])
                        .numbers("last", [231.5])
                        .numbers("change", [1.2]),
                )
                .on_selection_change(move |s: &Option<DataTableSelection>| {
                    if let Some(s) = s {
                        chosen.set(format!("{:?}:{:?}", s.row, s.column));
                    }
                }),
        )
        .child(text(move || format!("Chosen {}", chosen.get())))
}

#[test]
fn the_arrows_skip_a_hidden_column() {
    let mut app = start::<KeysPastHidden>();
    app.wait_for("AAPL").unwrap();
    app.press("text:AAPL").unwrap();
    app.wait_for("Chosen Some(0):Some(0)").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("Chosen Some(0):Some(2)").unwrap();
}

/// A selected column (`last`, at index 1) that the app hides: the table
/// lets the selection go.
#[component]
fn HideSelected() -> impl IntoElement {
    let hidden = signal(false);
    let selected = signal(String::from("none"));
    let dt = component_ref::<nsh_base::DataTable>();
    let read = move || {
        if let Some(api) = dt.api::<DataTableApi>() {
            selected.set(format!("{:?}", api.selection().and_then(|s| s.column)));
        }
    };
    let columns = move || {
        let mut last = column("last");
        last.hidden = hidden.get();
        vec![column("symbol"), last, column("change")]
    };
    view()
        .child(
            view()
                .test_id("select")
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = dt.api::<DataTableApi>() {
                        let mut selection = DataTableSelection::default();
                        selection.column = Some(1);
                        api.select(Some(selection));
                    }
                    read();
                })
                .child(text("Select")),
        )
        .child(
            view()
                .test_id("hide")
                .h(px(20.0))
                .on_press(move || {
                    hidden.set(true);
                    read();
                })
                .child(text("Hide")),
        )
        .child(
            data_table()
                .h(px(120.0))
                .columns(columns)
                .data(
                    DataTableRows::new(1)
                        .texts("symbol", ["AAPL"])
                        .numbers("last", [231.5])
                        .numbers("change", [1.2]),
                )
                .component_ref(&dt),
        )
        .child(text(move || format!("Selected {}", selected.get())))
}

#[test]
fn hiding_the_selected_column_clears_the_selection() {
    let mut app = start::<HideSelected>();
    app.wait_for("AAPL").unwrap();
    app.press("id:select").unwrap();
    app.wait_for("Selected Some(1)").unwrap();
    app.press("id:hide").unwrap();
    app.wait_for("Selected None").unwrap();
}

#[component]
fn AutoFitColumns() -> impl IntoElement {
    let loaded = signal(false);
    let seen = signal(String::new());
    let table = component_ref::<nsh_base::DataTable>();
    on_key("f7", move |_| {
        table
            .api::<DataTableApi>()
            .unwrap()
            .set_column_width("b".into(), px(130.0));
    });
    let fit = |key| {
        let mut c = column(key);
        c.auto_fit = true;
        c.width = Some(px(100.0));
        // Reach the cap independently of the headless font metrics.
        c.fit_padding = Some(px(250.0));
        c.max_width = Some(px(180.0));
        c
    };
    view()
        .child(
            view()
                .test_id("read")
                .h(px(20.0))
                .on_press(move || {
                    let widths = table.api::<DataTableApi>().unwrap().column_widths();
                    seen.set(format!(
                        "Widths {:?}",
                        widths.iter().map(|w| w.0).collect::<Vec<_>>()
                    ));
                    loaded.set(true);
                })
                .child(text("Read and load")),
        )
        .child(
            data_table()
                .h(px(120.0))
                .row_header(true)
                .columns(vec![fit("a"), fit("b"), fit("c")])
                .data(move || {
                    DataTableRows::new(1)
                        .texts("a", ["first"])
                        .texts("b", [if loaded.get() { "later" } else { "" }])
                        .texts("c", ["third"])
                })
                .component_ref(&table),
        )
        .child(text(move || seen.get()))
}

#[test]
fn auto_fit_waits_for_content_in_each_column() {
    let mut app = start::<AutoFitColumns>();
    app.wait_for("first").unwrap();
    app.press("id:read").unwrap();
    app.wait_for("Widths [180.0, 100.0, 180.0]").unwrap();
    app.wait_for("later").unwrap();
    app.press("id:read").unwrap();
    app.wait_for("Widths [180.0, 180.0, 180.0]").unwrap();
}

#[test]
fn auto_fit_keeps_a_width_set_before_data_arrives() {
    let mut app = start::<AutoFitColumns>();
    app.wait_for("first").unwrap();
    app.press_key("f7").unwrap();
    app.press("id:read").unwrap();
    app.wait_for("later").unwrap();
    app.press("id:read").unwrap();
    assert!(
        app.shows("Widths [180.0, 130.0, 180.0]"),
        "{:?}",
        app.screen().texts()
    );
}

const LATE_TEXT: &str = "A long cell below the first short one in a sparse column";

#[component]
fn SparseAutoFit() -> impl IntoElement {
    let table = component_ref::<nsh_base::DataTable>();
    let seen = signal(String::new());
    on_key("f5", move |_| {
        table
            .api::<DataTableApi>()
            .unwrap()
            .scroll_to_row(510, None);
    });
    on_key("f6", move |_| {
        let api = table.api::<DataTableApi>().unwrap();
        api.scroll_to_row(api.visible_rows().start + 1, None);
    });
    on_key("f7", move |_| {
        table
            .api::<DataTableApi>()
            .unwrap()
            .set_column_width("manual".into(), px(130.0));
    });
    on_key("f8", move |_| {
        table
            .api::<DataTableApi>()
            .unwrap()
            .scroll_to_row(720, None);
    });
    on_key("f9", move |_| {
        let widths = table.api::<DataTableApi>().unwrap().column_widths();
        let widths: Vec<_> = widths.iter().map(|w| w.0).collect();
        seen.set(format!("Widths {widths:?}"));
    });
    let fit = |key| {
        let mut c = column(key);
        c.auto_fit = true;
        c.width = Some(px(100.0));
        c.min_width = Some(px(80.0));
        c.max_width = Some(px(180.0));
        c
    };
    let mut values = vec![""; 730];
    values[520] = "x";
    values[550..].fill(LATE_TEXT);
    let rows = DataTableRows::new(values.len()).texts("late", &values);
    values[520] = "";
    let rows = rows.texts("manual", &values);
    values[0] = "first";
    view()
        .child(
            data_table()
                .component_ref(&table)
                .h(px(120.0))
                .columns(vec![fit("late"), fit("manual"), fit("early"), fit("empty")])
                .data(rows.texts("early", values)),
        )
        .child(text(move || seen.get()))
}

#[test]
fn auto_fit_finds_sparse_text_on_scroll_without_new_data() {
    let mut app = start::<SparseAutoFit>();
    app.wait_for("first").unwrap();
    app.press_key("f7").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Widths [100.0, 130.0, 80.0, 100.0]").unwrap();
    app.press_key("f8").unwrap();
    app.wait_for(LATE_TEXT).unwrap();
    app.press_key("f9").unwrap();
    assert!(
        app.shows("Widths [180.0, 130.0, 80.0, 100.0]"),
        "{:?}",
        app.screen().texts()
    );
}

#[test]
fn auto_fit_waits_for_visible_text_then_measures_the_whole_sample() {
    let mut app = start::<SparseAutoFit>();
    app.wait_for("first").unwrap();
    app.press_key("f7").unwrap();
    // The short cell enters the sample well before it enters the view.
    for _ in 0..60 {
        app.press_key("f6").unwrap();
    }
    app.press_key("f9").unwrap();
    assert!(
        app.shows("Widths [100.0, 130.0, 80.0, 100.0]"),
        "{:?}",
        app.screen().texts()
    );
    // Only the short cell is visible. The long ones still count for the fit.
    app.press_key("f5").unwrap();
    for _ in 510..520 {
        app.press_key("f6").unwrap();
    }
    app.wait_for("x").unwrap();
    app.press_key("f9").unwrap();
    assert!(
        app.shows("Widths [180.0, 130.0, 80.0, 100.0]"),
        "{:?}",
        app.screen().texts()
    );
}

/// A table whose `last` column the app hides and shows again, with buttons
/// for the ref's width and dump.
#[component]
fn HideRestore() -> impl IntoElement {
    let hidden = signal(false);
    let seen = signal(String::from("-"));
    let dt = component_ref::<nsh_base::DataTable>();
    let read = move || {
        if let Some(api) = dt.api::<DataTableApi>() {
            let widths: Vec<_> = api.column_widths().iter().map(|w| w.0).collect();
            seen.set(format!("{:?} {:?}", widths, api.dump(None, None).headers));
        }
    };
    let columns = move || {
        let mut last = column("last");
        last.hidden = hidden.get();
        last.width = Some(px(100.0));
        vec![column("symbol"), last, column("change")]
    };
    let button = |id: &'static str, action: Box<dyn Fn()>| {
        view()
            .test_id(id)
            .h(px(20.0))
            .on_press(action)
            .child(text(id))
    };
    let set_width = button(
        "width",
        Box::new(move || {
            if let Some(api) = dt.api::<DataTableApi>() {
                api.set_column_width("last".into(), px(150.0));
            }
        }),
    );
    let toggle = button("toggle", Box::new(move || hidden.update(|h| *h = !*h)));
    let read_button = button("read", Box::new(read));
    view()
        .child(set_width)
        .child(toggle)
        .child(read_button)
        .child(
            data_table()
                .h(px(120.0))
                .columns(columns)
                .data(
                    DataTableRows::new(1)
                        .texts("symbol", ["AAPL"])
                        .numbers("last", [231.5])
                        .numbers("change", [1.2]),
                )
                .component_ref(&dt),
        )
        .child(text(move || format!("Seen {}", seen.get())))
}

#[test]
fn hiding_and_showing_a_column_keeps_its_width_and_place() {
    let mut app = start::<HideRestore>();
    app.wait_for("AAPL").unwrap();
    app.press("id:width").unwrap();
    app.press("id:read").unwrap();
    app.wait_for("Seen [120.0, 150.0, 120.0] [\"symbol\", \"last\", \"change\"]")
        .unwrap();
    app.press("id:toggle").unwrap();
    app.press("id:read").unwrap();
    app.wait_for("Seen [120.0, 150.0, 120.0] [\"symbol\", \"change\"]")
        .unwrap();
    app.press("id:toggle").unwrap();
    app.press("id:read").unwrap();
    app.wait_for("Seen [120.0, 150.0, 120.0] [\"symbol\", \"last\", \"change\"]")
        .unwrap();
}

/// Columns whose keys change while the data stays: `f5` leaves the first out,
/// `f6` swaps the two that are left.
#[component]
fn ColumnsChange() -> impl IntoElement {
    let keys = signal(vec!["symbol", "last", "change"]);
    on_key("f5", move |_| keys.set(vec!["last", "change"]));
    on_key("f6", move |_| keys.set(vec!["change", "last"]));
    data_table()
        .h(px(120.0))
        .columns(move || keys.get().into_iter().map(column).collect::<Vec<_>>())
        .data(
            DataTableRows::new(1)
                .texts("symbol", ["AAPL"])
                .texts("last", ["231.5"])
                .texts("change", ["1.2"]),
        )
}

#[test]
fn native_cells_follow_their_columns_when_only_the_columns_change() {
    let mut app = desktop(EngineConfig::new(
        nsh_testing::windowed_root::<ColumnsChange>(),
    ));
    // The titles and the cells from left to right.
    let shown = |app: &Headless| {
        let mut texts: Vec<_> = ["symbol", "last", "change", "AAPL", "231.5", "1.2"]
            .into_iter()
            .filter_map(|t| {
                let at = app
                    .screen()
                    .layout(&format!("text:{t}"))
                    .ok()??
                    .bounds
                    .origin;
                Some(((at.y.0 as i32, at.x.0 as i32), t))
            })
            .collect();
        texts.sort_unstable();
        texts.into_iter().map(|(_, t)| t).collect::<Vec<_>>()
    };
    app.wait_for("AAPL").unwrap();
    app.press_key("f5").unwrap();
    app.settle();
    assert_eq!(shown(&app), ["last", "change", "231.5", "1.2"]);
    app.press_key("f6").unwrap();
    app.settle();
    assert_eq!(shown(&app), ["change", "last", "1.2", "231.5"]);
}

/// [`Quotes`] in a page that `id:toggle` hides with `display: none` and
/// shows again, as an app keeps a visited page alive.
#[component]
fn HiddenPage() -> impl IntoElement {
    let shown = signal(true);
    view()
        .child(
            view()
                .test_id("toggle")
                .h(px(20.0))
                .on_press(move || shown.update(|s| *s = !*s))
                .child(text("Toggle")),
        )
        .child(
            view()
                .style_when(move || !shown.get(), |s| s.hidden())
                .child(quotes()),
        )
}

#[test]
fn a_hidden_table_keeps_its_rows() {
    let mut app = start::<HiddenPage>();
    app.wait_for("AAPL").unwrap();
    let seen: Arc<Mutex<Vec<MountItem>>> = Arc::default();
    let into = seen.clone();
    app.observe(move |_, batch| into.lock().unwrap().extend(batch.items.iter().cloned()));
    // Hidden, its rows have no room; shown, they are where they were. Their
    // texts are never let go of nor made again.
    for _ in 0..2 {
        app.press("id:toggle").unwrap();
        app.settle();
        let items = std::mem::take(&mut *seen.lock().unwrap());
        let texts: Vec<_> = items
            .iter()
            .filter_map(|i| match i {
                MountItem::Text { text, .. } => Some(text.text.to_string()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().all(|t| !t.is_empty()), "{texts:?}");
        assert!(
            !items.iter().any(|i| matches!(i, MountItem::Create { .. })),
            "a view was made"
        );
    }
    app.wait_for("AAPL").unwrap();
}

/// Columns draw their cells with their own renderers; keys change which
/// columns have one, the columns and row data.
#[component]
fn SelectiveCells() -> impl IntoElement {
    let mode = signal(0);
    let note = signal("old");
    let pressed = signal(String::from("none"));
    let hovered = signal(String::from("none"));
    let selected = signal(None::<DataTableSelection>);
    let table = component_ref::<nsh_base::DataTable>();
    for (key, value) in [("f5", 1), ("f6", 2), ("f7", 3), ("f8", 4), ("f9", 0)] {
        on_key(key, move |_| mode.set(value));
    }
    on_key("f10", move |_| note.set("new"));
    on_key("f4", move |_| {
        table.api::<DataTableApi>().unwrap().scroll_to_row(80, None);
    });
    let draw = Renderer::new(move |cell: &DataTableCell| {
        let label = format!(
            "Custom {}:{} {} {}",
            cell.key,
            cell.row,
            cell.text,
            note.get_untracked()
        );
        let row = cell.row;
        let key = cell.key.clone();
        let hover_key = key.clone();
        view()
            .test_id(&format!("custom-{}-{row}", cell.key))
            .h_full()
            .on_press(move || pressed.set(format!("{key}:{row}")))
            .on_mouse_enter(move |_: &nsh_core::MouseEvent| {
                hovered.set(format!("{hover_key}:{row}"))
            })
            .child(text(label))
    });
    view()
        .child(
            data_table()
                .component_ref(&table)
                .h(px(160.0))
                .cell_selectable(true)
                .row_header(false)
                .columns(move || {
                    let mut symbol = column("symbol");
                    symbol.fixed = true.into();
                    symbol.render_cell = (!matches!(mode.get(), 1..=3)).then(|| draw.clone());
                    let mut last = column("last");
                    last.render_cell = (mode.get() == 2).then(|| draw.clone());
                    let mut change = column("change");
                    change.fixed = nsh_base::data_table::ColumnFixed::Right;
                    symbol.hidden = mode.get() == 4;
                    if mode.get() == 4 {
                        vec![change, symbol, last]
                    } else {
                        vec![symbol, last, change]
                    }
                })
                .data(move || {
                    DataTableRows::new(100)
                        .texts("symbol", (0..100).map(|r| format!("stock{r}")))
                        .texts("last", (0..100).map(|r| format!("price{r}\nvalue")))
                        .numbers("change", (0..100).map(|r| r as f64))
                        .texts("note", std::iter::repeat_n(note.get(), 100))
                })
                .on_selection_change(move |s: &Option<DataTableSelection>| selected.set(*s)),
        )
        .child(text(move || format!("Pressed {}", pressed.get())))
        .child(text(move || format!("Hovered {}", hovered.get())))
        .child(text(move || format!("Selection {:?}", selected.get())))
}

#[test]
fn only_rendered_columns_call_the_renderer_and_forward_input() {
    let mut app = desktop(EngineConfig::new(nsh_testing::windowed_root::<
        SelectiveCells,
    >()));
    app.wait_for("Custom symbol:0 stock0 old").unwrap();
    app.wait_for("price0 value").unwrap();
    assert!(!app.screen().matches("id:custom-last-0").unwrap());
    app.hover("id:custom-symbol-0").unwrap();
    app.wait_for("Hovered symbol:0").unwrap();
    app.press("id:custom-symbol-0").unwrap();
    app.wait_for("Pressed symbol:0").unwrap();
    app.wait_for("Selection None").unwrap();
    app.press("text:price0 value").unwrap();
    app.wait_for(
        "Selection Some(DataTableSelection { row: Some(0), column: Some(1), range: None })",
    )
    .unwrap();
}

#[test]
fn column_render_changes_keep_native_and_custom_content_in_sync() {
    let mut app = start::<SelectiveCells>();
    app.wait_for("Custom symbol:0 stock0 old").unwrap();
    app.press_key("f5").unwrap();
    app.wait_for("text:stock0").unwrap();
    assert!(!app.screen().matches("id:custom-symbol-0").unwrap());
    app.press_key("f6").unwrap();
    app.wait_for("id:custom-last-0").unwrap();
    assert!(!app.screen().matches("text:price0 value").unwrap());
    app.press_key("f7").unwrap();
    app.wait_for("text:price0 value").unwrap();
    assert!(!app.screen().matches("id:custom-last-0").unwrap());
    app.press_key("f9").unwrap();
    app.wait_for("Custom symbol:0 stock0 old").unwrap();
    app.press_key("f10").unwrap();
    app.wait_for("Custom symbol:0 stock0 new").unwrap();
    app.wait_for("price0 value").unwrap();
    app.press_key("f4").unwrap();
    app.wait_for("Custom symbol:80 stock80 new").unwrap();
    app.wait_for("price80 value").unwrap();
    assert!(!app.screen().matches("id:custom-last-80").unwrap());
}

#[test]
fn hidden_and_reordered_columns_keep_their_render_choice() {
    let mut app = start::<SelectiveCells>();
    app.wait_for("Custom symbol:0 stock0 old").unwrap();
    app.press_key("f8").unwrap();
    app.wait_for("price0 value").unwrap();
    assert!(!app.screen().matches("id:custom-symbol-0").unwrap());
    assert!(!app.screen().matches("id:custom-last-0").unwrap());
    app.press_key("f9").unwrap();
    app.wait_for("Custom symbol:0 stock0 old").unwrap();
    app.wait_for("price0 value").unwrap();
}

/// Horizontal slots alternate between custom and native columns.
#[component]
fn SelectiveColumnSlots() -> impl IntoElement {
    let table = component_ref::<nsh_base::DataTable>();
    on_key("f5", move |_| {
        table
            .api::<DataTableApi>()
            .unwrap()
            .scroll_to_column("c19".into(), None)
    });
    on_key("f6", move |_| {
        table
            .api::<DataTableApi>()
            .unwrap()
            .scroll_to_column("c0".into(), None)
    });
    let draw = Renderer::new(|cell: &DataTableCell| {
        assert_eq!(cell.column % 2, 1, "native columns never call a renderer");
        text(format!("Rendered {} {}", cell.key, cell.text))
    });
    let mut rows = DataTableRows::new(1);
    let mut columns = Vec::new();
    for i in 0..20 {
        let key = format!("c{i}");
        rows = rows.texts(&key, [format!("value{i}")]);
        let mut column = column(&key);
        column.render_cell = (i % 2 == 1).then(|| draw.clone());
        columns.push(column);
    }
    data_table()
        .component_ref(&table)
        .h(px(120.0))
        .columns(columns)
        .data(rows)
}

#[test]
fn horizontal_slots_switch_content_paths_for_the_current_column() {
    let mut app = start::<SelectiveColumnSlots>();
    app.wait_for("value0").unwrap();
    app.wait_for("Rendered c1 value1").unwrap();
    app.press_key("f5").unwrap();
    app.wait_for("value18").unwrap();
    app.wait_for("Rendered c19 value19").unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("value0").unwrap();
    app.wait_for("Rendered c1 value1").unwrap();
}

/// The table's renderer draws the cells of columns without their own.
#[component]
fn ColumnRendererOverTable() -> impl IntoElement {
    let mut symbol = column("symbol");
    symbol.render_cell = Some(Renderer::new(|cell: &DataTableCell| {
        text(format!("Own {}", cell.text))
    }));
    quotes_table()
        .columns(vec![
            symbol,
            column("last"),
            column("change"),
            column("open"),
        ])
        .render_cell(|cell: &DataTableCell| text(format!("Table {}", cell.text)))
}

#[test]
fn a_column_renderer_draws_its_cells_and_the_table_renderer_the_rest() {
    let mut app = start::<ColumnRendererOverTable>();
    for text in [
        "Own AAPL",
        "Table 231.5",
        "Table 1.2",
        "Own MSFT",
        "Table -0.4",
    ] {
        app.wait_for(text).unwrap();
    }
}

#[test]
fn columns_without_a_renderer_show_native_text() {
    let mut app = start::<SelectiveColumnSlots>();
    app.wait_for("value0").unwrap();
    assert!(!app.screen().matches("Rendered c0 value0").unwrap());
}

/// A table showing column `a` whose cells the app draws from its own rows:
/// the note of the row, a field no column shows. `id:swap` changes the notes
/// alone.
#[component]
fn NotesByRow() -> impl IntoElement {
    let notes = signal(vec!["x0", "x1"]);
    let rows = move || {
        DataTableRows::new(2)
            .texts("a", ["1", "2"])
            .texts("note", notes.get())
    };
    view()
        .child(
            view()
                .test_id("swap")
                .h(px(20.0))
                .on_press(move || notes.set(vec!["y0", "y1"]))
                .child(text("Swap")),
        )
        .child(
            data_table()
                .h(px(120.0))
                .columns(vec![column("a")])
                .data(rows)
                .render_cell(move |cell: &DataTableCell| {
                    text(notes.with_untracked(|n| format!("Note {}", n[cell.row as usize])))
                }),
        )
}

#[test]
fn new_rows_draw_the_cells_again_when_their_text_stays() {
    let mut app = start::<NotesByRow>();
    app.wait_for("text:Note x0").unwrap();
    app.press("id:swap").unwrap();
    app.wait_for("text:Note y0").unwrap();
    app.wait_for("text:Note y1").unwrap();
    assert!(
        !app.screen().texts().iter().any(|t| t.starts_with("Note x")),
        "{:?}",
        app.screen().texts()
    );
}

/// The table of [`Quotes`] beside a lone resize handle (`id:lone` inside),
/// in a terminal.
#[component]
fn Handles() -> impl IntoElement {
    view().child(quotes()).child(
        view()
            .relative()
            .h(px(40.0))
            .child(resize_handle().child(view().test_id("lone").w(px(1.0)))),
    )
}

#[test]
fn a_terminals_column_handles_are_no_stops_of_tab() {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Linux,
            idiom: Idiom::Terminal,
            ..Environment::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<Handles>())
    };
    let mut app = Headless::start(config).unwrap();
    // Each view's parent, test id and `focusable`.
    #[derive(Default)]
    struct Seen {
        parents: HashMap<NodeId, NodeId>,
        ids: HashMap<String, NodeId>,
        focusable: HashMap<NodeId, Option<bool>>,
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Insert { parent, child, .. } => {
                    seen.parents.insert(*child, *parent);
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(t) = props.test_id.as_deref() {
                        seen.ids.insert(t.to_owned(), *id);
                    }
                    seen.focusable.insert(*id, props.focusable);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for("AAPL").unwrap();
    let seen = seen.lock().unwrap();
    // The band a handle's indicator is in.
    let band = |id: &str| {
        let child = seen.ids[id];
        seen.focusable[&seen.parents[&child]]
    };
    assert_eq!(band("lone"), Some(true), "a lone handle is a stop of Tab");
    for key in ["symbol", "last", "change", "open"] {
        assert_eq!(
            band(&format!("resize:{key}")),
            Some(false),
            "the {key} column's handle is the pointer's"
        );
    }
}

/// Two quote tables in a terminal, every column sortable: the first sorted
/// by symbol ascending, the second by its last price descending.
#[component]
fn Sorted() -> impl IntoElement {
    let table = |key: &str, direction| {
        let mut sort = DataTableSort::default();
        sort.key = key.to_owned().into();
        sort.direction = direction;
        let rows = DataTableRows::new(1)
            .texts("symbol", ["AAPL"])
            .numbers("last", [231.5]);
        let sortable = |key: &str| {
            let mut c = column(key);
            c.sortable = true;
            c
        };
        data_table()
            .h(px(64.0))
            .columns(vec![sortable("symbol"), sortable("last")])
            .data(rows)
            .sort(Some(sort))
    };
    view()
        .child(table("symbol", DataTableSortDirection::Ascending))
        .child(table("last", DataTableSortDirection::Descending))
}

#[test]
fn a_terminals_titles_show_their_sort_in_one_glyph_and_no_lines_between() {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Linux,
            idiom: Idiom::Terminal,
            cell: Some(Size::new(px(8.0), px(16.0))),
            ..Environment::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<Sorted>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("AAPL").unwrap();
    // A sorted title's direction is one glyph, an unsorted one's a faint
    // pair's: no chevrons, no arrows of two Cells.
    for glyph in ["▲", "▼", "↕"] {
        assert!(app.shows(glyph), "a title shows {glyph}");
    }
    for gone in ["↑", "↓"] {
        assert!(!app.shows(gone), "no title shows {gone}");
    }
    // The columns' handles draw no line until the pointer is on them: the
    // titles stand apart by their spaces.
    assert!(
        !app.screen().texts().iter().any(|t| t.contains('│')),
        "no column line between the titles"
    );
}

#[component]
fn CopyRange() -> impl IntoElement {
    let table = component_ref::<nsh_base::DataTable>();
    let mut last = column("last");
    last.fixed = nsh_base::data_table::ColumnFixed::Right;
    let mut hidden = column("hidden");
    hidden.hidden = true;
    let mut middle = column("middle");
    middle.selectable = Some(false);
    let rows = DataTableRows::new(100_001)
        .texts(
            "first",
            ["A3", "A4", "A5"]
                .into_iter()
                .chain(std::iter::repeat_n("", 99_995))
                .chain(["last copied", "after limit"]),
        )
        .texts("middle", ["line\nbreak", "tab\tcell", "quoted \"value\""])
        .numbers("last", (1..=100_001).map(f64::from));
    view()
        .child(
            data_table()
                .component_ref(&table)
                .h(px(68.0))
                .cell_selectable(true)
                .row_count(100_004u32)
                .data_start(3)
                .columns(vec![
                    column("outside"),
                    column("first"),
                    last,
                    hidden,
                    middle,
                ])
                .data(rows),
        )
        .child(
            view()
                .test_id("select-range")
                .h(px(20.0))
                .on_press(move || {
                    let api = table.api::<DataTableApi>().unwrap();
                    let mut selected = DataTableSelection::default();
                    selected.range = Some(DataTableCellRange::new(
                        DataTableCellPosition::new(5, 2),
                        DataTableCellPosition::new(2, 1),
                    ));
                    api.select(Some(selected));
                    api.focus();
                }),
        )
        .child(view().test_id("copy-range").h(px(20.0)).on_press(move || {
            table.api::<DataTableApi>().unwrap().copy();
        }))
        .child(
            view()
                .test_id("copy-large-range")
                .h(px(20.0))
                .on_press(move || {
                    let api = table.api::<DataTableApi>().unwrap();
                    let mut selected = DataTableSelection::default();
                    selected.range = Some(DataTableCellRange::new(
                        DataTableCellPosition::new(100_003, 2),
                        DataTableCellPosition::new(2, 1),
                    ));
                    api.select(Some(selected));
                    api.copy();
                }),
        )
}

#[test]
fn copy_uses_the_whole_range_in_display_order() {
    let mut app = start::<CopyRange>();
    app.press("id:select-range").unwrap();
    app.wait_for("A5").unwrap();
    assert!(!app.shows("A3"));
    let expected =
        Some("\t\t\nA3\t\"line\nbreak\"\t1\nA4\t\"tab\tcell\"\t2\nA5\t\"quoted \"\"value\"\"\"\t3");
    app.press_key("mod+c").unwrap();
    assert_eq!(app.screen().clipboard(), expected);
    app.set_clipboard(None);
    app.press("id:copy-range").unwrap();
    assert_eq!(app.screen().clipboard(), expected);
}

#[test]
fn copying_a_range_over_the_row_limit_keeps_every_selected_column() {
    let mut app = start::<CopyRange>();
    app.set_clipboard(Some("previous text".to_owned()));
    app.press("id:copy-large-range").unwrap();

    let screen = app.screen();
    let text = screen.clipboard().unwrap();
    assert!(text.starts_with("\t\t\nA3\t\"line\nbreak\"\t1\n"));
    assert!(text.ends_with("\t\t99998\nlast copied\t\t99999"));
    // There are 99,999 row separators and one newline inside a quoted cell.
    assert_eq!(text.matches('\n').count(), 100_000);
}

#[component]
fn CopyWindow() -> impl IntoElement {
    let table = component_ref::<nsh_base::DataTable>();
    for (key, row, column) in [
        ("f5", Some(1), None),
        ("f6", Some(2), None),
        ("f7", Some(4), None),
        ("f8", None, Some(2)),
    ] {
        on_key(key, move |_| {
            let api = table.api::<DataTableApi>().unwrap();
            let mut selection = DataTableSelection::default();
            selection.row = row;
            selection.column = column;
            api.select(Some(selection));
            api.copy();
        });
    }
    let mut last = column("last");
    last.fixed = nsh_base::data_table::ColumnFixed::Right;
    let mut hidden = column("hidden");
    hidden.hidden = true;
    data_table()
        .component_ref(&table)
        .h(px(120.0))
        .row_selectable(true)
        .column_selectable(true)
        .columns(vec![last, hidden, column("first")])
        .row_count(100_001u32)
        .data_start(2)
        .data(
            DataTableRows::new(2)
                .texts("first", ["a\t\"b\"\r\nc", "d"])
                .texts("hidden", ["skip", "skip"])
                .numbers("last", [1.0, 2.0]),
        )
}

#[test]
fn copying_rows_and_columns_keeps_raw_fields_and_gaps_outside_the_window() {
    let mut app = start::<CopyWindow>();
    for (key, expected) in [("f5", "\t"), ("f6", "a\t\"b\"\r\nc\t1"), ("f7", "\t")] {
        app.set_clipboard(None);
        app.press_key(key).unwrap();
        assert_eq!(app.screen().clipboard(), Some(expected));
    }
    app.press_key("f8").unwrap();
    let screen = app.screen();
    let copied = screen.clipboard().unwrap();
    let tail = copied.strip_prefix("\n\na\t\"b\"\r\nc\nd").unwrap();
    assert_eq!(tail.len(), 100_000 - 4);
    assert!(tail.bytes().all(|b| b == b'\n'));
}

/// Cells and ranges select; column `a` is fixed to the right, so the
/// columns show as `b`, `c`, `a`. The selection is written under the table.
#[component]
fn KeyRange() -> impl IntoElement {
    let chosen = signal(String::from("none"));
    let mut a = column("a");
    a.fixed = nsh_base::data_table::ColumnFixed::Right;
    view()
        .child(
            data_table()
                .h(px(160.0))
                .cell_selectable(true)
                .cell_range_selectable(true)
                .columns(vec![a, column("b"), column("c")])
                .data(
                    DataTableRows::new(3)
                        .texts("a", ["a0", "a1", "a2"])
                        .texts("b", ["b0", "b1", "b2"])
                        .texts("c", ["c0", "c1", "c2"]),
                )
                .on_selection_change(move |s: &Option<DataTableSelection>| {
                    chosen.set(match s {
                        Some(DataTableSelection { range: Some(r), .. }) => format!(
                            "range {},{} to {},{}",
                            r.start.row, r.start.column, r.end.row, r.end.column
                        ),
                        Some(s) => format!("cell {:?},{:?}", s.row, s.column),
                        None => "none".into(),
                    });
                }),
        )
        .child(text(move || format!("Chosen {}", chosen.get())))
}

#[test]
fn shift_and_the_arrows_grow_and_shrink_a_range_in_display_order() {
    let mut app = start::<KeyRange>();
    app.press("text:b0").unwrap();
    app.wait_for("Chosen cell Some(0),Some(1)").unwrap();
    app.press_key("shift+down").unwrap();
    app.wait_for("Chosen range 0,1 to 1,1").unwrap();
    // Right of `b` is `c`, then `a`, fixed to the right.
    app.press_key("shift+right").unwrap();
    app.wait_for("Chosen range 0,1 to 1,2").unwrap();
    app.press_key("shift+right").unwrap();
    app.wait_for("Chosen range 0,1 to 1,0").unwrap();
    // The last column: the end stays.
    app.press_key("shift+right").unwrap();
    app.wait_for("Chosen range 0,1 to 1,0").unwrap();
    app.press_key("mod+c").unwrap();
    assert_eq!(app.screen().clipboard(), Some("b0\tc0\ta0\nb1\tc1\ta1"));
    // Back to the start, the range is the cell again.
    app.press_key("shift+up").unwrap();
    app.press_key("shift+left").unwrap();
    app.wait_for("Chosen range 0,1 to 0,2").unwrap();
    app.press_key("shift+left").unwrap();
    app.wait_for("Chosen cell Some(0),Some(1)").unwrap();
    // Shift+End and Shift+Home move the end along the row.
    app.press_key("shift+end").unwrap();
    app.wait_for("Chosen range 0,1 to 0,0").unwrap();
    app.press_key("shift+home").unwrap();
    app.wait_for("Chosen cell Some(0),Some(1)").unwrap();
}

#[test]
fn a_range_made_up_and_left_copies_from_its_top_left_cell() {
    let mut app = start::<KeyRange>();
    app.press("text:c2").unwrap();
    app.wait_for("Chosen cell Some(2),Some(2)").unwrap();
    app.press_key("shift+up").unwrap();
    app.press_key("shift+left").unwrap();
    app.wait_for("Chosen range 2,2 to 1,1").unwrap();
    app.press_key("mod+c").unwrap();
    assert_eq!(app.screen().clipboard(), Some("b1\tc1\nb2\tc2"));
    // A plain arrow leaves the range for the cell next to its active one.
    app.press_key("up").unwrap();
    app.wait_for("Chosen cell Some(1),Some(2)").unwrap();
}

/// A row-selectable table over a field the app's own keys reach once the
/// table lets go of them.
#[component]
fn PressOutside() -> impl IntoElement {
    view()
        .child(
            data_table()
                .h(px(120.0))
                .row_selectable(true)
                .columns(vec![column("symbol"), column("last")])
                .data(
                    DataTableRows::new(2)
                        .texts("symbol", ["AAPL", "MSFT"])
                        .texts("last", ["231.5", "412.0"]),
                ),
        )
        .child(
            view()
                .focusable(true)
                .on_press(|| {})
                .child(text("Outside")),
        )
}

#[test]
fn a_press_outside_takes_the_copy_shortcut_from_the_table() {
    let mut app = start::<PressOutside>();
    // A press on a row takes the platform focus, so the copy shortcut is
    // the table's.
    app.press("text:AAPL").unwrap();
    app.press_key("mod+c").unwrap();
    assert_eq!(app.screen().clipboard(), Some("AAPL\t231.5"));
    // A press elsewhere blurs the table: the shortcut is no longer its
    // (#6664).
    app.set_clipboard(None);
    app.press("text:Outside").unwrap();
    app.press_key("mod+c").unwrap();
    assert_eq!(app.screen().clipboard(), None);
}

/// A row-selectable table in a pane that F1 hides.
#[component]
fn HidingTable() -> impl IntoElement {
    let hidden = signal(false);
    on_key("f1", move |_| hidden.set(true));
    view()
        .style_when(move || hidden.get(), |s| s.invisible())
        .child(
            data_table()
                .h(px(120.0))
                .row_selectable(true)
                .columns(vec![column("symbol")])
                .data(DataTableRows::new(2).texts("symbol", ["AAPL", "MSFT"])),
        )
}

#[test]
fn hiding_the_table_takes_its_keys_from_it() {
    let viewport = Size::new(px(600.0), px(300.0));
    let mut app = Headless::start(EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<HidingTable>())
    })
    .unwrap();
    app.first_render().unwrap();
    app.press("text:AAPL").unwrap();
    app.press_key("mod+c").unwrap();
    assert_eq!(app.screen().clipboard(), Some("AAPL"));
    app.set_clipboard(None);
    app.press_key("f1").unwrap();
    app.press_key("down").unwrap();
    app.press_key("mod+c").unwrap();
    assert_eq!(app.screen().clipboard(), None);
}

/// [`Quotes`] whose cells are chosen, the chosen cell and where the focus
/// is written under it, then a view Tab stops at.
#[component]
fn TabOut() -> impl IntoElement {
    let rows = DataTableRows::new(2)
        .texts("symbol", ["AAPL", "MSFT"])
        .numbers("last", [231.5, 412.0]);
    let chosen = signal(String::from("none"));
    let next = signal(false);
    view()
        .child(
            data_table()
                .h(px(120.0))
                .cell_selectable(true)
                .columns(vec![column("symbol"), column("last")])
                .data(rows)
                .on_selection_change(move |s: &Option<nsh_base::DataTableSelection>| {
                    if let Some(s) = s {
                        chosen.set(format!("{:?}:{:?}", s.row, s.column));
                    }
                }),
        )
        .child(
            view()
                .focusable(true)
                .on_press(|| {})
                .on_focus(move || next.set(true))
                .child(text("Next")),
        )
        .child(text(move || {
            format!("Chosen {} next {}", chosen.get(), next.get())
        }))
}

fn tab_out_on(idiom: Idiom) -> Headless {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Linux,
            idiom,
            ..Environment::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<TabOut>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    // A press on a cell chooses it and gives the table the keyboard.
    app.press("text:AAPL").unwrap();
    app.wait_for("Chosen Some(0):Some(0) next false").unwrap();
    app
}

#[test]
fn a_terminals_tab_moves_between_cells_and_escape_lets_it_leave() {
    let mut app = tab_out_on(Idiom::Terminal);
    // The arrows and Tab move the chosen cell, as on the desktops.
    app.press_key("right").unwrap();
    app.wait_for("Chosen Some(0):Some(1) next false").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("Chosen Some(0):Some(0) next false").unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(0):Some(1) next false").unwrap();
    // Escape clears the selection, then gives up the keyboard and the
    // focus. Were the focus still on the table, Shift+Tab would choose its
    // last cell; it goes back from nothing, around to the last stop.
    app.press_key("escape").unwrap();
    app.press_key("escape").unwrap();
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(0):Some(1) next true").unwrap();
}

#[test]
fn a_desktops_tab_moves_the_chosen_cell_to_the_next_column() {
    let mut app = tab_out_on(Idiom::Desktop);
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(0):Some(1) next false").unwrap();
}

#[test]
fn tab_goes_on_to_the_next_row_and_leaves_after_the_last_cell() {
    let mut app = tab_out_on(Idiom::Terminal);
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(0):Some(1) next false").unwrap();
    // At a row's end Tab goes on to the next row's first cell.
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(0) next false").unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(1) next false").unwrap();
    // Past the last cell it is not a move: the focus leaves the table.
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(1) next true").unwrap();
}

#[test]
fn shift_tab_leaves_before_the_first_cell() {
    let mut app = tab_out_on(Idiom::Terminal);
    app.press_key("right").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("Chosen Some(1):Some(1) next false").unwrap();
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(1):Some(0) next false").unwrap();
    // At a row's start Shift+Tab goes back to the previous row's last cell.
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(0):Some(1) next false").unwrap();
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(0):Some(0) next false").unwrap();
    // Before the first cell the focus leaves the table (backwards, around
    // to the last stop).
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(0):Some(0) next true").unwrap();
}

/// A cell-selectable table whose rows and columns change via keys while it
/// keeps keyboard focus, followed by a focusable stop Tab leaves to.
#[component]
fn DynamicTabEdges() -> impl IntoElement {
    let row_count = signal(2_usize);
    let col_mode = signal(0_u8);
    let chosen = signal(String::from("none"));
    let selection_changes = signal(0_u32);
    let next = signal(0_u32);
    // Keys mutate rows and columns without moving keyboard focus off the table.
    on_key("f5", move |_| row_count.set(3));
    on_key("f6", move |_| row_count.set(2));
    on_key("f7", move |_| col_mode.set(1));
    on_key("f8", move |_| col_mode.set(2));
    on_key("f9", move |_| col_mode.set(3));
    on_key("f10", move |_| col_mode.set(0));
    let columns = move || {
        let mut id = column("id");
        id.hidden = col_mode.get() != 3;
        match col_mode.get() {
            1 => vec![id, column("symbol"), column("last"), column("change")],
            2 => {
                let mut change = column("change");
                change.selectable = Some(false);
                vec![id, column("symbol"), column("last"), change]
            }
            _ => vec![id, column("symbol"), column("last")],
        }
    };
    let rows = move || {
        DataTableRows::new(row_count.get())
            .texts("id", ["1", "2", "3"])
            .texts("symbol", ["AAPL", "MSFT", "NVDA"])
            .numbers("last", [231.5, 412.0, 140.0])
            .numbers("change", [1.2, -0.4, 3.5])
    };
    view()
        .child(
            data_table()
                .h(px(160.0))
                .cell_selectable(true)
                .columns(columns)
                .data(rows)
                .on_selection_change(move |s: &Option<DataTableSelection>| {
                    selection_changes.update(|n| *n += 1);
                    chosen.set(match s {
                        Some(s) => format!("{:?}:{:?}", s.row, s.column),
                        None => String::from("none"),
                    });
                }),
        )
        .child(
            view()
                .focusable(true)
                .on_press(|| {})
                .on_focus(move || next.update(|n| *n += 1))
                .child(text("Next")),
        )
        .child(text(move || {
            format!(
                "Chosen {}#{} rows {} cols {} next {}",
                chosen.get(),
                selection_changes.get(),
                row_count.get(),
                col_mode.get(),
                next.get(),
            )
        }))
}

#[test]
fn tab_edges_recompute_when_rows_or_columns_change() {
    let mut app = on(
        EngineConfig::new(nsh_testing::windowed_root::<DynamicTabEdges>()),
        Idiom::Terminal,
    );
    // Column definitions are [id (hidden), symbol, last], so `symbol` is col 1
    // and `last` is col 2.
    app.press("text:AAPL").unwrap();
    app.wait_for("Chosen Some(0):Some(1)#1 rows 2 cols 0 next 0")
        .unwrap();
    // Move to the last cell (1, 2) so `tab_end` is true (Tab unbound).
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#4 rows 2 cols 0 next 0")
        .unwrap();

    // Growing rows while staying on (1, 2) re-binds Tab to reach the new row.
    app.press_key("f5").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#4 rows 3 cols 0 next 0")
        .unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(2):Some(1)#5 rows 3 cols 0 next 0")
        .unwrap();

    // Stepping back to (1, 2) then shrinking rows makes it the last cell again,
    // so Tab must unbind and move focus out instead of trapping it.
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#6 rows 3 cols 0 next 0")
        .unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#6 rows 2 cols 0 next 0")
        .unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#6 rows 2 cols 0 next 1")
        .unwrap();

    // Re-focus at the last cell (1, 2), then append a selectable column (col 3):
    // Tab advances into the new column instead of leaving the table.
    app.press("text:MSFT").unwrap();
    app.wait_for("Chosen Some(1):Some(1)#7 rows 2 cols 0 next 1")
        .unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#8 rows 2 cols 0 next 1")
        .unwrap();
    app.press_key("f7").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#8 rows 2 cols 1 next 1")
        .unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(3)#9 rows 2 cols 1 next 1")
        .unwrap();

    // Step back to (1, 2) and make the trailing column non-selectable: (1, 2)
    // is the last selectable cell again, so Tab exits the table.
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#10 rows 2 cols 1 next 1")
        .unwrap();
    app.press_key("f8").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#10 rows 2 cols 2 next 1")
        .unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#10 rows 2 cols 2 next 2")
        .unwrap();

    // Restore 2 visible columns and focus the first visible cell (0, 1)
    // (`tab_start` true), then unhide the leading column `id` (col 0):
    // Shift+Tab enters `id` instead of leaving the table.
    app.press_key("f10").unwrap();
    app.wait_for("Chosen Some(1):Some(2)#10 rows 2 cols 0 next 2")
        .unwrap();
    app.press("text:AAPL").unwrap();
    app.wait_for("Chosen Some(0):Some(1)#11 rows 2 cols 0 next 2")
        .unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Chosen Some(0):Some(1)#11 rows 2 cols 3 next 2")
        .unwrap();
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(0):Some(0)#12 rows 2 cols 3 next 2")
        .unwrap();

    // Move to the second visible column (`symbol`, col 1, `tab_start` false)
    // and hide the leading column `id` again: `symbol` is first again, so
    // Shift+Tab unbinds and exits the table.
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(0):Some(1)#13 rows 2 cols 3 next 2")
        .unwrap();
    app.press_key("f10").unwrap();
    app.wait_for("Chosen Some(0):Some(1)#13 rows 2 cols 0 next 2")
        .unwrap();
    app.press_key("shift+tab").unwrap();
    app.wait_for("Chosen Some(0):Some(1)#13 rows 2 cols 0 next 3")
        .unwrap();
}

/// A table whose explicit `rowCount` grows and shrinks to empty via keys while
/// it keeps keyboard focus, followed by a focusable stop Tab leaves to.
#[component]
fn DynamicRowCountTabEdges() -> impl IntoElement {
    let total = signal(2_u32);
    let chosen = signal(String::from("none"));
    let next = signal(0_u32);
    on_key("f5", move |_| total.set(3));
    on_key("f6", move |_| total.set(0));
    let rows = DataTableRows::new(3)
        .texts("symbol", ["AAPL", "MSFT", "NVDA"])
        .numbers("last", [231.5, 412.0, 140.0]);
    view()
        .child(
            data_table()
                .h(px(160.0))
                .cell_selectable(true)
                .row_count(move || Some(total.get()))
                .columns(vec![column("symbol"), column("last")])
                .data(rows)
                .on_selection_change(move |s: &Option<DataTableSelection>| {
                    chosen.set(match s {
                        Some(s) => format!("{:?}:{:?}", s.row, s.column),
                        None => String::from("none"),
                    });
                }),
        )
        .child(
            view()
                .focusable(true)
                .on_press(|| {})
                .on_focus(move || next.update(|n| *n += 1))
                .child(text("Next")),
        )
        .child(text(move || {
            format!(
                "Chosen {} total {} next {}",
                chosen.get(),
                total.get(),
                next.get(),
            )
        }))
}

#[test]
fn tab_edges_recompute_when_row_count_prop_changes() {
    let mut app = on(
        EngineConfig::new(nsh_testing::windowed_root::<DynamicRowCountTabEdges>()),
        Idiom::Terminal,
    );
    app.press("text:AAPL").unwrap();
    app.wait_for("Chosen Some(0):Some(0) total 2 next 0")
        .unwrap();
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(1):Some(1) total 2 next 0")
        .unwrap();

    // Growing `rowCount` re-binds Tab so focus moves to the added row.
    app.press_key("f5").unwrap();
    app.wait_for("Chosen Some(1):Some(1) total 3 next 0")
        .unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(2):Some(0) total 3 next 0")
        .unwrap();

    // Shrinking `rowCount` to 0 clears the selection and unbinds Tab so focus
    // leaves the empty table.
    app.press_key("f6").unwrap();
    app.wait_for("Chosen Some(2):Some(0) total 0 next 0")
        .unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("Chosen Some(2):Some(0) total 0 next 1")
        .unwrap();
}

/// [`Quotes`] whose rows activate on Enter / Return: the activated row is
/// written under the table.
#[component]
fn Activate() -> impl IntoElement {
    let rows = DataTableRows::new(2)
        .texts("symbol", ["AAPL", "MSFT"])
        .numbers("last", [231.5, 412.0]);
    let activated = signal(String::from("none"));
    view()
        .child(
            data_table()
                .h(px(120.0))
                .cell_selectable(true)
                .columns(vec![column("symbol"), column("last")])
                .data(rows)
                .on_row_activate(move |row: &u32| activated.set(row.to_string())),
        )
        .child(text(move || format!("Activated {}", activated.get())))
}

#[test]
fn enter_activates_the_focused_row() {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Linux,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<Activate>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    // A press on a cell chooses it and gives the table the keyboard.
    app.press("text:AAPL").unwrap();
    // Enter / Return activates the row under the selection.
    app.press_key("enter").unwrap();
    app.wait_for("Activated 0").unwrap();
    // An arrow moves the selection; Enter activates the row it moved to.
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("Activated 1").unwrap();
}

#[component]
fn ResizedTable() -> impl IntoElement {
    let total = signal(2_000_000_u32);
    on_key("f5", move |_| total.set(3_000_000));
    on_key("f6", move |_| total.set(500));
    view()
        .child(
            data_table()
                .test_id("table")
                .h(px(240.0))
                .row_height(px(28.0))
                .row_count(move || Some(total.get()))
                .columns(vec![column("name")])
                .data(DataTableRows::new(128).texts("name", (0..128).map(|i| i.to_string())))
                .render_cell(|cell: &DataTableCell| {
                    view().test_id(&format!("row-{}", cell.row)).size_full()
                }),
        )
        .child(text(move || format!("Rows {}", total.get())))
}

#[test]
fn desktop_keeps_a_partial_row_when_the_row_count_changes() {
    let mut app = on(
        EngineConfig::new(nsh_testing::windowed_root::<ResizedTable>()),
        Idiom::Desktop,
    );
    app.scroll("id:table", px(71.0)).unwrap();
    let y = |app: &Headless| {
        app.screen()
            .layout("id:row-50")
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .y
    };
    let before = y(&app);
    for (key, total) in [("f5", 3_000_000), ("f6", 500)] {
        app.press_key(key).unwrap();
        app.wait_for(&format!("Rows {total}")).unwrap();
        assert_eq!(y(&app), before);
    }
}

/// A huge table whose visible row is reported without loading row data.
#[component]
fn HugeWebTable() -> impl IntoElement {
    let table = component_ref::<nsh_base::DataTable>();
    on_key("f5", move |_| {
        let api = table.api::<DataTableApi>().unwrap();
        let before = api.scroll_offset();
        api.scroll_to_offset(point(px(f32::NAN), px(500.0)), None);
        assert_eq!(api.scroll_offset(), before);
        api.scroll_to_offset(point(px(0.0), px(f32::INFINITY)), None);
        assert_eq!(api.scroll_offset(), before);
    });
    let offset = signal(px(0.0));
    let first = signal(0);
    view()
        .child(
            data_table()
                .component_ref(&table)
                .h(px(706.0))
                .row_height(px(34.0))
                .header_height(px(34.0))
                .row_count(Some(2_000_000))
                .columns(vec![column("name")])
                .on_scroll(move |event: &nsh_base::DataTableEvent| {
                    let nsh_base::DataTableEvent::Scroll(at, content, size) = event else {
                        return;
                    };
                    assert_eq!(content.height, px(68_000_000.0));
                    assert_eq!(size.height, px(672.0));
                    offset.set(at.y);
                })
                .on_visible_rows_change(move |range: &nsh_base::DataTableRange| {
                    first.set(range.start);
                }),
        )
        .child(text(move || format!("First row {}", first.get())))
        .child(text(move || {
            format!("Offset {}", f64::from(offset.get().0))
        }))
}

#[test]
fn web_desktop_wheel_offsets_are_not_amplified_by_the_table_extent() {
    let viewport = Size::new(px(1000.0), px(750.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            os: Os::Web,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<HugeWebTable>())
    };
    let mut app = Headless::start(config).unwrap();
    let vertical = Arc::new(Mutex::new(None));
    let found = vertical.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ScrollConfig {
                id,
                horizontal: false,
                ..
            } = item
            {
                found.lock().unwrap().get_or_insert(*id);
            }
        }
    });
    app.first_render().unwrap();
    let id = vertical
        .lock()
        .unwrap()
        .expect("the table's vertical hit layer");
    // The engine runs on a thread of its own here: the bar that follows a
    // scroll could report after the next one, and take the table back. In a
    // browser the engine handles each report as it is read.
    let settle = |app: &mut Headless| assert!(app.settle(), "the scroll is handled");
    // Wheel input has no drag-start event. Forty CSS pixels must show row
    // 1, regardless of the table's 68-million-pixel logical extent.
    app.engine()
        .control()
        .scroll(id, point(px(0.0), px(40.0)), 0);
    app.wait_for("First row 1").unwrap();
    settle(&mut app);
    // A quarter-pixel tail accumulates until the next row, without a
    // scaled jump to row 26 (the old desktop proportional mapping).
    app.engine()
        .control()
        .scroll(id, point(px(0.0), px(67.75)), 0);
    app.wait_for("Offset 67.75").unwrap();
    settle(&mut app);
    // An invalid coordinate rejects the whole request, leaving the anchor intact.
    app.press_key("f5").unwrap();
    app.wait_for("Offset 67.75").unwrap();
    app.wait_for("First row 1").unwrap();
    settle(&mut app);
    app.engine()
        .control()
        .scroll(id, point(px(0.0), px(68.0)), 0);
    app.wait_for("First row 2").unwrap();
    settle(&mut app);

    let control = app.engine().control();
    control.dispatch_event(
        id,
        nsh_core::EventKind::ScrollDragStart,
        nsh_core::EventPayload::Scroll(point(px(0.0), px(68.0))),
    );
    let bottom = point(px(0.0), px(3_000_000.0 - 672.0));
    control.scroll(id, bottom, 0);
    app.wait_for("First row 1999980").unwrap();
    app.wait_for("Offset 67999328").unwrap();
    settle(&mut app);
    control.dispatch_event(
        id,
        nsh_core::EventKind::ScrollDragEnd,
        nsh_core::EventPayload::Scroll(bottom),
    );
    app.wait_for("First row 1999980").unwrap();
    settle(&mut app);
    // Releasing the bar preserves the last row, then local input starts
    // there. No programmatic recenter is needed at either endpoint.
    control.scroll(id, point(px(0.0), bottom.y - px(34.0)), 0);
    app.wait_for("First row 1999979").unwrap();
    settle(&mut app);
    control.dispatch_event(
        id,
        nsh_core::EventKind::ScrollDragStart,
        nsh_core::EventPayload::Scroll(point(px(0.0), bottom.y - px(34.0))),
    );
    control.scroll(id, Point::default(), 0);
    app.wait_for("First row 0").unwrap();
    settle(&mut app);
    control.dispatch_event(
        id,
        nsh_core::EventKind::ScrollDragEnd,
        nsh_core::EventPayload::Scroll(Point::default()),
    );
    control.scroll(id, point(px(0.0), px(34.0)), 0);
    app.wait_for("First row 1").unwrap();
}

#[test]
fn touch_reverse_scroll_after_settling_near_top_stays_one_to_one() {
    let viewport = Size::new(px(390.0), px(844.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            os: Os::Android,
            idiom: Idiom::Phone,
            window: viewport,
            pixel_ratio: 3.0,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<HugeWebTable>())
    };
    let mut app = Headless::start(config).unwrap();
    #[derive(Default)]
    struct Seen {
        vertical: Option<NodeId>,
        scroll_to: Vec<Points>,
    }
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ScrollConfig {
                    id,
                    horizontal: false,
                    ..
                } => seen.vertical = Some(*id),
                MountItem::Command {
                    id,
                    command: Command::ScrollTo { y, .. },
                } if Some(*id) == seen.vertical => seen.scroll_to.push(*y),
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    let id = seen
        .lock()
        .unwrap()
        .vertical
        .expect("the table's vertical hit layer");

    let control = app.engine().control();
    // Scroll down 50 rows (50 * 34 = 1700pt) and let the gesture settle.
    let down = point(px(0.0), px(1700.0));
    control.scroll(id, down, 0);
    app.wait_for("First row 50").unwrap();
    seen.lock().unwrap().scroll_to.clear();
    control.dispatch_event(
        id,
        nsh_core::EventKind::ScrollEnd,
        nsh_core::EventPayload::Scroll(down),
    );
    assert!(app.settle(), "the scroll-end event is processed");
    app.wait_for("First row 50").unwrap();

    // Follow the native offset chosen at rest. The old mapping recenters
    // to 75pt, so a fixed 1496pt would scroll forward instead of reversing.
    let scroll_to = std::mem::take(&mut seen.lock().unwrap().scroll_to);
    let at_rest = scroll_to.last().copied().unwrap_or(down.y);
    // Reversing 68pt (2 rows) must show row 48; the old compressed top
    // interval accelerates across the content and lands on row 9 instead.
    let up = point(px(0.0), at_rest - px(68.0));
    control.scroll(id, up, 0);
    app.wait_for("First row 48").unwrap();
    assert!(
        scroll_to.is_empty(),
        "a rest within the edge reserve keeps its native offset: {scroll_to:?}"
    );
}

#[test]
fn web_scaled_scrollbar_does_not_follow_the_hit_layers_recenter() {
    let viewport = Size::new(px(1000.0), px(750.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            os: Os::Web,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<HugeWebTable>())
    };
    let mut app = Headless::start(config).unwrap();
    let vertical = Arc::new(Mutex::new(Vec::new()));
    let commands = Arc::new(Mutex::new(HashMap::new()));
    let (v, c) = (vertical.clone(), commands.clone());
    app.observe(move |_, batch| {
        for item in &batch.items {
            match item {
                MountItem::ScrollConfig {
                    id,
                    horizontal: false,
                    ..
                } => v.lock().unwrap().push(*id),
                MountItem::Command {
                    id,
                    command: Command::ScrollTo { y, .. },
                } => {
                    c.lock().unwrap().insert(*id, *y);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    let ids = vertical.lock().unwrap().clone();
    assert_eq!(
        ids.len(),
        2,
        "a hit layer and an independent proportional bar"
    );
    let (hit, bar) = (ids[0], ids[1]);
    let control = app.engine().control();
    let down = point(px(0.0), px(170_000.0));
    control.scroll(hit, down, 0);
    app.wait_for("First row 5000").unwrap();
    let before = commands.lock().unwrap()[&bar];
    control.dispatch_event(
        hit,
        nsh_core::EventKind::ScrollEnd,
        nsh_core::EventPayload::Scroll(down),
    );
    app.settle();
    app.wait_for("First row 5000").unwrap();
    assert_eq!(
        commands.lock().unwrap()[&bar],
        before,
        "settling must leave the visible thumb in place"
    );
    let rest = commands.lock().unwrap()[&hit];
    assert_ne!(rest, down.y, "the invisible hit layer still recenters");
    control.scroll(hit, point(px(0.0), rest - px(68.0)), 0);
    app.wait_for("First row 4998").unwrap();
    control.scroll(bar, point(px(0.0), px((3_000_000.0 - 672.0) / 2.0)), 0);
    app.wait_for("First row 999990").unwrap();
    control.scroll(bar, point(px(0.0), px(3_000_000.0 - 672.0)), 0);
    app.wait_for("First row 1999980").unwrap();
    control.scroll(bar, Point::default(), 0);
    app.wait_for("First row 0").unwrap();
}

#[component]
fn ToggleFixedEdge() -> impl IntoElement {
    let edge_on = signal(false);
    let mut fixed = column("id");
    fixed.fixed = nsh_base::data_table::ColumnFixed::Left;
    fixed.width = Some(px(80.0));
    let cols = vec![fixed, column("val")];
    let rows = DataTableRows::new(4)
        .texts("id", ["#0", "#1", "#2", "#3"])
        .numbers("val", [1.0, 2.0, 3.0, 4.0]);
    view()
        .size_full()
        .child(
            view()
                .on_press(move || edge_on.set(!edge_on.get()))
                .child(text("Toggle edge")),
        )
        .child(
            data_table()
                .columns(cols)
                .data(rows)
                .classes(move || {
                    let mut c = nsh_base::DataTableClasses::default();
                    if edge_on.get() {
                        c.fixed_edge = Some("bg-border".into());
                    }
                    c
                })
                .flex_1(),
        )
}

#[test]
fn unstyled_fixed_edge_mounts_no_separator_views_until_styled() {
    let mut app = start::<ToggleFixedEdge>();
    let without_edge = app.screen().layout_nodes().len();
    app.press("text:Toggle edge").unwrap();
    let with_edge = app.screen().layout_nodes().len();
    assert!(
        with_edge >= without_edge + 5,
        "expected body + row fixedEdge views when styled ({without_edge} -> {with_edge})"
    );
    app.press("text:Toggle edge").unwrap();
    assert_eq!(app.screen().layout_nodes().len(), without_edge);
}

#[component]
fn ShortFixedEdge() -> impl IntoElement {
    let rows = signal(3u32);
    let mut left = column("id");
    left.fixed = nsh_base::data_table::ColumnFixed::Left;
    left.width = Some(px(80.0));
    let mut right = column("act");
    right.fixed = nsh_base::data_table::ColumnFixed::Right;
    right.width = Some(px(60.0));
    let cols = vec![left, column("val"), right];
    let data = move || {
        let n = rows.get() as usize;
        let ids: Vec<String> = (0..n).map(|i| format!("#{i}")).collect();
        let vals: Vec<String> = (0..n).map(|i| format!("v{i}")).collect();
        let acts: Vec<String> = (0..n).map(|_| "edit".to_owned()).collect();
        DataTableRows::new(n)
            .texts("id", ids)
            .texts("val", vals)
            .texts("act", acts)
    };
    let mut classes = nsh_base::DataTableClasses::default();
    classes.fixed_edge = Some("bg-border".into());
    view()
        .size_full()
        .child(
            view()
                .on_press(move || rows.set(0))
                .child(text("Clear rows")),
        )
        .child(
            data_table()
                .test_id("short-fixed-edge")
                .h(px(300.0))
                .header_height(px(30.0))
                .row_height(px(30.0))
                .columns(cols)
                .data(data)
                .classes(classes),
        )
}

#[test]
fn fixed_edge_stops_at_the_last_row_and_has_zero_height_when_empty() {
    let mut app = start::<ShortFixedEdge>();
    let table_top = app
        .screen()
        .layout("id:short-fixed-edge")
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y
        .0;
    let body_top = table_top + 30.0;
    // 3 rows * 30pt = 90pt inside a 270pt body: every 1pt-wide separator node
    // must stay within the 90pt rows band, never spanning the empty 180pt below.
    let body_edges: Vec<f32> = app
        .screen()
        .layout_nodes()
        .iter()
        .filter(|n| {
            n.bounds.origin.y.0 >= body_top - 0.5
                && (n.bounds.size.width.0 - 1.0).abs() < 0.01
                && n.bounds.size.height.0 > 30.0
        })
        .map(|n| n.bounds.size.height.0)
        .collect();
    assert_eq!(
        body_edges.len(),
        2,
        "expected left and right body fixedEdge views, got {body_edges:?}"
    );
    for h in body_edges {
        assert!(
            (h - 90.0).abs() < 0.5,
            "expected body fixedEdge height 90pt (3 rows * 30pt), got {h}"
        );
    }

    app.press("text:Clear rows").unwrap();
    let remaining: Vec<f32> = app
        .screen()
        .layout_nodes()
        .iter()
        .filter(|n| {
            n.bounds.origin.y.0 >= body_top - 0.5
                && (n.bounds.size.width.0 - 1.0).abs() < 0.01
                && n.bounds.size.height.0 > 0.5
        })
        .map(|n| n.bounds.size.height.0)
        .collect();
    assert!(
        remaining.is_empty(),
        "expected no body fixedEdge views with positive height when table has 0 rows, got {remaining:?}"
    );
}

/// A table with wide columns and `rows` rows, in a 600-point window.
fn wide(rows: u32) -> nsh_base::DataTableElement {
    let mut columns = Vec::new();
    for key in ["a", "b", "c", "d"] {
        let mut c = column(key);
        c.width = Some(px(300.0));
        columns.push(c);
    }
    data_table()
        .h(px(200.0))
        .header_height(px(30.0))
        .row_height(px(30.0))
        .row_count(Some(rows))
        .columns(columns)
}

#[component]
fn WideEmpty() -> impl IntoElement {
    wide(0)
}

#[component]
fn WideShort() -> impl IntoElement {
    wide(2)
}

/// The height of the body's horizontal scroll view.
fn horizontal_body_height<C: Component<Props = ()>>() -> f32 {
    let config = EngineConfig {
        viewport: Size::new(px(600.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    };
    let mut app = Headless::start(config).unwrap();
    let horizontal = Arc::new(Mutex::new(Vec::new()));
    let found = horizontal.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ScrollConfig {
                id,
                horizontal: true,
                ..
            } = item
            {
                found.lock().unwrap().push(*id);
            }
        }
    });
    app.first_render().unwrap();
    let ids = horizontal.lock().unwrap().clone();
    let nodes = app.screen().layout_nodes();
    // The body's is the tallest: the desktops' bar is a strip at the foot.
    nodes
        .iter()
        .filter(|n| ids.contains(&n.id))
        .map(|n| n.bounds.size.height.0)
        .fold(0.0, f32::max)
}

/// The columns scroll from anywhere in the body, not only from over its
/// rows: an empty table's, and the room below a short table's last row.
#[test]
fn the_body_scrolls_its_columns_where_it_has_no_rows() {
    assert_eq!(horizontal_body_height::<WideEmpty>(), 170.0);
    assert_eq!(horizontal_body_height::<WideShort>(), 170.0);
}

/// An empty table of wide columns with the app's empty state, which fills
/// the body, and the first column in view below it.
#[component]
fn WideEmptyState() -> impl IntoElement {
    let first = signal(0);
    view()
        .child(
            wide(0)
                .empty(
                    view()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(text("No rows")),
                )
                .on_visible_columns_change(move |range: &nsh_base::DataTableRange| {
                    first.set(range.start);
                }),
        )
        .child(text(move || format!("First column {}", first.get())))
}

/// A wheel over the empty state scrolls the columns: the state lies over
/// the hit layer, and only what the app put in it takes the pointer.
#[test]
fn a_wheel_over_the_empty_state_scrolls_the_columns() {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<WideEmptyState>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for("First column 0").unwrap();
    app.wheel("text:No rows", point(px(400.0), px(0.0)))
        .unwrap();
    app.wait_for("First column 1").unwrap();
}

/// A loading table of `rows` rows and wide columns, whose `loadingView`
/// holds a button. The text says the first row and column in view and what
/// was pressed.
fn loading_table(rows: u32) -> impl IntoElement {
    let row = signal(0);
    let col = signal(0);
    let pressed = signal("none");
    view()
        .child(
            wide(rows)
                .data(DataTableRows::new(12).texts("a", (0..12).map(|row| format!("row {row}"))))
                .loading(true)
                .loading_view(
                    view().pt(px(60.0)).items_center().child(
                        view()
                            .w(px(80.0))
                            .h(px(30.0))
                            .on_press(move || pressed.set("cancel"))
                            .child(text("Cancel")),
                    ),
                )
                .test_id("table")
                .on_row_press(move |_: &nsh_base::DataTablePress| pressed.set("row"))
                .on_visible_rows_change(move |range: &nsh_base::DataTableRange| {
                    row.set(range.start)
                })
                .on_visible_columns_change(move |range: &nsh_base::DataTableRange| {
                    col.set(range.start)
                }),
        )
        .child(text(move || {
            format!("At {}:{} pressed {}", row.get(), col.get(), pressed.get())
        }))
}

#[component]
fn LoadingMore() -> impl IntoElement {
    loading_table(80)
}

/// More rows than a scroll view's content holds one to one.
#[component]
fn LoadingHuge() -> impl IntoElement {
    loading_table(2_000_000)
}

fn loading_on<C: Component<Props = ()>>(os: Os) -> Headless {
    let viewport = Size::new(px(600.0), px(300.0));
    let mut app = Headless::start(EngineConfig {
        viewport,
        environment: Environment {
            os,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    })
    .unwrap();
    app.first_render().unwrap();
    app.wait_for("At 0:0 pressed none").unwrap();
    app
}

/// While a table loads more, its rows scroll and take presses around what
/// `loadingView` draws, and scroll from over it too.
#[test]
fn a_loading_table_scrolls_its_rows() {
    for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
        let mut app = loading_on::<LoadingMore>(os);
        // The table's middle is below the button.
        app.wheel("id:table", point(px(0.0), px(90.0))).unwrap();
        app.wait_for("At 3:0 pressed none").unwrap();
        app.wheel("text:Cancel", point(px(0.0), px(90.0))).unwrap();
        app.wait_for("At 6:0 pressed none").unwrap();
        app.press("text:Cancel").unwrap();
        app.wait_for("At 6:0 pressed cancel").unwrap();
        app.press("text:row 10").unwrap();
        app.wait_for("At 6:0 pressed row").unwrap();
        app.wheel("text:Cancel", point(px(400.0), px(0.0))).unwrap();
        app.wait_for("At 6:1 pressed row").unwrap();
    }
}

/// Over `loadingView`'s content a wheel moves the rows of a huge table by
/// its own distance in a browser too, not by the scaled extent's.
#[test]
fn a_wheel_over_the_loading_view_is_not_scaled_on_the_web() {
    let mut app = loading_on::<LoadingHuge>(Os::Web);
    for row in [3, 6, 9] {
        app.wheel("text:Cancel", point(px(0.0), px(90.0))).unwrap();
        app.wait_for(&format!("At {row}:0 pressed none")).unwrap();
    }
}

/// A table that reports both visible axes after one diagonal wheel event.
#[component]
fn DiagonalWheelTable() -> impl IntoElement {
    let row = signal(0);
    let col = signal(0);
    view()
        .child(
            wide(80)
                .data(DataTableRows::new(1).texts("a", ["Wheel target"]))
                .on_visible_rows_change(move |range: &nsh_base::DataTableRange| {
                    row.set(range.start)
                })
                .on_visible_columns_change(move |range: &nsh_base::DataTableRange| {
                    col.set(range.start)
                }),
        )
        .child(text(move || {
            format!("First visible {}:{}", row.get(), col.get())
        }))
}

#[test]
fn a_diagonal_wheel_moves_both_data_table_axes() {
    let viewport = Size::new(px(600.0), px(300.0));
    let mut app = Headless::start(EngineConfig {
        viewport,
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<DiagonalWheelTable>())
    })
    .unwrap();
    app.first_render().unwrap();
    app.wait_for("First visible 0:0").unwrap();
    app.wheel("text:Wheel target", point(px(400.0), px(240.0)))
        .unwrap();
    app.wait_for("First visible 8:1").unwrap();
}

#[derive(Clone, PartialEq, Props)]
struct WideInPageProps {
    rows: u32,
    loading: bool,
}

/// A table of wide columns in a page that scrolls, below a first line. The
/// text over the page says how far the page is, and the table's first row
/// and column in view.
#[component]
fn WideInPage(props: WideInPageProps) -> impl IntoElement {
    let (row, col, page) = (signal(0), signal(0), signal(0.0));
    let named = props.rows.min(80);
    let names = (0..named).map(|row| row.to_string());
    let table = wide(props.rows)
        .data(DataTableRows::new(named as usize).texts("a", names))
        .empty(text("No rows"))
        .loading(props.loading)
        .loading_view(view().h(px(100.0)).child(text("Loading")))
        .on_visible_rows_change(move |range: &nsh_base::DataTableRange| row.set(range.start))
        .on_visible_columns_change(move |range: &nsh_base::DataTableRange| col.set(range.start));
    view()
        .h(px(300.0))
        .child(text(move || {
            format!("Page {} at {}:{}", page.get(), row.get(), col.get())
        }))
        .child(
            scroll()
                .flex_1()
                .on_scroll(move |e: &ScrollEvent| page.set(e.offset.y.0))
                .child(view().test_id("table").child(table))
                .child(view().test_id("below").h(px(900.0))),
        )
}

fn start_in_page(rows: u32, loading: bool, os: Os) -> Headless {
    let viewport = Size::new(px(600.0), px(300.0));
    let mut app = Headless::start(EngineConfig {
        viewport,
        environment: Environment {
            os,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root_with::<WideInPage>(move || {
            WideInPageProps { rows, loading }
        }))
    })
    .unwrap();
    app.first_render().unwrap();
    app.wait_for("Page 0 at 0:0").unwrap();
    app
}

/// Where the table cannot move, a wheel over it scrolls the page around it.
#[test]
fn a_wheel_the_table_cannot_take_scrolls_the_page() {
    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        // Two rows in a table with room for more, the empty state of one
        // without any, and the loading view of one still empty.
        for (rows, loading, over) in [
            (2, false, "id:table"),
            (0, false, "text:No rows"),
            (0, true, "text:Loading"),
        ] {
            let mut app = start_in_page(rows, loading, os);
            // Along the columns, which scroll, the table moves.
            app.wheel(over, point(px(400.0), px(0.0))).unwrap();
            app.wait_for("Page 0 at 0:1")
                .unwrap_or_else(|e| panic!("{over} on {os:?}: {e}"));
            app.wheel(over, point(px(0.0), px(40.0))).unwrap();
            app.wait_for("Page 40 at 0:1")
                .unwrap_or_else(|e| panic!("{over} on {os:?}: {e}"));
        }
        // At its last row (80 of 30 points, 170 in view), then back.
        let mut app = start_in_page(80, false, os);
        app.wheel("id:table", point(px(0.0), px(2400.0))).unwrap();
        app.wait_for("Page 0 at 74:0").unwrap();
        app.wheel("id:table", point(px(0.0), px(40.0))).unwrap();
        app.wait_for("Page 40 at 74:0").unwrap();
        app.wheel("id:table", point(px(0.0), px(-60.0))).unwrap();
        app.wait_for("Page 40 at 72:0").unwrap();
    }
}

/// A diagonal scroll moves the rows and the columns; at the last row, the
/// page and the columns. One that only drifts sideways leaves the columns.
#[test]
fn a_diagonal_wheel_is_shared_by_the_table_and_the_page() {
    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        let mut app = start_in_page(80, false, os);
        app.wheel("id:table", point(px(100.0), px(300.0))).unwrap();
        app.wait_for("Page 0 at 10:0").unwrap();
        app.wheel("id:table", point(px(320.0), px(300.0))).unwrap();
        app.wait_for("Page 0 at 20:1").unwrap();
        app.wheel("id:table", point(px(0.0), px(2400.0))).unwrap();
        app.wait_for("Page 0 at 74:1").unwrap();
        app.wheel("id:table", point(px(-320.0), px(-0.0))).unwrap();
        app.wait_for("Page 0 at 74:0").unwrap();
        app.wheel("id:table", point(px(320.0), px(40.0))).unwrap();
        app.wait_for("Page 0 at 74:1").unwrap();
        app.wheel("id:table", point(px(30.0), px(40.0))).unwrap();
        app.wait_for("Page 40 at 74:1").unwrap();
    }
}

/// A huge table's rows move as far as the wheel, not by the share of its
/// scaled extent.
#[test]
fn a_huge_tables_rows_move_as_far_as_the_wheel() {
    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        let mut app = start_in_page(2_000_000, false, os);
        for row in [3, 6, 9] {
            app.wheel("id:table", point(px(0.0), px(90.0))).unwrap();
            app.wait_for(&format!("Page 0 at {row}:0")).unwrap();
        }
    }
}

/// Wide columns between one fixed at each side.
#[component]
fn WideFixed() -> impl IntoElement {
    let mut columns = Vec::new();
    for (key, fixed) in [
        ("a", nsh_base::data_table::ColumnFixed::Left),
        ("b", nsh_base::data_table::ColumnFixed::None),
        ("c", nsh_base::data_table::ColumnFixed::None),
        ("d", nsh_base::data_table::ColumnFixed::None),
        ("e", nsh_base::data_table::ColumnFixed::Right),
    ] {
        let mut c = column(key);
        c.width = Some(px(if key == "a" || key == "e" {
            100.0
        } else {
            300.0
        }));
        c.fixed = fixed;
        columns.push(c);
    }
    data_table()
        .h(px(200.0))
        .row_count(Some(2))
        .columns(columns)
}

/// The desktops' bar lies under the columns it moves, not under the fixed
/// ones beside them.
#[test]
fn the_horizontal_bar_spans_the_scrolling_columns_only() {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<WideFixed>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    let nodes = app.screen().layout_nodes();
    let bar = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("data-table-scrollbar"))
        .expect("the bar");
    assert_eq!(bar.bounds.origin.x.0, 100.0);
    assert_eq!(bar.bounds.size.width.0, 400.0);
}

/// [`WideFixed`] with its fixed left column hidden.
#[component]
fn WideFixedHidden() -> impl IntoElement {
    let mut columns = Vec::new();
    for (key, fixed) in [
        ("a", nsh_base::data_table::ColumnFixed::Left),
        ("b", nsh_base::data_table::ColumnFixed::None),
        ("c", nsh_base::data_table::ColumnFixed::None),
        ("d", nsh_base::data_table::ColumnFixed::None),
        ("e", nsh_base::data_table::ColumnFixed::Right),
    ] {
        let mut c = column(key);
        c.width = Some(px(if key == "a" || key == "e" {
            100.0
        } else {
            300.0
        }));
        c.fixed = fixed;
        c.hidden = key == "a";
        columns.push(c);
    }
    data_table()
        .h(px(200.0))
        .row_count(Some(2))
        .columns(columns)
}

#[test]
fn hiding_a_fixed_column_frees_its_width() {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            window: viewport,
            ..Default::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<WideFixedHidden>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    let nodes = app.screen().layout_nodes();
    let bar = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("data-table-scrollbar"))
        .expect("the bar");
    assert_eq!(bar.bounds.origin.x.0, 0.0);
    assert_eq!(bar.bounds.size.width.0, 500.0);
    assert!(!app.shows("a"), "the hidden fixed column's title is gone");
}

/// Quotes sorted by symbol whose parts have typed styles
/// (`StyleRefinement`, as a Rust app types them): the root's bold weight
/// for all the text, titles red but the sorted one blue (its part comes
/// after), cells green.
#[component]
fn TypedStyles() -> impl IntoElement {
    use nsh_base::{DataTableStyles, text_view::PartStyle};
    use nsh_core::element::StyleRefinement;

    let color = |c: u32| PartStyle(StyleRefinement::default().text_color(rgb(c)).into());
    let mut styles = DataTableStyles::default();
    styles.root = Some(PartStyle(
        StyleRefinement::default()
            .font_weight(FontWeight::BOLD)
            .into(),
    ));
    styles.header_cell = Some(color(0xff0000));
    styles.header_cell_sorted = Some(color(0x0000ff));
    styles.cell = Some(color(0x00ff00));
    let mut sort = DataTableSort::default();
    sort.key = "symbol".into();
    data_table()
        .h(px(200.0))
        .columns(vec![column("symbol"), column("last")])
        .data(
            DataTableRows::new(1)
                .texts("symbol", ["AAPL"])
                .numbers("last", [231.5]),
        )
        .sort(Some(sort))
        .styles(styles)
}

#[test]
fn typed_part_styles_reach_their_parts_the_later_winning() {
    let app = start::<TypedStyles>();
    let style = |selector: &str| app.screen().span_style(selector).unwrap();
    assert_eq!(style("text:symbol").color, nsh_core::Color(0x0000_ffff));
    assert_eq!(style("text:last").color, nsh_core::Color(0xff00_00ff));
    assert_eq!(style("text:AAPL").color, nsh_core::Color(0x00ff_00ff));
    assert_eq!(style("text:AAPL").font_weight, 700);
}

/// Striped rows whose parts have typed styles: every row red, the rows
/// of odd position blue (`rowOdd` comes after `row`), which their cells'
/// text takes.
#[component]
fn TypedRows() -> impl IntoElement {
    use nsh_base::{DataTableStyles, text_view::PartStyle};
    use nsh_core::element::StyleRefinement;

    let color = |c: u32| PartStyle(StyleRefinement::default().text_color(rgb(c)).into());
    let mut styles = DataTableStyles::default();
    styles.row = Some(color(0xff0000));
    styles.row_odd = Some(color(0x0000ff));
    data_table()
        .h(px(200.0))
        .columns(vec![column("symbol")])
        .data(DataTableRows::new(2).texts("symbol", ["AAPL", "MSFT"]))
        .stripe(true)
        .styles(styles)
}

#[test]
fn typed_row_styles_merge_in_order_the_later_winning() {
    let app = start::<TypedRows>();
    let color = |selector: &str| app.screen().span_style(selector).unwrap().color;
    assert_eq!(color("text:AAPL"), nsh_core::Color(0xff00_00ff));
    assert_eq!(color("text:MSFT"), nsh_core::Color(0x0000_ffff));
}

/// Quotes whose only typed part styles (`StyleRefinement`, as a Rust app
/// types them) are on parts the table adds as its state changes: a
/// selected row red, a hovered one blue, the sorted title green. Pressing
/// `Sort` sorts by symbol.
#[component]
fn TypedStateStyles() -> impl IntoElement {
    use nsh_base::{DataTableStyles, text_view::PartStyle};
    use nsh_core::element::StyleRefinement;

    let color = |c: u32| PartStyle(StyleRefinement::default().text_color(rgb(c)).into());
    let mut styles = DataTableStyles::default();
    styles.row_selected = Some(color(0xff0000));
    styles.row_hover = Some(color(0x0000ff));
    styles.header_cell_sorted = Some(color(0x00ff00));
    let sorted = signal(false);
    view()
        .child(
            data_table()
                .h(px(200.0))
                .columns(vec![column("symbol")])
                .data(DataTableRows::new(2).texts("symbol", ["AAPL", "MSFT"]))
                .sort(move || {
                    sorted.get().then(|| {
                        let mut sort = DataTableSort::default();
                        sort.key = "symbol".into();
                        sort
                    })
                })
                .styles(styles),
        )
        .child(text("Sort").on_press(move || sorted.set(true)))
}

#[test]
fn typed_styles_of_parts_the_state_adds_apply_when_it_adds_them() {
    let mut config = EngineConfig {
        viewport: Size::new(px(600.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<TypedStateStyles>())
    };
    // A desktop, for the pointer to rest on a row.
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    let color = |app: &Headless, selector: &str| app.screen().span_style(selector).unwrap().color;
    assert_ne!(color(&app, "text:AAPL"), nsh_core::Color(0xff00_00ff));
    app.press("text:AAPL").unwrap();
    assert_eq!(color(&app, "text:AAPL"), nsh_core::Color(0xff00_00ff));
    app.hover("text:MSFT").unwrap();
    assert_eq!(color(&app, "text:MSFT"), nsh_core::Color(0x0000_ffff));
    assert_ne!(color(&app, "text:symbol"), nsh_core::Color(0x00ff_00ff));
    app.press("text:Sort").unwrap();
    assert_eq!(color(&app, "text:symbol"), nsh_core::Color(0x00ff_00ff));
}

/// A table whose rows alone select, then a view Tab stops at.
#[component]
fn RowTabOut() -> impl IntoElement {
    let rows = DataTableRows::new(2)
        .texts("symbol", ["AAPL", "MSFT"])
        .numbers("last", [231.5, 412.0]);
    let chosen = signal(String::from("none"));
    let next = signal(false);
    view()
        .child(
            data_table()
                .h(px(120.0))
                .column_selectable(false)
                .columns(vec![column("symbol"), column("last")])
                .data(rows)
                .on_selection_change(move |s: &Option<nsh_base::DataTableSelection>| {
                    if let Some(s) = s {
                        chosen.set(format!("{:?}", s.row));
                    }
                }),
        )
        .child(
            view()
                .focusable(true)
                .on_press(|| {})
                .on_focus(move || next.set(true))
                .child(text("Next")),
        )
        .child(text(move || {
            format!("Row {} next {}", chosen.get(), next.get())
        }))
}

fn desktop(config: EngineConfig) -> Headless {
    on(config, Idiom::Desktop)
}

fn on(config: EngineConfig, idiom: Idiom) -> Headless {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Linux,
            idiom,
            ..Environment::default()
        },
        ..config
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app
}

#[test]
fn tab_leaves_a_table_whose_rows_alone_select() {
    // A terminal's Tab moves the focus between stops headless, as
    // `a_terminals_tab_moves_between_cells_and_escape_lets_it_leave`.
    let mut app = on(
        EngineConfig::new(nsh_testing::windowed_root::<RowTabOut>()),
        Idiom::Terminal,
    );
    app.press("text:AAPL").unwrap();
    app.wait_for("Row Some(0) next false").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("Row Some(1) next false").unwrap();
    // Tab is not a move here: it goes on to the next stop.
    app.press_key("tab").unwrap();
    app.wait_for("Row Some(1) next true").unwrap();
}

/// A table with a sortable column, the sort written under it.
#[component]
fn KeySort() -> impl IntoElement {
    let rows = DataTableRows::new(2)
        .texts("symbol", ["AAPL", "MSFT"])
        .numbers("last", [231.5, 412.0]);
    let sorted = signal(String::from("none"));
    let sort = signal(None::<DataTableSort>);
    let mut symbol = column("symbol");
    symbol.sortable = true;
    view()
        .child(
            data_table()
                .h(px(120.0))
                .columns(vec![symbol, column("last")])
                .data(rows)
                .sort(move || sort.get())
                .on_sort_change(move |s: &Option<DataTableSort>| {
                    sort.set(s.clone());
                    sorted.set(match s {
                        Some(s) => format!("{} {:?}", s.key, s.direction),
                        None => String::from("none"),
                    });
                }),
        )
        .child(text(move || format!("Sorted {}", sorted.get())))
}

#[test]
fn enter_and_space_sort_a_selected_column() {
    let mut app = desktop(EngineConfig::new(nsh_testing::windowed_root::<KeySort>()));
    // A press on a title selects its column and gives the table the keyboard.
    app.press("text:symbol").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("Sorted symbol Ascending").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("Sorted symbol Descending").unwrap();
}

/// A table whose column `a` draws cells that set the pointing hand and
/// whose column `b` draws plain ones, beside a view outside it.
#[component]
fn CellCursors() -> impl IntoElement {
    let rows = move || {
        DataTableRows::new(2)
            .texts("a", ["1", "2"])
            .texts("b", ["3", "4"])
    };
    view()
        .child(view().test_id("out").h(px(20.0)).child(text("Out")))
        .child(
            data_table()
                .h(px(160.0))
                .columns(vec![column("a"), column("b")])
                .data(rows)
                .render_cell(move |cell: &DataTableCell| {
                    let id = format!("{}{}", ["a", "b"][cell.column as usize], cell.row);
                    view()
                        .test_id(&id)
                        .size_full()
                        .when(cell.column == 0, |v| v.cursor_pointer())
                        .child(text(cell.text.clone()))
                }),
        )
}

#[test]
fn the_hit_layer_shows_the_cursor_of_the_custom_cell_under_the_pointer() {
    let viewport = Size::new(px(600.0), px(300.0));
    let config = EngineConfig {
        viewport,
        environment: Environment {
            window: viewport,
            os: Os::Windows,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ..EngineConfig::new(nsh_testing::windowed_root::<CellCursors>())
    };
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    // Each view's last cursor.
    let cursors = Arc::new(Mutex::new(HashMap::<NodeId, Cursor>::new()));
    let into = cursors.clone();
    app.observe(move |_, batch| {
        let mut cursors = into.lock().unwrap();
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item {
                cursors.insert(*id, style.cursor);
            }
        }
    });
    app.wait_for("id:a0").unwrap();
    let cells: Vec<NodeId> = ["a0", "a1", "b0", "b1"]
        .iter()
        .map(|c| app.screen().id(&format!("id:{c}")).unwrap())
        .collect();
    // The views besides the cells showing the hand.
    let hands = |cursors: &Arc<Mutex<HashMap<NodeId, Cursor>>>| -> Vec<NodeId> {
        cursors
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, c)| **c == Cursor::Pointer && !cells.contains(id))
            .map(|(id, _)| *id)
            .collect()
    };
    app.hover("id:a0").unwrap();
    app.settle();
    assert!(!hands(&cursors).is_empty());
    let hit = hands(&cursors);
    assert_eq!(hit.len(), 1, "the hit layer alone: {hit:?}");
    // A plain cell, then out of the table: back to the default.
    app.hover("id:b1").unwrap();
    app.settle();
    assert!(hands(&cursors).is_empty());
    app.hover("id:a1").unwrap();
    app.settle();
    assert!(!hands(&cursors).is_empty());
    app.hover("id:out").unwrap();
    app.settle();
    assert!(hands(&cursors).is_empty());
}

/// A 4-column movable and resizable table whose columns can change via keys
/// while a pointer drag or resize is in progress.
#[component]
fn DynamicColumnOps() -> impl IntoElement {
    let mode = signal(0_u8);
    let moves = signal(0_u32);
    let resizes = signal(0_u32);
    let snapshot = signal(String::from("init"));
    let table = component_ref::<nsh_base::DataTable>();

    let read = move || {
        if let Some(api) = table.api::<DataTableApi>() {
            let headers = api.dump(None, None).headers;
            let widths: Vec<f32> = api.column_widths().iter().map(|w| w.0).collect();
            snapshot.set(format!("{headers:?} {widths:?}"));
        }
    };

    on_key("f7", move |_| mode.set(0));
    on_key("f8", move |_| mode.set(1));
    on_key("f10", move |_| mode.set(2));
    on_key("f12", move |_| mode.set(3));
    on_key("f9", move |_| read());

    let sized = |key: &str, width: f32, hidden: bool| {
        let mut c = column(key);
        c.width = Some(px(width));
        c.hidden = hidden;
        if key == "change" {
            c.fit_padding = Some(px(250.0));
            c.max_width = Some(px(200.0));
        }
        c
    };

    let columns = move || match mode.get() {
        1 => vec![
            sized("symbol", 100.0, true),
            sized("last", 110.0, true),
            sized("change", 130.0, false),
            sized("open", 140.0, false),
        ],
        2 => vec![sized("symbol", 100.0, false), sized("last", 110.0, false)],
        3 => vec![sized("symbol", 100.0, false), sized("change", 130.0, false)],
        _ => vec![
            sized("symbol", 100.0, false),
            sized("last", 110.0, false),
            sized("change", 130.0, false),
            sized("open", 140.0, false),
        ],
    };

    let rows = DataTableRows::new(1)
        .texts("symbol", ["AAPL"])
        .numbers("last", [231.5])
        .numbers("change", [1.2])
        .bools("open", [true]);

    view()
        .child(catch_error(
            move || {
                data_table()
                    .component_ref(&table)
                    .h(px(140.0))
                    .row_header(false)
                    .movable_columns(true)
                    .resizable_columns(true)
                    .columns(columns)
                    .data(rows.clone())
                    .on_column_move(move |_: &DataTableColumnMove| moves.update(|n| *n += 1))
                    .on_column_resize(move |_: &nsh_base::DataTableEvent| {
                        resizes.update(|n| *n += 1)
                    })
            },
            |err, _| text(format!("PANIC: {err}")),
        ))
        .child(text(move || {
            format!(
                "Mode {} moves {} resizes {} snap {}",
                mode.get(),
                moves.get(),
                resizes.get(),
                snapshot.get()
            )
        }))
}

fn has_move_indicator(app: &Headless) -> bool {
    app.screen()
        .layout_nodes()
        .iter()
        .any(|n| (n.bounds.size.width.0 - 2.0).abs() < 0.01 && n.bounds.size.height.0 >= 20.0)
}

#[test]
fn hiding_columns_during_column_drag_cancels_drag_without_panicking() {
    let mut app = desktop(EngineConfig::new(nsh_testing::windowed_root::<
        DynamicColumnOps,
    >()));
    app.wait_for("open").unwrap();

    // Drag the 4th header (`open`, def 3, display 3) past MOVE_SLOP, then hide
    // the first two columns so only 2 visible columns remain while `open`
    // keeps def 3 and stays mounted as the live touch responder.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "text:open".into(),
                position: Some(point(px(20.0), px(10.0))),
            },
            TouchAction::Move {
                position: point(px(0.0), px(10.0)),
            },
            TouchAction::Move {
                position: point(px(-80.0), px(10.0)),
            },
        ],
    )])
    .unwrap();
    assert!(
        has_move_indicator(&app),
        "drop indicator shows while dragging"
    );

    app.press_key("f8").unwrap();
    app.wait_for("Mode 1 moves 0 resizes 0 snap init").unwrap();

    // Continuing to move and releasing must not panic on the stale display
    // index, must not emit `ColumnMove`, and must leave the remaining columns
    // intact.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(-120.0), px(10.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    assert!(!has_move_indicator(&app));
    app.press_key("f9").unwrap();
    app.wait_for(
        "Mode 1 moves 0 resizes 0 snap [\"change\", \"open\"] [100.0, 110.0, 130.0, 140.0]",
    )
    .unwrap();
}

#[test]
fn shrinking_columns_during_column_drag_cancels_the_drag() {
    let mut app = desktop(EngineConfig::new(nsh_testing::windowed_root::<
        DynamicColumnOps,
    >()));
    app.wait_for("open").unwrap();

    // 1. Drag the 4th header (`open`), then shrink columns from 4 to 2 (`symbol`, `last`).
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "text:open".into(),
                position: Some(point(px(20.0), px(10.0))),
            },
            TouchAction::Move {
                position: point(px(0.0), px(10.0)),
            },
            TouchAction::Move {
                position: point(px(-80.0), px(10.0)),
            },
        ],
    )])
    .unwrap();
    assert!(
        has_move_indicator(&app),
        "drop indicator shows while dragging"
    );

    app.press_key("f10").unwrap();
    app.wait_for("Mode 2 moves 0 resizes 0 snap init").unwrap();
    assert!(
        !has_move_indicator(&app),
        "shrinking columns cancels the drag and hides the drop indicator"
    );

    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(-120.0), px(10.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 2 moves 0 resizes 0 snap [\"symbol\", \"last\"] [100.0, 110.0]")
        .unwrap();

    // 2. Restore 4 columns, drag the 2nd header (`last`, def 1), then replace
    //    columns with `[symbol, change]` so def 1 now belongs to `change`.
    app.press_key("f7").unwrap();
    app.wait_for("Mode 0 moves 0 resizes 0 snap [\"symbol\", \"last\"] [100.0, 110.0]")
        .unwrap();
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Down {
                target: "text:last".into(),
                position: Some(point(px(20.0), px(10.0))),
            },
            TouchAction::Move {
                position: point(px(0.0), px(10.0)),
            },
            TouchAction::Move {
                position: point(px(-80.0), px(10.0)),
            },
        ],
    )])
    .unwrap();
    assert!(has_move_indicator(&app));

    app.press_key("f12").unwrap();
    app.wait_for("Mode 3 moves 0 resizes 0 snap [\"symbol\", \"last\"] [100.0, 110.0]")
        .unwrap();
    assert!(!has_move_indicator(&app));

    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Move {
                position: point(px(-100.0), px(10.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 3 moves 0 resizes 0 snap [\"symbol\", \"change\"] [100.0, 130.0]")
        .unwrap();
}

#[test]
fn shrinking_columns_during_column_resize_cancels_resize_and_tap() {
    let mut app = desktop(EngineConfig::new(nsh_testing::windowed_root::<
        DynamicColumnOps,
    >()));
    app.wait_for("id:resize:open").unwrap();

    // 1. Start resizing the 4th column (`open`), then shrink columns from 4 to 2.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "id:resize:open".into(),
                position: Some(point(px(0.0), px(10.0))),
            },
            TouchAction::Move {
                position: point(px(20.0), px(10.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_for("Mode 0 moves 0 resizes 1 snap init").unwrap();

    app.press_key("f10").unwrap();
    app.wait_for("Mode 2 moves 0 resizes 1 snap init").unwrap();

    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(60.0), px(10.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 2 moves 0 resizes 1 snap [\"symbol\", \"last\"] [100.0, 110.0]")
        .unwrap();

    // 2. Restore 4 columns, resize the 2nd column (`last`, def 1, width 110),
    //    then replace columns with `[symbol, change]` so def 1 is now `change`
    //    (width 130). Continuing the drag must not corrupt `change`'s width.
    app.press_key("f7").unwrap();
    app.wait_for("Mode 0 moves 0 resizes 1 snap [\"symbol\", \"last\"] [100.0, 110.0]")
        .unwrap();
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Down {
                target: "id:resize:last".into(),
                position: Some(point(px(0.0), px(10.0))),
            },
            TouchAction::Move {
                position: point(px(10.0), px(10.0)),
            },
        ],
    )])
    .unwrap();
    app.wait_for("Mode 0 moves 0 resizes 2 snap [\"symbol\", \"last\"] [100.0, 110.0]")
        .unwrap();

    app.press_key("f12").unwrap();
    app.wait_for("Mode 3 moves 0 resizes 2 snap [\"symbol\", \"last\"] [100.0, 110.0]")
        .unwrap();

    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Move {
                position: point(px(40.0), px(10.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 3 moves 0 resizes 2 snap [\"symbol\", \"change\"] [100.0, 130.0]")
        .unwrap();

    // 3. A single tap on `last`'s resize handle followed immediately by
    //    changing columns so `change` occupies def 1 must not combine with a
    //    single tap on `change`'s handle into a double-press fit.
    app.press_key("f7").unwrap();
    app.wait_for("Mode 0 moves 0 resizes 2 snap [\"symbol\", \"change\"] [100.0, 130.0]")
        .unwrap();
    app.touch(&[TouchPointer::new(
        3,
        vec![
            TouchAction::Down {
                target: "id:resize:last".into(),
                position: Some(point(px(0.0), px(10.0))),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();

    app.press_key("f12").unwrap();
    app.wait_for("Mode 3 moves 0 resizes 2 snap [\"symbol\", \"change\"] [100.0, 130.0]")
        .unwrap();

    app.touch(&[TouchPointer::new(
        4,
        vec![
            TouchAction::Down {
                target: "id:resize:change".into(),
                position: Some(point(px(0.0), px(10.0))),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 3 moves 0 resizes 2 snap [\"symbol\", \"change\"] [100.0, 130.0]")
        .unwrap();
}

/// A table exposing its `menu_target()` across column changes.
#[component]
fn DynamicContextMenuTarget() -> impl IntoElement {
    let mode = signal(0_u8);
    let cell_select = signal(true);
    let target = signal(String::from("init"));
    let table = component_ref::<nsh_base::DataTable>();

    let read = move || {
        if let Some(api) = table.api::<DataTableApi>() {
            let formatted = match api.menu_target() {
                Some(t) => format!("Some({:?},{:?})", t.row, t.column),
                None => String::from("None"),
            };
            target.set(formatted);
        }
    };

    on_key("f7", move |_| mode.set(0));
    on_key("f8", move |_| mode.set(1));
    on_key("f10", move |_| mode.set(2));
    on_key("f12", move |_| mode.set(3));
    on_key("f6", move |_| cell_select.set(false));
    on_key("f9", move |_| read());

    let columns = move || match mode.get() {
        1 => vec![column("last"), column("change"), column("open")],
        2 => {
            let mut open = column("open");
            open.hidden = true;
            vec![column("last"), column("change"), open]
        }
        3 => vec![column("symbol"), column("last")],
        _ => vec![
            column("symbol"),
            column("last"),
            column("change"),
            column("open"),
        ],
    };

    let rows = DataTableRows::new(1)
        .texts("symbol", ["AAPL"])
        .numbers("last", [231.5])
        .numbers("change", [1.2])
        .bools("open", [true]);

    view()
        .child(catch_error(
            move || {
                data_table()
                    .component_ref(&table)
                    .h(px(140.0))
                    .row_header(false)
                    .cell_selectable(move || cell_select.get())
                    .columns(columns)
                    .data(rows.clone())
            },
            |err, _| text(format!("PANIC: {err}")),
        ))
        .child(text(move || {
            format!("Mode {} target {}", mode.get(), target.get())
        }))
}

#[test]
fn changing_columns_remaps_or_clears_context_menu_target() {
    let mut app = desktop(EngineConfig::new(nsh_testing::windowed_root::<
        DynamicContextMenuTarget,
    >()));
    app.wait_for("true").unwrap();

    // Right-click the 4th column (`open`, def 3) cell.
    app.right_click("text:true").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 0 target Some(Some(0),Some(3))").unwrap();

    // Remove the 1st column so `open` shifts from def 3 to def 2.
    app.press_key("f8").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 1 target Some(Some(0),Some(2))").unwrap();

    // Hide `open`: the menu target clears.
    app.press_key("f10").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 2 target None").unwrap();

    // Restore 4 columns, right-click `open` again, then shrink to 2 columns.
    app.press_key("f7").unwrap();
    app.wait_for("true").unwrap();
    app.right_click("text:true").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 0 target Some(Some(0),Some(3))").unwrap();

    app.press_key("f12").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 3 target None").unwrap();

    // Row-only context menu targets survive column changes.
    app.press_key("f7").unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("AAPL").unwrap();
    app.right_click("text:AAPL").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 0 target Some(Some(0),None)").unwrap();

    app.press_key("f12").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("Mode 3 target Some(Some(0),None)").unwrap();
}

#[component]
fn MultilineCells() -> impl IntoElement {
    let table = component_ref::<nsh_base::DataTable>();
    let dumped = signal(String::new());
    let rows = DataTableRows::new(1)
        .texts("note", ["line one\r\nline two\nline three"])
        .texts("tag", ["line one\u{2028}\u{2029}line two\u{85}line three"]);
    view()
        .child(
            data_table()
                .component_ref(&table)
                .h(px(120.0))
                .cell_selectable(true)
                .columns(vec![column("note"), column("tag")])
                .data(rows),
        )
        .child(
            view()
                .on_press(move || {
                    if let Some(api) = table.api::<DataTableApi>() {
                        assert_eq!(
                            api.fit_column("note".into()).unwrap(),
                            api.fit_column("tag".into()).unwrap(),
                        );
                        let dump = api.dump(None, None);
                        dumped.set(format!("Dumped {:?}", dump.rows));
                    }
                })
                .child(text("Dump")),
        )
        .child(text(move || dumped.get()))
}

#[test]
fn native_cells_flatten_line_breaks_for_display_while_preserving_raw_data() {
    let mut app = start::<MultilineCells>();
    // Rendered native cell flattens line breaks to spaces so line 2+ stays visible.
    app.wait_for("line one line two line three").unwrap();
    // dump() keeps the raw multiline string intact.
    app.press("text:Dump").unwrap();
    app.wait_for(concat!(
        "Dumped [[\"line one\\r\\nline two\\nline three\", ",
        "\"line one\\u{2028}\\u{2029}line two\\u{85}line three\"]]"
    ))
    .unwrap();
}

#[component]
fn ColumnOrder() -> impl IntoElement {
    let table = component_ref::<nsh_base::DataTable>();
    let mut id = column("id");
    id.fixed = nsh_base::data_table::ColumnFixed::Left;
    let mut b = column("b");
    b.hidden = true;
    let mut defs = vec![id, b, column("a"), column("c")];
    for col in &mut defs {
        col.width = Some(px(100.0));
    }
    let columns = signal(defs);
    let snapshot = signal(String::new());
    let moved = signal(String::from("no move"));
    on_key("f5", move |_| {
        table
            .api::<DataTableApi>()
            .unwrap()
            .set_column_width("a".into(), px(155.0));
    });
    on_key("f6", move |_| columns.update(|cols| cols.reverse()));
    on_key("f7", move |_| {
        columns.update(|cols| {
            cols.iter_mut()
                .find(|c| c.key.as_str() == "b")
                .unwrap()
                .hidden = false;
        })
    });
    on_key("f8", move |_| {
        columns.update(|cols| cols[0].title = Some("ID".into()))
    });
    on_key("f9", move |_| {
        let api = table.api::<DataTableApi>().unwrap();
        let widths: Vec<_> = api.column_widths().iter().map(|w| w.0).collect();
        snapshot.set(format!(
            "{} {widths:?}",
            api.dump(None, None).headers.join(",")
        ));
    });
    view()
        .child(
            data_table()
                .component_ref(&table)
                .h(px(120.0))
                .row_header(false)
                .movable_columns(true)
                .columns(move || columns.get())
                .data(DataTableRows::new(1).texts("id", ["1"]))
                .on_column_move(move |e: &DataTableColumnMove| {
                    let keys: Vec<_> = e.order.iter().map(|k| k.as_str()).collect();
                    moved.set(format!("{} {}->{} {}", e.key, e.from, e.to, keys.join(",")));
                }),
        )
        .child(text(move || snapshot.get()))
        .child(text(move || moved.get()))
}

#[test]
fn changing_column_keys_reorders_within_zones_and_keeps_widths_and_hidden_places() {
    let mut app = desktop(EngineConfig::new(
        nsh_testing::windowed_root::<ColumnOrder>(),
    ));
    app.press_key("f5").unwrap();
    app.press_key("f6").unwrap(); // c, a, hidden b, id (fixed left)
    app.press_key("f9").unwrap();
    app.wait_for("id,c,a [100.0, 155.0, 100.0, 100.0]").unwrap();
    app.press_key("f7").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("id,c,a,b [100.0, 155.0, 100.0, 100.0]")
        .unwrap();
    for key in ["id", "c", "a", "b"] {
        app.screen().id(&format!("text:{key}")).unwrap();
        app.screen().id(&format!("id:resize:{key}")).unwrap();
    }
    assert!(app.shows("no move"));
}

fn drag_c_before_a(app: &mut Headless) {
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "text:c".into(),
                position: Some(point(px(20.0), px(10.0))),
            },
            TouchAction::Move {
                position: point(px(0.0), px(10.0)),
            },
            TouchAction::Move {
                position: point(px(-60.0), px(10.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
}

#[test]
fn changing_a_title_keeps_the_dragged_column_order() {
    let mut app = desktop(EngineConfig::new(
        nsh_testing::windowed_root::<ColumnOrder>(),
    ));
    drag_c_before_a(&mut app);
    app.press_key("f8").unwrap();
    app.press_key("f9").unwrap();
    app.wait_for("ID,c,a [100.0, 100.0, 100.0, 100.0]").unwrap();
    app.wait_for("text:ID").unwrap();
    assert!(!app.shows("id"));
}

#[test]
fn column_move_reports_hidden_keys_but_counts_visible_positions() {
    let mut app = desktop(EngineConfig::new(
        nsh_testing::windowed_root::<ColumnOrder>(),
    ));
    drag_c_before_a(&mut app);
    app.wait_for("c 2->1 id,b,c,a").unwrap();
}

/// A table whose selection the app keeps, and a button that clears it.
#[component]
fn ClearSelected() -> impl IntoElement {
    let selection = signal(None::<DataTableSelection>);
    let reports = signal(0);
    let dt = component_ref::<nsh_base::DataTable>();
    let shown = signal(String::from("none"));
    view()
        .child(
            data_table()
                .h(px(120.0))
                .row_selectable(true)
                .columns(vec![column("symbol")])
                .data(DataTableRows::new(2).texts("symbol", ["AAPL", "MSFT"]))
                .selection(move || selection.get())
                .on_selection_change(move |s: &Option<DataTableSelection>| {
                    reports.update(|n| *n += 1);
                    selection.set(*s);
                })
                .component_ref(&dt),
        )
        .child(
            view()
                .on_press(move || selection.set(None))
                .child(text("Clear")),
        )
        .child(
            view()
                .on_press(move || {
                    if let Some(api) = dt.api::<DataTableApi>() {
                        shown.set(format!("{:?}", api.selection().and_then(|s| s.row)));
                    }
                })
                .child(text("Ask")),
        )
        .child(text(move || {
            format!("Table {} reports {}", shown.get(), reports.get())
        }))
}

#[test]
fn a_selection_the_app_clears_is_cleared_and_can_be_made_again() {
    let mut app = start::<ClearSelected>();
    app.wait_for("MSFT").unwrap();
    app.press("text:MSFT").unwrap();
    app.press("text:Ask").unwrap();
    app.wait_for("Table Some(1) reports 1").unwrap();
    app.press("text:Clear").unwrap();
    app.press("text:Ask").unwrap();
    app.wait_for("Table None reports 1").unwrap();
    app.press("text:MSFT").unwrap();
    app.press("text:Ask").unwrap();
    app.wait_for("Table Some(1) reports 2").unwrap();
}

/// A table that loads 20 rows more the first time it asks: `loads:` counts
/// the asks. "Filter" gives it 20 other rows.
#[component]
fn LoadsMore() -> impl IntoElement {
    let rows = signal(20usize);
    let loads = signal(0);
    view()
        .flex_1()
        .child(text(move || {
            format!("loads:{} rows:{}", loads.get(), rows.get())
        }))
        .child(view().on_press(move || rows.set(20)).child(text("Filter")))
        .child(
            data_table()
                .h(px(120.0))
                .columns(vec![column("n")])
                .data(move || {
                    DataTableRows::new(rows.get()).numbers("n", (0..rows.get()).map(|n| n as f64))
                })
                .has_more(true)
                .load_more_threshold(18u32)
                .on_load_more(move || {
                    loads.update(|n| *n += 1);
                    if loads.get_untracked() == 1 {
                        rows.set(40);
                    }
                }),
        )
}

#[test]
fn other_rows_as_many_as_it_loaded_at_load_more_again() {
    let mut app = start::<LoadsMore>();
    app.wait_for("text:loads:1 rows:40").unwrap();
    app.press("text:Filter").unwrap();
    app.wait_for("text:loads:2 rows:20").unwrap();
}

/// A table whose `hasMore` is off during a load, which "Fail" ends with no
/// new rows.
#[component]
fn LoadFails() -> impl IntoElement {
    let loading = signal(false);
    let loads = signal(0);
    view()
        .flex_1()
        .child(text(move || {
            format!("loads:{} loading:{}", loads.get(), loading.get())
        }))
        .child(
            view()
                .on_press(move || loading.set(false))
                .child(text("Fail")),
        )
        .child(
            data_table()
                .h(px(120.0))
                .columns(vec![column("n")])
                .data(DataTableRows::new(20).numbers("n", (0..20).map(f64::from)))
                .has_more(move || !loading.get())
                .on_load_more(move || {
                    loads.update(|n| *n += 1);
                    loading.set(true);
                }),
        )
}

#[test]
fn a_load_that_fails_is_not_repeated() {
    let mut app = start::<LoadFails>();
    app.wait_for("text:loads:1 loading:true").unwrap();
    app.press("text:Fail").unwrap();
    app.wait_for("text:loads:1 loading:false").unwrap();
    app.settle();
    assert!(
        app.screen().texts().contains(&"loads:1 loading:false"),
        "{:?}",
        app.screen().texts()
    );
}
