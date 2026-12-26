//! `RadioGroup`: one stop of the keyboard focus, at the checked radio (else
//! the first enabled one); the arrow keys move between the radios past
//! disabled ones, around the ends, and check the radio they reach; in a
//! right-to-left layout Left and Right trade places. On macOS, where Tab
//! stops at views that take presses.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nsh_base::{radio, radio_group};
use nsh_core::{MountItem, Size, element::Root, geometry::Axis, platform::Os, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

const PLANS: [&str; 4] = ["Free", "Plus", "Team", "Enterprise"];

fn start<C: Component<Props = ()>>() -> Headless {
    launch(nsh_testing::windowed_root::<C>())
}

fn launch(root: Root) -> Headless {
    launch_in(root, false)
}

fn launch_in(root: Root, rtl: bool) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(root)
    };
    config.environment.os = Os::MacOs;
    config.environment.rtl = rtl;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app
}

/// Four plans, the third disabled, none checked at first; a button after
/// the group. The texts say which plan is checked, how many changes the
/// radios reported, and whether the button was pressed.
#[component]
fn Plans() -> impl IntoElement {
    let plan = signal(None::<usize>);
    let changes = signal(0u32);
    let after = signal(false);
    let option = move |i: usize| {
        radio()
            .checked(move || plan.get() == Some(i))
            .disabled(i == 2)
            .on_change(move |checked: &bool| {
                assert!(*checked, "a radio asks to be checked");
                changes.update(|n| *n += 1);
                plan.set(Some(i));
            })
            .child(text(PLANS[i]))
    };
    view()
        .child(
            radio_group()
                .child(option(0))
                .child(option(1))
                .child(option(2))
                .child(option(3)),
        )
        .child(
            view()
                .on_press(move || after.set(true))
                .child(text("Continue")),
        )
        .child(text(move || {
            format!("plan:{}", plan.get().map_or("none", |i| PLANS[i]))
        }))
        .child(text(move || format!("changes:{}", changes.get())))
        .child(text(move || format!("after:{}", after.get())))
}

/// A named set: screen readers say the group's name as they enter it,
/// and its radios stay elements of their own.
#[component]
fn NamedPlans() -> impl IntoElement {
    radio_group()
        .accessibility_label("Plan")
        .child(radio().checked(true).child(text("Free")))
        .child(radio().child(text("Plus")))
}

#[test]
fn a_group_takes_the_name_the_app_gives_it() {
    let app = start::<NamedPlans>();
    let screen = app.screen();
    assert_eq!(screen.count("role:radiogroup[Plan]"), Ok(1));
    assert_eq!(screen.count("role:radiogroup[Plan] >> role:radio"), Ok(2));
    // A group the app does not name is not called that.
    let app = start::<Plans>();
    assert_eq!(app.screen().count("role:radiogroup"), Ok(1));
    assert_eq!(app.screen().count("role:radiogroup[Plan]"), Ok(0));
}

#[test]
fn with_none_checked_tab_enters_at_the_first_radio_and_space_checks_it() {
    let mut app = start::<Plans>();
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    app.wait_for("text:changes:1").unwrap();
    // A checked radio reports nothing.
    app.press_key("space").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    app.wait_for("text:changes:1").unwrap();
}

#[test]
fn arrows_move_and_check_wrapping_and_skipping_disabled_radios() {
    let mut app = start::<Plans>();
    app.press_key("tab").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    // Team is disabled: Down goes on to Enterprise.
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    // Past the end, around to the first.
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.wait_for("text:changes:5").unwrap();
}

#[test]
fn right_to_left_trades_left_and_right_and_keeps_up_and_down() {
    let mut app = launch_in(nsh_testing::windowed_root::<Plans>(), true);
    app.press_key("tab").unwrap();
    // Left is the next radio, Right the previous.
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.wait_for("text:changes:5").unwrap();
}

/// The four plans along `axis` when the app gives one, the third disabled,
/// none checked at first. The text says which plan is checked.
fn axis_plans(axis: Option<Axis>) -> impl IntoElement {
    let plan = signal(None::<usize>);
    let option = move |i: usize| {
        radio()
            .checked(move || plan.get() == Some(i))
            .disabled(i == 2)
            .on_change(move |checked: &bool| {
                assert!(*checked, "a radio asks to be checked");
                plan.set(Some(i));
            })
            .child(text(PLANS[i]))
    };
    view()
        .child(
            radio_group()
                .when_some(axis, |group, axis| group.axis(axis))
                .child(option(0))
                .child(option(1))
                .child(option(2))
                .child(option(3)),
        )
        .child(text(move || {
            format!("plan:{}", plan.get().map_or("none", |i| PLANS[i]))
        }))
}

