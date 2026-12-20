use super::*;
use crate::StyleValue::{Number, Str};

fn height(id: NodeId, h: f32) -> Op {
    style_op(id, &[("height", Number(h))])
}

fn rows(c: &mut Core<FakeEngine>, id: NodeId, count: u32) -> Vec<NodeId> {
    for prop in [Prop::Count(count), Prop::EstimatedItemSize(px(100.0))] {
        c.apply(Op::SetProp { id, prop }).unwrap();
    }
    c.commit();
    let mut cells = Vec::new();
    render_binds(c, &mut 100, &mut cells, 100.0);
    cells
}

fn reclaim(old: f32, new: f32, columns: u32, inverted: bool) {
    let mut c = core();
    estimated_list(&mut c);
    for prop in [Prop::Columns(columns), Prop::Inverted(inverted)] {
        c.apply(Op::SetProp { id: 2, prop }).unwrap();
    }
    let cells = rows(&mut c, 2, 5 * columns);
    let i = 2 * columns;
    let cell = cells[i as usize];
    apply(&mut c, vec![height(2, 480.0), height(cell, old)]);
    c.commit();
    assert_eq!(c.measure(cell).unwrap().frame.size.height, px(old));
    c.apply(height(2, 50.0)).unwrap();
    c.commit();
    assert!(!bound_items(&c, 2).contains(&i));
    c.apply(height(cell, new)).unwrap();
    let resized = c.commit().unwrap();
    let extent = if columns == 1 { new } else { new.max(100.0) };
    assert_eq!(scroll_content(&resized, 2), Some(400.0 + extent));

    c.apply(height(2, 480.0)).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(cell_showing(&c, 2, i), cell);
    assert!(c.list_binds.is_empty());
    let frame = c.measure(cell).unwrap().frame;
    let next = c.measure(cell_showing(&c, 2, i + columns)).unwrap().frame;
    assert_eq!(frame.size.height, px(new));
    if inverted {
        assert_eq!(next.origin.y + next.size.height, frame.origin.y);
        assert_eq!(page_scrolls(&resized), [(false, extent - old)]);
        assert_eq!(page_scrolls(&batch), [(false, -430.0)]);
    } else {
        assert_eq!(next.origin.y, frame.origin.y + px(extent));
    }
    assert!(c.commit().is_none());
}

#[test]
fn growth_moves_the_next_row() {
    reclaim(100.0, 1000.0, 1, false);
}

#[test]
fn shrink_closes_the_gap() {
    reclaim(400.0, 40.0, 1, false);
}

#[test]
fn columns_use_the_new_tallest_cell() {
    reclaim(400.0, 40.0, 2, false);
}

#[test]
fn inverted_keeps_the_distance_from_the_end() {
    reclaim(100.0, 500.0, 1, true);
}

// Measure all eight rows before narrowing the window to leave spares.
fn eight_rows(parent: bool, first: f32, at: f32) -> (Core<FakeEngine>, NodeId, Vec<NodeId>) {
    let mut c = core();
    let id = if parent {
        page(&mut c, 0.0, &[8]);
        4
    } else {
        estimated_list(&mut c);
        2
    };
    let cells = rows(&mut c, id, 8);
    c.apply(height(cells[0], first)).unwrap();
    c.commit();
    c.apply(height(2, 200.0)).unwrap();
    c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
    c.commit();
    (c, id, cells)
}

fn past_first(parent: bool, new: f32) -> (Core<FakeEngine>, NodeId, Vec<NodeId>) {
    let (mut c, id, cells) = eight_rows(parent, 100.0, 500.0);
    assert!(!bound_items(&c, id).contains(&0));
    c.apply(height(cells[0], new)).unwrap();
    (c, id, cells)
}

fn scroll_back(parent: bool, new: f32) {
    let (mut c, id, cells) = past_first(parent, new);
    // Row 0 returns above the viewport. Row 2 stays at its top,
    // even before the platform acknowledges the anchoring scroll.
    c.set_scroll_offset(2, point(px(0.0), px(200.0)), u32::MAX);
    let before = c.measure(cells[2]).unwrap().page.y;
    let batch = c.commit().unwrap();
    assert_eq!(page_scrolls(&batch), [(false, new - 100.0)]);
    assert_eq!(cell_showing(&c, id, 0), cells[0]);
    let row = c.measure(cells[2]).unwrap();
    assert_eq!(row.frame.origin.y, px(100.0 + new));
    assert_eq!(row.page.y, before);
    assert_eq!(
        scroll_content(&batch, 2),
        Some(new + if parent { 710.0 } else { 700.0 })
    );
}

