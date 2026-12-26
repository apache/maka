---
title: Dev Server and Debugging
description: Run TSX and Rust apps with nsh run and nsh dev, connect simulators, emulators and devices, and use rebuilds, hot module replacement, logs, the error overlay and source-mapped stacks.
order: 20
group: tools
---

# Dev Server and Debugging

During development, NSH builds your app on every save. A Rust app (`nsh.json` names its `"root"`) is built into its
own runner, which `nsh run` starts; a change to its crate builds it again and restarts the app. A TSX app is pushed to
every connected host, which updates in place. Two commands do this:

- `nsh run` builds the app **and** launches it: an AppKit window on macOS, a GTK window on Linux, a Win32 window
  on Windows, an iOS simulator, an Android device or emulator, or a browser page. For TSX it also starts the dev
  server, which the development host connects to.
- `nsh dev --server-only` starts the dev server for TSX, for hosts you start yourself: your own app with the
  development SDK, a device on the network, or several hosts at once.

```sh
# A Rust app, from its directory
nsh run                             # AppKit window (macOS); GTK window (Linux); Win32 window (Windows)
nsh run --target ios                # iOS simulator
nsh run --target android            # Android device or emulator

# A TSX app
nsh run App.tsx                     # AppKit window (macOS); GTK window (Linux); Win32 window (Windows)
nsh run App.tsx --target macos      # AppKit window (macOS)
nsh run App.tsx --target ios        # iOS simulator
nsh run App.tsx --target android    # Android device or emulator
nsh dev App.tsx --server-only       # server only
```

`nsh dev` also opens the native host by default; mobile hosts use `--target ios` or `--target android`.

## `nsh run`

| Flag | Description |
|---|---|
| `--target <macos \| linux \| windows \| ios \| android \| gpui \| web \| catalyst>` | Where to run. Default `macos` on macOS (AppKit), `linux` on Linux, `windows` on Windows. A Rust app runs on all of them but `gpui`, which embeds its root in a GPUI app ([GPUI](./gpui.md)). |
| `--device <name, UDID or serial>` | The iOS simulator to use, by name or UDID. Default: a booted one, else the newest iPhone (booted for you). With `--target android`: the device or emulator, by its serial (as `adb devices` lists it). Default: the one `ANDROID_SERIAL` names, else the first one. |
| `--port <port>` | Dev server port, replacing the previous NSH session on it. Default: the port this app had last, replacing its previous session, else the first free one from 8790. |
| `--release` | Serve release builds of TSX (minified, no debug info, no hot updates). |
| `--trace` | Log the time of every commit on the host (TSX apps). |

What each target does:

- **`macos`** (macOS) runs the AppKit development host, a desktop app in a 1200×800 window. Stopping `nsh run`
  (Ctrl-C, or `kill`) closes it, and closing the window ends `nsh run`; Cmd+R reloads the latest build. Requires
  macOS 14 or later ([macOS](./macos.md)).
- **`linux`** (Linux) runs the GTK development host in a 390×844 window, the same way: stopping `nsh run` closes
  it, closing the window ends `nsh run`. Requires GTK 4.14 or later ([Linux](./linux.md)).
- **`windows`** (Windows) runs the Win32 development host in a 1200×800 window, the same way; the host never outlives
  `nsh run`, even when the console is closed. Requires Windows 10 1809 or later ([Windows](./windows.md)).
- **`ios`** installs the development host in the simulator, launches it pointed at the dev server and keeps watching.
  The simulator shares the Mac's network, so the host reaches the server on `127.0.0.1`; a paired iPhone or iPad
  (`--device`, signed with `--sign` and `--profile`) reaches it at the Mac's LAN address or, when the Mac has none,
  over the USB cable through the device's CoreDevice tunnel. Stopping `nsh run` (Ctrl-C)
  closes the host, which would otherwise join the next session. Requires Xcode.
