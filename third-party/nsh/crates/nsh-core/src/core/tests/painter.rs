use super::*;
use crate::{
    canvas::{CanvasGradient, CanvasOp, FillRule, GradientShape, Num, Paint, svg_path},
    geometry::{bounds, percentage, point, px, radians, size},
    prelude::*,
};

#[test]
fn painters_hit_test_what_they_drew() {
    // A slice drawn moved by 10, a line along the top, a rectangle as
    // the current path.
    let slice = svg_path("M0 0 L40 0 L0 40 Z");
    let p = Painter::new()
        .save()
        .translate(10.0, 10.0)
        .fill_path(&slice, FillRule::NonZero)
        .restore()
        .line_width(4.0)
        .stroke_svg("M0 2 L100 2")
        .begin_path()
        .rect(bounds(point(px(60.0), px(60.0)), size(px(20.0), px(20.0))));
    let at = |x, y| point(px(x), px(y));
    // Paths given are tested with the transform at the end: drawn
    // translated, the slice is hit where it shows only with the same
    // transform recorded.
    assert!(p.path_contains(&slice, at(5.0, 5.0), FillRule::NonZero));
    assert!(!p.path_contains(&slice, at(45.0, 45.0), FillRule::NonZero));
    let moved = Painter::new().translate(10.0, 10.0);
    assert!(moved.path_contains(&slice, at(15.0, 15.0), FillRule::NonZero));
    assert!(!moved.path_contains(&slice, at(5.0, 5.0), FillRule::NonZero));
    // The current path, and strokes with the line width.
    assert!(p.is_point_in_path(at(70.0, 70.0), FillRule::EvenOdd));
    assert!(!p.is_point_in_path(at(50.0, 70.0), FillRule::NonZero));
    assert!(p.is_point_in_stroke(at(60.0, 70.0)));
    assert!(!p.is_point_in_stroke(at(70.0, 70.0)));
    let top = svg_path("M0 2 L100 2");
    assert!(p.stroke_contains(&top, at(50.0, 3.5)));
    assert!(!p.stroke_contains(&top, at(50.0, 5.0)));
}

/// A drawing painting with its view's style: the stroke, width and
/// dashes of the canvas's own style, the fill `currentColor`, the text
/// color the canvas inherits.
#[component]
fn ViewPainted() -> impl IntoElement {
    use crate::{StyleDecl, StyleKey, StyleValue, SvgPaint};
    let set = |key: StyleKey, value: &str| {
        StyleDecl::Set(key, key.parse_value(StyleValue::Str(value)).unwrap())
    };
    let p = Painter::new()
        .fill_style_from_view(SvgPaint::CurrentColor)
        .stroke_style_from_view(SvgPaint::None)
        .line_width_from_view()
        .line_dash_from_view()
        .fill_rect(0.0, 0.0, 10.0, 10.0);
    view()
        .inline_style(crate::element::Style::from_decls([set(
            StyleKey::Color,
            "#00ff00",
        )]))
        .child(canvas(p).inline_style(crate::element::Style::from_decls([
            set(StyleKey::Stroke, "#ff0000"),
            set(StyleKey::StrokeWidth, "3"),
            set(StyleKey::StrokeDasharray, "2 1"),
        ])))
        .child(canvas(
            Painter::new()
                .fill_style_from_view(SvgPaint::None)
                .stroke_style_from_view(SvgPaint::CurrentColor)
                .line_width_from_view()
                .line_dash_from_view(),
        ))
}

