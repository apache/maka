use std::cell::RefCell;

use super::*;
use crate::{
    desktop::{
        DesktopCommand, OpenWindow, SizeToContent, WindowAttributes, WindowCloseCause, WindowEvent,
        WindowKind, WindowLevel, WindowRequest,
    },
    element::{
        Root,
        desktop::{OpenChange, current_window, window},
    },
    geometry::Edges,
    prelude::*,
};

thread_local! {
    static TITLE: RefCell<Option<Signal<String>>> = const { RefCell::new(None) };
    static CHANGES: RefCell<Vec<OpenChange>> = const { RefCell::new(Vec::new()) };
    static INSIDE: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[component]
fn Windows() -> impl IntoElement {
    let title = signal(String::from("Inspector"));
    TITLE.with(|t| *t.borrow_mut() = Some(title));
    let open = signal(true);
    view().child(
        window()
            .id("inspector")
            .kind(WindowKind::Panel)
            .title(move || title.get())
            .open(move || open.get())
            .on_open_change(move |e| {
                CHANGES.with(|c| c.borrow_mut().push(*e));
                open.set(e.open);
            })
            .content(|| {
                INSIDE.with(|i| *i.borrow_mut() = Some(current_window().id().to_owned()));
                text("Inspector")
            }),
    )
}

#[test]
fn window_background_follows_theme_changes_on_embedded_and_detached_roots() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Windows>());
    let batch = c.commit().unwrap();
    let inspector = window_commands(&batch)[0].0;
    for id in [ROOT_ID, inspector] {
        for color in [Some(Color(0x0b0e_14ff)), Some(Color(0xf0f2_f5ff)), None] {
            c.apply(Op::Command {
                id,
                command: Command::Desktop(Box::new(DesktopCommand::SetAttributes(Box::new(
                    WindowAttributes {
                        background_color: Some(color),
                        ..Default::default()
                    },
                )))),
            })
            .unwrap();
            let batch = c.commit().unwrap();
            assert_eq!(
                view_style_of(&batch, id).unwrap().background_color,
                color.unwrap_or(Color::TRANSPARENT)
            );
        }
    }
}

#[test]
fn a_window_shown_in_a_commit_gets_its_attributes_first() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    let desktop = |command| Op::Command {
        id: crate::ROOT_ID,
        command: Command::Desktop(Box::new(command)),
    };
    c.apply(desktop(DesktopCommand::Request(WindowRequest::Show)))
        .unwrap();
    c.apply(desktop(DesktopCommand::SetAttributes(Box::new(
        WindowAttributes {
            activate: Some(false),
            ..Default::default()
        },
    ))))
    .unwrap();
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    assert!(
        matches!(
            &commands[..],
            [
                (_, DesktopCommand::SetAttributes(a)),
                (_, DesktopCommand::Request(WindowRequest::Show)),
            ] if a.activate == Some(false)
        ),
        "{commands:?}"
    );
}

fn window_commands(batch: &MountBatch) -> Vec<(NodeId, DesktopCommand)> {
    batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id,
                command: Command::Desktop(command),
            } if command.is_window_command() => Some((*id, (**command).clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn rust_windows_open_with_their_kinds_defaults_and_send_what_changes() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Windows>());
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let [(id, DesktopCommand::OpenWindow(open))] = &commands[..] else {
        panic!("one window opens: {commands:?}");
    };
    let OpenWindow { options, .. } = &**open;
    assert_eq!(options.id, "inspector");
    assert_eq!(options.kind, WindowKind::Panel);
    // The kind's defaults arrive resolved, the app's own over them.
    let a = &options.attributes;
    assert_eq!(a.title.as_deref(), Some("Inspector"));
    assert_eq!(a.level, Some(WindowLevel::Floating));
    assert_eq!(a.taskbar, Some(false));
    assert_eq!(a.close_on_press, Some(true));
    // `current_window()` in its content is the window.
    assert_eq!(
        INSIDE.with(|i| i.borrow().clone()).as_deref(),
        Some("inspector")
    );
    // A changed title: one diff with only the title.
    {
        let _entered = c.components.runtime.enter();
        TITLE.with(|t| t.borrow().unwrap().set("Layers".into()));
    }
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    assert_eq!(
        commands,
        [(
            *id,
            DesktopCommand::SetAttributes(Box::new(WindowAttributes {
                title: Some("Layers".into()),
                ..Default::default()
            }))
        )]
    );
    // Escape closed it (its policy): the app hears why and the window's
    // root goes.
    c.component_event(
        *id,
        EventKind::Window,
        &EventPayload::Window(Box::new(WindowEvent::Closed {
            cause: WindowCloseCause::Escape,
        })),
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        CHANGES.with(|c| c.borrow().clone()),
        [OpenChange {
            open: false,
            reason: WindowCloseCause::Escape
        }]
    );
    assert!(
            batch
                .items
                .iter()
                .any(|item| matches!(item, MountItem::Remove { id: removed } | MountItem::Delete { id: removed } if removed == id)),
            "{:?}",
            batch.items
        );
}

#[component]
fn Empty() -> impl IntoElement {
    view()
}

#[test]
fn rust_open_window_opens_one_window_per_id_until_it_closes() {
    use crate::element::desktop::open_window;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    let closed = Rc::new(RefCell::new(Vec::new()));
    let doc = {
        let _entered = c.components.runtime.enter();
        let closed = closed.clone();
        open_window(
            window()
                .id("doc:1")
                .title("Doc 1")
                .on_open_change(move |e| closed.borrow_mut().push(e.reason))
                .content(|| {
                    INSIDE.with(|i| *i.borrow_mut() = Some(current_window().id().to_owned()));
                    text("Doc 1")
                }),
        )
        .expect("opens on a desktop")
    };
    assert_eq!(doc.id(), "doc:1");
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let [(id, DesktopCommand::OpenWindow(open))] = &commands[..] else {
        panic!("one window opens: {commands:?}");
    };
    assert_eq!(open.options.id, "doc:1");
    assert_eq!(
        INSIDE.with(|i| i.borrow().clone()).as_deref(),
        Some("doc:1")
    );
    // The same id again: the open window, focused, not a second one.
    let again = {
        let _entered = c.components.runtime.enter();
        open_window(window().id("doc:1").content(|| text("Other")))
    };
    assert!(again.as_ref() == Some(&doc));
    let batch = c.commit().unwrap();
    assert_eq!(
        window_commands(&batch),
        [(*id, DesktopCommand::Request(WindowRequest::Focus))]
    );
    // Its ref closes it: the app hears it and the window's root goes.
    {
        let _entered = c.components.runtime.enter();
        doc.close();
    }
    let batch = c.commit().unwrap();
    assert_eq!(*closed.borrow(), [WindowCloseCause::Close]);
    assert!(
            batch
                .items
                .iter()
                .any(|item| matches!(item, MountItem::Remove { id: removed } | MountItem::Delete { id: removed } if removed == id)),
            "{:?}",
            batch.items
        );
    // A closed ref's signals are gone; reading it is safe.
    {
        let _entered = c.components.runtime.enter();
        assert_eq!(doc.state(), None);
        assert_eq!(doc.title_bar(), Edges::default());
    }
    // Closed, the id opens a new window.
    {
        let _entered = c.components.runtime.enter();
        assert!(open_window(window().id("doc:1").content(|| text("Doc 1"))).is_some());
    }
    let batch = c.commit().unwrap();
    assert!(matches!(
        &window_commands(&batch)[..],
        [(_, DesktopCommand::OpenWindow(_))]
    ));
}

#[component]
fn SetsOwnTitle() -> impl IntoElement {
    view().child(window().id("settings").title("Static title").content(|| {
        let me = current_window();
        effect(move || {
            me.set(WindowAttributes {
                title: Some("Set in content".into()),
                ..Default::default()
            });
            me.set(WindowAttributes {
                resizable: Some(false),
                ..Default::default()
            });
        });
        text("settings")
    }))
}

// #1344: attributes a window's own content sets while it first opens
// reach the window, after the open and over its options.
#[test]
fn attributes_set_while_a_window_opens_are_kept() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<SetsOwnTitle>());
    let mut commands = window_commands(&c.commit().unwrap());
    // An effect may run in the next commit: collect both.
    if let Some(batch) = c.commit() {
        commands.extend(window_commands(&batch));
    }
    // It opens with them (or gets them right after): what it ends up with.
    let mut id = None;
    let mut merged = WindowAttributes::default();
    for (at, command) in &commands {
        match command {
            DesktopCommand::OpenWindow(open) => {
                id = Some(*at);
                merged.merge(&open.options.attributes);
            }
            DesktopCommand::SetAttributes(a) if Some(*at) == id => merged.merge(a),
            _ => {}
        }
    }
    assert!(id.is_some(), "the window opens: {commands:?}");
    assert_eq!(
        merged.title.as_deref(),
        Some("Set in content"),
        "{commands:?}"
    );
    assert_eq!(merged.resizable, Some(false), "{commands:?}");
    // Sent once: nothing more on the next commit.
    assert!(c.commit().is_none_or(|b| window_commands(&b).is_empty()));
}

fn opened_title(c: &mut Core<FakeEngine>) -> Option<String> {
    let mut title = None;
    while let Some(batch) = c.commit() {
        for (_, command) in window_commands(&batch) {
            match command {
                DesktopCommand::OpenWindow(open) => title = open.options.attributes.title,
                DesktopCommand::SetAttributes(a) if a.title.is_some() => title = a.title,
                _ => {}
            }
        }
    }
    title
}

// #2759: what the ref `open_window` returns is asked for in the same
// turn follows the opening, in order; attributes join its options.
#[test]
fn requests_made_right_after_open_window_follow_its_opening() {
    use crate::{desktop::WindowMode, element::desktop::open_window};
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    let doc = {
        let _entered = c.components.runtime.enter();
        let doc = open_window(window().id("doc").title("Static").content(|| text("doc")))
            .expect("opens on a desktop");
        doc.focus();
        doc.set(WindowAttributes {
            title: Some("Set".into()),
            ..Default::default()
        });
        doc.set_mode(WindowMode::Maximized);
        doc.focus();
        doc
    };
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let [
        (id, DesktopCommand::OpenWindow(open)),
        (focus, DesktopCommand::Request(WindowRequest::Focus)),
        (mode, DesktopCommand::Request(WindowRequest::SetMode(WindowMode::Maximized))),
        (again, DesktopCommand::Request(WindowRequest::Focus)),
    ] = &commands[..]
    else {
        panic!("opens, then its requests in order: {commands:?}");
    };
    assert_eq!([focus, mode, again], [id; 3]);
    assert_eq!(open.options.attributes.title.as_deref(), Some("Set"));
    // Sent once: a later commit does not repeat them.
    {
        let _entered = c.components.runtime.enter();
        doc.set(WindowAttributes {
            title: Some("Later".into()),
            ..Default::default()
        });
    }
    let commands = window_commands(&c.commit().unwrap());
    assert!(
        matches!(&commands[..], [(_, DesktopCommand::SetAttributes(_))]),
        "{commands:?}"
    );
    // Closed: its requests reach nothing, and the next opening of the
    // id does not inherit them.
    {
        let _entered = c.components.runtime.enter();
        doc.close();
    }
    let _ = c.commit().unwrap();
    {
        let _entered = c.components.runtime.enter();
        doc.set_mode(WindowMode::FullScreen);
        doc.focus();
    }
    assert!(c.commit().is_none_or(|b| window_commands(&b).is_empty()));
    {
        let _entered = c.components.runtime.enter();
        open_window(window().id("doc").content(|| text("doc"))).expect("opens again");
    }
    let commands = window_commands(&c.commit().unwrap());
    assert!(
        matches!(&commands[..], [(_, DesktopCommand::OpenWindow(_))]),
        "{commands:?}"
    );
}

