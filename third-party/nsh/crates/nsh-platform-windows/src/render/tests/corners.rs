//! Windows corner regression tests and the GTK benchmark scenes.
//! Window intervals include pacing. The offscreen run measures throughput.

use std::time::{Duration, Instant};

use nsh_engine::perf::ProcessSampler;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
    PM_REMOVE, PeekMessageW, QS_ALLINPUT, SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage, WM_QUIT,
};

use super::*;
use crate::decor::probe;

const WARMUP: usize = 30;
const FRAMES: usize = 180;
const SCENES: [&str; 3] = ["background", "clip-border", "shadow"];

fn grid(surface: &Rc<Surface>, scene: &str, continuous: bool) -> Vec<NshView> {
    (0..100)
        .map(|i| {
            let card = view(
                Some(&surface.root),
                2 + i,
                ViewKind::View,
                rect((i % 10 * 118) as f32, (i / 10 * 78) as f32, 110.0, 70.0),
            );
            {
                let mut state = card.state_mut();
                let style = &mut state.style;
                style.background_color = Color(0x3366_ccff);
                style.border_radius = Points(20.0);
                style.continuous_corners = continuous;
                if scene == "clip-border" {
                    style.overflow_hidden = true;
                    style.borders.widths = Edges::all(Points(2.0));
                    style.borders.colors = [Color(0xffcc_00ff); 4];
                }
                if scene == "shadow" {
                    style.effects = Some(std::sync::Arc::new(Effects {
                        box_shadows: vec![BoxShadow {
                            offset_y: Points(2.0),
                            blur: Points(8.0),
                            color: Color(0x0000_0066),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }));
                }
            }
            if scene == "clip-border" {
                view(
                    Some(&card),
                    102 + i,
                    ViewKind::View,
                    rect(-10.0, 0.0, 80.0, 35.0),
                )
                .state_mut()
                .style
                .background_color = Color(0xcc33_66ff);
            }
            card
        })
        .collect()
}

fn advance(cards: &[NshView], frame: usize) {
    for (i, card) in cards.iter().enumerate() {
        card.state_mut().frame.origin.y = Points((i / 10 * 78) as f32 - (frame % 60) as f32);
        card.changed();
    }
}

fn assert_coverage(expected: &[u8], actual: &[u8], scene: &str, scale: f32) {
    assert_eq!(expected.len(), actual.len());
    let max = expected
        .iter()
        .zip(actual)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(max <= 3, "{scene} scale={scale} max error {max}");
}

#[test]
fn identical_cards_share_one_background_and_one_border_bitmap() {
    let Ok(gfx) = gfx::get() else { return };
    let surface = Surface::new(Default::default());
    let size = (1200, 800);
    surface.resized(size, 1.0);
    let _cards = grid(&surface, "clip-border", true);
    let into = target(&gfx, size);
    crate::decor::clear_caches();
    draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
    assert_eq!(crate::decor::cache_stats().1, 2);
    let pixels = read(&gfx, &into, size);
    // The first card used paths, the last used bitmaps.
    for y in 0..70 {
        for x in 0..110 {
            let i = (y * 1200 + x) * 4;
            let j = i + (9 * 78 * 1200 + 9 * 118) * 4;
            for channel in 0..4 {
                assert!(pixels[i + channel].abs_diff(pixels[j + channel]) <= 3);
            }
        }
    }
}

#[test]
#[ignore = "opens a window and measures Direct2D update cadence"]
fn continuous_corner_frame_cost() {
    let app = crate::app::AppView::new(
        None,
        crate::app::AppOptions {
            size: (1200, 800),
            skip_taskbar: true,
            ..Default::default()
        },
    )
    .unwrap();
    let surface = app.surface();
    // SAFETY: the test owns this window and its message loop.
    unsafe {
        let _ = ShowWindow(app.hwnd(), SW_SHOWNOACTIVATE);
    }
    for scene in SCENES {
        for continuous in [false, true] {
            let cards = grid(surface, scene, continuous);
            DRAWN.with(|n| n.set(0));
            let samples = Rc::new(RefCell::new(Vec::with_capacity(FRAMES)));
            let times = samples.clone();
            let mut previous = Instant::now();
            let mut cpu = ProcessSampler::new();
            cpu.sample();
            let mut frame = 0;
            let moving = cards.clone();
            surface.on_draw_frame(move |s, _| {
                let now = Instant::now();
                if frame >= WARMUP {
                    times
                        .borrow_mut()
                        .push(now.duration_since(previous).as_secs_f64() * 1000.0);
                }
                previous = now;
                frame += 1;
                advance(&moving, frame);
                s.invalidate_main();
                frame < WARMUP + FRAMES
            });
            let deadline = Instant::now() + Duration::from_secs(30);
            while samples.borrow().len() < FRAMES {
                assert!(Instant::now() < deadline, "window stopped ticking");
                let mut msg = MSG::default();
                // SAFETY: dispatch only this test thread's messages.
                unsafe {
                    if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        assert_ne!(msg.message, WM_QUIT);
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    } else {
                        let _ = MsgWaitForMultipleObjectsEx(
                            None,
                            100,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        );
                    }
                }
            }
            let drawn = DRAWN.with(std::cell::Cell::get);
            assert!(drawn >= cards.len(), "no complete scene was painted");
            let cpu = cpu.sample().cpu.unwrap();
            let mut t = samples.borrow_mut();
            t.sort_by(f64::total_cmp);
            let mean = t.iter().sum::<f64>() / FRAMES as f64;
            println!(
                "scene={scene} continuous={continuous} renderer=Direct2D views_drawn={drawn} scale={} pixels={:?} frames={FRAMES} mean={mean:.3}ms p50={:.3}ms p95={:.3}ms p99={:.3}ms fps={:.1} cpu={cpu:.1}% intervals_over_25ms={}",
                surface.scale(),
                surface.pixel_size(),
                t[FRAMES / 2],
                t[FRAMES * 95 / 100],
                t[FRAMES * 99 / 100],
                1000.0 / mean,
                t.iter().filter(|&&ms| ms > 25.0).count()
            );
            for card in cards {
                card.unparent();
            }
        }
    }
    // SAFETY: the test's window.
    unsafe {
        DestroyWindow(app.hwnd()).unwrap();
    }
}

/// Both offscreen benchmarks time batches of full redraws. A readback
/// at the end of each batch waits for the GPU before stopping the clock.
fn median_frame_ms(mut draw: impl FnMut(usize), mut readback: impl FnMut() -> Vec<u8>) -> f64 {
    const BATCH: usize = 10;
    let mut batches = Vec::with_capacity(FRAMES / BATCH);
    crate::decor::clear_caches();
    for start in (0..WARMUP + FRAMES).step_by(BATCH) {
        let now = Instant::now();
        for frame in start..start + BATCH {
            draw(frame);
        }
        std::hint::black_box(readback());
        if start >= WARMUP {
            batches.push(now.elapsed().as_secs_f64() * 1000.0 / BATCH as f64);
        }
    }
    batches.sort_by(f64::total_cmp);
    batches[batches.len() / 2]
}

#[test]
#[ignore = "Direct2D throughput, one readback per batch of ten frames"]
fn continuous_corner_throughput() {
    let gfx = gfx::get().unwrap();
    let size = (1200, 800);
    let into = target(&gfx, size);
    for scene in SCENES {
        for continuous in [false, true] {
            let surface = Surface::new(Default::default());
            surface.resized(size, 1.0);
            let cards = grid(&surface, scene, continuous);
            let ms = median_frame_ms(
                |frame| {
                    advance(&cards, frame + 1);
                    draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
                },
                || read(&gfx, &into, size),
            );
            println!(
                "scene={scene} continuous={continuous} frames={FRAMES} batch_median_ms={ms:.4} bitmaps={}",
                crate::decor::cache_stats().1
            );
        }
    }
}

/// Exercise the cases where a translated raster or a full-sized layer
/// becomes expensive. Keep the logical viewport fixed across DPI settings.
#[test]
#[ignore = "fractional scrolling, large clips and animated shadow sizes"]
fn continuous_corner_extended() {
    let gfx = gfx::get().unwrap();
    for (scene, scale) in [
        ("fractional", 1.0),
        ("fractional", 1.25),
        ("fractional", 1.5),
        ("large-clip", 1.0),
        ("large-clip", 1.5),
        ("resize-outset", 1.25),
        ("resize-inset", 1.25),
    ] {
        let size = ((1200.0 * scale) as u32, (800.0 * scale) as u32);
        let into = opaque_target_at(&gfx, size, scale);
        let surface = Surface::new(Default::default());
        surface.resized(size, scale);
        let cards = if scene == "fractional" {
            grid(&surface, "clip-border", true)
        } else {
            let panel = view(
                Some(&surface.root),
                2,
                ViewKind::View,
                rect(12.25, 12.5, 1168.0, 768.0),
            );
            {
                let mut state = panel.state_mut();
                let s = &mut state.style;
                s.border_radius = Points(20.0);
                s.continuous_corners = true;
                if scene == "large-clip" {
                    s.overflow_hidden = true;
                } else {
                    s.effects = Some(std::sync::Arc::new(Effects {
                        box_shadows: vec![BoxShadow {
                            inset: scene == "resize-inset",
                            offset_x: Points(-3.0),
                            blur: Points(18.0),
                            color: Color(0x0000_0066),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }));
                }
            }
            if scene == "large-clip" {
                (0..100)
                    .map(|i| {
                        let tile = view(
                            Some(&panel),
                            3 + i,
                            ViewKind::View,
                            rect(
                                (i % 10 * 118) as f32 - 5.0,
                                (i / 10 * 78) as f32,
                                115.0,
                                75.0,
                            ),
                        );
                        tile.state_mut().style.background_color = Color(0x3366_ccb0);
                        tile
                    })
                    .collect()
            } else {
                vec![panel]
            }
        };
        let ms = median_frame_ms(
            |frame| {
                if scene.starts_with("resize") {
                    cards[0].state_mut().frame.size.width = Points(1168.0 - frame as f32 * 1.25);
                    cards[0].changed();
                } else {
                    for (i, card) in cards.iter().enumerate() {
                        card.state_mut().frame.origin.y =
                            Points((i / 10 * 78) as f32 - (frame % 120) as f32 * 0.5);
                        card.changed();
                    }
                }
                draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
            },
            || read_opaque(&gfx, &into, size),
        );
        println!(
            "scene={scene} scale={scale} batch_median_ms={ms:.4} bitmaps={:?}",
            crate::decor::cache_stats()
        );
    }
}

#[test]
fn large_continuous_panels_match_whole_layers() {
    let Ok(gfx) = gfx::get() else { return };
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let size = ((740.0 * scale) as u32, (440.0 * scale) as u32);
        let surface = Surface::new(Default::default());
        surface.resized(size, scale);
        let into = opaque_target_at(&gfx, size, scale);
        probe::reset();
        let panel = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(8.25, 10.5, 710.5, 414.25),
        );
        {
            let mut s = panel.state_mut();
            s.style.border_radius = Points(26.0);
            s.style.corner_radius.top_right = Some(Points(10.0));
            s.style.continuous_corners = true;
            s.style.overflow_hidden = true;
        }
        for (i, color) in [0x2288ccb0, 0xc6335555].into_iter().enumerate() {
            view(
                Some(&panel),
                3 + i as u32,
                ViewKind::View,
                rect(-5.0, -5.0, 730.0, 435.0),
            )
            .state_mut()
            .style
            .background_color = Color(color);
        }
        let draw = |reference| {
            probe::WHOLE.set(reference);
            let result = draw_into(&surface, &gfx, &into, scale, false, None, None, None);
            probe::WHOLE.set(false);
            result.unwrap();
            read_opaque(&gfx, &into, size)
        };
        let compare = |name: &str| {
            crate::decor::clear_caches();
            let whole = draw(true);
            crate::decor::clear_caches();
            assert_coverage(&whole, &draw(false), name, scale);
            whole
        };
        let whole = compare("clip");
        assert!(probe::SPLITS.get() > 0);
        let damage = [rect_f(110.0, 90.0, 180.0, 120.0)];
        draw_into(
            &surface,
            &gfx,
            &into,
            scale,
            false,
            None,
            Some(&damage),
            None,
        )
        .unwrap();
        let partial = read_opaque(&gfx, &into, size);
        assert_coverage(&whole, &partial, "partial", scale);
        panel.unparent_children(&panel.child_views());
        let mut s = panel.state_mut();
        s.style.overflow_hidden = false;
        s.style.effects = Some(std::sync::Arc::new(Effects {
            box_shadows: vec![BoxShadow {
                inset: true,
                offset_x: Points(-3.0),
                offset_y: Points(1.5),
                spread: Points(2.0),
                blur: Points(16.0),
                color: Color(0x00000099),
            }],
            ..Default::default()
        }));
        drop(s);
        compare("inset");
        assert!(crate::decor::cache_stats().0 < size.0 as usize * size.1 as usize * 2);
    }
}

#[test]
fn continuous_fill_and_child_clip_share_the_same_outline() {
    let Ok(gfx) = gfx::get() else { return };
    let size = (200, 160);
    let draw = |continuous, clip, border| {
        let surface = Surface::new(Default::default());
        surface.resized(size, 1.0);
        surface.root.state_mut().style.background_color = Color(0xffffffff);
        let frame = rect(0.0, 0.0, 200.0, 160.0);
        let card = view(Some(&surface.root), 2, ViewKind::View, frame);
        {
            let mut s = card.state_mut();
            s.style.border_radius = Points(48.0);
            s.style.continuous_corners = continuous;
            s.style.overflow_hidden = clip;
        }
        let fill = if clip {
            view(Some(&card), 3, ViewKind::View, frame)
        } else {
            card
        };
        if border {
            let mut s = fill.state_mut();
            s.style.borders.widths = nsh_core::Edges::all(Points(12.0));
            s.style.borders.colors = [Color::BLACK; 4];
        } else {
            fill.state_mut().style.background_color = Color::BLACK;
        }
        let into = target(&gfx, size);
        draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
        read(&gfx, &into, size)
    };
    clear_geometry_cache();
    let circular = draw(false, true, false);
    let smooth = draw(true, false, false);
    let clipped = draw(true, true, false);
    let ring = draw(true, false, true);
    // Compare coverage away from the antialiased fringe. A circular
    // clip at the same size and radius has already warmed the cache.
    let mut changed = 0;
    // Black on white, so any color channel measures coverage.
    for i in (1..smooth.len()).step_by(4) {
        if circular[i].abs_diff(smooth[i]) > 100 {
            changed += 1;
        }
        assert!(smooth[i].abs_diff(clipped[i]) < 100);
    }
    // The outer edge of a 12 pt border follows the fill, and the
    // center is a hole under the alternate fill rule.
    for y in 0..10 {
        for x in 0..200 {
            let i = (y * 200 + x) * 4 + 1;
            assert!(ring[i].abs_diff(smooth[i]) < 100);
        }
    }
    assert_eq!(ring[(80 * 200 + 100) * 4 + 1], 255);
    assert!(changed > 20, "only {changed} pixels changed");
    assert_eq!(draw(false, true, false), circular);
}

#[test]
fn repeated_continuous_fills_keep_their_coverage() {
    let Ok(gfx) = gfx::get() else { return };
    for scale in [1.0, 1.25, 1.5, 2.0, 4.0] {
        let size = ((140.0 * scale) as u32, (100.0 * scale) as u32);
        let surface = Surface::new(Default::default());
        surface.resized(size, scale);
        let card = view(
            Some(&surface.root),
            2,
            ViewKind::View,
            rect(4.0, 4.0, 121.5, 88.0),
        );
        {
            let mut s = card.state_mut();
            s.style.background_color = Color(0x3366ccff);
            s.style.continuous_corners = true;
            s.style.border_radius = Points(24.0);
            s.style.corner_radius.top_right = Some(Points(8.0));
            s.style.borders.widths = Edges::all(Points(2.0));
            s.style.borders.colors = [Color::BLACK; 4];
        }
        let into = opaque_target_at(&gfx, size, scale);
        let draw = || {
            draw_into(&surface, &gfx, &into, scale, false, None, None, None).unwrap();
            read_opaque(&gfx, &into, size)
        };
        crate::decor::clear_caches();
        let first = draw();
        assert_eq!(crate::decor::cache_stats().1, 0);
        let next = draw();
        let count = crate::decor::cache_stats().1;
        assert_coverage(&first, &next, "cached", scale);
        assert_eq!(count, 2);
        assert_eq!(next, draw());

        card.state_mut().frame.origin.x += Points(0.5 / scale);
        let fractional = draw();
        let repeated = draw();
        assert_eq!(crate::decor::cache_stats().1, 4);
        assert_coverage(&fractional, &repeated, "fractional", scale);
    }
}

#[test]
fn cache_limit_includes_the_fractional_edge_pixel() {
    let Ok(gfx) = gfx::get() else { return };
    let surface = Surface::new(Default::default());
    let size = (520, 80);
    surface.resized(size, 1.0);
    let card = view(
        Some(&surface.root),
        2,
        ViewKind::View,
        rect(0.5, 0.0, 512.0, 72.0),
    );
    {
        let mut s = card.state_mut();
        s.style.background_color = Color::BLACK;
        s.style.continuous_corners = true;
        s.style.border_radius = Points(18.0);
    }
    let into = target(&gfx, size);
    crate::decor::clear_caches();
    let redraw = || {
        for _ in 0..2 {
            draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
        }
        crate::decor::cache_stats().1
    };
    assert_eq!(redraw(), 0);
    card.state_mut().frame.origin.x = Points::ZERO;
    assert_eq!(redraw(), 1);
}

#[test]
fn continuous_rings_reuse_geometry_until_the_outline_changes() {
    let Ok(gfx) = gfx::get() else { return };
    let size = (200, 160);
    let surface = Surface::new(Default::default());
    surface.resized(size, 1.0);
    let card = view(
        Some(&surface.root),
        2,
        ViewKind::View,
        rect(10.0, 10.0, 160.0, 120.0),
    );
    {
        let mut s = card.state_mut();
        s.style.continuous_corners = true;
        s.style.border_radius = Points(24.0);
        s.style.borders.widths = Edges::all(Points(2.0));
        s.style.borders.colors = [Color::BLACK; 4];
        s.style.outline.width = Points(2.0);
        s.style.outline.color = Color::BLACK;
    }
    let into = target(&gfx, size);
    let draw = || {
        reset_rounded_geometry_cache_stats();
        draw_into(&surface, &gfx, &into, 1.0, false, None, None, None).unwrap();
        rounded_geometry_cache_stats()
    };
    clear_geometry_cache();
    assert_eq!(draw(), (0, 2));
    card.state_mut().frame.origin.x = Points(12.0);
    card.state_mut().style.borders.colors = [Color(0xff0000ff); 4];
    assert_eq!(draw(), (2, 0));
    card.state_mut().style.borders.widths.left = Points(4.0);
    assert_eq!(draw(), (1, 1));
    card.state_mut().style.outline.offset = Points(3.0);
    assert_eq!(draw(), (1, 1));
    card.state_mut().style.continuous_corners = false;
    assert_eq!(draw(), (0, 2));
}
