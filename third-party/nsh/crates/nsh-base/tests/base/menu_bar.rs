//! `MenuBar`: the application menu drawn as a bar on Windows and Linux,
//! completed with the standard menus, choosing an item as the platform's
//! bar does; nothing on macOS, whose menu bar is the system's.

use nsh_base::menu_bar;
use nsh_core::{
    Size,
    element::desktop::{MenuItem, set_application_menu},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

fn start(os: Os) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Bar>())
    };
    config.environment.os = os;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app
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
