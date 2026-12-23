use std::cell::Cell;

use super::*;
use crate::{
    desktop::{DesktopCommand, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowEvent},
    element::{
        Root,
        desktop::{current_window, quit, restart, title_bar, window},
    },
    geometry::{Edges, Points},
    prelude::*,
};

thread_local! {
    static DRAG: Cell<Option<Signal<bool>>> = const {Cell::new(None)};
    static READS: Cell<u32> = const {Cell::new(0)};
}

#[component]
fn Chrome() -> impl IntoElement {
    window().id("main").title("Chrome").content(chrome_body)
}

#[component]
fn ChromeBody() -> impl IntoElement {
    let window = current_window();
    window.set(WindowAttributes {
        title_bar: Some(TitleBarOptions {
            style: TitleBarStyle::Hidden,
            height: Some(px(42.0)),
            ..Default::default()
        }),
        ..Default::default()
    });
    let drag = signal(true);
    DRAG.set(Some(drag));
    view()
        .window_drag(move || drag.get())
        .child(text(move || {
            READS.set(READS.get() + 1);
            let area = title_bar();
            format!("{} {} {}", area.top.0, area.left.0, area.right.0)
        }))
        .child(
            text("Close window")
                .window_drag(false)
                .on_press(move |_: &()| window.close()),
        )
        .child(text("Quit").on_press(|_: &()| quit()))
        .child(text("Restart").on_press(|_: &()| restart()))
}

/// Commits until a text shows `wanted`: an update may land in a later
/// commit than the event that caused it.
fn commit_showing(c: &mut Core<FakeEngine>, wanted: &str) -> bool {
    for _ in 0..3 {
        let Some(batch) = c.commit() else { continue };
        if batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Text { text, .. } if text.text == wanted))
        {
            return true;
        }
    }
    false
}

#[test]
fn rust_title_bar_commands_and_reactive_drag_props_reach_the_platform() {
    let mut c = core();
    READS.set(0);
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<Chrome>());
    let batch = c.commit().unwrap();
    // The window opens with the attributes its content set while it
    // first rendered (the effect may land in the next commit).
    let mut commands: Vec<(crate::NodeId, DesktopCommand)> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id,
                command: Command::Desktop(command),
            } => Some((*id, (**command).clone())),
            _ => None,
        })
        .collect();
    if let Some(next) = c.commit() {
        commands.extend(next.items.iter().filter_map(|item| match item {
            MountItem::Command {
                id,
                command: Command::Desktop(command),
            } => Some((*id, (**command).clone())),
            _ => None,
        }));
    }
    let mut window = None;
    let mut merged = WindowAttributes::default();
    for (at, command) in &commands {
        match command {
            DesktopCommand::OpenWindow(open) => {
                window = Some(*at);
                merged.merge(&open.options.attributes);
            }
            DesktopCommand::SetAttributes(a) if Some(*at) == window => merged.merge(a),
            _ => {}
        }
    }
    let window = window.expect("the window opens");
    assert!(
        merged
            .title_bar
            .is_some_and(|t| t.style == TitleBarStyle::Hidden && t.height == Some(px(42.0)))
    );
    let header = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewProps { id, props } if props.window_drag == Some(true) => Some(*id),
            _ => None,
        })
        .unwrap();
    let close = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == "Close window" => Some(*id),
            _ => None,
        })
        .unwrap();
    assert!(batch.items.iter().any(|item| matches!(item, MountItem::ViewProps {id, props} if *id == close && props.window_drag == Some(false))));
    let quit_button = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == "Quit" => Some(*id),
            _ => None,
        })
        .unwrap();
    let restart_button = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == "Restart" => Some(*id),
            _ => None,
        })
        .unwrap();
    // Its title bar area starts empty: the platform reports it.
    assert!(
        batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Text {text, .. } if text.text == "0 0 0"))
    );
    let area = |top: f32, left: f32, right: f32| Edges {
        top: Points(top),
        left: Points(left),
        right: Points(right),
        bottom: Points(0.0),
    };
    c.component_event(
        window,
        EventKind::Window,
        &EventPayload::Window(Box::new(WindowEvent::TitleBar(area(42.0, 78.0, 0.0)))),
    );
    assert!(commit_showing(&mut c, "42 78 0"));
    {
        let _entered = c.components.runtime.enter();
        DRAG.get().unwrap().set(false);
    }
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|item| matches!(item, MountItem::ViewProps {id, props} if *id == header && props.window_drag == Some(false))));
    assert!(
        !batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Create { .. }))
    );
    let reads = READS.get();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        dark: true,
        ..Default::default()
    });
    assert!(c.commit().is_none());
    assert_eq!(
        READS.get(),
        reads,
        "other environment changes do not rerun title_bar readers"
    );
    c.component_event(
        window,
        EventKind::Window,
        &EventPayload::Window(Box::new(WindowEvent::TitleBar(area(42.0, 0.0, 138.0)))),
    );
    assert!(commit_showing(&mut c, "42 0 138"));
    c.component_event(
        window,
        EventKind::Window,
        &EventPayload::Window(Box::new(WindowEvent::TitleBar(Edges::default()))),
    );
    assert!(commit_showing(&mut c, "0 0 0"));
    // Quitting is a command of its own: the platform ends the app's run,
    // not only its window.
    assert!(c.component_event(quit_button, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    let sent: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id: crate::ROOT_ID,
                command: Command::Desktop(command),
            } => Some(&**command),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [&DesktopCommand::Quit]);
    // Restarting too: the platform quits, then starts the app again.
    assert!(c.component_event(restart_button, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|item| matches!(item, MountItem::Command {id: crate::ROOT_ID, command: Command::Desktop(command)} if **command == DesktopCommand::Restart)));
    // Closing a window of the app's own removes its root: the platform
    // closes the native window when it goes.
    assert!(c.component_event(close, EventKind::Press, &EventPayload::None));
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|item| matches!(
        item,
        MountItem::Remove { id } | MountItem::Delete { id } if *id == window
    )));
}

thread_local! {
    static WINDOW_ROOT: Cell<f32> = const { Cell::new(-1.0) };
}

#[component]
fn MeasuredWindow() -> impl IntoElement {
    window()
        .id("notes")
        .title("Notes")
        .content(measured_window_body)
}

#[component]
fn MeasuredWindowBody() -> impl IntoElement {
    let me = element_ref();
    crate::element::watch_measure(
        move || me.node(),
        |_: &crate::Measurement, root: crate::Size<crate::Points>| WINDOW_ROOT.set(root.width.0),
    );
    view().element_ref(&me).w(px(40.0)).h(px(20.0))
}

#[test]
fn a_measure_watch_in_a_window_hears_the_width_of_its_content_as_laid_out() {
    WINDOW_ROOT.set(-1.0);
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    c.mount_root(&Root::of::<MeasuredWindow>());
    let mut window = None;
    for _ in 0..3 {
        let Some(batch) = c.commit() else { continue };
        for item in &batch.items {
            if let MountItem::Command {
                id,
                command: Command::Desktop(command),
            } = item
                && matches!(**command, DesktopCommand::OpenWindow(_))
            {
                window = Some(*id);
            }
        }
    }
    let window = window.expect("the window opens");
    // The platform lays the window's content out at its size: the
    // surface's (320 wide) is not the window's.
    for width in [640.0, 500.0] {
        c.set_root_size(window, size_pt(width, 480.0), EdgeInsets::default());
        while c.commit().is_some() {}
        assert_eq!(WINDOW_ROOT.get(), width);
    }
}