// #1344, `open_window` and a window opened again: each opening keeps
// what its content set then, not what an earlier one did.
#[test]
fn attributes_set_while_an_opened_window_opens_are_kept_each_time() {
    use crate::element::desktop::open_window;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit();
    let open = |title: &'static str| {
        open_window(window().id("doc").title("Static").content(move || {
            let me = current_window();
            effect(move || {
                me.set(WindowAttributes {
                    title: Some(title.into()),
                    ..Default::default()
                });
            });
            text("doc")
        }))
        .expect("opens on a desktop")
    };
    let doc = {
        let _entered = c.components.runtime.enter();
        open("First")
    };
    assert_eq!(opened_title(&mut c).as_deref(), Some("First"));
    {
        let _entered = c.components.runtime.enter();
        doc.close();
    }
    let _ = opened_title(&mut c);
    {
        let _entered = c.components.runtime.enter();
        open("Second");
    }
    assert_eq!(opened_title(&mut c).as_deref(), Some("Second"));
}

#[component]
fn WithNotes() -> impl IntoElement {
    view().child(window().id("notes").content(|| text("Notes")))
}

#[test]
fn rust_open_window_finds_declared_windows_and_follows_capabilities() {
    use crate::element::desktop::open_window;
    // Off the desktops: nothing opens.
    let mut c = core();
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    {
        let _entered = c.components.runtime.enter();
        assert!(open_window(window().id("doc")).is_none());
    }
    // A `window()` in the tree with the id: focused, not a second one.
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<WithNotes>());
    let batch = c.commit().unwrap();
    let [(notes, DesktopCommand::OpenWindow(_))] = &window_commands(&batch)[..] else {
        panic!("the declared window opens");
    };
    let notes = *notes;
    {
        let _entered = c.components.runtime.enter();
        let found = open_window(window().id("notes").content(|| text("Other")));
        assert_eq!(found.as_ref().map(|w| w.id()), Some("notes"));
    }
    let batch = c.commit().unwrap();
    assert_eq!(
        window_commands(&batch),
        [(notes, DesktopCommand::Request(WindowRequest::Focus))]
    );
    // Not granted by the capabilities: nothing opens, as `Window.open`
    // throws.
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    let mut access = crate::access::Access::all();
    access.declared.windows = None;
    c.set_access(std::sync::Arc::new(access));
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    {
        let _entered = c.components.runtime.enter();
        assert!(open_window(window().id("doc")).is_none());
    }
    assert!(c.commit().is_none_or(|b| window_commands(&b).is_empty()));
}

#[test]
fn builtin_windows_need_no_window_grant_and_do_not_count_toward_max() {
    use crate::element::desktop::{open_builtin_window, open_window};
    let app = |windows: Option<crate::access::WindowsGrant>| {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os: crate::platform::Os::MacOs,
            ..Default::default()
        });
        let mut access = crate::access::Access::all();
        access.declared.windows = windows;
        c.set_access(std::sync::Arc::new(access));
        c.mount_root(&Root::of::<Empty>());
        let _ = c.commit().unwrap();
        c
    };
    // No `capabilities.windows` (most apps): the update prompt still
    // opens, and the app's own windows still do not.
    let mut c = app(None);
    {
        let _entered = c.components.runtime.enter();
        let prompt = open_builtin_window(|| open_window(window().id("nsh-updater")));
        assert!(prompt.is_some(), "NSH's own window opens without the grant");
        assert!(open_window(window().id("doc")).is_none());
    }
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let [(_, DesktopCommand::OpenWindow(open))] = &commands[..] else {
        panic!("only the prompt opens: {commands:?}");
    };
    assert_eq!(open.options.id, "nsh-updater");
    // `max: 1` with the prompt open: the app's one window still opens.
    let mut c = app(Some(crate::access::WindowsGrant {
        max: Some(1),
        ..Default::default()
    }));
    {
        let _entered = c.components.runtime.enter();
        assert!(open_builtin_window(|| open_window(window().id("nsh-updater"))).is_some());
    }
    let _ = c.commit().unwrap();
    {
        let _entered = c.components.runtime.enter();
        assert!(open_window(window().id("doc")).is_some());
        assert!(open_window(window().id("other")).is_none());
    }
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let [(_, DesktopCommand::OpenWindow(open))] = &commands[..] else {
        panic!("the app's window opens beside the prompt: {commands:?}");
    };
    assert_eq!(open.options.id, "doc");
}

thread_local! {
    static PRESSES: RefCell<Vec<(String, crate::desktop::CloseReason)>> =
        const { RefCell::new(Vec::new()) };
}

#[component]
fn ClosePresses() -> impl IntoElement {
    crate::element::desktop::main_window()
        .on_close_press(|reason| PRESSES.with(|p| p.borrow_mut().push(("main".into(), reason))));
    view().child(window().id("notes").content(|| {
        let this = current_window();
        let id = this.id().to_owned();
        this.on_close_press(move |reason| {
            PRESSES.with(|p| p.borrow_mut().push((id.clone(), reason)))
        });
        text("Notes")
    }))
}

#[test]
fn rust_listeners_hear_close_presses_of_the_main_window_and_their_own() {
    use crate::desktop::CloseReason;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<ClosePresses>());
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let [(notes, DesktopCommand::OpenWindow(_))] = &commands[..] else {
        panic!("one window opens: {commands:?}");
    };
    for (id, reason) in [
        (crate::ROOT_ID, CloseReason::CloseButton),
        (*notes, CloseReason::Shortcut),
        (crate::ROOT_ID, CloseReason::Shortcut),
    ] {
        c.component_event(
            id,
            EventKind::Window,
            &EventPayload::Window(Box::new(WindowEvent::ClosePress { reason })),
        );
        let _ = c.commit();
    }
    assert_eq!(
        PRESSES.with(|p| p.borrow().clone()),
        [
            ("main".to_owned(), CloseReason::CloseButton),
            ("notes".to_owned(), CloseReason::Shortcut),
            ("main".to_owned(), CloseReason::Shortcut),
        ]
    );
}

thread_local! {
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static KEPT: RefCell<Vec<crate::element::desktop::WindowRef>> =
        const { RefCell::new(Vec::new()) };
}

/// Records every event a window's ref tells of.
#[component]
fn HearsWindow() -> impl IntoElement {
    fn heard(what: String) {
        HEARD.with(|h| h.borrow_mut().push(what));
    }
    let this = current_window();
    KEPT.with(|k| k.borrow_mut().push(this.clone()));
    let id: Rc<str> = this.id().into();
    this.on_close_press({
        let id = id.clone();
        move |reason| heard(format!("{id} close {reason:?}"))
    });
    this.on_focus_change({
        let id = id.clone();
        move |focused| heard(format!("{id} focus {focused}"))
    });
    this.on_mode_change({
        let id = id.clone();
        move |mode, minimized| heard(format!("{id} mode {mode:?} {minimized}"))
    });
    this.on_bounds_change({
        let id = id.clone();
        move |b| heard(format!("{id} bounds {}", b.size.width.0))
    });
    this.on_display_change(move |display| heard(format!("{id} display {}", display.0)));
    text("Window")
}

/// Windows JS opened (nodes 2 and 6), each with a [`HearsWindow`].
fn js_windows_with_components() -> Core<FakeEngine> {
    HEARD.with(|h| h.borrow_mut().clear());
    KEPT.with(|k| k.borrow_mut().clear());
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    let mut registry = crate::element::Registry::new();
    registry.register::<HearsWindow>();
    c.set_components(registry);
    let mut ops = Vec::new();
    for (window, name) in [(2, "left"), (6, "right")] {
        let mut open = OpenWindow::default();
        open.options.id = name.into();
        ops.extend([
            Op::Create {
                id: window,
                tag: Tag::Modal,
            },
            Op::Command {
                id: window,
                command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
            },
            Op::Create {
                id: window + 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: window + 2,
                prop: crate::Prop::Component(std::any::type_name::<HearsWindow>().into()),
            },
            Op::Insert {
                parent: window,
                child: window + 2,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: window,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    while c.commit().is_some() {}
    assert_eq!(KEPT.with(|k| k.borrow().len()), 2);
    c
}

/// Reports `event` of window `id`: whether the core kept it from JS, and
/// what the components heard.
fn report(c: &mut Core<FakeEngine>, id: NodeId, event: WindowEvent) -> (bool, Vec<String>) {
    let taken = c.component_event(
        id,
        EventKind::Window,
        &EventPayload::Window(Box::new(event)),
    );
    (taken, HEARD.with(|h| std::mem::take(&mut *h.borrow_mut())))
}

/// A component JS places in a window hears each event of that window as one
/// in a Rust [`window`] does, and JS still gets them all.
#[test]
fn a_component_js_places_in_a_window_hears_every_event_of_it() {
    use crate::{
        desktop::{CloseReason, DisplayId, WindowMode, WindowPlacement, WindowState},
        geometry::{Bounds, point},
    };
    let mut c = js_windows_with_components();
    let bounds = |width: f32| Bounds::new(point(px(0.0), px(0.0)), size(px(width), px(100.0)));
    let mut state = WindowState::new(
        bounds(300.0),
        WindowPlacement::new(WindowMode::Normal, bounds(300.0)),
    );
    let mut heard = |event| {
        let (taken, heard) = report(&mut c, 2, event);
        assert!(!taken, "JS gets it too");
        heard
    };
    let changed = |state: &WindowState| WindowEvent::State(Box::new(*state));
    assert!(heard(changed(&state)).is_empty(), "the first is no change");
    state.focused = !state.focused;
    let focus = format!("left focus {}", state.focused);
    assert_eq!(heard(changed(&state)), [focus]);
    state.mode = WindowMode::Maximized;
    assert_eq!(heard(changed(&state)), ["left mode Maximized false"]);
    state.bounds = bounds(400.0);
    assert_eq!(heard(changed(&state)), ["left bounds 400"]);
    state.display = Some(DisplayId(7));
    assert_eq!(heard(changed(&state)), ["left display 7"]);
    for reason in [CloseReason::CloseButton, CloseReason::CloseButton] {
        assert_eq!(
            heard(WindowEvent::ClosePress { reason }),
            ["left close CloseButton"]
        );
    }
    // The main window's is not theirs, nor theirs the other window's.
    let reason = CloseReason::Shortcut;
    assert!(
        report(&mut c, ROOT_ID, WindowEvent::ClosePress { reason })
            .1
            .is_empty()
    );
    assert_eq!(
        report(&mut c, 6, WindowEvent::ClosePress { reason }).1,
        ["right close Shortcut"]
    );
}

/// A window that closes on a press is closed right after it, before the
/// next commit: the press was heard. Its ref then hears nothing.
#[test]
fn a_close_press_that_closes_a_js_window_is_heard_first() {
    use crate::desktop::CloseReason;
    let mut c = js_windows_with_components();
    let reason = CloseReason::CloseButton;
    let press = WindowEvent::ClosePress { reason };
    assert_eq!(
        report(&mut c, 2, press.clone()).1,
        ["left close CloseButton"]
    );
    let closed = WindowEvent::Closed {
        cause: WindowCloseCause::ClosePress,
    };
    assert_eq!(report(&mut c, 2, closed), (false, Vec::new()));
    let left = KEPT.with(|k| {
        let kept = k.borrow();
        kept.iter().find(|w| w.id() == "left").unwrap().clone()
    });
    let (owner, ()) = {
        let _entered = c.components.runtime.enter();
        crate::element::create_root(move || {
            left.on_close_press(|_| panic!("the window closed"));
        })
    };
    for id in [ROOT_ID, 2] {
        assert!(report(&mut c, id, press.clone()).1.is_empty());
    }
    let _entered = c.components.runtime.enter();
    owner.dispose();
}

/// JS may remove a window's node before the platform reports it closed, or
/// without such a report: its ref goes with the node, and a late report
/// keeps nothing.
#[test]
fn the_ref_of_a_js_window_goes_with_its_node() {
    let mut c = js_windows_with_components();
    let area = WindowEvent::TitleBar(crate::geometry::Edges {
        top: px(28.0),
        ..Default::default()
    });
    report(&mut c, 2, area.clone());
    assert!(c.keeps_js_window(2) && c.keeps_js_window(6));
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Release { id: 2 },
        ],
    );
    while c.commit().is_some() {}
    assert!(!c.keeps_js_window(2), "nothing is kept of it");
    report(&mut c, 2, area);
    assert!(!c.keeps_js_window(2), "nor of a late report");
    let reason = crate::desktop::CloseReason::CloseButton;
    assert_eq!(
        report(&mut c, 6, WindowEvent::ClosePress { reason }).1,
        ["right close CloseButton"]
    );
}

#[derive(Debug, Clone, PartialEq, Props)]
struct AroundWindowProps {
    children: crate::element::Prop<crate::element::Children>,
}

/// Provides a signal of its own to what JS places in it.
#[component]
fn AroundWindow(props: AroundWindowProps) -> impl IntoElement {
    crate::element::provide_context(signal(7));
    view().child(props.children)
}

/// Reads the [`AroundWindow`]'s signal as it goes.
#[component]
fn ReadsAsItGoes() -> impl IntoElement {
    let around = crate::element::use_context::<Signal<i32>>().expect("provided");
    let id = current_window().id().to_owned();
    crate::element::cleanup(move || {
        HEARD.with(|h| {
            h.borrow_mut()
                .push(format!("{id} goes, {:?}", around.try_get()))
        });
    });
    text("Window")
}

/// A component in a window JS opened goes before what the component around
/// the window made, whichever node JS releases first.
#[test]
fn what_a_js_window_shows_goes_before_the_component_around_it() {
    const AROUND: NodeId = 2;
    const WINDOW: NodeId = 4;
    const INSIDE: NodeId = 6;
    for order in [
        [AROUND, WINDOW, INSIDE],
        [WINDOW, AROUND, INSIDE],
        [INSIDE, WINDOW, AROUND],
    ] {
        HEARD.with(|h| h.borrow_mut().clear());
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os: crate::platform::Os::MacOs,
            ..Default::default()
        });
        let mut registry = crate::element::Registry::new();
        registry.register::<AroundWindow>();
        registry.register::<ReadsAsItGoes>();
        c.set_components(registry);
        let mut open = OpenWindow::default();
        open.options.id = "inner".into();
        let create = |id, tag| Op::Create { id, tag };
        let host = |id, name: &str| Op::SetProp {
            id,
            prop: crate::Prop::Component(name.into()),
        };
        let insert = |parent, child| Op::Insert {
            parent,
            child,
            before: None,
        };
        apply(
            &mut c,
            vec![
                create(AROUND, Tag::View),
                host(AROUND, std::any::type_name::<AroundWindow>()),
                create(WINDOW, Tag::Modal),
                Op::Command {
                    id: WINDOW,
                    command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
                },
                create(INSIDE, Tag::View),
                host(INSIDE, std::any::type_name::<ReadsAsItGoes>()),
                insert(WINDOW, INSIDE),
                insert(AROUND, WINDOW),
                insert(ROOT_ID, AROUND),
            ],
        );
        while c.commit().is_some() {}
        let mut ops = vec![Op::Remove {
            parent: ROOT_ID,
            child: AROUND,
        }];
        ops.extend(order.map(|id| Op::Release { id }));
        apply(&mut c, ops);
        while c.commit().is_some() {}
        assert_eq!(
            HEARD.with(|h| h.borrow().clone()),
            ["inner goes, Some(7)"],
            "{order:?}"
        );
        assert!(!c.keeps_js_window(WINDOW));
    }
}

