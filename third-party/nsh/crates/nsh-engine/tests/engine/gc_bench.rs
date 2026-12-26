//! Idle collections during an animation: an app holding a few hundred
//! thousand JS objects runs a frame callback every frame while the test
//! plays the display at 60 Hz. A frame the engine has not answered by the
//! next refresh is a missed one.
//!
//! Run with `cargo test --release -p nsh-engine --test engine bench_gc_animation -- --ignored --nocapture`
//! (`NSH_GC_BENCH_ROWS` rows of two objects each, 150000 by default;
//! `NSH_GC_BENCH_SECS` seconds, 20 by default; `NSH_GC_BENCH_VISIBLE` list rows,
//! 40 by default, scrolling by one row a frame; `NSH_GC_BENCH_CYCLES` cyclic
//! objects the app drops a frame, 300 by default, 0 for none;
//! `NSH_GC_BENCH_SCENE` `rows` (default) scrolls from the frame callback,
//! `scroll` from the host's scroll reports through `onScroll`, `list` a
//! recycled `List` from the host; `NSH_GC_BENCH_TRACE` prints each automatic
//! collection; `NSH_GC_BENCH_EXTRA` JS run in the frame callback each frame,
//! such as `Promise.resolve(1).then((v) => v);`; `NSH_GC_BENCH_FRAMES=0` runs
//! no frame callback, so `scroll` gets only the host's scroll reports).

use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use nsh_core::{
    ApproxTextEngine, MountBatch, MountItem, NodeId, ViewKind,
    geometry::{point, px},
};
use nsh_engine::{Bundle, Engine, EngineConfig, MountSink};

/// Batches as they arrive, and the engine's requests for a frame.
struct DisplaySink {
    batches: Sender<Instant>,
    frames: Sender<()>,
    /// The first scroll view the app mounts.
    scroll: std::sync::Arc<std::sync::Mutex<Option<NodeId>>>,
}

impl MountSink for DisplaySink {
    fn submit(&self, batch: MountBatch) {
        let mut scroll = self.scroll.lock().unwrap();
        if scroll.is_none() {
            *scroll = batch.items.iter().find_map(|item| match item {
                MountItem::Create {
                    id,
                    kind: ViewKind::Scroll,
                } => Some(*id),
                _ => None,
            });
        }
        drop(scroll);
        let _ = self.batches.send(Instant::now());
    }

    fn request_frame(&self) {
        let _ = self.frames.send(());
    }
}

