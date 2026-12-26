//! The `presentation` of the dropdowns of `Select`, `Combobox` and
//! `DatePicker`: `"auto"` keeps the device's (a popup at the trigger on the
//! desktops, a sheet at the bottom on phones and tablets), `"popover"` and
//! `"sheet"` choose one on any device. A change while the dropdown is open
//! or on its way out applies at its next opening, so its `onOpen` and
//! `onClose` come once each. On a manual clock: time moves only as the
//! test says.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::{
    CalendarEntry, CalendarItemKind, MenuPresentation, SelectEntry, SelectEvent, SelectItem,
    combobox, date_picker, menu, menu_item, popover, select,
};
use nsh_core::{
    Bounds, Color, MountItem, NodeId, Size,
    element::Root,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// The popup's or sheet's own background (`bg-black`), which tells it
/// from the views inside it.
const POPUP: Color = Color(0x0000_00ff);

const VIEWPORT: Size<Points> = Size {
    width: px(390.0),
    height: px(844.0),
};

/// Where the trigger is: the popup lines up with its start.
const TRIGGER_X: f32 = 20.0;

struct App {
    app: Headless,
    /// The view last sent the popup's background.
    popup: Arc<Mutex<Option<NodeId>>>,
}

impl App {
    /// The bounds of the popup or sheet.
    fn popup_bounds(&self) -> Bounds<Points> {
        let id = self
            .popup
            .lock()
            .unwrap()
            .expect("a popup or sheet was made");
        self.app
            .screen()
            .layout_nodes()
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.bounds)
            .expect("the popup or sheet is laid out")
    }

    /// Whether the dropdown is a sheet at the bottom, as wide as the
    /// screen; else a popup lined up with its trigger.
    fn is_sheet(&self) -> bool {
        let bounds = self.popup_bounds();
        if bounds.origin.x == px(0.0) && bounds.size.width == VIEWPORT.width {
            assert_eq!(
                bounds.origin.y + bounds.size.height,
                VIEWPORT.height,
                "a sheet ends at the bottom: {bounds:?}"
            );
            return true;
        }
        assert_eq!(
            bounds.origin.x,
            px(TRIGGER_X),
            "a popup lines up with its trigger: {bounds:?}"
        );
        false
    }
}

fn start(root: Root, os: Os, idiom: Idiom) -> App {
    let mut config = EngineConfig {
        viewport: VIEWPORT,
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(root)
    };
    config.environment.os = os;
    config.environment.idiom = idiom;
    let mut app = Headless::start(config).expect("the engine starts");
    let popup = Arc::new(Mutex::new(None));
    let into = popup.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item
                && style.background_color == POPUP
            {
                *into.lock().unwrap() = Some(*id);
            }
        }
    });
    app.first_render().unwrap();
    App { app, popup }
}

#[derive(Clone, PartialEq, Props)]
struct ScreenProps {
    presentation: MenuPresentation,
}

/// What the app heard, as `Log: …`.
fn log_text(log: Signal<Vec<&'static str>>) -> impl IntoElement {
    text(move || format!("Log: {}", log.get().join(" ")))
}

/// A select whose popup fades out for 200 ms; F2 makes it a sheet, F3 a
/// popup.
#[component]
fn SelectScreen(props: ScreenProps) -> impl IntoElement {
    let log = signal(Vec::<&str>::new());
    let push = move |s| log.update(|l| l.push(s));
    let mode = signal(props.presentation);
    on_key("f2", move |_| mode.set(MenuPresentation::Sheet));
    on_key("f3", move |_| mode.set(MenuPresentation::Popover));
    view()
        .pt(px(40.0))
        .pl(px(TRIGGER_X))
        .child(
            select()
                .presentation(move || mode.get())
                .items(vec![
                    SelectItem::new("apple", "Apple"),
                    SelectItem::new("pear", "Pear"),
                ])
                .accessibility_label("Fruit")
                .popup_class("bg-black transition-opacity duration-200")
                .popup_ending_style(|s| s.opacity(0.0))
                .render_item(|e: &SelectEntry| text(e.title.clone()))
                .trigger(view().w(px(160.0)).h(px(30.0)).child(text("Pick")))
                .on_open_change(move |e: &SelectEvent| {
                    if let SelectEvent::OpenChange(next, _) = e {
                        push(if *next {
                            "openChange:true"
                        } else {
                            "openChange:false"
                        });
                    }
                })
                .on_open(move || push("open"))
                .on_close(move || push("close"))
                .w(px(160.0)),
        )
        .child(
            view()
                .test_id("elsewhere")
                // Beside the popup, not under it.
                .ml(px(280.0))
                .w(px(40.0))
                .h(px(40.0))
                .on_press(|| {}),
        )
        .child(log_text(log))
}