thread_local! {
    static PLACES: std::cell::Cell<Option<Signal<i32>>> = const { std::cell::Cell::new(None) };
    static LOOKS: RefCell<Vec<Signal<i32>>> = const { RefCell::new(Vec::new()) };
}

/// What [`PlacesAgain`] provides: which placement it is.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Placement(i32);

/// Places its children again whenever [`PLACES`] changes.
#[component]
fn PlacesAgain(props: AroundWindowProps) -> impl IntoElement {
    let places = signal(0);
    PLACES.set(Some(places));
    let children = props.children;
    view().child(crate::element::dynamic(move || {
        crate::element::provide_context(Placement(places.get()));
        view().child(children)
    }))
}

/// Looks its context up when it mounts and again whenever [`LOOKS`] changes.
#[component]
fn LooksAgain() -> impl IntoElement {
    let looks = signal(0);
    LOOKS.with(|l| l.borrow_mut().push(looks));
    crate::element::cleanup(|| HEARD.with(|h| h.borrow_mut().push("gone".into())));
    crate::element::dynamic(move || {
        let look = looks.get();
        let placement = crate::element::use_context::<Placement>();
        let window = current_window().id().to_owned();
        HEARD.with(|h| {
            h.borrow_mut()
                .push(format!("{look}: {placement:?} in {window}"))
        });
        text("Looks")
    })
}

/// Each time the component around a window JS opened places its children
/// again, what mounts in the window next reads a context of its own, and
/// the one of the placement before goes: what mounted under it still finds
/// all it provided. The last goes with the node.
#[test]
fn the_contexts_of_a_js_window_go_with_its_node() {
    const AROUND: NodeId = 2;
    const WINDOW: NodeId = 4;
    HEARD.with(|h| h.borrow_mut().clear());
    LOOKS.with(|l| l.borrow_mut().clear());
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    let mut registry = crate::element::Registry::new();
    registry.register::<PlacesAgain>();
    registry.register::<LooksAgain>();
    c.set_components(registry);
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let looks = |id| {
        [
            Op::Create { id, tag: Tag::View },
            Op::SetProp {
                id,
                prop: crate::Prop::Component(std::any::type_name::<LooksAgain>().into()),
            },
            insert(WINDOW, id),
        ]
    };
    let mut open = OpenWindow::default();
    open.options.id = "inner".into();
    let mut ops = vec![
        Op::Create {
            id: AROUND,
            tag: Tag::View,
        },
        Op::SetProp {
            id: AROUND,
            prop: crate::Prop::Component(std::any::type_name::<PlacesAgain>().into()),
        },
        Op::Create {
            id: WINDOW,
            tag: Tag::Modal,
        },
        Op::Command {
            id: WINDOW,
            command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
        },
        insert(AROUND, WINDOW),
        insert(ROOT_ID, AROUND),
    ];
    // Two at once share one.
    ops.extend(looks(6));
    ops.extend(looks(8));
    apply(&mut c, ops);
    while c.commit().is_some() {}
    let heard = || HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()));
    let first = "0: Some(Placement(0)) in inner";
    assert_eq!(heard(), [first, first]);
    let mut contexts = c.js_window_contexts(WINDOW);
    assert_eq!(contexts.len(), 1);
    // However often it places them, one is kept.
    for place in 1..=3 {
        {
            let _entered = c.components.runtime.enter();
            PLACES.get().expect("made").set(place);
        }
        while c.commit().is_some() {}
        apply(&mut c, looks(8 + 2 * place as NodeId).into());
        while c.commit().is_some() {}
        assert_eq!(
            heard(),
            [format!("0: Some(Placement({place})) in inner")],
            "only the new one mounts"
        );
        let kept = c.js_window_contexts(WINDOW);
        assert_eq!(kept.len(), 1, "after placement {place}");
        contexts.extend(kept);
    }
    let live = |c: &Core<FakeEngine>| {
        let _entered = c.components.runtime.enter();
        contexts.iter().map(|o| o.is_live()).collect::<Vec<_>>()
    };
    assert_eq!(live(&c), [false, false, false, true]);
    // Those mounted under a context that went find what it provided.
    let look_again = |c: &mut Core<FakeEngine>, look: i32| {
        {
            let _entered = c.components.runtime.enter();
            LOOKS.with(|l| l.borrow().iter().for_each(|looks| looks.set(look)));
        }
        while c.commit().is_some() {}
        let mut heard = heard();
        heard.sort();
        assert_eq!(
            heard,
            [0, 0, 1, 2, 3].map(|p| format!("{look}: Some(Placement({p})) in inner"))
        );
    };
    look_again(&mut c, 1);
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: AROUND,
                child: WINDOW,
            },
            Op::Release { id: WINDOW },
        ],
    );
    while c.commit().is_some() {}
    assert_eq!(live(&c), [false; 4]);
    assert!(!c.keeps_js_window(WINDOW));
    // What JS still holds stays, and finds it too.
    look_again(&mut c, 2);
}

/// [`PlacesAgain`], but it provides nothing.
#[component]
fn PlacesAgainPlainly(props: AroundWindowProps) -> impl IntoElement {
    let places = signal(0);
    PLACES.set(Some(places));
    let children = props.children;
    view().child(crate::element::dynamic(move || {
        places.get();
        view().child(children)
    }))
}

/// A component in a window JS opened goes on with its state when what the
/// window is placed in, which provides nothing, places it again or is made
/// again, whatever mounts in the window later; under one that provides
/// something, it is made again and sees that.
#[test]
fn a_component_in_a_js_window_is_made_again_only_for_another_context() {
    const AROUND: NodeId = 2;
    const WINDOW: NodeId = 4;
    HEARD.with(|h| h.borrow_mut().clear());
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    let mut registry = crate::element::Registry::new();
    registry.register::<PlacesAgain>();
    registry.register::<PlacesAgainPlainly>();
    registry.register::<LooksAgain>();
    c.set_components(registry);
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let host = |id, name: &str| {
        [
            Op::Create { id, tag: Tag::View },
            Op::SetProp {
                id,
                prop: crate::Prop::Component(name.into()),
            },
        ]
    };
    let looks = |id| {
        let mut ops = Vec::from(host(id, std::any::type_name::<LooksAgain>()));
        ops.push(insert(WINDOW, id));
        ops
    };
    let plainly = std::any::type_name::<PlacesAgainPlainly>();
    let heard = || HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()));
    let mut open = OpenWindow::default();
    open.options.id = "inner".into();
    let mut ops = Vec::from(host(AROUND, plainly));
    ops.extend([
        Op::Create {
            id: WINDOW,
            tag: Tag::Modal,
        },
        Op::Command {
            id: WINDOW,
            command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
        },
        insert(AROUND, WINDOW),
        insert(ROOT_ID, AROUND),
    ]);
    ops.extend(looks(6));
    apply(&mut c, ops);
    while c.commit().is_some() {}
    let nothing = "0: None in inner";
    assert_eq!(heard(), [nothing]);

    // Placed again by the same one.
    {
        let _entered = c.components.runtime.enter();
        PLACES.get().expect("made").set(1);
    }
    while c.commit().is_some() {}
    apply(&mut c, looks(8));
    while c.commit().is_some() {}
    assert_eq!(heard(), [nothing], "only the new one mounts");

    // In another.
    let moved = |c: &mut Core<FakeEngine>, old, new, name: &str| {
        let mut ops = Vec::from(host(new, name));
        ops.extend([
            insert(new, WINDOW),
            insert(ROOT_ID, new),
            Op::Remove {
                parent: ROOT_ID,
                child: old,
            },
            Op::Release { id: old },
        ]);
        apply(c, ops);
        while c.commit().is_some() {}
    };
    moved(&mut c, AROUND, 20, plainly);
    apply(&mut c, looks(10));
    while c.commit().is_some() {}
    assert_eq!(heard(), [nothing], "only the new one mounts");

    // In one that provides something.
    moved(&mut c, 20, 22, std::any::type_name::<PlacesAgain>());
    let mut all = heard();
    all.sort();
    let provided = "0: Some(Placement(0)) in inner";
    assert_eq!(all, [provided, provided, provided, "gone", "gone", "gone"]);
}