/// The scenes: `rows` scrolls an `Each` window from the frame callback,
/// `scroll` scrolls it from the host's scroll reports through `onScroll`,
/// `list` scrolls a recycled `List` from the host.
fn app(
    scene: &str,
    rows: usize,
    visible: usize,
    cycles: usize,
    extra: &str,
    callback: bool,
) -> String {
    let start = if callback {
        "requestAnimationFrame(loop);"
    } else {
        ""
    };
    let row = r#"<View onPress={() => (globalThis.pressed = row().id)} style={{ padding: 8, height: 36, opacity: 0.5 + (frames() % 10) / 20 }}>
          <Text>{`${row().name} · ${row().price} · ${frames()}`}</Text>
        </View>"#;
    let (advance, screen) = match scene {
        "scroll" => (
            "",
            format!(
                r#"<Scroll style={{{{ flex: 1 }}}} onScroll={{(e) => offset.set(Math.floor(e.offset.y / 36))}}>
    <Text>{{`${{frames()}} frames`}}</Text>
    <Each of={{page()}}>
      {{(row) => (
        {row}
      )}}
    </Each>
    <View style={{{{ height: 10000000 }}}} />
  </Scroll>"#
            ),
        ),
        "list" => (
            "",
            format!(
                r#"<List each={{rows}} estimatedItemSize={{36}} style={{{{ flex: 1 }}}}>
    {{(row) => (
      {row}
    )}}
  </List>"#
            ),
        ),
        _ => (
            "offset.set(offset() + 1);",
            format!(
                r#"<Scroll style={{{{ flex: 1 }}}}>
    <Text>{{`${{frames()}} frames`}}</Text>
    <Each of={{page()}}>
      {{(row) => (
        {row}
      )}}
    </Each>
  </Scroll>"#
            ),
        ),
    };
    format!(
        r#"import {{ List, mount, signal, Scroll, Text, View }} from "nsh";

// What the app holds: {rows} rows of two GC objects each.
const rows = [];
for (let i = 0; i < {rows}; i++) {{
  rows.push({{ id: i, name: "row " + i, price: i * 0.5, tags: [i % 7] }});
}}
globalThis.rows = rows;

// A window of {visible} real list rows that scrolls by one row a frame:
// one row unmounts, one mounts and every row's text changes.
const offset = signal(0);
const page = () => {{
  const start = offset() % Math.max(1, rows.length - {visible});
  return rows.slice(start, start + {visible});
}};

const frames = signal(0);
const loop = () => {{
  // {cycles} short-lived cyclic objects a frame, the app's own garbage.
  for (let i = 0; i < {cycles}; i++) {{
    const a = {{ i }};
    const b = {{ a }};
    a.b = b;
  }}
  {extra}
  frames.set(frames() + 1);
  {advance}
  requestAnimationFrame(loop);
}};
{start}
mount(() => (
  {screen}
));
"#
    )
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore]
fn bench_gc_animation() {
    let rows = env("NSH_GC_BENCH_ROWS", 150_000) as usize;
    let secs = env("NSH_GC_BENCH_SECS", 20);
    let visible = env("NSH_GC_BENCH_VISIBLE", 40) as usize;
    let cycles = env("NSH_GC_BENCH_CYCLES", 300) as usize;
    let scene = std::env::var("NSH_GC_BENCH_SCENE").unwrap_or_else(|_| "rows".into());
    let callback = env("NSH_GC_BENCH_FRAMES", 1) != 0;
    assert!(
        callback || scene == "scroll",
        "only `scroll` draws every frame without the frame callback"
    );
    let dir = crate::temporary_root().join(format!("nsh-gc-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(
        &entry,
        app(
            &scene,
            rows,
            visible,
            cycles,
            &std::env::var("NSH_GC_BENCH_EXTRA").unwrap_or_default(),
            callback,
        ),
    )
    .unwrap();
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: Vec::new(),
        ..Default::default()
    })
    .unwrap();
    let (batches_tx, batches) = crossbeam_channel::unbounded();
    let (frames_tx, frames) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(nsh_engine::App::Js(Bundle::source(bundle.code)));
    let scroll = std::sync::Arc::new(std::sync::Mutex::new(None));
    let sink = DisplaySink {
        batches: batches_tx,
        frames: frames_tx,
        scroll: scroll.clone(),
    };
    let engine = Engine::start(config, || ApproxTextEngine, sink).unwrap();
    let monitor = std::sync::Arc::new(nsh_engine::perf::PerfMonitor::new());
    engine.control().set_perf_monitor(Some(monitor.clone()));

    // Wait for the app to build its rows and show them.
    if callback {
        frames
            .recv_timeout(Duration::from_secs(60))
            .expect("the app never asked for a frame");
    } else {
        batches
            .recv_timeout(Duration::from_secs(60))
            .expect("the app never mounted");
    }
    // The monitor takes the collections QuickJS ran while the app built
    // its rows on its first reading, a second after it starts.
    std::thread::sleep(Duration::from_millis(1500));
    let period = Duration::from_secs_f64(1.0 / 60.0);
    let start = Instant::now();
    let end = start + Duration::from_secs(secs);
    let (mut refreshes, mut answered, mut missed) = (0u32, 0u32, 0u32);
    let mut longest = Duration::ZERO;
    let mut gcs = 0u32;
    let mut gc_longest = Duration::ZERO;
    let trace = std::env::var_os("NSH_GC_BENCH_TRACE").is_some();
    // Collections while the app built its rows are not the animation's.
    let mut last_auto = monitor.snapshot().gc.auto;
    let (mut autos, mut auto_longest) = (0u32, Duration::ZERO);
    // The frame sent and not answered yet.
    let mut pending: Option<Instant> = None;
    let mut requested = true;
    let mut next = start;
    let scrolls = scene != "rows";
    let mut y = 0.0f32;
    while next < end {
        // The refresh: a frame answered by now made it, one still pending
        // missed this refresh.
        wait_until(
            next,
            &batches,
            &frames,
            &mut pending,
            &mut requested,
            &mut answered,
            &mut longest,
        );
        refreshes += 1;
        if pending.is_some() {
            missed += 1;
        } else if requested || scrolls {
            requested = false;
            // The host's scroll report for this refresh: one row further.
            if scrolls && let Some(id) = *scroll.lock().unwrap() {
                y += 36.0;
                engine.control().scroll(id, point(px(0.0), px(y)), u32::MAX);
            }
            pending = Some(Instant::now());
            if callback {
                engine.control().frame();
            }
        }
        next += period;
        let snapshot = monitor.snapshot();
        let gc = snapshot.gc;
        if gc.count > 0 {
            gc_longest = gc_longest.max(gc.longest);
        }
        gcs = gcs.max(gc.count);
        // The window drops old collections: an increase is a new one.
        if gc.auto > last_auto {
            autos += gc.auto - last_auto;
            auto_longest = auto_longest.max(gc.auto_longest);
            if trace {
                eprintln!(
                    "automatic collection at {:.2} s (longest {:.1} ms)",
                    start.elapsed().as_secs_f32(),
                    gc.auto_longest.as_secs_f64() * 1e3
                );
            }
        }
        last_auto = gc.auto;
    }
    let elapsed = start.elapsed();
    // Then stop the frames: the collection that waited runs.
    std::thread::sleep(Duration::from_millis(1500));
    let after = monitor.snapshot().gc;
    eprintln!(
        "{scene}: rows {rows}, {visible} list rows, {cycles} cycles a frame ({} objects) over {:.1} s: {refreshes} refreshes, {answered} frames, \
         {missed} missed ({:.1}%), longest frame {:.1} ms; automatic collections during \
         the animation {autos}, longest {:.1} ms; idle collections during the \
         animation (most in 10 s) {gcs}, longest {:.1} ms; 1.5 s after it stopped {} (longest {:.1} ms)",
        rows * 2,
        elapsed.as_secs_f32(),
        missed as f32 / refreshes as f32 * 100.0,
        longest.as_secs_f64() * 1e3,
        auto_longest.as_secs_f64() * 1e3,
        gc_longest.as_secs_f64() * 1e3,
        after.count,
        after.longest.as_secs_f64() * 1e3,
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Takes the batches and frame requests that come until `at`.
fn wait_until(
    at: Instant,
    batches: &Receiver<Instant>,
    frames: &Receiver<()>,
    pending: &mut Option<Instant>,
    requested: &mut bool,
    answered: &mut u32,
    longest: &mut Duration,
) {
    loop {
        let now = Instant::now();
        if now >= at {
            return;
        }
        crossbeam_channel::select! {
            recv(batches) -> batch => {
                if let (Ok(done), Some(sent)) = (batch, pending.take()) {
                    *answered += 1;
                    *longest = (*longest).max(done.duration_since(sent));
                }
            }
            recv(frames) -> _ => *requested = true,
            default(at - now) => return,
        }
    }
}