- **`android`** installs the development host APK (rebuilt when the runtime or its manifest changes), runs
  `adb reverse tcp:<port> tcp:<port>` so the device's own `127.0.0.1` reaches the server, and starts it. Works with an
  emulator or a USB device. Requires the Android SDK (`ANDROID_HOME`). When `nsh run` ends (Ctrl-C too), it stops the
  host and removes that port forwarding, so the host does not join the next session.

**Development tool:** `catalyst` (macOS) runs the iOS development host as a Mac Catalyst app, only when you need it: to check behavior specific to Catalyst, or an app that embeds NSH in a Mac Catalyst app. It starts and stops with `nsh run` as `macos` does.

When `nsh run` ends, however it ends, it stops the host it started: it closes the macOS, Linux or Windows host, terminates the
development host in the simulator, force-stops it on the device, or quits the Catalyst app.

For a Rust app each target runs the app's own runner, built with its crate: the desktops a debug build in place, with
its output in the terminal; iOS and Android a package of it, installed. For TSX the hosts are generic: they run any
NSH app the server sends, so there is nothing to build per app (an app with a crate of its own gets hosts built with
it).

The development host still runs as the app: it takes the app's `id`, `name` and `icon` from `nsh.json`, so the home
screen, the launcher, the Dock and the app switcher show the app, and what it stores stays under its own id. On iOS
and Android the host is installed under the app's id (on Android adapted to a package name as its packages are), with
the app's name and its `icon` for that platform; changing one of them reinstalls the host. Its keychain items (iOS),
data and permissions belong to that id, so two apps never share them, and they stay when the host is updated. An app
whose `nsh.json` has no `id` runs in the shared host, `com.longbridge.nsh.host`, named NshDev; without a `name` or an
`icon` the host keeps NSH's, and an icon file it cannot read is a warning, not an error. The macOS and Windows hosts
run without an app bundle and show the app's name and icon too. `nsh test` runs every app its tests open in the shared
host, and `--target catalyst` keeps the shared identity, so it does not collide with the app's Mac package.

## `nsh dev`

```sh
nsh dev App.tsx --server-only
```

```text
✓ Built App.tsx (3.2 KB js, 9.8 KB bytecode, 21ms)
→ dev server ws://127.0.0.1:8790/ws
  devices on this network: ws://192.168.1.20:8790/ws
```