/// The root's desktop commands that are not about a window.
fn app_commands(batch: &MountBatch) -> Vec<DesktopCommand> {
    batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id: crate::ROOT_ID,
                command: Command::Desktop(command),
            } if !command.is_window_command() => Some((**command).clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn quit_requests_go_to_the_app_while_it_listens() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    let first = c.commit().unwrap();
    assert_eq!(
        app_commands(&first),
        [],
        "nothing listens: quitting as before"
    );
    let heard = Rc::new(std::cell::Cell::new(0));
    let (owner, ()) = {
        let _entered = c.components.runtime.enter();
        let heard = heard.clone();
        crate::element::create_root(move || {
            crate::element::desktop::on_quit_request(move || heard.set(heard.get() + 1));
        })
    };
    let batch = c.commit().unwrap();
    assert_eq!(
        app_commands(&batch),
        [DesktopCommand::SetQuitOnRequest(false)],
        "the platform leaves quitting to the app"
    );
    // The platform reports the user's request instead of quitting.
    c.component_event(
        crate::ROOT_ID,
        EventKind::Window,
        &EventPayload::Window(Box::new(WindowEvent::QuitRequest)),
    );
    let after = c.commit();
    assert_eq!(heard.get(), 1);
    assert!(
        after.is_none_or(|b| app_commands(&b).is_empty()),
        "the app decides when to quit"
    );
    {
        let _entered = c.components.runtime.enter();
        owner.dispose();
    }
    let batch = c.commit().unwrap();
    assert_eq!(
        app_commands(&batch),
        [DesktopCommand::SetQuitOnRequest(true)],
        "without a listener quit requests quit again"
    );
}

/// A listener that quits at once answers within the request's delivery:
/// the quit is in the commit that follows it, so a platform that must
/// decide on the spot (a web page leaving) knows the answer before it
/// returns.
#[test]
fn a_quit_request_answered_at_once_quits_in_the_same_commit() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    c.commit();
    let dirty = Rc::new(std::cell::Cell::new(true));
    let _root = {
        let _entered = c.components.runtime.enter();
        let dirty = dirty.clone();
        crate::element::create_root(move || {
            crate::element::desktop::on_quit_request(move || {
                if !dirty.get() {
                    crate::element::desktop::quit();
                }
            });
        })
    };
    c.commit();
    let request = |c: &mut Core<FakeEngine>| {
        c.component_event(
            crate::ROOT_ID,
            EventKind::Window,
            &EventPayload::Window(Box::new(WindowEvent::QuitRequest)),
        );
        c.commit().map(|b| app_commands(&b)).unwrap_or_default()
    };
    assert_eq!(
        request(&mut c),
        [],
        "something to lose: the app keeps running"
    );
    dirty.set(false);
    assert_eq!(request(&mut c), [DesktopCommand::Quit]);
}

#[test]
fn the_app_hears_reopens_and_its_last_window_closing() {
    use crate::element::desktop::open_window;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    let reopens = Rc::new(Cell::new(0));
    let closes = Rc::new(Cell::new(0));
    let (owner, subscriptions) = {
        let _entered = c.components.runtime.enter();
        let reopens = reopens.clone();
        let closes = closes.clone();
        crate::element::create_root(move || {
            let reopen = crate::element::desktop::add_reopen_listener(Rc::new(move || {
                reopens.set(reopens.get() + 1);
            }));
            let closed =
                crate::element::desktop::add_last_window_closed_listener(Rc::new(move || {
                    closes.set(closes.get() + 1);
                }));
            (reopen, closed)
        })
    };
    let _ = c.commit();
    c.reopened();
    assert_eq!(reopens.get(), 1, "the app heard the reopen");
    assert_eq!(closes.get(), 0);
    // A window of the app's own goes: the app hears the last one only.
    let first = {
        let _entered = c.components.runtime.enter();
        open_window(window().id("one").content(view))
    };
    let second = {
        let _entered = c.components.runtime.enter();
        open_window(window().id("two").content(view))
    };
    assert!(first.is_some() && second.is_some(), "two windows open");
    let _ = c.commit();
    {
        let _entered = c.components.runtime.enter();
        first.as_ref().unwrap().close();
    }
    let batch = c.commit().unwrap();
    assert_eq!(closes.get(), 0, "a window is still open");
    assert!(
        app_commands(&batch).is_empty(),
        "the core's default policy leaves quitting to the engine"
    );
    {
        let _entered = c.components.runtime.enter();
        second.as_ref().unwrap().close();
    }
    let _ = c.commit();
    assert_eq!(closes.get(), 1, "the app heard its last window close");
    // The listeners that went stop hearing: the app's owner is gone.
    drop(subscriptions);
    let _ = owner;
    c.reopened();
    let _ = c.commit();
    assert_eq!(reopens.get(), 1);
    assert_eq!(closes.get(), 1);
}

#[test]
fn closing_the_last_window_quits_under_the_quit_mode() {
    use crate::element::desktop::open_window;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        ..Default::default()
    });
    c.apply(Op::Command {
        id: crate::ROOT_ID,
        command: Command::Desktop(Box::new(DesktopCommand::SetQuitMode(
            crate::desktop::QuitMode::LastWindowClosed,
        ))),
    })
    .unwrap();
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    let open = |c: &mut Core<FakeEngine>, id: &'static str| {
        let _entered = c.components.runtime.enter();
        open_window(window().id(id).content(view)).unwrap()
    };
    let first = open(&mut c, "one");
    let second = open(&mut c, "two");
    let _ = c.commit().unwrap();
    {
        let _entered = c.components.runtime.enter();
        first.close();
    }
    let batch = c.commit().unwrap();
    assert!(
        app_commands(&batch).is_empty(),
        "one window still open: no quit"
    );
    {
        let _entered = c.components.runtime.enter();
        second.close();
    }
    let batch = c.commit().unwrap();
    assert!(
        app_commands(&batch).contains(&DesktopCommand::Quit),
        "the last window went under the mode: the app quits"
    );
}

#[test]
fn closing_the_implicit_main_window_quits_unless_a_quit_mode_is_set() {
    let open_and_close = |implicit: bool, explicit_mode: Option<crate::desktop::QuitMode>| {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os: crate::platform::Os::MacOs,
            ..Default::default()
        });
        c.__set_default_quit_mode(crate::desktop::QuitMode::Platform);
        if let Some(mode) = explicit_mode {
            c.set_quit_mode(mode);
        }
        let mut open = OpenWindow {
            implicit,
            ..OpenWindow::default()
        };
        open.options.id = "main".into();
        c.apply(Op::Create {
            id: 2,
            tag: Tag::Modal,
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: crate::ROOT_ID,
            child: 2,
            before: None,
        })
        .unwrap();
        c.apply(Op::Command {
            id: 2,
            command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
        })
        .unwrap();
        let _ = c.commit().unwrap();
        c.apply(Op::Remove {
            parent: crate::ROOT_ID,
            child: 2,
        })
        .unwrap();
        let batch = c.commit().unwrap();
        app_commands(&batch).contains(&DesktopCommand::Quit)
    };

    assert!(
        open_and_close(true, None),
        "implicit main window quits on macOS when no quit mode was set"
    );
    assert!(
        !open_and_close(true, Some(crate::desktop::QuitMode::Platform)),
        "explicitly setting platform keeps macOS running even for an implicit window"
    );
    assert!(
        !open_and_close(true, Some(crate::desktop::QuitMode::Explicit)),
        "explicit quit mode keeps macOS running for an implicit window"
    );
    assert!(
        !open_and_close(false, None),
        "explicit windows keep the platform default on macOS"
    );
}

/// Rust sets the mode as TSX does (`set_quit_mode`), and the last
/// window's close follows it.
#[test]
fn a_rust_app_sets_the_quit_mode_of_its_last_window() {
    use crate::element::desktop::open_window;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    let _root = {
        let _entered = c.components.runtime.enter();
        crate::element::create_root(move || {
            crate::element::desktop::set_quit_mode(crate::desktop::QuitMode::Explicit);
        })
    };
    // The command reaches the core with this commit, which sends nothing.
    let _ = c.commit();
    let only = {
        let _entered = c.components.runtime.enter();
        open_window(window().id("only").content(view)).unwrap()
    };
    let _ = c.commit().unwrap();
    {
        let _entered = c.components.runtime.enter();
        only.close();
    }
    let batch = c.commit().unwrap();
    assert!(
        !app_commands(&batch).contains(&DesktopCommand::Quit),
        "explicit: the app keeps running with no windows"
    );
}

#[test]
fn a_last_window_listener_opens_the_next_window() {
    use crate::element::desktop::open_window;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Linux,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Empty>());
    let _ = c.commit().unwrap();
    let reopened: Rc<RefCell<Option<crate::element::desktop::WindowRef>>> =
        Rc::new(RefCell::new(None));
    let _subscription = {
        let _entered = c.components.runtime.enter();
        let reopened = reopened.clone();
        crate::element::desktop::add_last_window_closed_listener(Rc::new(move || {
            let next = open_window(window().id("next").content(view));
            *reopened.borrow_mut() = next;
        }))
    };
    let only = {
        let _entered = c.components.runtime.enter();
        open_window(window().id("only").content(view)).unwrap()
    };
    let _ = c.commit().unwrap();
    {
        let _entered = c.components.runtime.enter();
        only.close();
    }
    // The mode is explicit (the core's default): the app stays and the
    // listener's window opens in the commit after it.
    let batch = c.commit();
    assert!(
        batch
            .as_ref()
            .is_none_or(|b| !app_commands(b).contains(&DesktopCommand::Quit)),
        "the app decides: no quit"
    );
    let batch = c.commit().unwrap();
    assert!(
        window_commands(&batch).iter().any(
            |(_, c)| matches!(c, DesktopCommand::OpenWindow(open) if open.options.id == "next")
        ),
        "{:?}",
        batch.items
    );
    assert!(reopened.borrow().is_some(), "the next window is open");
}

/// Two windows the app declares, the first with nothing of its own.
#[component]
fn TwoWindows() -> impl IntoElement {
    view().child(window().id("main").content(view)).child(
        window()
            .id("aside")
            .title("Aside")
            .default_size(size(px(300.0), px(200.0)))
            .content(view),
    )
}

