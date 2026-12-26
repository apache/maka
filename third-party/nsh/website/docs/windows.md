---
title: Windows
description: Run TSX and Rust NSH apps on Windows in Win32 windows drawn with Direct2D, package them, embed them in a Win32 app with AppView, and what differs on Windows.
order: 60
group: platforms
---

# Windows

NSH apps also run on Windows. The Windows backend draws them in Win32 windows with Direct2D and lays out text with
DirectWrite; the core, the reactive graph, the renderer, Taffy layout and the native modules are the same
as on iOS and Android, so one app runs everywhere. On Windows, `os()` is `Os::Windows` (`platform.os` is `"windows"`
in TSX) and TSX's `desktop={{…}}` props apply. The window's title, a title bar of the app's own, the menu bar and
context menus come from `nsh_core::element::desktop` in Rust ([Desktop title bars](./rust.md#desktop-title-bars)) and
[`nsh/desktop`](../modules/nsh-desktop.md) in TSX.

## Requirements

- **Windows 10 1809** or later, or Windows 11.
- The **WebView2 Runtime** for web views. It comes with Windows 11 and with Microsoft Edge on Windows 10; without it a
  `WebView` shows a placeholder.
- **Media Foundation codecs** for the video formats your app plays (videos play through Windows' own media stack).
- To build a Rust app's runner: Visual Studio Build Tools with the C++ workload and the Windows SDK. To build NSH's
  Windows runtime (from a checkout, or `cargo xtask dist` on Windows) also LLVM (for QuickJS' bindings).

## Running an app

On Windows, `nsh run` opens the app in a window. A Rust app runs from its directory:

```sh
nsh run                        # --target windows is the default on Windows
```

`nsh` builds a debug runner with your crate and opens the app, with its logs (`log::info!` and the rest) in the
terminal; a change to the crate's Rust code builds the runner again and restarts the app. `cargo run` starts the same
root from the crate's `src/main.rs`, which `nsh init --template rust` writes: [`run_app`](#embedding-in-a-win32-app)
with `AppSource::Rust`. When you build and ship that executable yourself instead of using `nsh package`, see
[Using your own Rust executable](#using-your-own-rust-executable).

A TSX app names its entry, and opens in a 1200×800 window by default, with hot reload, logs in the terminal and the
error overlay as on the other targets:

```sh
nsh run App.tsx
```

In a checkout, `nsh run` builds the development host (`nsh-windows-host.exe`) first; the distribution made on Windows
ships it in `runtime\windows\`. Ctrl-C closes the window, and closing the window ends `nsh run`; the host never
outlives `nsh`, however it ends. The host also runs a built bundle on its own:

```sh
nsh build my-app --release -o build
dist\nsh\runtime\windows\nsh-windows-host --bundle build\bundle.nshc --window-size 390x844   # in a checkout: target\debug\nsh-windows-host
```

`--window-size` is the window's size in points (`<width>x<height>`; TSX apps).

### Performance monitor

`--fps` (`nsh run App.tsx --target windows --fps`, `nsh test --target windows --fps`, the host's `--fps`,
`AppOptions { fps: true, .. }` in a Rust app's `run_app`, the environment variable `NSH_FPS=1`, or the app's own
`setFpsEnabled(true)`) logs the performance monitor's readings once a second
(target `nsh::fps`): frames shown over the display's rate, the main thread's time per frame and its phases (`tick`,
`drain`, `paint`, `present`, `canvas`), the engine's commits, CPU and memory, and how much of the window the frames
redrew (`drawn`: the mean share of its pixels per frame; `whole`: frames that redrew all of it), in the shape the other desktops log
(milliseconds as mean/p50/p95/max). `nsh test --fps -v` shows them and `examples/gallery/tools/perf.py` reads them
([Performance report](./performance-report.md#windows-win32-direct2d)). Measure release builds; the monitor costs
nothing while it is off.

## Packaging

```sh
nsh package --target windows [--run]           # a Rust app, from its directory
nsh package App.tsx --target windows [--run]   # a TSX app
```

Writes a directory, the same as an archive, and an installer:

File and directory names use the app's name without the characters Windows forbids in file names, trailing dots
and spaces dropped, a device name such as `NUL` prefixed with `_`; display metadata keeps the name as written.

```text
.nsh\out\<Name>\
  <Name>.exe             the executable, with the app's icon: a Rust app's own runner, built with its crate; nsh's release runner for TSX
  nsh\bundle.nshc         a TSX app, compiled
  nsh\assets\…           the assets it imports (a Rust crate's `assets!()` too)
  nsh\app.json           the window title, the app id, the version, the appearance and nsh.json's window options
.nsh\out\<Name>.zip
.nsh\out\<Name>.iss        the Inno Setup script for the installer
.nsh\out\<Name>-setup.exe  the installer, when Inno Setup 6 is installed
```

The executable finds `nsh\` next to itself; copy the whole directory (or unpack the `.zip`) wherever the app should
live, or ship the installer. `nsh package` also writes `.nsh\out\<Name>.iss`, an [Inno Setup](https://jrsoftware.org/isinfo.php)
script, and compiles it to `.nsh\out\<Name>-setup.exe` when Inno Setup 6 is installed (`winget install
JRSoftware.InnoSetup`). The installer needs no administrator rights: it installs for the current user in
`%LOCALAPPDATA%\Programs\<Name>`, adds a Start menu shortcut (with the app id, which the taskbar and notifications use)
and an entry in Installed apps that uninstalls it. Its AppId is the app id, so the installer of a newer version
upgrades the installed one in place, closing the app first; the app's data is kept, by upgrades and by the
uninstaller, except what `nsh.json` `windows.removeOnUninstall` names: paths in the app's data directory (`%APPDATA%\<id>`,
or `"dataDir"`) that the uninstaller deletes, such as files the app unpacks or caches there
(`"windows": { "removeOnUninstall": ["engine"] }`). The uninstaller removes the app's [login item](../modules/nsh-desktop.md#opening-at-login) when it starts the copy
it uninstalls. The uninstaller also removes the app's notification registration (its AppUserModelID and the
class that starts the app when a notification is pressed), so Settings stops listing the app and an old notification
does not start the removed executable. With another installer (Velopack, MSIX tooling, your own), run the app with
`--nsh-unregister` from its uninstall step: the app removes the same registration and exits without opening a window. The icon from `nsh.json` is embedded in the executable (Explorer and the taskbar show it)
without any extra tools; packaging on another system keeps the default icon. The app id groups the app's windows in
the taskbar. `--run` launches the app after packaging it. The executable is not signed: sign it with your own
certificate (`signtool`) to distribute it.

A TSX app's executable has only the parts of `nsh/base` the app imports. On x86_64, `nsh package` links nsh's release
runner again from its prebuilt objects (`runtime\windows\nsh-windows-app.link\`) and leaves out the other parts. This
needs neither Rust nor Visual Studio: the linker is the `windows-linker` [component](./installation.md#components),
which the first package downloads. If the link fails, the app gets the prebuilt runner, with every part.

## Using your own Rust executable

A Rust app that needs custom command-line handling, pre-window setup, or its own installer can build and ship its own
Windows binary. That binary starts from `src/main.rs` and calls `nsh_platform_windows::run_app`, instead of using
`nsh package`. The template from `nsh init --template rust` already adds
`#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` so Windows opens no console window.

Because `nsh-platform-windows` is a library, it does not embed Windows resources into your binary. When you ship your
own binary, handle three Windows details:

- **Application manifest and resources.** On Windows, `nsh package` embeds a version resource (`RT_VERSION`, id `1`),
  an icon group (`RT_GROUP_ICON`, id `1`), and an application manifest (`RT_MANIFEST`, id `1`). `nsh-platform-windows`
  loads resource id `1` as the window class icon. Without that icon resource, pass an `.ico` path in `AppOptions::icon`
  for window and notification icons. File Explorer still shows the default executable icon unless `RT_GROUP_ICON` id `1`
  is embedded. The manifest enables Common Controls 6.0 for themed system dialogs and declares `PerMonitorV2` DPI
  awareness. `run_app` still calls `SetProcessDpiAwarenessContext` with `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` as
  a fallback before opening windows. Without the manifest, system dialogs lose visual styles and process DPI awareness
  starts only when `run_app` runs. In `build.rs`, link a compiled `.res` file with `cargo:rustc-link-arg-bins` to embed
  your manifest, icon, and version info. Both `link.exe` and `lld-link` accept a `.res` file without `mt.exe`. The
  manifest `nsh package` embeds is:

  ```xml
  <?xml version="1.0" encoding="UTF-8" standalone="yes"?>
  <assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
    <dependency>
      <dependentAssembly>
        <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
      </dependentAssembly>
    </dependency>
    <application xmlns="urn:schemas-microsoft-com:asm.v3">
      <windowsSettings>
        <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      </windowsSettings>
    </application>
  </assembly>
  ```

- **Process exit and cleanup.** Once the UI thread starts, `nsh_platform_windows::run_app` ends the process with
  `std::process::exit` while that thread stays parked. Parking the UI thread avoids deadlocks in graphics drivers that
  release thread-local device resources under the Windows loader lock. Once running, `run_app` does not return on
  Windows. Code after it and `Drop` guards in `main` never run. On macOS and Linux, `run_app` normally returns so
  `main` can finish cleanup. Put shutdown cleanup in `on_app_quit` from `nsh_core::element::desktop`. The engine awaits
  all `on_app_quit` futures together for at most `QUIT_TIMEOUT` (200 ms) before stopping. For confirmation prompts or
  longer work before exit, register `on_quit_request` and call `quit()` when ready
  ([Quitting](../modules/nsh-desktop.md#quitting)).
- **Notifications and `--nsh-unregister`.** `run_app` always sets `AppOptions::notifications` to `true`. Set
  `AppOptions::app_id` to your own identifier instead of the default `"com.longbridge.nsh.host"`. When your app uses
  notifications, Windows registers that id under `HKEY_CURRENT_USER`. If your `main` parses command-line arguments, let
  `--nsh-unregister` reach `run_app` with the same `app_id`. In a custom installer's uninstall step, invoke the
  executable with `--nsh-unregister` to remove that registration without opening a window, as described in
  [Packaging](#packaging).

## Embedding in a Win32 app

The `nsh-platform-windows` crate (from the NSH repository) gives a Rust Win32 app `AppView`: one NSH engine in a child
window of a window of yours. Each `AppView` is independent; several can run at once. It runs a Rust root, the root
component of your crate:

```rust
use std::rc::Rc;
use nsh_platform_windows::{
    windows::{self, Win32::{Foundation::HWND, System::Ole::OleInitialize, UI::WindowsAndMessaging::MoveWindow}},
    set_ui_sets, AppOptions, AppView, Root,
};

/// Called on the thread that runs your message loop, with your window.
fn embed(parent: HWND) -> windows::core::Result<Rc<AppView>> {
    // Once per thread: COM and OLE (the clipboard, image decoding).
    unsafe { OleInitialize(None)? };
    // Once, before the first view: the UI sets the apps import (NSH's and your crate's).
    set_ui_sets(vec![nsh_base::registry(), my_app::registry()]);
    let view = AppView::new(
        Some(parent),
        AppOptions {
            app_id: "com.example.host".into(),
            ..AppOptions::default()
        },
    )?;
    // register native components here, before loading
    view.load(Root::of::<my_app::App>().into());
    Ok(view)
}

// On WM_SIZE of `parent`:
// unsafe { MoveWindow(view.hwnd(), 0, 0, width, height, true) };
```

A TSX bundle that `nsh build` wrote loads into the same view, with `asset_base` set to its `assets` directory:

```rust
let code = std::fs::read_to_string("app/bundle.js").expect("bundle");
view.load(Bundle::source(code).into());
```

The view is a child window: your message loop runs it, and you place it with `MoveWindow` on its `hwnd()` when the
parent resizes. Make it on the thread of the window it is in: its lifecycle follows that window's top-level
window, the one it was made under. `AppView::load` replaces whatever ran; `stop` (or destroying the window) ends the app. `asset_base`
tells it where `asset:/` URIs resolve (`AssetBase::Directory` or `AssetBase::Http`). Bytecode bundles (`bundle.nshc`)
load with `unsafe { Bundle::bytecode(bytes) }` (or `Bundle::read_trusted(path)`, unsafe too): QuickJS bytecode is trusted input, so
only load it from your own app's files. A standalone window is `nsh_platform_windows::run_app(source, options)`, with
`AppSource::Rust(root)` or `AppSource::Bundle(bundle)`. `Root::tokens` gives a root its [theme](./rust.md#theme) and
`Root::app_id` the id its data is kept under.

`AppOptions::notifications` hands the process's [notifications](../modules/nsh.md#notifications) to the app the view runs:
its banners, presses and badge. It is off by default, so an embedded app's notifications are `unavailable` and your
app's stay yours; `run_app` sets it.

`AppOptions::login_item` gives the app `run_app` runs its [login item](../modules/nsh-desktop.md#opening-at-login): a
value of the current user's `Run` key named by `app_id`, starting this executable. It is off by default and read by
`run_app` alone, so an embedded app never launches at login; the runner of the apps `nsh package` builds sets it.

`AppOptions::cache` (or `AppView::set_cache`, for the apps loaded next) sets where the apps keep their caches, the
[images they download](./images-and-assets.md#kept-on-disk), and how much each keeps (`CacheOptions`: the system's
cache directory and 256 MiB of images by default).

The app's [anchored overlays](../elements/overlay.md) (menus, popovers, a `Select`'s list, tooltips) reach past your
window's edges, each in a popup window of its own over it, as the system's menus show. The popups belong to your
top-level window and follow it.

`AppView::set_locale(Some(locale))` and `AppView::set_font_scale(Some(scale))` give the app your app's language and
text size in place of the system's (`None` follows the system's again): `locale()`, `Intl`, `fontScale()` and text
follow at once ([Device and environment](./device-and-environment.md#in-an-embedding-app)).

`AppView::set_appearance(Appearance::Dark)` (or `Light`) gives the app your app's light or dark mode in place of the
system's, at once and for every app loaded later; `Appearance::System` follows the system's again. An appearance the
app sets itself (`nsh.json` `"appearance"`, `setColorScheme`) still wins, as it does over the system's.

With the `dev` feature, `view.connect_dev_server(url)` loads the app from a `nsh dev` server (`ws://host:port/ws`)
and reloads it as you edit, with errors shown over the view (Ctrl+R or F5 loads the latest build again). Call
`nsh_platform_windows::dev::init_logging()` first for the app's logs to reach the `nsh dev` terminal.

`AppView::set_ui_scale(scale)` is your app's interface zoom over the app (1 is the default, 0.5 to 3): text, spacing,
sizes, borders and images grow together, and the app lays out in a window that many times smaller
([Interface zoom](./device-and-environment.md#interface-zoom)).

`AppView::set_theme_overrides(Some(json))` puts your app's brand over the app's [theme](./tailwind.md#theme-tokens): a theme file
in the format of `nsh.json`'s `"theme"`, whose tokens win over the app's of the same names in light and dark mode
while the app's others stay; classes such as `bg-primary` restyle at once, and apps loaded later start with it
(`None` gives the app its own theme back; a file that does not parse is an error and changes nothing).

Native components are registered with `AppView::register_component`; see
[Native components](./native-components.md#registering-on-windows-rust). A component that returns an embedded `AppView`'s
`hwnd()` from `NativeComponent::window` stacks in your window's composition in view order: your content drawn after the
component (dialogs, menus, later siblings) covers it, and a component inside a rounded clipping parent is clipped to the
same corners. The embedded view's own web views and composed components stack inside it. Its window stays for focus,
IME, UI Automation and input, and yields the pointer to your window where your content covers the component. A plain
Win32 host that places an `AppView::new(Some(parent), ..)` with `MoveWindow` keeps its child window and opaque
background. `set_ui_sets(sets)` sets the UI sets every engine serves: NSH's (`nsh_base::registry()`) and your crates'
(`my_app::registry()`, which `#[native_module]` makes), so the TSX a view loads imports your Rust components and modules
too.

## Presenting from Rust

Rust code that shows system UI (a menu, a dialog, a share flyout) shows it from the surface whose code asked. In a
main-thread task (`run_on_main_thread`), `nsh_platform_windows::presenting_window()` is the top-level window to own
UI that no element anchors: the surface's visible window the user is in; `None` when the surface shows in no visible
window. NSH draws its elements itself, so an element has no window of its own: `element_bounds(node)` gives the window
an element of that surface shows in (the node of its `ref`, a `NodeRef` argument of a module function; `ROOT_ID` for
the surface's root), its bounds in that window's client area in points, and the window's scale factor, for a menu
that opens at the element. Read both while the task runs. They are for anchoring and presenting system UI only: a
module never changes, re-parents, restyles or destroys a window NSH owns, nor draws into it.

## What differs on Windows

The environment is a desktop's: the safe area and the keyboard height are 0, `idiom()` is the desktop
(`platform.idiom` is `"desktop"`) and `os_version()` (`platform.version`) is `"10.0"` (on Windows 11 too: Windows kept the version number). Dark mode
follows Settings > Personalization > Colors live, `fontScale()` the Text size setting, reduce motion the animation
effects setting and the locale the user's regional format. See [Device and environment](./device-and-environment.md).

The `cursor` style follows updates while the mouse rests over a view. When a batch changes the cursor,
Windows applies the new shape or `"none"` after the whole batch, using the view under the pointer in
the client area of the app window, including an app-owned window. Removing a view with `cursor: "grab"`
or `"grabbing"`, such as a drag preview, also refreshes the cursor under the pointer.
The title bar and resize borders keep their system cursors.

An app declares its windows with [`<Window>` and `Window.open`](../modules/nsh-desktop.md#windows): each is a
top-level window drawn by the app's engine and running in its one JS runtime, so it shares the app's signals and
modules directly. A normal window has its own taskbar button; dialogs, panels and popups with a parent are owned by
that window. The app host is an invisible message-only dispatcher with a hidden surface: closing any user window
closes only that window, and closing the last one quits only when the app's quit mode says so (the Windows default).

### Keyboard

| Keys | Do |
|---|---|
| Return | In an `Input`, what `submitBehavior` says: submit (`onSubmit`), submit and leave the field, or a new line (multiline inputs) |
| Shift+Return, Alt+Return | A new line in a multiline input whose return submits (Ctrl+Return submits) |
| Tab, Shift+Tab | The next / previous text field, within the newest dialog; the field's text is selected, as in Windows' dialogs |
| Escape | Leaves a focused field outside a dialog (a field inside the newest dialog hands Escape to that dialog); else clears a text selection, then closes the newest dialog or goes back |
| Alt+Left, Browser Back key, mouse back button | Go back (also from a field) |
| Ctrl+arrows, Home / End, Ctrl+Home / End, with Shift; Ctrl+Backspace / Delete | Move, select and delete by word and line in a field, as in every Windows app |
| Ctrl+Z, Ctrl+Y, Ctrl+X / C / V / A; Shift+Delete, Ctrl+Insert, Shift+Insert | Undo, redo, cut, copy, paste, select all (a `masked` field refuses cut and copy); Ctrl+A / Ctrl+C select and copy selectable text |
| Arrows; Page Up / Down, Space, Shift+Space; Home / End, Ctrl+Home / End | Scroll the scroll view around the focused view or under the mouse by a line, a page, to the start / end (not while a field has the focus) |
| F11, Alt+F4 | Full screen for the window with the keyboard focus, if it can be resized and maximized; close the window (`nsh package` and `nsh run` apps) |
| Ctrl+R, F5 | Reload the latest build (`nsh run`) |

Shortcuts work with any keyboard layout (on a Cyrillic or Greek one, Ctrl+C is the key that types C on a US layout).
A return that commits an input method's composition (Chinese, Japanese, ...) never submits. `onKeyPress` reports
what React Native reports: the typed text, `"Enter"`, `"Backspace"`, and `"Escape"`; pasted text is not reported.

The app's own shortcuts ([`keymap`](../modules/nsh.md#keymap)) come before a focused field's keys, navigation
and scrolling; Alt+F4, F11 and Ctrl+Q cannot be bound.

Different, or not supported:

- **`WebView`**: a page inside a view with a 3D transform (perspective) is not shown, and a `backdropFilter` over a
  page does not blur it. `baseUrl` takes `http(s)` URLs and those of a scheme the web view serves. A native component that brings a window of its own
  stays above everything NSH draws.
- **Video**: the formats the installed codecs decode; the control bar always shows with `controls`.
- **`mixBlendMode` and `backdropFilter`** are drawn, but not inside a view that has a `filter` or a 3D transform.
- **`borderCurve: "continuous"`** smooths view backgrounds, borders, shadows and clips. Separate native surfaces
  such as WebView2 keep circular corners.
- **Text**: color emoji from COLR fonts only; small caps only where the font has them.
- **Text inputs**: a finger's tap on an `Input` or an `Editor` opens Windows' touch keyboard, if Settings > Time &
  language > Typing > Touch keyboard lets it (by default, when no keyboard is attached); `focus()` does not. Keyboard
  types and autofill do not apply. Tab moves between text fields. A right click opens the edit menu (Undo, Cut, Copy,
  Paste, Delete, Select All), as on selectable text (Copy, Select All).
- **Input accessory views** and the **status bar** (no desktop equivalent).

## See also

- [Sign and distribute](./packaging.md#sign-and-distribute)
- [CLI](./cli.md): `nsh run --target windows`, `nsh package --target windows`
- [Packaging](./packaging.md)
- [Platform-specific code](./platform-specific.md)
