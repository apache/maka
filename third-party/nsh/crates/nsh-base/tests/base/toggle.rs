//! `Toggle` and `ToggleGroup`: a toggle reports the value it asks for and
//! shows the one the app passes back, as a button with a pressed state; a
//! group is a toolbar, one stop of the keyboard focus, at the first pressed
//! toggle (else the first enabled one), whose arrow keys, Home and End move
//! the focus past disabled toggles, around the ends, without pressing
//! anything (Left and Right traded in a right-to-left layout). On macOS, where Tab stops at views that take presses.

use std::time::Duration;

use nsh_base::{toggle, toggle_group, toolbar};
use nsh_core::{Checked, Size, geometry::Axis, platform::Os, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

const MARKS: [&str; 4] = ["Bold", "Italic", "Strikethrough", "Underline"];

fn start<C: Component<Props = ()>>() -> Headless {
    start_in::<C>(false)
}

fn start_in<C: Component<Props = ()>>(rtl: bool) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    };
    config.environment.os = Os::MacOs;
    config.environment.rtl = rtl;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    app
}

fn pressed(app: &Headless, selector: &str) -> Option<Checked> {
    app.screen().accessibility_state(selector).unwrap().pressed
}

/// A favorite toggle alone, then a toolbar of four marks, the third
/// disabled, Italic pressed at first; a button after the toolbar. A switch
/// disables the whole toolbar. The texts say which marks are pressed, how
/// many changes the toggles reported, and whether the button was pressed.
#[component]
fn Formatting() -> impl IntoElement {
    let favorite = signal(false);
    let marks = signal([false, true, false, false]);
    let changes = signal(0u32);
    let locked = signal(false);
    let after = signal(false);
    let mark = move |i: usize| {
        toggle()
            .pressed(move || marks.get()[i])
            .disabled(i == 2)
            .accessibility_label(MARKS[i])
            .on_change(move |next: &bool| {
                changes.update(|n| *n += 1);
                marks.update(|m| m[i] = *next);
            })
            .child(text(&MARKS[i][..1]))
    };
    view()
        .child(
            toggle()
                .pressed(move || favorite.get())
                .accessibility_label("Favorite")
                .on_change(move |next: &bool| favorite.set(*next))
                .child(text("★")),
        )
        .child(
            toggle_group()
                .flex_row()
                .disabled(move || locked.get())
                .child(mark(0))
                .child(mark(1))
                .child(mark(2))
                .child(mark(3)),
        )
        .child(
            view()
                .on_press(move || after.set(true))
                .child(text("Continue")),
        )
        .child(
            view()
                .on_press(move || locked.update(|l| *l = !*l))
                .child(text("Lock")),
        )
        .child(text(move || {
            let on: Vec<_> = (0..4)
                .filter(|&i| marks.get()[i])
                .map(|i| MARKS[i])
                .collect();
            format!(
                "marks:{}",
                if on.is_empty() {
                    "none".into()
                } else {
                    on.join(",")
                }
            )
        }))
        .child(text(move || format!("changes:{}", changes.get())))
        .child(text(move || format!("favorite:{}", favorite.get())))
        .child(text(move || format!("after:{}", after.get())))
}

#[test]
fn a_press_asks_for_the_other_value_and_shows_the_one_passed_back() {
    let mut app = start::<Formatting>();
    assert_eq!(pressed(&app, "role:button[Favorite]"), Some(Checked::False));
    app.press("role:button[Favorite]").unwrap();
    app.wait_for("text:favorite:true").unwrap();
    assert_eq!(pressed(&app, "role:button[Favorite]"), Some(Checked::True));
    app.press("role:button[Favorite]").unwrap();
    app.wait_for("text:favorite:false").unwrap();
    assert_eq!(pressed(&app, "role:button[Favorite]"), Some(Checked::False));
}

#[test]
fn the_group_is_a_toolbar_of_toggle_buttons() {
    let app = start::<Formatting>();
    let screen = app.screen();
    assert_eq!(screen.count("role:toolbar"), Ok(1));
    assert_eq!(screen.count("role:toolbar >> role:button"), Ok(4));
    assert_eq!(pressed(&app, "role:button[Bold]"), Some(Checked::False));
    assert_eq!(pressed(&app, "role:button[Italic]"), Some(Checked::True));
}