#[test]
fn drawings_paint_with_their_views_style() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<ViewPainted>(|| ()));
    let batch = c.commit().unwrap();
    let drawings: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Canvas { drawing, .. } => Some(drawing.clone()),
            _ => None,
        })
        .collect();
    let [styled, plain] = &drawings[..] else {
        panic!("{drawings:?}")
    };
    let green = crate::style::Color(0x00ff_00ff);
    assert_eq!(styled.ops[0], CanvasOp::FillStyle(Paint::Color(green)));
    assert_eq!(
        styled.ops[1],
        CanvasOp::StrokeStyle(Paint::Color(crate::style::Color(0xff00_00ff)))
    );
    assert_eq!(styled.ops[2], CanvasOp::LineWidth(Num::Const(3.0)));
    assert_eq!(styled.ops[3], CanvasOp::LineDash([px(2.0), px(1.0)].into()));
    // Nothing set: the drawing's initial paints, CSS's width of 1 and a
    // solid line.
    assert_eq!(
        plain.ops[0],
        CanvasOp::FillStyle(Paint::Color(crate::style::Color::TRANSPARENT))
    );
    assert_eq!(plain.ops[1], CanvasOp::StrokeStyle(Paint::Color(green)));
    assert_eq!(plain.ops[2], CanvasOp::LineWidth(Num::Const(1.0)));
    assert_eq!(plain.ops[3], CanvasOp::LineDash([].into()));
}

/// A canvas filling a shape with its view's background: a color and a
/// gradient, which the view does not draw behind it.
#[component]
fn BackgroundFilled() -> impl IntoElement {
    use crate::{StyleDecl, StyleKey, StyleValue};
    let set = |key: StyleKey, value: &str| {
        StyleDecl::Set(key, key.parse_value(StyleValue::Str(value)).unwrap())
    };
    let area = bounds(point(px(0.0), px(0.0)), size(px(40.0), px(20.0)));
    let p = Painter::new()
        .begin_path()
        .rect(area)
        .fill_background_from_view(area);
    canvas(p).inline_style(crate::element::Style::from_decls([
        set(StyleKey::BackgroundColor, "#00ff00"),
        set(
            StyleKey::BackgroundImage,
            "linear-gradient(to bottom, #ff0000, #0000ff)",
        ),
    ]))
}

#[test]
fn drawings_fill_with_their_views_background() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<BackgroundFilled>(|| ()));
    let batch = c.commit().unwrap();
    let (canvas, drawing) = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Canvas { id, drawing } => Some((*id, drawing.clone())),
            _ => None,
        })
        .unwrap();
    // The fill: the color, then the gradient over the area, top to
    // bottom.
    let fills: Vec<_> = drawing
        .ops
        .iter()
        .filter_map(|op| match op {
            CanvasOp::FillStyle(paint) => Some(paint.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(fills[0], Paint::Color(crate::style::Color(0x00ff_00ff)));
    let Paint::Gradient(g) = &fills[1] else {
        panic!("{fills:?}")
    };
    assert_eq!(
        g.shape,
        crate::canvas::GradientShape::Linear {
            start: point(px(20.0), px(0.0)),
            end: point(px(20.0), px(20.0)),
        }
    );
    // The view draws no background of its own.
    let style = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewStyle { id, style } if *id == canvas => Some(style.clone()),
            _ => None,
        })
        .unwrap();
    assert!(style.background_color.is_transparent());
    assert!(
        style
            .effects
            .as_deref()
            .is_none_or(|e| e.background_images.is_empty())
    );
}
/// An icon stroked with `currentColor`, 24 points with a 12 point
/// view box.
#[cfg(feature = "svg")]
const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 12 12"><path d="M0 0h12v12H0z" fill="none" stroke="currentColor"/></svg>"##;

/// SVGs in a view of a text color: one at its natural size, one given
/// only a width.
#[cfg(feature = "svg")]
#[component]
fn Icons() -> impl IntoElement {
    view()
        .items_start()
        .text_color(rgb(0x00ff00))
        .child(svg(crate::element::ImageSrc::svg_markup(ICON)))
        .child(svg(crate::element::ImageSrc::svg_markup(ICON)).w(px(48.0)))
        .child(svg(crate::element::ImageSrc::svg_markup(ICON)).w(relative(0.25)))
}