#[test]
fn top_overscan_keeps_the_visible_row_in_place() {
    scroll_back(false, 500.0);
    scroll_back(false, 40.0);
}

#[test]
fn top_overscan_anchors_the_parent_viewport() {
    scroll_back(true, 500.0);
    scroll_back(true, 40.0);
}

#[test]
fn an_explicit_jump_still_lands_at_the_requested_offset() {
    let (mut c, _, cells) = past_first(false, 500.0);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(200.0),
            animated: false,
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    let list = c.nodes[c.key(2).unwrap() as usize].list.as_ref().unwrap();
    assert_eq!(c.measure(cells[1]).unwrap().frame.origin.y, px(500.0));
    assert_eq!(list.offset, scrolled(&batch, 500.0));
    assert_eq!(list.offset, 200.0);
}

#[test]
fn returning_to_the_first_row_does_not_move_an_animation_in_flight() {
    let (mut c, id, _) = past_first(false, 500.0);
    c.commit();
    c.apply(Op::Command {
        id,
        command: Command::ScrollToIndex {
            index: 0,
            animated: true,
            automatic: false,
            view_position: crate::geometry::Percentage(0.0),
            view_offset: px(0.0),
        },
    })
    .unwrap();
    assert_eq!(scroll_tos(&c.commit().unwrap()), [0.0]);
    // A ScrollBy here would shift the platform's destination too.
    c.set_scroll_offset(id, point(px(0.0), px(200.0)), u32::MAX);
    assert_eq!(page_scrolls(&c.commit().unwrap()), []);
}

