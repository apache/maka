use super::*;

#[test]
fn inline_duration_does_not_reactivate_motion_reduce_transition_none() {
    let mut c = core();
    view_with_classes(&mut c, 2, "transition-colors motion-reduce:transition-none");
    apply(
        &mut c,
        vec![style_op(
            2,
            &[("transitionDuration", StyleValue::Number(200.0))],
        )],
    );
    for reduced in [false, true, false] {
        c.set_class_environment(crate::tailwind::ClassEnvironment {
            reduce_motion: reduced,
            ..Default::default()
        });
        let style = view_style_of(&c.commit().unwrap(), 2).unwrap();
        let track = style.transition.unwrap();
        assert_eq!(track.duration, 200.0);
        if reduced {
            assert_eq!(track.properties.0, 0);
            assert!(style.transitions().next().is_none());
        } else {
            assert_eq!(track.properties.0, crate::TransitionProps::COLORS);
        }
    }
}

#[test]
fn changing_motion_preference_updates_mounted_tracks_and_loading_feedback() {
    use crate::{Keyframes, TransitionProps as P};
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "[transition:transform_250ms,opacity_150ms] animate-spin",
    );
    view_with_classes(
        &mut c,
        3,
        "transition-colors motion-reduce:transition-none animate-ping",
    );
    c.commit().unwrap();
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        reduce_motion: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    let spinner = view_style_of(&batch, 2).unwrap();
    assert_eq!(spinner.animation.unwrap().keyframes, Keyframes::Pulse);
    assert!(spinner.transitions().any(|t| t.properties.has(P::OPACITY)));
    assert!(
        !spinner
            .transitions()
            .any(|t| t.properties.has(P::TRANSFORM))
    );
    let quiet = view_style_of(&batch, 3).unwrap();
    assert!(quiet.animation.is_none() && quiet.transitions().next().is_none());
    c.set_class_environment(Default::default());
    let normal = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(normal.animation.unwrap().keyframes, Keyframes::Spin);
    assert!(normal.transitions().any(|t| t.properties.has(P::TRANSFORM)));
}

#[test]
fn follow_end_animated_animates_a_large_step_of_the_end() {
    // A chart appears in the last row: 300 pt at once.
    let (mut c, last) = list_following_its_end(true);
    let end = 100.0 * 50.0 + 300.0 - 400.0;
    assert_eq!(
        last_row_resized(&mut c, last, 350.0),
        (vec![(end, true)], vec![]),
        "an animated scroll to the new end, no jump"
    );
    // Without `animated`, the list jumps there as before.
    let (mut c, last) = list_following_its_end(false);
    assert_eq!(last_row_resized(&mut c, last, 350.0), (vec![], vec![300.0]));
}

#[test]
fn follow_end_animated_follows_small_steps_at_once() {
    // A line of text streaming in: an animation restarted on every
    // commit would lag behind it.
    let (mut c, last) = list_following_its_end(true);
    assert_eq!(last_row_resized(&mut c, last, 70.0), (vec![], vec![20.0]));
}

#[test]
fn follow_end_animated_retargets_while_the_content_grows() {
    let (mut c, last) = list_following_its_end(true);
    let end = 100.0 * 50.0 - 400.0;
    assert_eq!(
        last_row_resized(&mut c, last, 350.0),
        (vec![(end + 300.0, true)], vec![])
    );
    // Halfway there, the reported offset is not the user leaving the end.
    c.set_scroll_offset(2, point(px(0.0), px(end + 150.0)), u32::MAX);
    let batch = c.commit();
    assert_eq!(
        batch.map_or(end + 150.0, |b| scrolled(&b, end + 150.0)),
        end + 150.0
    );
    // The row grows on: the animation's target moves to the new end.
    assert_eq!(
        last_row_resized(&mut c, last, 450.0),
        (vec![(end + 400.0, true)], vec![])
    );
    // Landed, the list follows small steps at once again.
    c.set_scroll_offset(2, point(px(0.0), px(end + 400.0)), u32::MAX);
    c.commit();
    assert_eq!(last_row_resized(&mut c, last, 470.0), (vec![], vec![20.0]));
}

#[test]
fn follow_end_animated_stops_when_the_user_scrolls_away() {
    let (mut c, last) = list_following_its_end(true);
    let end = 100.0 * 50.0 - 400.0;
    assert_eq!(
        last_row_resized(&mut c, last, 350.0),
        (vec![(end + 300.0, true)], vec![])
    );
    c.set_scroll_offset(2, point(px(0.0), px(end + 150.0)), u32::MAX);
    c.commit();
    // A drag back up, away from where the animation goes.
    c.set_scroll_offset(2, point(px(0.0), px(end - 200.0)), u32::MAX);
    c.commit();
    assert_eq!(last_row_resized(&mut c, last, 450.0), (vec![], vec![]));
}