/// An SVG file, read by the shared loader.
#[cfg(feature = "svg")]
#[component]
fn FileIcon() -> impl IntoElement {
    let path = std::env::temp_dir().join(format!("nsh-svg-icon-{}.svg", std::process::id()));
    view()
        .items_start()
        .child(svg(path.to_string_lossy().into_owned()))
}

#[cfg(feature = "svg")]
#[test]
fn svg_files_load_off_the_engine_thread_and_lay_out_when_drawn() {
    let path = std::env::temp_dir().join(format!("nsh-svg-icon-{}.svg", std::process::id()));
    std::fs::write(&path, ICON).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let mut c = core();
    c.set_task_runtime(runtime.handle().clone());
    c.mount_root(&crate::element::Root::new::<FileIcon>(|| ()));
    let first = c.commit().unwrap();
    assert!(
        !first
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Canvas { drawing, .. } if !drawing.ops.is_empty())),
        "nothing to draw before it loads"
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (id, batch) = loop {
        assert!(std::time::Instant::now() < end, "never drawn");
        c.run_component_tasks();
        if let Some(batch) = c.commit()
            && let Some(id) = batch.items.iter().find_map(|i| match i {
                MountItem::Canvas { id, drawing } if !drawing.ops.is_empty() => Some(*id),
                _ => None,
            })
        {
            break (id, batch);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    // Drawn, it lays out at its natural size.
    assert_eq!(frame_of(&batch, id).unwrap().size, size(px(24.0), px(24.0)));
    let _ = std::fs::remove_file(&path);
}

#[cfg(feature = "svg")]
#[test]
fn svgs_lay_out_as_images_and_stroke_with_the_text_color() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Icons>(|| ()));
    let batch = c.commit().unwrap();
    let drawings: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Canvas { id, drawing } => Some((*id, drawing.clone())),
            _ => None,
        })
        .collect();
    // Each sent once, after the layout.
    let [(natural, small), (wide, large), (quarter, _)] = &drawings[..] else {
        panic!("{drawings:?}")
    };
    let size_of = |id| frame_of(&batch, id).unwrap().size;
    assert_eq!(size_of(*natural), size(px(24.0), px(24.0)));
    assert_eq!(size_of(*wide), size(px(48.0), px(48.0)));
    // The view box onto the box: 2 and 4 times.
    let scale = |d: &crate::canvas::Drawing| match d.ops[0] {
        CanvasOp::Transform([Num::Const(a), _, _, Num::Const(d), ..]) => (a, d),
        ref op => panic!("{op:?}"),
    };
    assert_eq!(scale(small), (2.0, 2.0));
    assert_eq!(scale(large), (4.0, 4.0));
    let green = crate::style::Color(0x00ff_00ff);
    assert!(
        small
            .ops
            .contains(&CanvasOp::StrokeStyle(Paint::Color(green)))
    );
    assert!(small.view_paints.is_empty());
    // Given another size by the layout, it is sent again for it.
    c.set_viewport(size(px(192.0), px(480.0)));
    let batch = c.commit().unwrap();
    let resized: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Canvas { id, drawing } => Some((*id, drawing.clone())),
            _ => None,
        })
        .collect();
    let [(id, drawing)] = &resized[..] else {
        panic!("{resized:?}")
    };
    assert_eq!(id, quarter);
    assert_eq!(scale(drawing), (4.0, 4.0));
}