fn select_app(presentation: MenuPresentation, os: Os, idiom: Idiom) -> App {
    start(
        nsh_testing::windowed_root_with::<SelectScreen>(move || ScreenProps { presentation }),
        os,
        idiom,
    )
}

/// Opens the select's list and lets it come in.
fn open_select(app: &mut App) {
    app.app.press("role:combobox").unwrap();
    app.app.wait_for("role:listbox").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
}

#[test]
fn auto_keeps_a_popup_on_the_desktops_and_a_sheet_on_phones_and_tablets() {
    for (os, idiom, sheet) in [
        (Os::MacOs, Idiom::Desktop, false),
        (Os::Ios, Idiom::Phone, true),
        (Os::Ios, Idiom::Pad, true),
        (Os::Android, Idiom::Phone, true),
    ] {
        let mut app = select_app(MenuPresentation::Auto, os, idiom);
        open_select(&mut app);
        assert_eq!(app.is_sheet(), sheet, "{os:?} {idiom:?}");
    }
}

#[test]
fn popover_anchors_a_select_list_to_its_trigger_on_a_phone() {
    let mut app = select_app(MenuPresentation::Popover, Os::Ios, Idiom::Phone);
    open_select(&mut app);
    assert!(!app.is_sheet());
    let bounds = app.popup_bounds();
    assert_eq!(bounds.size.width, px(160.0), "as wide as the trigger");
    assert_eq!(bounds.origin.y, px(70.0), "below the trigger");
    // A press outside closes it, as a popup's does.
    app.app.press("id:elsewhere").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.app.screen().matches("role:listbox").unwrap());
}

#[test]
fn sheet_shows_a_select_list_at_the_bottom_on_the_desktop() {
    let mut app = select_app(MenuPresentation::Sheet, Os::MacOs, Idiom::Desktop);
    open_select(&mut app);
    assert!(app.is_sheet());
    app.app.press("text:Apple").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.app.screen().matches("role:listbox").unwrap());
    assert!(
        app.app
            .shows("Log: openChange:true open openChange:false close")
    );
}

#[test]
fn a_change_while_open_applies_at_the_next_opening() {
    let mut app = select_app(MenuPresentation::Popover, Os::MacOs, Idiom::Desktop);
    open_select(&mut app);
    assert!(!app.is_sheet());
    app.app.press_key("f2").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.app.shows("Apple"), "still open");
    assert!(!app.is_sheet(), "still the popup");
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.app.screen().matches("role:listbox").unwrap());
    assert!(
        app.app
            .shows("Log: openChange:true open openChange:false close"),
        "opened and closed once"
    );
    open_select(&mut app);
    assert!(app.is_sheet(), "a sheet from its next opening");
    app.app.press_key("f3").unwrap();
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    open_select(&mut app);
    assert!(!app.is_sheet(), "a popup again");
}

#[test]
fn a_change_while_it_goes_waits_until_it_is_gone() {
    let mut app = select_app(MenuPresentation::Popover, Os::MacOs, Idiom::Desktop);
    open_select(&mut app);
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.press_key("f2").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert!(app.app.shows("Apple"), "the popup still goes");
    assert!(!app.is_sheet());
    app.app.run_for(Duration::from_millis(500)).unwrap();
    assert!(!app.app.screen().matches("role:listbox").unwrap());
    assert!(
        app.app
            .shows("Log: openChange:true open openChange:false close"),
        "its close came"
    );
    // The next opening is a sheet.
    open_select(&mut app);
    assert!(app.is_sheet());
}

/// A combobox in `presentation`.
#[component]
fn ComboboxScreen(props: ScreenProps) -> impl IntoElement {
    view().pt(px(40.0)).pl(px(TRIGGER_X)).child(
        combobox()
            .presentation(props.presentation)
            .items(vec![
                SelectItem::new("rust", "Rust"),
                SelectItem::new("swift", "Swift"),
            ])
            .accessibility_label("Language")
            .trigger_button(text("Pick"))
            .popup_class("bg-black")
            .render_item(|e: &SelectEntry| text(e.title.clone()))
            .w(px(200.0)),
    )
}

