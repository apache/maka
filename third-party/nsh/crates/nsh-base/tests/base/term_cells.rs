//! `Terminal` draws a line by cell: a wide character and the text after
//! it sit on the columns the emulator gave them, as the backgrounds and
//! the cursor do, whatever the font's own advances; the segments a line is
//! drawn in continue each other, so a selection copies the line whole.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use nsh_base::{TerminalEmulator, TerminalEmulatorFactory, TerminalEvent, VtEmulator, terminal};
use nsh_core::{Color, MountItem, Size, ViewKind, element::measure_text, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// A cell's width and a CJK character's advance, as the harness measured
/// them.
static CELL: AtomicU32 = AtomicU32::new(0);
static ZHONG: AtomicU32 = AtomicU32::new(0);

/// A terminal 400 wide and five rows of 18 high, whose emulator has
/// `ab中cd|` on its first line.
#[component]
fn Harness() -> impl IntoElement {
    let cell = measure_text("13px monospace", "0000000000") / 10.0;
    CELL.store(cell.0.to_bits(), Ordering::Relaxed);
    ZHONG.store(
        measure_text("13px monospace", "中").0.to_bits(),
        Ordering::Relaxed,
    );
    provide_context(TerminalEmulatorFactory::new(|size, scrollback| {
        let mut vt = VtEmulator::new(size, scrollback);
        vt.feed("ab中cd|".as_bytes());
        Box::new(vt)
    }));
    view()
        .w(px(400.0))
        .h(px(18.0 * 5.0))
        .child(terminal().font_family("monospace").flex_1())
}

fn load(at: &AtomicU32) -> f32 {
    f32::from_bits(at.load(Ordering::Relaxed))
}

#[test]
fn a_wide_character_and_the_text_after_it_sit_on_their_columns() {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Harness>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    let continued = Arc::new(Mutex::new(0usize));
    let into = continued.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewProps { props, .. } = item
                && props.continues_text
            {
                *into.lock().unwrap() += 1;
            }
        }
    });
    app.wait_for("text:cd|").unwrap();
    let (cell, zhong) = (load(&CELL), load(&ZHONG));
    let mut texts: Vec<f32> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|n| n.kind == ViewKind::Text && n.bounds.origin.y.0 < 18.0)
        .map(|n| n.bounds.origin.x.0)
        .collect();
    texts.sort_by(f32::total_cmp);
    // `ab` at column 0; 中 on columns 2 and 3, centered; `cd|` at column 4,
    // where a flowing line would have it at 2 cells plus 中's own advance.
    let want = [0.0, 2.0 * cell + (2.0 * cell - zhong) / 2.0, 4.0 * cell];
    assert_eq!(texts.len(), 3, "{texts:?}");
    for (got, want) in texts.iter().zip(want) {
        // Layout places views on whole points.
        assert!((got - want).abs() < 0.5, "{texts:?}, want {want:?}");
    }
    assert_eq!(
        *continued.lock().unwrap(),
        2,
        "the two segments after the first continue it"
    );
}

