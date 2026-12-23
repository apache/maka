//! The presence of `Popover`, a desktop `Menu` with its `Submenu` and
//! `Tooltip`: opened, a popup has its starting look in its first frame;
//! closed, it stays with its ending look for as long as its transitions
//! then run, and `onClose` comes after; opened again on its way out it is
//! taken back; with reduced motion, or no ending look, it goes at once and
//! nothing more is sent. On its way out it takes no keys: the focus is the
//! trigger's again as a menu or popover closes, so Return during its exit
//! chooses nothing in it and opens it again, its keys working as before, and Escape
//! and back go to what is under it (the app's own Escape, a popover around a menu). A tooltip's `delay` of `Infinity` never ends and
//! one of `NaN` is none; the focus the keyboard moves to its trigger shows
//! a tooltip, except on macOS and iOS, until it leaves (Escape is not the tooltip's), while a
//! press or a tap that gives the trigger the focus leaves it to the
//! pointer. Moving on from a trigger whose tooltip the pointer showed, the
//! next one's shows at once within the 300 ms grace period, until a press
//! ends it. Escape or a choice closes a menu
//! whose `open` the app controls every time, also when the app opened it itself. A popover or menu the app kept
//! open after a press outside, then closed itself, gives the trigger the keyboard back. On a manual clock: time moves
//! only as the test says.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::{
    MenuEvent, OpenChangeReason, PopoverEvent, TooltipElement, TooltipEvent, button, context_menu,
    menu, menu_item, popover, submenu, tooltip,
};
use nsh_core::{
    MountItem, NodeId, Size,
    element::{Root, input},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// What the platform was sent: each view's parent and test id, the
/// opacities of its styles in order, whether it takes presses, its
/// accessibility visibility, and the views put in each view in order (the
/// last one on top).
#[derive(Default)]
struct Seen {
    parents: HashMap<NodeId, NodeId>,
    stacks: HashMap<NodeId, Vec<NodeId>>,
    test_ids: HashMap<String, NodeId>,
    styles: HashMap<NodeId, Vec<f32>>,
    inert: HashMap<NodeId, bool>,
    presses: HashMap<NodeId, bool>,
    accessibility: HashMap<NodeId, (bool, bool)>,
}

impl Seen {
    /// The view around the one with test id `id` (the popup part around
    /// the app's content).
    fn popup(&self, id: &str) -> NodeId {
        self.parents[&self.test_ids[id]]
    }
}

struct App {
    app: Headless,
    seen: Arc<Mutex<Seen>>,
}

impl App {
    /// The opacities the popup part around `id` was sent.
    fn popup_styles(&self, id: &str) -> Vec<f32> {
        let seen = self.seen.lock().unwrap();
        seen.styles
            .get(&seen.popup(id))
            .cloned()
            .unwrap_or_default()
    }

    /// The opacity the popup part around `id` was last sent.
    fn popup_opacity(&self, id: &str) -> f32 {
        *self.popup_styles(id).last().expect("styled")
    }

    /// Whether the popup part around `id` takes no presses.
    fn popup_inert(&self, id: &str) -> bool {
        let seen = self.seen.lock().unwrap();
        seen.inert.get(&seen.popup(id)).copied().unwrap_or(false)
    }
}

/// `root` on a Mac, on a manual clock; `reduce_motion`: the user asked for
/// less motion.
fn start(root: Root, reduce_motion: bool) -> App {
    start_on(root, reduce_motion, Os::MacOs, Idiom::Desktop)
}

/// [`start`] on `os` and `idiom`.
fn start_on(root: Root, reduce_motion: bool, os: Os, idiom: Idiom) -> App {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(root)
    };
    config.environment.os = os;
    config.environment.idiom = idiom;
    config.environment.reduce_motion = reduce_motion;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Events { id, events } => {
                    seen.presses.insert(*id, events.contains(EventKind::Press));
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(test_id) = &props.test_id {
                        seen.test_ids.insert(test_id.to_string(), *id);
                    }
                    seen.inert
                        .insert(*id, props.pointer_events == PointerEvents::None);
                    let a = &props.accessibility;
                    let named = a.label.is_some() || a.role != AccessibilityRole::None;
                    seen.accessibility.insert(*id, (named, a.hidden));
                }
                MountItem::Insert {
                    parent,
                    child,
                    before,
                } => {
                    seen.parents.insert(*child, *parent);
                    let stack = seen.stacks.entry(*parent).or_default();
                    stack.retain(|id| id != child);
                    let at = before
                        .and_then(|b| stack.iter().position(|id| *id == b))
                        .unwrap_or(stack.len());
                    stack.insert(at, *child);
                }
                MountItem::ViewStyle { id, style } => {
                    seen.styles.entry(*id).or_default().push(style.opacity);
                }
                _ => {}
            }
        }
    });
    app.first_render().unwrap();
    App { app, seen }
}

#[derive(Clone, PartialEq, Props)]
struct PopoverProps {
    /// `popupStartingClass` / `popupEndingClass` set.
    looks: bool,
    /// The trigger at the bottom of the window, with no room below it
    /// (what the screen shows stays above it: the driver sees only views
    /// inside the window).
    low: bool,
}

/// A popover whose popup fades for 200 ms between its look and its
/// starting and ending looks, with its lifecycle and the side it went on
/// on screen.
#[component]
fn PopoverScreen(props: PopoverProps) -> impl IntoElement {
    let life = signal(Vec::<&str>::new());
    let side = signal(None::<Placement>);
    let looks = props.looks;
    view()
        .pl(px(40.0))
        .child(text(move || format!("Life: {}", life.get().join(" "))))
        .child(text(move || format!("Side: {:?}", side.get())))
        .child(view().h(px(if props.low { 770.0 } else { 60.0 })))
        .child(
            popover()
                .popup_class("transition-opacity duration-200")
                .popup_starting_class(looks.then(|| SharedString::from("opacity-0")))
                .popup_ending_class(looks.then(|| SharedString::from("opacity-0")))
                .on_open(move || life.update(|l| l.push("open")))
                .on_close(move || life.update(|l| l.push("close")))
                .on_position(move |e: &PopoverEvent| {
                    if let PopoverEvent::Position(placement, ..) = e {
                        side.set(Some(*placement));
                    }
                })
                .trigger(
                    view()
                        .test_id("trigger")
                        .w(px(100.0))
                        .h(px(30.0))
                        .child(text("Details")),
                )
                .child(view().test_id("body").h(px(40.0)).child(text("Body"))),
        )
}

fn popover_app(looks: bool, reduce_motion: bool) -> App {
    start(
        nsh_testing::windowed_root_with::<PopoverScreen>(move || PopoverProps {
            looks,
            low: false,
        }),
        reduce_motion,
    )
}

#[test]
fn a_popover_has_its_starting_look_in_its_first_frame() {
    let mut app = popover_app(true, false);
    app.app.press("id:trigger").unwrap();
    app.app.wait_for("Body").unwrap();
    assert_eq!(
        app.popup_styles("body").first(),
        Some(&0.0),
        "made with its starting look"
    );
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert_eq!(
        app.popup_opacity("body"),
        1.0,
        "its look from its first frame on"
    );
}

