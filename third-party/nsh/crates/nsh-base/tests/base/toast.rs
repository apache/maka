//! A toast's announcement: read once as it shows, however often the app
//! rebuilds it under another parent (a stack drawn in the topmost modal
//! while one is open), and every new toast read, whatever its status and
//! label. A stack holding toasts hears Escape (`onCancel`), though it
//! takes no presses; an empty one leaves it to the app. The back button
//! is never the stack's: it goes to the app.

use nsh_base::{ToastTransitionStatus, toast, toast_stack};
use nsh_core::{Command, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// A toast: its id, label and status (`None`: a toast without
/// `transitionStatus`).
type Shown = (u32, &'static str, Option<ToastTransitionStatus>);

#[component]
fn App() -> impl IntoElement {
    let in_modal = signal(false);
    let shown = signal(Vec::<Shown>::new());
    let next = stored(0u32);
    let add = move |label: &'static str, status: Option<ToastTransitionStatus>| {
        let id = next.with(|n| *n);
        next.replace(id + 1);
        shown.update(|s| s.push((id, label, status)));
    };
    // The toasts, under the parent of the layer that draws them. The root
    // layer's binding runs first, so the root's toasts are taken down
    // before the modal's are made, and made before the modal's are taken
    // down: a move each way is either order.
    let layer = move |modal: bool| {
        when(
            move || in_modal.get() == modal,
            move || {
                view()
                    .child(text(if modal { "Modal layer" } else { "Root layer" }))
                    .child(each(
                        move || shown.get(),
                        |(id, _, _): &Shown| *id,
                        |item: ReadSignal<Shown>, _| {
                            let toast = toast()
                                .accessibility_label(move || Some(item.get().1.into()))
                                .child(text(move || item.get().1));
                            match item.get_untracked().2 {
                                Some(_) => toast
                                    .transition_status(move || item.get().2.unwrap_or_default()),
                                None => toast,
                            }
                        },
                    ))
            },
        )
    };
    let button =
        |label: &'static str, press: Box<dyn Fn()>| view().on_press(press).child(text(label));
    let starting = Some(ToastTransitionStatus::Starting);
    view()
        .child(button(
            "Move",
            Box::new(move || in_modal.update(|m| *m = !*m)),
        ))
        .child(button(
            "Present",
            Box::new(move || {
                shown.update(|s| {
                    for t in s.iter_mut().filter(|t| t.2.is_some()) {
                        t.2 = Some(ToastTransitionStatus::Present);
                    }
                })
            }),
        ))
        .child(button("Add", Box::new(move || add("Saved", starting))))
        .child(button("Add bare", Box::new(move || add("Saved", None))))
        .child(button(
            "Add present",
            Box::new(move || add("Saved", Some(ToastTransitionStatus::Present))),
        ))
        .child(button(
            "Other",
            Box::new(move || add("Not saved", starting)),
        ))
        .child(button(
            "Move and add",
            Box::new(move || {
                batch(|| {
                    in_modal.update(|m| *m = !*m);
                    add("Saved", starting);
                })
            }),
        ))
        .child(layer(false))
        .child(layer(true))
}

fn start() -> Headless {
    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<App>())).unwrap();
    app.wait_for("Root layer").unwrap();
    app
}