| Flag | Description |
|---|---|
| `--port <port>` | Dev server port. As for `nsh run`; with `--server-only`, the default is 8790, replacing the previous NSH session on it. |
| `--host <ipv4>` | IPv4 address to bind. Defaults to `0.0.0.0` for `--server-only` and `--target ios`, `android` or `web`, and `127.0.0.1` for local targets. With `--target android`, only `127.0.0.1` and `0.0.0.0` are supported (`adb reverse` forwards to this machine's `127.0.0.1`). |
| `--release` | Serve release builds. |

By default, `nsh dev --server-only` listens on every address of this computer (`0.0.0.0`), so phones and other machines on the network can
connect. `nsh run` and `nsh dev` with a host on this computer (a window, the terminal, Catalyst) default to `127.0.0.1`;
with `--target ios`, `android` or `web` they default to every address, as `--server-only` does. Pass `--host <ipv4>` to override the bind address—for example, `nsh dev App.tsx --server-only --host 127.0.0.1` keeps a server-only session on loopback only.

Connect hosts to the printed URL:

- **Your own iOS app**, linked with `NativeShellDev.xcframework`:
  `try app.connectDevServer(URL(string: "ws://192.168.1.20:8790/ws")!)`. See [Embedding in iOS apps](./ios.md#development).
- **Your own Android app**, with `nsh-dev.aar`: `nsh.connectDevServer("ws://192.168.1.20:8790/ws")`, or
  `adb reverse tcp:8790 tcp:8790` and `ws://127.0.0.1:8790/ws`. See [Embedding in Android apps](./android.md#development).

Any number of hosts can be connected at once; every build goes to all of them. A host that connects later receives the
current build right away. A host that cannot run the app, because it lacks a UI set the app imports (a development
host built for another app), gets no build: it shows why, and the terminal prints a `warn` line with the command that
installs the app's host.

> [!NOTE]
> A device on the LAN needs to reach your computer on the dev server's port: same network, no firewall in between.
> Assets are served over plain HTTP from the same port: the files the app imports, and the images, fonts, audio and
> video in its directory outside hidden directories. Its sources and configuration (`nsh.json`, `.env`) stay on your
> computer. The WebSocket takes the development hosts and the dev server's own web page.

## Reloading on your terms

A save does not interrupt the app you are using. The first build runs as it comes; after that the host keeps each new
build and shows a small **Update ready · Reload** button at the top of the window. Click it, or press Cmd+R (Ctrl+R on
Linux and Windows), to apply the latest build: a hot update when it applies to what the app runs (below), the whole
bundle otherwise. Several saves before you reload make one prompt with the latest build, so you can keep typing in a
form while you, or an agent, edit the code. A build error still shows the [error overlay](#the-error-overlay) at once, and
the app keeps running the last build that worked.

Test sessions apply each build at once: `nsh test` runs its own, and a host `nsh test --attach` drives applies the build
that waits before each step. The desktop hosts (macOS, Linux, Windows and the GPUI backend) ask first; iOS, Android, the web and the terminal
host still apply each build as it comes.

To have the desktop hosts apply each build as it comes too, run with `--auto-reload` (or set `NSH_AUTO_RELOAD=1`):
`nsh run --auto-reload`, `nsh dev --auto-reload`. There is no prompt then, and a change to the app's Rust code restarts
the app at once. It is off by default; use it for quick layout iteration, or as a way out when the prompt cannot be
reached.

## Rust edits

Rust is compiled: a change to an app's crate, or to a crate it depends on by path, builds the app again. While a host
that asks before reloading is connected, `nsh run` builds the new code while the running app stays open and usable, then
the host shows the same **Update ready · Reload** prompt; reloading starts the app again with the new code. A build
error is printed in the terminal and shown in the app, which keeps running; the next save that compiles offers the
reload. Without such a host, `nsh run` restarts the app as soon as the code changed. The app's state starts afresh
after a restart; keep what must survive one in [storage](../modules/nsh.md#storage). In an app with TSX and Rust, TSX
edits stay hot updates (below).

## Hot module replacement

TSX development builds keep one module per source file. When you save, NSH rebuilds, compares the modules with the last
good build and sends a **patch** with only the modules that changed. The host applies it in place in well under a
millisecond; from saving a file to seeing the change takes roughly 120 ms.

What happens to your app:

- **Only the components you edited render again.** Every top-level component (a capitalized function that returns JSX)
  is wrapped in a stable proxy. When its code changes (or the rest of its module's code, which it may use), its
  instances render again with the new code; components whose code did not change keep their instances, and with them
  their signals and state. Edit a button's style and the
  screen stays where it was, with the same input text and scroll position.
- **The field you type in keeps the focus.** When its component renders again, the field stays focused with the caret
  where it was, and a phone's keyboard stays up. Text kept in a signal outside the component stays too. An `Editor` or
  `RichEditor` keeps the focus but not the caret, and in a browser the field keeps the focus only while the browser's
  window is the active one.
- **Modules that changed run again**, and so do the modules importing a changed module that cannot take the update
  by itself, up to the entry. Module-level code therefore runs again, except for what keeps its state:
- **Top-level signals and navigation stacks keep their state**: a `const` made by `signal(…)` or `createNavStack(…)` at the
  top of a module keeps its value (a stack its pages) across edits, as long as its own initializer is the same;
  change the initializer (`signal(0)` to `signal(10)`) to start afresh.
- **Top-level `context()` objects keep their identity**, taking the new default value, so providers and consumers in
  different modules keep matching.
- **Top-level effects, computeds and resources are made again.** An old `effect` ends before its module runs again. An
  old `computed` or `resource` keeps running only while something reads it, such as a component you did not edit. On
  the web, the old ones keep running until you reload the page.
- **Editing the entry keeps the app mounted.** `mount(App)` (or `mount(() => <App />)`) run again with the same
  component keeps what it mounted: only the components you edited render again. Edit `App` itself and it renders
  again, with what it renders (their own state starts afresh), but a navigator made at the top of the module keeps its
  routes, so a pushed screen stays pushed. A `mount` call that changed (another component, props) mounts the app
  again.
- **A component that throws** reports the error and renders nothing until you fix it; the rest of the app keeps
  running. The next good save recovers.

The host **reloads the whole app** instead of patching when:

- the change imports an NSH module the running app did not import yet (for example the first `import … from "nsh"`);
- the app's `capabilities` in `nsh.json` changed;
- the host is not running the build the patch is based on (it just connected, or a previous load failed);
- a patch cannot be applied.

> [!TIP]
> State a component keeps in its own signals resets when that component, or one that renders it, is edited. Keep
> state that must survive edits in top-level signals (or a store module), and make navigators at the top of a module.

`--release` serves release builds, without hot updates: every save reloads the app. Use it to check the minified build.
Anything loaded from a dev server, `--release` or not, skips the runtime's hardening (`eval` stays available); see
[Sandbox and capabilities](./sandbox-and-capabilities.md#hardening).

## Logs

A Rust app logs with the `log` crate (`log::info!`, `log::warn!`, `log::error!`): `nsh run` shows the lines in its
terminal, with the app's output, on the desktops and in the iOS simulator.

In TSX, `console.log`, `console.info`, `console.debug`, `console.warn` and `console.error` go to the native log with
target `js`. While a host is connected, its log lines are forwarded to the terminal running `nsh run` / `nsh dev`: your
`console.log` lines as they are (prefixed with the device's name when several devices are connected), warnings and
errors after the device's name:

```text
• iPhone 16 Pro connected, build 1
loading more after 1000
warn iPhone 16 Pro: deprecated option
error iPhone 16 Pro: uncaught exception: TypeError: cannot read property 'id' of undefined
          at Row (demos/Photos.tsx:18:22)
```

`console.log` formats values like a browser console: strings as they are, errors with their stack, functions by name,
objects and arrays as JSON. When the host is not connected, its logs go to Xcode's console on iOS (when Xcode runs the
app) and to `adb logcat` on Android; a packaged app's go to the platform's log
([A packaged app's logs](#a-packaged-apps-logs)).

A promise that is rejected and still has no handler once the work that rejected it is done (its microtasks ran) is
logged as an error too, the way a browser reports it: an `async` function that throws while nobody awaits it, a
`Promise.reject(…)` nobody catches, a call into Rust that fails with nothing waiting for it. The line goes wherever
`console.error` goes (the terminal, the platform's log, the browser console on the web), with its stack pointing at
your sources:

```text
error iPhone 16 Pro: unhandled rejection: Error: HTTP 404
          at loadProfile (App.tsx:12:11)
```

A handler attached later in the same turn (`const p = load(); …; p.catch(…)`) counts as handling it. Await the
promise or give it a `.catch` where the failure matters.

The rest of the terminal is one line per step (`✓` done, `→` where to connect, `•` what a device did); the output of
the tools NSH runs (cargo, the hosts themselves) is only printed when one fails. `nsh run -v` (or `NSH_VERBOSE=1`)
prints everything: every log line with its level and source, cargo's output and the hosts' own.

`--trace` adds the cost of every commit:

```text
perf commit: 10 ops, 151µs (list js 2µs), 8 mount items, 27 nodes
```

See [Testing](./testing-and-trace.md) for what these numbers mean.

### A packaged app's logs

On macOS and iOS a packaged app logs to the unified log: its warnings and errors, and its `js` lines (`console.log`,
`console.info`, `console.warn`, `console.error`, unhandled rejections). The subsystem is the app's id (`nsh.json`
`"id"`, its bundle identifier) and the category the line's target: `js` for `console.*`, a Rust module's path for
Rust's lines (`nsh_engine::updates`). In Console, pick
the Mac or a connected iPhone, start streaming and search for `subsystem:com.example.notes`; in a terminal, `log` reads
them:

```sh
log stream --predicate 'subsystem == "com.example.notes"'                              # as they come
log show --last 1h --predicate 'subsystem == "com.example.notes" AND category == "js"'   # the last hour's console.* lines
xcrun simctl spawn booted log stream --predicate 'subsystem == "com.example.notes"'     # an app in the iOS simulator
```

Errors are the log's errors (`messageType == error` in a predicate) and warnings start with `WARN`; a line longer than
about 1 KB continues in the entries after it. A Mac app also prints its lines to its standard error wherever that goes:
the terminal it was started from, a file (`2> app.log`, `open --stderr app.log`, launchd's `StandardErrorPath`) or a
pipe. An iOS app embedding `NativeShell.xcframework` logs the same lines under its own bundle identifier, and Xcode's
console shows them while Xcode runs it, also with `OS_ACTIVITY_MODE=disable` in the scheme.

Android apps log to logcat (`adb logcat -s nsh`), Windows apps to the debugger's output (`OutputDebugString`, which
DebugView and Visual Studio show) and Linux apps to their standard error. On Android a panic of Rust code is logged
too, as an error starting with `panic:` with the thread, the place and the message, also when the app has a logger of
its own.

An app can collect these lines itself: a `log` logger its own crate installs in its `#[native_module]` entry
(`log::set_logger`) takes the place of NSH's in the app, with the level it sets, and also gets the app's uncaught
exceptions and unhandled rejections. This works on macOS, iOS, Windows, Linux and Android.

#### Log files and levels on the desktop

A packaged macOS, Windows or Linux app also writes its log lines to a file in its data directory, `logs/app.log`,
beside the platform's log. An app can choose another directory for the files with `nsh.json` `logDir`
([Project structure](./project-structure.md)); the table is the default:

| Platform | Log file |
|---|---|
| macOS | `~/Library/Application Support/<app id>/logs/app.log` |
| Windows | `%APPDATA%\<app id>\logs\app.log` |
| Linux | `$XDG_DATA_HOME/<app id>/logs/app.log` (`~/.local/share/<app id>/logs/app.log`) |

Each line has the time in UTC, the level, the target and the message:
`2026-11-12T08:30:05.123Z INFO  js: signed in`. At 5 MB the file becomes `app.1.log` and a new `app.log` starts; the
three files before it are kept (`app.1.log` to `app.3.log`). The app runs on as usual when the file cannot be written.

`log_file()` in Rust and `process.logFile` in TSX give the file's path, so the app can attach it to a diagnostics
report or offer to open its folder; it is `None` (`null`) where the lines go to the platform's log only (development
hosts, embedding apps, mobile, the web).

```tsx tabs
import process from "process";

const report = { logFile: process.logFile, version: "1.4.0" };
```

```rust tabs
use nsh_core::prelude::*;

// The log file shown selected in Finder, File Explorer or the file manager.
if let Some(file) = log_file() {
    spawn(async move {
        let _ = reveal_path(file).await;
    });
}
```

By default a packaged app logs its warnings, errors and `js` lines (every line from info up under `nsh run`). The
`RUST_LOG` environment variable sets the levels instead, in `env_logger`'s syntax, for the file and the platform's
log alike:

```sh
RUST_LOG=info ./notes                                  # every line from info up
RUST_LOG=warn,notes=debug,js=info ./notes              # the app's crate in detail
```

On Windows set it for one run in PowerShell (`$env:RUST_LOG="info"; .\Notes.exe`), or for the user in the system's
environment variables.

When Rust code panics, the file records it whatever the levels: an `ERROR panic:` line with the words Rust prints (the
thread, the place and the message), and the backtrace when `RUST_BACKTRACE=1` is set. A packaged app's standard error
is often out of sight (a Windows GUI program, a Mac app opened from Finder), so this file is where a crash's cause can
be read.

## The error overlay

These errors show a red overlay over the app on the host, with the message and stack:

- a build failure (a syntax error, an unknown element, a missing import), with a code frame pointing at the line;
- an error while the bundle is evaluated;
- an uncaught exception in an event handler, timer or effect.

Tap the overlay to dismiss it. It also disappears on the next successful reload. Build failures are printed in the
terminal too:

```text
error building App.tsx failed
App.tsx

  x <Buton> names nothing in scope
   ,-[3:11]
 2 | function App() {
 3 |   return <Buton />;
   :           ^^^^^
 4 | }
```

The bundler removes TypeScript types without checking them; run [`nsh check`](./cli.md#nsh-check) (TypeScript's
native compiler with the `tsconfig.json` `nsh init` writes; no Node needed) or rely on your editor for type errors.

In release builds (an embedding app with the release SDK, a packaged app), errors are logged and passed to the host
app's error handler (`NshAppView.onError`, `NshView.setErrorListener`) but not shown over the app.

## Source maps and stack traces

Bundling produces a source map that composes every step (TypeScript → JSX → the bundle), and it is sent along with each
build. Before a stack trace is printed or shown, the runtime rewrites the bundle's positions to your sources, so stacks
point at `App.tsx:2:28`, not at the bundle:

```text
error Mac Catalyst: uncaught exception: Error: tap boom
          at <anonymous> (App.tsx:2:58)
```

`nsh build` writes the map as `bundle.js.map`; an embedding app that loads a bundle from a folder reads it from next to
the bundle, and [signed packages](./signed-packages.md) carry it too, unless it is kept next to the package and applied
with `nsh symbolicate` ([Errors from published packages](./signed-packages.md#errors-from-published-packages)).

### Errors from a packaged app

`nsh package` writes the map next to the package and leaves it out of the app, so what you hand out does not contain
your sources:

```text
✓ Wrote the source map to .nsh/out/Notes-macos.map (6.1 KB)
```

The packaged app logs positions in the bundle. `nsh symbolicate` turns them into yours, in one stack or a whole log
file:

```sh
nsh symbolicate .nsh/out/Notes-macos.map app.log
```

```text
2026-12-23T11:01:06.399Z ERROR js: uncaught exception: Error: boom
    at a (App.tsx:4:3)
```

The file is named `<Name>-<target>.map`, and the next `nsh package` for that target replaces it. A map fits only the
build it was written with, so keep it with each release, and leave it out when you upload the packages: it holds your
app's original sources. A Rust app has no bundle and gets no map; neither does the web, where the browser reports
positions in the site's own files.

## Debugging tips

- **Nothing updates after an edit**: check the terminal for a build error; the overlay shows it on the host too.
- **The app keeps old state you expected to reset**: hot replacement keeps unchanged components' state, top-level
  signals and navigators on purpose. Restart with Ctrl-C and `nsh run`, or change the state's initializer.
- **A request fails only in a packaged or embedded build**: check the app's [capabilities](./sandbox-and-capabilities.md);
  refusals are logged with the key to add.
- **Something is slow**: reproduce it headless with [`nsh test --trace`](./testing-and-trace.md), which prints every
  native view operation, or run a TSX app with `--trace`.
- **Type errors in the editor**: `nsh run` and `nsh dev` keep `.nsh/types` up to date; see
  [Project structure](./project-structure.md).
- **A page in a web view misbehaves**: in `nsh run` and `nsh dev`, open it in the web engine's developer tools
  ([Inspecting the page](./web-view-and-video.md#inspecting-the-page)); packaged apps' pages cannot be inspected.

## See also

- [CLI](./cli.md)
- [Testing](./testing-and-trace.md)
- [Embedding in iOS apps](./ios.md), [Embedding in Android apps](./android.md)
