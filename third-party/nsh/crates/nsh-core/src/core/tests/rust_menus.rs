use super::*;
use crate::{
    PayloadValue, PressEvent,
    desktop::{DesktopCommand, MenuItem as Item, MenuRole},
    element::{
        Root,
        desktop::{MenuItem, popup_menu_at, set_application_menu, window},
    },
    keymap::Modifiers,
    platform::Os,
    prelude::*,
};

/// An application menu following a signal, and a context menu shown by
/// a press, which says whether Shift was held.
#[component]
fn Menus() -> impl IntoElement {
    window().id("main").title("Notes").content(menus_body)
}

#[component]
fn MenusBody() -> impl IntoElement {
    let wrap = signal(false);
    let log = signal(String::from("ready"));
    effect(move || {
        set_application_menu(vec![MenuItem::submenu(
            "View",
            [
                MenuItem::new("Word Wrap")
                    .shortcut("mod+shift+w")
                    .checked(wrap.get())
                    .on_select(move || wrap.update(|w| *w = !*w)),
                MenuItem::separator(),
                MenuItem::role(MenuRole::ToggleFullScreen),
            ],
        )]);
    });
    view()
        .child(text(move || format!("wrap {}", wrap.get())))
        .child(text(move || log.get()))
        .child(text("More").on_press(move |e: &PressEvent| {
            let shift = e.modifiers.shift;
            let closed = popup_menu_at(
                vec![MenuItem::new("Rename").on_select(move || log.set(format!("rename {shift}")))],
                e.page_position,
            );
            spawn(async move {
                closed.await;
                log.update(|l| l.push_str(" closed"));
            });
        }))
}

fn desktop(command: &MountItem) -> Option<&DesktopCommand> {
    match command {
        MountItem::Command {
            id: ROOT_ID,
            command: Command::Desktop(command),
        } => Some(command),
        _ => None,
    }
}

/// The id and checked state of the application menu's first item.
fn first_action(batch: &MountBatch) -> (u32, Option<bool>) {
    let menu = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::SetMenu(Some(items)) => Some(items.clone()),
            _ => None,
        })
        .expect("the application menu");
    let Item::Submenu { label, items, .. } = &menu[0] else {
        panic!("a submenu: {menu:?}");
    };
    assert_eq!(label, "View");
    let Item::Action(wrap) = &items[0] else {
        panic!("an action: {items:?}");
    };
    assert_eq!(wrap.label, "Word Wrap");
    // `mod` is Control off macOS.
    assert_eq!(
        wrap.shortcut,
        Some(crate::desktop::Shortcut::parse("ctrl+shift+w", false).unwrap())
    );
    let Item::Action(full) = &items[2] else {
        panic!("an action: {items:?}");
    };
    // A role's item: the platform's shortcut, nothing for the app.
    assert_eq!(
        (full.id, full.shortcut),
        (0, MenuRole::ToggleFullScreen.shortcut(false))
    );
    (wrap.id, wrap.checked)
}

/// A menu with an icon of each source Rust gives.
#[component]
fn IconMenus() -> impl IntoElement {
    const LOGO: ImageAsset = ImageAsset {
        url: "asset:/@app/logo.png",
        size: crate::geometry::Size {
            width: Points(16.0),
            height: Points(16.0),
        },
        scales: &[1.0, 2.0],
    };
    set_application_menu(vec![
        MenuItem::submenu(
            "File",
            [
                MenuItem::new("New").icon("data:image/svg+xml,%3Csvg/%3E"),
                MenuItem::new("Logo").icon(LOGO),
                MenuItem::new("Empty").icon(""),
                MenuItem::new("None"),
                MenuItem::role(MenuRole::Quit).icon("asset:/quit.svg"),
            ],
        )
        .icon("asset:/file.svg"),
    ]);
    view()
}