#[cfg(feature = "svg")]
#[test]
fn svg_renders_inline_image_src_bytes() {
    #[component]
    fn BlobSvg() -> impl IntoElement {
        let first = crate::ImageSource::default()
            .with_bytes("image/svg+xml", ICON.as_bytes().to_vec().into());
        let second = crate::ImageSource::default().with_bytes(
            "image/svg+xml",
            ICON.replace(r#"fill="none""#, r#"fill="red""#)
                .into_bytes()
                .into(),
        );
        let first = crate::element::ImageSrc {
            uri: first.uri.into(),
            size: None,
            scales: crate::ImageScales::NONE,
            data: first.data,
        };
        let second = crate::element::ImageSrc {
            uri: second.uri.into(),
            size: None,
            scales: crate::ImageScales::NONE,
            data: second.data,
        };
        let current = signal(first);
        view()
            .items_start()
            .on_press(move || current.set(second.clone()))
            .child(svg(move || current.get()))
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::new::<BlobSvg>(|| ()));
    let batch = c.commit().unwrap();
    let (canvas_id, drawing) = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Canvas { id, drawing } if !drawing.ops.is_empty() => {
                Some((*id, drawing.clone()))
            }
            _ => None,
        })
        .expect("svg(ImageSrc) with inline bytes should parse and emit drawing ops");
    assert_eq!(
        frame_of(&batch, canvas_id).unwrap().size,
        size(px(24.0), px(24.0))
    );
    assert!(!drawing.ops.is_empty());

    let trigger = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    assert!(c.component_event(trigger, EventKind::Press, &EventPayload::None));
    let next = c.commit().unwrap();
    let updated = next
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Canvas { drawing, .. } if !drawing.ops.is_empty() => Some(drawing),
            _ => None,
        })
        .expect("replacing svg(ImageSrc) inline bytes should emit updated drawing ops");
    assert_ne!(updated.ops, drawing.ops);
}

/// An app that sets its own design tokens while it runs.
#[component]
fn Themed() -> impl IntoElement {
    let mut tokens = crate::element::Tokens::default();
    tokens.set_color("popover", AdaptiveColor::rgb(0xffffff, 0x18181b));
    set_tokens(tokens);
    view()
}

/// Tokens an app sets reach what reads them and the platform, which
/// colors its own controls with them; tokens that did not change send
/// nothing.
#[test]
fn app_tokens_reach_the_platform() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Themed>(|| ()));
    let mut sent = Vec::new();
    while let Some(batch) = c.commit() {
        sent.extend(batch.items.into_iter().filter_map(|i| match i {
            MountItem::Command {
                id: crate::ROOT_ID,
                command: Command::Tokens(tokens),
            } => Some(tokens),
            _ => None,
        }));
    }
    // The sample tokens `core()` set, then the app's.
    let [_, tokens] = &sent[..] else {
        panic!("{sent:?}")
    };
    assert_eq!(
        tokens.color("popover"),
        Some(AdaptiveColor::rgb(0xffffff, 0x18181b))
    );
    assert_eq!(c.tokens(), tokens);
    let same = (**tokens).clone();
    c.set_tokens(same);
    assert!(c.commit().is_none_or(|b| !b.items.iter().any(|i| matches!(
        i,
        MountItem::Command {
            command: Command::Tokens(_),
            ..
        }
    ))));
}

/// A canvas that has drawn nothing and records an empty drawing (a
/// component's canvas before its first layout) sends nothing; one
/// that has drawn sends what it draws.
#[component]
fn EmptyAndDrawn() -> impl IntoElement {
    view()
        .child(canvas(Painter::new()))
        .child(canvas(Painter::new().fill_rect(0.0, 0.0, 10.0, 10.0)))
}

#[test]
fn an_empty_first_drawing_sends_nothing() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<EmptyAndDrawn>(|| ()));
    let batch = c.commit().unwrap();
    let drawings: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Canvas { drawing, .. } => Some(drawing.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(drawings.len(), 1, "{drawings:?}");
    assert!(!drawings[0].ops.is_empty());
}