#[test]
fn a_popover_stays_with_its_ending_look_until_its_exit_ran() {
    let mut app = popover_app(true, false);
    app.app.press("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Life: open").unwrap();
    app.app.wait_for("Side: Some(Bottom)").unwrap();
    app.app.press("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.app.shows("Body"), "kept while it goes");
    assert_eq!(app.popup_opacity("body"), 0.0, "with its ending look");
    assert!(app.popup_inert("body"), "taking no presses");
    assert!(app.app.shows("Life: open"), "not closed yet");
    app.app.run_for(Duration::from_millis(150)).unwrap();
    assert!(!app.app.shows("Body"), "gone once its 200 ms ran");
    app.app.wait_for("Life: open close").unwrap();
}

#[test]
fn reopening_a_popover_on_its_way_out_takes_it_back() {
    let mut app = popover_app(true, false);
    app.app.press("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.press("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.press("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(500)).unwrap();
    assert!(app.app.shows("Body"), "an old exit does not take it away");
    assert_eq!(app.popup_opacity("body"), 1.0, "back to its look");
    assert!(
        app.app.shows("Life: open"),
        "never gone: neither closed nor opened again"
    );
}

#[test]
fn with_reduced_motion_a_popover_goes_at_once() {
    let mut app = popover_app(true, true);
    app.app.press("id:trigger").unwrap();
    app.app.wait_for("Body").unwrap();
    assert_eq!(app.popup_opacity("body"), 1.0, "no starting look");
    app.app.press("id:trigger").unwrap();
    assert!(!app.app.shows("Body"));
    app.app.wait_for("Life: open close").unwrap();
}

#[test]
fn a_popover_without_looks_goes_at_once_and_sends_nothing_more() {
    let mut app = popover_app(false, false);
    app.app.press("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    let styled = app.popup_styles("body").len();
    app.app.press("id:trigger").unwrap();
    assert!(!app.app.shows("Body"), "gone in the turn that closed it");
    app.app.wait_for("Life: open close").unwrap();
    assert_eq!(
        app.popup_styles("body").len(),
        styled,
        "no style sent to the popup as it closes"
    );
}

#[test]
fn a_popover_reports_the_side_it_went_on() {
    let mut app = start(
        nsh_testing::windowed_root_with::<PopoverScreen>(|| PopoverProps {
            looks: false,
            low: true,
        }),
        false,
    );
    app.app.press("id:trigger").unwrap();
    app.app.wait_for("Side: Some(Top)").unwrap();
}

#[test]
fn on_a_phone_a_popover_is_above_its_backdrop() {
    let mut app = start_on(
        nsh_testing::windowed_root_with::<PopoverScreen>(|| PopoverProps {
            looks: false,
            low: false,
        }),
        false,
        Os::Ios,
        Idiom::Phone,
    );
    app.app.press("id:trigger").unwrap();
    app.app.wait_for("Body").unwrap();
    let seen = app.seen.lock().unwrap();
    let popup = seen.popup("body");
    let stack = &seen.stacks[&seen.parents[&popup]];
    assert!(stack.len() >= 2, "the backdrop and the popup: {stack:?}");
    assert_eq!(
        stack.last(),
        Some(&popup),
        "the popup on top, taking the presses on it"
    );
    let backdrop = stack[stack.len() - 2];
    assert!(
        !seen.inert.get(&backdrop).copied().unwrap_or(false),
        "the backdrop under it takes the presses outside"
    );
}

/// On a touch screen the backdrop takes the pointer's presses outside the
/// popover, but is hidden from assistive technologies while the popover's
/// content stays visible to them and pressing outside still closes it.
#[test]
fn popover_touch_backdrop_is_hidden_from_assistive_technologies() {
    #[component]
    fn TouchPopoverScreen() -> impl IntoElement {
        let reasons = signal(Vec::<String>::new());
        view()
            .pl(px(40.0))
            .pt(px(60.0))
            .child(text(move || {
                format!("Reasons: {}", reasons.get().join(" "))
            }))
            .child(
                popover()
                    .on_open_change(move |e: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(open, reason) = e {
                            reasons.update(|r| r.push(format!("{open}:{reason:?}")));
                        }
                    })
                    .trigger(
                        view()
                            .test_id("trigger")
                            .label("Details")
                            .w(px(100.0))
                            .h(px(30.0))
                            .child(text("Details")),
                    )
                    .child(
                        view()
                            .test_id("body")
                            .label("Popover content")
                            .h(px(40.0))
                            .child(text("Body")),
                    ),
            )
    }

    let mut app = start_on(
        nsh_testing::windowed_root::<TouchPopoverScreen>(),
        false,
        Os::Ios,
        Idiom::Phone,
    );
    app.app.press("id:trigger").unwrap();
    app.app.wait_for("Body").unwrap();

    let backdrop = {
        let seen = app.seen.lock().unwrap();
        let popup = seen.popup("body");
        let stack = &seen.stacks[&seen.parents[&popup]];
        assert!(stack.len() >= 2, "the backdrop and the popup: {stack:?}");
        assert_eq!(
            stack.last(),
            Some(&popup),
            "the popup on top, taking the presses on it"
        );
        let backdrop = stack[stack.len() - 2];
        assert!(
            seen.presses.get(&backdrop).copied().unwrap_or(false),
            "the backdrop takes presses"
        );
        assert!(
            !seen.inert.get(&backdrop).copied().unwrap_or(false),
            "the backdrop receives pointer events while open"
        );
        assert!(
            seen.accessibility
                .get(&backdrop)
                .is_some_and(|&(_, hidden)| hidden),
            "the touch backdrop is hidden from assistive technologies"
        );
        assert!(
            !seen
                .accessibility
                .get(&popup)
                .is_some_and(|&(_, hidden)| hidden),
            "the popover popup itself stays visible to assistive technologies"
        );
        let unnamed: Vec<_> = seen
            .presses
            .iter()
            .filter(|&(_, &press)| press)
            .filter(|(id, _)| {
                !seen
                    .accessibility
                    .get(id)
                    .is_some_and(|&(named, hidden)| named || hidden)
            })
            .map(|(id, _)| *id)
            .collect();
        assert!(
            unnamed.is_empty(),
            "unnamed views that take presses: {unnamed:?}"
        );
        backdrop
    };

    let body = app
        .app
        .screen()
        .accessibility(Some("id:body"))
        .unwrap()
        .expect("popover content remains visible to assistive technologies");
    assert_eq!(body.label.as_deref(), Some("Popover content"));

    // Pressing the touch backdrop outside the popover still dismisses it.
    app.app
        .engine()
        .control()
        .dispatch_event(backdrop, EventKind::Press, EventPayload::None);
    app.app
        .wait_for_gone("Body", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.app
            .shows("Reasons: true:TriggerPress false:PressOutside"),
        "expected PressOutside close from touch backdrop; got {:?}",
        app.app.screen().texts()
    );
}

/// A desktop menu with a submenu, both fading for 200 ms on their way out.
#[component]
fn MenuScreen() -> impl IntoElement {
    let closed = signal(false);
    let side = signal(None::<Placement>);
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .popup_class("transition-opacity duration-200")
                .popup_ending_class("opacity-0")
                .on_close(move || closed.set(true))
                .on_position(move |e: &MenuEvent| {
                    if let MenuEvent::Position(placement, ..) = e {
                        side.set(Some(*placement));
                    }
                })
                .trigger(
                    view()
                        .test_id("file")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(menu_item().child(view().test_id("new").h(px(30.0)).child(text("New"))))
                .child(
                    submenu()
                        .trigger(view().test_id("share").h(px(30.0)).child(text("Share")))
                        .child(
                            menu_item()
                                .child(view().test_id("mail").h(px(30.0)).child(text("Mail"))),
                        ),
                ),
        )
        .child(text(move || format!("Closed: {}", closed.get())))
        .child(text(move || format!("Side: {:?}", side.get())))
}

#[test]
fn a_desktop_menu_and_its_submenu_go_with_their_exit() {
    let mut app = start(nsh_testing::windowed_root::<MenuScreen>(), false);
    app.app.press("id:file").unwrap();
    app.app.wait_for("Side: Some(Bottom)").unwrap();
    app.app.press("id:share").unwrap();
    app.app.wait_for("Mail").unwrap();
    app.app.press("Mail").unwrap();
    app.app.run_for(Duration::from_millis(100)).unwrap();
    assert!(
        app.app.shows("New") && app.app.shows("Mail"),
        "kept while they go"
    );
    assert!(app.app.shows("Closed: false"), "not closed yet");
    app.app.run_for(Duration::from_millis(150)).unwrap();
    assert!(!app.app.shows("New") && !app.app.shows("Mail"));
    app.app.wait_for("Closed: true").unwrap();
}

/// A desktop menu fading for 120 ms on its way out, with the items chosen
/// on screen in order.
#[component]
fn KeyMenuScreen() -> impl IntoElement {
    let chose = signal(Vec::<&'static str>::new());
    let item = move |label: &'static str| {
        menu_item()
            .accessibility_label(label)
            .on_select(move || chose.update(|c| c.push(label)))
            .child(text(label))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .popup_class("transition-opacity duration-120")
                .popup_ending_class("opacity-0")
                .trigger(
                    view()
                        .test_id("file")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(item("Open"))
                .child(item("Save")),
        )
        .child(text(move || {
            chose.with(|c| format!("chose:[{}]", c.join(",")))
        }))
}

/// The menu opened from the keyboard on its focused trigger (the focus
/// on Open), past its entrance.
fn key_menu_app() -> App {
    let mut app = start(nsh_testing::windowed_root::<KeyMenuScreen>(), false);
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Save").unwrap();
    app
}

#[test]
fn a_menu_on_its_way_out_does_not_choose_again() {
    let mut app = key_menu_app();
    app.app.press_key("down").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:chose:[Save]").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Save"), "kept while it goes");
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(
        app.app.shows("chose:[Save]"),
        "chosen once, not again by the key while it goes"
    );
}

#[test]
fn a_menu_closed_with_escape_takes_no_return_on_its_way_out() {
    let mut app = key_menu_app();
    app.app.press_key("down").unwrap();
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Save"), "kept while it goes");
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(app.app.shows("chose:[]"), "nothing chosen");
}

#[test]
fn a_menu_opened_again_on_its_way_out_takes_its_keys_again() {
    let mut app = key_menu_app();
    app.app.press_key("down").unwrap();
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    // Return on the trigger, which has the focus again, takes it back,
    // focused on its first item as an opening from the keyboard is.
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(app.app.shows("Save"), "taken back");
    assert!(app.app.shows("chose:[]"), "nothing chosen yet");
    app.app.press_key("down").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:chose:[Save]").unwrap();
}

/// [`KeyMenuScreen`]'s menu, the app counting the Escapes it hears itself
/// (`on_key`).
#[component]
fn EscapeMenuScreen() -> impl IntoElement {
    let escapes = signal(0u32);
    on_key("escape", move |_| escapes.update(|n| *n += 1));
    view()
        .child(key_menu_screen())
        .child(text(move || format!("escapes:{}", escapes.get())))
}

#[test]
fn a_menu_on_its_way_out_leaves_escape_to_the_app() {
    let mut app = start(nsh_testing::windowed_root::<EscapeMenuScreen>(), false);
    app.app.press_key("escape").unwrap();
    app.app.wait_for("text:escapes:1").unwrap();
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Save").unwrap();
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(app.app.shows("escapes:1"), "the open menu's Escape");
    // Return on the trigger, which has the focus again, opens it again.
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Save").unwrap();
    app.app.press_key("down").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:chose:[Save]").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Save"), "kept while it goes");
    app.app.press_key("escape").unwrap();
    app.app.wait_for("text:escapes:2").unwrap();
}

