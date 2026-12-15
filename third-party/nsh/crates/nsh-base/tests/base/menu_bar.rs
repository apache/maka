//! `MenuBar`: the application menu drawn as a bar on Windows and Linux,
//! completed with the standard menus, choosing an item as the platform's
//! bar does; nothing on macOS, whose menu bar is the system's.

use std::time::Duration;

use nsh_base::menu_bar;
use nsh_core::{
    Size,
    element::{
        Root,
        desktop::{MenuItem, set_application_menu},
    },
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

fn start_with(root: Root, os: Os) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(root)
    };
    config.environment.os = os;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app
}

fn start(os: Os) -> Headless {
    start_with(nsh_testing::windowed_root::<Bar>(), os)
}

/// A File menu with Open, which counts its choices, and a View menu with
/// a checkable Sidebar item, drawn by a `MenuBar`.
#[component]
fn Bar() -> impl IntoElement {
    let opened = signal(0);
    let sidebar = signal(true);
    effect(move || {
        set_application_menu(vec![
            MenuItem::submenu(
                "File",
                [MenuItem::new("Open")
                    .shortcut("mod+o")
                    .on_select(move || opened.update(|n| *n += 1))],
            ),
            MenuItem::submenu(
                "View",
                [MenuItem::new("Sidebar")
                    .checked(sidebar.get())
                    .on_select(move || sidebar.update(|on| *on = !*on))],
            ),
        ]);
    });
    view()
        .child(menu_bar().title_class("px-2"))
        .child(text(move || format!("Opened {}", opened.get())))
        .child(text(move || format!("Sidebar {}", sidebar.get())))
}

#[test]
fn a_menu_bar_draws_the_application_menu_with_the_standard_menus() {
    let mut app = start(Os::Linux);
    app.wait_for("File").unwrap();
    app.wait_for("Edit").unwrap();
    app.wait_for("View").unwrap();
    app.press("File").unwrap();
    app.wait_for("Ctrl+O").unwrap();
    app.wait_for("Quit").unwrap();
    app.press("Open").unwrap();
    app.wait_for("Opened 1").unwrap();
}

#[test]
fn a_checked_item_chosen_from_the_bar_runs_the_apps_handler() {
    let mut app = start(Os::Windows);
    app.wait_for("View").unwrap();
    app.press("File").unwrap();
    app.wait_for("Alt+F4").unwrap();
    app.press("File").unwrap();
    app.press("View").unwrap();
    app.press("Sidebar").unwrap();
    app.wait_for("Sidebar false").unwrap();
    // The menu closes with the choice, and opens again after the menus are made again.
    app.press("View").unwrap();
    app.press("Sidebar").unwrap();
    app.wait_for("Sidebar true").unwrap();
}

#[test]
fn macos_draws_no_menu_bar() {
    let mut app = start(Os::MacOs);
    app.wait_for("Opened 0").unwrap();
    assert!(!app.shows("File"));
}

/// A File menu with a plain item, a disabled nested submenu (`Recent`),
/// and an enabled nested submenu (`Export`), drawn by a `MenuBar`.
#[component]
fn NestedSubmenuBar() -> impl IntoElement {
    let recent_opened = signal(0);
    let exported = signal(0);
    effect(move || {
        set_application_menu(vec![MenuItem::submenu(
            "File",
            [
                MenuItem::new("Open"),
                MenuItem::submenu(
                    "Recent",
                    [MenuItem::new("a.txt").on_select(move || recent_opened.update(|n| *n += 1))],
                )
                .disabled(true),
                MenuItem::submenu(
                    "Export",
                    [MenuItem::new("PDF").on_select(move || exported.update(|n| *n += 1))],
                ),
            ],
        )]);
    });
    view()
        .child(
            menu_bar()
                .title_class("px-2")
                .item_class("disabled:opacity-50"),
        )
        .child(text(move || format!("Recent {}", recent_opened.get())))
        .child(text(move || format!("Export {}", exported.get())))
}

#[test]
fn a_disabled_nested_submenu_renders_disabled_and_does_not_open() {
    let mut app = start_with(nsh_testing::windowed_root::<NestedSubmenuBar>(), Os::Linux);
    app.wait_for("File").unwrap();
    app.press("File").unwrap();
    app.wait_for("Recent").unwrap();
    app.wait_for("Export").unwrap();

    // The disabled nested submenu row reports disabled state and applies `disabled:` styles.
    let recent_row = "role:menuitem[Recent ›]";
    let export_row = "role:menuitem[Export ›]";
    assert!(
        !app.screen().enabled(recent_row).unwrap(),
        "disabled nested submenu row should not be enabled"
    );
    assert!(
        app.screen()
            .accessibility_state(recent_row)
            .unwrap()
            .disabled,
        "disabled nested submenu row should expose disabled accessibility state"
    );
    let recent_style = app.screen().view_style(recent_row).unwrap().unwrap();
    assert!(
        (recent_style.opacity - 0.5).abs() < 0.01,
        "disabled nested submenu row should apply disabled:opacity-50, got {}",
        recent_style.opacity
    );
    assert!(app.screen().enabled(export_row).unwrap());

    // Pressing it does not open its items.
    assert!(
        app.press("Recent").is_err(),
        "pressing a disabled nested submenu row should be rejected"
    );
    assert!(!app.shows("a.txt"));

    // Hovering past the submenu open delay (120 ms) does not open its items.
    app.hover("Recent").unwrap();
    app.wait(Duration::from_millis(250)).unwrap();
    assert!(!app.shows("a.txt"));

    // Keyboard navigation skips the disabled submenu: Down from Open lands on
    // Export rather than Recent, so Right opens Export (PDF) instead of Recent (a.txt).
    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("PDF").unwrap();
    assert!(!app.shows("a.txt"));

    // Activating the enabled nested submenu item works, while the disabled one never ran.
    app.press_key("enter").unwrap();
    app.wait_for("Export 1").unwrap();
    app.wait_for("Recent 0").unwrap();
}
