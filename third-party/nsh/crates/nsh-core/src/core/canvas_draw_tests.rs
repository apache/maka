//! A canvas's drawing on its way from the painter to the platform: shared
//! rather than copied, a new recording of the same drawing compared once
//! and not sent again, view paints resolved; and a benchmark of the way.

use std::{cell::RefCell, time::Instant};

use super::*;
use crate::{
    SvgPaint,
    canvas::{CanvasOp, Drawing, FillRule, Paint, ViewPaint},
    element::{Painter, Root},
    geometry::{bounds, point, size},
    prelude::*,
};

thread_local! {
    /// What the canvas of [`Redrawn`] records on its next draw (taken).
    static NEXT: RefCell<Option<Drawing>> = const { RefCell::new(None) };
}

/// A line of about `n` operations whose points move with `shift`, painted
/// with its view's `currentColor` (`painted`) or its own color.
fn line(n: usize, shift: f32, painted: bool) -> Drawing {
    let mut p = if painted {
        Painter::new()
            .fill_style_from_view(SvgPaint::CurrentColor)
            .stroke_style_from_view(SvgPaint::None)
    } else {
        Painter::new().stroke_style(crate::style::Color(0x3366_ffff))
    }
    .begin_path()
    .move_to(0.0, 100.0);
    for i in 0..n.saturating_sub(5) {
        let y = 100.0 + 50.0 * (i as f32 * 0.37 + shift).sin();
        p = p.line_to(i as f32 * 0.01, y);
    }
    p.stroke().finish()
}

/// A canvas drawing what [`NEXT`] holds again on each press of the view
/// around it.
#[component]
fn Redrawn() -> impl IntoElement {
    let turn = signal(0usize);
    view()
        .on_press(move || turn.update(|t| *t += 1))
        .child(canvas(move || {
            turn.get();
            NEXT.with(|n| n.borrow_mut().take())
                .map(Painter::from)
                .unwrap_or_default()
        }))
}

/// A core showing [`Redrawn`] with `first`: its view's and its canvas's
/// ids.
fn show_redrawn(first: Drawing) -> (Core<FakeEngine>, NodeId, NodeId) {
    let mut c = core();
    NEXT.set(Some(first));
    c.mount_root(&Root::new::<Redrawn>(|| ()));
    let batch = c.commit().unwrap();
    let host = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Insert {
                parent: ROOT_ID,
                child,
                ..
            } => Some(*child),
            _ => None,
        })
        .expect("the view");
    let canvas = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: crate::mount::ViewKind::Canvas,
            } => Some(*id),
            _ => None,
        })
        .expect("the canvas");
    (c, host, canvas)
}

fn canvas_items(batch: &MountBatch) -> impl Iterator<Item = (NodeId, &Arc<Drawing>)> {
    batch.items.iter().filter_map(|i| match i {
        MountItem::Canvas { id, drawing } => Some((*id, drawing)),
        _ => None,
    })
}

/// The drawing canvas `id` keeps.
fn kept(c: &Core<FakeEngine>, id: NodeId) -> Arc<Drawing> {
    let key = c.key(id).unwrap();
    c.nodes[key as usize].rare().drawing.clone().unwrap()
}

/// Draws `next` on [`Redrawn`]'s canvas: what the commit sent.
fn redraw(c: &mut Core<FakeEngine>, host: NodeId, next: Drawing) -> Option<MountBatch> {
    NEXT.set(Some(next));
    assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
    c.commit()
}