#[test]
fn space_and_return_press_the_focused_toggle() {
    let mut app = start::<Formatting>();
    // The favorite, then the toolbar at its pressed toggle: Italic.
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:none").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:marks:Italic").unwrap();
    app.wait_for("text:changes:2").unwrap();
}

#[test]
fn arrows_move_the_focus_without_pressing_wrapping_and_skipping_disabled_toggles() {
    let mut app = start::<Formatting>();
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    // Italic → Underline: Strikethrough is disabled.
    app.press_key("right").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    app.wait_for("text:changes:0").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Italic,Underline").unwrap();
    // Past the end, around to Bold; Down moves as Right does.
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Bold,Italic,Underline").unwrap();
    // Left and Up back around the start.
    app.press_key("left").unwrap();
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Bold,Underline").unwrap();
    app.wait_for("text:changes:3").unwrap();
}

#[test]
fn right_to_left_trades_left_and_right_and_keeps_up_and_down() {
    let mut app = start_in::<Formatting>(true);
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    // Italic → Underline: Left is the next toggle.
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Italic,Underline").unwrap();
    // Right back to Italic.
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Underline").unwrap();
    // Up is still the previous one.
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Bold,Underline").unwrap();
    app.wait_for("text:changes:3").unwrap();
}

#[test]
fn home_and_end_go_to_the_first_and_last_enabled_toggle() {
    let mut app = start::<Formatting>();
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("home").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Bold,Italic").unwrap();
    app.press_key("end").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:Bold,Italic,Underline").unwrap();
}

#[test]
fn the_group_is_one_stop_at_the_first_pressed_toggle() {
    let mut app = start::<Formatting>();
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    // One Tab leaves the toolbar, whatever toggle the focus is on.
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:after:true").unwrap();
    // Shift+Tab comes back to Italic, the pressed one.
    app.press_key("shift+tab").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:marks:none").unwrap();
}

#[test]
fn a_disabled_group_disables_its_toggles() {
    let mut app = start::<Formatting>();
    app.press("text:Lock").unwrap();
    app.wait(Duration::from_millis(50)).unwrap();
    // A press finds no enabled view to press.
    assert!(app.press("role:button[Bold]").is_err());
    app.wait_for("text:changes:0").unwrap();
    // No toggle is a stop: Tab goes from the favorite on to the button.
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:after:true").unwrap();
    // Enabled again, its toggles take presses.
    app.press("text:Lock").unwrap();
    app.press("role:button[Bold]").unwrap();
    app.wait_for("text:marks:Bold,Italic").unwrap();
}

/// A group of four toggles (the third disabled, Italic pressed at first),
/// with `axis` when the app gives one. The text says which toggles are
/// pressed.
fn axis_group(axis: Option<Axis>) -> impl IntoElement {
    let marks = signal([false, true, false, false]);
    let mark = move |i: usize| {
        toggle()
            .pressed(move || marks.get()[i])
            .disabled(i == 2)
            .accessibility_label(MARKS[i])
            .on_change(move |next: &bool| marks.update(|m| m[i] = *next))
            .child(text(&MARKS[i][..1]))
    };
    view()
        .child(
            toggle_group()
                .when_some(axis, |group, axis| group.axis(axis))
                .child(mark(0))
                .child(mark(1))
                .child(mark(2))
                .child(mark(3)),
        )
        .child(text(move || {
            let on: Vec<_> = (0..4)
                .filter(|&i| marks.get()[i])
                .map(|i| MARKS[i])
                .collect();
            format!(
                "axis-marks:{}",
                if on.is_empty() {
                    "none".to_owned()
                } else {
                    on.join(",")
                }
            )
        }))
}

#[component]
fn NoAxisGroup() -> impl IntoElement {
    axis_group(None)
}

#[component]
fn VerticalGroup() -> impl IntoElement {
    axis_group(Some(Axis::Vertical))
}

#[component]
fn HorizontalGroup() -> impl IntoElement {
    axis_group(Some(Axis::Horizontal))
}