#[test]
fn menu_labels_follow_the_language_the_app_shows() {
    use crate::platform::{Languages, Locale};
    let labels_in = |batch: &MountBatch| {
        batch.items.iter().filter_map(desktop).find_map(|command| {
            if let DesktopCommand::SetMenuLabels(labels) = command {
                Some((**labels).clone())
            } else {
                None
            }
        })
    };
    let mut first = core();
    let mut env = crate::element::Environment {
        os: Os::MacOs,
        locale: Locale::parse("en").unwrap(),
        ..Default::default()
    };
    env.locale_settings.languages = Languages::one(env.locale);
    first.set_environment(env);
    let labels = labels_in(&first.commit().unwrap()).unwrap();
    assert_eq!(labels.label(MenuRole::Copy), "Copy");
    env.locale = Locale::parse("ja-JP").unwrap();
    env.locale_settings.languages = Languages::one(env.locale);
    first.set_environment(env);
    let labels = labels_in(&first.commit().unwrap()).unwrap();
    assert_eq!(labels.label(MenuRole::Copy), "コピー");
    assert_eq!(labels.label(MenuRole::Paste), "ペースト");
    assert_eq!(labels.edit_menu.as_deref(), Some("編集"));

    // With an English-only app dictionary, text falls back to English
    // even when all of the user's preferred languages are Japanese.
    first.set_translations(
        crate::i18n::Translations::from_json(r#"{"en":{"hello":"Hello"}}"#).unwrap(),
    );
    let labels = labels_in(&first.commit().unwrap()).unwrap();
    assert_eq!(labels.label(MenuRole::Copy), "Copy");
    assert_eq!(labels.edit_menu.as_deref(), Some("Edit"));

    // Adding Japanese translations at run time switches the menu labels
    // back to Japanese without resetting the surface.
    first.add_translations(std::collections::HashMap::from([(
        "ja".to_owned(),
        std::collections::HashMap::from([("hello".to_owned(), "こんにちは".to_owned())]),
    )]));
    let labels = labels_in(&first.commit().unwrap()).unwrap();
    assert_eq!(labels.label(MenuRole::Copy), "コピー");
    assert_eq!(labels.edit_menu.as_deref(), Some("編集"));

    // Mobile platforms use the system's own menus.
    env.os = Os::Ios;
    first.set_environment(env);
    assert!(first.commit().as_ref().and_then(labels_in).is_none());
    env.os = Os::MacOs;
    env.idiom = crate::platform::Idiom::Terminal;
    first.set_environment(env);
    assert!(first.commit().as_ref().and_then(labels_in).is_none());
}

/// The menu labels are the core's own translation of the platform's
/// standard menus, not the app setting its application menu: an app
/// without `application` gets them, in its language, and no denial.
#[test]
fn menu_labels_reach_an_app_without_the_application_capability() {
    use crate::platform::{Languages, Locale};
    let mut c = core();
    c.set_access(std::sync::Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({
            "network": { "hosts": ["*"] },
        }))
        .unwrap(),
        granted: None,
    }));
    let mut env = crate::element::Environment {
        os: Os::MacOs,
        locale: Locale::parse("ja-JP").unwrap(),
        ..Default::default()
    };
    env.locale_settings.languages = Languages::one(env.locale);
    c.set_environment(env);
    let batch = c.commit().unwrap();
    let labels = batch.items.iter().filter_map(desktop).find_map(|command| {
        if let DesktopCommand::SetMenuLabels(labels) = command {
            Some((**labels).clone())
        } else {
            None
        }
    });
    assert_eq!(labels.unwrap().label(MenuRole::Copy), "コピー");
    assert!(c.denied.is_empty(), "{:?}", c.denied);
    // The application menu itself is still what `application` grants.
    let _ = c.apply_op(Op::Command {
        id: ROOT_ID,
        command: Command::Desktop(Box::new(DesktopCommand::SetMenu(None))),
    });
    let batch = c.commit();
    assert!(
        batch
            .iter()
            .flat_map(|b| &b.items)
            .filter_map(desktop)
            .next()
            .is_none(),
        "{batch:?}"
    );
    assert_eq!(c.denied.len(), 1, "{:?}", c.denied);
}

