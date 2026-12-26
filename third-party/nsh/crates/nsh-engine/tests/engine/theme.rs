//! The embedding app's theme: sent before the start it is in the first
//! frame, sent later it updates what read the theme, and it wins over the
//! app's own theme until cleared. The app's own theme set while it runs
//! (`setTheme`).

use std::{collections::BTreeMap, time::Duration};

use crossbeam_channel::Receiver;
use nsh_base::{Theme, theme};
use nsh_core::{ApproxTextEngine, Color, MountBatch, MountItem, Size, element::Root, prelude::*};
use nsh_engine::{App, ColorScheme, Engine, EngineConfig, Environment};

use crate::ChannelSink;

/// A square of the theme's primary color.
#[component]
fn Swatch() -> impl IntoElement {
    view().size_10().bg(move || theme().primary)
}

/// The primary color of a theme that sets none: `nsh-base`'s default.
fn default_primary() -> Color {
    Color::from(Theme::default().primary.light)
}

fn themed(hex: &str) -> Theme {
    Theme::from_json(&format!(
        r#"{{ "cssVars": {{ "light": {{ "primary": "{hex}" }} }} }}"#
    ))
    .unwrap()
}

fn start(app_theme: Option<Theme>, host_theme: Option<Theme>) -> (Engine, Receiver<MountBatch>) {
    let mut root = Root::new::<Swatch>(|| ());
    if let Some(theme) = app_theme {
        root = root.tokens(theme.into_tokens());
    }
    start_root(root, host_theme.map(Theme::into_tokens))
}

/// Starts the Rust app `root` with the embedding app's tokens `host` sent
/// before the start.
fn start_root(
    root: Root,
    host: Option<nsh_core::element::Tokens>,
) -> (Engine, Receiver<MountBatch>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        app: App::Rust(root),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Environment::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: Vec::new(),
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
    let engine = Engine::start_with(
        config,
        || ApproxTextEngine,
        ChannelSink(tx),
        |control| {
            if host.is_some() {
                control.set_tokens(host);
            }
        },
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty());
    (engine, rx)
}

/// The backgrounds of the batches within a moment.
fn backgrounds(rx: &Receiver<MountBatch>) -> Vec<Color> {
    let mut seen = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
        for item in &batch.items {
            if let MountItem::ViewStyle { style, .. } = item
                && style.background_color.0 & 0xff != 0
            {
                seen.push(style.background_color);
            }
        }
    }
    seen
}

#[test]
fn a_host_theme_sent_before_the_start_is_in_the_first_frame() {
    let (_engine, rx) = start(Some(themed("#0000ff")), Some(themed("#00ff00")));
    let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let colors: Vec<Color> = first
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ViewStyle { style, .. } => Some(style.background_color),
            _ => None,
        })
        .collect();
    assert_eq!(colors, vec![Color(0x00ff00ff)]);
}

#[test]
fn the_host_theme_updates_the_views_and_gives_way_to_the_apps_when_cleared() {
    let (engine, rx) = start(Some(themed("#0000ff")), None);
    assert_eq!(backgrounds(&rx), vec![Color(0x0000ffff)]);
    engine
        .control()
        .set_tokens(Some(themed("#00ff00").into_tokens()));
    assert_eq!(backgrounds(&rx), vec![Color(0x00ff00ff)]);
    engine.control().set_tokens(None);
    assert_eq!(backgrounds(&rx), vec![Color(0x0000ffff)]);
}