/// A popover around a menu fading for 120 ms on its way out, the items
/// chosen on screen.
#[component]
fn MenuInPopoverScreen() -> impl IntoElement {
    view().pt(px(100.0)).pl(px(40.0)).child(
        popover()
            .trigger(
                view()
                    .test_id("trigger")
                    .w(px(100.0))
                    .h(px(30.0))
                    .child(text("Details")),
            )
            .child(view().child(text("Body")).child(key_menu_screen())),
    )
}

#[test]
fn a_menu_on_its_way_out_leaves_escape_to_the_popover_under_it() {
    let mut app = start(nsh_testing::windowed_root::<MenuInPopoverScreen>(), false);
    app.app.press("id:trigger").unwrap();
    app.app.wait_for("Body").unwrap();
    app.app.press("id:file").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.press("Save").unwrap();
    app.app.wait_for("text:chose:[Save]").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Save"), "kept while it goes");
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(!app.app.shows("Body"), "the popover took the Escape");
}

/// Two rows, each with a `ContextMenu` fading for 120 ms on its way out,
/// reporting the items chosen.
#[component]
fn ClosingContextMenusScreen() -> impl IntoElement {
    let chose = signal(Vec::<&'static str>::new());
    let row_menu = move |id: &'static str, title: &'static str, item_label: &'static str| {
        context_menu()
            .popup_class("transition-opacity duration-120")
            .popup_ending_class("opacity-0")
            .trigger(
                view()
                    .test_id(id)
                    .w(px(160.0))
                    .h(px(32.0))
                    .child(text(title)),
            )
            .child(
                menu_item()
                    .accessibility_label(item_label)
                    .on_select(move || chose.update(|c| c.push(item_label)))
                    .child(text(item_label)),
            )
    };
    view()
        .pt(px(80.0))
        .pl(px(40.0))
        .gap(px(12.0))
        .child(row_menu("row-a", "Row A", "Action A"))
        .child(row_menu("row-b", "Row B", "Action B"))
        .child(text(move || {
            chose.with(|c| format!("chose:[{}]", c.join(",")))
        }))
}

#[test]
fn a_context_menu_on_its_way_out_lets_a_secondary_click_open_a_menu() {
    let mut app = start(
        nsh_testing::windowed_root::<ClosingContextMenusScreen>(),
        false,
    );
    // Open Row A's context menu, pick an item so it starts its 120 ms exit.
    app.app.right_click("id:row-a").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Action A").unwrap();
    app.app.press("Action A").unwrap();
    app.app.wait_for("text:chose:[Action A]").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Action A"), "kept while it goes");

    // A right click on Row B while Row A's menu is fading out opens Row B's
    // menu instead of being swallowed as a dismiss of Row A's closing menu.
    app.app.right_click("id:row-b").unwrap();
    app.app.wait_for("Action B").unwrap();

    // Pick Action B so Row B's menu fades out, then right-click Row B's own
    // trigger during its exit: it opens again and stays open past the exit.
    app.app.press("Action B").unwrap();
    app.app.wait_for("text:chose:[Action A,Action B]").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Action B"), "kept while it goes");
    app.app.right_click("id:row-b").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(
        app.app.shows("Action B"),
        "reopened on its own trigger during its exit"
    );
}

/// A popover holding a `ContextMenu` fading for 120 ms on its way out, with
/// another `ContextMenu` outside the popover.
#[component]
fn ContextMenuInPopoverScreen() -> impl IntoElement {
    let chose = signal(Vec::<&'static str>::new());
    let row_menu = move |id: &'static str, title: &'static str, item_label: &'static str| {
        context_menu()
            .popup_class("transition-opacity duration-120")
            .popup_ending_class("opacity-0")
            .trigger(
                view()
                    .test_id(id)
                    .w(px(160.0))
                    .h(px(32.0))
                    .child(text(title)),
            )
            .child(
                menu_item()
                    .accessibility_label(item_label)
                    .on_select(move || chose.update(|c| c.push(item_label)))
                    .child(text(item_label)),
            )
    };
    view()
        .pt(px(80.0))
        .pl(px(40.0))
        .gap(px(12.0))
        .child(
            popover()
                .trigger(
                    view()
                        .test_id("open-popover")
                        .w(px(120.0))
                        .h(px(30.0))
                        .child(text("Details")),
                )
                .child(view().child(text("Popover Body")).child(row_menu(
                    "inner-row",
                    "Inner Row",
                    "Inner Action",
                ))),
        )
        .child(row_menu("outer-row", "Outer Row", "Outer Action"))
        .child(text(move || {
            chose.with(|c| format!("chose:[{}]", c.join(",")))
        }))
}

#[test]
fn a_context_menu_on_its_way_out_leaves_secondary_clicks_to_the_popover_under_it() {
    let mut app = start(
        nsh_testing::windowed_root::<ContextMenuInPopoverScreen>(),
        false,
    );
    app.app.press("id:open-popover").unwrap();
    app.app.wait_for("Popover Body").unwrap();
    app.app.right_click("id:inner-row").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Inner Action").unwrap();
    app.app.press("Inner Action").unwrap();
    app.app.wait_for("text:chose:[Inner Action]").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Inner Action"), "kept while it goes");

    // Right-clicking the inner row while its menu fades out reopens it inside
    // the still-open popover.
    app.app.right_click("id:inner-row").unwrap();
    app.app.run_for(Duration::from_millis(200)).unwrap();
    assert!(app.app.shows("Popover Body"), "popover stays open");
    assert!(app.app.shows("Inner Action"), "inner menu reopened");

    // Choose again so the inner menu fades out, then right-click outside the
    // popover: the open popover still dismisses without opening the outer menu.
    app.app.press("Inner Action").unwrap();
    app.app
        .wait_for("text:chose:[Inner Action,Inner Action]")
        .unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    app.app.right_click("id:outer-row").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(!app.app.shows("Popover Body"), "popover dismissed");
    assert!(
        !app.app.shows("Outer Action"),
        "dismiss click opened no outer menu"
    );
}

/// A menu whose `open` the app controls, its trigger a view around a
/// button that flips `open` itself, with another button beside it; the
/// reports of `onOpenChange` on screen (`o` open, `c` closed).
#[component]
fn FlippedMenuScreen() -> impl IntoElement {
    let open = signal(false);
    let changes = signal(String::new());
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .open(move || Some(open.get()))
                .on_open_change(move |e: &MenuEvent| {
                    if let MenuEvent::OpenChange(next, _) = e {
                        changes.update(|c| c.push(if *next { 'o' } else { 'c' }));
                        open.set(*next);
                    }
                })
                .trigger(
                    view().focusable(false).child(
                        button()
                            .on_press(move || open.set(!open.get_untracked()))
                            .child(
                                view()
                                    .test_id("trigger")
                                    .w(px(80.0))
                                    .h(px(30.0))
                                    .child(text("View")),
                            ),
                    ),
                )
                .child(
                    menu_item()
                        .accessibility_label("About")
                        .child(view().test_id("about").child(text("About"))),
                ),
        )
        .child(
            button().on_press(|| {}).child(
                view()
                    .test_id("other")
                    .w(px(80.0))
                    .h(px(30.0))
                    .child(text("Other")),
            ),
        )
        .child(text(move || format!("changes:{}", changes.get())))
}