/// A label placed by its measured width, gradients, a stroked SVG path
/// and an operation built by hand reading an animated value.
#[component]
fn Label() -> impl IntoElement {
    let offset = animated_value(3.0);
    let width = crate::prelude::measure_text("600 20px system-ui", "100%");
    let mut p = Painter::new()
        .stroke_style(
            CanvasGradient::conic(radians(0.0), point(px(50.0), px(50.0)))
                .add_color_stop(percentage(1.0), rgb(0x6366f1))
                .add_color_stop(percentage(0.0), rgb(0x22d3ee)),
        )
        .stroke_path(&svg_path("M20 6L9 17l-5-5"))
        .fill_style(CanvasGradient::radial(
            point(px(0.0), px(0.0)),
            px(4.0),
            point(px(0.0), px(0.0)),
            px(40.0),
        ))
        .fill_path(&svg_path("M0 0h10v10z"), FillRule::EvenOdd)
        .fill_text("100%", 50.0 - width.0, 20.0);
    let x = p.num(&offset);
    p = p.op(CanvasOp::LineDashOffset(x));
    view().child(canvas(p))
}

#[test]
fn rust_drawings_measure_text_and_use_every_paint() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Label>(|| ()));
    let batch = c.commit().unwrap();
    let drawing = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Canvas { drawing, .. } => Some(drawing.clone()),
            _ => None,
        })
        .expect("a drawing");
    let ops = &drawing.ops;
    // Stops sorted by offset, whatever order they came in.
    let CanvasOp::StrokeStyle(Paint::Gradient(ring)) = &ops[0] else {
        panic!("{:?}", ops[0])
    };
    assert_eq!(
        ring.shape,
        GradientShape::Conic {
            start_angle: radians(0.0),
            center: point(px(50.0), px(50.0)),
        }
    );
    assert_eq!(ring.stops[0], (percentage(0.0), Color::from(rgb(0x22d3ee))));
    assert!(matches!(&ops[1], CanvasOp::Stroke(Some(path)) if path.len() == 3));
    assert!(matches!(
        &ops[2],
        CanvasOp::FillStyle(Paint::Gradient(g)) if matches!(g.shape, GradientShape::Radial { .. })
    ));
    assert!(matches!(
        &ops[3],
        CanvasOp::Fill(Some(_), FillRule::EvenOdd)
    ));
    // 8pt per character in the fake engine.
    assert!(matches!(
        &ops[4],
        CanvasOp::FillText {
            x: Num::Const(18.0),
            ..
        }
    ));
    // The animated value is a slot of the drawing.
    assert_eq!(ops[5], CanvasOp::LineDashOffset(Num::Slot(0)));
    assert_eq!(drawing.slots.len(), 1);
}