#[test]
fn a_tsx_apps_token_classes_follow_the_host_theme() {
    let dir = std::env::temp_dir().join(format!("nsh-theme-tokens-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(
        &entry,
        "import { mount, View } from \"nsh\";\n\
         mount(() => <View class=\"h-10 w-10 bg-primary\" />);\n",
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
    let bytecode = nsh_js::compile_bytecode(&bundle.code, false).unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        // SAFETY: compiled just now by this runtime.
        app: App::Js(unsafe { nsh_engine::Bundle::bytecode(bytecode) }),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Environment::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: vec![nsh_base::registry()],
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
    let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    crate::wait_until(|| !rx.is_empty());
    assert_eq!(backgrounds(&rx), vec![default_primary()]);
    engine
        .control()
        .set_tokens(Some(themed("#00ff00").into_tokens()));
    assert_eq!(backgrounds(&rx), vec![Color(0x00ff00ff)]);
    engine.control().set_tokens(None);
    assert_eq!(backgrounds(&rx), vec![default_primary()]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The backgrounds the views draw within a moment, by node id.
fn backgrounds_by_id(rx: &Receiver<MountBatch>) -> BTreeMap<u32, Color> {
    let mut seen = BTreeMap::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item
                && style.background_color.0 & 0xff != 0
            {
                seen.insert(*id, style.background_color);
            }
        }
    }
    seen
}

/// The SDKs' theme overrides (`nsh_base::theme_overrides`): what the host
/// sets wins over the app's own theme (`nsh.json`), light and dark, and
/// what it leaves out stays the app's.
#[test]
fn a_hosts_theme_overrides_win_over_the_apps_tokens_they_set_and_keep_the_rest() {
    let dir = std::env::temp_dir().join(format!("nsh-theme-overrides-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("nsh.json"),
        r##"{ "theme": { "cssVars": { "light": { "primary": "#0000ff", "background": "#ffff00" } } } }"##,
    )
    .unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(
        &entry,
        "import { mount, View } from \"nsh\";\n\
         mount(() => (\n\
           <View>\n\
             <View class=\"h-10 w-10 bg-primary\" />\n\
             <View class=\"h-10 w-10 bg-background\" />\n\
           </View>\n\
         ));\n",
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
    let bytecode = nsh_js::compile_bytecode(&bundle.code, false).unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        // SAFETY: compiled just now by this runtime.
        app: App::Js(unsafe { nsh_engine::Bundle::bytecode(bytecode) }),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Environment::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: vec![nsh_base::registry()],
        runtime: None,
        support_dir: None,
        storage: None,
        clock: Default::default(),
        context: Default::default(),
        pinned: Default::default(),
        clipboard: None,
        host: Default::default(),
        picker: None,
        audio: None,
        cache: Default::default(),
        windows: None,
        login_item: None,
        data_dir: None,
    };
    // A brand's primary, light and dark, set before the app runs.
    let overrides = nsh_base::theme_overrides(
        r##"{ "cssVars": { "light": { "primary": "#e11d48" }, "dark": { "primary": "#fb7185" } } }"##,
    )
    .unwrap();
    let engine = Engine::start_with(
        config,
        || ApproxTextEngine,
        ChannelSink(tx),
        |control| control.set_tokens(Some(overrides)),
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty());
    let colors = |seen: BTreeMap<u32, Color>| seen.into_values().collect::<Vec<_>>();
    // The host's primary; the app's own background stays.
    assert_eq!(
        colors(backgrounds_by_id(&rx)),
        vec![Color(0xe11d48ff), Color(0xffff00ff)]
    );
    // Dark: the override's dark value.
    engine.control().set_environment(Environment {
        color_scheme: ColorScheme::Dark,
        ..Environment::default()
    });
    assert!(colors(backgrounds_by_id(&rx)).contains(&Color(0xfb7185ff)));
    // Changed live, then cleared: the app's own again.
    engine.control().set_tokens(Some(
        nsh_base::theme_overrides(r##"{ "cssVars": { "theme": { "primary": "#00ff00" } } }"##)
            .unwrap(),
    ));
    assert_eq!(colors(backgrounds_by_id(&rx)), vec![Color(0x00ff00ff)]);
    engine.control().set_tokens(None);
    assert!(colors(backgrounds_by_id(&rx)).contains(&Color(0x0000ffff)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Squares of the theme's `ring` and `accent`, in that order.
#[component]
fn DerivedSwatches() -> impl IntoElement {
    view()
        .child(view().size_10().bg(move || theme().ring))
        .child(view().size_10().bg(move || theme().accent))
}

/// The host's overrides go over the app's theme as written (#4234): the
/// app's `ring: var(--primary)` follows the host's `primary`, and the
/// host's `accent: var(--brand)` is the app's `brand`, in the first frame
/// and as the overrides change.
#[test]
fn a_hosts_theme_overrides_reach_what_the_apps_theme_derives_from_them() {
    let app = Theme::from_json(
        r##"{ "cssVars": { "light": {
            "primary": "#0000ff", "ring": "var(--primary)", "brand": "#00ff00"
        } } }"##,
    )
    .unwrap();
    let app_accent = Color::from(app.accent.light);
    let overrides = nsh_base::theme_overrides(
        r##"{ "cssVars": { "light": { "primary": "#ff0000", "accent": "var(--brand)" } } }"##,
    )
    .unwrap();
    let root = Root::new::<DerivedSwatches>(|| ()).tokens(app.into_tokens());
    let (engine, rx) = start_root(root, Some(overrides));
    let colors = |seen: BTreeMap<u32, Color>| seen.into_values().collect::<Vec<_>>();
    assert_eq!(
        colors(backgrounds_by_id(&rx)),
        vec![Color(0xff0000ff), Color(0x00ff00ff)]
    );
    // Changed live: `ring` follows the new primary, `accent` is the app's.
    engine.control().set_tokens(Some(
        nsh_base::theme_overrides(r##"{ "cssVars": { "light": { "primary": "#00ffff" } } }"##)
            .unwrap(),
    ));
    assert_eq!(
        colors(backgrounds_by_id(&rx)),
        vec![Color(0x00ffffff), app_accent]
    );
    // Cleared: the app's own derivation again.
    engine.control().set_tokens(None);
    assert!(colors(backgrounds_by_id(&rx)).contains(&Color(0x0000ffff)));
}

/// The texts of a batch.
fn texts(batch: &MountBatch) -> Vec<String> {
    batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Text { text, .. } => Some(text.text.clone()),
            _ => None,
        })
        .collect()
}

/// The last text the batches within a moment show.
fn last_text(rx: &Receiver<MountBatch>) -> Option<String> {
    let mut last = None;
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
        if let Some(text) = texts(&batch).pop() {
            last = Some(text);
        }
    }
    last
}

/// A TSX app whose theme (`nsh.json`) adds a token, `brand`, which it reads
/// once as its entry evaluates and again where it renders, started with
/// the embedding app's tokens `host` sent before the start.
fn start_branded(
    name: &str,
    host: Option<nsh_core::element::Tokens>,
) -> (Engine, Receiver<MountBatch>) {
    let dir = crate::temporary_root().join(format!("nsh-theme-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("nsh.json"),
        r##"{ "theme": { "cssVars": { "light": { "brand": "#123456" } } } }"##,
    )
    .unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(
        &entry,
        "import { mount, Text, token } from \"nsh\";\n\
         const atStart = token(\"brand\");\n\
         mount(() => <Text>{`${atStart} ${token(\"brand\")}`}</Text>);\n",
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
    let _ = std::fs::remove_dir_all(&dir);
    let bytecode = nsh_js::compile_bytecode(&bundle.code, false).unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        // SAFETY: compiled just now by this runtime.
        app: App::Js(unsafe { nsh_engine::Bundle::bytecode(bytecode) }),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Environment::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: vec![nsh_base::registry()],
        runtime: None,
        support_dir: None,
        storage: None,
        clock: Default::default(),
        context: Default::default(),
        pinned: Default::default(),
        clipboard: None,
        host: Default::default(),
        picker: None,
        audio: None,
        cache: Default::default(),
        windows: None,
        login_item: None,
        data_dir: None,
    };
    let engine = Engine::start_with(
        config,
        || ApproxTextEngine,
        ChannelSink(tx),
        |control| {
            if host.is_some() {
                control.set_tokens(host);
            }
        },
    )
    .unwrap();
    (engine, rx)
}

/// The app's theme reaches the core after the turn of the first render;
/// `token()` has it from the entry's first statement on, so the first
/// render (and what the entry reads once) shows it, in a single pass.
#[test]
fn the_apps_theme_tokens_are_read_in_the_first_render() {
    let (_engine, rx) = start_branded("first-render", None);
    let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(texts(&first), vec!["#123456ff #123456ff".to_owned()]);
}

/// The embedding app's tokens sent before the start win in the first
/// render too; changed later, what read them reactively follows.
#[test]
fn the_host_tokens_win_in_the_first_render_and_reads_follow_their_changes() {
    let overrides = |hex: &str| {
        nsh_base::theme_overrides(&format!(
            r#"{{ "cssVars": {{ "light": {{ "brand": "{hex}" }} }} }}"#
        ))
        .unwrap()
    };
    let (engine, rx) = start_branded("host-first-render", Some(overrides("#abcdef")));
    let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(texts(&first), vec!["#abcdefff #abcdefff".to_owned()]);
    engine.control().set_tokens(Some(overrides("#00ff00")));
    assert_eq!(last_text(&rx).as_deref(), Some("#abcdefff #00ff00ff"));
    engine.control().set_tokens(None);
    assert_eq!(last_text(&rx).as_deref(), Some("#abcdefff #123456ff"));
}

/// A TSX app that sets its theme while it runs: a step every 100 ms, each
/// showing what `token("brand")` reads right after it, and a view drawn
/// with `bg-brand`.
const SET_THEME: &str = r##"import { effect, mount, setColorScheme, setTheme, signal, Text, token, View } from "nsh";

const status = signal("start");
let runs = 0;
const steps = [
  () => {
    setTheme({ cssVars: { light: { brand: "#00ff00" }, dark: { brand: "#003300" } } });
    return `set ${token("brand")}`;
  },
  () => {
    setColorScheme("dark");
    return `dark ${token("brand")}`;
  },
  () => {
    setColorScheme("light");
    try {
      setTheme({ cssVars: { light: { brand: "#0000ff" }, dark: { brand: "#zz" } } });
      return "taken";
    } catch (e) {
      return `${e.name}: ${e.message}; kept ${token("brand")}`;
    }
  },
  () => {
    setTheme(null);
    return `back ${token("brand")}`;
  },
  () => `runs ${runs}`,
];
steps.forEach((step, i) => setTimeout(() => status.set(step()), 100 * (i + 1)));

function App() {
  effect(() => {
    token("brand");
    runs += 1;
  });
  return (
    <View>
      <View class="h-4 bg-brand" />
      <Text>{status()}</Text>
    </View>
  );
}

mount(() => <App />);
"##;

/// `setTheme` replaces the app's theme while it runs: `token()` reads it in
/// the same turn and the classes naming its tokens follow, in each
/// appearance; a theme with a value NSH cannot read throws a `TypeError`
/// naming it and changes nothing; `null` gives back `nsh.json`'s. Each
/// change runs what read a token once.
#[test]
fn set_theme_replaces_the_apps_theme_while_it_runs() {
    let config = r##"{ "theme": { "cssVars": { "light": { "brand": "#123456" }, "dark": { "brand": "#654321" } } } }"##;
    let (_engine, rx) =
        crate::components::start_with(SET_THEME, Environment::default(), None, Some(config));
    let batches = crate::components::until(&rx, |b| crate::components::shows(b, "runs 5"));
    let texts: Vec<&str> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::Text { text, .. } => Some(&*text.text),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        [
            "start",
            "set #00ff00ff",
            "dark #003300ff",
            "TypeError: setTheme: `brand`: #zz is no color in the dark appearance; kept #00ff00ff",
            "back #123456ff",
            "runs 5",
        ]
    );
    let mut backgrounds: Vec<Color> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::ViewStyle { style, .. } if style.background_color.0 & 0xff != 0 => {
                Some(style.background_color)
            }
            _ => None,
        })
        .collect();
    backgrounds.dedup();
    assert_eq!(
        backgrounds,
        [
            Color(0x123456ff),
            Color(0x00ff00ff),
            Color(0x003300ff),
            Color(0x00ff00ff),
            Color(0x123456ff),
        ]
    );
}