#[component]
fn NoAxisPlans() -> impl IntoElement {
    axis_plans(None)
}

#[component]
fn VerticalPlans() -> impl IntoElement {
    axis_plans(Some(Axis::Vertical))
}

#[component]
fn HorizontalPlans() -> impl IntoElement {
    axis_plans(Some(Axis::Horizontal))
}

#[test]
fn a_vertical_group_reports_its_axis_to_screen_readers() {
    let app = start::<VerticalPlans>();
    assert_eq!(
        app.screen().accessibility_orientation("role:radiogroup"),
        Ok(Some(Axis::Vertical))
    );
}

#[test]
fn a_vertical_group_moves_on_up_and_down_and_not_on_left_and_right() {
    let mut app = start::<VerticalPlans>();
    app.press_key("tab").unwrap();
    // A column's Left and Right are the page's: the focus stays on Free.
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    // Down goes to Plus; Up comes back.
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}

#[test]
fn a_horizontal_group_moves_on_left_and_right_and_not_on_up_and_down() {
    let mut app = start::<HorizontalPlans>();
    app.press_key("tab").unwrap();
    // A row's Up and Down are the page's: the focus stays on Free.
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    // Right goes to Plus; Left comes back.
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}

#[test]
fn a_group_without_an_axis_reports_none_and_keeps_both_pairs() {
    let app = start::<NoAxisPlans>();
    assert_eq!(
        app.screen().accessibility_orientation("role:radiogroup"),
        Ok(None),
        "a group with no axis reports none"
    );
    let mut app = app;
    app.press_key("tab").unwrap();
    // Down moves as Right does.
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    // Right moves as Down does: past the disabled Team to Enterprise.
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    // Up moves as Left does.
    app.press_key("up").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    // Left moves as Up does.
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}

#[test]
fn an_axis_group_still_skips_disabled_radios() {
    let mut app = start::<VerticalPlans>();
    app.press_key("tab").unwrap();
    // Free → Plus: Team is disabled and Down goes past it.
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    // Plus → Enterprise: past the disabled Team.
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    // Past the end, around to the first.
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}

#[test]
fn a_group_declares_an_optional_axis() {
    let declarations = nsh_core::element::declarations(&nsh_base::registry(), &[]);
    let props = declarations
        .split_once("export interface RadioGroupProps")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    assert!(props.contains("axis?: Axis | null;"), "{props}");
}

#[test]
fn the_group_is_one_stop_at_the_checked_radio() {
    let mut app = start::<Plans>();
    app.press_key("tab").unwrap();
    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    // One Tab leaves the group, whatever radio the focus is on.
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:after:true").unwrap();
    // Shift+Tab comes back to the checked radio: Down from there wraps.
    app.press_key("shift+tab").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}

#[derive(Clone, PartialEq, Props)]
struct BoxProps {
    children: Prop<Children>,
}

/// A view of the app's own around some radios: they render after the
/// group's other children.
#[component]
fn Boxed(props: BoxProps) -> impl IntoElement {
    view().child(props.children)
}

/// The plans, the first two inside a component of the app's.
#[component]
fn BoxedPlans() -> impl IntoElement {
    let plan = signal(None::<usize>);
    let option = move |i: usize| {
        radio()
            .checked(move || plan.get() == Some(i))
            .on_change(move |_: &bool| plan.set(Some(i)))
            .child(text(PLANS[i]))
    };
    view()
        .child(
            radio_group()
                .child(boxed().child(option(0)).child(option(1)))
                .child(option(2))
                .child(option(3)),
        )
        .child(text(move || {
            format!("plan:{}", plan.get().map_or("none", |i| PLANS[i]))
        }))
}

#[test]
fn the_radios_are_in_the_order_of_the_tree_wherever_they_render() {
    let mut app = start::<BoxedPlans>();
    // The first radio of the tree, though Team and Enterprise rendered
    // first.
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    for name in ["Plus", "Team", "Enterprise", "Free"] {
        app.press_key("down").unwrap();
        app.wait_for(&format!("text:plan:{name}")).unwrap();
    }
}