/// Opens [`FlippedMenuScreen`]'s menu with its button and closes it with
/// `close`, three times, pressing the other button in between.
fn flipped_menu_closes(how: &str, close: impl Fn(&mut Headless)) {
    let mut app = start(nsh_testing::windowed_root::<FlippedMenuScreen>(), false);
    for round in 0..3 {
        app.app.press("id:trigger").unwrap();
        app.app.run_for(Duration::from_millis(300)).unwrap();
        assert!(app.app.shows("About"), "round {round}: open");
        close(&mut app.app);
        app.app.run_for(Duration::from_millis(300)).unwrap();
        assert!(
            !app.app.shows("About"),
            "round {round}: closed by {how} ({})",
            app.app
                .screen()
                .texts()
                .into_iter()
                .find(|t| t.starts_with("changes:"))
                .unwrap_or_default()
        );
        app.app.press("id:other").unwrap();
        app.app.run_for(Duration::from_millis(50)).unwrap();
    }
}

#[test]
fn escape_closes_a_controlled_menu_the_app_opened_itself_each_time() {
    flipped_menu_closes("Escape", |app| app.press_key("escape").unwrap());
}

#[test]
fn choosing_an_item_closes_a_controlled_menu_the_app_opened_itself_each_time() {
    flipped_menu_closes("a choice", |app| app.press("id:about").unwrap());
}

/// A popover fading for 120 ms on its way out, with a button inside whose
/// presses are counted.
#[component]
fn KeyPopoverScreen() -> impl IntoElement {
    let applied = signal(0u32);
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            popover()
                .popup_class("transition-opacity duration-120")
                .popup_ending_class("opacity-0")
                .trigger(
                    view()
                        .test_id("trigger")
                        .w(px(100.0))
                        .h(px(30.0))
                        .child(text("Details")),
                )
                .child(
                    view()
                        .test_id("apply")
                        .h(px(30.0))
                        .on_press(move || applied.update(|n| *n += 1))
                        .child(text("Apply")),
                ),
        )
        .child(text(move || format!("applied:{}", applied.get())))
}

#[test]
fn a_popover_closed_with_escape_takes_no_return_on_its_way_out() {
    let mut app = start(nsh_testing::windowed_root::<KeyPopoverScreen>(), false);
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Apply").unwrap();
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.wait_for("text:applied:1").unwrap();
    app.app.press_key("escape").unwrap();
    app.app.run_for(Duration::from_millis(16)).unwrap();
    assert!(app.app.shows("Apply"), "kept while it goes");
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(300)).unwrap();
    assert!(
        app.app.shows("applied:1"),
        "not pressed again while it goes"
    );
}

/// A popover whose `open` the app controls and keeps when a press outside
/// asks to close it, a button `Apply` inside that closes it (the app
/// setting `open`), a view `elsewhere` beside it, and the reports of
/// `onOpenChange` on screen.
#[component]
fn KeptPopoverScreen() -> impl IntoElement {
    let open = signal(false);
    let changes = signal(Vec::<String>::new());
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            popover()
                .open(move || Some(open.get()))
                .on_open_change(move |e: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(next, reason) = e {
                        changes.update(|c| c.push(format!("{next}:{reason:?}")));
                        if *reason != OpenChangeReason::PressOutside {
                            open.set(*next);
                        }
                    }
                })
                .trigger(
                    view()
                        .test_id("trigger")
                        .w(px(100.0))
                        .h(px(30.0))
                        .child(text("Details")),
                )
                .child(
                    view()
                        .test_id("apply")
                        .h(px(30.0))
                        .on_press(move || open.set(false))
                        .child(text("Apply")),
                ),
        )
        .child(
            view()
                .test_id("elsewhere")
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(40.0))
                .h(px(40.0))
                .on_press(|| {}),
        )
        .child(text(move || format!("changes:{}", changes.get().join(" "))))
}

#[test]
fn a_popover_the_app_closes_after_keeping_it_open_gives_the_trigger_the_keyboard_back() {
    let mut app = start(nsh_testing::windowed_root::<KeptPopoverScreen>(), false);
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Apply").unwrap();
    // A press outside asks to close it (the focus leaves the popup); the
    // app keeps it open.
    app.app.press("id:elsewhere").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app
        .wait_for("text:changes:true:TriggerPress false:PressOutside")
        .unwrap();
    assert!(app.app.shows("Apply"), "kept open");
    // Tab comes back to the trigger, then to Apply in the popup.
    app.app.press_key("tab").unwrap();
    app.app.press_key("tab").unwrap();
    // Return on Apply: the app closes it, and the keyboard goes back to
    // the trigger, where Return opens it again.
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert!(!app.app.shows("Apply"), "closed by the app");
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        app.app.shows("Apply"),
        "opened again from the trigger: {:?}",
        app.app.screen().texts()
    );
}

/// A desktop menu whose `open` the app controls and keeps when a press
/// outside asks to close it, F9 closing it as the app (setting `open`), a
/// view `elsewhere` beside it, and the reports of `onOpenChange` on screen.
#[component]
fn KeptMenuScreen() -> impl IntoElement {
    let open = signal(false);
    let changes = signal(Vec::<String>::new());
    on_key("f9", move |_| open.set(false));
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            menu()
                .open(move || Some(open.get()))
                .on_open_change(move |e: &MenuEvent| {
                    if let MenuEvent::OpenChange(next, reason) = e {
                        changes.update(|c| c.push(format!("{next}:{reason:?}")));
                        if *reason != OpenChangeReason::PressOutside {
                            open.set(*next);
                        }
                    }
                })
                .trigger(
                    view()
                        .test_id("file")
                        .w(px(80.0))
                        .h(px(30.0))
                        .child(text("File")),
                )
                .child(menu_item().accessibility_label("Open").child(text("Open")))
                .child(menu_item().accessibility_label("Save").child(text("Save"))),
        )
        .child(
            view()
                .test_id("elsewhere")
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(40.0))
                .h(px(40.0))
                .on_press(|| {}),
        )
        .child(text(move || format!("changes:{}", changes.get().join(" "))))
}

#[test]
fn a_menu_the_app_closes_after_keeping_it_open_gives_the_trigger_the_keyboard_back() {
    let mut app = start(nsh_testing::windowed_root::<KeptMenuScreen>(), false);
    // Opened from the keyboard: the focus on Open.
    app.app.press_key("tab").unwrap();
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app.wait_for("Save").unwrap();
    // A press outside asks to close it (the focus leaves the popup); the
    // app keeps it open.
    app.app.press("id:elsewhere").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    app.app
        .wait_for("text:changes:true:TriggerPress false:PressOutside")
        .unwrap();
    assert!(app.app.shows("Save"), "kept open");
    // The pointer moving over Save gives it the keyboard focus again.
    app.app.hover("Save").unwrap();
    // The app closes it itself: the keyboard goes back to the trigger,
    // where Return opens it again.
    app.app.press_key("f9").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert!(!app.app.shows("Save"), "closed by the app");
    app.app.press_key("enter").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        app.app.shows("Save"),
        "opened again from the trigger: {:?}",
        app.app.screen().texts()
    );
}

#[derive(Clone, PartialEq, Props)]
struct TooltipProps {}

/// A tooltip the app shows and hides, fading for 200 ms on its way out.
#[component]
fn TooltipScreen(_props: TooltipProps) -> impl IntoElement {
    let open = signal(true);
    let closed = signal(false);
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            view()
                .test_id("toggle")
                .w(px(80.0))
                .h(px(30.0))
                .on_press(move || open.set(!open.get_untracked()))
                .tooltip(
                    tooltip()
                        .open(move || Some(open.get()))
                        .ending_class("transition-opacity duration-200 opacity-0")
                        .on_close(move || closed.set(true))
                        .child(text("Tip")),
                )
                .child(text("Toggle")),
        )
        .child(text(move || format!("Closed: {}", closed.get())))
}

#[test]
fn a_tooltip_stays_with_its_ending_look_until_its_exit_ran() {
    let mut app = start(
        nsh_testing::windowed_root_with::<TooltipScreen>(|| TooltipProps {}),
        false,
    );
    app.app.wait_for("Tip").unwrap();
    app.app.press("id:toggle").unwrap();
    app.app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.app.shows("Tip"), "kept while it goes");
    assert!(app.app.shows("Closed: false"), "not closed yet");
    app.app.run_for(Duration::from_millis(150)).unwrap();
    assert!(!app.app.shows("Tip"));
    app.app.wait_for("Closed: true").unwrap();
}

#[derive(Clone, PartialEq, Props)]
struct DelayProps {
    /// The tooltip's `delay`.
    delay: f64,
}

/// A trigger whose tooltip shows after `delay`, and a place away from it.
#[component]
fn DelayScreen(props: DelayProps) -> impl IntoElement {
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            view()
                .test_id("trigger")
                .w(px(80.0))
                .h(px(30.0))
                .tooltip(tooltip().delay(props.delay).child(text("Tip")))
                .child(text("Trigger")),
        )
        .child(view().test_id("away").h(px(200.0)).child(text("Away")))
}