#[test]
fn set_theme_refuses_malformed_themes_without_changing_tokens_or_views() {
    let source = r##"import { mount, setTheme, signal, Text, token, View } from "nsh";
const status = signal("start");
setTimeout(() => {
  const invalid = [
    { cssVars: null },
    { cssVars: [] },
    { cssVars: true },
    { cssVars: 12 },
    { cssVars: "light" },
    { cssVars: { light: { brand: "rgb(255 0 0" } } },
    { cssVars: { light: { brand: "oklch(0.7 0.1" } } },
    { cssVars: { light: { brand: "var(--nothing" } } },
    { cssVars: { light: { brand: "#zz" }, dark: { brand: "12px" } } },
    { cssVars: { light: { brand: "rgb(255 0 0)garbage" } } },
    { cssVars: { light: { brand: "rgb(255 0 0)inset-x" } } },
    { cssVars: { light: { brand: "color-mix(in srgb, rgb(255 0 0) 50%, blue)garbage" } } },
    { cssVars: { light: { brand: "var(--primary)garbage" } } },
    { cssVars: { theme: { "radius-card": "calc(var(--missing) + 4px)" } } },
    { cssVars: { theme: { "radius-card": "calc(100% - 4px)" } } },
    { cssVars: { theme: { "radius-card": "calc(10px / 0)" } } },
    { cssVars: { light: { brand: "rgb(255 0 0))" } } },
    { cssVars: { theme: { "radius-card": "calc(var(--radius) + 4px))" } } },
  ];
  const results = invalid.map(theme => {
    setTheme({ cssVars: { light: { brand: "#00ff00" } } });
    try { setTheme(theme); return "taken"; }
    catch (error) { return `${error.name} kept ${token("brand")}`; }
  });
  status.set(results.join("; "));
}, 100);
mount(() => <View><View class="h-4 bg-brand" /><Text>{status()}</Text></View>);
"##;
    let config = r##"{ "theme": { "cssVars": { "light": { "brand": "#123456" } } } }"##;
    let (_engine, rx) =
        crate::components::start_with(source, Environment::default(), None, Some(config));
    let expected = ["TypeError kept #00ff00ff"; 18].join("; ");
    let batches = crate::components::until(&rx, |b| crate::components::shows(b, &expected));
    let texts: Vec<&str> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::Text { text, .. } => Some(&*text.text),
            _ => None,
        })
        .collect();
    assert_eq!(texts.last().copied(), Some(expected.as_str()));
    let themed = batches
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|item| match item {
            MountItem::ViewStyle { id, style } if style.background_color == Color(0x123456ff) => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the built theme paints the themed view before the timer runs");
    let mut backgrounds: Vec<Color> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            // Keep transparent changes too: dropping the token must not
            // leave the preceding opaque color as the last value seen.
            MountItem::ViewStyle { id, style } if *id == themed => Some(style.background_color),
            _ => None,
        })
        .collect();
    backgrounds.dedup();
    assert_eq!(backgrounds, [Color(0x123456ff), Color(0x00ff00ff)]);
}