#[test]
fn the_first_app_window_inherits_the_launch_defaults() {
    use crate::desktop::{MainWindowOptions, WindowAttributes};
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_main_window(&MainWindowOptions {
        default_size: Some(size(px(900.0), px(600.0))),
        attributes: WindowAttributes {
            title: Some("Mail".into()),
            ..Default::default()
        },
        ..Default::default()
    });
    c.mount_root(&Root::of::<TwoWindows>());
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let open = |wanted: &str| {
        commands
            .iter()
            .find_map(|(_, c)| match c {
                DesktopCommand::OpenWindow(open) if open.options.id == wanted => {
                    Some(&open.options)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{wanted} opens: {commands:?}"))
    };
    let main = open("main");
    assert_eq!(main.default_size, Some(size(px(900.0), px(600.0))));
    assert_eq!(main.attributes.title.as_deref(), Some("Mail"));
    // The next window is the app's own: the launch defaults are for the
    // first one only.
    let aside = open("aside");
    assert_eq!(aside.default_size, Some(size(px(300.0), px(200.0))));
    assert_eq!(aside.attributes.title.as_deref(), Some("Aside"));
}

#[test]
fn a_window_replacing_the_first_one_inherits_the_launch_defaults_again() {
    use crate::desktop::{MainWindowOptions, WindowAttributes};
    let open = |c: &mut Core<FakeEngine>, node: NodeId, window_id: &str| {
        let mut open = OpenWindow::default();
        open.options.id = window_id.into();
        for op in [
            Op::Create {
                id: node,
                tag: Tag::Modal,
            },
            Op::Insert {
                parent: crate::ROOT_ID,
                child: node,
                before: None,
            },
            Op::Command {
                id: node,
                command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
            },
        ] {
            c.apply(op).unwrap();
        }
    };
    let close = |c: &mut Core<FakeEngine>, node: NodeId| {
        c.apply(Op::Remove {
            parent: crate::ROOT_ID,
            child: node,
        })
        .unwrap();
        c.apply(Op::Release { id: node }).unwrap();
    };
    // The windows a commit opens, and whether each got the defaults.
    let opened = |c: &mut Core<FakeEngine>| -> Vec<(String, bool)> {
        window_commands(&c.commit().unwrap())
            .into_iter()
            .filter_map(|(_, command)| match command {
                DesktopCommand::OpenWindow(open) => {
                    let size = open.options.default_size == Some(size(px(900.0), px(600.0)));
                    let title = open.options.attributes.title.as_deref() == Some("Mail");
                    assert_eq!(size, title, "all of the defaults or none");
                    Some((open.options.id.clone(), size))
                }
                _ => None,
            })
            .collect()
    };
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_main_window(&MainWindowOptions {
        default_size: Some(size(px(900.0), px(600.0))),
        attributes: WindowAttributes {
            title: Some("Mail".into()),
            ..Default::default()
        },
        ..Default::default()
    });
    open(&mut c, 10, "main");
    open(&mut c, 11, "aside");
    assert_eq!(
        opened(&mut c),
        [("main".to_owned(), true), ("aside".to_owned(), false)]
    );
    // Replaced within a commit, whether the closing one goes before the new
    // one opens or after; the other window has none to inherit.
    close(&mut c, 10);
    open(&mut c, 20, "main");
    close(&mut c, 11);
    open(&mut c, 21, "aside");
    assert_eq!(
        opened(&mut c),
        [("main".to_owned(), true), ("aside".to_owned(), false)]
    );
    open(&mut c, 30, "main");
    close(&mut c, 20);
    assert_eq!(opened(&mut c), [("main".to_owned(), true)]);
    // Closed for good: a window opened later under its id opens as it asks,
    // and so does one replacing that, also under the first one's node id.
    close(&mut c, 30);
    assert_eq!(opened(&mut c), []);
    open(&mut c, 30, "main");
    assert_eq!(opened(&mut c), [("main".to_owned(), false)]);
    close(&mut c, 30);
    open(&mut c, 40, "main");
    assert_eq!(opened(&mut c), [("main".to_owned(), false)]);
}

#[test]
fn the_screen_saver_launch_level_needs_a_grant_even_on_exempt_windows() {
    use crate::{
        access::{Access, Capabilities},
        desktop::{MainWindowOptions, WindowLevel},
    };

    let granted = Capabilities::from_json(&serde_json::json!({
        "windows": { "levels": ["screenSaver"] }
    }))
    .unwrap();
    for (builtin, level, declared, expected) in [
        (
            false,
            WindowLevel::AboveDock,
            Capabilities::default(),
            WindowLevel::AboveDock,
        ),
        (
            false,
            WindowLevel::ScreenSaver,
            Capabilities::default(),
            WindowLevel::Normal,
        ),
        (
            false,
            WindowLevel::ScreenSaver,
            granted,
            WindowLevel::ScreenSaver,
        ),
        (
            true,
            WindowLevel::ScreenSaver,
            Capabilities::default(),
            WindowLevel::Normal,
        ),
    ] {
        let mut c = core();
        c.set_access(Arc::new(Access {
            declared,
            granted: None,
        }));
        c.set_environment(crate::element::Environment {
            os: crate::platform::Os::MacOs,
            ..Default::default()
        });
        c.set_main_window(&MainWindowOptions {
            attributes: WindowAttributes {
                level: Some(level),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut open = OpenWindow {
            implicit: !builtin,
            ..OpenWindow::default()
        };
        open.options.builtin = builtin;
        open.options.id = "main".into();
        c.apply(Op::Create {
            id: 2,
            tag: Tag::Modal,
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: crate::ROOT_ID,
            child: 2,
            before: None,
        })
        .unwrap();
        c.apply(Op::Command {
            id: 2,
            command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
        })
        .unwrap();
        let commands = window_commands(&c.commit().unwrap());
        let level = commands
            .iter()
            .find_map(|(_, command)| match command {
                DesktopCommand::OpenWindow(window) => Some(window.options.attributes.level),
                _ => None,
            })
            .expect("the first window opens");
        assert_eq!(level, Some(expected));
    }
}

thread_local! {
    static FITTED: RefCell<Option<crate::element::desktop::WindowRef>> =
        const { RefCell::new(None) };
}

/// A first window as tall as its content, and a panel as large as its
/// content.
#[component]
fn Fitted() -> impl IntoElement {
    window().id("main").content(|| {
        current_window().set(WindowAttributes {
            size_to_content: Some(SizeToContent::Height),
            ..Default::default()
        });
        view().child(view().h(px(120.0))).child(
            window()
                .id("fitted")
                .attributes(WindowAttributes {
                    size_to_content: Some(SizeToContent::Both),
                    ..Default::default()
                })
                .content(|| {
                    FITTED.with(|f| *f.borrow_mut() = Some(current_window()));
                    view().w(px(300.0)).h(px(200.0))
                }),
        )
    })
}

#[test]
fn rust_windows_fit_their_content_and_report_their_title_bars() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    c.mount_root(&Root::of::<Fitted>());
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let fit = |w: Option<f32>, h: Option<f32>| {
        DesktopCommand::Request(WindowRequest::SetContentSize {
            width: w.map(Points),
            height: h.map(Points),
        })
    };
    // The first window: only its height, its content's.
    let open_id = |wanted: &str| {
        commands
            .iter()
            .find_map(|(id, c)| match c {
                DesktopCommand::OpenWindow(open) if open.options.id == wanted => Some(*id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{wanted} opens: {commands:?}"))
    };
    let main = open_id("main");
    let id = open_id("fitted");
    assert!(
        commands.contains(&(main, fit(None, Some(120.0)))),
        "{commands:?}"
    );
    assert!(
        commands.contains(&(id, fit(Some(300.0), Some(200.0)))),
        "{commands:?}"
    );
    // The platform sized them: nothing more to ask.
    // (A commit with nothing to mount gives no batch.)
    c.set_viewport(size(px(800.0), px(120.0)));
    if let Some(batch) = c.commit() {
        assert!(
            !window_commands(&batch)
                .iter()
                .any(|(_, c)| matches!(c, DesktopCommand::Request(_))),
            "{:?}",
            batch.items
        );
    }
    // Its title bar's area, as the platform reports it.
    let handle = FITTED
        .with(|f| f.borrow().clone())
        .expect("the panel's handle");
    {
        let _entered = c.components.runtime.enter();
        assert_eq!(handle.title_bar(), Edges::default());
    }
    let area = Edges {
        top: px(28.0),
        left: px(72.0),
        ..Default::default()
    };
    c.component_event(
        id,
        EventKind::Window,
        &EventPayload::Window(Box::new(WindowEvent::TitleBar(area))),
    );
    let _entered = c.components.runtime.enter();
    assert_eq!(handle.title_bar(), area);
}

/// Escape bound in the app root and in two windows of the app's own
/// (#1343), Mod+K app-wide from the app root; a press closes "about".
#[component]
fn WindowKeys() -> impl IntoElement {
    let main = signal(0);
    let settings = signal(0);
    let about = signal(0);
    let about_open = signal(true);
    on_key("escape", move |_| main.update(|n| *n += 1));
    on_key("mod+k", move |_| main.update(|n| *n += 10));
    view()
        .on_press(move |_: &()| about_open.set(false))
        .child(text(move || {
            format!("{} {} {}", main.get(), settings.get(), about.get())
        }))
        .child(
            window()
                .id("settings")
                .default_size(size(px(300.0), px(100.0)))
                .content(move || {
                    on_key("escape", move |_| settings.update(|n| *n += 1));
                    on_key("mod+l", move |_| settings.update(|n| *n += 100));
                    on_key_with(
                        "mod+j",
                        KeyOptions {
                            scope: KeyScope::App,
                            ..Default::default()
                        },
                        |_| {},
                    );
                    view()
                }),
        )
        .child(
            window()
                .id("about")
                .open(about_open)
                .default_size(size(px(300.0), px(100.0)))
                .content(move || {
                    on_key("escape", move |_| about.update(|n| *n += 1));
                    view()
                }),
        )
}

#[test]
fn a_shortcut_fires_only_in_the_window_that_bound_it() {
    use super::views::{root_host, texts};
    use crate::keymap::{KeyMatch, Keymap, Keystroke};
    let last_table = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Keymap(k) => Some(k.clone()),
            _ => None,
        })
    };
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    c.mount_root(&Root::of::<WindowKeys>());
    let batch = c.commit().unwrap();
    let host = root_host(&batch);
    let windows: Vec<NodeId> = window_commands(&batch)
        .iter()
        .filter(|(_, c)| matches!(c, DesktopCommand::OpenWindow(_)))
        .map(|(id, _)| *id)
        .collect();
    let [settings, about] = windows[..] else {
        panic!("two windows open: {windows:?}");
    };
    // The table may come in a later commit, once the windows' roots
    // are mounted.
    let mut table: Option<std::sync::Arc<Keymap>> = last_table(&batch);
    for _ in 0..3 {
        if let Some(b) = c.commit() {
            table = last_table(&b).or(table);
        }
    }
    let table = table.expect("a table");
    let escape = Keystroke::parse_with("escape", true).unwrap();
    let mod_k = Keystroke::parse_with("mod+k", true).unwrap();
    let tab = Keystroke::parse_with("tab", true).unwrap();
    let fired = |window: NodeId, key: Keystroke| match table.find_in(window, key, false, false) {
        KeyMatch::Fire(id) => Some(id),
        KeyMatch::None => None,
        other => panic!("{other:?}"),
    };
    let in_main = fired(ROOT_ID, escape).expect("the main window's Escape");
    let in_settings = fired(settings, escape).expect("Settings' Escape");
    let in_about = fired(about, escape).expect("About's Escape");
    assert_ne!(in_main, in_settings);
    assert_ne!(in_settings, in_about);
    assert_eq!(table.find(escape, false, false), KeyMatch::Fire(in_main));
    // Mod+K, bound in the app root, is every window's; keys no binding
    // takes go on in every window.
    let app_mod_k = fired(settings, mod_k).expect("the app's Mod+K");
    assert_eq!(fired(ROOT_ID, mod_k), Some(app_mod_k));
    assert_eq!(fired(about, mod_k), Some(app_mod_k));
    // A window's own binding stays there; an explicit app scope from
    // inside a window is every window's.
    let mod_l = Keystroke::parse_with("mod+l", true).unwrap();
    assert!(fired(settings, mod_l).is_some());
    assert_eq!(fired(ROOT_ID, mod_l), None);
    assert_eq!(fired(about, mod_l), None);
    let mod_j = Keystroke::parse_with("mod+j", true).unwrap();
    let app_mod_j = fired(ROOT_ID, mod_j).expect("the app's Mod+J");
    assert_eq!(fired(settings, mod_j), Some(app_mod_j));
    assert_eq!(fired(about, mod_j), Some(app_mod_j));
    assert_eq!(fired(about, tab), None);
    assert_eq!(fired(ROOT_ID, tab), None);
    // Each runs its own window's handler.
    let key = |id: u32| EventPayload::Value(crate::PayloadValue::Number(id as f64));
    for (id, shown) in [
        (in_settings, "0 1 0"),
        (in_main, "1 1 0"),
        (in_about, "1 1 1"),
    ] {
        assert!(c.component_event(ROOT_ID, EventKind::KeyCommand, &key(id)));
        assert_eq!(texts(&c.commit().unwrap()), [shown]);
    }
    // A closed window's binding goes with it; the app's stays.
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    let mut table = None;
    for _ in 0..3 {
        if let Some(b) = c.commit() {
            table = last_table(&b).or(table);
        }
    }
    let table = table.expect("a new table");
    assert_eq!(
        table.find_in(about, escape, false, false),
        KeyMatch::Fire(in_main)
    );
    assert_eq!(
        table.find_in(settings, escape, false, false),
        KeyMatch::Fire(in_settings)
    );
    assert_eq!(table.bindings().len(), 5);
}

/// Counts the Escapes it is bound to.
#[component]
fn EscapeCount() -> impl IntoElement {
    let count = signal(0);
    on_key("escape", move |_| count.update(|n| *n += 1));
    text(move || format!("escape {}", count.get()))
}

/// The shortcuts of a component JS places in a window of the app's own
/// (TS `<Window>`), with no Rust `window()` around it, are that window's,
/// as an `Editor`'s arrows in a `Window` are; the same component in the
/// main window keeps the main window's.
#[test]
fn a_component_js_places_in_a_window_binds_its_keys_there() {
    use super::views::texts;
    use crate::{
        element::Registry,
        keymap::{KeyMatch, Keystroke},
    };
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    let mut registry = Registry::new();
    registry.register::<EscapeCount>();
    c.set_components(registry);
    let mut open = OpenWindow::default();
    open.options.id = "panel".into();
    open.options.default_size = Some(size(px(300.0), px(100.0)));
    let component = || crate::Prop::Component(std::any::type_name::<EscapeCount>().into());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Modal,
            },
            Op::Command {
                id: 2,
                command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: component(),
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 6,
                prop: component(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let mut table = None;
    for _ in 0..3 {
        if let Some(b) = c.commit() {
            table = b
                .items
                .iter()
                .rev()
                .find_map(|i| match i {
                    MountItem::Keymap(k) => Some(k.clone()),
                    _ => None,
                })
                .or(table);
        }
    }
    let table = table.expect("a table");
    let escape = Keystroke::parse_with("escape", true).unwrap();
    let fired = |window: NodeId| match table.find_in(window, escape, false, false) {
        KeyMatch::Fire(id) => id,
        other => panic!("Escape in window {window}: {other:?}"),
    };
    let (in_panel, in_main) = (fired(2), fired(ROOT_ID));
    assert_ne!(in_panel, in_main, "each window has its own");
    let key = |id: u32| EventPayload::Value(crate::PayloadValue::Number(id as f64));
    assert!(c.component_event(ROOT_ID, EventKind::KeyCommand, &key(in_panel)));
    assert_eq!(texts(&c.commit().unwrap()), ["escape 1"]);
}

/// Binds Escape and typed characters.
#[component]
fn BindsKeys() -> impl IntoElement {
    on_key("escape", |_| {});
    crate::element::on_key_char(crate::element::KeyOptions::default(), |_| {});
    text("Panel")
}

/// The shortcuts of a component JS moves from a window it opened to
/// another are the other's from then on, whoever closes the window, whether
/// or not a Rust component is around it. Once it is gone, a change of
/// something else sends no table.
#[test]
fn the_keys_of_a_component_js_moves_out_of_a_window_follow_it() {
    use crate::{
        element::Registry,
        keymap::{KeyFocus, KeyMatch, Keymap, Keystroke, Modifiers},
    };
    const MAIN: NodeId = 2;
    const AROUND: NodeId = 4;
    const HOME: NodeId = 6;
    const POPPED: NodeId = 8;
    const PANEL: NodeId = 10;
    /// The last table sent, and how many were.
    fn tables(c: &mut Core<FakeEngine>) -> (Option<Arc<Keymap>>, usize) {
        let (mut last, mut sent) = (None, 0);
        // Bounded: a binding whose window went would send one every time.
        for batch in std::iter::from_fn(|| c.commit()).take(4) {
            for item in &batch.items {
                if let MountItem::Keymap(k) = item {
                    last = Some(k.clone());
                    sent += 1;
                }
            }
        }
        (last, sent)
    }
    for main_is_window in [false, true] {
        for around in [false, true] {
            for by_platform in [false, true] {
                let case = format!(
                    "main window of JS {main_is_window}, a component around {around}, \
                     closed by the platform {by_platform}"
                );
                let mut c = core();
                c.set_environment(crate::element::Environment {
                    os: crate::platform::Os::MacOs,
                    ..Default::default()
                });
                let mut registry = Registry::new();
                registry.register::<BindsKeys>();
                registry.register::<AroundWindow>();
                c.set_components(registry);
                let view = |id| Op::Create { id, tag: Tag::View };
                let host = |id, name: &str| Op::SetProp {
                    id,
                    prop: crate::Prop::Component(name.into()),
                };
                let insert = |parent, child| Op::Insert {
                    parent,
                    child,
                    before: None,
                };
                let opened = |id, name: &str| {
                    let mut open = OpenWindow::default();
                    open.options.id = name.into();
                    [
                        Op::Create {
                            id,
                            tag: Tag::Modal,
                        },
                        Op::Command {
                            id,
                            command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(
                                Box::new(open),
                            ))),
                        },
                    ]
                };
                let mut ops = vec![view(AROUND), view(HOME), view(PANEL)];
                if around {
                    ops.push(host(AROUND, std::any::type_name::<AroundWindow>()));
                }
                ops.push(host(PANEL, std::any::type_name::<BindsKeys>()));
                ops.extend(opened(POPPED, "popped"));
                ops.extend([
                    insert(POPPED, PANEL),
                    insert(AROUND, HOME),
                    insert(AROUND, POPPED),
                ]);
                let main = if main_is_window {
                    ops.extend(opened(MAIN, "main"));
                    ops.extend([insert(MAIN, AROUND), insert(ROOT_ID, MAIN)]);
                    MAIN
                } else {
                    ops.push(insert(ROOT_ID, AROUND));
                    ROOT_ID
                };
                apply(&mut c, ops);
                // Where each kind of binding fires: the popped window, the
                // main one, any other (an app root's binding is app-wide).
                let fires = |table: &Keymap| {
                    let escape = Keystroke::parse_with("escape", true).unwrap();
                    [POPPED, main, 99].map(|window| {
                        let key = table.find_in(window, escape, false, false);
                        let typed = table.find_typed(
                            window,
                            "a",
                            Modifiers::default(),
                            KeyFocus::default(),
                            false,
                            true,
                        );
                        (key != KeyMatch::None, typed != KeyMatch::None)
                    })
                };
                let (yes, no) = ((true, true), (false, false));
                let in_main = if main_is_window {
                    [no, yes, no]
                } else {
                    [yes; 3]
                };
                let mut table = tables(&mut c).0.expect("a table");
                assert_eq!(fires(&table), [yes, no, no], "popped out: {case}");
                if by_platform {
                    let cause = WindowCloseCause::ClosePress;
                    report(&mut c, POPPED, WindowEvent::Closed { cause });
                }
                apply(&mut c, vec![insert(HOME, PANEL)]);
                table = tables(&mut c).0.unwrap_or(table);
                assert_eq!(fires(&table), in_main, "moved back: {case}");
                apply(
                    &mut c,
                    vec![
                        Op::Remove {
                            parent: AROUND,
                            child: POPPED,
                        },
                        Op::Release { id: POPPED },
                    ],
                );
                table = tables(&mut c).0.unwrap_or(table);
                assert_eq!(fires(&table), in_main, "window gone: {case}");
                for id in [20, 22, 24] {
                    apply(&mut c, vec![view(id), insert(HOME, id)]);
                    assert_eq!(tables(&mut c).1, 0, "nothing new to send: {case}");
                }
            }
        }
    }
}

/// A popover anchored to a button and a dialog, both in a window's
/// content, below a tall view of the main window.
#[component]
fn Popups() -> impl IntoElement {
    let button = element_ref();
    view().child(view().h(px(500.0))).child(
        window()
            .id("tools")
            .default_size(size(px(300.0), px(100.0)))
            .content(move || {
                view()
                    .pl(px(20.0))
                    .pt(px(50.0))
                    .child(view().element_ref(&button).w(px(60.0)).h(px(30.0)))
                    .child(
                        overlay()
                            .anchor(&button)
                            .placement(crate::overlay::Placement::Bottom)
                            .align(crate::overlay::Align::Start)
                            .w(px(80.0))
                            .h(px(40.0))
                            .child(text("pop")),
                    )
                    .child(modal().child(text("dialog")))
            }),
    )
}

#[test]
fn rust_windows_show_their_popups_and_dialogs_in_themselves() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    c.mount_root(&Root::of::<Popups>());
    let batch = c.commit().unwrap();
    let commands = window_commands(&batch);
    let Some((window, _)) = commands
        .iter()
        .find(|(_, c)| matches!(c, DesktopCommand::OpenWindow(_)))
    else {
        panic!("the window opens: {commands:?}");
    };
    let window = *window;
    // The popover's view goes into the window's root view, placed in
    // its coordinates, whatever is above the window's node in the main
    // window: above the button, as the window (100 points tall, not the
    // main window's 600) has no room below it.
    let text_parent = |batch: &MountBatch, label: &str| {
        let id = batch.items.iter().find_map(|i| match i {
            MountItem::Text { id, text, .. } if &*text.text == label => Some(*id),
            _ => None,
        })?;
        batch.items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
            _ => None,
        })
    };
    let popover = text_parent(&batch, "pop").expect("the popover's view");
    assert!(
        batch.items.iter().any(|i| matches!(
            i,
            MountItem::Insert { parent, child, .. } if *parent == window && *child == popover
        )),
        "{:?}",
        batch.items
    );
    assert_eq!(
        frame_of(&batch, popover).map(|f| f.origin),
        Some(point(px(20.0), px(10.0)))
    );
    // The dialog shows over the window, not the main one.
    let dialog = text_parent(&batch, "dialog").expect("the dialog's root");
    let config = batch.items.iter().find_map(|i| match i {
        MountItem::ModalConfig { id, config } if *id == dialog => Some(config.clone()),
        _ => None,
    });
    assert_eq!(config.map(|c| c.window), Some(window));
    // Laid out at the window's size (its `defaultSize`) before the
    // platform reports the dialog's, not the main window's (#5124).
    assert_eq!(frame_of(&batch, dialog), Some(rect(0.0, 0.0, 300.0, 100.0)));
    // The window's own root: in the main window.
    let config = batch.items.iter().find_map(|i| match i {
        MountItem::ModalConfig { id, config } if *id == window => Some(config.clone()),
        _ => None,
    });
    assert_eq!(config.map(|c| c.window), Some(ROOT_ID));
    // The platform reports the window's size: the dialog, whose own it
    // has not reported yet, follows it.
    c.set_root_size(window, size(px(640.0), px(480.0)), Default::default());
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, dialog), Some(rect(0.0, 0.0, 640.0, 480.0)));
}