#[test]
fn a_combobox_list_takes_its_presentation() {
    for (presentation, os, idiom, sheet) in [
        (MenuPresentation::Popover, Os::Ios, Idiom::Phone, false),
        (MenuPresentation::Sheet, Os::MacOs, Idiom::Desktop, true),
    ] {
        let mut app = start(
            nsh_testing::windowed_root_with::<ComboboxScreen>(move || ScreenProps { presentation }),
            os,
            idiom,
        );
        app.app.press("text:Pick").unwrap();
        app.app.wait_for("role:listbox").unwrap();
        app.app.run_for(Duration::from_millis(600)).unwrap();
        assert_eq!(app.is_sheet(), sheet, "{presentation:?} on {os:?}");
    }
}

/// A date picker in `presentation`.
#[component]
fn DatePickerScreen(props: ScreenProps) -> impl IntoElement {
    view().pt(px(40.0)).pl(px(TRIGGER_X)).child(
        date_picker()
            .presentation(props.presentation)
            .accessibility_label("Due")
            .popup_class("bg-black")
            .render_item(|e: &CalendarEntry| {
                text(match e.kind {
                    CalendarItemKind::Previous => "prev".into(),
                    _ => format!("{}-{}", e.month, e.value),
                })
            })
            .trigger(view().w(px(160.0)).h(px(30.0)).child(text("Pick"))),
    )
}

#[test]
fn a_date_picker_calendar_takes_its_presentation() {
    for (presentation, os, idiom, sheet) in [
        (MenuPresentation::Popover, Os::Android, Idiom::Phone, false),
        (MenuPresentation::Sheet, Os::MacOs, Idiom::Desktop, true),
    ] {
        let mut app = start(
            nsh_testing::windowed_root_with::<DatePickerScreen>(move || ScreenProps {
                presentation,
            }),
            os,
            idiom,
        );
        app.app.press("text:Pick").unwrap();
        app.app.wait_for("prev").unwrap();
        app.app.run_for(Duration::from_millis(600)).unwrap();
        assert_eq!(app.is_sheet(), sheet, "{presentation:?} on {os:?}");
    }
}

#[test]
fn presentation_is_declared_for_the_dropdowns() {
    let declarations = nsh_core::element::declarations(&nsh_base::registry(), &[]);
    for component in ["SelectProps", "ComboboxProps", "DatePickerProps"] {
        let start = declarations
            .find(&format!("interface {component} "))
            .unwrap_or_else(|| panic!("{component} declared"));
        let body = &declarations[start..];
        let body = &body[..body.find("\n}").expect("its end")];
        assert!(
            body.contains("presentation?: MenuPresentation;"),
            "{component}: {body}"
        );
    }
}

#[test]
fn on_position_is_declared_for_select_and_combobox_like_menu_and_popover() {
    let declarations = nsh_core::element::declarations(&nsh_base::registry(), &[]);
    let on_position_line = |component: &str| {
        let start = declarations
            .find(&format!("interface {component} "))
            .unwrap_or_else(|| panic!("{component} declared"));
        let body = &declarations[start..];
        let body = &body[..body.find("\n}").expect("its end")];
        body.lines()
            .find(|line| line.trim_start().starts_with("onPosition?:"))
            .unwrap_or_else(|| panic!("{component} missing onPosition:\n{body}"))
            .trim()
            .to_owned()
    };
    let menu = on_position_line("MenuProps");
    assert_eq!(menu, on_position_line("PopoverProps"));
    assert_eq!(on_position_line("SelectProps"), menu);
    assert_eq!(on_position_line("ComboboxProps"), menu);
}

#[test]
fn a_combobox_popup_closes_from_its_trigger_button_on_a_phone_too() {
    for (os, idiom, presentation) in [
        (Os::MacOs, Idiom::Desktop, MenuPresentation::Auto),
        (Os::Ios, Idiom::Phone, MenuPresentation::Popover),
    ] {
        let mut app = start(
            nsh_testing::windowed_root_with::<ComboboxScreen>(move || ScreenProps { presentation }),
            os,
            idiom,
        );
        app.app.press("text:Pick").unwrap();
        app.app.wait_for("role:listbox").unwrap();
        app.app.run_for(Duration::from_millis(600)).unwrap();
        app.app.press("text:Pick").unwrap();
        app.app.run_for(Duration::from_millis(600)).unwrap();
        assert!(
            !app.app.screen().matches("role:listbox").unwrap(),
            "{os:?}: {:?}",
            app.app.screen().texts()
        );
    }
}