/// The plans, each radio inside a view of the app's (a row with a note).
#[component]
fn WrappedPlans() -> impl IntoElement {
    let plan = signal(None::<usize>);
    let option = move |i: usize| {
        view().flex_row().child(
            radio()
                .checked(move || plan.get() == Some(i))
                .on_change(move |_: &bool| plan.set(Some(i)))
                .child(text(PLANS[i])),
        )
    };
    view()
        .child(radio_group().children((0..4).map(option)))
        .child(text(move || {
            format!("plan:{}", plan.get().map_or("none", |i| PLANS[i]))
        }))
}

#[test]
fn radios_inside_views_of_the_group_are_its_radios() {
    let mut app = start::<WrappedPlans>();
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    for name in ["Plus", "Team", "Enterprise", "Free"] {
        app.press_key("down").unwrap();
        app.wait_for(&format!("text:plan:{name}")).unwrap();
    }
}

#[derive(Clone, PartialEq, Props)]
struct ManyProps {
    count: usize,
}

/// A group of `count` radios.
#[component]
fn ManyRadios(props: ManyProps) -> impl IntoElement {
    let checked = signal(0usize);
    view()
        .child(radio_group().children((0..props.count).map(move |i| {
            radio()
                .checked(move || checked.get() == i)
                .on_change(move |_: &bool| checked.set(i))
                .child(text(format!("{i}")))
        })))
        .child(text(move || format!("checked:{}", checked.get())))
}

/// The mount items one Down sends in a group of `count` radios, and
/// whether any made or removed a view.
fn items_per_key(count: usize) -> (usize, usize) {
    let mut app = launch(nsh_testing::windowed_root_with::<ManyRadios>(move || {
        ManyProps { count }
    }));
    let items = Arc::new(AtomicUsize::new(0));
    let made = Arc::new(AtomicUsize::new(0));
    let (seen, created) = (items.clone(), made.clone());
    app.observe(move |_, batch| {
        seen.fetch_add(batch.items.len(), Ordering::Relaxed);
        created.fetch_add(
            batch
                .items
                .iter()
                .filter(|i| matches!(i, MountItem::Create { .. } | MountItem::Delete { .. }))
                .count(),
            Ordering::Relaxed,
        );
    });
    app.press_key("tab").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:checked:1").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    items.store(0, Ordering::Relaxed);
    made.store(0, Ordering::Relaxed);
    app.press_key("down").unwrap();
    app.wait_for("text:checked:2").unwrap();
    app.idle(Duration::from_millis(50)).unwrap();
    (items.load(Ordering::Relaxed), made.load(Ordering::Relaxed))
}

#[test]
fn an_arrow_changes_the_radio_left_and_the_radio_reached_only() {
    let (few, made) = items_per_key(3);
    let (many, _) = items_per_key(40);
    println!("one Down: {few} mount items among 3 radios, {many} among 40");
    assert_eq!(made, 0, "an arrow makes no view");
    assert_eq!(
        few, many,
        "the cost of an arrow does not grow with the radios"
    );
}

/// `hitSlop` widens where presses count past its bounds, as a view's
/// does: the platforms get it on the radio's pressable view, it follows a
/// binding, and a radio without one gets none.
mod hit_slop {
    use std::sync::{Arc, Mutex};

    use nsh_base::{radio, radio_group};
    use nsh_core::{EdgeInsets, MountBatch, MountItem, NodeId, Size, prelude::*};
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;

    /// Every batch's items.
    type Seen = Arc<Mutex<Vec<MountItem>>>;

    fn start<C: Component<Props = ()>>() -> (Headless, Seen) {
        let config = EngineConfig {
            viewport: Size::new(px(390.0), px(844.0)),
            ..EngineConfig::new(nsh_testing::windowed_root::<C>())
        };
        let mut app = Headless::start(config).unwrap();
        let seen = Seen::default();
        let log = seen.clone();
        app.observe(move |_: &str, batch: &MountBatch| {
            log.lock().unwrap().extend(batch.items.iter().cloned());
        });
        app.first_render().unwrap();
        (app, seen)
    }

