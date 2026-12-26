//! A `DockArea` at compact width (below 600 points of its own width:
//! phones, narrow split views, windows and containers; or `compact`), as `UISplitViewController` collapses
//! on compact width and Material 3's supporting pane becomes a sheet. The
//! layout keeps its data; only its presentation changes:
//!
//! - **The center** shows one of its tab groups at a time, full size. Its
//!   tab bar lists every visible center panel in tree order; selecting a
//!   panel of another group makes that group the one shown (and displays
//!   the panel in it). Every center panel stays placed, hidden but the
//!   shown one, so switching keeps their state. A drag (after a long press
//!   on touch screens) only reorders: it moves the panel next to the tab
//!   it is dropped by, in that tab's group; nothing splits.
//! - **The side docks** are drawers over the center from their edge, as
//!   wide as the dock, and **the bottom dock** a sheet as tall, within the
//!   area's own frame (not the window's). One at a
//!   time is presented (`AreaCx::presented`), none when the area becomes
//!   compact, whatever the layout's `open` says (but a dock opened in the
//!   same turn, as when the app's `compact` follows that dock): `toggleDock` /
//!   `setDockOpen` present one (dismissing the other) or dismiss it, and
//!   a press on its backdrop, Escape and back dismiss it. That is the
//!   compact presentation's own state: the layout's `open` (the full
//!   presentation's docks) is left as it is and nothing is reported as a
//!   layout change, so a window widened again shows the docks as they
//!   were; `onDockOpenChange` and `DockInfo::open` follow what is
//!   presented. It slides in and out as `Sheet` does (`SheetMotion`), over
//!   its backdrop (each dock's own, so only the presented one shows,
//!   apart from one fading out while another comes in). A dismissed one
//!   stays placed out of view
//!   (`display: none` around its overlays, which also keeps it from
//!   taking Escape), so its panels keep their state. The drawers, the
//!   sheet and the backdrop are the app's to style (`drawerClass`,
//!   `sheetClass`, `backdropClass`); NSH draws no scrim or card.

use nsh_core::{
    geometry::{Bounds, Points},
    prelude::*,
};

use super::{
    dock_area::{AreaCx, DockInfo, DockTab, GroupRefs, dock_key, region},
    layout::PanelId,
    state::DockPlacement,
    tab_group::{panel_slot, shown_of, tab, tab_value},
};
use crate::popup::{SheetMotion, bottom_panel_max_height, keyboard_lift};

/// The compact presentation of area `a`.
pub(crate) fn compact_view(a: AreaCx) -> AnyElement {
    let groups = computed(move || {
        a.area.with(|area| {
            area.groups()
                .into_iter()
                .filter(|g| g.placement == DockPlacement::Center)
                .collect::<Vec<_>>()
        })
    });
    let current = computed(move || {
        let pick = a.current.get();
        groups.with(|groups| {
            groups
                .iter()
                .find(|g| Some(g.node) == pick)
                .or(groups.first())
                .cloned()
        })
    });
    let shown = computed(move || current.with(|g| g.as_ref().and_then(|g| shown_of(a, g))));
    let panels = computed(move || {
        groups.with(|groups| {
            groups
                .iter()
                .flat_map(|g| g.panels.iter().cloned())
                .collect::<Vec<_>>()
        })
    });
    let tabs = computed(move || {
        panels
            .get()
            .into_iter()
            .filter(|p| a.visible(p))
            .collect::<Vec<_>>()
    });
    let refs = GroupRefs::new(None);
    a.register(refs.clone());
    let tab_refs = refs.tabs.clone();
    let strip = signal(None::<Points>);
    // The tab panel the strip's tabs control. Not the group's `content`,
    // which drops would split: here a drop only reorders.
    let content = element_ref();
    view()
        .flex_1()
        .flex_col()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(
            view()
                .flex_1()
                .flex_col()
                .min_h(px(0.0))
                .app_class(a.props.group_class)
                .inline_style(a.props.group_style)
                .child(
                    view()
                        .role(AccessibilityRole::Tablist)
                        .element_ref(&refs.bar)
                        .app_class(a.props.tab_bar_class)
                        .inline_style(a.props.tab_bar_style)
                        .child(super::tab_group::prefix(a, current))
                        .child(super::tab_group::tab_strip(
                            &refs,
                            strip,
                            each(
                                move || tabs.get(),
                                |panel: &PanelId| panel.clone(),
                                move |panel, index| {
                                    let id = panel.get_untracked();
                                    let value = {
                                        let id = id.clone();
                                        computed(move || {
                                            tab_value(a, &id).map(|tab| DockTab {
                                                index: index.get(),
                                                active: shown.with(|s| s.as_ref() == Some(&id)),
                                                ..tab
                                            })
                                        })
                                    };
                                    tab(a, id, None, value, content, tab_refs.clone(), strip)
                                },
                            ),
                        ))
                        // The group shown: the bar's tabs are every group's.
                        .child(super::tab_group::toolbar(a, current)),
                )
                .child(
                    view()
                        .role(AccessibilityRole::TabPanel)
                        .relative()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .element_ref(&content)
                        .app_class(a.props.content_class)
                        .inline_style(a.props.content_style)
                        .child(each(
                            move || panels.get(),
                            |panel: &PanelId| panel.clone(),
                            move |panel, _| {
                                let id = panel.get_untracked();
                                let me = id.clone();
                                panel_slot(a, id, move || shown.with(|s| s.as_ref() == Some(&me)))
                            },
                        ))
                        .child(when(
                            move || panels.with(Vec::is_empty),
                            move || {
                                dynamic(move || {
                                    a.props
                                        .render_empty
                                        .get()
                                        .map(|r| r.render("empty", DockPlacement::Center).flex_1())
                                })
                            },
                        )),
                ),
        )
        .child(drawer(a, DockPlacement::Left))
        .child(drawer(a, DockPlacement::Right))
        .child(drawer(a, DockPlacement::Bottom))
        .into_element()
}