#[test]
fn font_sized_fitted_canvas_scales_with_enclosing_text_and_font_scale() {
    #[component]
    fn FontSizedFormula() -> impl IntoElement {
        let font_size = signal(27.0_f32);
        let span_scale = signal(1.0_f32);
        let allow_scaling = signal(true);
        let show = signal(true);
        let count = signal(0_u32);
        view()
            .child(
                view()
                    .test_id("tick")
                    .on_press(move || count.update(|n| *n += 1))
                    .child(text(move || format!("count: {}", count.get()))),
            )
            .child(
                view()
                    .test_id("bump-size")
                    .on_press(move || font_size.set(30.0)),
            )
            .child(
                view()
                    .test_id("bump-span")
                    .on_press(move || span_scale.set(1.2)),
            )
            .child(
                view()
                    .test_id("disallow-scaling")
                    .on_press(move || allow_scaling.set(false)),
            )
            .child(view().test_id("hide").on_press(move || show.set(false)))
            .child(crate::element::when(show, move || {
                text("")
                    .text_size(move || px(font_size.get()))
                    .allow_font_scaling(move || allow_scaling.get())
                    .child(
                        text("")
                            .text_size(move || relative(span_scale.get()))
                            .child(
                                view().child(
                                    canvas(
                                        Painter::new()
                                            .fit_view_box(Bounds::new(
                                                Point::default(),
                                                size(px(30.0), px(15.0)),
                                            ))
                                            .fill_rect(0.0, 0.0, 30.0, 15.0),
                                    )
                                    .scale_by_font_size(px(15.0))
                                    .self_center()
                                    .flex_none(),
                                ),
                            ),
                    )
            }))
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::new::<FontSizedFormula>(|| ()));
    let batch = c.commit().unwrap();
    let canvas_id = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: ViewKind::Canvas,
            } => Some(*id),
            _ => None,
        })
        .expect("canvas created");
    let last_frame = |b: &MountBatch| {
        b.items.iter().rev().find_map(|i| match i {
            MountItem::Frame { id, frame } if *id == canvas_id => Some(frame.size),
            _ => None,
        })
    };
    let last_transform = |b: &MountBatch| {
        b.items.iter().rev().find_map(|i| match i {
            MountItem::Canvas { id, drawing } if *id == canvas_id => drawing.ops.first().cloned(),
            _ => None,
        })
    };
    let assert_scale = |b: &MountBatch, expected: f32| {
        let frame = last_frame(b).expect("canvas frame");
        assert!((frame.width.0 - 30.0 * expected).abs() < 1e-3, "{frame:?}");
        assert!((frame.height.0 - 15.0 * expected).abs() < 1e-3, "{frame:?}");
        let op = last_transform(b).expect("canvas transform");
        assert_eq!(
            op,
            CanvasOp::Transform([expected, 0.0, 0.0, expected, 0.0, 0.0].map(Num::Const))
        );
    };
    assert_scale(&batch, 27.0 / 15.0);
    assert_eq!(c.font_sized_readers, 1);
    assert!(c.font_sized_pending.is_empty());

    let press = |c: &mut Core<FakeEngine>, test_id: &str| {
        let key = c
            .nodes
            .iter()
            .find_map(|(k, n)| {
                (n.props.as_deref().and_then(|p| p.test_id.as_deref()) == Some(test_id))
                    .then_some(c.nodes[k].id)
            })
            .unwrap();
        c.component_event(key, EventKind::Press, &EventPayload::None);
        c.commit().unwrap()
    };

    let batch = press(&mut c, "tick");
    assert!(c.font_sized_pending.is_empty());
    assert!(last_frame(&batch).is_none());
    assert!(last_transform(&batch).is_none());

    let batch = press(&mut c, "bump-size");
    assert_scale(&batch, 2.0);
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Text { .. })),
        "enclosing text rebuilds with updated attachment size"
    );

    let batch = press(&mut c, "bump-span");
    assert_scale(&batch, 2.4);
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Text { .. })),
        "enclosing text rebuilds with updated inline span size"
    );

    c.set_font_scale(1.5);
    let batch = c.commit().unwrap();
    assert_scale(&batch, 3.6);

    let batch = press(&mut c, "disallow-scaling");
    assert_scale(&batch, 2.4);

    let _ = press(&mut c, "hide");
    assert_eq!(c.font_sized_readers, 0);
    assert!(c.font_sized_pending.is_empty());
}

#[test]
fn fit_view_box_preserves_aspect_ratio_and_centers_in_non_matching_box() {
    #[component]
    fn NonMatchingBox() -> impl IntoElement {
        canvas(
            Painter::new()
                .fit_view_box(Bounds::new(Point::default(), size(px(30.0), px(15.0))))
                .fill_rect(0.0, 0.0, 30.0, 15.0),
        )
        .w(px(30.0))
        .h(px(60.0))
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::new::<NonMatchingBox>(|| ()));
    let batch = c.commit().unwrap();
    let op = batch
        .items
        .iter()
        .rev()
        .find_map(|i| match i {
            MountItem::Canvas { drawing, .. } => drawing.ops.first().cloned(),
            _ => None,
        })
        .expect("canvas transform");
    assert_eq!(
        op,
        CanvasOp::Transform([1.0, 0.0, 0.0, 1.0, 0.0, 22.5].map(Num::Const))
    );
}