fn delay_app(delay: f64) -> App {
    start(
        nsh_testing::windowed_root_with::<DelayScreen>(move || DelayProps { delay }),
        false,
    )
}

#[test]
fn a_tooltip_delay_of_infinity_never_shows_it() {
    let mut app = delay_app(f64::INFINITY);
    app.app.hover("id:trigger").unwrap();
    app.app.run_for(Duration::from_secs(10)).unwrap();
    assert!(!app.app.shows("Tip"));
    app.app.hover("id:away").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert!(!app.app.shows("Tip"));
}

#[test]
fn a_tooltip_delay_of_nan_is_none() {
    let mut app = delay_app(f64::NAN);
    app.app.hover("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.app.shows("Tip"), "shown at once");
}

#[test]
fn a_tooltip_shows_once_the_pointer_rested_for_its_delay() {
    let mut app = delay_app(300.0);
    app.app.hover("id:trigger").unwrap();
    app.app.run_for(Duration::from_millis(250)).unwrap();
    assert!(!app.app.shows("Tip"), "not before 300 ms");
    app.app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.app.shows("Tip"));
}

#[derive(Clone, PartialEq, Props)]
struct FocusProps {
    /// The trigger is a text field the app focuses and blurs with two
    /// buttons, and focuses with F5 too (a phone's headless driver moves no
    /// focus with Tab), not a view Tab stops at.
    fields: bool,
}

/// Two stops, the first with a tooltip whose open changes are written
/// down with their reasons, and how often it took the focus (`Focused:
/// …`). A press on the first view gives it the focus, as AppKit gives a
/// clicked stop the focus.
#[component]
fn FocusScreen(props: FocusProps) -> impl IntoElement {
    let changes = signal(Vec::<String>::new());
    let focused = signal(0u32);
    let tip = move || {
        tooltip()
            .on_open_change(move |e: &TooltipEvent| {
                if let TooltipEvent::OpenChange(open, reason) = e {
                    let change = format!("{open}:{reason:?}");
                    changes.update(|c| c.push(change));
                }
            })
            .child(text("Tip"))
    };
    let field = element_ref();
    let (trigger, next) = if props.fields {
        // A shortcut that focuses the field: the app's `focus()` after a
        // key, a move of the keyboard's.
        on_key("f5", move |_| field.focus());
        (
            input()
                .element_ref(&field)
                .test_id("trigger")
                .w(px(80.0))
                .h(px(30.0))
                .on_focus(move || focused.update(|n| *n += 1))
                .tooltip(tip())
                .into_element(),
            view()
                .flex_row()
                .child(
                    view()
                        .test_id("focus")
                        .on_press(move || field.focus())
                        .child(text("Focus")),
                )
                .child(
                    view()
                        .test_id("blur")
                        .on_press(move || field.blur())
                        .child(text("Blur")),
                )
                .into_element(),
        )
    } else {
        let own = element_ref();
        (
            view()
                .element_ref(&own)
                .test_id("trigger")
                .w(px(80.0))
                .h(px(30.0))
                .focusable(true)
                .on_press(move || own.focus())
                .on_focus(move || focused.update(|n| *n += 1))
                .tooltip(tip())
                .child(text("Trigger"))
                .into_element(),
            view()
                .test_id("next")
                .focusable(true)
                .child(text("Next"))
                .into_element(),
        )
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(trigger)
        .child(next)
        .child(text(move || {
            format!("Changes: {}", changes.get().join(" "))
        }))
        .child(text(move || format!("Focused: {}", focused.get())))
}

/// A tooltip shows for the focus the keyboard moves to its trigger at once
/// (Tab) and hides when the focus leaves, in `idiom`; Escape is not the
/// tooltip's.
fn the_focus_shows_a_tooltip_in(os: Os, idiom: Idiom) {
    let root = nsh_testing::windowed_root_with::<FocusScreen>(|| FocusProps { fields: false });
    let mut app = start_on(root, false, os, idiom).app;
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "shown at once for the focus");
    app.wait_for("Changes: true:Focus").unwrap();
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "hidden with the focus gone");
    app.wait_for("Changes: true:Focus false:Focus").unwrap();
    app.press_key("shift+tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "shown again");
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "Escape is not the tooltip's");
    assert!(app.shows("Changes: true:Focus false:Focus true:Focus"));
    assert!(!app.shows("Cancel"), "nothing asked");
}

#[test]
fn the_keyboard_focus_shows_a_tooltip_on_a_desktop() {
    the_focus_shows_a_tooltip_in(Os::Windows, Idiom::Desktop);
}

/// On macOS a tooltip shows only for the pointer, as AppKit's `toolTip`
/// does: Tab onto its trigger shows the focus, not the tooltip.
#[test]
fn the_keyboard_focus_shows_no_tooltip_on_a_mac() {
    let root = nsh_testing::windowed_root_with::<FocusScreen>(|| FocusProps { fields: false });
    let mut app = start_on(root, false, Os::MacOs, Idiom::Desktop).app;
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.shows("Tip"), "the keyboard's focus showed it");
    assert!(app.shows("Changes:"), "nothing asked");
    app.hover("id:trigger").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.shows("Tip"), "the pointer still shows it");
}

/// A click that gives the trigger the focus shows no tooltip for that
/// focus: the press hides what the pointer showed, nothing is left once
/// the pointer goes, and the keyboard moving the focus there shows it.
#[test]
fn a_click_that_focuses_the_trigger_leaves_its_tooltip_to_the_pointer() {
    let root = nsh_testing::windowed_root_with::<FocusScreen>(|| FocusProps { fields: false });
    let mut app = start_on(root, false, Os::Windows, Idiom::Desktop).app;
    app.hover("id:trigger").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.shows("Tip"), "the pointer rested on it");
    app.press("id:trigger").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.wait_for("Focused: 1").unwrap();
    assert!(!app.shows("Tip"), "the press hid it, its focus shows none");
    app.hover("id:next").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.shows("Tip"), "nothing is left once the pointer went");
    assert!(app.shows("Changes: true:Hover false:Hover"));
    // Tab on and Shift+Tab back: the keyboard's focus shows it at once.
    app.press_key("tab").unwrap();
    app.press_key("shift+tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "shown at once for the keyboard's focus");
    app.wait_for("Changes: true:Hover false:Hover true:Focus")
        .unwrap();
}

#[test]
fn the_keyboard_focus_shows_a_tooltip_on_a_phone() {
    let root = nsh_testing::windowed_root_with::<FocusScreen>(|| FocusProps { fields: true });
    let mut app = start_on(root, false, Os::Android, Idiom::Phone).app;
    // A tap focusing the field (the app's `focus()` after it) shows none.
    app.press("id:focus").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.wait_for("Focused: 1").unwrap();
    assert!(!app.shows("Tip"), "a tap's focus shows no tooltip");
    assert!(app.shows("Changes:"), "nothing asked");
    app.press("id:blur").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    // A hardware keyboard's shortcut focusing it: shown at once.
    app.press_key("f5").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "shown at once for the keyboard's focus");
    app.wait_for("Changes: true:Focus").unwrap();
    app.press("id:blur").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "hidden with the focus gone");
    app.wait_for("Changes: true:Focus false:Focus").unwrap();
    app.press_key("f5").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "shown again");
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "Escape is not the tooltip's");
    assert!(!app.shows("Cancel"), "nothing asked");
}

#[test]
fn the_keyboard_focus_shows_a_tooltip_in_a_terminal() {
    the_focus_shows_a_tooltip_in(Os::Linux, Idiom::Terminal);
}

#[test]
fn a_tooltip_delay_of_infinity_is_not_shown_by_the_focus_either() {
    let mut app = delay_app(f64::INFINITY);
    app.app.press_key("tab").unwrap();
    app.app.run_for(Duration::from_millis(50)).unwrap();
    assert!(!app.app.shows("Tip"));
}

#[derive(Clone, PartialEq, Props)]
struct ToolbarProps {
    /// The last tool's tooltip's `delay`.
    delay: f64,
}