    /// The hit slop the platforms last got for view `id` (none: zero).
    fn hit_slop(seen: &Seen, id: NodeId) -> EdgeInsets {
        seen.lock()
            .unwrap()
            .iter()
            .filter_map(|item| match item {
                MountItem::ViewProps { id: of, props } if *of == id => Some(props.hit_slop),
                _ => None,
            })
            .next_back()
            .unwrap_or_default()
    }

    fn target(app: &Headless, selector: &str) -> NodeId {
        app.screen()
            .press_target(selector)
            .unwrap()
            .unwrap_or_else(|| panic!("no pressable {selector}"))
    }

    /// A group's small radio with a slop on every side, a radio whose slop
    /// the app widens, and a radio with none.
    #[component]
    fn SmallRadios() -> impl IntoElement {
        let changes = signal(0u32);
        let wide = signal(false);
        radio_group()
            .child(
                radio()
                    .hit_slop(EdgeInsets::all(px(12.0)))
                    .accessibility_label("Free")
                    .on_change(move |_: &bool| changes.update(|n| *n += 1))
                    .child(text("·")),
            )
            .child(
                radio()
                    .hit_slop(Prop::bind(move || match wide.get() {
                        true => EdgeInsets {
                            top: px(4.0),
                            left: px(2.0),
                            ..EdgeInsets::default()
                        },
                        false => EdgeInsets::default(),
                    }))
                    .child(text("Grows")),
            )
            .child(
                radio()
                    .on_change(move |_: &bool| wide.set(true))
                    .child(text("Widen")),
            )
            .child(text(move || format!("changes:{}", changes.get())))
    }

    #[test]
    fn hit_slop_reaches_the_pressable_view() {
        let (mut app, seen) = start::<SmallRadios>();
        let small = target(&app, "label:Free");
        assert_eq!(hit_slop(&seen, small), EdgeInsets::all(px(12.0)));
        // The slop changes nothing of what a press does.
        app.press("label:Free").unwrap();
        app.wait_for("text:changes:1").unwrap();
    }

    #[test]
    fn hit_slop_follows_a_binding_and_is_none_by_default() {
        let (mut app, seen) = start::<SmallRadios>();
        let grows = target(&app, "text:Grows");
        let widen = target(&app, "text:Widen");
        assert_eq!(hit_slop(&seen, grows), EdgeInsets::default());
        app.press("text:Widen").unwrap();
        let expected = EdgeInsets {
            top: px(4.0),
            left: px(2.0),
            ..EdgeInsets::default()
        };
        assert_eq!(hit_slop(&seen, grows), expected);
        // A radio without `hitSlop` never gets one.
        assert_eq!(hit_slop(&seen, widen), EdgeInsets::default());
    }
}

/// A named group the app describes by its help line.
#[component]
fn DescribedPlans() -> impl IntoElement {
    let help = element_ref();
    view()
        .child(
            radio_group()
                .accessibility_label("Plan")
                .accessibility_described_by(help)
                .child(radio().checked(true).child(text("Free")))
                .child(radio().child(text("Plus"))),
        )
        .child(text("You can change plans later.").element_ref(&help))
}

#[test]
fn a_groups_help_line_is_read_on_each_radio() {
    let app = start::<DescribedPlans>();
    let screen = app.screen();
    let help = screen.id("text:You can change plans later.").unwrap();
    for radio in ["role:radio[Free]", "role:radio[Plus]"] {
        assert_eq!(screen.accessibility_described_by(radio), Ok(Some(help)));
        assert_eq!(
            screen.accessibility_description(radio),
            Ok(Some("You can change plans later.".to_owned()))
        );
    }
    // The radios take the focus, not the set (a group is no element of
    // its own for VoiceOver on iOS), so it is not read twice.
    assert_eq!(
        screen.accessibility_described_by("role:radiogroup[Plan]"),
        Ok(None)
    );
}

/// A required set and a lone radio, both invalid once Submit is pressed:
/// the group's `invalid` on one set, the radio's own on the other.
#[component]
fn InvalidPlans() -> impl IntoElement {
    let error = signal(false);
    view()
        .child(
            radio_group()
                .accessibility_label("Plan")
                .invalid(Prop::bind(move || error.get()))
                .child(
                    radio()
                        .accessibility_label("Free")
                        .child(text("Free option")),
                )
                .child(radio().accessibility_label("Pro").child(text("Pro option"))),
        )
        .child(
            radio()
                .accessibility_label("Alone")
                .invalid(Prop::bind(move || error.get()))
                .child(text("Alone option")),
        )
        .child(
            radio()
                .accessibility_label("Valid")
                .child(text("Valid option")),
        )
        .child(
            view()
                .on_press(move |_: &()| error.set(true))
                .child(text("Submit")),
        )
}