#[test]
fn set_theme_resolves_number_var_and_calc_tokens() {
    let source = r##"import { mount, setTheme, signal, Text, token, View } from "nsh";
const status = signal("start");
setTimeout(() => {
  setTheme({
    cssVars: {
      theme: {
        radius: "0.5rem",
        "radius-card": "var(--radius)",
        "radius-popover": "calc(var(--radius) + 4px)",
      },
    },
  });
  status.set(`numbers ${token("radius")} ${token("radius-card")} ${token("radius-popover")}`);
}, 100);
mount(() => (
  <View>
    <View class="h-4 w-4 rounded-(--radius-popover)" />
    <Text>{status()}</Text>
  </View>
));
"##;
    let config = r##"{ "theme": { "cssVars": { "theme": { "radius-popover": "4px" } } } }"##;
    let (_engine, rx) =
        crate::components::start_with(source, Environment::default(), None, Some(config));
    let batches = crate::components::until(&rx, |b| crate::components::shows(b, "numbers 8 8 12"));
    let texts: Vec<&str> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::Text { text, .. } => Some(&*text.text),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["start", "numbers 8 8 12"]);
    let mut radii: Vec<f32> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::ViewStyle { style, .. } if style.border_radius.0 > 0.0 => {
                Some(style.border_radius.0)
            }
            _ => None,
        })
        .collect();
    radii.dedup();
    assert_eq!(radii, [4.0, 12.0]);
}