/// A dialog with a disabled button, an enabled one and a field.
#[derive(Clone, PartialEq, Props)]
struct FocusDialogProps {
    #[prop(default)]
    auto: bool,
}

#[component]
fn FocusDialog(props: FocusDialogProps) -> impl IntoElement {
    let auto = props.auto;
    view().child(view().on_press(|| {})).child(
        modal()
            .child(text("title"))
            .child(view().disabled(true).on_press(|| {}).child(text("off")))
            .child(view().on_press(|| {}).child(text("ok")))
            .child(input().auto_focus(auto)),
    )
}

fn open_focus_dialog(os: crate::platform::Os, auto: bool) -> (MountBatch, Option<NodeId>) {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    c.mount_root(&crate::element::Root::new::<FocusDialog>(move || {
        FocusDialogProps { auto }
    }));
    let batch = c.commit().unwrap();
    let ok = batch.items.iter().find_map(|i| match i {
        MountItem::Text { id, text, .. } if &*text.text == "ok" => Some(*id),
        _ => None,
    });
    let button = ok.and_then(|ok| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == ok => Some(*parent),
            _ => None,
        })
    });
    (batch, button)
}

fn focus_commands(batch: &MountBatch) -> Vec<NodeId> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command {
                id,
                command: Command::Focus,
            } => Some(*id),
            _ => None,
        })
        .collect()
}