#[test]
fn mobile_platforms_hear_the_language_the_app_shows() {
    use crate::platform::{Languages, Locale};
    let sent = |batch: Option<MountBatch>| -> Vec<String> {
        batch
            .map(|batch| {
                batch
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        MountItem::Command {
                            id: ROOT_ID,
                            command: Command::TextLocale(locale),
                        } => Some(locale.to_string()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut c = core();
    let mut env = crate::element::Environment {
        os: Os::Android,
        locale: Locale::parse("ja-JP").unwrap(),
        ..Default::default()
    };
    env.locale_settings.languages = Languages::one(env.locale);
    c.set_environment(env);
    assert_eq!(sent(c.commit()), ["ja-JP"]);
    // Another region of the same language is told; the same one is not.
    env.locale = Locale::parse("ja").unwrap();
    env.locale_settings.languages = Languages::one(env.locale);
    c.set_environment(env);
    assert_eq!(sent(c.commit()), ["ja"]);
    env.dark = true;
    c.set_environment(env);
    assert_eq!(sent(c.commit()), Vec::<String>::new());
    // An English-only app shows its text in English.
    c.set_translations(
        crate::i18n::Translations::from_json(r#"{"en":{"hello":"Hello"}}"#).unwrap(),
    );
    assert_eq!(sent(c.commit()), ["en-US"]);
    // Translations added at run time bring the user's language back.
    c.add_translations(std::collections::HashMap::from([(
        "ja".to_owned(),
        std::collections::HashMap::from([("hello".to_owned(), "こんにちは".to_owned())]),
    )]));
    assert_eq!(sent(c.commit()), ["ja"]);

    // Desktops and browsers speak states in the screen reader's words.
    for os in [Os::MacOs, Os::Linux, Os::Web] {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os,
            locale: Locale::parse("ko").unwrap(),
            ..Default::default()
        });
        assert_eq!(sent(c.commit()), Vec::<String>::new(), "{os:?}");
    }
}

fn menu_event(c: &mut Core<FakeEngine>, fields: Vec<(&'static str, PayloadValue)>) -> bool {
    c.component_event(ROOT_ID, EventKind::Menu, &EventPayload::Map(fields))
}

#[test]
fn rust_menus_run_their_items_and_presses_report_modifiers() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Menus>());
    let batch = c.commit().unwrap();
    let open = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Command {
                command: Command::Desktop(command),
                ..
            } => match &**command {
                DesktopCommand::OpenWindow(open) => Some(open.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("the window opens");
    assert_eq!(open.options.attributes.title.as_deref(), Some("Notes"));
    let (id, checked) = first_action(&batch);
    assert!(id >= 1 << 31, "views' ids are above JS's: {id}");
    assert_eq!(checked, Some(false));
    let more = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == "More" => Some(*id),
            _ => None,
        })
        .unwrap();

    // JS's ids are JS's.
    assert!(!menu_event(&mut c, vec![("id", PayloadValue::Number(1.0))]));
    // The chosen item runs; the effect sets the menu again, checked.
    assert!(menu_event(
        &mut c,
        vec![("id", PayloadValue::Number(f64::from(id)))]
    ));
    let batch = c.commit().unwrap();
    assert!(texts_of(&batch).contains(&"wrap true".to_owned()));
    let (again, checked) = first_action(&batch);
    assert_eq!(checked, Some(true));
    // The replaced menu's item no longer runs.
    assert!(menu_event(
        &mut c,
        vec![("id", PayloadValue::Number(f64::from(id)))]
    ));
    assert!(c.commit().is_none());
    assert_ne!(again, id);

    // A Shift-click shows a context menu where it was pressed.
    let press = PressEvent {
        page_position: point(px(30.0), px(40.0)),
        modifiers: Modifiers {
            shift: true,
            ..Default::default()
        },
        clicks: 1,
        ..Default::default()
    };
    assert!(c.component_event(more, EventKind::Press, &EventPayload::Press(press)));
    let batch = c.commit().unwrap();
    let (rename, at) = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::PopupMenu { items, at } => match &items[0] {
                Item::Action(a) if a.label == "Rename" => Some((a.id, *at)),
                _ => None,
            },
            _ => None,
        })
        .expect("the context menu");
    assert_eq!(at, Some(point(px(30.0), px(40.0))));
    assert!(menu_event(
        &mut c,
        vec![("id", PayloadValue::Number(f64::from(rename)))]
    ));
    // Its closing is JS's to hear too (it settles a menu JS showed).
    assert!(!menu_event(
        &mut c,
        vec![
            ("id", PayloadValue::Number(0.0)),
            ("closed", PayloadValue::Bool(true)),
        ],
    ));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut shown = Vec::new();
    while !shown.contains(&"rename true closed".to_owned()) {
        assert!(std::time::Instant::now() < end, "not closed: {shown:?}");
        c.run_component_tasks();
        if let Some(batch) = c.commit() {
            shown.extend(texts_of(&batch));
        }
    }

    // A press without Shift (or from the keyboard: no position).
    assert!(c.component_event(more, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let rename = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::PopupMenu { items, at } => {
                assert_eq!(*at, Some(point(px(0.0), px(0.0))));
                match &items[0] {
                    Item::Action(a) => Some(a.id),
                    _ => None,
                }
            }
            _ => None,
        })
        .unwrap();
    assert!(menu_event(
        &mut c,
        vec![("id", PayloadValue::Number(f64::from(rename)))]
    ));
    assert!(texts_of(&c.commit().unwrap()).contains(&"rename false".to_owned()));
}