/// The dock at `placement` as a drawer (a sheet at the bottom), while the
/// area has one.
fn drawer(a: AreaCx, placement: DockPlacement) -> AnyElement {
    let has = computed(move || a.area.with(|area| area.dock(placement).is_some()));
    when(
        move || has.get(),
        move || {
            let info = computed(move || {
                a.area.with(|area| {
                    area.dock(placement).map(|pane| DockInfo {
                        placement,
                        // Compact: presented, not the layout's `open`.
                        open: a.is_dock_open(placement),
                        size: pane.dock.size(),
                        collapsible: pane.dock.is_collapsible(),
                    })
                })
            });
            let side = match placement {
                DockPlacement::Left => Placement::Left,
                DockPlacement::Right => Placement::Right,
                _ => Placement::Bottom,
            };
            let motion = SheetMotion::new(
                move || info.with(|i| i.as_ref().is_some_and(|i| i.open)),
                move || side,
            )
            .keeping_panel();
            let close = move || {
                a.set_dock_open(placement, false);
            };
            let size = move || info.with(|i| i.as_ref().map_or(Points::ZERO, |i| i.size));
            let bottom = placement == DockPlacement::Bottom;
            // Both overlays are boxes of the root view: they keep the
            // area's own edges (a narrow pane beside a sidebar), not the
            // window's.
            let backdrop = overlay()
                .style_with(move |s| {
                    let edges = a.insets.get();
                    s.top(Length::from(edges.top))
                        .right(Length::from(edges.right))
                        .bottom(Length::from(edges.bottom))
                        .left(Length::from(edges.left))
                })
                .bind_opacity(&motion.fade)
                .focusable(false)
                .app_class(a.props.backdrop_class)
                .inline_style(a.props.backdrop_style)
                .on_press(close);
            let panel = overlay()
                .flex_col()
                // Above the keyboard, as a sheet. The bottom sheet the
                // keyboard lifts stays below the status bar, however tall
                // its dock; otherwise its height is the dock's size.
                .style_with(move |s| {
                    let lift = keyboard_lift();
                    let edges = a.insets.get();
                    let (top, left, right) = (
                        Length::from(edges.top),
                        Length::from(edges.left),
                        Length::from(edges.right),
                    );
                    // The keyboard covers the window's bottom: the area's
                    // edge, or the keyboard's when that is higher.
                    let above = Length::from(edges.bottom.max(lift));
                    match side {
                        Placement::Left => s.top(top).bottom(above).left(left).w(size()),
                        Placement::Right => s.top(top).bottom(above).right(right).w(size()),
                        _ if lift > edges.bottom => s
                            .left(left)
                            .right(right)
                            .bottom(above)
                            .h(size())
                            .max_h(bottom_panel_max_height()),
                        _ => s.left(left).right(right).bottom(above).h(size()),
                    }
                })
                .app_class(if bottom {
                    a.props.sheet_class
                } else {
                    a.props.drawer_class
                })
                .inline_style(if bottom {
                    a.props.sheet_style
                } else {
                    a.props.drawer_style
                })
                .bind_translate_x(&motion.x)
                .bind_translate_y(&motion.y)
                .on_layout(move |frame: &Bounds<Points>| motion.laid_out(frame.size))
                // The top overlay's Escape comes before every binding: during
                // a drag of a tab it cancels the drag, and the drawer stays.
                .on_cancel(move || match a.drag.with_untracked(|d| d.is_some()) {
                    true => a.cancel_drag(),
                    false => close(),
                })
                // On its way out, Escape and back go to what is under it.
                .closing(move || !info.with(|i| i.as_ref().is_some_and(|i| i.open)));
            let header = dynamic(move || {
                let info = info.get()?;
                a.props
                    .render_dock
                    .get()
                    .map(|r| r.render(dock_key(placement), info))
            });
            let content = view().flex_1().min_h(px(0.0)).child(region(a, placement));
            // A terminal sizes a box that holds content by its content
            // (`docs/dev/styles.md` "Layout in a terminal"), which would
            // leave a dock's list no rows: there the drawer's content is
            // one layer filling it, so its size is the drawer's own.
            let panel = match crate::terminal::is_terminal() {
                true => panel.child(
                    view()
                        .absolute()
                        .inset_0()
                        .flex_col()
                        .child(header)
                        .child(content),
                ),
                false => panel.child(header).child(content),
            };
            // Out of view while closed, and placed: hidden around the
            // overlays, which are then not shown (nor take Escape).
            view()
                .absolute()
                .style_when(move || !motion.shown.get(), |s| s.hidden())
                .child(backdrop)
                .child(panel)
        },
    )
    .into_element()
}