#[test]
fn a_select_or_date_picker_popup_closes_from_its_trigger_on_a_phone() {
    let mut app = select_app(MenuPresentation::Popover, Os::Ios, Idiom::Phone);
    open_select(&mut app);
    app.app.press("role:combobox").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.app.screen().matches("role:listbox").unwrap());
    let mut app = start(
        nsh_testing::windowed_root_with::<DatePickerScreen>(|| ScreenProps {
            presentation: MenuPresentation::Popover,
        }),
        Os::Ios,
        Idiom::Phone,
    );
    app.app.press("text:Pick").unwrap();
    app.app.wait_for("prev").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    app.app.press("text:Pick").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.app.shows("prev"), "{:?}", app.app.screen().texts());
}

/// How many times the view `selector` names was told to take the focus.
fn focus_count(app: &App, selector: &str) -> usize {
    let screen = app.app.screen();
    let to = screen
        .press_target(selector)
        .unwrap()
        .unwrap_or_else(|| panic!("no `{selector}`"));
    screen
        .commands()
        .iter()
        .filter(|(id, c)| *id == to && *c == nsh_core::Command::Focus)
        .count()
}

/// On Windows, where a dropdown a press opened gives the focus to its
/// trigger as it closes (macOS gives it back where it was).
#[test]
fn a_sheet_on_the_desktop_gives_the_focus_back_as_it_closes() {
    let mut app = select_app(MenuPresentation::Sheet, Os::Windows, Idiom::Desktop);
    open_select(&mut app);
    let before = focus_count(&app, "role:combobox");
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.app.screen().matches("role:listbox").unwrap());
    assert!(
        focus_count(&app, "role:combobox") > before,
        "the select's trigger has the focus again"
    );

    let mut app = start(
        nsh_testing::windowed_root_with::<ComboboxScreen>(|| ScreenProps {
            presentation: MenuPresentation::Sheet,
        }),
        Os::Windows,
        Idiom::Desktop,
    );
    app.app.press("text:Pick").unwrap();
    app.app.wait_for("role:listbox").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    let before = focus_count(&app, "role:combobox");
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.app.screen().matches("role:listbox").unwrap());
    assert!(
        focus_count(&app, "role:combobox") > before,
        "the combobox's input has the focus again"
    );
}