#[test]
fn rust_menu_items_carry_their_icons() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: Os::Windows,
        ..Default::default()
    });
    c.mount_root(&Root::of::<IconMenus>());
    let batch = c.commit().unwrap();
    let menu = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::SetMenu(Some(items)) => Some(items.clone()),
            _ => None,
        })
        .expect("the application menu");
    let Item::Submenu { icon, items, .. } = &menu[0] else {
        panic!("a submenu: {menu:?}");
    };
    assert_eq!(icon.as_ref().map(|i| &*i.uri), Some("asset:/file.svg"));
    let icons: Vec<_> = items
        .iter()
        .map(|item| match item {
            Item::Action(action) => action.icon.clone(),
            other => panic!("an action: {other:?}"),
        })
        .collect();
    // A `data:` URI has its bytes in hand, as an `<Image>`'s has.
    let inline = icons[0].as_ref().expect("the data URI");
    assert_eq!(inline.data.as_deref(), Some(&b"<svg/>"[..]));
    // An asset has its size and scales.
    let logo = icons[1].as_ref().expect("the asset");
    assert_eq!(&*logo.uri, "asset:/@app/logo.png");
    assert_eq!(logo.size, Some(crate::geometry::size_pt(16.0, 16.0)));
    assert_eq!(logo.uri_for(2.0).as_ref(), "asset:/@app/logo@2x.png");
    assert_eq!(
        logo.at_pixel_ratio(2.0).uri.as_ref(),
        "asset:/@app/logo@2x.png"
    );
    assert_eq!(icons[2], None, "an empty URL is no image");
    assert_eq!(icons[3], None);
    assert_eq!(icons[4].as_ref().map(|i| &*i.uri), Some("asset:/quit.svg"));
}

/// Inline sections leave the element API expanded: items between
/// separators, their labels not shown.
#[test]
fn rust_menus_expand_inline_sections_before_the_platform() {
    #[component]
    fn InlineMenus() -> impl IntoElement {
        set_application_menu(vec![MenuItem::submenu(
            "File",
            [
                MenuItem::new("New"),
                MenuItem::submenu("Danger", [MenuItem::new("Delete"), MenuItem::new("Wipe")])
                    .inline(true),
                MenuItem::new("Quit"),
            ],
        )]);
        view().child(text("ready").on_press(move |e: &PressEvent| {
            drop(popup_menu_at(
                vec![
                    MenuItem::new("Rename"),
                    MenuItem::submenu("More", [MenuItem::new("Duplicate")]).inline(true),
                    MenuItem::new("Delete"),
                ],
                e.page_position,
            ));
        }))
    }

    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<InlineMenus>());
    let batch = c.commit().unwrap();
    let menu = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::SetMenu(Some(items)) => Some(items.clone()),
            _ => None,
        })
        .expect("the application menu");
    let Item::Submenu { items, .. } = &menu[0] else {
        panic!("a submenu: {menu:?}");
    };
    let labels: Vec<_> = items
        .iter()
        .map(|i| match i {
            Item::Separator => "—",
            Item::Action(a) => a.label.as_str(),
            Item::Submenu { label, inline, .. } => {
                assert!(!inline, "inline already expanded");
                label.as_str()
            }
        })
        .collect();
    assert_eq!(labels, ["New", "—", "Delete", "Wipe", "—", "Quit"]);

    let ready = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == "ready" => Some(*id),
            _ => None,
        })
        .unwrap();
    let press = PressEvent {
        page_position: point(px(10.0), px(20.0)),
        ..Default::default()
    };
    assert!(c.component_event(ready, EventKind::Press, &EventPayload::Press(press)));
    let batch = c.commit().unwrap();
    let popup = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::PopupMenu { items, .. } => Some(items.clone()),
            _ => None,
        })
        .expect("the context menu");
    let popup_labels: Vec<_> = popup
        .iter()
        .map(|i| match i {
            Item::Separator => "—",
            Item::Action(a) => a.label.as_str(),
            Item::Submenu { .. } => "sub",
        })
        .collect();
    assert_eq!(popup_labels, ["Rename", "—", "Duplicate", "—", "Delete"]);
}