#[test]
fn a_dialog_opening_focuses_its_first_enabled_control() {
    for os in [
        crate::platform::Os::MacOs,
        crate::platform::Os::Windows,
        crate::platform::Os::Linux,
        crate::platform::Os::Web,
    ] {
        let (batch, button) = open_focus_dialog(os, false);
        let button = button.expect("the ok button");
        assert_eq!(focus_commands(&batch), [button], "{os:?}");
    }
}

#[test]
fn a_dialog_with_an_auto_focus_field_leaves_the_focus_to_it() {
    let (batch, _) = open_focus_dialog(crate::platform::Os::MacOs, true);
    assert_eq!(input_auto_focuses(&batch), [true]);
    assert!(
        focus_commands(&batch).is_empty(),
        "{:?}",
        focus_commands(&batch)
    );
}

#[test]
fn a_dialog_on_a_phone_moves_no_focus() {
    for os in [crate::platform::Os::Ios, crate::platform::Os::Android] {
        let (batch, _) = open_focus_dialog(os, false);
        assert!(focus_commands(&batch).is_empty(), "{os:?}");
    }
}

/// A dialog that draws its panel in an overlay of its own root view,
/// next to a popover of the page holding a control.
#[component]
fn OverlayFocusDialog() -> impl IntoElement {
    view()
        .child(overlay().child(view().on_press(|| {}).child(text("page"))))
        .child(
            modal().child(
                overlay()
                    .child(text("title"))
                    .child(view().disabled(true).on_press(|| {}).child(text("off")))
                    .child(view().on_press(|| {}).child(text("ok")))
                    .child(input()),
            ),
        )
}

/// A dialog whose first control sits in a disabled view, before an
/// enabled one.
#[component]
fn DisabledGroupFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .child(
                view()
                    .disabled(true)
                    .child(view().on_press(|| {}).child(text("off")))
                    .child(input()),
            )
            .child(view().on_press(|| {}).child(text("ok"))),
    )
}

/// A dialog whose first field is disabled itself but asks for the
/// focus, before an enabled button.
#[component]
fn DirectDisabledAutoFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .child(input().disabled(true).auto_focus(true))
            .child(view().on_press(|| {}).child(text("ok"))),
    )
}

/// A dialog whose first field is in a disabled view and asks for the
/// focus, before an enabled button.
#[component]
fn GroupDisabledAutoFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .child(view().disabled(true).child(input().auto_focus(true)))
            .child(view().on_press(|| {}).child(text("ok"))),
    )
}

/// A dialog whose first field asks for the focus but is no keyboard
/// stop, before an enabled button.
#[component]
fn UnfocusableAutoFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .child(input().focusable(false).auto_focus(true))
            .child(view().on_press(|| {}).child(text("ok"))),
    )
}

/// A dialog in a disabled view, its field asking for the focus.
#[component]
fn DisabledOutsideModalAutoFocusDialog() -> impl IntoElement {
    view()
        .disabled(true)
        .child(modal().child(input().auto_focus(true)))
}

/// A dialog itself disabled, with an enabled-looking button in it.
#[component]
fn DisabledRootFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .disabled(true)
            .child(view().on_press(|| {}).child(text("ok"))),
    )
}

/// A dialog with a pressable inline text span before an enabled button.
#[component]
fn InlineSpanFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .child(text("Read ").child(text("terms").on_press(|| {})))
            .child(view().on_press(|| {}).child(text("ok"))),
    )
}

/// A dialog whose only control is after a hidden overlay of its own
/// holding another.
#[component]
fn HiddenOverlayFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .child(
                overlay()
                    .hidden()
                    .child(view().on_press(|| {}).child(text("hidden"))),
            )
            .child(view().on_press(|| {}).child(text("ok"))),
    )
}

/// The view holding text `label` in `batch`.
fn text_parent(batch: &MountBatch, label: &str) -> Option<NodeId> {
    let id = batch.items.iter().find_map(|i| match i {
        MountItem::Text { id, text, .. } if &*text.text == label => Some(*id),
        _ => None,
    })?;
    batch.items.iter().find_map(|i| match i {
        MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
        _ => None,
    })
}

/// The `autoFocus` flags the batch gives its inputs.
fn input_auto_focuses(batch: &MountBatch) -> Vec<bool> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Input { config, .. } => Some(config.auto_focus),
            _ => None,
        })
        .collect()
}

/// The first batch of a macOS dialog-focus fixture.
fn dialog_focus_batch(root: &Root) -> MountBatch {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    c.mount_root(root);
    c.commit().unwrap()
}

#[test]
fn a_dialog_drawn_in_its_own_overlay_focuses_its_first_control() {
    for os in [
        crate::platform::Os::MacOs,
        crate::platform::Os::Windows,
        crate::platform::Os::Linux,
        crate::platform::Os::Web,
    ] {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os,
            ..Default::default()
        });
        c.set_viewport(size(px(800.0), px(600.0)));
        c.mount_root(&Root::of::<OverlayFocusDialog>());
        let batch = c.commit().unwrap();
        let ok = text_parent(&batch, "ok").expect("the ok button");
        assert_eq!(focus_commands(&batch), [ok], "{os:?}");
    }
}

#[test]
fn a_dialog_passes_over_the_controls_of_a_disabled_view() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    c.mount_root(&Root::of::<DisabledGroupFocusDialog>());
    let batch = c.commit().unwrap();
    let ok = text_parent(&batch, "ok").expect("the ok button");
    assert_eq!(focus_commands(&batch), [ok]);
}

#[test]
fn a_dialog_passes_over_a_disabled_auto_focus_field() {
    for root in [
        Root::of::<DirectDisabledAutoFocusDialog>(),
        Root::of::<GroupDisabledAutoFocusDialog>(),
    ] {
        let batch = dialog_focus_batch(&root);
        assert_eq!(input_auto_focuses(&batch), [false]);
        let ok = text_parent(&batch, "ok").expect("the ok button");
        assert_eq!(focus_commands(&batch), [ok]);
    }
}

/// The app's `focus()` of a disabled field goes nowhere, so the dialog's
/// first control takes the focus as if it had not asked.
#[test]
fn a_dialog_passes_over_a_disabled_field_the_app_focuses() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    // A dialog (2) with a disabled field (3) before another (4).
    for (id, parent, tag) in [
        (2, ROOT_ID, Tag::Modal),
        (3, 2, Tag::Input),
        (4, 2, Tag::Input),
    ] {
        c.apply(Op::Create { id, tag }).unwrap();
        c.apply(Op::Insert {
            parent,
            child: id,
            before: None,
        })
        .unwrap();
    }
    c.apply(Op::SetProp {
        id: 3,
        prop: crate::ops::Prop::Native(crate::NativeProp::Disabled(true)),
    })
    .unwrap();
    c.apply(Op::Command {
        id: 3,
        command: Command::Focus,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(focus_commands(&batch), [4]);
}

#[test]
fn a_dialog_passes_over_an_unfocusable_auto_focus_field() {
    let batch = dialog_focus_batch(&Root::of::<UnfocusableAutoFocusDialog>());
    assert_eq!(input_auto_focuses(&batch), [false]);
    let ok = text_parent(&batch, "ok").expect("the ok button");
    assert_eq!(focus_commands(&batch), [ok]);
}

#[test]
fn a_disabled_view_outside_a_dialog_does_not_consume_its_auto_focus() {
    let batch = dialog_focus_batch(&Root::of::<DisabledOutsideModalAutoFocusDialog>());
    assert_eq!(input_auto_focuses(&batch), [true]);
    assert!(focus_commands(&batch).is_empty());
}

#[test]
fn a_disabled_dialog_focuses_no_control_as_it_opens() {
    let batch = dialog_focus_batch(&Root::of::<DisabledRootFocusDialog>());
    assert!(text_parent(&batch, "ok").is_some(), "the ok button");
    assert!(focus_commands(&batch).is_empty(), "{:?}", batch.items);
}

#[test]
fn a_dialog_passes_over_a_pressable_inline_text_span() {
    let batch = dialog_focus_batch(&Root::of::<InlineSpanFocusDialog>());
    let ok = text_parent(&batch, "ok").expect("the ok button");
    assert_eq!(focus_commands(&batch), [ok]);
}

#[test]
fn a_dialog_passes_over_its_hidden_overlays() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(800.0), px(600.0)));
    c.mount_root(&Root::of::<HiddenOverlayFocusDialog>());
    let batch = c.commit().unwrap();
    let ok = text_parent(&batch, "ok").expect("the ok button");
    assert_eq!(focus_commands(&batch), [ok]);
}

/// A dialog that leaves the keyboard focus where it is as it opens.
#[component]
fn QuietFocusDialog() -> impl IntoElement {
    view().child(
        modal()
            .auto_focus(false)
            .child(view().on_press(|| {}).child(text("ok")))
            .child(input()),
    )
}

#[test]
fn a_dialog_without_auto_focus_moves_no_focus_as_it_opens() {
    for os in [
        crate::platform::Os::MacOs,
        crate::platform::Os::Windows,
        crate::platform::Os::Linux,
        crate::platform::Os::Web,
    ] {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os,
            ..Default::default()
        });
        c.set_viewport(size(px(800.0), px(600.0)));
        c.mount_root(&Root::of::<QuietFocusDialog>());
        let batch = c.commit().unwrap();
        assert!(text_parent(&batch, "ok").is_some(), "{os:?}: the ok button");
        assert!(focus_commands(&batch).is_empty(), "{os:?}");
    }
}

#[test]
fn main_windows_that_restore_their_bounds_keep_their_placement() {
    use crate::desktop::{MainWindowOptions, WindowMode, WindowPlacement, WindowState};
    let mut c = core();
    c.set_main_window(&MainWindowOptions {
        restore_bounds: true,
        ..Default::default()
    });
    let bounds =
        crate::geometry::Bounds::new(point(px(40.0), px(60.0)), size(px(640.0), px(480.0)));
    let placement = WindowPlacement::new(WindowMode::Maximized, bounds);
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        window_state: Some(WindowState::new(bounds, placement)),
        ..Default::default()
    });
    let kept = {
        let _entered = c.components.runtime.enter();
        crate::storage::Storage::get_item("nsh.window:main")
    };
    let kept: WindowPlacement = serde_json::from_str(&kept.expect("kept")).unwrap();
    assert_eq!(kept, placement);
}