#[test]
fn arbitrary_calc_classes_follow_runtime_theme_overrides_and_set_theme() {
    let source = r##"import { mount, setTheme, signal, Text, View } from "nsh";
const status = signal("start");
setTimeout(() => {
  setTheme({
    cssVars: {
      theme: {
        "radius-ui": "15px",
      },
    },
  });
  status.set("updated");
}, 100);
mount(() => (
  <View>
    <View class="h-4 w-4 rounded-[calc(var(--radius-ui)*0.8)]" />
    <Text>{status()}</Text>
  </View>
));
"##;
    let config = r##"{ "theme": { "cssVars": { "theme": { "radius-ui": "10px" } } } }"##;
    let (engine, rx) =
        crate::components::start_with(source, Environment::default(), None, Some(config));
    let batches = crate::components::until(&rx, |b| crate::components::shows(b, "updated"));
    let mut radii: Vec<f32> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::ViewStyle { style, .. } if style.border_radius.0 > 0.0 => {
                Some(style.border_radius.0)
            }
            _ => None,
        })
        .collect();
    radii.dedup();
    assert_eq!(radii, [8.0, 12.0]);

    // Host theme overrides also re-evaluate `calc(var(--radius-ui)*0.8)`.
    engine.control().set_tokens(Some(
        nsh_base::theme_overrides(r##"{ "cssVars": { "theme": { "radius-ui": "20px" } } }"##)
            .unwrap(),
    ));
    let mut host_radii = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
        for item in &batch.items {
            if let MountItem::ViewStyle { style, .. } = item
                && style.border_radius.0 > 0.0
            {
                host_radii.push(style.border_radius.0);
            }
        }
    }
    host_radii.dedup();
    assert_eq!(host_radii, [16.0]);

    // Clearing host overrides returns to the active `setTheme` value (15px * 0.8 = 12px).
    engine.control().set_tokens(None);
    let mut restored_radii = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
        for item in &batch.items {
            if let MountItem::ViewStyle { style, .. } = item
                && style.border_radius.0 > 0.0
            {
                restored_radii.push(style.border_radius.0);
            }
        }
    }
    restored_radii.dedup();
    assert_eq!(restored_radii, [12.0]);
}