#[test]
fn rust_menus_do_nothing_off_desktops() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: Os::Ios,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Menus>());
    let batch = c.commit().unwrap();
    assert!(!batch.items.iter().filter_map(desktop).any(|c| matches!(
        c,
        DesktopCommand::SetMenu(_) | DesktopCommand::PopupMenu { .. }
    )));
}

/// A row whose press shows a context menu, under the row's owner, and
/// a press that removes the row or brings it back. The menu's answer is
/// awaited under the component's owner, which outlives the row.
#[component]
fn RowMenu() -> impl IntoElement {
    let row = signal(true);
    let log = signal(String::from("ready"));
    let owner = crate::element::Owner::current();
    view()
        .child(text(move || log.get()))
        .child(text("Toggle row").on_press(move |_: &PressEvent| row.update(|r| *r = !*r)))
        .child(crate::element::when(row, move || {
            text("Row").on_press(move |_: &PressEvent| {
                let closed = crate::element::desktop::popup_menu(vec![
                    MenuItem::new("Open").on_select(move || log.set("open".into())),
                ]);
                owner.run(|| {
                    spawn(async move {
                        closed.await;
                        log.set("closed".into());
                    })
                });
            })
        }))
}

fn text_id(batch: &MountBatch, label: &str) -> NodeId {
    batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == label => Some(*id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text {label:?}"))
}

fn closes_popup(batch: &MountBatch) -> bool {
    batch
        .items
        .iter()
        .filter_map(desktop)
        .any(|c| matches!(c, DesktopCommand::ClosePopupMenu))
}

/// Runs the core's tasks until `label` shows.
fn wait_for_text(c: &mut Core<FakeEngine>, label: &str) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut shown = Vec::new();
    while !shown.iter().any(|t: &String| t == label) {
        assert!(std::time::Instant::now() < end, "no {label:?}: {shown:?}");
        c.run_component_tasks();
        if let Some(batch) = c.commit() {
            shown.extend(texts_of(&batch));
        }
    }
}