#[test]
fn animated_scroll_commands_retarget_while_rows_are_measured() {
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: true },
    })
    .unwrap();
    let first = scrolled(&c.commit().unwrap(), 0.0);
    let mut target = first;
    // The platform starts the animation; the window follows it to the
    // end, whose rows are measured: the animation is retargeted.
    c.set_scroll_offset(2, point(px(0.0), px(1000.0)), 1);
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(first - 10.0)), 1);
    c.commit();
    let mut issued = 1;
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 80.0);
        if let Some(batch) = c.commit() {
            for item in &batch.items {
                if let MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { y, animated, .. },
                } = item
                {
                    assert!(animated);
                    target = y.0;
                    issued += 1;
                }
            }
        }
    }
    assert!(issued > 1 && target > first, "retargeted");
    let key = c.key(2).unwrap();
    let content = c.nodes[key as usize]
        .scroll
        .as_ref()
        .unwrap()
        .content
        .unwrap();
    assert_eq!(target, (content.height - Points(400.0)).0);
}

#[test]
fn animated_background_colors_replace_gradients() {
    let mut c = core();
    let mut s = Style::default();
    s.set_background_images(vec![crate::effects::Gradient {
        kind: crate::effects::GradientKind::Linear {
            angle: crate::geometry::deg(180.0),
        },
        stops: Vec::new(),
        repeating: false,
    }]);
    s.animated.push((AnimationProp::BackgroundColor, 7));
    apply(
        &mut c,
        vec![
            Op::Animation(AnimationOp::CreateValue {
                node: 7,
                value: 1.0,
            }),
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetStyle {
                id: 2,
                style: Box::new(s),
                patch: StylePatch::default(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(view_style_of(&batch, 2).is_none_or(|s| s.effects.is_none()));
}

#[test]
fn animation_ops_and_bindings_are_forwarded_in_order() {
    let mut c = core();
    let mut s = Style::default();
    s.animated.push((AnimationProp::Opacity, 7));
    apply(
        &mut c,
        vec![
            Op::Animation(AnimationOp::CreateValue {
                node: 7,
                value: 1.0,
            }),
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetStyle {
                id: 2,
                style: Box::new(s),
                patch: StylePatch::default(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let animation = batch.items.iter().position(|i| {
        matches!(
            i,
            MountItem::Animation(AnimationOp::CreateValue { node: 7, .. })
        )
    });
    let bind = batch
        .items
        .iter()
        .position(|i| matches!(i, MountItem::AnimationBindings { id: 2, .. }));
    assert!(
        animation.unwrap() < bind.unwrap(),
        "values exist before views bind them"
    );
}

#[test]
fn an_animated_inset_across_the_scroll_axis_is_ignored() {
    let mut c = core();
    let mut ops = vec![
        Op::Animation(AnimationOp::CreateValue {
            node: 2,
            value: 40.0,
        }),
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
    ];
    ops.extend(child_view(3, 2, 100.0, &[]));
    let mut style = Box::<Style>::default();
    let mut patch = StylePatch::default();
    patch
        .set(&mut style, "position", StyleValue::Str("sticky"))
        .unwrap();
    patch
        .set(&mut style, "height", StyleValue::Number(30.0))
        .unwrap();
    // `left` in a vertical scroll view: it sticks nowhere.
    style.animated.push((AnimationProp::StickyLeft, 2));
    ops.extend([
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        Op::SetStyle {
            id: 4,
            style,
            patch,
        },
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
    ]);
    ops.extend(child_view(5, 2, 1000.0, &[]));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(sticky_of(&batch, 2).is_none_or(|cells| cells.is_empty()));
}

#[test]
fn component_prop_binds_to_animated_node() {
    let mut c = core();
    native_with_animated_prop(&mut c, Some(7));
    let batch = c.commit().unwrap();
    let names = batch
        .items
        .iter()
        .position(|i| matches!(i, MountItem::ComponentPropSlots { id: 2, .. }))
        .unwrap();
    let bindings = batch
        .items
        .iter()
        .position(|i| matches!(i, MountItem::AnimationBindings { id: 2, .. }))
        .unwrap();
    assert!(names < bindings);
    assert_eq!(component_bindings_of(&batch), Some(vec!["progress".into()]));
    assert_eq!(
        animation_bindings_of(&batch),
        Some(vec![(AnimationProp::ComponentSlot(0), 7)])
    );
    assert!(
        component_props_of(&batch)
            .iter()
            .all(|(k, _)| &**k != "progress")
    );
}

#[test]
fn reduced_motion_places_a_shared_element_in_a_zoomed_scroll_view_at_once() {
    let mut c = core();
    zoom_coordinate_scene(&mut c);
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        reduce_motion: true,
        ..Default::default()
    });
    let target = placed(20.0, 30.0, 40.0, 40.0);
    let batch = replace_shared(&mut c, 20, ROOT_ID, 30, 2, &target, "direct");
    assert_frames_close(&frames_of(&batch, 30), &[rect(20.0, 30.0, 40.0, 40.0)]);
    assert!(
        !animated_frames(&batch)
            .iter()
            .any(|&(id, transition)| id == 30 && transition.is_some()),
        "{:?}",
        batch.items
    );
}
