# Tooling: TypeScript, the dev server, runtimes

## TypeScript

- Every command that builds an app writes `.nsh/types` next to its entry (only changed files; files NSH no longer writes
  are removed). None of it is checked in, and nothing in it depends on the app's code: `nsh_js::type_definitions(ui_sets)`
  (the UI sets as data: `nsh_core::element::description::SetDescription`, each with its generated declarations)
  makes the declarations of everything NSH serves (`nsh-js` `declarations.rs`), and `nsh_bundler::type_definitions()`
  the asset imports. The files: `nsh/index.d.ts` (`nsh`), one per module (`nsh/base.d.ts`, `nsh/mobile.d.ts`,
  an app's set's `app/native.d.ts`, ...), `nsh/types.d.ts` (the styles, the elements' props and events, the refs (`ViewRef` and each element's own over it), the JSX namespace; `nsh` exports them),
  `nsh/jsx-runtime.d.ts` (where `jsxImportSource` finds `JSX`: no intrinsic elements, so every tag is checked as the
  component it names and generic ones are inferred: `native-pipeline.md`), `nsh/globals.d.ts` (console, timers,
  frames, the web APIs and the control flow components `If` / `Each`), and from the bundler `nsh/assets.d.ts` (what
  image and font imports give) and `nsh/tokens.d.ts` (`nsh_bundler::tokens_declaration`: `interface Tokens` of `nsh`,
  every design token of the app's theme, `nsh.json` `"theme"` over the default, by name with its type, which types
  `token()`; a theme that does not parse gives the default's names, and the build reports it). Each file declares its own names; the `import type` lines between them are worked out
  from the names each uses. Next to them nsh writes `.nsh/tsconfig.json` (`nsh_bundler::TSCONFIG_BASE`): the
  compiler options mapping `nsh` and `nsh/*` there (`jsxImportSource: "nsh"`, `allowImportingTsExtensions`, no DOM library, `ESNext.Disposable`)
  and the globals, assets and tokens files; the `tsconfig.json` `nsh init` writes (`nsh_bundler::TSCONFIG`) only extends it
  and includes the app's sources, so editors type-check apps without `node_modules` and a change of nsh's settings
  (a new `lib`, a path) reaches existing apps with the next build, without an edit of theirs. An app's
  `tsconfig.json` that an earlier `nsh init` wrote and the app never changed (`templates/tsconfig/*.json`, compared
  byte for byte) is replaced by the new one, with a note saying so; one the app changed is never rewritten, and
  `nsh check` warns that it does not extend `.nsh/tsconfig.json`, saying what to change. Only the type checker reads
  `tsconfig.json`: bundling never does (rolldown's `tsconfig` option is off, `bundle.rs`), so an app bundles before
  any command wrote `.nsh/tsconfig.json` (`nsh_testing::compile_tsx` in a fresh checkout), and its `paths`, which
  lead to declarations, never decide what a bundle imports. Aliases are `nsh.json`'s `"resolve"`.
- Where each declaration comes from:
  - a native module's export: the `Ts` next to it in its table (`modules::Item`; the module's own interfaces in its
    `types`);
  - a registry's components and modules: their specs (`nsh_core::element::declarations`; a module object's type is
    `<Name>Module`, which a native module can build on: `BackHandlerModule & BackListeners`);
  - the styles, host props, events, easings and canvas methods: the core's tables (`nsh_core::js::{style, host, animation,
    canvas}::declarations`; an event's handler type is its row in `host::EVENTS`, an event no element declares is in
    `INTERNAL_EVENTS`);
  - a web class: its spec's `ClassTs` (members as in a class body; the constants come from the spec's table), the
    types its file declares in `TYPES`, a global function's `web::Function`, the other globals `host::GLOBALS`.
- The text of declarations (documentation, TypeScript) is only in builds that can write them: the WebAssembly runtime
  (`nsh_core::element::DECLARATIONS` is false there) leaves it out, as pages download it. The tables keep their shape and
  wrap the text: `Ts::function` / `value` / `class`, `ClassTs { … }.declared()`, `decl!("…")` (a constant's text is
  then not in the binary at all), and generated code calls `ts_of::<T>()` instead of `T::ts_type`. New tables do
  the same; nothing the runtime needs (names, lengths, whether a method returns) goes through them.
- The tests keep them true: every module is loaded and its exports compared with its declarations
  (`declarations_match_the_modules`), every web class's members with its spec (`web_classes_declare_their_members`),
  the globals with a host's (`globals_match_the_host`: what is declared exists, and every global the host adds to
  QuickJS-NG's is declared), every event has a type or is internal, and every imported name has one home.
- To check the declarations themselves, run `nsh check -- --skipLibCheck false` in an app.

### `nsh check`

The bundler strips types without checking them (Oxc), and no Rust type checker for TypeScript exists: checking means
running TypeScript itself. The options were:

- **Bundle the JS compiler** (`typescript.js`, ~9 MB) and run it in QuickJS: QuickJS is 10–50× slower than V8 at this
  workload (tens of seconds for a small app) and the compiler needs a host for files and `lib.*.d.ts`; no.
- **Require Node** (`npx tsc`, `bunx tsc`): what apps did before; the only Node dependency of the toolchain.
- **Run TypeScript's native compiler**: TypeScript 7 (July 2026) is the Go port, shipped on npm as one executable per
  platform (`@typescript/typescript-<os>-<arch>`, `package/lib/tsc` with its `lib.*.d.ts` next to it) behind the
  `typescript` package's optional dependencies. It needs no Node and checks the same as TypeScript 6.

`nsh check` does the last (`crates/nsh-cli/src/check.rs`): it writes `.nsh/types` as every command does, then runs
`tsc -p <app dir> --noEmit --incremental --tsBuildInfoFile <app dir>/.nsh/tsc.tsbuildinfo` (arguments after `--` are
passed on; ones that set `--incremental` or `--tsBuildInfoFile` replace nsh's). The build info records the compiler's
version and options, so another `tsc` or a changed `tsconfig.json` starts a full check; an unchanged app is re-checked in
a fraction of the time, and an edit that keeps a file's exported types re-checks that file only. The compiler is a pinned release (`TYPESCRIPT`),
downloaded from the npm registry's tarball URL the first time (ureq, no npm client), checked against the
`dist.integrity` (SHA-512) recorded in the source for each host it supports (macOS, Linux and Windows, arm64 and x64; on Windows the compiler is
`package/lib/tsc.exe`), unpacked into NSH's cache (`NSH_CACHE`, else `~/Library/Caches/nsh` / `$XDG_CACHE_HOME/nsh` /
`%LOCALAPPDATA%\nsh`) and kept there. `--tsc <path>` /
`NSH_TSC` run another `tsc` (a TypeScript 5 / 6 one, an offline copy). An app with Rust crates (`nsh.json` `"rust"`)
has each crate checked first (`check::cargo_check`, called from `main.rs` `run` before the crates are described, so
their errors are Cargo's own): `cargo check --all-targets --manifest-path <crate>/Cargo.toml` in the crate's directory,
in the workspace and target directory Cargo uses there (`AppCrate::cargo`). A Rust app (`"root"`) is type checked only
when it has a `tsconfig.json` (`check::has_typescript`: its test files'), which also decides whether `.nsh/types` is
written for it. Updating TypeScript is a change of the version
and the integrities (`npm view @typescript/typescript-<os>-<arch>@<version> dist.integrity`). The distribution
(`cargo xtask dist`) does not ship the compiler: it is 24 MB per platform and most runs of `nsh` never check types.

### `nsh check --format json`

`main.rs` turns collecting on before `run` (`check::collect`) and prints the report after it (`check::finish`), so whatever
stops the check, a manifest `read_config` refuses or a crate Cargo cannot build, still ends as one JSON document on
stdout (`nsh-error`, with `ui::with_details`: Cargo's output). While collecting, `ui::warn` keeps its lines
(`ui::capture_warnings`) instead of printing them. They become `nsh-warning`.
`package::warn_ignored` reports ignored manifest entries once per file through `check::warn_manifest`.
Keys reported by `serde_ignored` get `nsh-unknown-key`. Values rejected by `serde_path_to_error` get
`nsh-invalid-value`. Both include `file` (`nsh.json`) and the parser's `path`. Validators that supply only
text keep `nsh-warning` without `file` or `path`. All three use the same messages as the terminal.

The source checks report through `check::warning`, which builds a diagnostic with its own code and
position in a report and prints the same line otherwise. `nsh_bundler::internal::check_jsx` parses each TSX/JSX file once for
classes and shader sources. The CLI passes `Shader::compile` so WGSL validation uses the runtime compiler. Only
modules importing shader hosts need semantic analysis. `shaders.rs` resolves literals, same-file string constants,
concatenations and templates without executing app code. Builds keep the class-only check through
`unknown_classes` and `unknown_class_warnings`. `tsc` runs in the app's directory
(`-p . --noEmit --pretty false`, its output captured, not shown) so its files are relative to the same root as the other
diagnostics; `check::tsc_diagnostics` reads its `file(line,col): error TS1234: message` lines and their indented
continuation lines. A `tsc` that fails with no line of its own becomes one `tsc` diagnostic with its output. The codes
are part of the command's contract (`website/docs/cli.md`): add codes, never rename one.

## Project files

NSH-generated declarations, runner workspaces, tests and default build/package outputs live under `.nsh/`.
Default bundles and packages are `.nsh/out/`; `--out` still overrides that location. Cargo keeps its normal
`target/` cache and existing `CARGO_TARGET_DIR` behavior. NSH does not add Cargo configuration to relocate it.
Existing directories are never deleted automatically. Follow the CoC project constraint in `AGENTS.md`.

## Output


The CLI's terminal output is `crates/nsh-cli/src/ui.rs` (`website/docs/cli.md`, "Output", shows it): one line per
step, the details only when something fails. Every command prints through it:

- `✓` a step that finished (`element::done`, or `element::Step`, which shows a spinner while the step runs on a terminal,
  redirected a plain `Label…` line once if it is still running after 2 s, and adds its time; anything that can take
  seconds, a download, a build, a host starting until it connects, runs as a step, so no command is silent while it
  works), `→` where to find something, `•` what a device did, `warn` / `error` (wrapped under their first
  word on a terminal), plain lines for the app's own output. Paths are relative to the current directory when inside
  it. Colors on terminals unless `NO_COLOR` is set; redirected, the result lines and the slow steps' lines, no ANSI. All of it is stderr:
  stdout is the commands' results (`nsh test --trace`'s mount items, the signing commands' lines).
- Tools run captured: `element::cargo` (every cargo build: the app's crate, the hosts, `cargo xtask android`) shows the
  crate being compiled in its spinner, counts cargo's warnings into the `✓` line and, when the build fails, returns a
  `element::failure` whose details are cargo's whole output; `element::report` prints `error <message>` and those details (the
  commands' errors all end there, `main.rs` `main`). `element::quiet` keeps the desktop hosts' own output (AppKit's notes,
  GTK's) and shows it if the host fails. simctl, adb, codesign and the SDK's tools were captured already.
- Log lines (`logger.rs`): the library crates and the devices log through `log`; normally warnings and errors are shown
  without targets (a device's after its name: `warn iOS Simulator: …`), `js` lines and a device's lines from other
  crates (the app's Rust code) plainly (with the device's name when several are connected), `nsh::perf` as `perf …`;
  NSH's own info lines (a device's "loading build 3") and the performance monitor's line a second (`--fps`, `nsh::fps`)
  are not shown: the CLI's steps say what happens. The dev server
  reports hosts connecting and leaving (`nsh_dev::ClientEvent`) rather than logging it, so the CLI prints
  `• Mac Catalyst connected, build 1`, and a host that cannot run the app as one `warn` line
  (`warn Android Emulator: its host has no gallery/native (it was built for another app): nsh run examples/gallery-rs
  --target android installs this app's host`; "Dev server" below).