#[test]
fn the_painters_drawing_reaches_the_platform_without_a_copy() {
    let (c, _, canvas) = show_redrawn(line(50, 0.0, false));
    let drawing = kept(&c, canvas);
    // Held by the element that recorded it as well as by the canvas and
    // this test: the core keeps the painter's drawing itself, not a copy
    // of it (which only the canvas and this test would hold).
    assert!(Arc::strong_count(&drawing) > 2);

    let (mut c, _, canvas) = show_redrawn(Drawing::default());
    let drawing = Arc::new(line(50, 0.0, false));
    c.apply(Op::Draw {
        id: canvas,
        drawing: drawing.clone(),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    let sent: Vec<_> = canvas_items(&batch).collect();
    // Nothing of the view's to paint: the platform gets that drawing.
    assert!(matches!(&sent[..], [(id, d)] if *id == canvas && Arc::ptr_eq(d, &drawing)));
    assert!(Arc::ptr_eq(&kept(&c, canvas), &drawing));
    // The same drawing again sends nothing.
    c.apply(Op::Draw {
        id: canvas,
        drawing: drawing.clone(),
    })
    .unwrap();
    assert_eq!(c.commit().map_or(0, |b| canvas_items(&b).count()), 0);
}

#[test]
fn a_new_recording_of_the_same_drawing_is_not_sent_again() {
    let (mut c, host, canvas) = show_redrawn(line(50, 0.0, true));
    let first = kept(&c, canvas);
    let epoch = c.cull_epoch;
    let batch = redraw(&mut c, host, line(50, 0.0, true));
    assert_eq!(batch.map_or(0, |b| canvas_items(&b).count()), 0);
    // The canvas keeps the drawing it had: the new one was neither copied
    // nor kept, and changed nothing else (culling would look again).
    assert!(Arc::ptr_eq(&kept(&c, canvas), &first));
    assert_eq!(c.cull_epoch, epoch);

    // Another drawing is sent once, with the view's paints.
    let batch = redraw(&mut c, host, line(50, 1.0, true)).unwrap();
    let sent: Vec<_> = canvas_items(&batch).collect();
    let [(id, drawing)] = &sent[..] else {
        panic!("{sent:?}")
    };
    assert_eq!(*id, canvas);
    assert!(drawing.view_paints.is_empty());
    let color = c.nodes[c.key(canvas).unwrap() as usize]
        .inherits
        .style
        .color;
    assert_eq!(drawing.ops[0], CanvasOp::FillStyle(Paint::Color(color)));
    assert_eq!(
        drawing.ops[1],
        CanvasOp::StrokeStyle(Paint::Color(crate::style::Color::TRANSPARENT))
    );
    let kept = kept(&c, canvas);
    assert!(!Arc::ptr_eq(&kept, &first));
    assert_eq!(drawing.ops[2..], kept.ops[2..]);
}

#[test]
fn view_paints_resolve_in_place_of_their_placeholders() {
    let area = bounds(point(px(0.0), px(0.0)), size(px(10.0), px(10.0)));
    let drawing = Painter::new()
        .fill_rect(0.0, 0.0, 1.0, 1.0)
        .fill_style_from_view(SvgPaint::None)
        .fill_background_from_view(area)
        .line_width_from_view()
        .stroke_style_from_view(SvgPaint::CurrentColor)
        .finish();
    let paint = crate::style::PaintStyle {
        fill: Some(SvgPaint::Color(crate::style::Color(0x00ff_00ff))),
        stroke_width: Some(px(2.0)),
        ..Default::default()
    };
    let current = crate::style::Color(0xff00_00ff);
    let background = crate::style::Color(0x0000_ffff);
    let painted = drawing.painted(&paint, current, background, &[], Size::default());
    let rect = drawing.ops[0].clone();
    assert_eq!(
        painted,
        Drawing {
            ops: vec![
                rect.clone(),
                CanvasOp::FillStyle(Paint::Color(crate::style::Color(0x00ff_00ff))),
                CanvasOp::Save,
                CanvasOp::FillStyle(Paint::Color(background)),
                CanvasOp::Fill(None, FillRule::NonZero),
                CanvasOp::Restore,
                CanvasOp::LineWidth(crate::canvas::Num::Const(2.0)),
                CanvasOp::StrokeStyle(Paint::Color(current)),
            ],
            ..Default::default()
        }
    );
    // A transparent background with no gradients keeps the state only.
    let clear = drawing.painted(
        &paint,
        current,
        crate::style::Color::TRANSPARENT,
        &[],
        Size::default(),
    );
    assert_eq!(&clear.ops[2..4], &[CanvasOp::Save, CanvasOp::Restore]);
    assert!(matches!(
        drawing.view_paints[1].1,
        ViewPaint::Background { .. }
    ));
    assert_eq!(drawing.ops[0], rect);
}

#[test]
fn a_drawing_whose_images_are_granted_as_written_is_kept_as_it_is() {
    let (mut c, _, canvas) = show_redrawn(Drawing::default());
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "network": { "hosts": ["docs.example.com"] } }),
        )
        .unwrap(),
        granted: None,
    }));
    c.set_base_url(Some("https://app.example/index.html".into()));
    let draw = |uri: &str| CanvasOp::DrawImage {
        image: crate::canvas::CanvasImage { uri: uri.into() },
        source: None,
        dest: [crate::canvas::Num::Const(0.0); 4],
    };
    let granted = Arc::new(Drawing {
        ops: vec![draw("https://docs.example.com/x.png")],
        ..Default::default()
    });
    c.apply(Op::Draw {
        id: canvas,
        drawing: granted.clone(),
    })
    .unwrap();
    assert!(Arc::ptr_eq(&kept(&c, canvas), &granted));
    // One it refuses is dropped from a copy; the recorder's stays whole.
    let refused = Arc::new(Drawing {
        ops: vec![
            draw("https://docs.example.com/x.png"),
            draw("https://bank.example/x.png"),
        ],
        ..Default::default()
    });
    c.apply(Op::Draw {
        id: canvas,
        drawing: refused.clone(),
    })
    .unwrap();
    assert_eq!(refused.ops.len(), 2);
    assert_eq!(kept(&c, canvas).ops, granted.ops);
}

/// `cargo test --release -p nsh-core --lib bench_canvas_redraw -- --ignored --nocapture`:
/// a canvas drawing a 10,000- and a 100,000-operation line painted with
/// its view's color again, through the element's attributes, the core and
/// the mount batch: another line on each update (`changed`), or a new
/// recording of the same one (`unchanged`).
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_canvas_redraw() {
    println!("median ms / mean ms per update | canvas items | mount items per update");
    for n in [10_000, 100_000] {
        let a = line(n, 0.0, true);
        let b = line(n, 1.0, true);
        let updates = if n >= 100_000 { 40 } else { 200 };
        for changed in [true, false] {
            let (mut c, host, _) = show_redrawn(a.clone());
            let (mut times, mut canvases, mut items) = (Vec::with_capacity(updates), 0, 0);
            for turn in 0..updates {
                let next = if changed && turn % 2 == 0 { &b } else { &a }.clone();
                NEXT.set(Some(next));
                let start = Instant::now();
                assert!(c.component_event(host, EventKind::Press, &EventPayload::None));
                let batch = c.commit();
                times.push(start.elapsed());
                if let Some(batch) = batch {
                    canvases += canvas_items(&batch).count();
                    items += batch.items.len();
                }
            }
            let ms = |d: &std::time::Duration| d.as_secs_f64() * 1000.0;
            let mean = times.iter().map(ms).sum::<f64>() / times.len() as f64;
            times.sort();
            let median = ms(&times[times.len() / 2]);
            let name = format!(
                "{} ops, {}",
                a.ops.len(),
                if changed { "changed" } else { "unchanged" }
            );
            println!(
                "{name:<22} {median:>8.3} / {mean:>8.3} | {:>4.2} | {:>5.2}",
                canvases as f64 / updates as f64,
                items as f64 / updates as f64,
            );
        }
    }
}