/// Cells, row height, cursor placement and reported grid dimensions grow with
/// the user's text size (`fontScale`), as the row texts drawn by core do.
#[test]
fn cells_cursor_and_rows_follow_the_users_text_size() {
    const CURSOR: Color = Color::rgba(0x0d, 0x94, 0x88, 0xff);

    #[component]
    fn ScaledHarness() -> impl IntoElement {
        let last_size = signal(String::new());
        provide_context(TerminalEmulatorFactory::new(|size, scrollback| {
            let mut vt = VtEmulator::new(size, scrollback);
            vt.feed(b"alpha\r\nbeta\r\nprompt# ");
            Box::new(vt)
        }));
        view()
            .child(
                view().w(px(400.0)).h(px(200.0)).child(
                    terminal()
                        .font_family("monospace")
                        .font_size(px(14.0))
                        .line_height(px(20.0))
                        .cursor_style(|s| s.bg(CURSOR))
                        .on_resize(move |ev: &TerminalEvent| {
                            if let TerminalEvent::Resize(cols, rows) = *ev {
                                last_size.set(format!("Grid {cols}x{rows}"));
                            }
                        })
                        .flex_1(),
                ),
            )
            .child(text(move || last_size.get()))
    }

    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(260.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ScaledHarness>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    let cursor_id = Arc::new(Mutex::new(None));
    let into = cursor_id.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item
                && style.background_color == CURSOR
            {
                *into.lock().unwrap() = Some(*id);
            }
        }
    });
    app.wait_for("text:prompt#").unwrap();
    let parse_grid_from = |screen: &nsh_testing::Screen| -> Option<(u32, u32)> {
        let label = screen
            .layout_nodes()
            .into_iter()
            .filter_map(|n| n.text.as_ref().map(|t| t.text.text.clone()))
            .find(|t| t.starts_with("Grid "))?;
        let (c, r) = label.strip_prefix("Grid ")?.split_once('x')?;
        Some((c.parse().ok()?, r.parse().ok()?))
    };
    app.wait_until("initial grid reported", Duration::from_secs(5), |s| {
        parse_grid_from(s).is_some()
    })
    .unwrap();
    let row_y = |app: &Headless, needle: &str| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| {
                n.kind == ViewKind::Text
                    && n.text
                        .as_ref()
                        .is_some_and(|t| t.text.text.trim_end() == needle)
            })
            .map(|n| n.bounds.origin.y.0)
            .unwrap_or_else(|| panic!("no row reads {needle:?}"))
    };
    let cursor_bounds = |app: &Headless| {
        let id = cursor_id
            .lock()
            .unwrap()
            .expect("terminal cursor view mounted");
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.id == id)
            .expect("terminal cursor node")
            .bounds
    };

    let pitch_1x = row_y(&app, "beta") - row_y(&app, "alpha");
    assert!((pitch_1x - 20.0).abs() < 0.5, "1x pitch: {pitch_1x}");
    let cursor_1x = cursor_bounds(&app);
    let (cols_1x, rows_1x) = parse_grid_from(app.screen()).expect("1x grid");
    assert_eq!(rows_1x, 10, "200 / 20 = 10 rows at 1x");

    app.set_environment("fontScale", |env| env.font_scale = 1.25)
        .unwrap();
    app.wait_until("scaled grid reported", Duration::from_secs(5), |s| {
        parse_grid_from(s).is_some_and(|(cols, rows)| cols < cols_1x && rows == 8)
    })
    .unwrap();
    let (cols_scaled, rows_scaled) = parse_grid_from(app.screen()).expect("scaled grid");
    assert!(
        cols_scaled < cols_1x && rows_scaled == 8,
        "scaled grid should shrink: 1x={cols_1x}x{rows_1x} scaled={cols_scaled}x{rows_scaled}"
    );

    let pitch_scaled = row_y(&app, "beta") - row_y(&app, "alpha");
    assert!(
        (pitch_scaled - 25.0).abs() < 0.5,
        "1.25x pitch should be 25pt, got {pitch_scaled}"
    );
    let prompt_node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.kind == ViewKind::Text
                && n.text
                    .as_ref()
                    .is_some_and(|t| t.text.text.trim_end() == "prompt#")
        })
        .expect("prompt text node");
    let prompt_text = &prompt_node.text.as_ref().unwrap().text;
    assert!(
        (prompt_text.spans[0].style.font_size.0 - 17.5).abs() < 0.05,
        "drawn glyph size should be 14 * 1.25 = 17.5pt, got {}",
        prompt_text.spans[0].style.font_size.0
    );
    assert!(prompt_text.no_wrap, "terminal row text must not soft-wrap");

    let cursor_scaled = cursor_bounds(&app);
    assert!(
        cursor_scaled.origin.x.0 > cursor_1x.origin.x.0 + 5.0,
        "cursor x should grow with scaled cell width: 1x={} scaled={}",
        cursor_1x.origin.x.0,
        cursor_scaled.origin.x.0
    );
    assert!(
        cursor_scaled.origin.x.0
            >= prompt_node.bounds.origin.x.0 + prompt_node.bounds.size.width.0 - 1.0,
        "cursor ({}) must not lag behind scaled prompt right edge ({})",
        cursor_scaled.origin.x.0,
        prompt_node.bounds.origin.x.0 + prompt_node.bounds.size.width.0
    );
    assert!(
        (cursor_scaled.size.height.0 - 25.0).abs() < 0.5,
        "cursor height should match scaled 25pt row height, got {}",
        cursor_scaled.size.height.0
    );
}