/// The batches within a moment.
fn settled(rx: &Receiver<MountBatch>) -> Vec<MountBatch> {
    std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(300)).ok()).collect()
}

/// The radii the batches give views, each change once.
fn radii(batches: &[MountBatch]) -> Vec<f32> {
    let mut radii: Vec<f32> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::ViewStyle { style, .. } if style.border_radius.0 > 0.0 => {
                Some(style.border_radius.0)
            }
            _ => None,
        })
        .collect();
    radii.dedup();
    radii
}

/// The host's overrides reach the numbers the app's theme derives from
/// them too: the app's `radius-sm: calc(var(--radius) - 4px)` follows the
/// host's `radius`, in the first frame, after the app's `setTheme`, as the
/// overrides change and back to the app's own when they are cleared.
#[test]
fn a_hosts_theme_overrides_reach_the_numbers_the_apps_theme_derives_from_them() {
    let source = r##"import { mount, setTheme, signal, Text, token, View } from "nsh";
const status = signal(`start ${token("radius-sm")}`);
setTimeout(() => {
  setTheme({
    cssVars: { theme: { radius: "12px", "radius-sm": "calc(var(--radius) - 2px)" } },
  });
  status.set(`updated ${token("radius-sm")}`);
}, 100);
mount(() => (
  <View>
    <View class="h-4 w-4 rounded-(--radius-sm)" />
    <Text>{status()}</Text>
  </View>
));
"##;
    let config = r##"{ "theme": { "cssVars": { "theme": {
        "radius": "10px", "radius-sm": "calc(var(--radius) - 4px)"
    } } } }"##;
    let overrides = |radius: u32| {
        nsh_base::theme_overrides(&format!(
            r#"{{ "cssVars": {{ "theme": {{ "radius": "{radius}px" }} }} }}"#
        ))
        .unwrap()
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start_with(
        crate::components::app_config(source, Environment::default(), None, Some(config)),
        || ApproxTextEngine,
        ChannelSink(tx),
        |control| control.set_tokens(Some(overrides(6))),
    )
    .unwrap();
    let batches = crate::components::until(&rx, |b| crate::components::shows(b, "updated 4"));
    let shown: Vec<String> = batches.iter().flat_map(texts).collect();
    assert_eq!(shown.first().map(String::as_str), Some("start 2"));
    assert_eq!(shown.last().map(String::as_str), Some("updated 4"));
    // 6 - 4 in the first frame, 6 - 2 after `setTheme`.
    assert_eq!(radii(&batches), [2.0, 4.0]);

    // Changed live: 8 - 2.
    engine.control().set_tokens(Some(overrides(8)));
    let batches = settled(&rx);
    assert_eq!(radii(&batches), [6.0]);
    // Cleared: the app's own, 12 - 2.
    engine.control().set_tokens(None);
    let batches = settled(&rx);
    assert_eq!(radii(&batches), [10.0]);
}
