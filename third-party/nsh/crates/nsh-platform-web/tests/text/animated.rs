//! Bound animated values (`animation::UiAnimation`): `nsh.js` writes them
//! into the view's inline style, so a property that is no longer bound is
//! cleared there, and the view shows its own style again.

use nsh_core::{
    MountItem,
    animation::{AnimationOp, AnimationProp},
};

use crate::{animation::UiAnimation, encode::Out};

fn outputs(a: &mut UiAnimation) -> Vec<(u32, String, String)> {
    let mut out = Out::default();
    // Every bound value, changed or not (the test reads what the view shows).
    a.outputs(&mut out, true);
    out.0
}

fn item(prop: &str, value: &str) -> (u32, String, String) {
    (4, prop.to_owned(), value.to_owned())
}

#[test]
fn a_view_taken_over_without_its_bindings_keeps_no_animated_opacity_or_transform() {
    let mut a = UiAnimation::default();
    a.apply(&MountItem::Animation(AnimationOp::CreateValue {
        node: 2,
        value: 0.5,
    }));
    let bind =
        |a: &mut UiAnimation, bindings| a.apply(&MountItem::AnimationBindings { id: 4, bindings });
    bind(
        &mut a,
        vec![
            (AnimationProp::Opacity, 2),
            (AnimationProp::Transform(0), 2),
        ],
    );
    assert_eq!(
        outputs(&mut a),
        [item("opacity", "0.5"), item("transform", "Some(0.5)")]
    );

    // An endless motion loses its opacity: only that is cleared.
    bind(&mut a, vec![(AnimationProp::Transform(0), 2)]);
    assert_eq!(
        outputs(&mut a),
        [item("opacity", ""), item("transform", "Some(0.5)")]
    );

    // Another element takes the view over (a region that ran again) with
    // none: the last values do not stay, and are cleared once.
    bind(&mut a, vec![]);
    assert_eq!(outputs(&mut a), [item("transform", "")]);
    assert_eq!(outputs(&mut a), []);
}

#[test]
fn dirty_outputs_skip_unchanged_views_and_emit_rebound_restyled_or_reinserted() {
    let mut a = UiAnimation::default();
    a.apply(&MountItem::Animation(AnimationOp::CreateValue {
        node: 1,
        value: 0.25,
    }));
    a.apply(&MountItem::Animation(AnimationOp::CreateValue {
        node: 2,
        value: 10.0,
    }));
    a.apply(&MountItem::AnimationBindings {
        id: 4,
        bindings: vec![(AnimationProp::Opacity, 1)],
    });
    a.apply(&MountItem::AnimationBindings {
        id: 5,
        bindings: vec![(AnimationProp::Transform(0), 2)],
    });

    let dirty = |a: &mut UiAnimation| {
        let mut out = Out::default();
        a.outputs(&mut out, false);
        out.0
    };

    // First flush emits both newly bound views.
    let mut first = dirty(&mut a);
    first.sort();
    assert_eq!(
        first,
        vec![
            (4, "opacity".to_owned(), "0.25".to_owned()),
            (5, "transform".to_owned(), "Some(10.0)".to_owned()),
        ]
    );
    // Unchanged commit emits nothing.
    assert!(dirty(&mut a).is_empty());

    // Mutating only node 1 emits only view 4.
    a.apply(&MountItem::Animation(AnimationOp::Set {
        node: 1,
        value: 0.75,
    }));
    assert_eq!(
        dirty(&mut a),
        vec![(4, "opacity".to_owned(), "0.75".to_owned())]
    );
    assert!(dirty(&mut a).is_empty());

    // Restyling view 5 with a changed static transform re-emits only view 5.
    let mut style = nsh_core::ViewStyle::default();
    style
        .transform
        .push(nsh_core::TransformKind::TranslateY, 8.0);
    a.apply(&MountItem::ViewStyle {
        id: 5,
        style: Box::new(style),
    });
    assert_eq!(
        dirty(&mut a),
        vec![(5, "transform".to_owned(), "Some(10.0)".to_owned())]
    );
    assert!(dirty(&mut a).is_empty());

    // Removing and re-inserting a view re-emits bound values so off-page skips recover.
    a.apply(&MountItem::Remove { id: 4 });
    a.apply(&MountItem::Insert {
        parent: 1,
        child: 4,
        before: None,
    });
    let mut reinserted = dirty(&mut a);
    reinserted.sort();
    assert_eq!(
        reinserted,
        vec![
            (4, "opacity".to_owned(), "0.75".to_owned()),
            (5, "transform".to_owned(), "Some(10.0)".to_owned()),
        ]
    );

    // Sticky cell offset updates only emit when their offset node changes.
    a.apply(&MountItem::Animation(AnimationOp::CreateValue {
        node: 3,
        value: 24.0,
    }));
    let mut sticky = nsh_core::StickyCell::default();
    sticky.cell = 9;
    sticky.offset = Some(3);
    a.apply(&MountItem::StickyCells {
        id: 8,
        cells: vec![sticky],
    });
    assert_eq!(
        dirty(&mut a),
        vec![(9, "sticky-offset".to_owned(), "24".to_owned())]
    );
    assert!(dirty(&mut a).is_empty());
    a.apply(&MountItem::Animation(AnimationOp::Set {
        node: 3,
        value: 48.0,
    }));
    assert_eq!(
        dirty(&mut a),
        vec![(9, "sticky-offset".to_owned(), "48".to_owned())]
    );
    assert!(dirty(&mut a).is_empty());
    a.apply(&MountItem::Delete { id: 8 });
    a.apply(&MountItem::Animation(AnimationOp::Set {
        node: 3,
        value: 64.0,
    }));
    assert!(dirty(&mut a).is_empty());
}

