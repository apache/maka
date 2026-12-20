//! An embedding app's UI scale (`Environment::ui_scale`, the platforms'
//! `set_ui_scale`): the app lays out and reads its window, pixel ratio and
//! events in its own points while the platform gets its own, and a change
//! lays the views out again where they are.

use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, Bounds, EventKind, EventPayload, MountBatch, MountItem, MouseEvent, NodeId,
    Points, Size, geometry::px, keymap::Modifiers,
};
use nsh_engine::{Bundle, Engine, EngineConfig, Environment};

use crate::ChannelSink;

const APP: &str = r#"import { mount, pixelRatio, signal, Text, View, windowSize } from "nsh";

function App() {
  const moved = signal("none");
  return (
    <View>
      <View
        testID="box"
        style={{ width: 100, height: 40, marginLeft: 10, borderWidth: 1, fontSize: 14 }}
        onMouseMove={(e) => moved.set(`${e.position.x},${e.position.y} ${e.pagePosition.x},${e.pagePosition.y}`)}
      />
      <Text style={{ fontSize: 14 }}>
        {`log ${windowSize().width}x${windowSize().height} @${pixelRatio()} moved ${moved()}`}
      </Text>
    </View>
  );
}

mount(App);
"#;

fn start(name: &str, environment: Environment) -> (Engine, Receiver<MountBatch>) {
    start_source(name, APP, environment, false)
}

