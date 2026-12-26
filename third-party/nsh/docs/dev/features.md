# Cargo features of the runtimes

The large optional parts of a native runtime are Cargo features of the platform crates (`nsh-platform-linux`,
`-macos`, `-windows`, `-ios`, `-android`, `-gpui`, `-web`) and the app runners (`nsh-*-app`). `websocket` and `updater` are also features of `nsh-core`, `nsh-engine` and `nsh-platform-tui`. All are on by default, and `dev` turns all on. `nsh-platform-gpui`'s `dev` is the exception: it connects to a dev server and leaves the parts as they are, so an embedding app's development build has its release's parts. On `nsh-platform-web`, `browser` (the default) and `base-full` turn the optional `nsh-base` parts and `shader` on for TSX runtimes, while `rust-parts` leaves them off so a Rust web app compiles only what its crates, its code (`rust_web_features`), or `nsh.json` `"features"` ask for.

| Feature | What it links | Off |
| --- | --- | --- |
| `shader` | naga, wgpu | Shader views and GPU views draw nothing, shader transitions end at once ([shaders.md](shaders.md), [gpu-views.md](gpu-views.md)); a warning naming the feature is logged once |
| `editor` | `Editor`, `DiffView`, ropey, imara-diff, regex-cursor | Importing them fails |
| `rich-editor` | `RichEditor` and its classes | Importing them fails |
| `plot` | `nsh/base/plot` | Importing it fails |
| `term` | `Terminal`, vte | Importing it fails |
| `highlight` | syntect and its syntaxes | Code shows plain; a warning naming the feature is logged once |
| `math` | RaTeX, the KaTeX fonts | A formula shows as its TeX (a warning naming the feature is logged once), or as the app's `renderMath` |
| `zlib` | the JS module `zlib` (implies `js`) | Importing it fails |
| `crypto` | the JS module `crypto`, Web Crypto's globals (implies `js`) | Importing it fails |
| `websocket` | the native WebSocket client and the global `WebSocket`: tokio-tungstenite, rustls, the platform verifier (the system trust store) | `connect` of `websocket` rejects with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` |
| `updater` | `nsh/updater`'s checks, downloads and installs (nsh-updater) | On native platforms `checkForUpdate` and `checkForPackage` reject with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`, naming the feature, when the app ships an `"updater"` configuration, and find none without one (as with the feature); downloads and installs reject |
| `svg` | resvg, usvg, tiny-skia (SVG images) | `asset!`/`assets!` of an SVG file fails the build naming the feature; an SVG loaded at run time (URL, bytes) shows nothing and its load fails naming the feature |
| `net` | ureq and rustls: `fetch` and remote images (Linux, Windows, TUI, GPUI; macOS, iOS and Android use the system's HTTP) | `fetch` rejects; `<Image>` shows files, assets and inline data only |
| `sound` | GStreamer (Linux only: `nsh-platform-linux`, `nsh-linux-app`; the other platforms play sounds with the system's audio) | `Sound.load` rejects with `not-supported`, naming the feature; `AudioPlayer` and `Video` play as before, through GTK |
| `webview` | WebKitGTK (Linux), WebView2 (Windows) | A web view fails at once, as on a platform that shows none |
| `webp` | image-webp, the decoder of WebP images (Linux and Windows only: `nsh-platform-linux`, `nsh-linux-app`, `nsh-platform-windows`, `nsh-windows-app`; about 350 kB, saved whole only with `svg` off too, since resvg decodes the WebP images an SVG embeds with the same crate: on Linux about 270 kB with `svg` on) | Only the system reads a WebP, GDK on Linux and WIC on Windows: where it has a codec for it (webp-pixbuf-loader on Linux) an image shows and an animation shows its first frame; elsewhere its load fails naming the feature |
| `media` | Media Foundation and XAudio2 (Windows only: `nsh-platform-windows`, `nsh-windows-app`) | A `Video` shows nothing and a warning naming the feature is logged once; `Sound.load` and `AudioPlayer` fail with `not-supported`, naming the feature |

An app turns them off with `default-features = false` on the platform crate and names what it keeps. A direct dependency
on `nsh-base` must also say `default-features = false`, or Cargo turns its defaults back on.

A project building its own executable with Cargo (an embedder, or its own `main` on `nsh_*_app`) chooses them itself.
The prebuilt runners have everything. `nsh package` (Linux, macOS, Windows, Android, iOS) builds
the release runner with only the features its bundle can reach (`crates/nsh-cli/src/native_features.rs`, on the gates
of `linked_gates`), and prints why each is kept or left out. A TSX app gets this too when it packages for this machine's
OS (iOS from macOS), or for Android, with `cargo` installed (Android's `libnsh.so` cross-compiles with the NDK): its runner builds in `.nsh/rust` from nsh's crates (the CLI's checkout, else crates.io at
the CLI's version), so the first package compiles nsh's crates once (`package.rs` `trimmed_runner`). It ships the
prebuilt runner instead, as before, when there is no `cargo`, `NSH_RUNTIME` is set, the package is for another OS (no
cross toolchain needed), or the runner does not build (missing system libraries or Rust target, crates.io out of
reach): the build is tried before packaging, and a failure only warns.

What is kept:

- `shader`, `editor`, `rich-editor`, `plot`, `term`, `emoji-picker`: kept when a reachable import links their part;
  `highlight` and `math` also by `TextView` (Markdown shows code and formulas); `shader` also when the app's Rust
  code (its own UI sets' components included) spells a shader or GPU view (`Shader`, `shader`, `gpu_view`,
  `screen_transition`), since the bundle never names one a set's component mounts. Importing one of the app's UI sets
  alone does not keep it, as it does on the web, where that code is not read;
- `zlib`, `crypto`, `websocket`, `updater`: kept when the bundle imports their module;
- `webview`: kept when the app may make a `WebView` (the bundle spells its tag, `webview`, or the app's Rust code
  spells `WebView` or `web_view`);
- `sound` (Linux's GStreamer): kept when the bundle imports `Sound` from `nsh`, or the app's Rust code names
  `load_sound`; GTK plays `AudioPlayer` and `Video` without it;
- `media` (Windows' Media Foundation and XAudio2): kept when the bundle imports `Sound`, `AudioPlayer` or `Video` from
  `nsh` or spells the tag `video` (the compiled `<Video>`), or the app's Rust code names `load_sound`, `audio_player` or
  `video` (whole names, so `Win32_SoundDevice` or an icon's `Icon::Video` keeps nothing);
- `js`, `net`, `svg`, `webp` (Linux, Windows): always kept, since a URL or an image's format comes from data;
- everything is kept when the bundle computes an import (`import(name)`), or when it could not be analyzed.

The parts of `nsh/base` a release runner registers follow the same imports (`native_features::part_gates`). A desktop
runner also keeps `text_view` when the bundle may call `promptForUpdate`, or the app's own Rust code spells
`prompt_for_update` (`rust_app.rs` `rust_code_use`): that part's setup installs the prompt's window (`nsh-base`'s
`updater_prompt.rs`, which shows the notes in a `TextView`), and without it the core asks in the system's alert.

What only the app's Rust code or a dynamic access needs, it keeps in `nsh.json`: `"features": ["plot"]`. Rust code that
depends on `nsh-base` with its default features keeps them through Cargo's feature unification anyway. Development
hosts and `nsh run` always have everything, except Linux's `webview` for an app with Rust crates of its own, whose
development host is built on this machine: it builds WebKitGTK only when the bundle spells `webview`, the app's Rust
code spells `WebView` or `web_view`, or `nsh.json` keeps it (`rust_app.rs` `dev_host_web_view`). A `WebView` added
while `nsh run` is running shows a placeholder, with a warning, until `nsh run` starts again. The web links per app by what it imports (`docs/dev/browser-js-size.md`).

A host reports the parts whose absence makes a package fail to load (`nsh/base`'s `editor`, `diff`, `rich-editor`,
`plot`, `term`, `emoji-picker`; the `zlib` and `crypto` modules; `nsh-extra`'s modules as `extra-<module>`) in its
profile (`nsh_engine::host_profile`, [signed-packages.md](signed-packages.md)). A part is named after the gate a bundle
links it by (`nsh_part_rich_editor`: `rich-editor`), not after a Cargo feature: the `editor` feature has two parts. A
new such part goes in `nsh_engine::HOST_PARTS`, and the part's registration records it with `Registry::provides`.

A part that is off leaves `nsh_base` altogether, so Rust using it does not compile. JS fails at load: `Could not find
export 'Editor' in module 'nsh/base'`. Nothing checks at build time that an app's imports match its runtime's features,
because `nsh` bundles against every part.

`nsh-cli`'s generated crates and `xtask dist` use `default-features = false`: a new feature goes in `RUST_APP_PLATFORM`
(`crates/nsh-cli/src/rust_app.rs`; one only some platforms have, as Linux's `sound` or Linux's and Windows' `net` and `webp`, in
`rust_app_platform`: Cargo resolves the generated workspace for every target, so a feature named on a crate without it
fails every build) and in `dist.rs`, or those builds lose it.

A Rust app (`nsh.json` `"root"`) decides its own packaged features. When its crates depend on `nsh-platform-<os>`
or `nsh-base` themselves, the runner crates in `.nsh/rust` (`rust-<os>`) depend on them with
`default-features = false` and no features, so the runner has exactly what the app's dependencies turn on. An app
that writes `nsh-platform-android = { version = "…", default-features = false, features = ["svg"] }` and
`nsh-base = { version = "…", default-features = false }` leaves out the editors, charts, terminal, highlighting, math,
shaders, WebSocket and updater (#3961). A platform crate or `nsh-base` the app's crates do not name keeps the
`RUST_APP_PLATFORM` list or `nsh-base`'s defaults with `highlight`, as before (`rust_app.rs` `rust_platform_keys`).
For the web, `rust-web` always depends on `nsh-base` with `default-features = false` and `nsh-platform-web` with
`default-features = false, features = ["rust-parts"]`, and forwards only the optional `nsh-platform-web` features
(`shader`, `editor`, `emoji-picker`, `highlight`, `math`, `plot`, `rich-editor`, `term`) that `rust_code_features` or
`nsh.json` `"features"` keep (`rust_web_features`), in both `nsh run --target web` and `nsh package --target web`.

The `nsh init` template's crate names the platform crate with only `svg` (and `net` on Linux and Windows,
`rust_template_platform`). On top of what the app's crates name, `nsh run` builds the runner with every
`RUST_APP_PLATFORM` feature, so development has every component, and `nsh package` only with those the app's Rust code
may use, by the names it spells (`rust_code_features`: `TextView`/`markdown` keep `highlight` and `math`, `Editor`
`editor`, `RichEditor` `rich-editor`, `plot`/`chart` `plot`, `Terminal` `term`, `EmojiPicker` `emoji-picker`, `Shader`
or `gpu_view` `shader`, `WebSocket` `websocket`, `updater`/`prompt_for_update`/`UpdatePrompt` `updater`; Linux's `sound` when it calls `load_sound`), plus those
`nsh.json` `"features"` keeps, and Linux's and Windows' `webp` always (an image's format comes from data). A name kept by mistake only keeps a feature. A feature the code needs but does not spell
(a TeX formula in Markdown loaded at run time), or that a crates.io or git dependency uses (only the app's crates and
its local path dependencies are read), goes in `"features"` or the app's own dependency line. `cargo run` on the
app's manifest builds only what that manifest names (`svg`): add features there to try shaders, formulas or the emoji
picker without `nsh run`. `nsh-base`'s defaults stay on in the template, so its
Rust API compiles as before; an app that writes `nsh-base = { …, default-features = false }` drops those parts too.

A Windows package ships `dxcompiler.dll` when its runner has `shader`. A Rust app has no bundle to tell, so `nsh package`
asks Cargo what its runner was built with (`windows_runner_links_shaders`), whichever of the above kept the feature.

A Rust app's runners register `nsh/base`'s core part alone (`rust_app.rs` `rust_sets`), since the app makes each
component by type, in development as in a package. The Linux, macOS and Windows runners add `text_view` when the app's
code spells `prompt_for_update` (`rust_code_use`): that part's setup installs the prompt's window, and without it the
core asks in the system's alert, as it always does on iOS and Android.