/// 1,000 idle transformed + opacity views + 1 active spinning view over 1,000 frames:
/// `cargo test --release -p nsh-platform-web --test text bench_web_outputs_idle_views -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn bench_web_outputs_idle_views() {
    use nsh_core::animation::{Driver, Easing};

    let idle_views = 1_000u32;
    let mut a = UiAnimation::default();
    let mut next_node = 1u32;
    for v in 1..=idle_views {
        let op_node = next_node;
        let tx_node = next_node + 1;
        let rot_node = next_node + 2;
        next_node += 3;
        for (n, val) in [(op_node, 0.8), (tx_node, 12.0), (rot_node, 45.0)] {
            a.apply(&MountItem::Animation(AnimationOp::CreateValue {
                node: n,
                value: val,
            }));
        }
        let mut style = nsh_core::ViewStyle::default();
        style
            .transform
            .push(nsh_core::TransformKind::TranslateX, 0.0);
        style.transform.push(nsh_core::TransformKind::Rotate, 0.0);
        a.apply(&MountItem::ViewStyle {
            id: v,
            style: Box::new(style),
        });
        a.apply(&MountItem::AnimationBindings {
            id: v,
            bindings: vec![
                (AnimationProp::Opacity, op_node),
                (AnimationProp::Transform(0), tx_node),
                (AnimationProp::Transform(1), rot_node),
            ],
        });
    }

    let active_view = idle_views + 1;
    let active_node = next_node;
    a.apply(&MountItem::Animation(AnimationOp::CreateValue {
        node: active_node,
        value: 0.0,
    }));
    let mut style = nsh_core::ViewStyle::default();
    style.transform.push(nsh_core::TransformKind::Rotate, 0.0);
    a.apply(&MountItem::ViewStyle {
        id: active_view,
        style: Box::new(style),
    });
    a.apply(&MountItem::AnimationBindings {
        id: active_view,
        bindings: vec![(AnimationProp::Transform(0), active_node)],
    });

    // Initial flush emits all 1,001 newly bound views.
    let mut out = Out::default();
    a.outputs(&mut out, false);
    assert_eq!(out.0.len(), idle_views as usize * 2 + 1);

    a.apply(&MountItem::Animation(AnimationOp::Start {
        node: active_node,
        animation: 1,
        driver: Driver::Timing {
            to: 360.0,
            duration_ms: 20_000.0,
            easing: Easing::Linear,
            delay_ms: 0.0,
            frame_rate: None,
        },
    }));

    let frames = 1_000u32;
    let start = std::time::Instant::now();
    let mut emitted = 0usize;
    for f in 0..frames {
        a.tick(f as f64 / 120.0, true);
        out.0.clear();
        a.outputs(&mut out, false);
        emitted += out.0.len();
    }
    let elapsed = start.elapsed();
    println!(
        "bench_web_outputs_idle_views ({idle_views} idle + 1 active x {frames} frames): {elapsed:?} ({:?}/frame, {emitted} emitted)",
        elapsed / frames,
    );
    assert!(emitted <= frames as usize);
}