/// A toolbar of three tools the Tab key stops at, each with a tooltip (the
/// last one's delay as given) whose open changes are
/// written down with their reasons, and a place away from it.
#[component]
fn ToolbarScreen(props: ToolbarProps) -> impl IntoElement {
    let changes = signal(Vec::<String>::new());
    let tool = move |id: &'static str, tip: TooltipElement| {
        view()
            .test_id(id)
            .w(px(60.0))
            .h(px(30.0))
            .focusable(true)
            .on_press(|| {})
            .tooltip(tip.on_open_change(move |e: &TooltipEvent| {
                if let TooltipEvent::OpenChange(open, reason) = e {
                    let change = format!("{id}:{open}:{reason:?}");
                    changes.update(|c| c.push(change));
                }
            }))
            .child(text(id))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            view()
                .flex_row()
                .child(tool("move", tooltip().child(text("Move tip"))))
                .child(tool("pen", tooltip().child(text("Pen tip"))))
                .child(tool(
                    "type",
                    tooltip().delay(props.delay).child(text("Type tip")),
                )),
        )
        .child(view().test_id("away").h(px(200.0)).child(text("Away")))
        .child(text(move || {
            format!("Changes: {}", changes.get().join(" "))
        }))
}

fn toolbar_app(delay: f64) -> Headless {
    toolbar_app_on(delay, Os::MacOs, Idiom::Desktop)
}

fn toolbar_app_on(delay: f64, os: Os, idiom: Idiom) -> Headless {
    let root = nsh_testing::windowed_root_with::<ToolbarScreen>(move || ToolbarProps { delay });
    start_on(root, false, os, idiom).app
}

/// Rests the pointer on tool `id` until its tooltip shows (after the
/// default half second).
fn rest_on(app: &mut Headless, id: &str) {
    app.hover(&format!("id:{id}")).unwrap();
    app.run_for(Duration::from_millis(450)).unwrap();
    assert!(!app.shows(&tip_of(id)), "not before its delay");
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows(&tip_of(id)), "after its delay");
}

/// What tool `id`'s tooltip says.
fn tip_of(id: &str) -> String {
    let mut name = id.to_owned();
    name[..1].make_ascii_uppercase();
    format!("{name} tip")
}

#[test]
fn a_tooltip_shows_at_once_after_the_pointer_left_one_it_showed() {
    let mut app = toolbar_app(500.0);
    rest_on(&mut app, "move");
    // On to the next tool: its tooltip shows at once, for the pointer.
    app.hover("id:pen").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Pen tip"), "at once after one the pointer showed");
    assert!(!app.shows("Move tip"));
    // Off the toolbar a moment, then on the third: still at once.
    app.hover("id:away").unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(!app.shows("Pen tip"));
    app.hover("id:type").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Type tip"), "within the grace period");
    app.wait_for(
        "Changes: move:true:Hover move:false:Hover pen:true:Hover pen:false:Hover type:true:Hover",
    )
    .unwrap();
    // Away for longer than the grace period: the next waits its delay.
    app.hover("id:away").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    rest_on(&mut app, "move");
}

/// Two tools whose tooltips fade in and out over 200 ms.
#[component]
fn FadingToolbarScreen() -> impl IntoElement {
    let tool = |id: &'static str, tip: &'static str| {
        view()
            .test_id(id)
            .w(px(60.0))
            .h(px(30.0))
            .tooltip(
                tooltip()
                    .starting_class("transition-opacity duration-200 opacity-0")
                    .ending_class("transition-opacity duration-200 opacity-0")
                    .child(view().test_id(tip).child(text(tip))),
            )
            .child(text(id))
    };
    view()
        .pt(px(100.0))
        .pl(px(40.0))
        .child(
            view()
                .flex_row()
                .child(tool("move", "move-tip"))
                .child(tool("pen", "pen-tip")),
        )
        .child(view().test_id("away").h(px(200.0)).child(text("Away")))
}

/// A tooltip shown at once within the grace period skips its entrance as
/// it skips its delay: it is in its look from its first frame, rather than
/// fading in from its starting look while the last one fades out (#4824).
#[test]
fn a_tooltip_shown_within_the_grace_period_skips_its_starting_look() {
    let mut app = start(nsh_testing::windowed_root::<FadingToolbarScreen>(), false);
    app.app.hover("id:move").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.app.shows("move-tip"), "after its delay");
    assert!(
        app.popup_styles("move-tip").contains(&0.0),
        "the first fades in from its starting look"
    );
    app.app.hover("id:pen").unwrap();
    app.app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.app.shows("pen-tip"), "at once");
    let styles = app.popup_styles("pen-tip");
    assert!(
        styles.iter().all(|&opacity| opacity == 1.0),
        "in its look from its first frame, no starting look: {styles:?}"
    );
}

#[test]
fn a_tooltip_whose_delay_never_ends_shows_within_no_grace_period() {
    let mut app = toolbar_app(f64::INFINITY);
    rest_on(&mut app, "move");
    app.hover("id:type").unwrap();
    app.run_for(Duration::from_secs(5)).unwrap();
    assert!(!app.shows("Type tip"));
    assert!(app.shows("Changes: move:true:Hover move:false:Hover"));
}

#[test]
fn a_press_ends_the_tooltips_grace_period_and_escape_leaves_the_tooltip() {
    let mut app = toolbar_app(500.0);
    rest_on(&mut app, "move");
    // A press on the tool hides its tooltip and ends the grace period: the
    // next tool waits its delay.
    app.press("id:move").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Move tip"), "the press hid it");
    app.hover("id:pen").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Pen tip"), "a press ends the grace period");
    app.run_for(Duration::from_millis(500)).unwrap();
    assert!(app.shows("Pen tip"));
    // A tooltip takes no key: Escape leaves the one shown at once on the
    // next tool, and the one after shows at once too.
    app.hover("id:type").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Type tip"));
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Type tip"), "Escape is not the tooltip's");
    app.hover("id:move").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Move tip"), "Escape ends no grace period");
}

#[test]
fn a_tooltip_the_keyboard_focus_shows_starts_no_grace_period() {
    let mut app = toolbar_app_on(500.0, Os::Windows, Idiom::Desktop);
    // Tab to the first tool: its tooltip shows at once, for the focus.
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Move tip"));
    // The pointer coming to the second waits its delay.
    app.hover("id:pen").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Pen tip"), "the focus's tooltip starts none");
    app.run_for(Duration::from_millis(500)).unwrap();
    assert!(app.shows("Pen tip"));
    assert!(app.shows("Move tip"), "the focus keeps its own");
}

#[test]
fn a_terminals_tooltips_show_at_once_on_the_status_line_as_before() {
    let mut app = toolbar_app_on(f64::INFINITY, Os::Linux, Idiom::Terminal);
    app.hover("id:move").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Move tip"), "at once in a terminal");
    // An endless delay keeps it to the app.
    app.hover("id:type").unwrap();
    app.run_for(Duration::from_secs(1)).unwrap();
    assert!(!app.shows("Type tip"));
    assert!(!app.shows("Move tip"));
    app.hover("id:pen").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Pen tip"));
}

#[test]
fn disabling_an_open_uncontrolled_tooltip_resets_its_state_and_ignores_hint_events() {
    #[component]
    fn DisabledHoverTooltipScreen() -> impl IntoElement {
        let disabled = signal(false);
        let changes = signal(Vec::<String>::new());
        on_key("f8", move |_| disabled.update(|d| *d = !*d));
        view()
            .pt(px(100.0))
            .pl(px(40.0))
            .child(
                view()
                    .test_id("trigger")
                    .w(px(80.0))
                    .h(px(30.0))
                    .tooltip(
                        tooltip()
                            .disabled(move || disabled.get())
                            .on_open_change(move |e: &TooltipEvent| {
                                if let TooltipEvent::OpenChange(open, reason) = e {
                                    changes.update(|c| c.push(format!("{open}:{reason:?}")));
                                }
                            })
                            .child(text("Tip")),
                    )
                    .child(text("Trigger")),
            )
            .child(view().test_id("away").h(px(200.0)).child(text("Away")))
            .child(text(move || {
                format!("Changes:[{}]", changes.get().join(" "))
            }))
    }

    let mut app = start(
        nsh_testing::windowed_root::<DisabledHoverTooltipScreen>(),
        false,
    )
    .app;

    // Open via hover, then disable and immediately re-enable without moving
    // the pointer: resetting the uncontrolled open state prevents a ghost reopen.
    app.hover("id:trigger").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.shows("Tip"), "opened after hover delay");
    assert!(app.shows("Changes:[true:Hover]"));

    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "hidden immediately when disabled");
    assert!(
        app.shows("Changes:[true:Hover]"),
        "disabling emits no OpenChange; got {:?}",
        app.screen().texts()
    );

    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        !app.shows("Tip"),
        "re-enabling does not ghost-reopen after uncontrolled state reset"
    );

    // Move away and hover again to reopen, then disable and exercise both
    // hint hide and hint show while disabled: neither emits OpenChange.
    app.hover("id:away").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        app.shows("Changes:[true:Hover]"),
        "leaving after reset emits no stale false OpenChange; got {:?}",
        app.screen().texts()
    );

    app.hover("id:trigger").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.shows("Tip"), "reopened on fresh hover");
    assert!(app.shows("Changes:[true:Hover true:Hover]"));

    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "hidden when disabled again");

    app.hover("id:away").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        app.shows("Changes:[true:Hover true:Hover]"),
        "hint hide while disabled must not emit OpenChange; got {:?}",
        app.screen().texts()
    );

    app.hover("id:trigger").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(!app.shows("Tip"), "hint show while disabled stays hidden");
    app.hover("id:away").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        app.shows("Changes:[true:Hover true:Hover]"),
        "hint show/hide while disabled must not emit OpenChange; got {:?}",
        app.screen().texts()
    );

    // Re-enabling keeps it closed until a new hover opens it normally.
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"));
    app.hover("id:trigger").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.shows("Tip"), "works normally once re-enabled");
}