- Verbose (`-v` / `--verbose` on any command, or `NSH_VERBOSE=1`; an app's headless runner forwards its debug lines then): no spinner,
  and everything as it comes: every log line with its level and target, cargo's and the hosts' output.

`xtask` has the same style in `crates/xtask/src/term.rs` (it cannot depend on `nsh-cli`, which would build the bundler
before every `cargo run`): `✓` lines for its builds, cargo's and the tools' output only when they fail, `-v` /
`NSH_VERBOSE` to see it all (`cargo xtask clippy-android` streams clippy's output: it is what the task is for).

For `nsh run --target tui` (and `nsh dev --target tui`), app preparation and host builds show progress
on stderr, with Cargo's current crate when a host is built (a checkout or a Rust app); `-v` streams tool output. Immediately before launching the host,
the CLI routes diagnostics to the app's `.nsh/tui.log` until the host stops, including hot rebuilds.
Spinners and colors are disabled there; verbose subprocess output is captured into the same file.
A Rust restart restores terminal output for preparation before the next host launches. The terminal host inherits stdin/stdout and appends stderr and its logger
to that file. `C-h e` opens its log/error panel; closing it gives every row back to the app.

## Dev server (nsh dev / nsh run)

- On macOS, Windows and Linux, `nsh run -- <args>` puts the app's arguments after the development host's
  `--`. Each host stops parsing there and scopes the remaining arguments and working directory to its run
  (`nsh_engine::dev_launch`). `desktop_context` gives only the standalone engine this launch, or the
  process launch in a packaged app. Rust roots run directly; the macOS development runner skips the
  AppKit options the CLI adds. `Application.launch()` reads the snapshot, never the embedding host's argv.

- The CLI watches sources with notify and pushes every rebuild over WebSocket (`/ws`, default port 8790, or `--port`) to all
  connected hosts; new clients subscribe before receiving the current state, so no event is missed. Protocol: `crates/nsh-dev/src/protocol.rs`
  (JSON text frames + binary frames).
- Without `--port`, `nsh run` and `nsh dev` take the port their app (its entry) had last, else the first free one from
  8790; `nsh dev --server-only` takes 8790, which embedding apps keep in their code. By default `nsh run` and `nsh dev`
  bind to loopback, and `--target ios`, `android` or `web` and `nsh dev --server-only` bind to every address for other
  machines (`dev::Listen`, `run::Target::uses_network`, decided in `main.rs`'s `dev_listen`). A port is free when the
  server could listen on it at that address: a loopback server's port is probed on loopback, since listening on every
  address, even for a probe, makes Windows Defender Firewall ask to let each new `nsh` executable on the network
  (`dev_port::port_is_free`). `nsh dev --host <IPV4>` overrides the bind address (for example
  `nsh dev --server-only --host 127.0.0.1` for loopback only); with `--target android`, only `127.0.0.1` and `0.0.0.0`
  are accepted because `adb reverse` forwards the device's `127.0.0.1` to host `127.0.0.1`, and `run_android` passes
  `DevSession::loopback_url()`.
- `nsh run` and `nsh dev` replace the previous NSH development command on the chosen port. The CLI
  holds an OS file lock in the existing NSH cache's `dev-sessions/` directory for the entire command,
  including Rust rebuilds and host / Android forwarding cleanup. A local stop file asks the owner to
  exit through its normal cleanup path; the replacement waits up to ten seconds for the lock before
  starting. A second simultaneous takeover fails. Locks release on process exit, and stale stop files
  are cleared by the next owner. All cooperating commands use the same cache directory. A listener
  outside this mechanism (including an older CLI) given by `--port` produces a bind error naming the port; `--port 0`
  asks the OS for a free port. The control files stay local to the machine.
- `nsh test --attach` drives the hosts of a running session (`test_attach.rs`, "Attached sessions" under `nsh
  test`). Each session makes a random token (`dev_port::AttachFile`, `ring`'s `SystemRandom`), keeps it in its port's
  `.attach` file in `dev-sessions/` (mode `0600` on Unix; the user's cache directory elsewhere) while it runs, and gives
  it to the server (`DevServer::set_attach_token`). The file goes when the session ends, unless a later session on the
  port wrote its own.
- `dev::ignored_dirs` resolves relative `watch.ignore` entries from the directory containing `nsh.json`.
  Both the source and Rust watchers match paths such as `../shared` against canonical directories.
- Imported source directories and theme files outside the entry directory are watched too, using the last
  successful bundle's dependencies. The gallery and website demos share `examples/nsh-gallery-ui`; saving one of
  its components or its theme rebuilds the app as saving a file inside the app does. After a successful build,
  `DevSession` filters file events against the bundle's recorded `watch_files` (plus app configuration `nsh.json` /
  `nsh.lock` and `locales/` files, canonicalizing missing paths from their nearest existing ancestor so deletions of
  imported files still rebuild) so unrelated scripts or test fixtures in the same directory do not reload the app.
  After a build failure, filtering widens back to directory-level source matching so creating a missing imported
  file recovers automatically.
- Bytecode version negotiation: the client reports `BYTECODE_VERSION` in its handshake; on a mismatch the server sends JS source instead
  (an empty version, the web host's, asks for source without a warning).
- Limits: hosts run the app on its own, without limits, unless `--limits` asks for an embedding app's
  (`DevServer::set_limits`, the bundle message's `limits`, `HostLimits`' syntax; the hosts read it with
  `Limits::development` and start the app with it, and an invalid one is shown over the app). `sandbox.md`.
- The web host is a page the dev server serves itself (`DevServer::serve_web`, the fallback route: `/`, `/nsh.js`,
  `/nsh.wasm`, `/nsh.version`, and for a runtime whose crates call JS through wasm-bindgen its glue, `/nsh-bindgen.js`,
  with the snippets it imports, `/snippets/…`) when a web runtime exists; browsers connect to `/ws` on the same port.
  A browser loading another path that names no file gets the page (`server::wants_page`: a `GET` accepting
  `text/html` of a path whose last segment has no extension), as a single-page app's host rewrites it; `SiteServer`
  (`nsh package --target web --run`) answers it with `index.html` the same way.
  `nsh run --target web` builds the runtime in a checkout and prints the page's address (`docs/dev/web.md`, "The CLI's
  web target" and "Crates that call JS through wasm-bindgen").
- What the dev server serves to others (`crates/nsh-dev/src/server.rs`): `/assets/<path>` is the files a build
  imported and the UI sets' crates ship (`DevServer::serve_files`, by name, any type), and from the app's directory only
  media files (images, fonts, audio, video by extension) outside hidden directories, `.nsh`, `node_modules` and
  `target`, also after following links (`asset_in_root`); sources, `nsh.json`, `.env`, JSON and other files return
  404. Files go out as they are read from disk (`crates/nsh-dev/src/range.rs`, 64 KiB at a time), whole or by one
  byte range (`Range: bytes=…`, 206), as media players (AVFoundation's) read them; `SiteServer` answers with the same
  reader, and sends a precompressed copy (`.br`, `.gz`) only for a whole file.
  `/ws` takes native hosts (no `Origin`) and the dev server's own web page: a browser's `Origin` must be
  `http(s)://` plus the request's `Host`, an IP address or `localhost` (`allowed_origin`), so another page open in a
  browser, even on loopback or under a name rebound to this machine, gets 403. Every other path (`/bundle.js`,
  `/assets/…`, the web host's page and files) takes only a `Host` that is an IP address or `localhost`
  (`address_host`, the rule `/ws` holds a browser's page to), else 403: a page whose own name is rebound to this
  machine (DNS rebinding) reads them same-origin, with no `Origin`, under that name, and any name can be rebound, by
  its site's DNS or on the network (`.local`, a name of one label). Hosts reach the server by the address the CLI
  prints.
- Asset names: `asset:/<path>` is a file's path in the app's directory, the bundle's asset root
  (`nsh_bundler::Bundle::asset_root`, `HotBundle::asset_root`; `nsh_bundler::app_dir::app_dir`: the entry's directory
  when it holds an `nsh.json`, else the nearest one up whose `nsh.json` `"entry"` is in or above the entry's directory,
  else the entry's when it holds an `App.tsx`, else the nearest one up with an `nsh.json`, else the nearest one up with
  an `App.tsx`, else the entry's; the CLI derives `.nsh/`, `read_config` and the Rust crates from it too), for every
  entry of the app: `tests/SubApp.tsx` and `.nsh/test/<path>.run.js` name
  `assets/dot.png` as `App.tsx` does. An import from outside it fails the build (`NshPlugin::ship`), as a package holds
  only the app's directory; so does a file that is inside by name but links out (checked on its real path), a
  pixel-density variant found beside an image too, while a link to elsewhere in the app keeps the name it has
  (`logo@2x.png`). The entry made for a test file may be written outside the app (`TestRun::work_dir` is any
  directory): `nsh_testing::compiler` builds it with `BundleOptions::asset_root_from`, the test file, so what the
  test file imports is named from the test file's app (`nsh test` writes it in the app's `.nsh/test`, which roots it
  alike). What reads assets joins their names to that root: the CLI's `build::Built::asset_root`
  (its `assets`' sources), the dev server's media files (`DevServer::set_assets_root`, set by every build of `nsh run`;
  `test_host::serve` starts there), headless runs' `DirectoryAssets` (`nsh_testing::Built::Js`'s `asset_root`, the
  runner protocol's `Reply::Js` `asset_root`), and `examples/embed-gpui`'s build script.
- Watching ignores `Access` events: inotify (Linux) reports reads, FSEvents does not, so the build's own reads of the
  sources would start the next build, forever.
- `nsh dev` and `nsh run` default to the host that runs on this machine: `--target macos` on macOS, `--target linux` (the GTK
  host, `crates/nsh-linux-host`, run in place: it needs no app bundle) on Linux, `--target windows` (the Win32 host,
  `crates/nsh-windows-host`, run in place too) on Windows. `--target macos` runs the AppKit host
  (`crates/nsh-macos-host`) in place when crates ship no macOS assets, and wraps it in `.nsh/macos/NshDev.app`
  with `Contents/Resources/nsh/assets/` when crates register macOS assets (`Registry::assets`) so native code
  finds them via `NSBundle`. `--target gpui` runs the
  GPUI host (`crates/gpui/nsh-gpui-host`) in place on any of the three: it shows a TSX app as GPUI apps that embed it
  show it (GPUI is the backend for embedding; a Rust app of Rust only runs on the OS's own backend). GPUI hosts report
  `HostPlatform::Gpui`, so the dev server shows them `nsh run --target gpui`. The hosts are stopped with the run
  (Ctrl-C, SIGTERM, the session ending); a host that exits with an error ends it with its kept output. On Windows the host starts in a
  process group of its own (`CREATE_NEW_PROCESS_GROUP`), out of the console's Ctrl-C, so a stop is not taken for the
  host failing, and in a job object that kills it when the job closes (`run::KillOnClose`): Windows ends a child with
  its parent only in a job, so the host goes with `nsh` however it ends (a closed console, a killed process).
- `nsh run --target tui` runs `nsh-tui-host` in the current terminal while the CLI serves and watches in process.
  It uses the ordinary hot-patch/full-bundle protocol and reports `HostPlatform::Tui`. App errors open a dismissible
  panel and successful updates close it. `--points-per-cell WIDTHxHEIGHT` overrides `nsh.json`'s
  `"tui": { "pointsPerCell": "8x16" }`; both dimensions are finite, positive points, defaulting to 8 by 16.
  The selection applies at startup. Rust UI sets and Rust roots use a generated `.nsh/rust/tui/tui-host`; Rust edits
  restart it through the existing watcher. The CLI asks the host to exit on a stop before reaping it, allowing
  raw mode and the alternate screen to be restored. See [the terminal backend](tui.md).
- `nsh run --target android` forwards the dev server's port to the device (`adb reverse tcp:<port> tcp:<port>`,
  `android::Reverse`) and removes that rule, and only that one (`adb reverse --remove tcp:<port>`), however the run
  ends: normally, by an error, by Ctrl-C or SIGTERM, or for a restart of an app with a Rust crate (`rust_app::Restart`;
  the next run sets it again). Otherwise a host left on the device keeps reaching whatever dev server listens on that port
  next, of any app. Host-process Android runtimes (`apksim` / `droidsim`, identified by `ro.droidsim=1`) share this
  machine's `127.0.0.1` directly (`DevRoute::HostLoopback`) and skip `adb reverse`; the run still holds
  `ui::Stoppable`, so Ctrl-C or SIGTERM stops the host app before exiting. Ctrl-C reaches the run through
  `element::Stoppable`: while one is held, the signal handler records
  SIGINT / SIGTERM instead of ending the process, the dev session's watch loop returns, the command undoes what it set
  up, and `main` then ends the process by the same signal; a second signal ends it at once. `nsh dev --server-only` serves hosts started separately. Mobile targets
  use an explicit `--target ios` or `--target android`.
- The development host is the app on the device (`run.rs`): `nsh run --target ios` installs it under the app's
  `nsh.json` `id` (`run::dev_host_id`), with its `name` as `CFBundleName` / `CFBundleDisplayName` and its iOS `icon`
  compiled into the bundle by `package::compile_assets`, as a package's (again only when the image changes:
  `icon.stamp` and `icon.plist` in `.nsh/ios`); `--target android` installs it under the package derived from that id
  (`android::derive_application_id`), with the `name` as its label and the Android `icon`, both in the APK's build
  stamp (`android_host_version`). Extensions keep their identifiers under the app's.
  The Android host merges the app's `permissions`, `features`, `queries`, `application` and
  `libraries` with its crates' entries in package order (`ModuleMeta::apply_android`). The same merged entries
  feed the stamp and the APK. The shared Android test host takes only the crates' entries. An app without an `id`, and
  `nsh test` (`test_ios.rs`, `test_android.rs`), which runs every app its tests open, use the shared host
  (`run::BUNDLE_ID`, `NshDev`); so do `--target catalyst` and `.nsh/macos/NshDev.app` (unless `--sign` signs
  under the app's `id`), whose bundles would otherwise share an id with the app's Mac package on the same Mac.
  On iOS (`NshDev.app/nsh/assets/`) and macOS (`NshDev.app/Contents/Resources/nsh/assets/`), `nsh run` copies
  registered crate assets into the bundle before `codesign`. Desktop hosts without assets run without a bundle:
  macOS and Windows take `--name`, `--icon` and
  `--app-id`, Linux `--app-id`. A missing or unreadable icon warns and leaves the host's own, as the desktop hosts do.
- Hosts that cannot run the app: several hosts on one session is intended (a phone joining), but a host serves only the
  UI sets it was built with, and dev hosts keep reconnecting, so a host built for another app (an Android host left on
  the emulator, whose `adb reverse` still reaches this port) can connect. The hello reports the host's platform and
  the specifiers of the UI sets it serves (`HostPlatform`, `ui_sets`: iOS `set_ui_sets`, Android `ui_sets!`; `nsh/base`
  for the prebuilt hosts); each bundle is published with the UI sets it imports (`Built::ui_sets`: the bundle's
  native imports that are UI sets, `Bundle::natives` / `HotBundle::natives`). The server checks every host against
  the latest bundle, on connect and on each new one: a host missing any gets neither the bundle nor its patch (nor
  build errors, which would hide why) but `ServerMessage::CannotRun`, which it shows over the app ("This host cannot run
  the app", what is missing and the command that installs the app's host, from `DevServer::install_commands`: one per
  platform `nsh run` has a target for), and the CLI prints one `warn` line (`ClientEvent::CannotRun`), once per change
  of what is missing. A later bundle that needs only what the host has reaches it again. Hosts that do not report
  their UI sets (older ones) get every bundle.
- The host's `log` output (including JS `console.*`, target `js`) is forwarded to the CLI terminal with the device name while connected, and goes
  to stderr when disconnected (see "Output" for what the CLI shows of it). Unhandled promise rejections are part of
  it: `unhandled rejection: <reason>` at level error, target `js`, the stack mapped to the sources as an uncaught
  exception's (`Script`'s rejection handler in `nsh-engine`; on the web the browser console gets it).
- Build failures, bundle evaluation failures and uncaught exceptions show an overlay on the host (dark, the title in red; tap to dismiss; its Copy button copies the error, to paste into an AI chat or a report); it disappears on the next
  successful reload. They also reach the host app's error handler; unhandled rejections are logged only, as a
  browser logs them.
- **Hot module replacement** (`nsh dev` / `nsh run` without `--release`): development bundles keep one CommonJS chunk per
  module (rolldown `preserveModules`, tree shaking off), each registered with the native hot runtime
  (`crates/nsh-js/src/hot.rs`, the `__nsh_hot` global that importing `nsh:hot` makes; only development bundles import
  it). The script is an ES module importing `nsh:hot` and the namespaces of the native modules the app imports statically, for the
  factories' `require`. Native `import()` expressions load on demand, so a platform branch can select its host's APIs;
  the full import catalog still checks that the host serves every required UI set. An edit importing a native module the running script did not makes the host reload. After a
  rebuild the CLI compares the chunks with the last build whose update went out and publishes a patch
  (`ServerMessage::Patch`, protocol v2) before it compiles the full bundle's bytecode (`DevServer::publish_hot`): hosts
  running the patch's base apply it in place (`EngineControl::hot_update`, ~0.2–0.5ms) while it compiles, and the others
  load the bundle that follows. A build whose script is the same as the last one's (a save that changes nothing, a
  fix undoing a broken edit) keeps that bytecode; its patch (`true`) still clears the hosts' build error. When the
  bytecode does not compile, the patch went out already: the build's error is shown and the next build's patch
  applies to it. The runtime runs the changed modules again, plus the importers of modules
  that do not accept their own updates, up to the entry. The bundler's hot transform (`crates/nsh-bundler/src/hot.rs`,
  before the JSX is compiled) wraps top-level components (capitalized functions with JSX, other than factories that
  only return functions) in stable proxies
  keyed by module and name, with a signature of their code plus the module's other code: a proxy is a memo over a
  version signal, so instances render again only when their signature changed (or a dependency module changed) and the
  rest of the app keeps its state. Top-level `context()` results keep their identity (taking the new default), and
  top-level `const`s made by `signal()` or `createNavStack()` (matched by the callee's name, as `context`) keep their
  value while their initializer's code is the same (`__nsh_hot.keep`, keyed by module and name; a changed initializer
  starts afresh). A function passed to a top-level `mount()` is a component too (`mount#<n>`). When a module runs
  again, a `mount` call with the same component as its previous run's next one (the same proxy: `mount(App)`, or the
  inline function's) and no props keeps that mount; from the first one that differs, the rest of the previous run's
  mounts are undone and mounted anew (`hot.rs` `reuse`). What a run's top-level code made has no owner to go with.
  Its effects are disposed before the module runs again (`undo_on_rerun`). Its computeds and resources may still be
  followed by a component whose code did not change, or held by a kept signal: each stops after the first update that
  leaves nothing following it (`park_superseded`), and runs again if it is read after that (by a timer of the old
  code), which gives its current value. A computed that made a computation or a cleanup of its own goes on, as what it
  made may be in use. The browser host has a runtime of its own (`crates/nsh-platform-web/web/browser/hot.js`), which
  ends none of these. So what an update keeps:
  - an edit of a component (in any module, the entry too) renders its instances again: their own signals start
    afresh, and so does the state of the components they render (rendering a component again makes its children
    anew); everything outside them keeps its state;
  - an edit of a module's other code (a top-level constant, a helper) renders every component of that module again,
    and of the modules importing it up to the ones made only of components;
  - a navigator made at the top of a module keeps its routes, so a stack rendered again shows the same screens (the
    screens' contents render anew); a top-level signal keeps its value;
  - a changed `mount` call (another component, props) mounts the app again;
  - the input being typed in keeps the focus and the caret, though rendering its component again makes another input:
    the runtime sends `Op::HotUpdate` ahead of the update's ops, the core notes the inputs then and, once the commit
    made the new ones, focuses the one in the same place in the batch that removes the old one, so a phone's keyboard
    stays up (`nsh-core` `core/hot_focus.rs`). An input the new code no longer has gives its focus to no other,
    unless the two cannot be told apart (both empty, without an id, a label or a placeholder). The platform
    alone knows the caret: inputs of a development bundle (`Op::TakeHotUpdates`) report their selection whether or not
    the app listens, those of a released app do not.
  `crates/nsh-engine/tests/engine/hot.rs` covers each case. A component that throws reports the error and renders
  nothing until the fix. A patch that throws shows the error and the next save recovers; a patch that cannot be applied (`false`)
  makes the host reload. Verified on the iOS simulator, the Android emulator and Mac Catalyst.
- Stacks are symbolicated with source maps: bundling produces a hidden source map (the TSX→JSX→JS maps are composed with
  `rolldown_sourcemap::collapse_sourcemaps`), sent along with the bundle; the engine rewrites `bundle.js:L:C` to `App.tsx:L:C` before reporting.
  `nsh package` compiles with `nsh_js::Strip::Source`, as `publish` does, and writes the map to
  `<out>/<Name>-<target>.map` (`source_map_path`) instead of into the app: the app logs `bundle.js:L:C` and
  `nsh symbolicate` maps it.

## `nsh build --split`

Writes a split bundle (`native-pipeline.md`, "Split bundles"): `bundle.js` / `.map` / `.nshc` and, per chunk,
`<id>`, `<id>.map` and `<stem>.nshc` (`build::compile_split`, `Built::chunks`). Without `--split` (and for `nsh
package`, `publish`, the dev server) the bundle holds the whole app.

Hosts serve a chunk the bundle does not hold through `MountSink::load_chunk` (`AppOptions::chunks` on macOS):
`nsh-macos-host --bundle <path>` reads it from the bundle's directory, the packaged macOS runner from
`NSH_CHUNK_DIR` (a writable directory an app fills with its own delivered modules — the bundle's resources are
read-only). File reads run on a global dispatch queue and reply through the requesting engine's
`EngineControl`, keeping AppKit responsive and replies tied to that engine across app reloads. Chunks always load
as source: files can be replaced, so bytecode only comes from an app's signed resources (`Bundle::read`).

## Headless runs

`nsh-testing`'s `headless` module runs apps without a platform, on its driver `Headless` (the crate's default
features, without QuickJS):
the app on an engine (`ApproxTextEngine`, a channel as the mount sink, 60 Hz frames from a timer thread), its batches
applied to a model of the native views (`headless::Screen`, `headless/screen.rs`), and steps taken on what they show.
An observer sees every batch with the step it came in; `print_batch` prints it as `nsh test --trace` does
(`── press(id:save): 8 items`).

An engine thread that panics ends the app's run (`headless/engine_panic.rs`): the step it happened in and every step
after it fail at once with the panic's message and location, instead of waiting for an engine that is gone, and the
runner fails the test with it when no step came after (`Driver::unreported_stop`). The panic is still printed by the
hook in place, with its backtrace under `RUST_BACKTRACE`. A panic in the app's own Rust code is not one: the core
catches it and the app keeps running.

Text is laid out with `ApproxTextEngine` (every character `0.55 ×` the font size wide, wrapped at the box's width,
an inline view or image on the line its character wraps to) unless the test starts the app
with `Headless::start_with_text_engine`, which takes a function that makes a platform's engine on the engine's thread
(`CoreTextEngine` on macOS, `DWriteTextEngine` on Windows) so text measures as it does on screen. `Screen::layout_nodes`
returns the views that are on screen in tree order as layout placed them (`LayoutNode`: kind, `testID`, parent,
bounds in the root's points with transforms left aside, hidden, clips, a scroll view's `LayoutScroll` (axis, content
size), a text view's `LayoutText` (its `AttributedText` and the box it was laid out in, in the root's points too)),
for checks of the layout itself: what overflows its parent, is cut by a view that clips, or is too wide for its text.
Both are Rust API of `nsh-testing` for `cargo test`; the TSX `nsh/test` module has no counterpart yet.

The steps name views with selectors (`headless/selector.rs`, Playwright's manner): `id:<testID>`,
`label:<accessibilityLabel>`, `text:<text>` (an input's text unless it is transparent, or, while it is empty, its placeholder too), `role:<role>`
with an optional `[<name>]` (the label, else the texts inside), `view:<id>` or a bare string (testID, then label, then
text); `label:`, `text:` and names take `/regex/flags` (Rust's `regex` syntax, flags `i`, `m`, `s`: a selector is
a string the driver matches on its own thread, or a real host's agent on the device, away from any JS engine), ` >> `
looks inside the previous part's matches, `nth=<n>`
keeps one. A part starting with a lowercase word and a colon (`[a-z][a-z0-9-]*:`) that is no known prefix is a parse
error, never a bare string, so adding a prefix cannot change what an existing selector matches; such a text is
written `text:tapped: solo`. `Screen::resolve` lists the matches where a user would look first: the top modal (the last one
presented, wherever it is in the tree, for presses, Tab and backs too), then the rest in tree
order below the root (a scroll view's content in the order it is on screen, as the platforms' Tab and
screen readers take it: a list's recycled cells are not in their rows' order in the tree), of a stack only its top screen, and only the views that show (`Screen::shown`, as Playwright's
visibility): with an area (a `display: none` view has none), outside `visibility: hidden` (`ViewStyle::hidden`), not
clipped away by `overflow: hidden`, a scroll view the user cannot scroll (`ScrollBehavior::enabled`) or the window
(`Screen::set_viewport`: the headless viewport; on a host the platform's, which `Agent::sync_viewport` tells the model
before each step). A scroll view the user can scroll shows all of its content (scrolling brings it in), a modal shows
over the window wherever it is in the tree, header items and input accessories wherever the platform puts them;
`opacity` and transforms aside. The spans of a text that take presses (`AttributedText::links`: a nested
`<Text onPress>`, a `TextView`'s links) are views of the model too (`Screen::set_spans`), inside their text view (or
the span around them), found by their characters (`text:`, a bare string) and pressed as the platform presses them:
the events go to the span's node; they are not texts of their own (`texts()` lists the text view's).
`Screen::match_texts` reads the text each view a selector matches shows, in `Screen::resolve`'s order: what `texts()`
lists of the view and of the views inside it (those of `Screen::shown`), joined in its order with nothing between, a
text's characters as `AttributedText::visible_text` gives them (no hidden run, nor the empty attachments and glue
that pad a span), a span node's from its text view, and what each inline view shows in place of its attachment's
placeholder (the text view's views in order; `texts()` keeps the placeholder, U+FFFC, and lists the inline view's
text after its text). Nothing is trimmed and no label read; an input's text is `input_text`'s, not part of it.
`app.texts(selector)` returns it (`app.texts()` without one); on a real host the agent's model answers it
(`TestStep::Texts` with its `selector`), on the web the page's model through `agent::answer`.
`Screen::span_style` reads the resolved style of characters a selector names (`id:<testID>` a nested text's test id,
`text:<text>` where the text reads it), the first character's, including a nested text's background, its resolved line height and letter spacing (points) and the `fontFamily` it was given. `app.spanStyle`
returns that style; on a real host the agent's model answers it (`TestStep::SpanStyle`, a `protocol::SpanStyle`). `Screen::view_style` reads a view's last `ViewStyle` mount item: `backgroundColor` (absent when transparent), its own `opacity`, `effectiveOpacity` (multiplied through its ancestors), `cornerRadii`, and `borderWidths` with `borderColors` (each absent when the view has none). The protocol response to `app.viewStyle` also reads the resolved `boxShadow` layers from the same mount item, or returns null when nothing matches (`TestStep::ViewStyle`).
`app.layoutTree()` builds a tree from `Screen::layout_nodes` (which lists each view after its parent) in `module.rs`: type, testID, frame, `hidden`, and `clipped` against the running intersection of ancestors that clip or scroll; headless and on real hosts (`TestStep::LayoutTree`, with views inside scroll views adjusted by `Native::layout_bounds` as `Agent::layout` does).
`Screen::native_component` reads the name (`MountItem::Component`) and last props (`MountItem::ComponentProps`) of the registered native component a view hosts, which `app.nativeProps` returns; `app.nativeEvent` sends it an `EventKind::NativeEvent` (headless only, `Driver::native_event`). Each native view also records `Command::Native` calls (`MountItem::Command`) while attached to a window, cleared when the view or an ancestor leaves the tree (`MountItem::Remove`, `MountItem::Delete`) or is recreated (`MountItem::Create`), which `app.nativeCommands` reads without clearing (headless only, `Driver::native_commands`). `Screen::layout` and `Screen::accessibility` read `layout_nodes()` (bounds, hidden, clipped by an ancestor that clips) and the role, label and state the screen keeps for each view; `app.layout` and `app.accessibility` return them (`TestStep::Layout`, `TestStep::Accessibility`). It is the value the app set, so an animation reads as its end value, and backgrounds a platform paints itself are not in it. A span's test id is listed on its block's text (`AttributedText::test_ids`). Setting the id
later updates the block's metadata and remounts its existing final layout, including fitted font sizes, without
preparing or laying out the text again or reporting `onTextLayout`. Empty spans have no first character:
queries report an error, including bare selectors whose test id matches an empty span. Steps acting on a view are strict, as Playwright's: the matches
are mapped to what the step acts on (`Screen::pick`: the pressable ancestor, the input inside, the scroll view around)
and more than one fails the step; a press whose match, or a view between it and its pressable ancestor, is disabled
(the accessibility state) fails too. When the app moves the focus (`focus()`, `blur()`), the input it left gets
`Blur` and the one it went to `Focus`, as on a platform; an input whose first configuration asks for the focus
(`autoFocus`) takes it after the batch that puts it in a window, from whatever had it, the last such input winning
(`Screen::auto_focus`, as the platforms focus it once it is on screen). Each step sends what a platform would, to the
views that report it:

- `press`: the match or its nearest pressable ancestor gets `PressIn`, `PressOut`, `Press`, at the match's center,
  `PressOut` and `Press` after the finger lifted (touch `End`), as the platforms report a tap
  (a press of a text inside a pressable view lands on the text, as a finger does); with `app.press`'s `position` it
  is that point in the view the selector names, in points from its top left corner, checked against what draws over
  it there as the center is (`Screen::covering`, `Native::covered`); headless, the press and what covers it go by
  where the views are drawn, their transforms applied (animated entries at their value now), as the platforms hit
  test, and each view takes a pointer in its `hitSlop` too, cut where a view around it clips
  (`nsh_core::input::hit_area`, the desktops' own rule); presses of one view within 500 ms count up
  (`clicks` 2 is a double press), as the platforms count them; `TestStep::PressAt` carries a point to a real host,
  `Headless::press_with` places it headless;
- `long_press`: the match or its nearest ancestor hearing long presses or presses gets `PressIn`, then after its
  `delayLongPress` (500 ms) `LongPress`, and `PressOut` once the finger lifted, at the match's center as `press` does. The finger either
  step sends to the views listening to touches (`Headless::send_touch`) counts its `timestamp` from when it went down,
  on the app's clock: a press lifts at once, a long press its delay later;
- `clear`: the input takes the focus, gets a `KeyPress` of `Backspace` and an edit to nothing;
- `type_text`: the input (the match or the first input in it) takes the focus (`Blur` to the one that had it,
  `Focus`), then each character is a `KeyPress` and a `ChangeText` with the edit count, within `maxLength`; a line
  break in a single line is the return key;
- `submit`: the return key as the input's `submitBehavior` resolves (`InputConfig::submit`): `KeyPress` `Enter` and
  `SubmitEditing` (then `Blur` for blur-and-submit), or a line break;
- `scroll`: the scroll view (the match, the nearest one around it, else the first in it) moves along its axis 10
  points per frame within its content (`ScrollDragStart`, offsets with the applied count as platforms report them,
  `ScrollDragEnd`, `ScrollEnd`), and fails on one the user cannot scroll (`scrollable={false}`); the model applies `ScrollBy` and `ScrollTo` / `ScrollToEnd` and reports where they
  moved the view, once a batch, as platforms report it: the core's offset (`ref.measure()`, a list's window) takes in
  the scrolls that keep a list's rows in place as rows above them change size;
- `drag` (`headless/pointer.rs`): a finger lands on the match's middle (`Screen::bounds_in_root`), rests 100 ms,
  moves 10 points a frame and lifts; on a desktop environment or the web it is the mouse (`Headless::pointer`, the
  pointer `hover` has): its touches say `PointerType::Mouse` and it grabs as a mouse
  (`GrabOptions::touch` false: no scroll view takes it), as the desktop backends and the web do. What takes it is
  decided as the desktop backends decide it, with
  `nsh_core::input` over the views from the match out (`Screen::link`: events, tracked states, gesture values, the
  scroll axis, `panActivation`): the views listening to touches hear `Touch` (start, moves, end; the JS responder's
  `SetJsResponder` block keeps native drags from starting), past the slop a pan (`PanStart`, its `pan` values moved
  through nsh-core's `animation::Animator`, which the headless animator wraps, `PanEnd` with the velocity) or a
  scroll view (dragged within its content; past its top only when it listens to `Refresh`, rubber-banded, refreshing
  when released past `ScrollBehavior::refreshes`) takes it, and the press under it is cancelled once it moves away;
  on a desktop environment one that starts in a selectable view selects across its texts instead
  (`headless/selection.rs`: `nsh_core::selection::SelectionModel`, the backends' own, over `Screen::area_texts` laid
  out as `ApproxTextEngine` lays them; `SelectionChange` with `text`, `start` and `bounds` as the backends report it),
  and one that starts elsewhere clears the selection;
- `wheel` (`headless/mod.rs`, `app.wheel`): a mouse wheel over the match's middle, its delta in DOM signs; the
  nearest enabled `onWheel` listener hears it with the modifiers `hold_keys` holds, else the scroll view the platform's
  rule picks moves. Headless only; the other drivers reject it.
- `hover` (`headless/pointer.rs`): on a desktop environment the mouse comes over the match's middle: the views from it
  out that hovering matters to (`input::hoverable`: `hover:` styles or hover events) replace those hovered before
  (`Screen::set_hovered`), `input::hover_changes` says which hear `MouseLeave` and `MouseEnter` (with their `HOVERED`
  state reported, `EngineControl::set_states`), and the hovered views hear `MouseMove` (no button down); a view
  removed or deleted leaves the hover, the focus and the keyboard focus with its subtree, its states cleared without
  a `MouseLeave` or `Blur` (`Screen::taken_out`), as a removed DOM element: JS may keep a removed view alive
  (a cycle through its ref) after its component is gone;
- `right_click`, `choose_menu_item`, `close_menu` (`headless/menus.rs`): on a desktop environment the match, or the
  nearest view around it listening, hears `ContextMenu`, picked as the platform picks it. macOS, Windows and Linux
  walk up to the root of the match's window only (`Screen::right_click_target`, with
  `nsh_core::input::context_menu_target`): outside the overlays watching presses shown in that window (those a press
  outside closes: not a `Popover`, `Menu` or `ContextMenu` with `closeOnPressOutside={false}`, whose overlay sets the internal
  `OverlayProp::PassSecondaryPress` and lets the click go on), the root hears it whether it listens or not, and the
  click only closes them (`ContextMenuTarget::Dismiss`). The web and a terminal
  send it to the nearest view listening (`Screen::context_menu_listener`, as `nsh.js`'s `contextMenu`), whose
  `onContextMenu` the core skips when the click closes an overlay. The context menu the keyboard asks for (Shift+F10
  on the web and Linux) goes to that view too, as on every platform. The menu the app then shows (`Menu.popup`,
  `DesktopCommand::PopupMenu`) is the model's (`Screen::menu`, read through `menu.rs`: its actions by label, a
  submenu's as `"Share > Mail"`) until it is chosen from (the root hears `Menu` with the action's id, then
  `Menu { closed }`) or closed;
- `drag_and_hold` / `drop_held` (`headless/pointer.rs`, `app.dragAndHold` / `app.drop`): a drag whose `Finger` stays
  in `Headless.finger` until `drop()` lifts it (a new drag lifts it first), so a test reads the screen mid-drag. It
  lifts at rest, as the iOS agent's does: the app's time since the drag left it down (`Finger::held_at`, a `wait`)
  passes for it, it rests out what that lacks of the velocity window still down (so a long press due meanwhile comes
  first), and the lift is a velocity sample of its own, as a platform's up event: its touch's `timestamp` comes that
  much after the last move, and the gesture ends with no speed.
- `touch` (`headless/touches.rs`, `app.touch`): W3C WebDriver Actions' touch pointers. Fingers live in
  `Headless.touches` across steps; each tick sends one `TouchEvent` per phase (start, move, end, cancel) listing every
  finger down, to the JS responder only (no native press, pan or scroll arbitration). The touches' time counts a
  display frame (or the longest `pause`) per tick and the app's time between steps (`Headless.touch_at`, a `wait`).
  Native agents reject it for now.
  On a real target `TestStep::DragAndHold` / `Drop` reach `Native::drag_and_hold` / `drop_at`
  (Linux with default timing, and iOS). `DragOptions.hold` is total milliseconds before movement, 100 by default;
  optional `TestStep::hold_ms` keeps old messages unchanged when omitted. Rust callers pass
  `nsh_testing::DragOptions` (`hold: Option<Duration>`) to `Headless::drag` / `drag_and_hold` and `Native::drag` /
  `drag_and_hold`. Headless and iOS honour custom timing; other agents refuse custom timing
  (`agent::refuse_custom_drag`) before putting a new pointer down. The headless hold advances display frames and dispatches the
  press's long-press deadline from the original down. iOS keeps its synthesized finger down until `drop_at`,
  which lifts it at rest, as a finger held still does: a gesture it moved ends with no speed left. On iOS a drag that
  starts at the screen's edge comes in over it, so screen edge pans and the system back swipe see it as a real one.
  The agent owns the held endpoint, and a following drag or close releases it.
- `hold_keys` (`headless/keyboard.rs`, `app.keyboard.down` / `up`): the modifiers held, which `press_payload` and
  hover events carry; a drag's press is a full press payload (its start in the pressed view), and the mouse's drag
  presses at once even in a scroll view. On Linux the agent holds them for its simulated
  pointer (`input::hold`); other real targets refuse.
- `press_key` (`headless/keyboard.rs`, `app.keyboard.press`): the keystroke as `nsh`'s `keymap` parses it for the
  environment's OS; on every environment (a hardware keyboard: phones and tablets have one too) the root's keymap
  (`MountItem::Keymap`, `Screen::keymap`) finds the binding that fires where the focus is, among the focused
  window's and those of no window (`Keymap::find_in`), and the root hears `KeyCommand`; then, on every platform but in a
  terminal, whose host delivers its own (`Headless::delivers_raw_input`), the focused view hears `KeyDown`, which the
  core bubbles, and nothing below runs for a key a rule captures (`Headless::captures_key`). `KeyUp` comes last, after
  what the key does below, to the view focused by then (`Headless::send_release`), and also for a keystroke the keymap
  took. iOS and Android do this for a hardware keyboard's keys too, as UIKit and Android report them: iOS sends a held
  key's `KeyDown` once, and no `KeyUp` of a keystroke the keymap took or of a captured Tab; on both a focused input
  keeps every key, where the desktops and the web pass a function key and a single-line input's Tab on to the views
  around it (`Headless::input_passes_key`). Text typed into a view with `onTextInput` sends no `KeyDown`, only `KeyUp`,
  and on Android neither, and does nothing below; focused native content (a web view) hears neither, and on Linux keeps
  every key. Any other key goes on: on a desktop, the application menu (`DesktopCommand::SetMenu`, `Screen::app_menu`)
  chooses its item with that shortcut
  (`MenuItem::find_shortcut`, keeping `MenuAction::fires_while_editing` while an input has the focus) and the root
  hears `Menu`, as the platforms' menus do after the keymap; else, on the desktops (macOS, Windows, Linux), the web and in a
  terminal, Tab / Shift+Tab move the keyboard focus between the stops
  (`Screen::tab_stops`: editable inputs and the views `ViewProps::focus_stop` takes, pressables not
  `focusable={false}` and `focusable={true}` views that take no presses, in tree order, around; only the newest
  dialog's while one is shown over the focus' window, `Screen::focus_scope`, as the platforms keep Tab inside it; on the
  desktops and the web a dialog presented takes the focus off the view under it and gives it back when it goes,
  `Headless::modals_closed`; there a view a batch hides, `visibility: hidden` or `display: none` on it or around it,
  gives the focus up, `Headless::leave_hidden_views`), telling the
  views `Blur` / `Focus` and the view its `FOCUSED` state, and Return or Space presses the view it is on when it takes
  presses (a press of the pointer takes it off; on such a view they reach only the focus' own bindings in the keymap
  above, `Keymap::find_at`, and the application menu not at all), and on the web and Linux Shift+F10 raises `ContextMenu` with no pointer on
  the nearest view around it that listens (`pointerType: null`, at its bottom-start corner); else the focused input takes a character, Backspace or the return key, and
  on the desktops, the web and in a terminal Escape, which it reports (`KeyPress`) and which leaves it (`Blur`), as their
  fields do, so a dialog around it closes on the next Escape; else Escape goes back when there is something to go back from;
- `wait`, `wait_for` / `wait_for_gone` / `wait_until` (until a selector matches, matches no more, a condition on the
  screen holds), `next_change` (one batch or animation frame: what `nsh/test`'s `waitUntil` waits for between calls
  of its JS condition), `next_frame` (on a manual clock: one frame of the clock, `wait_frame`, then a moment for a
  batch; what `waitUntil` waits for between calls there until the frames' time reaches its timeout), `idle`
  (until quiet for a while).

A step first applies the batches that came since the last one (they belong to it), then, on the system's clock, has
the engine run what the step sent (`EngineControl::flush`, again while the batches applied send more back:
`Headless::caught_up`), so an engine slower than the quiet window still finishes a step before the next one acts, and
waits until the app is quiet for 100 ms and no native animation runs that ends by itself (2 s at most); on a manual
clock it asks instead of waiting (below). On the system clock, once the quiet window has passed and a finite native
animation still runs, `Headless::quiet_deadline` lets the driver sleep until the next animation frame, a batch or
the wait's limit. This keeps the engine from being flushed repeatedly between frames. Native animations that loop forever (a
spinner: a loop without `iterations`, `Graph::is_finishing`) run in the background: their values move with the app's
time, and no step or wait waits for them, as a browser's test runner does not wait for an infinite CSS animation. It fails, with the texts on screen (bounded to `nsh_testing::SCREEN_TEXT_LIMIT` characters of rendered output), when it cannot be taken, and when the app threw meanwhile
(`MountSink::report`: an exception that escaped a callback, a bundle that did not load, a stopped VM; an asset's
failure is the log's only). The model keeps inputs' text and edit count as platforms do: a value JS sets for fewer
edits than were typed is dropped. `headless::StubNetwork` (routes by `"<METHOD> <URL>"`, `*` matching any text, others
fail: a `StubResponse`, which may fail the request with `error`, come after `delay`, send its body in `parts`
(each a `clock.at` on the network's clock, counted in `Awaited::on_clock`) and stay `open` (counted in
`Awaited::held` until its task is cancelled or dropped with the app, so a step on a manual clock does not wait for
it), or a `StubHandler` that answers
through a `StubReply` whenever it likes) and `headless::MemoryStorage` (entries given up front) stand in for the
device's services; `RecordingNetwork` keeps the requests a network gets. On a manual clock (`EngineConfig::clock`,
`architecture.md` "Time") the driver moves the app's time: the engine's frame requests set a flag instead of waking a
sleeping thread, and while it is set or a native animation that ends by itself runs, every wait (`pump`) takes a frame at once
(`Headless::frame`: `advance_clock` by a frame's time, the frame, the animator's tick on the clock's time); `wait`,
a long press's hold and scroll frames move the clock by their time, and before each frame of such a move
(`Headless::elapse`) the driver waits for a stub route function's answer still owed (`Awaited::elsewhere`) and runs it
at the clock's present time, so its `delay` and what it sets off count from the frame it was asked in, whatever the
function's real time (`Headless::await_route_answers`; a function that holds its answer past the 2 s settle limit is
waited for once per move); `run_for` / `fast_forward` / `set_system_time` are
the test's (`app.clock`); after `pause_clock` (`app.clock.pause()`, `Headless.clock_paused`) only those and gestures
move it: `wants_frames` is false, so neither settling nor `pump` runs a frame, `wait` passes real time, and
`wait_until` / `next_frame` / `quiet` wait in real time; `fast_forward` then delivers a wanted frame once, at its time; a loop that never ends takes no frames of its own (it would move the clock for as long as
a step or `waitFor` waits), its values move as the clock does; the settle limit is also 2 s of the clock's time; `StubNetwork::with_clock` holds delayed
responses back as the clock's alarms. A step settles without waiting for quiet (`Headless::idle_on_manual_clock`):
`EngineControl::flush` has the engine run what was sent to it and what is due at the clock's time, again while that
queues more (a task's wake, a response answered at once), then answer, after the batches of what ran, whether it is
idle (nothing left queued or due now, no request in flight); the step returns once that answer is idle, the batches
applied brought none, and no frame is wanted. While a request is in flight (its answer comes from another thread: a
handler, the test's JS) or work keeps coming, it waits for 100 ms of quiet as on the system's clock. A bundled file
the engine is reading (`fetch("asset:/…")`, read on the blocking pool; the flush's answer says so, `Net::reading`)
ends by itself in real time: the step waits for it, by the 2 s settle limit at most, and neither the quiet window nor
a stub network whose answers all wait for the clock or are held open ends the step before it lands. While a step
settles on a manual clock, before each frame (an animation it started) it waits for a stub route function's answer
still owed, runs it at the clock's present time and looks at what it set off (`Headless::wait_for_route_answers`).
These waits share 2 s of real time from the start of the settle. After that, the settle's frames run without
waiting for answers. The clock stands still while the step waits, so the time waited does not count against the
settle's own limits. A move (`runFor`) waits the same way before each of its frames, with a deadline per frame.
Work the app hands to other threads that has not woken the engine yet (the app's own file I/O,
a task awaiting a thread) is not
waited for: `waitFor` waits for what it shows. A wait for the screen (`wait_until`, so `waitFor`) moves the clock
a frame at a time
(`Headless::wait_frame`), looking after each frame, by its timeout at most; `FRAME_LOOK` gives work the clock does not
bring (such as a route's JS function) 1 ms of real time to arrive. Once the clock has moved by the timeout, it waits
for the rest of that real-time deadline for work from outside the app. The 2 s settle limits stay, `waitFor` timeouts
remain real time, and quiet detection stays real time. `Headless::set_viewport` and
`set_environment` change the window and the environment while the app runs, as a rotation or a system setting does.

Headless runs play the platform's part NSH's protocol defines, and refuse what only a real platform does
(`headless/mod.rs` `Headless::react`, `go_back`, `answer`; `headless/animation.rs`):

- the native animation graph (nsh-core's `animation`, platform-free) runs frame by frame at 60 Hz while anything animates,
  fed the mount items' animation ops and scroll values, its finished animations reported (`animations_finished`); a
  step is quiet only when no animation that ends by itself runs;
- a back (`Headless::back`, and the app's `Command::Back`) does what `nsh-platform-macos`'s `default_back` does: in the
  newest modal, else the screen, the innermost stack that can go back and is laid out with a size
  (`nsh_core::navigation::shown_in_layout`) pops its top screen (hidden in the model until
  the app removes it, `onDismiss`) or asks it (`preventBack`: `onBackRequest`); else the newest modal gets
  `onRequestClose`, and `onDismiss` when it is `dismissible`;
- dialogs (`Command::Dialog`) are answered with `onDialog` (`id`, `index`, -1 dismissed): by the test's handler, else
  `default_answer` (the cancel button, else dismissed when cancelable, else the step fails); `nsh/test`'s `App` answers
  them after each step itself (`answer_dialogs_myself`), so its JS handler runs on the test file's VM;
- picks (`Command::PickImages`, `Command::PickFiles`) are answered with `onPick` (`EventPayload::Picked`): by the test's files
  (`Headless::on_pick`, `app.onPick`; given as they are, nothing scaled), else cancelled (no files); `nsh/test`'s `App`
  answers them after each step and its dialogs (`answer_picks_myself`), and `app.picks()` lists what was asked; a real
  platform shows its own picker, which the driver does not answer;
- native modules' fakes (`nsh_core::fake::Fake`, which a set registers with `Registry::fake` under a name) are
  installed before each app launches, in place of the device they reach; a test calls one by name with
  `Headless::call_fake` (`app.fake(name, method, args?)`, a JSON answer). `nsh/test` knows no module's fake: their
  names, methods and answers are the module's (`nsh-extra`'s `"nsh-extra/speech"` is documented with `Speech`,
  `"nsh-extra/share"` with `Share`).
  A fake may stand in process-wide, so `Headless` takes a turn for its fakes: apps with other fakes never overlap in
  one process, while apps started with the same fakes (clones of one registry, as one test file's apps) run
  together; fake names are unique across an app's sets (`Registry::merged`);
- the clipboard holds text (`SetClipboard`, `ReadClipboard` answered with `onClipboard`), modals get `onShow` when
  inserted;
- with `TestRun::page_host` (`nsh test`'s `--web-host`, else `nsh.json` `web.host`; `TestRequest::page_host` for an
  app's runner) the web page's host answers `nsh`'s `host` (`page_host.rs`, feature `js`): each app `open` starts
  headless gets a host of its own, started before the engine (`createHost(player)` in a QuickJS context of its own on
  its own thread: timers on the app's clock, woken by its alarms (`Clock::at`), `console` to the `js` log, no imports), `Environment::host` set, and the
  driver hands the root's `Command::HostCall`s to it as their batches are applied (`Headless::on_host_call`); it
  answers each with a `Host` `{ type: "reply" }` event as `nsh.js` `hostCall` does (`ok: false` with the message on a throw, a rejection or
  a value that is not JSON); the root's `Command::HostPost`s go to its `post`, or its `call` without one, as `nsh.js`
  `hostPost` does (`Headless::on_host_post`, the result and failures dropped); `player.hostEvent` sends `Host` `{ type: "event" }`; what it sends before the engine runs waits in
  `page_host::Target` until `attach`, so the app's top-level `host.on` hears it, and the host goes with the app
  (its thread ends when the driver drops its calls). A module that does not load, exports no `createHost` or whose
  `createHost` returns no `call` fails the `open`. A call's timeout (`runtime/host.rs`) is the core's timer, on the
  engine's clock: virtual on a manual clock, real otherwise, as the host module's own timers are. `--target web`'s
  page runs `nsh.json`'s `web.host` (`web::with_page_host`); the other real hosts (`--target`) have none;
- the app runs under what its `nsh.json` declares (`Bundle::with_capabilities_json`: `nsh test`'s compiler and an
  app's runner, `Reply::Js::capabilities`, as `nsh build` writes `capabilities.json`), so headless refusals are a
  device's;
- an app started at a page's address (`Headless::start_at_page`, on `Os::Web`) has the page's browser history
  (`headless/browser.rs`, `Headless::browser`): the driver keeps the entries `nsh.js` keeps (a stack's pages and the
  modals, the root's `SetAppUrl` / `PushAppUrl`), brought to the screen after each batch, and the user's `back`,
  `forward`, `go` and `type_address` report the root's `UrlScheme` events the page reports (`quiet`, `change`,
  `open`); a change to the web's history in `nsh.js` changes it too;
- URLs the app opens (`Command::OpenUrl`) are recorded (`Screen::opened_urls`), never opened, and answered with
  `onOpenUrl` `{ opened: true }`, as a device with an app for every scheme would (`app.openedUrls()`), but
  `{ opened: false }` for those matching the globs of `Headless::fail_open_urls` (`app.failOpenUrls`);
- `Headless::work_counts` (`app.workCounts()`) asks the engine for its core's `WorkCounts` once the messages sent
  before are handled (`EngineControl::work_counts`): ops applied, commits and their mount items (`Core::commit`),
  layouts computed rather than taken from a cache (`LayoutTree::computed`) and texts the text engine measured
  (`MeasureCache::measures`, which no clearing resets). They are always counted, an add each, so a test reads them
  without turning anything on. The Rust `WorkCounts` also counts the layout, text and class style cache hits and the
  list cells handed out to bind (`app.workCounts()` does not carry these yet); a driver on a real platform does not have them (`headless_only`);
- the platform has no eyedropper (`Environment::screen_color` false) until a Rust test calls
  `Headless::on_screen_color(color)`: then `Command::PickScreenColor` is answered with `onScreenColor`, that color (or
  none, a cancel);
- the platform has no file dialogs, file manager or trash (`Environment::file_requests` false: every request fails
  at once) until a Rust test calls `Headless::on_open_dialog(paths)` or `Headless::on_save_dialog(path)`: then each
  `Command::FileRequest` is recorded (`Screen::file_requests`), never carried out, and answered with `onFileRequest`:
  the open dialog with those paths,
  the save dialog with that path (none, a cancel), opening, revealing and trashing with success;
- the embedding app is the test's (`EngineConfig::host`, `Headless::host`): `open`'s `host.params` are the launch
  parameters, `host.handlers` the channel's handlers (`module.rs` `host_setup`: a value answers at once, a function's
  calls go over a channel to `RouteServer`, which `serve` answers on the test file's VM while a step runs, as a route's
  function; each call and post the handlers get is recorded for `app.host.calls()` / `posts()`), and
  `app.host.send` is `Headless::send_host_event`, a step;
- `open`'s `modules` are stand-ins on the same channel (`HostChannel::fake_module_export`, read by the app's VM
  through `HostBridge::module_fakes`): when the VM makes a native module's exports (`nsh-js` `modules.rs` `init`,
  `host_module`), a faked export or member (`Export.member`, and a flat default module's object member) becomes the
  stand-in (`host_channel.rs` `stand_in`): a value, a function returning it, or a function whose calls cross as
  `HostBridge::call_module_fake` of `<specifier>#<path>`, its arguments a JSON array, without the `host` capability's
  check or a time limit, answered by the test's function like a handler's. Their handlers
  (`HostChannel::handle_module_fake`) are kept apart from the embedding app's: `host.call` never reaches them, and
  they leave the channel unconfigured, so `host.available()` and a page host (`web.host`) stay as they were;
- images are not loaded: an image's size (`ImageInfo`) is answered with an error, as a failed load (a `TextView` asks
  for the sizes of its images); an image or files on the clipboard fail the step that asked (`Screen::take_unsupported`).

Rust tests use the driver directly: `nsh_testing::start` (the engine with its frames, the batches to the caller),
`Screen` (texts in tree order, the commands sent since the last `clear_commands`, `press_target`, `matches`,
`input_text`, `match_texts`) and `Headless`.
`EngineConfig::new(app)` is the phone-sized config the tests start from. The features add the rest in layers, so a
Rust app's tests link neither the bundler nor QuickJS: `js` is `nsh test`'s side (below), `bundle` builds a TSX entry
against given sets in process (`compile_tsx`, `tsx`, `compiler`).

## `nsh test`

Tests are TypeScript (`*.test.tsx`, `*.test.ts`) importing `nsh/test`, a UI set written in Rust in `nsh-testing`
(`module.rs`: `test`, `open`, `expect` and the classes `App` and `Expectation`, `#[module]` / `#[class]`, so its JS face
and `.nsh/types/nsh/test.d.ts` are generated like any set's; the CLI declares it for every app, `init::write_types`).
Only the engine of a test file serves it: an app's bundle cannot import it (the bundler knows no such module there).

`nsh_testing::run_file` runs one test file (`run.rs`):

- It writes an entry for the file in `<app>/.nsh/test/` that imports it and then calls `run` of the internal set
  `nsh/test/runner`, at the file's path in the app (`src/core/typing.test.ts` → `src/core/typing.test.ts.run.js`;
  in a `TestRun::work_dir` outside the app, below the nearest directory holding both, or one named by a hash of the
  file's directory: `run.rs` `entry_path`), so parallel runs of same-named files never share one. Before `run` (and
  after the file's top level, which its import runs first), the entry makes the VM's `performance.now()` read
  `nsh/test/runner`'s `performanceNow` (`Session::performance_now`: the newest open app's manual clock since the app
  started, its own `performance.now()`; on a host, `--target`, the headless-only error), falling back to the system's;
  `Date` and `performance`'s other members, `timeOrigin` included, stay the system's. It builds it
  through `TestRun::compile` (`Entry::TestFile`: the app's sets plus `nsh_testing::test_sets()`). The file's source
  map gets its sources relative to the current directory, so failures name `App.test.tsx:12:5`.
- The test file runs on an engine of its own (the VM). As it loads, `test`, `describe`, the hooks and the variants
  (`test.skip` / `only` / `todo`, `describe.skip` / `only`: modules named `test` and `describe`, whose functions are
  the functions' properties, `docs/dev/components.md`) declare a tree of `Suite`s in a thread-local of the VM's
  thread (`describe` calls its body at once, inside the declaration); `run`, a task, takes it (from then on a
  declaration throws) and walks it as Jest does: a block's `beforeAll` hooks once before its first test that runs,
  each test with the `beforeEach` hooks of its blocks outermost first and their `afterEach` hooks innermost first, then
  the block's `afterAll` hooks. Each body and hook is `Callback::call_async_traced` (what was thrown with its stack)
  bounded by its timeout (30 s unless given). A failing `beforeAll` fails its block's tests, an `afterAll` is reported
  as `<block> › afterAll`; `.only` anywhere in the file skips the tests outside the `.only`s. The apps are closed by
  marks (`Session::close_apps_since`): a test's after its `afterEach` hooks, a block's (opened in `beforeAll`) after
  its `afterAll`. `app.clock` is `null` without a manual clock. Each result (`TestStatus`: passed, failed, skipped, todo; named after its blocks, `a › b`) goes over a
  channel to the caller, who symbolicates the stack with the test file's map.
- The VM's calls reach the run through the process's current `Session` (one test file at a time in a process, under a
  lock): the test file's directory, the app's sets, the compiler and the apps the running test opened.
- `open(entry, options)` builds the entry (`Entry::App`, once per run) and starts it on a `headless::Headless` of its
  own (`StubNetwork` from `options.network`, or `UreqNetwork` for `"live"`, behind a `RecordingNetwork` for
  `app.requests()`; `EngineConfig::refuse_connections` set to `failure::refuse_connections` unless `"live"`, so `net`
  sockets and both WebSocket APIs fail with `ERR_NSH_TEST_NETWORK` after their capability checks, as `System::
  check_connection` says; `MemoryStorage` seeded with `options.storage`; the viewport, safe area, color scheme, locale,
  reduced motion and OS), on a blocking thread; `App`'s async methods are the driver's steps, run there too, and its
  synchronous ones (`texts`, `shows`, `value`) read the screen after `catch_up`. A route's JS function stays on the
  VM: its `StubHandler` sends the request and its `StubReply` over a channel (`RouteServer`), and `serve` answers them
  while the step that is waiting on the blocking thread runs (`open`, each step, `waitUntil`), so a request made in a
  step is answered within it, when its function answers within 2 s (`ANSWER_WAIT`, the headless driver's own limit). The
  step itself runs on meanwhile, and an answer held longer is owed (`RouteServer::owed`) and passed on in a later step;
  `nsh/host` and module fakes are answered the same way. A function that throws fails the request and the step it throws
  in. With
  `TestRun::trace` every app observes its batches and prints them under their step (`print_batch`).
- `expect` checks values as Jest does, in Rust over the VM's values (`values.rs`), never through JSON: the value it was
  given and each matcher's argument are kept as JS made them (`Kept`, a value `JsHost::retain` keeps, as
  `Callback::settling` keeps a promise), and a matcher returns a `Check` that compares them as its result goes back to
  JS, where the host is at hand (an `async` matcher's once what it waits for settled). `toBe` is `Object.is`
  (`JsHost::same_value`); `toEqual` is Jest's recursive equality (`values::equals`: objects of one class by
  `JsHost::class`, own enumerable properties with `undefined` ones as missing ones, dates by time, regular expressions
  by source and flags, maps and sets by their entries through `JsHost::iterate`, buffers and typed arrays by their
  bytes, `JsHost::buffer`; values inside themselves by the pairs being compared); `toMatchObject` uses it for its
  leaves; `toContain` is `===`. A `RegExp` given to `toMatch` or `toThrow` runs on the JS engine (`text.search(re)`
  through `JsHost::invoke`). `rejects.toMatchObject` compares what was thrown as `Exception::thrown` holds it (its own
  properties with its `name` and `message`), made a JS value again. Failure messages show values as `values::show`
  writes them (compact JSON, with `undefined`, `NaN`, dates, maps, typed arrays and classes as JS would write them),
  bounded to `nsh_testing::SCREEN_TEXT_LIMIT` characters (around the first difference when two values are
  shown) so a long value cannot flood the message.

`crates/nsh-cli/src/test.rs` finds the test files (a directory's, outside hidden directories, `node_modules`,
`target` and what Git ignores, through the `ignore` crate), prints a line per test (a failure with its message, its frames in the test file and the texts on screen,
bounded to `nsh_testing::SCREEN_TEXT_LIMIT` characters of rendered output with the rest counted; `-v` shows the
terminal's all, the JUnit report is always cut),
writes a JUnit XML report with `--junit` (`Tally::junit`) and fails when any test failed. Given a directory of an
app with Rust crates, it first runs `cargo test --no-fail-fast` for each crate in that directory, in the crate's own
directory (`test::cargo_test`), and parses libtest's output (`cargo_test_results`: the test targets by their
`Running` / `Doc-tests` lines, each `test <name> ... ok | FAILED | ignored`, a failure's `---- <name> stdout ----`
block as its message) into `TestResult`s shown and counted with the test files' (without a time: libtest prints none);
a failed run with no failed test (the tests do not build) counts as a failure of the crate, with Cargo's output. With
`--target` the crates' tests do not run (they run on this machine), and a directory with crates and no test files is
tested by `cargo test` alone. Given an app's entry, it writes a test file in `.nsh/test` that opens the entry on the
network, waits 1.2 s (the engine's idle collection runs first, so retention bugs show up) and runs what standard input
holds; with `--trace` that is the headless trace of the app: every batch under its step and each commit's timings
(the engine's `trace`, `nsh::perf` lines).

An app this command line serves runs in its process (`TestRun::compile` builds with the CLI's sets). An app with Rust
crates of its own runs in its headless runner (`.nsh/rust/test`, `nsh_testing::runner`, `runner.rs`), which links the
app's crates and `nsh-testing` without its feature `bundle`: no bundler. `nsh` starts it with a `TestRequest` (JSON) as
its argument. The runner checks protocol version 5 and `BYTECODE_VERSION`. Its `TestRun::compile` asks `nsh` to build
each entry (`RunnerMessage::Build` on its stderr, one JSON line), `nsh` writes the bytecode and source map into
`.nsh/test/build` and answers with a `Reply` on the runner's stdin, or `Reply::Root` for a Rust app's `nsh.json` (or its
directory): the runner then makes the app's root (`app_root()`), so `open(".")` starts a Rust app. Results, file
failures and log records come back as `RunnerMessage`s; batches of `--trace` go to the runner's stdout, which is
`nsh`'s. On a real platform (`--target`) such an app's tests run in `nsh`'s process like any other's, and its apps in
the development hosts built with its crates (`runtime::test_host`, `test_web`, `test_android`: a Rust app's too, whose
runners have no dev server client). A Rust app's hosts know its root (the platforms' `set_root`, Android's `root!`, the
web runtime's `rust_app!`); for its `nsh.json` the test session's server publishes no bundle but
`DevServer::publish_root` (`ServerMessage::Root`, after the test's setup), and the host runs the root.

For `--coverage`, `TestRequest.coverage_root` gives the absolute app directory to use for source paths.
The runner sends a `RunnerMessage::Coverage` snapshot when a test or app VM retires. The CLI merges the snapshots
and writes `.nsh/coverage/lcov.info` after the test summary, even if a runner exits with an error.

`--trace` on a real platform is the host's: the test's setup says so (`DevServer::set_test_trace`,
`ServerMessage::TestSetup`'s `trace`), the host's engine runs with `EngineConfig::trace` (`Model::set_up_engine`), so
its commit and event timings come as its log lines, and the agent's `Model::apply` sends each batch's items, formatted
as headless runs print them (`trace.rs`), as a `ClientMessage::Trace`, before the outcome of the step it came in. The
test's side prints them under the step `Remote` took last (named as `Headless` names its steps).

### On a real platform (`--target`)

`nsh test --target <platform>` runs the apps tests open on the platform's development host (`macos`, `linux`,
`windows`, `gpui`, `tui`, `web`, `ios`, `android`); `--fps` (macOS, Linux, Windows and iOS) has the host log its performance
monitor's readings once a second, shown with `-v` (`docs/dev/linux.md` "Performance", `docs/dev/windows.md`
"Performance"). `App` drives either kind
of app through one trait (`driver.rs` `Driver`): `Headless`, or `Remote`, which turns each step and query into a
`nsh_dev::protocol::TestStep` for the host (`TestRun::host`, a `StartHost` the CLI makes: `nsh-cli/src/test_host.rs`).
For each `open`, the CLI builds the entry, starts a dev server of its own in a test session
(`DevServer::test_session`: its hello says `test`), publishes the build and starts the host with `--dev-server`,
`--window-size` and a fresh `--data-dir`, removed after it. The macOS host also gets `--display`: the display
`nsh test --display <n>` names, else `secondary`, which centers its windows on the first display of `NSScreen.screens`
besides the primary one whose frame is not the primary's (a mirror's is), the primary one when there is no other
(`AppOptions::display`, `WindowDisplay`), so a run keeps off the screen in use; `nsh run` opens on the main display
unless `--display` names one. It gets `--keep-window-size` too (`AppOptions::keep_size`): AppKit shrinks a window
taller than its screen when it shows it, and a test's window keeps the size the test opens it at on any display. The
GPUI host gets both as well (`test_host::opens_on_a_display`): its windows open centered on that display
(`docs/dev/gpui.md` "Checking a change"). And the macOS host
gets `--background` unless `nsh test --foreground` (`AppOptions::background`): the app's activation policy is
`Prohibited` (an `Accessory` app is not guaranteed to stay inactive as its window comes up), so the host does not make
it the active app, which is meant to leave the keyboard with the app the user types in; its window is ordered in
without becoming key and the agent does not wait for activation (`MacNative::activate`; nor with `--foreground` while
the screen is locked, which never lets the app become active: tests run there as unlocked, `docs/dev/macos.md`
"Checking a change"). It gets `--activation-policy` too when nsh.json's `macos.activationPolicy` is not the default
(`MacosConfig::host_args`, as under `nsh run`): `--background` takes precedence, so the app runs with its policy under
`--foreground` (`docs/dev/macos.md` "Activation policy"). The Windows, GPUI and Linux hosts get `--background` too
unless `--foreground` (`test_host::runs_in_background`): their windows neither take the focus nor come to the front,
and the window that would have the keyboard reads as focused to the app. On Linux that holds where a user may type on
the display, and the agent's keys go to the widgets; on a virtual display (Xvfb, CI) the app runs as in the
foreground (`docs/dev/windows.md`, `gpui.md` and `linux.md`, "Checking a change"). Linux has no `--display`: Wayland
does not let an app place its windows. A left button press into a web view of the inactive app goes
to the `WKWebView` directly (`agent::mouse`), since AppKit gives an inactive window's first click only to views that
accept the first mouse. A window that is not the
key window gets keys from the agent directly (`synth::key_event`): the app's key monitors (`nsh/keymap`) first, then,
for a Command key the window's own key equivalents, and for any key the main menu's item for it (`synth::key_equivalent`:
Select All, Undo, an app's own item, Control and function-key shortcuts too), sent as the application sends them for its
key window, which the app has none of: an item with a target (the app's own menu items) to its target, any other down
the window's responder chain from its first responder; a Command key nothing took goes to the application, as before.
Presses go to the app's views as in the key window: AppKit gives a left press in a window that is not key only to a
view that accepts the first mouse, and a hidden title bar's toolbar view, over the content's top, does not, so the
host's window (`NshWindow`) hands a press the title bar would only take to make the window key to the content's view
under it, with its drags and release.
An item is not checked for being enabled (AppKit validates against the key window's responders:
with none every item reads as disabled): the app's disabled items have an action nothing answers. The macOS host's
checks of this are `crates/nsh-platform-macos/tests/host`
(`nsh test crates/nsh-platform-macos/tests/host --target macos`, also with `--foreground`).
Synthesized input is
window-relative on macOS (posted `NSEvent`s carry the window's number and a window point; wheels a location that
makes their window point the agent's), so the tests run the same on any display. A host whose hello says `tests` takes steps:
`DevServer::step` sends a `ServerMessage::Step` with an id to the test host that connected last and blocks for the
`ClientMessage::StepDone` with that id; a host that leaves fails its waiting steps.

**Headless (`--headless`, `nsh test --target` and `nsh run`).** The platform's own host, with nothing of it on this
machine's screen and nothing left running after it. Headless is how the host is started, never another renderer: the
windows, input and pictures are the ones a run in windows has, so a test passes in both or in neither. Each platform
does it where the system allows it:

- macOS (`nsh_platform_apple::headless`, the AppKit and the GPUI host): every window's level is kept below the desktop
  picture's and its `occlusionState` reads as visible, so it draws at full rate; `docs/dev/macos.md` "Headless".
- Windows (`nsh_platform_windows::headless`): a thread hook cloaks every top-level window before it shows;
  `docs/dev/windows.md` "Headless". GPUI's windows get an empty region instead (`nsh_platform_gpui::headless`,
  `docs/dev/gpui.md`).
- Linux, GTK and GPUI: the CLI starts one Xvfb for the run (`headless::VirtualDisplay`) and gives the hosts its
  `DISPLAY`, without `WAYLAND_DISPLAY`. The hosts have no flag for it.
- iOS: a simulator in a device set of NSH's own (`headless::Simulator`), which no Simulator app shows, made like the one
  `--device` names. Every `simctl` call goes through `Simulator::simctl`, which names the set.
- Android: an emulator with `-no-window` on an AVD of NSH's own (`headless::AndroidDevice`), started from its snapshot
  and quit through its console so it saves one. A connected device `--device` or `ANDROID_SERIAL` names is used as it is.
- `web` and `tui` show nothing either way; `nsh test` without `--target` too. The flag is accepted there.

The devices live in NSH's cache directory (`headless/simulators`, `headless/avd`) and runs at the same time take one
each (`headless::Slot`, a file lock the system releases with the process). What a run starts registers with
`headless::OnStop` as it starts, not once it is ready: Ctrl-C and SIGTERM stop it, a boot under way too, and so does the
end of the command (`stop_all`), whatever a timed-out test still holds. A test's desktop host ends with a killed `nsh` too
(`quit_with_parent` on macOS, a job object on Windows, the display's end on Linux); a device a killed run left is taken
over by the next one. `--headless` implies `--background`, and does not
go with `--foreground` or `--attach`.

**Time limits.** A test's 30 s do not count the time `StartHost` takes (`run.rs` `Starts`): launching an app in a
simulator that just booted can take longer, and a start has limits of its own (`LAUNCH`, `CONNECT`).

**Attached sessions (`nsh test --attach`).** A developer's `nsh run` window can get into a state a fresh test run
never reaches (a long session, many hot updates), and an agent cannot see that window. `--attach` takes the same steps
there. `test_attach.rs` finds the session: the port `--attach=<port>` gives, else the `dev-sessions/*.attach` files
whose server answers (the app's `.app` decides between several). It connects to `ATTACH_PATH` (`/attach`) with
`nsh_dev::Attachment` and sends `AttachRequest::Hello` with the token. The server answers `AttachReply::Hosts`: every
connected host, with whether it takes steps. Each `AttachRequest::Step` names a host and waits for its
`AttachReply::StepDone`. The server runs it through `take_step`, as `DevServer::step` does for a test session. The
CLI picks the host `--device` names (exact name, then platform as `--target` names it, then part of the name), else
the steps-taking host that connected last. The test runs as under `--target` (`StartHost` returns an `AttachedHost`
whose `Quit` does nothing, so closing the app leaves it running). `HostTarget::attached` makes `open` refuse every
option that sets an app up (`failure::unsupported_attached`, `ERR_NSH_TEST_UNSUPPORTED`). Given a directory or an
entry, `--attach` takes the steps of standard input with `open(entry)` and no 1.2 s wait (`steps_file`). Flags that
set an app up (`--target`, `--trace`, `--fps`, `--display`, `--foreground`, `--headless`, `--browser`, `--web-host`) are refused.

The security boundary is this machine's user. `/attach` sits behind `addresses_only` (an IP or `localhost` `Host`).
`attach_upgrade` takes only loopback peers (`ConnectInfo`, `into_make_service_with_connect_info`) and no `Origin`,
so no web page connects, the server's own included. `serve_attach` compares the token in constant time and refuses
a session without one (`DevServer::test_session` sessions, servers given none). It refuses `TestStep::Quit` as well.
A host takes attached steps when its hello says `attach` (`HostInfo::attach`) and the server's hello says `attach`
(a token is set and it is no test session); the client then emits `DevEvent::Attachable`. `Tester::with_attach`
starts the model and the agent's worker on it, through the host's `attach` closure: it attaches the model to the
surface as a test does, but changes nothing of how the app runs. On macOS `Surface::testing` is a flag of its own,
set only by a test session: it decides the lifecycle, reduced motion and the filter of the user's input. In a
development session the engine keeps its content culling (`Model::engine_started` turns it off only under a test's
setup). So the steps see the views the app made, and a row far down a long list is found after a `scroll`. A model
in a development session sees reloads: `Model::engine_started` gives a restarted engine a fresh `Screen` that keeps
the viewport and system bar (`Screen::restarted`). It keeps the latest 64 errors for the next step (`KEPT_ERRORS`),
since no step may look for hours. The macOS (AppKit), Linux (GTK), Windows, GPUI and iOS hosts take attached steps. The
others say `attach: false` and are listed as taking none; the web page's hello has no `attach`. The cost is the model's: each
batch applied to a `Screen` once more on the main thread, in development hosts only.

The host's side is `nsh_testing::agent` (feature `agent`: no QuickJS, no network; the dev hosts link it). Its
`Model` keeps the headless driver's `Screen`, fed every batch the surface applied and every error the app reported,
so selectors resolve the same everywhere; the `Agent` takes each step on a thread of its own: it resolves the
selector on the model, scrolls the view into view when it is not (the innermost scroll view around it, inside the modal it is in, that
hides it and can still move it, a gesture at a time: one already at the end a gesture would move it towards,
`Native::scroll_room`, is not dragged past it, where a pull to refresh starts or a page sheet closes; a view under
what draws over a scroll view's edges, `Native::scroll_insets` (on iOS a system bar over it, a transparent header or a
tab bar, and what its content inset keeps clear, the keyboard's room), is hidden as one outside it is, the gestures land clear of those edges, and
one left under them fails the step as covered rather than being pressed there; on a touch screen the finger lands clear of the views inside that take a drag themselves,
`Scene::drag_takers`: responders and pans, whose app would answer, a moment later, whether the scroll view keeps
the gesture; it lands at the scroll view's middle, and after a gesture that moved nothing (what is there scrolls by
itself, a text area, or the gesture was undone) a quarter of the way from the edge the finger moves away from, where
it has the most room, then a quarter of the way from the other; between gestures it waits only for the view to stop
moving, `Agent::stopped`, and once it is in view for the app to settle, so a page that is never quiet, a ticking
timer, costs one settling per step rather than one per gesture), asks the platform where it is (`Native::bounds`, where
the view is drawn: its transforms included, a thumb centered with `translate(-50%)` pressed on its middle, as the
platform's hit testing finds it; macOS maps through the views' layer transforms, which AppKit's conversions leave out; a span of a text (`Scene::span`) is pressed on its
characters' first line, `Native::text_bounds`, the rectangles each platform highlights a selection with, and the
platform's own hit testing gives the press to the span; a press of a view inside the one that takes it, a cell's
text in a row, lands on the match's middle, `Scene::match_inside`, as headless; before it acts, `Native::covered` asks
the platform's hit testing whether something the system draws over the app, a navigation or tab bar on iOS, would take
the press, and the step fails as covered if so) and acts there with synthesized input
(`Native`: press, long press (on a manual clock, once the finger has landed, the agent moves the clock by the rest
of the hold, as the headless driver's hold does: a hold the app times itself, a touch screen's `ContextMenu`, comes
due), scroll, drag along `agent::drag_path` after resting `agent::LANDING`, typed keys,
the mouse's secondary button (`right_click`), the open context menu's items chosen or the menu closed
(`choose_menu_item`, `close_menu`: macOS's tracking `NSMenu`, run from the run loop rather than the main queue so the
agent's calls and the app's batches go on while it tracks; Windows' `TrackPopupMenuEx` ended with `EndMenu` and the
chosen item carried out after; GTK's popover with the item's action's work done and the popover popped down; GPUI's
menus of its own; the web, whose `Menu.popup` is the app's own UI, has none), the mouse's hover (`hover`, when
`Native::mouse`: macOS hands the move to the surface's input, as AppKit gives posted
moves to the first responder only), keystrokes (`press_keys`: macOS's posted key events, Windows' and GPUI's key entry points with
`keymap::Key::virtual_key`, the web's CDP key events (printable keys carry their physical code, modifiers and US-layout
text, so shortcuts get the key before a field types it), Linux's XTest key events under X11 / Xvfb (GTK shortcut
controllers, focused widgets and input methods handle them; without XTest the agent uses widget signals and calls
the bindings directly, `docs/dev/linux.md` "Checking a change"); iOS's IOHID keyboard events (`synth::key`, modifiers down first) that UIKit takes as a
real keyboard's, Android's `KeyEvent`s handed to the window's root view as its input stage hands them over),
`back`, dialogs, screenshots, the window's size and appearance),
then waits until neither a batch came nor a native animation that ends by itself ran for 100 ms (`Native::animating`:
the graph's `Animator::finishing`, so a spinner looping forever does not hold every step for 2 s, and on macOS a view's
transitions but not its keyframes repeating forever, `animate-ping`'s or `animate-spin`'s, which have no `Live::deadline`; 2 s at most; the web's page counts its own
finite animations too: a screen sliding in; Android counts a scroll view drawing, as its overscroll stretch relaxes
without moving a view, and a touch then only catches the stretch) nor a window of the app's own was opening
(`Native::opening`: on macOS a new window stays hidden until a batch laid out at its size is in, 250 ms at most, and
AppKit gives a window that is not visible no mouse events, so a press sent before it shows would be lost; on Linux it
stays hidden until the commit after the one that opened it is mounted, 150 ms at most, and its views have no place on
screen to act on until then). `Native`'s calls do their work
on the platform's main thread and return when the input is posted. A screenshot (`TestStep::Screenshot`,
`WindowScreenshot`) first settles as an action step does (`Agent::settled_unless_still`), so it shows the end of a
finite transition rather than its first frames. Screenshots come back as base64 bytes: PNG
on graphical targets, versioned UTF-8 Cell JSON on `tui`. The test's side saves them, as the host may run on another machine. `app.window(id)`'s steps (`TestStep::WindowState`, `PressWindowClose`, `WindowScreenshot`) name a window of the app by its id; the agent finds its root node in the model (`Scene::window_root`) and asks the platform (`Native::window_state`, `press_window_close`, `window_screenshot`), and `Native::target_window` names the window each step on a view acts in. Their defaults name the first app window (or no window), so a platform starts with the app's declared windows and adds `Window.open`'s. `open`'s manual clock reaches the host in the
test's setup (`TestEnvironment::clock`, its start in Unix milliseconds): `Model::set_up_engine` starts the engine on
`Clock::manual(start).with_frames()`, and the host hands the started engine back (`Model::engine_started`). The
test's `clock` steps are `TestStep::Clock` (`ClockChange::RunFor`, `FastForward`, `SetSystemTime`, `Pause`, `Resume`;
the web's `SceneQuery::Clock`, after which the page pumps its engine), which `Model::move_clock` takes as the headless
driver does, through `EngineControl::advance_clock` (`Pause` and `Resume` through `EngineControl::hold_clock`: held, the
display's frames no longer move the clock, and a frame the app asks for waits for the test's next move of it); `wait`
moves the clock by its time too (`driver.rs`'s `Remote`), not while held, and
the agent's waits move it as the headless driver's do: `TestStep::WaitFor` a frame (16 ms) at a time between its
looks (`Agent::next_frame`: `Scene::move_clock`, then `FRAME_LOOK`, 2 ms, for a batch), by its timeout at most,
failing once as much real time passed too, and `waitUntil` takes `TestStep::NextFrame` between calls of its
condition (`Remote::next_frame`), counting the frames against its timeout the same way. `Scene::manual_clock` tells the agent: the model knows its setup, the web's
`RemoteScene` is told by `nsh` (`RemoteScene::with_manual_clock`, from the test's environment). A
clock that moves with frames (`Clock::moves_with_frames`) is the display's pace on a real platform: each frame the
platform shows moves it to a frame after the last (`nsh_core::time::FRAME`, 1/60 s) before it runs, and while the
engine moves it (`Driver::advance` with `frames`) the frames the app waits for run on the way, a frame apart, as a
headless display's do; the platform's own animations run in real time, as do stubbed responses' delays (the test's
side holds them, outside the app's clock). While a test holds the clock (`Scene::clock_held`) the agent's waits move it no more, and settling does not wait for the animations, which stand: on Windows, Linux and macOS
the surface times them by the engine's clock meanwhile (`Surface::clock`; Linux and macOS leave image fades and
animated images on real time, macOS's being Core Animation's own; macOS's real-time timers, a scroll offset's commit
and the pointer's repick, keep real time too), and lets them go on from where they stood once
the hold ends (`Model::take_release`); the other platforms answer `clock.pause` with an error. `open`'s locale, reduced motion and safe area, when it gives them (a
default value too: `Launch` keeps them optional, so a test's `reducedMotion: false` or zero insets hold on a device
set otherwise), and its text size (`TestEnvironment::font_scale`, 1 unless the test gives one, none
with `--attach`, so a desktop's text size setting does not change a test's layout), reach the
host in the test's setup (`TestEnvironment`, `DevServer::set_test_environment`) and its engine pins them
(`EngineConfig::pinned`, `EnvironmentPins`: applied to every environment the platform reports), and a color scheme
it gives (light too) is a `TestStep::SetColorScheme` once the app rendered; its clipboard is the
test's (`EngineConfig::clipboard`: the core serves the app's clipboard commands from a `ClipboardBackend`, here a
`MemoryClipboard` the agent's model keeps, which `app.clipboard()` reads), so the machine's is never touched. The
test plays the embedding app there too, through the view's own channel (`Model::set_up_engine` on `config.host`):
`open`'s `host.params` arrive in the setup (`TestEnvironment::host_params`), `app.host.send` is
`TestStep::HostSend` (the model's `send_host_event`, then the agent settles; the web's page answers
`SceneQuery::HostSend`), and the channel's URL handler records each URL the app opens and takes it, so nothing
opens (`TestStep::OpenedUrls`, `SceneQuery::OpenedUrls`). `host.handlers` and `modules` run headless only: the calls would
need the test's functions over the dev server. `open` checks its options against the target before it starts a host
(`run.rs`'s `check_launch`, against `TestRun::target`, a `HostTarget` the CLI makes: `test_host::host_target`), so
no option is dropped: `width` / `height` where the app fills a device's screen (iOS, Android: `HostTarget::sized`
false), a `platform` of another kind of device than the target's (`HostTarget::platform`, GPUI's the machine's
desktop: a desktop's `platform`, the way a test asks for a mouse and keys headless, runs on every desktop and the web
as the target's; `ios` and `android` only on their own), `host.handlers` and `modules` reject with `ERR_NSH_TEST_UNSUPPORTED`
(`failure::unsupported`), naming the option and the target.
Every other option reaches the host (storage, routes, the environment, the clipboard, a manual clock, `host.params`).

Routes and storage reach the host through the dev server (`HostOptions`, `DevServer::set_test_storage` and
`set_test_network`). Before the first bundle, the server sends the test host a `ServerMessage::TestSetup` with the
seeded storage; the host's `Tester` hands it to `Model::set_up`, and `Model::set_up_engine` starts the engine on a
`MemoryStorage` holding those entries and on `agent/forward.rs`'s `ForwardNetwork`. Each
request the app makes goes back as a `ClientMessage::Fetch` with an id (`FetchCancel` when the app drops it); the
test's side answers it from its routes (`protocol::TestNetwork`, `run.rs`'s `HostRoutes` over the same
`StubNetwork` headless runs use, recording every request for `app.requests()`) with `ServerMessage::Fetch` replies:
`Head`, `Data` (base64) and `End`, or `Failed`, or `Pass` for `network: "live"`, when the host's own network makes
the request. Sockets and WebSockets never cross: `TestEnvironment::live_network` says whether the test lets the app
reach the network, and without it `set_up_engine` sets `EngineConfig::refuse_connections` as headless runs do. On the
web the realm's global `WebSocket` is the browser's, so `testing.js` puts one in its place that asks the engine first
(operation 1010, `System::check_connection`) and, refused, fires `error` and `close` (1006) as nsh-js' does.
`app.storage()` asks the host (`SceneQuery::Storage`). The web's page takes both through `dev.html`
(`player.testSetup`, `testFetchReply`, and `onTestSend` for its requests).

Terminal (`nsh-platform-tui`, feature `dev`): the CLI accepts `--target tui` and starts `nsh-tui-host --headless`
with null stdin. The host selects ratatui's in-memory `TestBackend` before terminal setup and runs the ordinary
surface loop. `--window-size` carries `open`'s point viewport, rounded up to whole Cells; `nsh.json`'s
`tui.pointsPerCell` sets the scale. The dev session attaches the test Model before loading the bundle, and the
private `TuiNative` sends requests to the view's inbox. Render applies batches and draws before servicing requests;
synthetic pointer, key, wheel and paste events go through `AppView::handle`. `app.screenshot("cells.json")` returns
and saves UTF-8 JSON with `format: "nsh-tui-cells"`, `version: 1`, Cell `width`/`height` and `rows[y][x]` holding
`symbol`, `fg`, `bg`, `underline`, and ordered `modifiers`. See [the terminal backend](tui.md#platform-tests-and-cell-screenshots)
for the encoding and the current interaction boundaries. The same tests run with redirected standard streams:

```sh
./target/debug/nsh test examples/counter --target tui
./target/debug/nsh test crates/nsh-tui-host/tests/fixtures/agent --target tui < /dev/null
```

macOS (`nsh-platform-macos`, feature `dev`): `agent.rs` implements `Native` with `synth.rs`'s posted mouse, trackpad
and key events, `NSView` frames converted to the content's top-left points, `NSAlert`
buttons pressed by title (`system::answer_dialog`), and the content view cached into a PNG; `dev.rs`'s `Tester`
attaches the model to the surface on the server's test session (before the first bundle) and starts the agent's
thread. GPUI (`nsh-platform-gpui`, feature `dev`): `agent.rs` on GPUI's main thread, input through the handlers real
input goes through (`synth.rs`), back the mouse's back button, dialogs pressed at their buttons' laid-out middles
(`docs/dev/gpui.md`). Linux (`nsh-platform-linux`, feature `dev`): input through `input::simulate` and the focused
GTK field's own signals (GTK 4 takes no made-up events), dialogs' `GtkButton`s clicked, screenshots rendered
offscreen (`docs/dev/linux.md`). Windows (`nsh-platform-windows`, feature `dev`): input at the input module's entry
points as on GPUI, screenshots captured with `PrintWindow` (`docs/dev/windows.md`). iOS (`nsh-platform-ios`,
feature `dev`; `nsh-cli/src/test_ios.rs`): the CLI installs the host in a simulator (the one `--device` names, else a
booted one, else the newest iPhone; the Simulator app opened behind the app in use, where `nsh run`
brings it to the front: `run::SimulatorWindow`) and launches it per `open` with `--dev-server` and a fresh `--data-dir` (the
simulator shares the Mac's network and files). As `nsh run --target ios` and
`nsh package --target ios-simulator --run` do, it passes the app the variables of its environment that the app's
`capabilities.process.env` declares (`run::simctl_app_env`), so `process.env` reads them as on the desktops, whose
hosts are the CLI's children; the paths the simulator sets for its apps (`HOME`, `TMPDIR`, `PATH`, ...) keep the
simulator's values. Touches are IOHID digitizer events handed to UIKit
(`-[UIApplication _enqueueHIDEvent:]`, with IOKit's and BackBoardServices' functions looked up at run time,
`synth.rs`), so UIKit makes the `UITouch`es and runs hit
testing, gesture recognizers and scroll views as for a finger: a press is a finger down and up, a scroll a drag kept
inside the scroll view that rests (trembling a fraction of a point) before it lifts, so it ends without a fling; a tap
that lands in a text input also gives it the focus (made touches leave the first responder where it was, as UI test
tools know). Typing goes through the software keyboard's input manager (`UIKeyboardImpl.addInputString:`, a key at
a quick typist's pace), which asks the input's delegate first (`maxLength`, a controlled value), as the keyboard does.
Back swipes a presented sheet down; else, while the app listens to going back (an overlay's `onCancel`: a menu's
sheet, whose backdrop covers the header, a popover), it is VoiceOver's escape gesture (`accessibilityPerformEscape`
on the surface's root view, which hands the core the back press, as the headless driver's back does); else it taps
the header's back button (the bar button carrying the back chevron's mask); dialogs are answered with a tap on the
`UIAlertController`'s button; screenshots are `drawViewHierarchyInRect:` as a PNG; a step waits for finite Core Animation animations and gliding scroll views too.
The system's appearance is the simulator's: the CLI switches it (`simctl ui appearance`) and restores it after the
app; the screen keeps its device's size. Android (`nsh-platform-android`, feature `dev`; `TestAgent.java`;
`nsh-cli/src/test_android.rs`): the CLI installs the host on the device `--device` or `ANDROID_SERIAL` names, else the
first one `adb devices` lists (`android::device`). Host-process runtimes (`apksim` / `droidsim`, `ro.droidsim=1`)
share this machine's `127.0.0.1` directly without `adb reverse`, even when their `adbd` serial is `emulator-<port>`,
and use the same `"loopback"` cleartext stamp as `adb reverse` devices. Local Android Emulator tests (`emulator-<port>`)
reach the loopback server at `10.0.2.2` for the test WebSocket and HTTP assets. Other devices use `adb reverse` and
`127.0.0.1`. The route selects the test APK's network security configuration and is part of its build stamp.
Each `open` starts the host with a data directory of its own in the host's cache
(`dataDir`, emptied as it starts and kept when Android restores the activity after killing its process). As `nsh run --target android` does for a TSX app, it passes the variables of its
environment that the app's `capabilities.process.env` declares as `nsh.env.<name>` string extras
(`run::android_app_env`; values quoted for the device's shell, which `adb shell` hands the command line), and
`DevActivity` sets them in its process's environment before the engine starts, so `process.env` reads them as on the
desktops; the paths Android sets for each app process (`PATH`, `HOME`, `TMPDIR`, `ANDROID_*`, `LD_*`, ...) keep the
device's values. Only the development host applies these extras: a packaged app's `AppActivity` (Rust roots'
`nsh run`, `nsh package --target android --run`) is exported, so it runs with the device's environment. The agent's
calls go to `TestAgent` (a class looked up in `JNI_OnLoad`), which does
each on the UI thread: `MotionEvent`s dispatched to the topmost window's views (the system alert's, else the
topmost `<modal>`'s dialog window, else the activity's) as a finger's, with drags that rest before they lift as on
iOS; typing as a keyboard's `KeyEvent`s to the view focused in that window (`KeyCharacterMap`; what no key types is
committed through the field's input connection), Ctrl+A first as a shortcut, as the window's input stage offers it;
back is the activity's back press; dialogs are answered with a tap on the `AlertDialog`'s button (back to close it);
the system menus of `MenuButton` and `ContextMenu` (`SystemMenus` popup windows) are chosen from with a tap on the
labelled row in the menu's window once it stays put, submenu by submenu, and closed with the back key; a
`MenuButton`'s button is pressed by the `testID` of the view it is in or by its label;
screenshots copy the activity's window and every window over it (each shown `<modal>`'s dialog in order, then the
system alert) from their surfaces with `PixelCopy` after a frame drawn with the current state, each composited at its
place over its dim, so they hold what the GPU draws (video, filters, the backdrop's blur), on an emulator without a
window too; a window without a surface is drawn into the bitmap instead. A step waits for the native animation graph and for anything
that moves: a signature of every shown view's place, offset, scroll position and opacity, compared between looks. The
system's appearance is the device's night mode, which the CLI switches (`cmd uimode night`) and restores. All of them
use `nsh_testing::agent::Tester`, which turns the dev client's
test events into an agent's steps on a `Worker` thread. Events come on the client's thread from the moment it starts,
so answers wait until the host hands its client to the `Tester` (`Tester::set_client`).
These hosts are also how a change to a platform is checked by hand: `nsh test <entry> --target <platform>` with steps
on standard input (`app.screenshot("a.png")`, `app.press(…)`) opens the app in the platform's window, takes them and
closes it.

The web (`--target web`, `nsh-cli/src/test_web.rs`): the agent runs in the CLI, the app in a page of a headless
Chromium browser (Chrome, Edge or Chromium; `--browser <PATH>`, else the one installed where `cdp.rs` looks; nsh never
fetches one and fails saying so when there is none). One browser serves the run; each `open` gets a page in a browser
context of its own (storage apart) on a dev server of its own that also serves the web host's page
(`DevServer::serve_web`). The development runtime (`nsh-dev.wasm`, feature `dev` of `nsh-platform-web`, the app on the
browser's JavaScript engine, its timers, clock and `fetch` through the engine while the test runs) keeps the
`Model` once the server's hello says `test`, and answers the steps' questions about it (`TestStep::Scene` with a
`SceneQuery`: `nsh_testing::agent::answer`; where views are, the viewport, inputs' text and dialogs' buttons from the
DOM, in `nsh.js`'s `testPage`). The CLI's agent sees the app through `RemoteScene`, which asks those questions
through `DevServer::step`, and acts with the browser's trusted input over the DevTools protocol (`Input.dispatch*`:
mouse presses, wheel events of 20 px a frame apart, key events with macOS's editing commands, as Playwright sends
them), `history.back()` for back and `history.forward()` for forward (`app.forward()`), `Emulation.*` for the viewport and the color scheme and `Page.captureScreenshot`.
Headless Chromium finds no input device and reports `pointer: none` / `hover: none`, which `nsh.js`'s `measureIdiom`
reads as a touch screen; `cdp.rs` launches it with `--blink-settings` giving it a fine, hovering pointer (as
Playwright does), so the page measures as a browser with a mouse: the desktop idiom at any width (`open`'s `width`). A desktop's `platform` (`macos`, `windows`, `linux`) skips the measuring: `run.rs`'s
`launch_idiom` puts `TestIdiom::Desktop` in the setup (`TestEnvironment::idiom`), and the page starts the apps it runs
in the desktop idiom at any width (`nsh.js`'s `testSetup`, before the `idiom` option's fallback to `measureIdiom`), as
every other target runs them as desktops; `platform.os` stays `web`. Without a `platform`, or with `web`, the page
measures as a real browser does.

## New apps (`nsh init --template`)

`nsh init <dir> --template ts|rust|mixed` (`init.rs`) writes one of three apps; without `--template` it asks with a
menu (`element::choose`) when stdin and stdout are a terminal (`element::interactive`; Enter picks `ts`) and takes `ts`
otherwise, so scripts and CI never wait for an answer.

- **`ts`**: `App.tsx`, `nsh.json`, `tsconfig.json` (`nsh_bundler::TSCONFIG`), `.gitignore` and `.nsh/types`. Files
  that exist are kept; only a directory that has them all is refused.
- **`rust`**: an independent Cargo workspace: `Cargo.toml`, `src/main.rs` (a native desktop entry using
  `AppSource::Rust(Root::of::<App>())`; the platform dependencies are target-specific and disable default features,
  so `cargo run` mounts the Rust root directly), `src/lib.rs` (the root
  component and its `#[native_module("<slug>/native")]` registry, which exports `App` for a TSX entry added later),
  `nsh.json` with `"rust": "."` and `"root": "App"`, `.gitignore` and a README (`templates/rust/`) saying how to add
  that entry. No TSX, so no `tsconfig.json` and no `.nsh/types`. `examples/gallery-rs` is a Rust app with a native
  entry (`cargo run`) and headless tests of its Rust root.
- **`mixed`**: the `ts` files with an `App.tsx` that imports from `<slug>/native`, `nsh.json` with `"rust": "."`
  (no `"root"`: `App.tsx` stays the entry), a README and the crate at the app's root, as `rust`'s (`Cargo.toml`,
  `src/lib.rs`: a component, a module function and a class; no `src/main.rs`; `templates/mixed/`), a small form of
  `examples/rust-exports`. The bundler follows `App.tsx`'s imports, `nsh test` skips `target/` and the Rust watcher
  takes the `.rs` files and `Cargo.toml` beside the TSX, so the two share the directory.

The slug is the display name in lower case, words joined by `-` (`My App`: `my-app`); the crate's package is
`nsh-app-<slug>` (`rust` and `mixed`), and `src/main.rs` uses its crate identifier. A `rust` or `mixed` app's files are checked before any is written: one existing is a conflict.
`--nsh-source <dir>` (with `rust` or `mixed`; with `ts` it is an error) writes path dependencies on that checkout's
crates instead of crates.io's at the CLI's version; the generated host workspaces take nsh's crates from the same
place, so the app and its hosts share the same core and registry types.
The app's Rust watcher excludes `target`, `.nsh` and `.git`, including generated sources under the
app root, and the build directory itself (`CARGO_TARGET_DIR` inside a crate's directory under another name). Custom TypeScript declarations are generated once the app's crates are first described.

## Apps with Rust components of their own (`nsh.json` `"rust"`)

`"rust": "<crate dir>"` names a library crate of the app with a `#[native_module("<specifier>")]` function at its
root, which registers the crate's Rust components, modules and assets into its UI set, imported by the app's TSX by
that specifier (`examples/rust-exports`: `import { Account, Gauge, Ledger } from "rust-exports/native"`). `"rust": ["native/charts",
"native/storage"]` lists several, each a UI set of its own with its own `#[native_module]` and specifier
(`import { Chart } from "app/charts"`, `import { Store } from "app/storage"`; `docs/dev/rust-modules.md`):

```rust
use nsh_core::prelude::*;

#[native_module("rust-exports/native")]
fn native(registry: &mut Registry) {
    registry
        .register::<Gauge>()
        .module::<Ledger>()
        .class::<Account>();
}
```

The attribute (`nsh-macros` `native_module.rs`) checks the specifier at compile time (a bare import specifier, not
`nsh` or `nsh/...`) and makes a hidden entry of a fixed name, `__nsh_native_module() -> Registry`
(`Registry::ui_set(specifier)`, then the function), which the generated code below calls, and a public, documented
`pub fn registry() -> Registry` making the same set, for the crate's tests and other Rust code
(`rust_exports_native::registry()` next to `nsh_base::registry()`; the hidden entry calls it). For a function it splits
into parts, one per component ([web.md](web.md)), it also makes a hidden entry that lists those parts, whose set the
describe program compares with `registry()`'s, and the web runtime of a TSX app gates the parts themselves
rather than calling `set_<crate>()`. A second one in the crate
fails as that name defined twice; one outside the crate's root fails at the attribute (a glob of `crate::*` in a
block finds the entry or a stand-in whose bound reports where it goes: `#[diagnostic::on_unimplemented]`). The
generated code links each listed crate under a name of its own (`app_<package>`, `-` as `_`: `app_gallery_native`)
and makes its set in a function of its own (`set_app_gallery_native()`), whose body glob-imports that crate, which
shadows the file's one import of NSH's stand-in (`nsh_core::element::__private`): a crate without an entry fails the
generated workspace's build with what to add, on the line of that crate (it names the package). The prebuilt `nsh`
does not link the sets, and does not need to: the toolchain reads a UI set as data. It writes a workspace with a
program that describes them, builds the hosts and runners with them, and does everything else itself
(`crates/nsh-cli/src/rust_app.rs`):

- `rust_app::crates` reads `"rust"` (a string or a non-empty list of strings) and checks the list when the
  workspace is written: a crate listed twice (by any path), two packages of one name (Cargo takes `-` and `_` as
  one) or two crates whose `#[native_module("…")]` has the same specifier (read from the crate's `[lib] path` or
  `src/lib.rs`) fail with the two paths and what to change. `Registry::merged` refuses two sets registering
  components or modules of the same name when an engine starts. Crates may depend on each other, or on crates not
  listed (a shared crate of components), through plain Cargo path dependencies; only listed ones export to TS.
- A Cargo workspace in `<app>/.nsh/rust`, written on every command (files only when they change; the `cli` crate and
  `app.json` earlier versions wrote are removed), each member depending on every listed crate:
  - `describe` (nsh-core and the app's crates, nothing else): calls each crate's entry and prints one JSON document,
    `nsh_core::element::description::Description` (format `FORMAT`, the nsh-core version that wrote it, then per crate in
    `"rust"`'s order its specifier, exports with their kinds, TypeScript declarations, re-exported runtime values and
    types, the values nsh-js makes for it, the files it ships and the exports TS sees without a doc comment, which
    `nsh` warns of as it writes `.nsh/types`);
  - `test` (`nsh-testing` without `bundle`, `nsh/base` and the app's sets, and a Rust app's root): the headless
    runner of `nsh test` (`nsh_testing::runner`);
  - the hosts and runners, passing the sets after `nsh/base`'s (`vec![nsh_base::registry(), set_app_charts(),
    set_app_storage()]`): `ios-host` / `ios-app` (the development host and the release runner:
    `nsh_platform_ios::set_ui_sets`, then `nsh_ios_host::main` / `nsh_ios_app::main`), `linux-host` / `linux-app`,
    `macos-host` / `macos-app` and `windows-host` / `windows-app` (the same on Linux, macOS and Windows,
    `nsh_platform_linux` / `nsh_platform_macos` / `nsh_platform_windows::set_ui_sets`; `windows-app` is a windowed
    program, with no console), `android` (the app's `libnsh.so`: `nsh::ui_sets!`, which the Android runtime looks up
    when an engine starts) and `web` (the app's web runtime, a `cdylib` for `wasm32-unknown-unknown` built with the
    `web` profile, or the generated incremental `web-dev` one for `nsh run --target web`: `nsh_platform_web::ui_sets!`,
    whose `nsh_app_init` export `nsh.js` calls; `docs/dev/web.md`, "Apps
    with Rust components"). `gpui-host` (`nsh_platform_gpui::set_ui_sets`, under `cfg(any(target_os = "linux",
    target_os = "macos", windows))`) is a workspace of its own in `.nsh/rust/gpui` (excluded from the main one), written
    only when the GPUI host is built (`RustApp::gpui_workspace`), so builds for the other targets never resolve GPUI's crates.
    `tui-host` is one too, in `.nsh/rust/tui` (`RustApp::tui_workspace`), written only when the terminal host is built:
    `nsh check`, `nsh test` and the other targets never resolve the terminal's crates, which nsh's crates.io releases
    before the terminal backend lack.
    The hosts and runners of Windows, macOS, Linux, iOS and Android (`<platform>-host`, `<platform>-app`, `rust-<platform>`,
    `android`, `rust-android`) and `tui-host` also register each crate's native components: `#[native_components(<platform>)]`
    (`nsh-macros` `native_components.rs`) on a `fn(&nsh_platform_<platform>::Components)` (or `&nsh::Components` on Android) at the crate's root makes,
    under the platform's `cfg`, a hidden entry `__nsh_native_components_<platform>`, which the generated
    `app_components()` calls for each listed crate (a glob of the crate in a block over NSH's stand-in
    `no_native_components`, which registers nothing: most crates have none; its parameter is `__nsh_components`, since
    the glob would shadow a `components` with a value of that name the crate exports) and passes to the platform's
    `set_components` before the host starts (on Android: `nsh::components!`, which `NshView` queries per view); each `AppView` / `NshView` calls it on its own registry
    when made, before an embedding app can register. The entry's parameter is hygienic (`Span::mixed_site`), so the app's
    function may share its name. Root checks and a second entry fail as `#[native_module]`'s do. `tui`'s `cfg` is the
    desktops' (`any(target_os = "linux", target_os = "macos", windows)`, as `gpui-host`'s): the terminal host is built for
    the desktop nsh runs on, and an app's crate built for a phone or the web lacks `nsh-platform-tui`. The web has no native
    components; `gpui-host` registers none either, since a crate depending on `nsh-platform-gpui` under the desktops'
    `cfg` would build GPUI for every desktop target.

  They take nsh's crates where the app's crates do (`rust_app::Nsh::of`, from each crate's dependencies through `cargo
  metadata`): from crates.io at the version of the running `nsh` (`=0.1.1` for nsh 0.1.1: the code it
  generates calls their API, and the description and the trace protocol must be the ones it reads), which the app's
  requirements must accept, or by path from the checkout the app's crates depend on (nsh's own examples, as
  `examples/gallery-rs`, through the workspace's path dependencies), which must be of that version, with the app's
  crates.io dependencies on nsh patched to it. A direct Git dependency Cargo resolves to a checkout uses it, whatever its
  revision: another revision than this `nsh`’s is a warning, naming both by version and short revision with
  `nsh update` and the `Cargo.toml` change that point the app at this `nsh` (its revision, or its release tag when the
  revision is unknown), and the app builds with its pin, as nsh's crates work across nearby versions; a pin that cannot
  fails in its build or, when this `nsh`’s bundle needs a runtime the pin lacks, when the app starts. The app’s manifests are never rewritten by `nsh run`. When either revision is unknown, the
  checkout’s workspace version is compared instead. `nsh update` moves the pin to this `nsh`: a `rev` or release `tag`
  in `Cargo.toml` is rewritten, and a moving one (`tag = "nightly"`) has its `Cargo.lock` commit moved.
  The generated workspaces patch both crates.io and the Git repository to that checkout, so the app and its
  hosts share the same core and native module types. The checkout keeps the spelling the app's crates give it,
  symlinks unresolved: Cargo identifies a path dependency by its path, and builds two copies of nsh's crates for two
  spellings of one directory.
  Requirements of another version, or crates taking nsh from two places, stop the command with what to change, rather
  than a build failing later on two `nsh-core`s. They build in the app's own `target/`, as a Cargo project in the app's
  directory does (`nsh init` ignores it), or in `CARGO_TARGET_DIR` when it is set (one directory several checkouts or
  CI jobs share). When the app's own crates share one Cargo workspace and their dependencies are not retargeted,
  NSH tries to start a new generated workspace with a copy of the app's `Cargo.lock`. An app whose `"rust"` lists no
  crate starts from the lock of the nshm it takes by path (`ext/`), on the same conditions; nshm from crates.io or Git
  never give theirs. Cargo can reuse compatible versions and resolve additional host dependencies. Later changes to
  the source lock do not replace the generated one. Reading an nshm's lock for this never writes one beside it.
  An app or nshm crate whose requirement accepts several NSH releases (`nsh-core = ">=0.7"`) takes the one of the
  running `nsh` in the generated lock (`nsh_lock.rs`), so the app links one `nsh-core`.
  Every crate those workspaces depend on
  is published to crates.io by the release (publisher `nsh.yml`), the hosts and runners included; the binaries are named after the app
  (`nsh-app-<package>-describe`; with several crates the first one's package and the first 8 hex digits of the SHA-256
  of all their packages, sorted, `nsh-app-charts-ef5aa537-test`, so the names stay short for Windows' 260-character
  paths), and so are the libraries (the web runtime's, the Android `cdylib`s: `libnsh_app_charts_android.so`,
  installed as `libnsh.so`), so apps sharing a target directory never take each other's. Generated workspaces optimize
  `quickjs-jit-sys`, `taffy`, `objc2` and `objc2-encode` at level 3 in debug builds, matching NSH's own workspace, so
  hot reload hosts keep interpreter, layout and Objective-C bridge performance while application Rust code retains debug
  settings. Objective-C signature checks stay enabled: their encoding parser needs optimization too, since every native
  message checks its signature in debug builds.
- Before a command on the app (`build`, `test`, `dev`, `run`, `package`, `publish`, `check`) `nsh` builds `describe`
  ("building the Rust crate …": Cargo decides whether the app's Rust code changed) and runs it when the program is
  new, keeping its output in `.nsh/rust/description.json` with the program's size and time (`RustApp::describe`). The
  description must be in this `nsh`'s format and of its version, with one set per crate, followed by the submodules it
  serves (`Registry::submodule`, each marked with its crate's set), and a specifier each that is neither one of nsh's
  modules (`nsh`, `nsh/...`, the runtime's registries, `nsh/base`) nor another set's; a
  program that panics (a component registered twice) fails the command with its output. From then on the command
  runs in the prebuilt `nsh` with `nsh/base` and those sets (`main.rs` `set_app_sets`): the bundler keeps their
  imports and hints at their components, bytecode links against their exports' names (`ModuleTable::compiling`,
  `native-pipeline.md`), `.nsh/types` declares each set (`.nsh/types/<specifier>.d.ts` from its declarations, found
  through tsconfig's `"*"` path, which falls back to `node_modules`), the dev server serves their files and tells hosts
  which sets a bundle needs. The hosts `run` and `package` need are built for the app instead of taken from the runtime
  (iOS `--target` triples; Linux's, macOS's, Windows' `*-host` / `*-app` and GPUI's `gpui-host` for this machine; Android: the
  prebuilt `classes.dex` with the app's `libnsh.so` for each ABI the APK takes (`nsh package --abi`, else
  `arm64-v8a` and `armeabi-v7a`; `nsh run`: the device's alone), cross-compiled with the NDK;
  the web: the app's `nsh.wasm` / `nsh-dev.wasm`, with nsh's `nsh.js`).
- `nsh test` builds the app's headless runner (`RustApp::test_runner`) and runs the test files in it, building the
  entries it asks for (`nsh test`, above); the runner's log lines come back as `RunnerMessage`s, which `nsh` shows as
  its own (`logger::forward`); other lines (a panic's) pass through.
- `nsh dev` / `nsh run` watch the crates too, and the local crates they depend on by path (`path = "…"` in
  `[dependencies]` / `[build-dependencies]`, per target too, transitively; not NSH's own crates nor
  dev-dependencies: `RustApp::watched`): a change to their `.rs` files, `Cargo.toml` or `assets/` ends the session
  with `rust_app::Restart` (the hosts it started are stopped with it), and the command starts again in the same
  process (`main.rs` `run`): the app is described again, the hosts are built again and start anew; JS and TSX edits
  stay hot. A Rust change saved within the watcher's debounce after a TSX one (a checkout, a formatter) restarts too,
  without building the TSX first: the new session builds it against the sets described anew
  (`dev::rust_changed_until`). After a restart a failing build reports the error and waits for the next change
  (`RustApp::wait_after`).
  While a host that asks before reloading is connected (`HostInfo::reload_prompt`, `DevServer::prompting_clients`),
  a Rust change does not end the session: `DevSession::rust_changed` builds what the next one runs
  (`RustApp::prebuild`: the describer and each host this command built, recorded by `RustApp::runtime`) while the
  hosts keep running, then `DevServer::restart_ready` sends `ServerMessage::RestartReady`; the host shows its update
  prompt and its reload sends `ClientMessage::Reload` (`ClientEvent::Reload`), which ends the session with
  `rust_app::Restart`. A failing prebuild goes to the hosts as a build error and the session goes on.
- **Update prompt.** A host with `HostInfo::reload_prompt` runs the first build as it comes; `DevClient` keeps later
  patches and the latest bundle (`client::Held`), suppresses `Building` while one waits, and sends
  `DevEvent::UpdateReady`. `DevClient::reload` applies them in order (the host skips the bundle the patches reached),
  or after `RestartReady` sends `Reload`. A test session (`Hello.test`) never holds; an attached session's `Step`
  applies what waits first.
- **Rust apps.** With `"root": "<path in the crate>"` in `nsh.json` (in the first crate `"rust"` lists), the app's
  directory resolves to its `nsh.json` (`entry::resolve`; a named `App.tsx` stays the TSX entry), and the app runs with
  no JS: `rust_app::RootConfig` (with `"theme"`, `"appearance"`, `"statusBar"` and `"id"`) adds the members `rust-linux`,
  `rust-macos`, `rust-windows`, `rust-ios` (each the platform's release runner library without its feature `js`, whose
  `run_rust` mounts the generated `app_root()`), `rust-android` (`nsh::ui_sets!` and `nsh::main!`,
  `nsh-platform-android` without `js`; the APK's manifest gets the `com.longbridge.nsh.RUST` meta-data `AppActivity`
  reads) and `rust-web` (`docs/dev/web.md`), and the root to `test` (`app_root()`: `open(".")` of a test
  starts it). None of them, nor `describe`, links nsh-js, QuickJS, rolldown or the bundler: a Rust app compiles none of
  them to build, run or package it; `nsh test` runs the crates' `cargo test` and TypeScript tests, so its runner links QuickJS (not the bundler). `RustApp::runtime`, `android` and `web` build those
  instead; `nsh package` ships no bundle (`build::rust_root`: the crates' assets only); `nsh run` runs the desktops'
  runner in debug in place (`NSH_APP_DIR`: its `nsh` directory, and the app's logs on stderr; a release build ignores
  it), Catalyst's in an app
  bundle (`NSH_DEVELOPMENT`), and installs a package on the simulator and Android; on the web a dev session without
  builds serves the page. A crate change ends the command with `Restart` (`RustApp::watch`). `nsh build` writes what
  it ships besides its runners (`app.json` and the crates' assets); `.nsh/types` is written for it only when it has a
  `tsconfig.json` (for its test files). `nsh check` runs `cargo check` on its crates, and `tsc` with that
  `tsconfig.json`. The other commands refuse a Rust app's entry, before building anything.
  `examples/gallery-rs` is one (`"root": "Gallery"`).
- The files the sets' crates ship (`Registry::assets(assets!())`: a crate's `assets/` directory, published as
  `asset:/@<package>/<path>`, so each crate's are apart) go with the app's imported assets: the dev server serves them
  (`DevServer::serve_files`), `nsh run` copies them into the iOS and macOS `NshDev.app` bundles (`nsh/assets/` and
  `Contents/Resources/nsh/assets/`) before signing so native `NSBundle` lookups match packaged apps, `nsh build` /
  `package` / `publish` copy them (`build::Built::assets`: each file's path
  and where it is, from the description), `nsh test` reads them; the engine registers their fonts before the first
  render.

### What an app's Rust crates cost

Builds from an empty target directory (`CARGO_TARGET_DIR`) on an M-series MacBook Pro (10 cores), debug, the app's
crates by path from this checkout; "crates" counts cargo's `Compiling` lines. Before: the app's own command line
(`cli`, `nsh_cli::main_with`), which every command built first; after: the `describe` program.

| App, command | Before | After |
|---|---|---|
| `nsh init --template rust`, first `nsh build` | 46.9 s, 386 crates | 13.1 s, 59 crates |
| `--template mixed` (TSX and a crate), first `nsh build` | 44.7 s, 369 crates | 9.4 s, 25 crates |
| `examples/gallery-rs` (Rust root), first `nsh build` | 48.5 s, 386 crates | 15.6 s, 59 crates |
| `examples/rust-exports` (TSX and a crate), first `nsh build` | 41.6 s, 369 crates | 7.2 s, 25 crates |
| `examples/rust-exports`, then the first `nsh trace` (now `nsh test`) | 3.3 s, 0 crates | 15.6 s, 118 crates (the runner, with QuickJS) |
| `--template rust`, then the first `nsh trace` (then without QuickJS) | 3.2 s, 0 crates | 13.0 s, 31 crates (`rust-trace`) |
| One-line edit of the rust template, `nsh build` | 3.3 s, 2 crates | 1.0 s, 2 crates |

A Rust app's runners were and are what they were: `nsh package --target macos` after the build compiled 60 crates
for the release runner in both. The test runner links QuickJS, so the first `nsh test` of such an app builds what its
`nsh build` no longer does.


### nshm (`nsh.json` `"dependencies"`, `nsh add`, `nsh update`, `nsh remove`)

`crates/nsh-cli/src/nshm/` resolves, installs and locks; `crates/nsh-bundler/src/nshm.rs` reads the lock for TSX.
`crates/nsh-cli/src/compat.rs` is `nsh compat record`: a Rust nshm's API record (`nsh-api/`), from the describe
program of a workspace with that crate alone (`rust_app::for_crate`), named as `nsh_js::surface` names breaks
(docs/dev/compatibility.md, "Rust nshm"). `nsh compat check` runs four steps on it (fresh, packaged, the baseline
fetched through `nshm::fetch::Fetch`, compared by `nsh_js::surface`); its tests use a stand-in `Fetch`.
`crates/nsh-cli/src/nshm_api.rs` reads those records for `nsh publish` and `nsh check`
(docs/dev/signed-packages.md).

- `dep.rs`: `"dependencies"` entries by package name (`"^1.2"`, `{ github|git, tag|rev, version, features, targets }`,
  `{ path }`) and `nsh add` arguments (`crate[@req]`, `github:owner/repo[@req]`, Git URLs, `--path`). The
  pre-release keys `"modules"` and `"extensions"` are rejected.
- `manifest.rs`: an nshm's own description. A Rust nshm's name and version are its `Cargo.toml`'s and it needs a
  `#[native_module]` at its root; an `nsh.json` beside it (or alone, for a TSX nshm) adds `"exports"` (specifier →
  TSX entry inside the nshm, the specifier being the package name or `name/...`), `"dependencies"`, `"nsh"` (a
  requirement on this CLI's version) and `"platform"` (Rust only). The crate's `nsh-core` requirement, inline or as
  `[dependencies.nsh-core]` (the form crates.io publishes), refuses the nshm only when it needs a later NSH: one
  written for an earlier NSH is retargeted to this one when it builds, so nshm keep working across NSH releases
  without releases of their own. A retargeted crate's generated folder holds `nsh-source-dir`, the crate's own
  folder, which its build script and `assets!` read instead of `CARGO_MANIFEST_DIR` (a documented contract:
  `website/docs/nshm.md`, "Build scripts"). Likewise an app's requirement on an nshm that comes with nsh (`nsh-extra` `"^0.7"`
  with nsh 0.8) takes the one of the nsh it builds with; only one for a later nsh stops with "update nsh". An
  `nsh.json` counts as a manifest only with `"exports"` or `"platform"`, or without a `Cargo.toml`. A version or an
  `nsh-core` requirement inherited from the workspace (`version.workspace = true`, `nsh-core.workspace = true`) is read
  from `workspace_manifest`, the nearest manifest from the crate's directory up with a `[workspace]`, so a root package
  reads its own.
- `fetch.rs`: versions and installation in `~/.nsh/nshms` (`nsh_bundler::nshm::installed_dir`, `NSH_HOME`). crates.io
  through its sparse index and `static.crates.io` downloads, checked against the index's sha256; Git through one bare
  clone per repository (`.git/<host>/<path>`), versions from semver tags, installed with `git archive`. Each version
  goes to its own directory (`<crate>/<version>`, `<host>/<path>/<version>` or `/<commit12>`), written to a sibling
  and renamed, never changed once there.
- `resolve.rs`: a depth-first search over the app's dependencies and each chosen nshm's, one version per package,
  trying the locked version first (unless the command upgrades that package), then the others newest first, and
  backtracking out of dead ends. A locked Git commit that no version tag named installs again by its commit, as the
  search installed it, not by the version its `nsh.json` says (other commits say it too); the lock's `dir` counts
  only while it is that directory (`Locked::candidate`, `fetch::installs_at`). The app's entry decides a package's
  origin; two nshm naming different origins
  without one is an error. Published nshm cannot depend on directories. It also rejects two packages exporting one
  specifier or platform, and specifiers of NSH's own. `nsh.lock` v2 holds each package's version, source, commit,
  checksum, installed `dir` (or `path`), `module`, `exports`, `platform` and dependency names; an earlier format is
  resolved again.
- `mod.rs`: `crates` (called by `rust_app::of` for every command) resolves when the lock no longer fits, installs
  what is missing and returns the Rust nshm as `AppCrate`s with the app's features; the generated workspace
  patches crates.io / Git dependencies on them to the installed copies (`patch_table`), so the app's crates and other
  nshm link one copy. A pure TSX app with TSX nshm stays without Rust. `add`, `remove` and `update` edit `nsh.json`,
  `nsh.lock` and the app crate's `[dependencies]` (`cargo_toml.rs`), restoring them on error. `platform_program`
  builds a platform nshm's `nsh-platform-<name>` from a copy in the app's `.nsh/platforms/<name>` (so Cargo writes
  nothing into the shared installation), as a workspace of its own (`own_workspace`: a Rust app's `Cargo.toml` is a
  workspace root above the copy, and a published crate's manifest has no `[workspace]`); `platforms::dispatch` tries
  it before `PATH`.
- `"targets"` (an app's entries only; `manifest.rs` refuses them in an nshm's, `check_targets` on a TSX nshm) lists
  the `platform.os` names a Rust nshm is linked for. Resolution and `nsh.lock` ignore it. `main.rs` passes the
  command's target (`run::Target::os`, `PackageTarget::asset_target`, this machine's for a headless `nsh test`,
  `None` for commands that serve every target) to `rust_app::of`, and `linked_for` keeps the entries for it with
  what they depend on, by the lock's dependency names. A command that leaves one out does not rewrite `.nsh/types`
  (`left_out`). The bundler reads the lock's `module`s (`nsh_bundler::nshm::modules`): one the build's UI sets lack
  and no `resolve.alias` replaces is refused in a static import and kept external in an `import()`
  (`NshPlugin::left_out`); the plugin resolves before the alias, so where the nshm is linked its module wins.
- `rust_app::cargo_nshm`: the Rust nshm the app's own crates (`"rust"`) reach through Cargo alone are linked as well,
  after the listed crates, by package name: packages of the crates' graph (normal dependencies) that depend on
  `nsh-core` and have a `#[native_module]` at their root (`specifier_of`, the test `manifest.rs` applies). The
  generated crates depend on each where Cargo takes it for the app (its path, registry version or Git reference), with
  no features of their own; one `"dependencies"` lists too is linked once, as listed (`with_found`).
- The bundler aliases each locked TSX export to its installed file (`ResolveSetup::with_nshm`, after the app's own
  `resolve.alias`), so it compiles into the app's bundle; `init::write_types` writes `.nsh/types/<specifier>.d.ts`
  re-exporting the source for `nsh check`.

Builds that link nothing of the app's own (`rust_app.rs`):

- No Rust nshm is served by the prebuilt hosts or runners: `nsh-extra`, `nsh-icon` and any other Rust nshm build
  like a third-party one, below. The prebuilt hosts link `nsh/base` only.
- A target whose Rust comes entirely from installed nshm (no `"rust"`, a released or nightly nsh) builds in a workspace shared by every app with
  the same nshm, `~/.nsh/builds/<fingerprint>` (`shared_workspace`: this nsh, the nshm with their features, `unify`, the
  Apple minimums). Its dev profile is a release build (`opt-level = 3`, no debug assertions or overflow checks,
  line tables, not incremental), and `nsh run --release` uses that development host too. Creating a shared workspace
  prunes shared builds unused for 30 days. Targets that link a local crate can keep using the app's
  own `.nsh/rust`. All shared builds use one target directory (`~/.nsh/target`, `RustApp::target_dir`),
  so a new fingerprint reuses the third-party units it shares with an earlier one; what a new nsh rebuilds is
  `nsh-core`'s dependents and the nshm. Each build keeps `inputs.json` (`SharedInputs`), and a new one says which
  input changed since the closest earlier build of the same nshm (nsh, an nshm's version or features, the Apple
  minimums). `nsh add`, `nsh update` and `nsh upgrade` (a released or nightly nsh, not on CI, not with
  `NSH_PREBUILD=0`) start `nsh prebuild` in the background for the app in the current directory (log:
  `~/.nsh/builds/prebuild.log`): the describing program and this machine's development host, holding
  `.prebuild.lock` in the build; `nsh run` waits on that lock instead of building beside it. Design and the longer-term
  options (prebuilt SDK, native-module ABI): nsh-docs `dev/nshm-builds.md`.
- Every generated workspace builds the crates the app does not write (`[profile.dev.package."*"]`) optimized; the
  app's crates and nsh's crates from a checkout stay at `opt-level = 0` with full debug info.
- When a command builds no `dev` host, runner or headless runner for this machine to share a build with (packages for
  phones and the web, `nsh build`, `nsh check`, `nsh publish`, `nsh run` / `nsh dev` for another target, GPUI's and the
  terminal's included, and `nsh dev --server-only`), `describe` builds with the generated `describe` profile instead of
  `dev`: unoptimized, without debug info or an incremental cache (`RustApp::describe_profile`). It inherits `release`,
  so build scripts see `PROFILE=release`.
- `BuiltOnce` skips Cargo for a build whose manifests name only generated or installed paths: it records a fingerprint
  (this nsh's binary, the manifests and lock, the package's generated files, the command line and Cargo's environment)
  with the binary's size and time in `<workspace>/.built/`, and returns the binary while both hold. The record also
  keeps the variables the last build's units read (a build script's `rerun-if-env-changed`, a crate's `env!`), so a
  change to one runs Cargo as it would rebuild those units. Even a no-op Cargo takes a moment, and a Cargo that copies
  its binaries anew each time makes macOS check the signature again on launch.

`nsh check` does not `cargo check` nshm (only `nsh.json`'s crates outside `~/.nsh/nshms`). Not yet: a registry of TSX nshm, prebuilt
binaries, cleaning old versions, per-target support checks and an OTA check of the shell's linked modules.

### What crates declare for packages (`[package.metadata.nsh]`)

`crates/nsh-cli/src/module_meta.rs`. A crate the app links (an nshm, the app's own crate or anything they depend on)
may declare what the packaged app needs, for itself or per feature: `Info.plist` keys, their translations and
entitlements on iOS and macOS, linker arguments on iOS, permissions, features, queries and components on Android. The CLI reads them from the app's dependency graph with the features
Cargo turns on (for each architecture of a macOS package, in one `cargo metadata` run with `--filter-platform` once per
triple) and adds them to iOS, macOS and Android packages; `nsh run`'s development hosts get the iOS `Info.plist`
keys, the Android entries and the linker arguments, not the entitlements. The app's `nsh.json` wins and settles what two crates disagree on
(checked per target platform: an iOS clash never stops a macOS or Android package, nor does a macOS clash stop an iOS or
Android one); keys NSH sets itself stay NSH's. Android permissions are checked and spelled out as `nsh.json`'s are; an Android feature is required when any crate or library requires it, unless `nsh.json` lists it. Keys
this CLI does not know are reported and left out, so the format can grow.

Linker arguments (`ios.linkerArgs`) are one per array entry and reach the link of the app's iOS binary
through the `build.rs` of the generated package that links it (`RustApp::build_with` writes it again
before each build): each one a `cargo:rustc-link-arg-bins` line. Nothing else in the dependency graph
takes a new fingerprint, and the app's own `build.rustflags` stay as they are. A crate cannot write
them itself: Cargo passes a dependency's `rustc-link-arg` to that package's own targets, not to the
binary that links it. The declarations are read once per workspace and set of triples, and again when
a development session restarts (`module_meta::clear_cache`); a failed reading fails the build rather
than linking without what a crate needs.

For iOS Simulator triples (`aarch64-apple-ios-sim` and `x86_64-apple-ios`, never physical iOS devices
or Mac Catalyst), `RustApp::build_with` also writes `simulator.xcent` beside the generated `build.rs`
and links it into Mach-O `__TEXT,__entitlements` via `-Xlinker -sectcreate`, matching Xcode's simulated
entitlements. The plist unifies `application-identifier` (`FAKETEAMID.<bundle_id>`; the development host's
`<bundle_id>` is the one `nsh run` installs it as, `run::dev_host_id`, which `nsh test` does not use: its keychain
group is still the app's there), default or merged
`keychain-access-groups`, `nsh.json` `ios.entitlements` (and crate `ios.entitlements` plus `links`
associated domains for packaged apps), so Rust crates and `nshm` using Apple Keychain work without
`-34018` (`errSecMissingEntitlement`). Because the unified entitlements live in `__TEXT,__entitlements`,
`nsh run` and `nsh package --target ios-simulator` ad-hoc sign `RustApp`-linked simulator bundles
without `codesign --entitlements`, avoiding both split-brain entitlements and Apple Silicon AMFI
launch rejections on restricted keys. Prebuilt pure-TSX simulator binaries (which have no app Rust
code and cannot call Keychain directly) continue using the prebuilt runtime and ad-hoc signing.

## Finding the runtimes

The CLI finds prebuilt runtimes next to itself (`bin/../runtime`, the distribution layout) or, in a checkout, in
`target/<triple>/<profile>` (Linux's, macOS's, Windows' and GPUI's, built for this machine, in `target/<profile>`,
Windows' `nsh-windows-host.exe` / `nsh-windows-app.exe`; the distribution has GPUI's in `runtime/gpui/` on each OS) and `target/android/<profile>[-dev]` with the CLI's own profile (`NSH_RUNTIME` overrides). In a checkout (`<root>/target/<profile>/nsh` next to
`crates/nsh-ios-host`, found from the path it was run as, each link on the way or the resolved path, so a linked
`target/` and a source install's links count; a build outside its checkout says it uses released crates and runtimes),
the CLI builds what it needs with cargo first (`cargo build -p nsh-ios-host --target ...`,
`cargo xtask android --dev`), so `nsh run` never uses a missing or stale host; on a Mac without Xcode's Metal
Toolchain it builds GPUI's hosts with `nsh-platform-gpui/runtime-shaders` (`gpui.md`). GPUI builds run in
`crates/gpui`, their own workspace, and the CLI resolves their output through `cargo metadata`'s
`target_directory`, honoring Cargo's configuration and `CARGO_TARGET_DIR` (or that Cargo implementation's own
output policy), rather than assuming the main workspace's `target`. On macOS it runs the hosts
built for this machine from a copy in `.nsh/hosts/<profile>/` that changes only when the build does
(`runtime::stable_copy`): cargo links the binary into `target/<profile>` again on every build, even one with nothing
to do, and macOS checks an executable whose file changed again the first time it runs, a second or more for a debug
host on every `nsh run`. `nsh package --target macos --arch` builds the release runner (the checkout's or a Rust app's)
for each processor it names, with `--target <triple>` for one other than the Rust toolchain's host, which is the one a
build with no `--target` is for and the default `--arch` (`runtime::build_target`, used by `runtime::locate` and
`RustApp::runtime`); the CLI's own architecture does not decide it, since an Intel `nsh` can run under Rosetta with an
Apple silicon toolchain. Programs the CLI runs itself, such as `describe`, stay the host's, and `lipo` makes one universal
executable of `universal`'s two; an installed distribution's runner is its own processor's, so the package checks what
the runner holds and says whether Cargo built it (`package::macos_runners`). Update archives are named after what the
packaged executable holds. The web runtimes (`runtime/web/nsh.wasm`
for published apps, `nsh-dev.wasm` for the development host, and `nsh.js`: `docs/dev/web.md`) are always built with
the `web` profile, into `target/wasm32-unknown-unknown/web/`. Every CLI wasm build, including an app's generated Rust runtime outside the checkout, selects `getrandom_backend="custom"` for the browser entropy bridge. `runtime::web_build_flags` appends it to explicit Rust flags or merges a Cargo target-config array, preserving the existing stack and user flags; generated web packages also retain their 8 MiB stack link argument.

In an installed distribution, a runtime other than this machine's own is a component (`crates/nsh-cli/src/component.rs`):
when the runtime is missing, `runtime.rs` asks `component::ensure` to download the component's archive from the
CLI's own release (`v<version>`, or `nightly`), check its `.sha256` and its record (`components/<name>.json`, the
version and commit it was built at, which must be the CLI's), and move its paths into place; `nsh component
list|add|remove` does the same by hand, and `nsh upgrade` adds the installed components again after replacing the
directory. A checkout's build never downloads: it builds its runtimes with cargo.

The terminal Development host uses `runtime/tui/nsh-tui-host[.exe]` in a prebuilt runtime tree. In a checkout it
is built with `cargo build -p nsh-tui-host` into the CLI's native target/profile directory, as the desktop hosts
are. App-specific development hosts are generated in `.nsh/rust/tui/tui-host`.

## Releases

The Apple-silicon release job uses `macos-26` and checks that the selected Xcode's device, simulator and
macOS SDKs are 26 or newer. Building against the newer SDK enables iOS 26's system appearance, including
Liquid Glass; the deployment target stays iOS 15.0. After building, `.github/ci/ios-build-versions.py` checks
the four device, simulator and Catalyst runtimes' actual `LC_BUILD_VERSION` before packaging: the SDK must
be 26 or newer and the minimum OS must remain 15.0. It reads the binaries without modifying them.
The Intel job (`macos-15-intel`, Xcode 16.4: Xcode 26 does not run on Intel Macs) builds only the simulator
and Catalyst runtimes for x86_64 (`x86_64-apple-ios`, `x86_64-apple-ios-macabi`) and checks they have the iOS 18
SDK or newer; it has no device runner and no embedding SDK.

The `nsh.yml` workflow in [native-shell/publisher](https://github.com/native-shell/publisher) runs `cargo xtask dist` on macOS (Apple silicon, with the iOS and Mac Catalyst
runtimes and the iOS SDK, and Intel), Linux and Windows (x86_64 and arm64), each with the desktop runtime and the GPUI
and terminal development hosts of its machine. The components the same on every machine,
`android` and `web`, come from x86_64 Linux's build alone: every other build sets `NSH_DIST_NO_ANDROID` and
`NSH_DIST_NO_WEB` and leaves them out (the NDK has no arm64 Linux toolchain either). Each run checks that the packaged CLI makes and bundles a new app, and archives `dist/nsh` as one
directory `nsh/` in `nsh-<platform>.tar.gz` (`.zip` on Windows) with the CLI and that machine's runtime only. The
embedding SDKs are archives of their own (`nsh-embed-ios.zip`, `nsh-embed-android.zip`), and `nsh component pack`
moves every other runtime into its component's archive (`nsh-android.tar.gz`, `nsh-android-symbols.tar.gz` and
`nsh-web.tar.gz` from x86_64 Linux's build, `nsh-ios-macos-arm64.tar.gz`, `nsh-ios-macos-x86_64.tar.gz`, `nsh-gpui-<platform>.tar.gz`,
`nsh-tui-<platform>.tar.gz`), each with a `.sha256`.
The release builds them with thin LTO over 16 codegen units (`CARGO_PROFILE_RELEASE_*` in the workflow) rather than
the profile's fat LTO over one, which linked each executable single-threaded for up to 25 minutes; `web` keeps fat LTO.
`xtask dist` strips the executables it copies (`copy_executable`: about a sixth of each), after the build rather
than with the profile's `strip`, so the release builds a checkout keeps for profiling stay as they are. Asset
names carry no version, so `releases/latest/download/<asset>` always resolves; the installers and package managers
rely on that. To release, set `version` in the root `Cargo.toml` and commit both lock files refreshed (`Cargo.lock`,
`crates/gpui/Cargo.lock`: the release builds `--locked`), push the tag `v<version>` (a tag that does not match fails
the run) and publish the draft release the run creates once every platform has built. Running the workflow by hand
without a tag builds the archives only (the run's artifacts): a dry run before tagging, and how to check a change to
the workflow or to how xtask builds the distribution (`dist.rs`, `android.rs`, `ios.rs`, `cargo.rs`).

At 18:30 UTC (except Wednesday release day in Singapore) the same workflow builds the latest `main` and publishes it as the release `nightly`, a
prerelease never marked latest, so `releases/latest` and the package managers keep the stable release. A night
whose `main` the nightly already has builds nothing (the `plan` job compares the commits). There is one `nightly`
tag: each build deletes the previous nightly release and its tag and creates them again at the new commit (moving
the tag through the refs API would need the `workflows` permission when the commits change workflows), so tags do
not pile up. Running the workflow by hand with *nightly* publishes one at once. `install.sh --nightly` installs
it; the CLI keeps the workspace version, and `-V` shows the commit and `nightly`: the dist job builds with
`NSH_CHANNEL=nightly`, which the CLI's build script stamps in, and the nightly release carries `nsh-release.json`
(`{ version, commit }`). Pull
requests and the merge queue never run it: its three builds are CI's longest and held the runners the queue waited for. The binaries are not signed: macOS quarantines downloads from a browser (`xattr -dr
com.apple.quarantine nsh`), and the Linux runtime needs glibc 2.39 and GTK 4.14 or newer (Ubuntu 24.04 and later).

The same tag dispatches `nsh-crates.yml` in the publisher repository, which publishes the library crates to crates.io (secret
`CARGO_REGISTRY_TOKEN`): the main workspace's crates that do not inherit `publish = false` (they set `homepage`,
`readme` and `repository` instead), then `nsh-platform-gpui` from `crates/gpui`. The hosts, the runners,
`nsh-platform-web` and xtask are never published. A new version also sets the `version` of the `nsh-*` entries of
both workspaces' `[workspace.dependencies]` (the run fails otherwise). Crates already on crates.io at that version are
skipped, so a run stopped by crates.io's rate limit on new crates can simply be run again; running it by hand with
*dry run* packages and verifies without uploading.

The CLI build script stamps `-V` / `--version` with seven characters of Git HEAD
(or Cargo's packaged VCS metadata); crate dependency versions stay unchanged.

How users get it (`website/docs/installation.md`):

- `website/public/install.sh` and `install.ps1` (served at `nsh.dev/install.sh`, `/install.ps1`, and
  attached to each release) download the latest archive or `NSH_VERSION`, check its `.sha256` and replace
  `~/.nsh` (`%LOCALAPPDATA%\nsh` on Windows) with it; `~/.local/bin/nsh` links to it, Windows adds `bin` to the
  user's `PATH`. The CLI resolves its own symlink (`runtime::cli_exe`) to find `bin/../runtime`: macOS reports
  `current_exe` as it was run.
- `install.sh --nightly` installs the `nightly` release the same way (`NSH_VERSION=nightly` does too).
- `nsh upgrade [stable|nightly]` (`crates/nsh-cli/src/self_update.rs`) replaces the installed
  distribution in place: the directory holding `bin/nsh` with a `runtime/` beside it, never a checkout's build or
  what Homebrew, Scoop or mise installed (it names their command). It stays on the channel stamped at build time
  unless one is named (as `rustup update nightly`); the stable channel reads the latest tag from the redirect of `releases/latest`, the
  nightly one compares `nsh-release.json`'s commit with its own (neither is an API call, so no rate limit). The
  archive is checked against its `.sha256` and swapped by `nsh_updater::install::Installation::directory`, the
  machinery packaged apps update with (on Windows, entry by entry, descending into `bin` past the running exe).
  Release and component downloads share their timeouts with the TypeScript compiler download
  (`self_update::download_config`). DNS and connection setup each have 30 s. Response headers
  and individual reads each have 60 s. The total limit is 30 minutes per GET, with a separate
  budget for each manual redirect in the release client.
- `install.sh --source` clones the latest `main` into `~/.nsh/source`, builds the release CLI with
  Cargo's existing configuration and links to that executable. Re-running fetches `main`; dirty checkouts
  are preserved and rejected. The checkout stays available for on-demand native runtime builds.
- Homebrew: publishing a stable release runs `.github/workflows/packages.yml`, which fills in
  `.github/packages/nsh.rb` with the archives' checksums and pushes it to `longbridge/homebrew-tap` as
  `Formula/nsh.rb`. It validates the tag and checksum sidecars (`.github/packages/formula.sh`), downloads and
  verifies both archives, then installs and tests the formula on x86_64 Linux before updating the tap, in one job
  that does not wait for the Apple-silicon install check running alongside it: every job queues behind pull request
  CI for GitHub's runners, and waiting for two in turn left the tap up to two hours behind the release. The formula supports Apple-silicon macOS and
  x86_64 Linux, keeps the whole distribution in `libexec` (components are added there when needed), and tests a
  release build and `nsh component list` through the installed symlink.
  Pull requests and pushes to `main` that change the package files run these checks without writing to the tap.
- Scoop: `scoop install nsh` from Scoop's Main bucket, whose bot follows the GitHub releases. The release job also
  attaches `nsh.json` for `scoop install <url>`.
- mise: `mise use nsh` from mise's registry (`github:longbridge/nsh`).

### Runners

Some checks run on the organization's self-hosted runners, which keep their builds between jobs; each job's
`runs-on` says where it runs. On a self-hosted runner a job installs its toolchain without making it the machine's
default (`RUSTUP_TOOLCHAIN` picks it) and skips the dependency caches. The Linux ones (`public`, `Linux`, `X64`) take
one job each and run a job more slowly than GitHub's runners, but a pull request's job waits less for them: they take
the Linux runs of Core, Compat, Examples, TUI, Rust application's `check` and GPUI. Linux's and Windows' `check` stay
on GitHub's runners: the examples' tests in windows run in real time, and on the slower machines they time out waiting
for what they press. So do the jobs that drive a browser (Rust application's `web`, Website). Pull requests from forks and the scheduled runs
on `main` run every check on GitHub's runners.

Distribution and crate publication use GitHub-hosted runners in native-shell/publisher.
Tag pushes dispatch both workflows using the source secret `NATIVE_SHELL_DISPATCH_TOKEN`.
Publishing a stable draft dispatches a nightly refresh. Manual runs start directly
in publisher. See its README for credentials and rerun commands.

### Benchmarks

CI does not run benchmarks: they need a quiet machine for a long time, and the runners are shared. When a change may
affect performance, compare it with `main` locally. Build nsh-engine's test binary on both sides with
`cargo test --release -p nsh-engine --test engine --no-run`, then from `crates/nsh-engine` run
`scripts/bench-compare.py run BASE_BIN HEAD_BIN --json out.json` and `scripts/bench-compare.py table out.json`. It
alternates the two builds for five rounds over `bench_calls`, `bench_components` and `bench_handles` (ignored tests in
`crates/nsh-engine/tests/engine`), keeps each metric's fastest value, and marks a metric more than 10% (and more than
2ns) slower. `bench_gallery_scroll` stays out: it sleeps between frames and takes seconds.

### Homebrew publishing setup and recovery

A maintainer must configure the existing `HOMEBREW_TAP_TOKEN` Actions secret in `longbridge/nsh` (or an organization
secret made available to this repository). It needs **Contents: read and write** on `longbridge/homebrew-tap` only,
and permission to push the tap's default branch under its branch rules. The NSH workflow's own `GITHUB_TOKEN` stays
read-only: it cannot write another repository. Do not grant broader repository access or bypass branch protection.
The job reports a specific error when the tap secret is missing; invalid or expired credentials still fail at checkout
or push. Setting credentials is a maintainer step, separate from merging the workflow change.

After configuring the secret, run **Packages** from the Actions page on `main`, with the published stable tag to sync
(or leave it empty for the latest release). This only updates the tap; it does not build or publish a release. Drafts
and prereleases are refused. Repeating a successful run makes no commit when the formula is unchanged, and an older
version cannot replace a newer formula. Writers queue serially; if another tap contributor advances the branch during
the update, a rejected push can be retried with a fresh run. Use a new dispatch on `main` to apply workflow fixes to an
old release: rerunning an old failed run keeps that run's original workflow revision.

For local generator regression checks, run `python3 -m unittest discover -s .github/packages -v`. The `Packages` PR
check additionally runs Homebrew style, strict audit, installation and the formula's CLI/web-runtime smoke test on
Apple silicon, and installs and tests it on x86_64 Linux. If the Apple-silicon check fails after a release, the tap
already has the new formula: fix it, then dispatch **Packages** again.

## Entries and `cargo run`

Commands that build an app take its entry module or its directory (the current one by default), whose `App.tsx` is
the entry (matched in any case: `crates/nsh-cli/src/entry.rs`). `cargo run` is `xtask run` (the workspace's default
member): the gallery on the machine's own backend (the AppKit host on macOS, the GTK host on Linux, the Win32 host on Windows; `--target` picks another) through `nsh run`, in a process group of its own that is stopped and
started again when a source under `crates/` changes (`crates/xtask/src/run.rs`; it watches the canonical
`crates/`: inotify reports paths under the one watched as given, and the `..` of `CARGO_MANIFEST_DIR/../..` would make
every path look like a dot entry, which is skipped). On Windows the group is a `CREATE_NEW_PROCESS_GROUP` one, stopped
with Ctrl-Break (`nsh` takes it as Ctrl-C and stops its host) and then by closing the kill-on-close job `nsh run` was
put in. The first two lines (`Finished`,
`Running`) are the outer `cargo run`'s own, which only a global `term.quiet` would hide (it would hide `cargo build`'s
too); `cargo xtask [run] [<app>]` is the same task through the alias in `.cargo/config.toml` (`run -q`), without them. xtask
drops the variables `cargo run` sets for it (`CARGO_MANIFEST_DIR`, `CARGO_PKG_*`, ...) first: the builds it and `nsh`
start would inherit them, and since some crates' builds depend on them, every `cargo run` rebuilt ring, taffy and the
rest of what a plain `cargo build` had built.
`.cargo/config.toml` sets `IPHONEOS_DEPLOYMENT_TARGET = 15.0` for Rust and C alike.