/// What was announced so far, once the app settled.
fn announced(app: &mut Headless) -> Vec<String> {
    app.settle();
    app.screen()
        .commands()
        .iter()
        .filter_map(|(_, c)| match c {
            Command::Announce(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Moves the stack to the other layer and waits for it there.
fn move_stack(app: &mut Headless, to: &str) {
    app.press("Move").unwrap();
    app.wait_for(to).unwrap();
}

#[test]
fn a_toast_moved_to_another_parent_is_announced_once() {
    let mut app = start();
    app.press("Add").unwrap();
    assert_eq!(announced(&mut app), ["Saved"]);
    // Moved while it enters, each way.
    move_stack(&mut app, "Modal layer");
    assert_eq!(announced(&mut app), ["Saved"], "moved into the modal");
    move_stack(&mut app, "Root layer");
    assert_eq!(announced(&mut app), ["Saved"], "moved back");
    // Moved once it is present, each way.
    app.press("Present").unwrap();
    move_stack(&mut app, "Modal layer");
    move_stack(&mut app, "Root layer");
    assert_eq!(announced(&mut app), ["Saved"], "moved once present");
    // A new toast is read, one with the same words too.
    app.press("Add").unwrap();
    app.press("Other").unwrap();
    assert_eq!(announced(&mut app), ["Saved", "Saved", "Not saved"]);
    // Two with the same words moved together: neither is read again.
    move_stack(&mut app, "Modal layer");
    assert_eq!(announced(&mut app), ["Saved", "Saved", "Not saved"]);
}

#[test]
fn a_toast_added_as_the_stack_moves_is_announced() {
    let mut app = start();
    app.press("Add").unwrap();
    // The toast moves and a new one with its words comes in one update:
    // the new one is read, the moved one is not.
    app.press("Move and add").unwrap();
    app.wait_for("Modal layer").unwrap();
    assert_eq!(announced(&mut app), ["Saved", "Saved"]);
}

#[test]
fn a_toast_first_shown_present_is_announced() {
    // A toast shown first past its entrance (held back by a stack's limit,
    // in a stack mounted after the push, or with the app's own status) is
    // read as it shows.
    let mut app = start();
    app.press("Add present").unwrap();
    assert_eq!(announced(&mut app), ["Saved"]);
    move_stack(&mut app, "Modal layer");
    assert_eq!(announced(&mut app), ["Saved"]);
}

#[test]
fn toasts_without_a_status_with_the_same_label_are_each_announced() {
    let mut app = start();
    app.press("Add bare").unwrap();
    app.press("Add bare").unwrap();
    assert_eq!(announced(&mut app), ["Saved", "Saved"]);
    move_stack(&mut app, "Modal layer");
    assert_eq!(announced(&mut app), ["Saved", "Saved"]);
}

#[test]
fn a_new_toast_with_the_same_label_is_announced_while_one_enters() {
    let mut app = start();
    app.press("Add").unwrap();
    app.press("Add").unwrap();
    assert_eq!(announced(&mut app), ["Saved", "Saved"]);
}

/// Two toasts in a stack whose `onCancel` takes the newest down, the app
/// counting the Escapes and back presses it hears itself.
#[component]
fn Stack() -> impl IntoElement {
    let toasts = signal(vec!["Older", "Saved"]);
    let escapes = signal(0u32);
    let backs = signal(0u32);
    on_key("escape", move |_| escapes.update(|n| *n += 1));
    on_back_press(move || {
        backs.update(|n| *n += 1);
        true
    });
    view()
        .child(text(move || format!("escapes:{}", escapes.get())))
        .child(text(move || format!("backs:{}", backs.get())))
        .child(
            toast_stack()
                .w(px(300.0))
                .on_cancel(move || {
                    toasts.update(|t| {
                        t.pop();
                    })
                })
                .child(each(
                    toasts,
                    |label: &&'static str| *label,
                    |item: ReadSignal<&'static str>, _| {
                        toast()
                            .transition_status(ToastTransitionStatus::Present)
                            .child(text(item.get_untracked()))
                    },
                )),
        )
}

#[test]
fn escape_takes_the_newest_toast_down_and_then_goes_to_the_app() {
    let mut app =
        Headless::start(EngineConfig::new(nsh_testing::windowed_root::<Stack>())).unwrap();
    app.wait_for("Saved").unwrap();
    app.press_key("escape").unwrap();
    app.settle();
    assert!(!app.shows("Saved") && app.shows("Older"), "the newest down");
    assert!(app.shows("escapes:0"), "the stack's Escape");
    app.press_key("escape").unwrap();
    app.settle();
    assert!(!app.shows("Older"));
    app.press_key("escape").unwrap();
    app.wait_for("text:escapes:1").unwrap();
}

#[test]
fn back_goes_past_the_toasts_to_the_app() {
    let mut app =
        Headless::start(EngineConfig::new(nsh_testing::windowed_root::<Stack>())).unwrap();
    app.wait_for("Saved").unwrap();
    app.back().unwrap();
    app.wait_for("text:backs:1").unwrap();
    assert!(app.shows("Saved") && app.shows("Older"), "no toast down");
    // Escape is still the stack's.
    app.press_key("escape").unwrap();
    app.settle();
    assert!(!app.shows("Saved") && app.shows("Older"), "the newest down");
    assert!(app.shows("escapes:0"));
}

/// Three toasts: one with the default role, one with `role` set to
/// `Status`, and one whose `role` follows a signal.
#[component]
fn Roles() -> impl IntoElement {
    let dynamic_role = signal(Option::<AccessibilityRole>::None);
    view()
        .child(
            view()
                .on_press(move || {
                    dynamic_role.update(|r| {
                        *r = match *r {
                            None => Some(AccessibilityRole::Status),
                            Some(_) => None,
                        };
                    });
                })
                .child(text("Toggle role")),
        )
        .child(
            toast()
                .transition_status(ToastTransitionStatus::Present)
                .child(text("Urgent")),
        )
        .child(
            toast()
                .transition_status(ToastTransitionStatus::Present)
                .role(AccessibilityRole::Status)
                .child(text("Saved")),
        )
        .child(
            toast()
                .transition_status(ToastTransitionStatus::Present)
                .role(move || dynamic_role.get())
                .child(text("Syncing")),
        )
}

#[test]
fn toast_defaults_to_alert_and_respects_role_prop() {
    let mut app =
        Headless::start(EngineConfig::new(nsh_testing::windowed_root::<Roles>())).unwrap();
    app.wait_for("Urgent").unwrap();
    assert_eq!(app.screen().count("role:alert[Urgent]"), Ok(1));
    assert_eq!(app.screen().count("role:status[Saved]"), Ok(1));
    assert_eq!(app.screen().count("role:alert[Saved]"), Ok(0));
    assert_eq!(app.screen().count("role:alert[Syncing]"), Ok(1));
    assert_eq!(app.screen().count("role:status[Syncing]"), Ok(0));

    app.press("Toggle role").unwrap();
    app.settle();
    assert_eq!(app.screen().count("role:status[Syncing]"), Ok(1));
    assert_eq!(app.screen().count("role:alert[Syncing]"), Ok(0));

    app.press("Toggle role").unwrap();
    app.settle();
    assert_eq!(app.screen().count("role:alert[Syncing]"), Ok(1));
    assert_eq!(app.screen().count("role:status[Syncing]"), Ok(0));
}

#[component]
fn AutoDismissAfterHoveredClose() -> impl IntoElement {
    use std::time::Duration;

    use nsh_base::{ToastManager, ToastMotion, ToastOptions, ToastStackState};
    use nsh_core::time::now;

    let manager = stored(ToastManager::<u32, &'static str>::new(ToastMotion {
        duration: Duration::from_millis(50),
        exit_duration: Duration::from_millis(50),
        ..ToastMotion::sonner()
    }));
    let shown = signal(Vec::<(u32, &'static str, ToastTransitionStatus)>::new());
    let state = ToastStackState::new();
    let sync = move || {
        shown.set(manager.with(|m| {
            m.visible(3)
                .map(|(id, label, status)| (*id, *label, status))
                .collect::<Vec<_>>()
        }))
    };
    set_interval(Duration::from_millis(50), move || {
        if manager.with(|m| m.advance(now(), state.is_expanded()).changed) {
            sync();
        }
    });
    let push_toast = move |id: u32, label: &'static str| {
        manager.with(|m| {
            m.push(
                id,
                label,
                ToastOptions::timeout(Some(Duration::from_millis(500))),
                now(),
            )
        });
        sync();
    };

    view()
        .size_full()
        .flex_col()
        .child(
            view()
                .on_press(move || {
                    push_toast(1, "First");
                    spawn(async move {
                        timer(Duration::from_millis(1400)).await;
                        push_toast(2, "Second");
                    });
                })
                .child(text("Trigger")),
        )
        .child(text(move || format!("expanded:{}", state.is_expanded())))
        .child(toast_stack().w(px(300.0)).state(state).child(each(
            shown,
            |(id, _, _)| *id,
            move |item, _| {
                let id = item.get_untracked().0;
                toast()
                    .transition_status(move || item.get().2)
                    .h(px(40.0))
                    .flex_row()
                    .items_center()
                    .child(text(move || item.get().1))
                    .child(
                        view()
                            .role(AccessibilityRole::Button)
                            .label("Dismiss")
                            .on_press(move || {
                                manager.with(|m| m.dismiss(&id, now()));
                                sync();
                            })
                            .child(text("X")),
                    )
            },
        )))
}

#[test]
fn dismissing_the_last_hovered_toast_clears_expanded_so_later_toasts_auto_dismiss() {
    use std::time::{Duration, SystemTime};

    let mut config = EngineConfig {
        clock: nsh_engine::Clock::manual(SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<AutoDismissAfterHoveredClose>())
    };
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();

    app.press("Trigger").unwrap();
    app.wait_for("text:First").unwrap();

    app.hover("text:First").unwrap();
    app.wait_for("text:expanded:true").unwrap();
    assert!(
        app.wait_for_gone("text:First", Duration::from_secs(1))
            .is_err(),
        "hovered toast must stay paused while hovered"
    );

    // Dismissing the hovered toast without moving the pointer must emit ExpandedChange(false).
    app.press("role:button[Dismiss]").unwrap();
    app.wait_for_gone("text:First", Duration::from_millis(500))
        .unwrap();
    app.wait_for("text:expanded:false").unwrap();

    app.wait_for("text:Second").unwrap();
    app.wait_for_gone("text:Second", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn hovering_a_later_toast_after_dismissing_the_last_hovered_toast_pauses_it() {
    use std::time::{Duration, SystemTime};

    let mut config = EngineConfig {
        clock: nsh_engine::Clock::manual(SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<AutoDismissAfterHoveredClose>())
    };
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();

    app.press("Trigger").unwrap();
    app.wait_for("text:First").unwrap();

    app.hover("text:First").unwrap();
    app.wait_for("text:expanded:true").unwrap();
    assert!(
        app.wait_for_gone("text:First", Duration::from_secs(1))
            .is_err(),
        "hovered toast must stay paused while hovered"
    );

    app.press("role:button[Dismiss]").unwrap();
    app.wait_for_gone("text:First", Duration::from_millis(500))
        .unwrap();
    app.wait_for("text:expanded:false").unwrap();

    app.wait_for("text:Second").unwrap();
    // Moving onto "Second" after the stack emptied under the pointer must re-enter hover.
    app.hover("text:Second").unwrap();
    app.wait_for("text:expanded:true").unwrap();
    assert!(
        app.wait_for_gone("text:Second", Duration::from_secs(1))
            .is_err(),
        "later toast must stay paused while hovered"
    );

    app.hover("text:Trigger").unwrap();
    app.wait_for("text:expanded:false").unwrap();
    app.wait_for_gone("text:Second", Duration::from_secs(2))
        .unwrap();
}