#[test]
fn disabling_an_open_uncontrolled_terminal_tooltip_resets_its_state_and_ignores_focus_hide() {
    #[component]
    fn DisabledTerminalTooltipScreen() -> impl IntoElement {
        let disabled = signal(false);
        let changes = signal(Vec::<String>::new());
        on_key("f8", move |_| disabled.update(|d| *d = !*d));
        view()
            .pt(px(100.0))
            .pl(px(40.0))
            .child(
                view()
                    .test_id("trigger")
                    .w(px(80.0))
                    .h(px(30.0))
                    .focusable(true)
                    .tooltip(
                        tooltip()
                            .disabled(move || disabled.get())
                            .on_open_change(move |e: &TooltipEvent| {
                                if let TooltipEvent::OpenChange(open, reason) = e {
                                    changes.update(|c| c.push(format!("{open}:{reason:?}")));
                                }
                            })
                            .child(text("Tip")),
                    )
                    .child(text("Trigger")),
            )
            .child(view().test_id("next").focusable(true).child(text("Next")))
            .child(text(move || {
                format!("Changes:[{}]", changes.get().join(" "))
            }))
    }

    let mut app = start_on(
        nsh_testing::windowed_root::<DisabledTerminalTooltipScreen>(),
        false,
        Os::Linux,
        Idiom::Terminal,
    )
    .app;

    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "shown for keyboard focus in terminal");
    assert!(app.shows("Changes:[true:Focus]"));

    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "hidden when disabled in terminal");

    // Moving focus away while disabled must not emit OpenChange(false, Focus).
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        app.shows("Changes:[true:Focus]"),
        "focus hint hide while disabled must not emit OpenChange; got {:?}",
        app.screen().texts()
    );

    // Re-enabling without refocusing must not ghost-reopen.
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "does not ghost-reopen in terminal");

    // Refocusing reopens normally.
    app.press_key("shift+tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Tip"), "reopens on fresh keyboard focus");
}

#[test]
fn disabling_a_default_open_tooltip_does_not_reopen_it_when_reenabled() {
    #[derive(Clone, PartialEq, Props)]
    struct DefaultOpenDisabledProps {
        initially_disabled: bool,
    }

    #[component]
    fn DefaultOpenDisabledScreen(props: DefaultOpenDisabledProps) -> impl IntoElement {
        let disabled = signal(props.initially_disabled);
        on_key("f8", move |_| disabled.update(|d| *d = !*d));
        view().pt(px(100.0)).pl(px(40.0)).child(
            view()
                .test_id("trigger")
                .w(px(80.0))
                .h(px(30.0))
                .tooltip(
                    tooltip()
                        .default_open(true)
                        .disabled(move || disabled.get())
                        .child(text("Tip")),
                )
                .child(text("Trigger")),
        )
    }

    // Initially enabled with default_open(true), then disabled and re-enabled.
    let mut app = start(
        nsh_testing::windowed_root_with::<DefaultOpenDisabledScreen>(|| DefaultOpenDisabledProps {
            initially_disabled: false,
        }),
        false,
    )
    .app;
    assert!(app.shows("Tip"), "shown initially via default_open(true)");
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "hidden when disabled");
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        !app.shows("Tip"),
        "does not ghost-reopen after default_open tooltip was disabled"
    );

    // Initially disabled with default_open(true), then enabled later.
    let mut app = start(
        nsh_testing::windowed_root_with::<DefaultOpenDisabledScreen>(|| DefaultOpenDisabledProps {
            initially_disabled: true,
        }),
        false,
    )
    .app;
    assert!(!app.shows("Tip"), "hidden while initially disabled");
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        !app.shows("Tip"),
        "enabling a disabled default_open tooltip does not ghost-reopen it"
    );
}

#[test]
fn disabling_a_tooltip_clears_pending_instant_entrance() {
    #[component]
    fn DisabledInstantEntranceScreen() -> impl IntoElement {
        let pen_open = signal(false);
        let pen_disabled = signal(false);
        on_key("f8", move |_| pen_disabled.update(|d| *d = !*d));
        on_key("f9", move |_| pen_open.set(true));
        view()
            .pt(px(100.0))
            .pl(px(40.0))
            .child(
                view()
                    .flex_row()
                    .child(
                        view()
                            .test_id("move")
                            .w(px(60.0))
                            .h(px(30.0))
                            .tooltip(
                                tooltip()
                                    .starting_class("transition-opacity duration-200 opacity-0")
                                    .child(view().test_id("move-tip").child(text("move-tip"))),
                            )
                            .child(text("move")),
                    )
                    .child(
                        view()
                            .test_id("pen")
                            .w(px(60.0))
                            .h(px(30.0))
                            .tooltip(
                                tooltip()
                                    .open(move || Some(pen_open.get()))
                                    .disabled(move || pen_disabled.get())
                                    .starting_class("transition-opacity duration-200 opacity-0")
                                    .child(view().test_id("pen-tip").child(text("pen-tip"))),
                            )
                            .child(text("pen")),
                    ),
            )
            .child(view().test_id("away").h(px(200.0)).child(text("Away")))
    }

    let mut app = start(
        nsh_testing::windowed_root::<DisabledInstantEntranceScreen>(),
        false,
    );
    app.app.hover("id:move").unwrap();
    app.app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.app.shows("move-tip"));

    // Hovering pen within the grace period requests HintReason::Instant, which
    // queues `at_once = true` while controlled `open` stays false.
    app.app.hover("id:pen").unwrap();
    app.app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.app.shows("pen-tip"));

    // Disabling must clear `at_once`, so re-enabling and opening later uses its
    // normal starting look instead of skipping the entrance.
    app.app.press_key("f8").unwrap();
    app.app.run_for(Duration::from_millis(20)).unwrap();
    app.app.press_key("f8").unwrap();
    app.app.press_key("f9").unwrap();
    app.app.wait_for("pen-tip").unwrap();
    assert_eq!(
        app.popup_styles("pen-tip").first(),
        Some(&0.0),
        "disabling must clear pending at_once so later opening uses starting_class; got {:?}",
        app.popup_styles("pen-tip")
    );
}

#[test]
fn disabled_controlled_tooltip_hides_ignores_hint_events_and_restores_when_reenabled() {
    #[component]
    fn DisabledControlledTooltipScreen() -> impl IntoElement {
        let open = signal(true);
        let disabled = signal(false);
        let changes = signal(Vec::<String>::new());
        on_key("f8", move |_| disabled.update(|d| *d = !*d));
        on_key("f9", move |_| open.update(|o| *o = !*o));
        view()
            .pt(px(100.0))
            .pl(px(40.0))
            .child(
                view()
                    .test_id("trigger")
                    .w(px(80.0))
                    .h(px(30.0))
                    .focusable(true)
                    .tooltip(
                        tooltip()
                            .open(move || Some(open.get()))
                            .disabled(move || disabled.get())
                            .on_open_change(move |e: &TooltipEvent| {
                                if let TooltipEvent::OpenChange(next, reason) = e {
                                    changes.update(|c| c.push(format!("{next}:{reason:?}")));
                                }
                            })
                            .child(text("Tip")),
                    )
                    .child(text("Trigger")),
            )
            .child(
                view()
                    .test_id("away")
                    .focusable(true)
                    .h(px(200.0))
                    .child(text("Away")),
            )
            .child(text(move || {
                format!("Changes:[{}]", changes.get().join(" "))
            }))
    }

    let mut app = start_on(
        nsh_testing::windowed_root::<DisabledControlledTooltipScreen>(),
        false,
        Os::Windows,
        Idiom::Desktop,
    )
    .app;

    assert!(app.shows("Tip"), "shown while controlled open=true");
    assert!(app.shows("Changes:[]"));

    // Disabling hides it without emitting OpenChange.
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "hidden while disabled");
    assert!(app.shows("Changes:[]"));

    // Both pointer and focus hint show/hide events are ignored while disabled.
    app.hover("id:trigger").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    app.hover("id:away").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"), "stays hidden across hint events");
    assert!(
        app.shows("Changes:[]"),
        "controlled tooltip while disabled must not emit spurious OpenChange; got {:?}",
        app.screen().texts()
    );

    // Re-enabling respects the controlled `open = Some(true)` prop again.
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        app.shows("Tip"),
        "restores controlled open=true on re-enable"
    );
    assert!(app.shows("Changes:[]"));

    // Updating controlled `open` to false while disabled is respected on re-enable.
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.shows("Tip"));
    app.press_key("f9").unwrap();
    app.press_key("f8").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        !app.shows("Tip"),
        "respects controlled open=false on re-enable"
    );
    assert!(app.shows("Changes:[]"));
}