#[test]
fn invalid_reaches_each_radio_from_the_group_or_its_own_prop() {
    let mut app = start::<InvalidPlans>();
    let invalid = |app: &mut Headless, label: &str| {
        app.screen()
            .accessibility_state(&format!("label:{label}"))
            .unwrap()
            .invalid
    };
    for label in ["Free", "Pro", "Alone", "Valid"] {
        assert!(!invalid(&mut app, label), "{label} starts valid");
    }
    app.press("text:Submit").unwrap();
    for label in ["Free", "Pro", "Alone"] {
        assert!(invalid(&mut app, label), "{label} is invalid");
    }
    assert!(
        !invalid(&mut app, "Valid"),
        "a radio left alone stays valid"
    );
    let state = app.screen().accessibility_state("label:Pro").unwrap();
    assert!(state.checked.is_some(), "and its value stays");
}

fn local_direction_radios(axis: Option<Axis>, local_rtl: bool) -> impl IntoElement {
    let plan = signal(None::<usize>);
    let option = move |i: usize| {
        radio()
            .checked(move || plan.get() == Some(i))
            .disabled(i == 2)
            .accessibility_label(PLANS[i])
            .on_change(move |checked: &bool| {
                assert!(*checked, "a radio asks to be checked");
                plan.set(Some(i));
            })
            .child(text(PLANS[i]))
    };
    view()
        .w(px(390.0))
        .child(
            view()
                .direction(if local_rtl {
                    LayoutDirection::Rtl
                } else {
                    LayoutDirection::Ltr
                })
                .child(
                    radio_group()
                        .when_some(axis, |group, axis| group.axis(axis))
                        .when(axis != Some(Axis::Vertical), |group| group.flex_row())
                        .child(option(0))
                        .child(option(1))
                        .child(option(2))
                        .child(option(3)),
                ),
        )
        .child(text(move || {
            format!("plan:{}", plan.get().map_or("none", |i| PLANS[i]))
        }))
}

#[test]
fn local_rtl_horizontal_radio_group_trades_left_and_right() {
    #[component]
    fn LocalRtlHorizontalRadios() -> impl IntoElement {
        local_direction_radios(Some(Axis::Horizontal), true)
    }
    let mut app = launch_in(
        nsh_testing::windowed_root::<LocalRtlHorizontalRadios>(),
        false,
    );
    let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
    assert!(bounds("role:radio[Plus]").left() < bounds("role:radio[Free]").left());
    app.press_key("tab").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Enterprise").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("up").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
}

#[test]
fn local_rtl_unspecified_radio_group_trades_left_and_right_and_keeps_up_and_down() {
    #[component]
    fn LocalRtlAutoRadios() -> impl IntoElement {
        local_direction_radios(None, true)
    }
    let mut app = launch_in(nsh_testing::windowed_root::<LocalRtlAutoRadios>(), false);
    app.press_key("tab").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}

#[test]
fn root_rtl_with_local_ltr_horizontal_radio_group_keeps_right_as_next() {
    #[component]
    fn LocalLtrInRtlRadios() -> impl IntoElement {
        local_direction_radios(Some(Axis::Horizontal), false)
    }
    let mut app = launch_in(nsh_testing::windowed_root::<LocalLtrInRtlRadios>(), true);
    let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
    assert!(bounds("role:radio[Plus]").left() > bounds("role:radio[Free]").left());
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}

#[test]
fn local_rtl_vertical_radio_group_keeps_up_and_down_and_ignores_left_and_right() {
    #[component]
    fn LocalRtlVerticalRadios() -> impl IntoElement {
        local_direction_radios(Some(Axis::Vertical), true)
    }
    let mut app = launch_in(
        nsh_testing::windowed_root::<LocalRtlVerticalRadios>(),
        false,
    );
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    app.press_key("left").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:plan:Free").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:plan:Plus").unwrap();
    app.press_key("up").unwrap();
    app.wait_for("text:plan:Free").unwrap();
}