fn jump_to_shrinking_tail(parent: bool) {
    let (mut c, id, cells) = eight_rows(parent, 100.0, 0.0);
    assert!(!bound_items(&c, id).contains(&7));
    c.apply(height(cells[7], 40.0)).unwrap();
    c.apply(Op::Command {
        id,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    // The list ends before the page's 10 pt footer. No correction
    // is due even if another commit precedes the offset report.
    let mut scrolls = page_scrolls(&c.commit().unwrap());
    if let Some(batch) = c.commit() {
        scrolls.extend(page_scrolls(&batch));
    }
    assert_eq!(scrolls, [(true, 540.0)]);
}

#[test]
fn an_instant_jump_uses_the_shrunken_end_once() {
    jump_to_shrinking_tail(false);
}

#[test]
fn an_instant_jump_stops_before_the_page_footer() {
    jump_to_shrinking_tail(true);
}

#[test]
fn following_a_growing_spare_tail_animates_to_its_new_end() {
    let (mut c, id, cells) = eight_rows(false, 100.0, 0.0);
    c.apply(Op::SetProp {
        id,
        prop: Prop::FollowEnd(Some(px(80.0)), true),
    })
    .unwrap();
    c.commit();
    c.set_scroll_offset(id, point(px(0.0), px(600.0)), u32::MAX);
    assert_eq!(
        last_row_resized(&mut c, cells[7], 350.0),
        (vec![(850.0, true)], vec![])
    );
}

#[test]
fn growing_the_viewport_and_a_spare_tail_keeps_the_readers_place() {
    for prop in [
        Prop::FollowEnd(Some(px(80.0)), false),
        Prop::ListAlignment(crate::ListAlignment::Bottom),
    ] {
        let (mut c, id, cells) = eight_rows(false, 100.0, 0.0);
        c.apply(Op::SetProp { id, prop }).unwrap();
        c.commit();
        c.set_scroll_offset(id, point(px(0.0), px(0.0)), u32::MAX);
        c.commit();
        assert!(!bound_items(&c, id).contains(&7));
        // 400 is neither the old end (600) nor the new one (850).
        c.set_scroll_offset(id, point(px(0.0), px(400.0)), u32::MAX);
        apply(&mut c, vec![height(2, 400.0), height(cells[7], 550.0)]);
        assert_eq!(page_scrolls(&c.commit().unwrap()), []);
    }
}

#[test]
fn viewability_reports_only_the_grown_first_row() {
    let (mut c, id, _) = past_first(false, 500.0);
    c.apply(Op::Listen {
        id,
        event: EventKind::ViewableItemsChange,
        enabled: true,
    })
    .unwrap();
    c.set_scroll_offset(id, point(px(0.0), px(0.0)), u32::MAX);
    c.commit();
    let list = c.nodes[c.key(id).unwrap() as usize].list.as_ref().unwrap();
    assert_eq!(list.viewable, Some((0, 0)));
}

#[test]
fn a_shrunken_first_row_leaves_the_viewport_full_on_return() {
    let (mut c, id, cells) = eight_rows(false, 700.0, 1100.0);
    assert!(!bound_items(&c, id).contains(&0));
    c.apply(height(cells[0], 20.0)).unwrap();
    c.set_scroll_offset(id, point(px(0.0), px(0.0)), u32::MAX);
    c.commit();
    for (i, y) in [0.0, 20.0, 120.0].into_iter().enumerate() {
        let cell = cell_showing(&c, id, i as u32);
        assert_eq!(c.measure(cell).unwrap().page.y, px(y));
    }
}

#[test]
fn a_replacement_in_its_predecessors_cell_does_not_scroll() {
    let (mut c, id, cells) = eight_rows(false, 100.0, 200.0);
    c.apply(Op::SetProp {
        id,
        prop: Prop::Splice(0, 1, 1),
    })
    .unwrap();
    c.apply(height(cells[0], 150.0)).unwrap();
    assert_eq!(page_scrolls(&c.commit().unwrap()), []);
    assert_eq!(cell_showing(&c, id, 0), cells[0]);
    assert_eq!(c.measure(cells[1]).unwrap().frame.origin.y, px(150.0));
}

fn cross_resize(horizontal: bool) {
    let mut c = core();
    estimated_list(&mut c);
    let (main, cross) = if horizontal {
        ("width", "height")
    } else {
        ("height", "width")
    };
    let resize = |m, x| style_op(2, &[(main, Number(m)), (cross, Number(x))]);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Horizontal(horizontal),
    })
    .unwrap();
    c.apply(resize(300.0, 100.0)).unwrap();
    let cells = rows(&mut c, 2, 5);
    for &cell in &cells {
        c.apply(style_op(
            cell,
            &[(cross, Str("100%")), ("aspectRatio", Number(1.0))],
        ))
        .unwrap();
    }
    c.commit();
    assert_eq!(
        c.measure(cells[2]).unwrap().frame.size,
        size_pt(100.0, 100.0)
    );
    c.apply(resize(50.0, 100.0)).unwrap();
    c.commit();
    assert!(!bound_items(&c, 2).contains(&2));
    c.apply(resize(50.0, 160.0)).unwrap();
    let batch = c.commit().unwrap();
    assert!(!bound_items(&c, 2).contains(&2));
    c.apply(resize(300.0, 160.0)).unwrap();
    c.commit();
    let frame = c.measure(cells[3]).unwrap().frame;
    if horizontal {
        assert_eq!(frame, rect(480.0, 0.0, 160.0, 160.0));
        assert_eq!(scroll_content_size(&batch, 2).unwrap().width, px(800.0));
    } else {
        assert_eq!(frame, rect(0.0, 480.0, 160.0, 160.0));
        assert_eq!(scroll_content(&batch, 2), Some(800.0));
    }
}

#[test]
fn taller_horizontal_list_widens_its_spare_cells() {
    cross_resize(true);
}

#[test]
fn wider_vertical_list_grows_its_spare_cells() {
    cross_resize(false);
}