#[test]
fn popover_external_anchor_places_popup_and_keeps_trigger_outside_and_focus_rules() {
    use nsh_core::element::{ElementTarget, Placement};

    #[component]
    fn AnchoredPopover() -> impl IntoElement {
        let external = element_ref();
        let use_external = signal(true);
        let focused = signal(false);
        let events = signal(Vec::<String>::new());
        view()
            .w(px(390.0))
            .h(px(600.0))
            .child(text(move || format!("trigger-focused:{}", focused.get())))
            .child(text(move || format!("events:{}", events.get().join(","))))
            .child(
                view()
                    .test_id("toggle-anchor")
                    .focusable(false)
                    .absolute()
                    .left(px(10.0))
                    .top(px(500.0))
                    .w(px(60.0))
                    .h(px(30.0))
                    .on_press(move || use_external.update(|v| *v = !*v)),
            )
            .child(
                view().absolute().left(px(10.0)).top(px(40.0)).child(
                    popover()
                        .anchor(move || {
                            if use_external.get() {
                                Option::<ElementTarget>::from(external)
                            } else {
                                None
                            }
                        })
                        .placement(Placement::Bottom)
                        .on_open_change(move |e: &PopoverEvent| {
                            if let PopoverEvent::OpenChange(open, reason) = e {
                                events.update(|log| log.push(format!("{open}:{reason:?}")));
                            }
                        })
                        .on_cancel(move || events.update(|log| log.push("cancel".into())))
                        .trigger(
                            view()
                                .test_id("opener")
                                .focusable(true)
                                .w(px(80.0))
                                .h(px(30.0))
                                .on_focus(move || focused.set(true))
                                .on_blur(move || focused.set(false))
                                .child(text("Open")),
                        )
                        .child(
                            view().test_id("panel").w(px(100.0)).h(px(40.0)).child(
                                view()
                                    .test_id("inside-btn")
                                    .focusable(true)
                                    .w(px(80.0))
                                    .h(px(24.0))
                                    .on_press(|| {})
                                    .child(text("Inside")),
                            ),
                        ),
                ),
            )
            .child(
                view()
                    .test_id("external-anchor")
                    .element_ref(&external)
                    .absolute()
                    .left(px(200.0))
                    .top(px(300.0))
                    .w(px(80.0))
                    .h(px(40.0))
                    .on_press(|| {}),
            )
    }

    let mut app = start(nsh_testing::windowed_root::<AnchoredPopover>(), true).app;
    let panel_origin = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("panel"))
            .expect("popover panel")
            .bounds
            .origin
    };

    // 1. Opening via pointer and pressing the opener a second time must close cleanly
    //    with TriggerPress only (never PressOutside + Cancel + reopen).
    app.press("id:opener").unwrap();
    app.wait_for("id:panel").unwrap();
    let origin = panel_origin(&app);
    assert!(
        origin.y.0 >= 339.0 && origin.x.0 >= 150.0,
        "popup should be placed below external anchor (200, 340), got ({}, {})",
        origin.x.0,
        origin.y.0
    );
    app.press("id:opener").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        !app.screen().matches("id:panel").unwrap(),
        "second press on trigger must close the popover instead of closing and reopening"
    );
    assert!(
        app.shows("events:true:TriggerPress,false:TriggerPress"),
        "expected clean open/close via TriggerPress with no Cancel; got {:?}",
        app.screen().texts()
    );

    // 2. Pressing the separate external anchor counts as a press outside.
    app.press("id:opener").unwrap();
    app.wait_for("id:panel").unwrap();
    app.press("id:external-anchor").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        !app.screen().matches("id:panel").unwrap(),
        "pressing the separate external anchor must close via PressOutside"
    );
    assert!(
        app.shows(
            "events:true:TriggerPress,false:TriggerPress,true:TriggerPress,cancel,false:PressOutside"
        ),
        "expected Cancel + PressOutside when pressing separate anchor; got {:?}",
        app.screen().texts()
    );

    // 3. Keyboard open -> Tab inside -> Escape returns focus to opener.
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("trigger-focused:true"));
    app.press_key("enter").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.wait_for("id:panel").unwrap();
    app.press_key("tab").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("trigger-focused:false"));
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(!app.screen().matches("id:panel").unwrap());
    assert!(
        app.shows("trigger-focused:true"),
        "closing externally anchored popover via Escape must return focus to its trigger"
    );

    // 4. Clearing anchor falls back to placing against the trigger at (10, 40 + 30 = 70).
    app.press("id:toggle-anchor").unwrap();
    app.press("id:opener").unwrap();
    app.wait_for("id:panel").unwrap();
    let origin = panel_origin(&app);
    assert!(
        origin.y.0 >= 69.0 && origin.y.0 < 120.0 && origin.x.0 < 60.0,
        "clearing anchor should fall back to trigger placement (10, 70), got ({}, {})",
        origin.x.0,
        origin.y.0
    );
}

#[test]
fn triggerless_externally_anchored_popover_treats_anchor_press_as_outside() {
    use nsh_core::element::Placement;

    #[component]
    fn TriggerlessPopover() -> impl IntoElement {
        let external = element_ref();
        let open = signal(false);
        let events = signal(Vec::<String>::new());
        view()
            .w(px(390.0))
            .h(px(600.0))
            .child(text(move || format!("events:{}", events.get().join(","))))
            .child(
                view()
                    .test_id("external-anchor")
                    .element_ref(&external)
                    .absolute()
                    .left(px(150.0))
                    .top(px(200.0))
                    .w(px(80.0))
                    .h(px(40.0))
                    .on_press(|| {}),
            )
            .child(
                view()
                    .test_id("open-btn")
                    .absolute()
                    .left(px(10.0))
                    .top(px(10.0))
                    .w(px(60.0))
                    .h(px(30.0))
                    .on_press(move || open.set(true)),
            )
            .child(
                popover()
                    .open(move || Some(open.get()))
                    .anchor(external)
                    .placement(Placement::Bottom)
                    .on_open_change(move |e: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(next, reason) = e {
                            events.update(|log| log.push(format!("{next}:{reason:?}")));
                            open.set(*next);
                        }
                    })
                    .on_cancel(move || events.update(|log| log.push("cancel".into())))
                    .child(view().test_id("panel").w(px(100.0)).h(px(40.0))),
            )
    }

    let mut app = start(nsh_testing::windowed_root::<TriggerlessPopover>(), true).app;
    app.press("id:open-btn").unwrap();
    app.wait_for("id:panel").unwrap();

    // Without a trigger slot, pressing the placement-only external anchor must
    // still be treated as PressOutside (never silently treated as a trigger).
    app.press("id:external-anchor").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(
        !app.screen().matches("id:panel").unwrap(),
        "pressing the external anchor on a triggerless popover must close it"
    );
    assert!(
        app.shows("events:cancel,false:PressOutside"),
        "expected Cancel + PressOutside on triggerless popover; got {:?}",
        app.screen().texts()
    );
}

#[test]
fn popover_default_open_with_static_none_anchor_places_against_trigger() {
    use nsh_core::element::{ElementTarget, Placement};

    #[component]
    fn DefaultOpenStaticNonePopover() -> impl IntoElement {
        view().w(px(390.0)).h(px(600.0)).child(
            view().absolute().left(px(120.0)).top(px(180.0)).child(
                popover()
                    .default_open(true)
                    .anchor(None::<ElementTarget>)
                    .placement(Placement::Bottom)
                    .trigger(
                        view()
                            .test_id("trigger")
                            .w(px(80.0))
                            .h(px(40.0))
                            .child(text("Open")),
                    )
                    .child(view().test_id("static-panel").w(px(60.0)).h(px(30.0))),
            ),
        )
    }

    let app = start(
        nsh_testing::windowed_root::<DefaultOpenStaticNonePopover>(),
        true,
    )
    .app;
    let panel = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("static-panel"))
        .expect("static-panel");
    assert!(
        panel.bounds.origin.y.0 >= 219.0 && panel.bounds.origin.x.0 >= 120.0,
        "static None anchor with default_open(true) must resolve the trigger at mount (120..200, 220), got ({}, {})",
        panel.bounds.origin.x.0,
        panel.bounds.origin.y.0
    );
}