/// `cargo test --release -p nsh-core --lib bench_font_sized_unrelated_commit -- --ignored --nocapture`:
/// unrelated signal commits with 0 vs 500 font-sized formula canvases
/// mounted inside text attachments, plus live root font-size updates.
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_font_sized_unrelated_commit() {
    use std::{hint::black_box, time::Instant};

    fn make_tree(formulas: usize) -> (Core<FakeEngine>, NodeId, NodeId) {
        fn build(formulas: usize) -> impl IntoElement {
            let count = signal(0_u32);
            let root_size = signal(15.0_f32);
            let mut body = view().text_size(move || px(root_size.get()));
            body = body.child(
                view()
                    .test_id("tick")
                    .on_press(move || count.update(|n| *n += 1))
                    .child(text(move || format!("count: {}", count.get()))),
            );
            body =
                body.child(view().test_id("resize").on_press(move || {
                    root_size.update(|s| *s = if *s == 15.0 { 18.0 } else { 15.0 })
                }));
            for _ in 0..formulas {
                body = body.child(
                    text("").child(
                        view().flex_row().child(
                            canvas(
                                Painter::new()
                                    .fit_view_box(Bounds::new(
                                        Point::default(),
                                        size(px(30.0), px(15.0)),
                                    ))
                                    .fill_rect(0.0, 0.0, 30.0, 15.0),
                            )
                            .scale_by_font_size(px(15.0))
                            .self_center()
                            .flex_none(),
                        ),
                    ),
                );
            }
            body
        }
        #[component]
        fn BenchZero() -> impl IntoElement {
            build(0)
        }
        #[component]
        fn Bench500() -> impl IntoElement {
            build(500)
        }
        let mut c = core();
        match formulas {
            0 => c.mount_root(&crate::element::Root::new::<BenchZero>(|| ())),
            500 => c.mount_root(&crate::element::Root::new::<Bench500>(|| ())),
            _ => unreachable!("unexpected formula count"),
        }
        let _ = c.commit().unwrap();
        let node_id = |c: &Core<FakeEngine>, test_id: &str| {
            c.nodes
                .iter()
                .find_map(|(k, n)| {
                    (n.props.as_deref().and_then(|p| p.test_id.as_deref()) == Some(test_id))
                        .then_some(c.nodes[k].id)
                })
                .unwrap()
        };
        let tick_id = node_id(&c, "tick");
        let resize_id = node_id(&c, "resize");
        (c, tick_id, resize_id)
    }

    fn summarize_us(mut samples: Vec<f64>) -> (f64, f64, f64) {
        samples.sort_by(f64::total_cmp);
        let total_ms: f64 = samples.iter().sum::<f64>() / 1_000.0;
        let best = samples[0];
        let median = samples[samples.len() / 2];
        (median, best, total_ms)
    }

    for formulas in [0, 500] {
        let (mut c, tick_id, resize_id) = make_tree(formulas);
        for _ in 0..32 {
            c.component_event(tick_id, EventKind::Press, &EventPayload::None);
            black_box(c.commit());
        }
        let mut tick_samples = Vec::with_capacity(1_000);
        for _ in 0..1_000 {
            let start = Instant::now();
            c.component_event(tick_id, EventKind::Press, &EventPayload::None);
            black_box(c.commit());
            tick_samples.push(start.elapsed().as_secs_f64() * 1e6);
        }
        let (median, best, total_ms) = summarize_us(tick_samples);
        println!(
            "unrelated tick ({formulas} formulas): median {median:.2} µs/commit, best {best:.2} µs/commit, total {total_ms:.2} ms (1000 commits)"
        );

        if formulas > 0 {
            let mut resize_samples = Vec::with_capacity(50);
            for _ in 0..50 {
                let start = Instant::now();
                c.component_event(resize_id, EventKind::Press, &EventPayload::None);
                black_box(c.commit());
                resize_samples.push(start.elapsed().as_secs_f64() * 1e6);
            }
            let (median, best, total_ms) = summarize_us(resize_samples);
            println!(
                "root font-size toggle ({formulas} formulas): median {median:.2} µs/commit, best {best:.2} µs/commit, total {total_ms:.2} ms (50 commits)"
            );
        }
    }
}