/// A vertical toolbar whose only run is a `ToggleGroup` with the opposite
/// (horizontal) axis, over which the toolbar's axis wins. The text says
/// which toggles are pressed.
#[component]
fn VerticalToolbarMarks() -> impl IntoElement {
    let marks = signal([false; 4]);
    let mark = move |i: usize| {
        toggle()
            .pressed(move || marks.get()[i])
            .disabled(i == 2)
            .accessibility_label(MARKS[i])
            .on_change(move |next: &bool| marks.update(|m| m[i] = *next))
            .child(text(&MARKS[i][..1]))
    };
    view()
        .child(
            toolbar()
                .axis(Axis::Vertical)
                .accessibility_label("Tools")
                .child(
                    toggle_group()
                        .axis(Axis::Horizontal)
                        .child(mark(0))
                        .child(mark(1))
                        .child(mark(2))
                        .child(mark(3)),
                ),
        )
        .child(text(move || {
            let on: Vec<_> = (0..4)
                .filter(|&i| marks.get()[i])
                .map(|i| MARKS[i])
                .collect();
            format!(
                "toolbar-marks:{}",
                if on.is_empty() {
                    "none".to_owned()
                } else {
                    on.join(",")
                }
            )
        }))
}

#[test]
fn a_vertical_group_reports_its_axis_to_screen_readers() {
    let app = start::<VerticalGroup>();
    assert_eq!(
        app.screen().accessibility_orientation("role:toolbar"),
        Ok(Some(Axis::Vertical))
    );
}

#[test]
fn a_vertical_group_moves_on_up_and_down_and_not_on_left_and_right() {
    let mut app = start::<VerticalGroup>();
    app.press_key("tab").unwrap();
    // Italic → Underline: Strikethrough is disabled.
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Italic,Underline").unwrap();
    // A column's Left and Right are the page's: the focus stays on Underline.
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Italic").unwrap();
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Italic,Underline").unwrap();
    // Up goes back to Italic.
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Underline").unwrap();
}

#[test]
fn a_horizontal_group_moves_on_left_and_right_and_not_on_up_and_down() {
    let mut app = start::<HorizontalGroup>();
    app.press_key("tab").unwrap();
    // Italic → Underline: Strikethrough is disabled.
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Italic,Underline").unwrap();
    // A row's Up and Down are the page's: the focus stays on Underline.
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Italic").unwrap();
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Italic,Underline").unwrap();
    // Left goes back to Italic.
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Underline").unwrap();
}

#[test]
fn a_group_without_an_axis_reports_none_and_keeps_both_pairs() {
    let mut app = start::<NoAxisGroup>();
    assert_eq!(
        app.screen().accessibility_orientation("role:toolbar"),
        Ok(None),
        "a group with no axis reports none"
    );
    app.press_key("tab").unwrap();
    // Down moves as Right does.
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Italic,Underline").unwrap();
    // Right moves as Down does: from the end around to Bold.
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Bold,Italic,Underline")
        .unwrap();
    // Up moves as Left does, and Left as Up.
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Bold,Italic").unwrap();
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:axis-marks:Bold").unwrap();
}

#[test]
fn a_group_inside_a_vertical_toolbar_keeps_the_toolbars_axis() {
    let mut app = start::<VerticalToolbarMarks>();
    assert_eq!(
        app.screen()
            .accessibility_orientation("role:toolbar[Tools]"),
        Ok(Some(Axis::Vertical))
    );
    // The group is a part of the toolbar, with no orientation of its own.
    assert_eq!(
        app.screen().accessibility_orientation("role:group"),
        Ok(None)
    );
    app.press_key("tab").unwrap();
    // The toolbar goes down the column, past no disabled item.
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:toolbar-marks:Italic").unwrap();
    // The group's own horizontal axis is ignored: Right moves nothing.
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:toolbar-marks:none").unwrap();
}

/// `hitSlop` widens where presses count past its bounds, as a view's
/// does: the platforms get it on the toggle's pressable view, it follows a
/// binding, and a toggle without one gets none.
mod hit_slop {
    use std::sync::{Arc, Mutex};

    use nsh_base::{toggle, toggle_group};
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

    /// A toolbar's small toggle with a slop on every side, a toggle whose
    /// slop the app widens, and a toggle with none.
    #[component]
    fn SmallToggles() -> impl IntoElement {
        let changes = signal(0u32);
        let wide = signal(false);
        view()
            .child(
                toggle_group().child(
                    toggle()
                        .hit_slop(EdgeInsets::all(px(12.0)))
                        .accessibility_label("Bold")
                        .on_change(move |_: &bool| changes.update(|n| *n += 1))
                        .child(text("B")),
                ),
            )
            .child(
                toggle()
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
                toggle()
                    .on_change(move |_: &bool| wide.set(true))
                    .child(text("Widen")),
            )
            .child(text(move || format!("changes:{}", changes.get())))
    }

