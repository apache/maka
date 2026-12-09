//! A right click on a desktop opens the edit menu at the pointer: a click
//! inside the selection keeps it, one elsewhere moves the caret there
//! first. Its actions edit through the editor's own transactions (undo
//! takes them back); a read-only editor offers Copy and Select All.

use super::*;

/// One line, with `beta` in the middle (7..11 in the document).
const LINE: &str = "alpha beta gamma";

fn labels(app: &Headless) -> Vec<String> {
    app.menu()
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.label)
        .collect()
}

#[test]
fn a_right_click_inside_the_selection_keeps_it_and_its_menu_copies_and_cuts() {
    let mut app = start(paragraphs(&[LINE]));
    app.press(&format!("text:{LINE}")).unwrap();
    keys(&mut app, &["ctrl+a"]);
    see(&mut app, "Sel 0-18");
    app.right_click(&format!("text:{LINE}")).unwrap();
    see(&mut app, "Sel 0-18");
    // Nothing on the clipboard: no Paste; all selected: no Select All.
    assert_eq!(labels(&app), ["Cut", "Copy"]);
    app.choose_menu_item("Copy").unwrap();
    assert_eq!(app.screen().clipboard(), Some(LINE));
    assert!(app.menu().is_none());
    app.right_click(&format!("text:{LINE}")).unwrap();
    assert_eq!(labels(&app), ["Cut", "Copy", "Paste"]);
    app.choose_menu_item("Cut").unwrap();
    see(&mut app, &doc(""));
    keys(&mut app, &["ctrl+z"]);
    see(&mut app, &doc(LINE));
}

#[test]
fn a_right_click_outside_the_selection_moves_the_caret_and_pastes_there() {
    let mut app = start(paragraphs(&[LINE, "end"]));
    app.press(&format!("text:{LINE}")).unwrap();
    keys(&mut app, &["ctrl+a", "ctrl+c"]);
    // A selection in the first line; the click lands in the second.
    keys(&mut app, &["ctrl+home", "shift+right"]);
    see(&mut app, "Sel 1-2");
    app.right_click("text:end").unwrap();
    let sel = app
        .screen()
        .texts()
        .into_iter()
        .find_map(|t| t.strip_prefix("Sel ").map(str::to_owned))
        .unwrap();
    let (from, to) = sel.split_once('-').unwrap();
    let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
    assert!(
        from == to && (19..=22).contains(&from),
        "a caret in `end`: {sel}"
    );
    assert_eq!(labels(&app), ["Paste", "Select All"]);
    app.choose_menu_item("Select All").unwrap();
    see(&mut app, "Sel 0-23");
    // The menu closes and stays closed; no touch handles on a desktop.
    assert!(
        app.menu().is_none(),
        "menu reopened after Select All: {:?}",
        labels(&app)
    );
    assert_eq!(handle_knobs(&app), 0, "touch handles after Select All");
}

/// The selection handles' knobs (10 points square) on screen.
fn handle_knobs(app: &Headless) -> usize {
    app.screen()
        .layout_nodes()
        .iter()
        .filter(|n| n.bounds.size == Size::new(px(10.0), px(10.0)))
        .count()
}

#[test]
fn a_read_only_editor_s_menu_copies_and_selects_all() {
    let make = || {
        let s = session(paragraphs(&[LINE]));
        s.set_editable(false);
        s
    };
    let mut app = start_session(make, Os::Linux, false, Idiom::Desktop);
    app.right_click(&format!("text:{LINE}")).unwrap();
    assert_eq!(labels(&app), ["Select All"]);
    app.choose_menu_item("Select All").unwrap();
    see(&mut app, "Sel 0-18");
    app.right_click(&format!("text:{LINE}")).unwrap();
    assert_eq!(labels(&app), ["Copy"]);
}

#[derive(Clone, PartialEq, Props)]
struct WrappedProps {
    session: Option<EditorSession>,
}

/// An editor in a view with the app's own `onContextMenu`: it counts the
/// right clicks it hears.
#[component]
fn Wrapped(props: WrappedProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let heard = signal(0);
    view()
        .child(
            view()
                .on_context_menu(move |_: &ContextMenuEvent| heard.set(heard.get() + 1))
                .child(
                    view()
                        .w(px(600.0))
                        .h(px(400.0))
                        .child(rich_editor().editor(session).size_full()),
                ),
        )
        .child(text(move || format!("App menu {}", heard.get())))
}

#[test]
fn an_app_s_menu_around_the_editor_takes_the_right_click() {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Wrapped>(move || {
            WrappedProps {
                session: Some(session(paragraphs(&[LINE]))),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:App menu 0").unwrap();
    app.right_click(&format!("text:{LINE}")).unwrap();
    see(&mut app, "App menu 1");
    // The app's listener heard it: the editor opened no menu of its own.
    assert!(app.menu().is_none());
}