fn start_source(
    name: &str,
    source: &str,
    environment: Environment,
    with_base: bool,
) -> (Engine, Receiver<MountBatch>) {
    let dir = std::env::temp_dir().join(format!("nsh-ui-scale-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("App.tsx"), source).unwrap();
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: dir.join("App.tsx"),
        minify: false,
        ui_sets: vec![nsh_base::registry().into()],
        split: false,
        ..Default::default()
    })
    .unwrap();
    let bytecode = if with_base {
        nsh_js::compile_bytecode_with(&bundle.code, false, &[nsh_base::registry().into()]).unwrap()
    } else {
        nsh_js::compile_bytecode(&bundle.code, false).unwrap()
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        // SAFETY: compiled just now by this runtime.
        app: nsh_engine::App::Js(unsafe { Bundle::bytecode(bytecode) }),
        viewport: Size::new(px(400.0), px(800.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment,
        header_heights: (Points(44.0), Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: if with_base {
            vec![nsh_base::registry()]
        } else {
            Vec::new()
        },
        runtime: None,
        support_dir: None,
        cache: nsh_engine::CacheOptions::off(),
        storage: None,
        clock: Default::default(),
        context: Default::default(),
        pinned: Default::default(),
        clipboard: None,
        host: Default::default(),
        picker: None,
        audio: None,
        windows: None,
        login_item: None,
        data_dir: None,
    };
    (
        Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap(),
        rx,
    )
}

/// What the batches tell until the log text satisfies `done`: the log, the
/// last frame of view `box` and its id, the last font size of the log.
#[derive(Default)]
struct Seen {
    log: String,
    frame: Option<Bounds<Points>>,
    font: Option<f32>,
    box_id: Option<NodeId>,
}

fn until(rx: &Receiver<MountBatch>, seen: &mut Seen, done: impl Fn(&Seen) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Ok(batch) = rx.recv_deadline(deadline) {
        for item in &batch.items {
            match item {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("box") => {
                    seen.box_id = Some(*id);
                }
                MountItem::Frame { id, frame } if Some(*id) == seen.box_id => {
                    seen.frame = Some(*frame);
                }
                MountItem::Text { text, .. } if text.text.starts_with("log ") => {
                    seen.log = text.text.clone();
                    seen.font = Some(text.spans[0].style.font_size.0);
                }
                _ => {}
            }
        }
        if done(seen) {
            return;
        }
    }
    panic!("never done: {:?}", seen.log);
}

fn environment(ui_scale: f32) -> Environment {
    Environment {
        window: Size::new(px(400.0), px(800.0)),
        pixel_ratio: 2.0,
        ui_scale,
        ..Environment::default()
    }
}

#[test]
fn the_app_lays_out_and_reads_in_its_own_points() {
    let (engine, rx) = start("start", environment(1.25));
    let mut seen = Seen::default();
    until(&rx, &mut seen, |s| {
        s.log.starts_with("log ") && s.frame.is_some()
    });
    // The window is the platform's divided by the scale, a point of the
    // app's 2.5 pixels.
    assert!(
        seen.log.starts_with("log 320x640 @2.5 moved none"),
        "{}",
        seen.log
    );
    let frame = seen.frame.unwrap();
    assert_eq!((frame.origin.x, frame.size.width), (px(12.5), px(125.0)));
    assert_eq!(frame.size.height, px(50.0));
    assert_eq!(seen.font, Some(17.5));

    // The platform reports the mouse in its points; the app reads its own.
    let box_id = seen.box_id.unwrap();
    engine.control().dispatch_event(
        box_id,
        EventKind::MouseMove,
        EventPayload::Mouse(MouseEvent::new(
            nsh_core::geometry::point(px(25.0), px(12.5)),
            nsh_core::geometry::point(px(37.5), px(12.5)),
            Modifiers::default(),
            None,
        )),
    );
    until(&rx, &mut seen, |s| s.log.contains("moved 20,10 30,10"));
}

#[test]
fn a_new_scale_lays_the_app_out_again() {
    let (engine, rx) = start("change", environment(1.0));
    let mut seen = Seen::default();
    until(&rx, &mut seen, |s| {
        s.log.starts_with("log 400x800 @2 ") && s.frame.is_some()
    });
    assert_eq!(seen.frame.unwrap().size.width, px(100.0));
    assert_eq!(seen.font, Some(14.0));

    engine.control().set_environment(environment(0.8));
    until(&rx, &mut seen, |s| s.log.starts_with("log 500x1000 @1.6"));
    assert_eq!(seen.frame.unwrap().size.width, px(80.0));
    assert_eq!(seen.font, Some(14.0 * 0.8));

    // A scale out of range is held to it; one that is not a number is 1.
    engine.control().set_environment(environment(10.0));
    until(&rx, &mut seen, |s| s.log.starts_with("log 133."));
    assert_eq!(seen.frame.unwrap().size.width, px(300.0));
    engine.control().set_environment(environment(f32::NAN));
    until(&rx, &mut seen, |s| s.log.starts_with("log 400x800 @2 "));
    assert_eq!(seen.frame.unwrap().size.width, px(100.0));
}

const SCREEN_INSETS_APP: &str = r#"import { mount, safeAreaInsets, Text, View } from "nsh";
import { NavPage, NavStack, createNavStack } from "nsh/base";

const nav = createNavStack([{ name: "home" }]);

function Body() {
  const insets = safeAreaInsets();
  return (
    <View style={{ paddingTop: "env(safe-area-inset-top)" }}>
      <View testID="envchild" style={{ width: 20, height: 10 }} />
      <Text>{`insets ${insets().top},${insets().right},${insets().bottom},${insets().left}`}</Text>
    </View>
  );
}

mount(() => (
  <View style={{ flex: 1 }}>
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) => (
        <NavPage title={route.name}>
          <Body />
        </NavPage>
      )}
    </NavStack>
  </View>
));
"#;

#[derive(Default)]
struct InsetsSeen {
    screen_id: Option<NodeId>,
    child_id: Option<NodeId>,
    child_y: Option<Points>,
    log: String,
}

fn until_insets(
    rx: &Receiver<MountBatch>,
    seen: &mut InsetsSeen,
    done: impl Fn(&InsetsSeen) -> bool,
) {
    use nsh_core::ViewKind;

    let deadline = Instant::now() + Duration::from_secs(5);
    while let Ok(batch) = rx.recv_deadline(deadline) {
        for item in &batch.items {
            match item {
                MountItem::Create {
                    id,
                    kind: ViewKind::Screen,
                } => seen.screen_id = Some(*id),
                MountItem::ViewProps { id, props }
                    if props.test_id.as_deref() == Some("envchild") =>
                {
                    seen.child_id = Some(*id);
                }
                MountItem::Frame { id, frame } if Some(*id) == seen.child_id => {
                    seen.child_y = Some(frame.origin.y);
                }
                MountItem::Text { text, .. } if text.text.starts_with("insets ") => {
                    seen.log = text.text.clone();
                }
                _ => {}
            }
        }
        if done(seen) {
            return;
        }
    }
    panic!(
        "timed out: screen={:?} child_y={:?} log={:?}",
        seen.screen_id, seen.child_y, seen.log
    );
}

#[test]
fn screen_insets_follow_ui_scale() {
    use nsh_core::{EdgeInsets, navigation::insets_payload};

    let (engine, rx) = start_source("insets", SCREEN_INSETS_APP, environment(2.0), true);
    let mut seen = InsetsSeen::default();
    until_insets(&rx, &mut seen, |s| {
        s.screen_id.is_some() && s.child_y.is_some() && s.log.starts_with("insets ")
    });
    let sid = seen.screen_id.unwrap();

    // Platform reports safe-area insets in platform points (44, 8, 34, 4).
    // At ui_scale = 2.0, the app reads half (22, 4, 17, 2) and env(safe-area-inset-top)
    // draws at 44 platform points (not double-scaled 88).
    engine.control().dispatch_event(
        sid,
        EventKind::Insets,
        insets_payload(EdgeInsets {
            top: px(44.0),
            right: px(8.0),
            bottom: px(34.0),
            left: px(4.0),
        }),
    );
    until_insets(&rx, &mut seen, |s| {
        s.log == "insets 22,4,17,2" && s.child_y == Some(px(44.0))
    });

    // Changing ui_scale dynamically re-scales the screen's reported insets
    // for both JS `safeAreaInsets()` and core `env(safe-area-inset-*)`.
    engine.control().set_environment(environment(0.5));
    until_insets(&rx, &mut seen, |s| {
        s.log == "insets 88,16,68,8" && s.child_y == Some(px(44.0))
    });

    // Returning to 1.0 restores the exact platform-point insets with no drift.
    engine.control().set_environment(environment(1.0));
    until_insets(&rx, &mut seen, |s| {
        s.log == "insets 44,8,34,4" && s.child_y == Some(px(44.0))
    });
}