    #[test]
    fn hit_slop_reaches_the_pressable_view() {
        let (mut app, seen) = start::<SmallToggles>();
        let small = target(&app, "label:Bold");
        assert_eq!(hit_slop(&seen, small), EdgeInsets::all(px(12.0)));
        // The slop changes nothing of what a press does.
        app.press("label:Bold").unwrap();
        app.wait_for("text:changes:1").unwrap();
    }

    #[test]
    fn hit_slop_follows_a_binding_and_is_none_by_default() {
        let (mut app, seen) = start::<SmallToggles>();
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
        // A toggle without `hitSlop` never gets one.
        assert_eq!(hit_slop(&seen, widen), EdgeInsets::default());
    }
}

fn local_direction_toggles(axis: Option<Axis>, local_rtl: bool) -> impl IntoElement {
    let marks = signal([false, true, false, false]);
    let mark = move |i: usize| {
        toggle()
            .pressed(move || marks.get()[i])
            .disabled(i == 2)
            .accessibility_label(MARKS[i])
            .on_change(move |next: &bool| marks.update(|m| m[i] = *next))
            .child(text(&MARKS[i][..1]))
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
                    toggle_group()
                        .when_some(axis, |group, axis| group.axis(axis))
                        .when(axis != Some(Axis::Vertical), |group| group.flex_row())
                        .child(mark(0))
                        .child(mark(1))
                        .child(mark(2))
                        .child(mark(3)),
                ),
        )
        .child(text(move || {
            let on: Vec<_> = (0..4)
                .filter(|&i| marks.get()[i])
                .map(|i| MARKS[i])
                .collect();
            format!(
                "local-marks:{}",
                if on.is_empty() {
                    "none".into()
                } else {
                    on.join(",")
                }
            )
        }))
}

#[test]
fn local_rtl_horizontal_toggle_group_trades_left_and_right() {
    #[component]
    fn LocalRtlHorizontalToggles() -> impl IntoElement {
        local_direction_toggles(Some(Axis::Horizontal), true)
    }
    let mut app = start_in::<LocalRtlHorizontalToggles>(false);
    let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
    assert!(bounds("role:button[Underline]").left() < bounds("role:button[Italic]").left());
    app.press_key("tab").unwrap();
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Italic,Underline").unwrap();
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Underline").unwrap();
    app.press_key("up").unwrap();
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Italic,Underline").unwrap();
}

#[test]
fn local_rtl_unspecified_toggle_group_trades_left_and_right_and_keeps_up_and_down() {
    #[component]
    fn LocalRtlAutoToggles() -> impl IntoElement {
        local_direction_toggles(None, true)
    }
    let mut app = start_in::<LocalRtlAutoToggles>(false);
    app.press_key("tab").unwrap();
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Italic,Underline").unwrap();
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Underline").unwrap();
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:none").unwrap();
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Italic").unwrap();
}

#[test]
fn root_rtl_with_local_ltr_horizontal_toggle_group_keeps_right_as_next() {
    #[component]
    fn LocalLtrInRtlToggles() -> impl IntoElement {
        local_direction_toggles(Some(Axis::Horizontal), false)
    }
    let mut app = start_in::<LocalLtrInRtlToggles>(true);
    let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
    assert!(bounds("role:button[Underline]").left() > bounds("role:button[Italic]").left());
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Italic,Underline").unwrap();
    app.press_key("left").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Underline").unwrap();
}

#[test]
fn local_rtl_vertical_toggle_group_keeps_up_and_down_and_ignores_left_and_right() {
    #[component]
    fn LocalRtlVerticalToggles() -> impl IntoElement {
        local_direction_toggles(Some(Axis::Vertical), true)
    }
    let mut app = start_in::<LocalRtlVerticalToggles>(false);
    app.press_key("tab").unwrap();
    app.press_key("left").unwrap();
    app.press_key("right").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:none").unwrap();
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Underline").unwrap();
    app.press_key("up").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:local-marks:Italic,Underline").unwrap();
}