#[test]
fn random_scroll_resize_and_spare_edits() {
    let mut c = core();
    estimated_list(&mut c);
    let key = c.key(2).unwrap() as usize;
    let (mut next, mut cells) = (100, Vec::new());
    let mut heights = [50.0; 100];
    let mut platform = ScrollingPlatform::default();
    let mut seed = 0x57a4_e113u32;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    let mut reclaims = 0;
    for step in 0..500 {
        let large = 300.0 + pick(180) as f32;
        let small = 40.0 + pick(100) as f32;
        if step > 0 {
            platform.y = pick((platform.content - large) as usize) as f32;
            c.set_scroll_offset(2, point(px(0.0), px(platform.y)), platform.applied);
        }
        // Check every batch, including intermediate commits while
        // newly bound rows are still arriving.
        let mut settle = |c: &mut Core<FakeEngine>, op, heights: &[f32]| {
            c.apply(op).unwrap();
            for _ in 0..20 {
                let batch = c.commit();
                let viewport = c.nodes[key].list.as_ref().unwrap().viewport;
                if let Some(b) = &batch
                    && platform.apply(b, 2, viewport)
                {
                    c.set_scroll_offset(2, point(px(0.0), px(platform.y)), platform.applied);
                }
                let list = c.nodes[key].list.as_ref().unwrap();
                assert!((platform.content - list.content_len()).abs() < 0.01);
                let mut mounted: Vec<_> = list
                    .slots
                    .iter()
                    .filter_map(|s| Some((s.ready()?, c.nodes[s.cell as usize].frame)))
                    .collect();
                mounted.sort_by_key(|&(i, _)| i);
                let mut end = 0.0;
                for (i, f) in mounted {
                    assert!(f.origin.y.0 >= end - 0.01, "step {step}, overlap at {i}");
                    assert_eq!(f.size.height.0, heights[i as usize], "step {step}, row {i}");
                    assert_eq!(f.size.height.0, list.row_extent(i), "step {step}, row {i}");
                    end = f.origin.y.0 + f.size.height.0;
                }
                let size = |i: u32| heights[i as usize];
                let bound = render_sized_binds(c, &mut next, &mut cells, &size, usize::MAX);
                if batch.is_none() && bound == 0 {
                    assert!(!c.nodes[key].list.as_ref().unwrap().dirty);
                    return;
                }
            }
            panic!("step {step}: list never settled");
        };
        settle(&mut c, height(2, large), &heights);
        settle(&mut c, height(2, small), &heights);
        let list = c.nodes[key].list.as_ref().unwrap();
        let spare: Vec<_> = list.slots.iter().filter(|s| s.index.is_none()).collect();
        let s = spare[pick(spare.len())];
        let i = s.rendered.unwrap();
        let cell = c.nodes[s.cell as usize].id;
        let h = [16.0, 28.0, 80.0, 150.0, 350.0][pick(5)];
        let old = std::mem::replace(&mut heights[i as usize], h);
        settle(&mut c, height(cell, h), &heights);
        settle(&mut c, height(2, large), &heights);
        if old != h && bound_items(&c, 2).contains(&i) && cell_showing(&c, 2, i) == cell {
            reclaims += 1;
        }
    }
    assert!(reclaims > 100, "only {reclaims} edited cells came back");
}

#[test]
fn a_pending_paced_bind_still_remeasures_its_rendered_row() {
    for new_height in [500.0, 40.0] {
        let mut c = core();
        estimated_list(&mut c);
        apply(&mut c, vec![height(2, 200.0)]);
        let cells = rows(&mut c, 2, 8);
        c.commit();
        let row0_cell = cell_showing(&c, 2, 0);
        assert_eq!(row0_cell, cells[0]);

        // Jump down so row 0's cell is assigned to an overscan row (paced,
        // not yet requested/rendered for that new row: `rendered == requested == Some(0)`).
        c.set_scroll_offset(2, point(px(0.0), px(300.0)), 0);
        c.commit();
        let key = c.key(2).unwrap() as usize;
        let row0_key = c.key(row0_cell).unwrap();
        let slot = c.nodes[key]
            .list
            .as_ref()
            .unwrap()
            .slots
            .iter()
            .find(|s| s.cell == row0_key)
            .expect("row 0 cell slot");
        assert!(slot.index.is_some() && slot.index != Some(0));
        assert_eq!(slot.rendered, Some(0));
        assert_eq!(slot.requested, Some(0));

        // Resize row 0 while its cell waits on the paced bind, then return to y = 0.
        c.apply(height(row0_cell, new_height)).unwrap();
        c.set_scroll_offset(2, point(px(0.0), px(0.0)), 0);
        c.commit().unwrap();
        assert_eq!(cell_showing(&c, 2, 0), row0_cell);
        let row1 = c.measure(cell_showing(&c, 2, 1)).unwrap().frame;
        assert_eq!(row1.origin.y, px(new_height));
    }
}