/// A menu and a select shown as sheets, the app counting the backs it hears
/// itself.
#[component]
fn BackScreen() -> impl IntoElement {
    let backs = signal(0u32);
    on_back_press(move || {
        backs.update(|n| *n += 1);
        true
    });
    view()
        .pt(px(40.0))
        .child(
            menu()
                .presentation(MenuPresentation::Sheet)
                .trigger(
                    view()
                        .test_id("menu")
                        .w(px(160.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(menu_item().accessibility_label("Item").child(text("Item"))),
        )
        .child(
            select()
                .presentation(MenuPresentation::Sheet)
                .items(vec![SelectItem::new("item", "Item")])
                .accessibility_label("Fruit")
                .render_item(|e: &SelectEntry| text(e.title.clone()))
                .trigger(
                    view()
                        .test_id("select")
                        .w(px(160.0))
                        .h(px(30.0))
                        .child(text("Pick")),
                )
                .w(px(160.0)),
        )
        .child(text(move || format!("backs:{}", backs.get())))
}

#[test]
fn a_sheet_on_its_way_out_leaves_back_to_what_is_under_it() {
    for id in ["id:menu", "id:select"] {
        let mut app = start(
            nsh_testing::windowed_root::<BackScreen>(),
            Os::Android,
            Idiom::Phone,
        )
        .app;
        app.press(id).unwrap();
        app.run_for(Duration::from_millis(600)).unwrap();
        assert!(app.shows("Item"), "{id}: open");
        app.pause_clock().unwrap();
        app.back().unwrap();
        app.run_for(Duration::from_millis(50)).unwrap();
        assert!(app.shows("Item"), "{id}: kept while it goes");
        assert!(app.shows("backs:0"), "{id}: the open sheet's back");
        app.back().unwrap();
        app.run_for(Duration::from_millis(16)).unwrap();
        assert!(app.shows("backs:1"), "{id}: the app's back");
        app.run_for(Duration::from_millis(600)).unwrap();
        assert!(!app.shows("Item"), "{id}: gone");
    }
}

/// A menu, a select, a popover and a date picker as a phone shows them by
/// default, after a stop of their own.
#[component]
fn PhonePopups() -> impl IntoElement {
    let trigger = |id: &'static str| {
        view()
            .test_id(id)
            .focusable(true)
            .w(px(160.0))
            .h(px(30.0))
            .child(text(id))
    };
    view()
        .child(view().test_id("first").focusable(true).h(px(30.0)))
        .child(
            menu()
                .trigger(trigger("menu"))
                .child(menu_item().test_id("choice").child(text("Item"))),
        )
        .child(
            select()
                .items(vec![SelectItem::new("item", "Item")])
                .accessibility_label("Fruit")
                .render_item(|e: &SelectEntry| text(e.title.clone()))
                .trigger(view().w(px(160.0)).h(px(30.0)).child(text("select")))
                .w(px(160.0)),
        )
        .child(
            popover().trigger(trigger("popover")).child(
                view()
                    .test_id("choice")
                    .focusable(true)
                    .h(px(30.0))
                    .child(text("Item")),
            ),
        )
        .child(
            date_picker()
                .accessibility_label("Day")
                .trigger(view().w(px(160.0)).h(px(30.0)).child(text("date"))),
        )
}

/// Whether the trigger `id` of [`PhonePopups`] on a phone was given the
/// focus as `close` closed its popup, which shows `shown`.
fn focus_given(
    os: Os,
    id: &str,
    shown: &str,
    open: impl Fn(&mut Headless),
    close: impl Fn(&mut Headless),
) -> bool {
    let mut app = start(
        nsh_testing::windowed_root::<PhonePopups>(),
        os,
        Idiom::Phone,
    );
    let settle = Duration::from_millis(600);
    open(&mut app.app);
    app.app
        .wait_for(shown)
        .unwrap_or_else(|e| panic!("{os:?} {id}: {e}"));
    app.app.run_for(settle).unwrap();
    let before = focus_count(&app, id);
    close(&mut app.app);
    app.app.run_for(settle).unwrap();
    assert!(!app.app.shows(shown), "{os:?} {id}: closed");
    focus_count(&app, id) > before
}

/// Each trigger of [`PhonePopups`], its place in the Tab order and what
/// shows while its popup is open.
const PHONE_POPUPS: [(&str, usize, &str); 4] = [
    ("id:menu", 2, "Item"),
    ("text:select", 3, "Item"),
    ("id:popover", 4, "Item"),
    ("text:date", 5, "›"),
];

/// On a phone or tablet with a hardware keyboard, what the keys opened and
/// closed gives its trigger the focus again, so the next key goes on from
/// there. In a phone's browser, where the headless Tab reaches views.
#[test]
fn a_popup_on_a_touch_screen_gives_the_focus_back_to_the_keyboard() {
    for (id, tabs, shown) in PHONE_POPUPS {
        let given = focus_given(
            Os::Web,
            id,
            shown,
            |app| {
                for _ in 0..tabs {
                    app.press_key("tab").unwrap();
                }
                app.press_key("enter").unwrap();
            },
            |app| {
                if matches!(id, "id:popover" | "text:date") {
                    app.press_key("tab").unwrap();
                }
                app.press_key("escape").unwrap();
            },
        );
        assert!(given, "{id}");
    }
}

/// A finger's press asks for no focus on the trigger, nor does going back
/// after it.
#[test]
fn a_popup_on_a_touch_screen_leaves_the_focus_after_a_finger() {
    for os in [Os::Android, Os::Ios, Os::Web] {
        for (id, _, shown) in PHONE_POPUPS {
            let given = focus_given(
                os,
                id,
                shown,
                |app| app.press(id).unwrap(),
                |app| {
                    if matches!(id, "id:popover" | "text:date") {
                        app.back().unwrap();
                    } else {
                        app.press("text:Item").unwrap();
                    }
                },
            );
            assert!(!given, "{os:?} {id}");
        }
    }
}