#[test]
fn hidden_main_windows_keep_the_placement_the_user_left() {
    use crate::desktop::{MainWindowOptions, WindowMode, WindowPlacement, WindowState};
    let mut c = core();
    let kept = |c: &Core<FakeEngine>| {
        let _entered = c.components.runtime.enter();
        crate::storage::Storage::get_item("nsh.window:main")
            .map(|json| serde_json::from_str::<WindowPlacement>(&json).unwrap())
    };
    let state = |x: f32, mode: WindowMode, visible: bool| {
        let bounds =
            crate::geometry::Bounds::new(point(px(x), px(60.0)), size(px(640.0), px(480.0)));
        let mut state = WindowState::new(bounds, WindowPlacement::new(mode, bounds));
        state.visible = visible;
        state
    };
    let report = |c: &mut Core<FakeEngine>, state: WindowState| {
        c.set_environment(crate::element::Environment {
            os: crate::platform::Os::MacOs,
            window_state: Some(state),
            ..Default::default()
        });
    };
    // Hidden since launch, in Normal mode
    // until it shows in the mode it opens in: nothing kept yet, so the
    // placement of the last run stays.
    report(&mut c, state(0.0, WindowMode::Normal, false));
    c.set_main_window(&MainWindowOptions {
        restore_bounds: true,
        ..Default::default()
    });
    report(&mut c, state(10.0, WindowMode::Normal, false));
    assert_eq!(kept(&c), None);
    let maximized = state(40.0, WindowMode::Maximized, true);
    report(&mut c, maximized);
    assert_eq!(kept(&c), Some(maximized.placement));
    // Shown, it is where the user left it, hidden too: a window hidden
    // right after a resize reports its new size only then (a tray
    // app's close).
    let resized = state(40.0, WindowMode::Normal, false);
    report(&mut c, resized);
    assert_eq!(kept(&c), Some(resized.placement));

    // The app host never shows, `defaultVisible` or not: it keeps no
    // placement of its own. The first app window's placement is kept
    // under its own id.
    let mut c = core();
    c.set_main_window(&MainWindowOptions {
        restore_bounds: true,
        ..Default::default()
    });
    let hidden = state(80.0, WindowMode::Normal, false);
    report(&mut c, hidden);
    assert_eq!(kept(&c), None);
}

/// `nsh.json`'s `"window"` and the app's own `set` reach the main
/// window where the surface has one: the desktops', and a browser's
/// page (its title). A phone's surface is a view in its app's screen:
/// nothing is sent there for its platform to refuse.
#[test]
fn main_window_attributes_go_where_the_surface_has_a_window() {
    use crate::{
        desktop::{MainWindowOptions, TitleBarStyle},
        platform::Os,
    };
    let options = MainWindowOptions::from_json(
            &serde_json::from_str::<crate::JsonValue>(
                r#"{"title":"Notes","titleBar":{"style":"hidden","height":40},"minSize":{"width":360,"height":480},"restoreBounds":true}"#,
            )
            .unwrap(),
        )
        .unwrap();
    let sent = |c: &mut Core<FakeEngine>| -> Vec<WindowAttributes> {
        c.commit()
            .map(|batch| batch.items)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| match item {
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Desktop(command),
                } => match *command {
                    DesktopCommand::SetAttributes(attributes) => Some(*attributes),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    for os in [
        Os::MacOs,
        Os::Windows,
        Os::Linux,
        Os::Web,
        Os::Ios,
        Os::Android,
    ] {
        let mut c = core();
        c.set_environment(crate::element::Environment {
            os,
            ..Default::default()
        });
        c.set_main_window(&options);
        let launch = sent(&mut c);
        let title = WindowAttributes {
            title: Some("Inbox".to_owned()),
            ..Default::default()
        };
        let _ = c.apply_op(Op::Command {
            id: ROOT_ID,
            command: Command::Desktop(Box::new(DesktopCommand::SetAttributes(Box::new(title)))),
        });
        let set = sent(&mut c);
        if os.is_desktop() || os == Os::Web {
            assert_eq!(launch.len(), 1, "{os:?}");
            assert_eq!(launch[0].title.as_deref(), Some("Notes"), "{os:?}");
            assert!(
                launch[0]
                    .title_bar
                    .is_some_and(|t| t.style == TitleBarStyle::Hidden),
                "{os:?}"
            );
            assert_eq!(set.len(), 1, "{os:?}");
            assert_eq!(set[0].title.as_deref(), Some("Inbox"), "{os:?}");
        } else {
            assert!(launch.is_empty(), "{os:?}: {launch:?}");
            assert!(set.is_empty(), "{os:?}: {set:?}");
        }
    }
}

/// nsh.json's `"window"` belongs to the host that reads it, not to the
/// app's capabilities: an app that declares capabilities without
/// `application` still gets its launch window attributes. Its own sets
/// of the main window still need `application`.
#[test]
fn launch_window_defaults_apply_without_the_application_capability() {
    use crate::desktop::{MainWindowOptions, WindowAttributes};
    let mut c = core();
    let access = |application: bool| {
        std::sync::Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&serde_json::json!({
                "application": application,
            }))
            .unwrap(),
            granted: None,
        })
    };
    c.set_access(access(false));
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_main_window(&MainWindowOptions {
        attributes: WindowAttributes {
            title: Some("Notes".into()),
            ..Default::default()
        },
        ..Default::default()
    });
    let sent = |c: &mut Core<FakeEngine>| -> Vec<WindowAttributes> {
        c.commit()
            .map(|batch| batch.items)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| match item {
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Desktop(command),
                } => match *command {
                    DesktopCommand::SetAttributes(attributes) => Some(*attributes),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    let launch = sent(&mut c);
    assert_eq!(launch.len(), 1, "{launch:?}");
    assert_eq!(launch[0].title.as_deref(), Some("Notes"));
    // The app's own set of the main window is what `application` grants.
    let set = |c: &mut Core<FakeEngine>| {
        let _ = c.apply_op(Op::Command {
            id: ROOT_ID,
            command: Command::Desktop(Box::new(DesktopCommand::SetAttributes(Box::new(
                WindowAttributes {
                    title: Some("Inbox".into()),
                    ..Default::default()
                },
            )))),
        });
    };
    set(&mut c);
    assert!(sent(&mut c).is_empty(), "without `application`");
    c.set_access(access(true));
    set(&mut c);
    let granted = sent(&mut c);
    assert_eq!(granted.len(), 1, "{granted:?}");
    assert_eq!(granted[0].title.as_deref(), Some("Inbox"));
}

/// Every window request the app root's ref takes, and an attribute it
/// sets and an attention request it asks for.
#[component]
fn AppRootRef() -> impl IntoElement {
    use crate::{
        desktop::{WindowAttributes, WindowMode},
        element::desktop::main_window,
    };
    let main = main_window();
    main.show();
    main.hide();
    main.focus();
    main.minimize();
    main.restore();
    main.set_mode(WindowMode::Maximized);
    main.close();
    main.request_attention(false);
    main.set(WindowAttributes {
        title: Some("App".into()),
        ..Default::default()
    });
    view()
}

/// The app root's ref is not a user window: its window requests reach no
/// platform command, so they cannot present or close the hidden host.
/// Its attributes and its attention request are the app's and still
/// reach the platform.
#[test]
fn app_root_window_requests_do_nothing() {
    use crate::{
        desktop::{DesktopCommand, WindowRequest},
        platform::Os,
    };
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: Os::Windows,
        ..Default::default()
    });
    c.mount_root(&Root::of::<AppRootRef>());
    let sent: Vec<DesktopCommand> = c
        .commit()
        .map(|batch| batch.items)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id: ROOT_ID,
                command: Command::Desktop(command),
            } => match *command {
                command @ (DesktopCommand::Request(_) | DesktopCommand::SetAttributes(_)) => {
                    Some(command)
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    let allowed = |command: &DesktopCommand| {
        matches!(
            command,
            DesktopCommand::SetAttributes(_)
                | DesktopCommand::Request(WindowRequest::RequestAttention { .. })
        )
    };
    assert!(sent.iter().all(allowed), "{sent:?}");
    assert!(
        sent.iter().any(|command| matches!(
            command,
            DesktopCommand::Request(WindowRequest::RequestAttention { .. })
        )),
        "{sent:?}"
    );
    assert!(
        sent.iter().any(|command| matches!(
            command,
            DesktopCommand::SetAttributes(attributes) if attributes.title.as_deref() == Some("App")
        )),
        "{sent:?}"
    );
}

/// A window with no size of the app's, and one with a `defaultSize`,
/// each filled by a view.
#[component]
fn Sized() -> impl IntoElement {
    view()
        .child(window().id("unsized").content(|| {
            view()
                .flex_grow(1.0)
                .child(view().w(px(200.0)).h(px(100.0)))
        }))
        .child(
            window()
                .id("document")
                .default_size(size(px(640.0), px(560.0)))
                .content(|| view().flex_grow(1.0)),
        )
}

#[test]
fn window_roots_are_laid_out_at_their_own_size() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(1100.0), px(820.0)));
    c.mount_root(&Root::of::<Sized>());
    let batch = c.commit().unwrap();
    let opened: Vec<(NodeId, String)> = window_commands(&batch)
        .into_iter()
        .filter_map(|(id, c)| match c {
            DesktopCommand::OpenWindow(open) => Some((id, open.options.id.clone())),
            _ => None,
        })
        .collect();
    let id_of = |name: &str| {
        opened
            .iter()
            .find(|(_, n)| n == name)
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("{name} opens: {opened:?}"))
    };
    let (free_size, document) = (id_of("unsized"), id_of("document"));
    let main = rect(0.0, 0.0, 1100.0, 820.0);
    // Never the main window's size: the size it opens at, or its
    // content's until the platform tells.
    assert_eq!(
        frame_of(&batch, document),
        Some(rect(0.0, 0.0, 640.0, 560.0))
    );
    let first = frame_of(&batch, free_size).expect("the window root's frame");
    assert_ne!(first, main);
    assert_eq!(first.size, size(px(200.0), px(100.0)));
    // The platform reports their sizes: laid out at them, and again
    // at each new one.
    c.set_root_size(free_size, size(px(500.0), px(400.0)), EdgeInsets::default());
    c.set_root_size(document, size(px(700.0), px(600.0)), EdgeInsets::default());
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, free_size),
        Some(rect(0.0, 0.0, 500.0, 400.0))
    );
    assert_eq!(
        frame_of(&batch, document),
        Some(rect(0.0, 0.0, 700.0, 600.0))
    );
    c.set_root_size(free_size, size(px(520.0), px(300.0)), EdgeInsets::default());
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, free_size),
        Some(rect(0.0, 0.0, 520.0, 300.0))
    );
}

/// A plain dialog next to a window of the app's own.
#[component]
fn DialogBesideWindow() -> impl IntoElement {
    view()
        .child(
            view()
                .p(px(30.0))
                .child(modal().child(text("plain dialog"))),
        )
        .child(window().id("side").content(|| text("side")))
}

#[test]
fn plain_dialog_roots_fill_the_main_window() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.set_viewport(size(px(1100.0), px(820.0)));
    c.mount_root(&Root::of::<DialogBesideWindow>());
    let batch = c.commit().unwrap();
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id, text, .. } if &*text.text == "plain dialog" => Some(*id),
            _ => None,
        })
        .expect("the dialog's text");
    let dialog = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == text => Some(*parent),
            _ => None,
        })
        .expect("the dialog's root");
    // The main window's size, wherever its node is, a window of the
    // app's own open or not; its window is the main one.
    assert_eq!(
        frame_of(&batch, dialog),
        Some(rect(0.0, 0.0, 1100.0, 820.0))
    );
    let config = batch.items.iter().find_map(|i| match i {
        MountItem::ModalConfig { id, config } if *id == dialog => Some(config.clone()),
        _ => None,
    });
    assert_eq!(config.map(|c| c.window), Some(ROOT_ID));
    // The main window resized: so is it.
    c.set_viewport(size(px(900.0), px(700.0)));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, dialog), Some(rect(0.0, 0.0, 900.0, 700.0)));
}

#[test]
fn rust_windows_render_nothing_off_desktops() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Ios,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Windows>());
    let batch = c.commit().unwrap();
    assert!(window_commands(&batch).is_empty());
}