/// The owner that showed a context menu goes while it is open: the
/// platform is told to close it and its answer settles, and its items
/// no longer run (#4484). A menu closed before its owner goes is left
/// alone.
#[test]
fn a_context_menu_closes_when_the_owner_that_showed_it_goes() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<RowMenu>());
    let batch = c.commit().unwrap();
    let toggle = text_id(&batch, "Toggle row");
    let row = text_id(&batch, "Row");

    assert!(c.component_event(row, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let open = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::PopupMenu { items, .. } => match &items[0] {
                Item::Action(a) => Some(a.id),
                _ => None,
            },
            _ => None,
        })
        .expect("the context menu");
    assert!(!closes_popup(&batch));

    // The row goes while its menu is open: the menu closes.
    assert!(c.component_event(toggle, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(closes_popup(&batch), "the menu is closed with its row");
    wait_for_text(&mut c, "closed");
    // A choice that was on its way does nothing; the platform's own
    // report of the close finds the answer settled.
    assert!(menu_event(
        &mut c,
        vec![("id", PayloadValue::Number(f64::from(open)))]
    ));
    assert!(!menu_event(
        &mut c,
        vec![
            ("id", PayloadValue::Number(0.0)),
            ("closed", PayloadValue::Bool(true)),
        ],
    ));
    c.run_component_tasks();
    if let Some(batch) = c.commit() {
        assert!(!texts_of(&batch).contains(&"open".to_owned()));
    }

    // The row comes back and shows its menu, which the user dismisses;
    // the row going later asks the platform for nothing.
    assert!(c.component_event(toggle, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let row = text_id(&batch, "Row");
    assert!(c.component_event(row, EventKind::Press, &EventPayload::None));
    assert!(c.commit().is_some());
    assert!(!menu_event(
        &mut c,
        vec![
            ("id", PayloadValue::Number(0.0)),
            ("closed", PayloadValue::Bool(true)),
        ],
    ));
    assert!(c.component_event(toggle, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(!closes_popup(&batch), "a closed menu is not closed again");
}

/// A tray with a menu and a click, and a global shortcut, from Rust.
#[component]
fn TrayAndShortcut() -> impl IntoElement {
    let log = signal(String::from("ready"));
    crate::element::desktop::set_tray(
        crate::element::desktop::tray()
            .tooltip("Player")
            .title([
                crate::desktop::TrayTitleRun::new("Now "),
                crate::desktop::TrayTitleRun::new("playing").color(crate::color::rgb(0xd92d20)),
            ])
            .title_placement(crate::desktop::TrayTitlePlacement::Left)
            .menu([MenuItem::new("Pause").on_select(move || log.set("pause".into()))])
            .on_menu_open(move || log.set("opening".into()))
            .on_click(move |e| log.set(format!("click {}", e.bounds.is_some()))),
    );
    let taken = crate::element::desktop::register_global_shortcut("ctrl+alt+p", move || {
        log.update(|l| l.push_str(" pressed"))
    });
    spawn(async move {
        let taken = taken.await;
        log.update(|l| l.push_str(&format!(" taken {taken}")));
    });
    view().child(text(move || log.get()))
}

#[test]
fn rust_tray_and_global_shortcuts_run_their_handlers() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<TrayAndShortcut>());
    let batch = c.commit().unwrap();
    let tray = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::SetTray(Some(tray)) => Some(tray.clone()),
            _ => None,
        })
        .expect("the tray");
    assert_eq!(tray.tooltip, "Player");
    assert_eq!(
        tray.title,
        [
            crate::desktop::TrayTitleRun::new("Now "),
            crate::desktop::TrayTitleRun::new("playing").color(crate::color::rgb(0xd92d20)),
        ]
    );
    assert_eq!(
        tray.title_placement,
        crate::desktop::TrayTitlePlacement::Left
    );
    assert!(tray.click >= 1 << 31);
    let Item::Action(pause) = &tray.menu[0] else {
        panic!("an action: {:?}", tray.menu);
    };
    let global = batch
        .items
        .iter()
        .filter_map(desktop)
        .find_map(|c| match c {
            DesktopCommand::RegisterGlobalShortcut { id, shortcut } => Some((*id, *shortcut)),
            _ => None,
        })
        .expect("the global shortcut");
    assert_eq!(
        global.1,
        crate::desktop::Shortcut::parse("ctrl+alt+p", false).unwrap()
    );

    let n = |id: u32| PayloadValue::Number(f64::from(id));
    assert!(menu_event(
        &mut c,
        vec![
            ("id", n(global.0)),
            ("registered", PayloadValue::Bool(true))
        ]
    ));
    assert!(menu_event(&mut c, vec![("id", n(global.0))]));
    let mut shown = texts_of(&c.commit().unwrap());
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !shown.contains(&"ready pressed taken true".to_owned()) {
        assert!(std::time::Instant::now() < end, "not answered: {shown:?}");
        c.run_component_tasks();
        if let Some(batch) = c.commit() {
            shown.extend(texts_of(&batch));
        }
    }

    assert!(menu_event(&mut c, vec![("id", n(tray.menu_open))]));
    assert!(texts_of(&c.commit().unwrap()).contains(&"opening".to_owned()));

    assert!(menu_event(&mut c, vec![("id", n(pause.id))]));
    let batch = c.commit().unwrap();
    assert!(texts_of(&batch).contains(&"pause".to_owned()));

    let bounds = crate::geometry::Bounds::new(
        crate::geometry::point(Points(10.0), Points(0.0)),
        crate::geometry::Size {
            width: Points(24.0),
            height: Points(24.0),
        },
    );
    assert!(menu_event(
        &mut c,
        vec![
            ("id", n(tray.click)),
            ("bounds", PayloadValue::Bounds(bounds))
        ]
    ));
    let batch = c.commit().unwrap();
    assert!(texts_of(&batch).contains(&"click true".to_owned()));
}
