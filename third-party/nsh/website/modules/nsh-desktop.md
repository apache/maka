---
title: nsh/desktop
description: "Desktop-only APIs: the app's windows (all of them first-class, their kinds, attributes, state and events), the displays, a title bar of the app's own, the application menu, context menus, the tray and global shortcuts."
order: 12.5
---

# nsh/desktop

`nsh/desktop` holds what only desktops have: the app's windows and their title bars, the displays, the application menu and context menus, the tray and global shortcuts. It works on macOS, Windows and Linux. Rust code finds the same in `nsh_core::element::desktop`: windows (`window()`), the window a component renders in (`current_window()`, a `WindowRef`), the displays (`displays`), `quit`, `restart`, opening at login (`launch_at_login`, `set_launch_at_login`), the application menu and context menus (`set_application_menu`, `popup_menu`, made of `MenuItem`s), the tray (`set_tray`) and global shortcuts (`register_global_shortcut`), and marks draggable views with `.window_drag(true)`; TSX imports `nsh/desktop`. The module can be imported on every platform, so one bundle runs everywhere: on iOS and Android its functions do nothing, and `isAvailable` tells you whether its windows and menus are there. An app that declares capabilities needs `"application": true` for the application menu, the tray, global shortcuts, `quit` and quit requests, `restart`, the quit mode and launching at login ([capabilities](../docs/sandbox-and-capabilities.md#application)); without it they do nothing. Context menus and the app's windows (granted by `windows`) need no `application`.

```tsx tabs
import {
  Application,
  currentWindow,
  displays,
  focusedWindow,
  isAvailable,
  Menu,
  titleBar,
  Window,
  windows,
  windowState,
} from "nsh/desktop";
```

```rust tabs
use nsh_core::{
    desktop::{MenuRole, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowKind, WindowMode},
    element::desktop::{
        MenuItem, current_window, displays, popup_menu, quit, set_application_menu, title_bar,
        window,
    },
    prelude::*,
};
```

In the AppKit and Win32 backends, the menus NSH builds and role items without an explicit label follow the language selected by `nsh/i18n`, including changes while the app runs. Built-in menu translations cover English, Japanese, Simplified Chinese, Traditional Chinese, Korean, Spanish, French, German, Portuguese, Russian and Italian; other languages fall back to English. An item's own `label` always takes precedence.

## isAvailable

```ts
const isAvailable: boolean;
```

`true` where this module's window and menu APIs work: macOS, Windows and Linux, but not a terminal app (which fills the terminal with its one surface and has no windows); `false` elsewhere. Rust: a desktop OS whose idiom is not `Terminal`.

[`platform.desktop`](./nsh.md#platform) is the broader check for desktop behavior (`desktop={{…}}` props, `platform.select({ desktop })`): it also holds in browsers in the desktop idiom, which run in the browser's own window. Gate desktop layout, density and input on `platform.desktop`, and windows and menus on `isAvailable`.

## Windows

Every window of an app renders from the app's one engine: all windows share its signals, context, theme and modules, so there is no messaging between windows. Each window is a `WindowRef`, with the same API and the same standing; `"main"` is only the id an app often gives its first window.

- A window is declared in the app root with [`<Window>`](#window), or opened imperatively with [`Window.open`](#windowopen).
- [`currentWindow()`](#currentwindow) is the window the calling component renders in; `windows()`, `focusedWindow()` and `Window.get(id)` find the others.
- What only the app changes (the title, the title bar, the level, the look, the close policies) are the window's [attributes](#attributes): `<Window>`'s props and `set()`. What the user also changes (the bounds, the mode, being open) starts from a `default…` option, changes through requests (`setMode`, `setBounds`, `close`, …) and comes back in [`state()`](#the-windows-state-and-the-displays) and the [events](#events).
- Requests return nothing: the platform may adjust or decline one (a window manager places windows itself, a display was unplugged), and `state()` reports what happened.
- Closing a window destroys only that window and disposes its signals and effects. The app keeps running until its quit mode says otherwise.

The app host is invisible. nsh.json's [`window`](#the-app-host-and-the-first-window) supplies launch defaults for the first window the app declares; it does not create one.

### Window

```ts
const Window: Component<WindowProps> & {
  open(component: () => JSX.Element, options: WindowOptions): WindowRef;
  get(id: string): WindowRef | null;
};

interface WindowProps extends WindowOptions {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (event: { open: boolean; reason: WindowCloseCause }) => void;
  onClosePress?: (event: { reason: CloseReason }) => void;
  onFocusChange?: (event: { focused: boolean }) => void;
  onModeChange?: (event: { mode: WindowMode; minimized: boolean }) => void;
  onBoundsChange?: (event: { bounds: Bounds }) => void;
  onDisplayChange?: (event: { display: Display }) => void;
  children?: JSX.Element;
}
```

On the desktops, `<Window>` is a window, controlled as a [`Dialog`](./nsh-base.md) is: it is open while `open` is not `false` (`defaultOpen` without `open`, `true` by default) and closes when its scene unmounts. At the top level of an app root it is one of the app's windows; inside another window's content it is a scene of that window and closes with it. It never renders as a view: its children are the root of its own tree, with their own reactive owner, so closing the window disposes its signals, effects and key bindings while the app root's state survives. They still read the app's shared context and signals, and `currentWindow()` inside is this window. When the window closes other than by its `open` prop, `onOpenChange({ open: false, reason })` tells the app, which sets `open` from it. The reasons are `"closePress"` (the user closed it), `"escape"` (`closeOnEscape`), `"blur"` (`closeOnBlur`), `"parentClose"` (its parent closed) and `"close"` (the app called its `WindowRef.close()`). Off the desktops (iOS, Android, the web and a terminal app) there are no windows: a `<Window>` renders its content, while open, as part of the app's one surface; its `ref` is not set and `currentWindow()` is the app's one surface, as the old main window was.

Its props are its [options](#options) and [attributes](#attributes); the attributes are reactive, so `title={`${doc().name} – Editor`}` follows the signal.

```tsx tabs
import { signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { Window } from "nsh/desktop";

const inspector = signal(false);

function Toolbar() {
  return (
    <View>
      <Button onPress={() => inspector.set(true)}>
        <Text>Inspector</Text>
      </Button>
      <Window
        id="inspector"
        kind="panel"
        title="Inspector"
        defaultSize={{ width: 320, height: 560 }}
        open={inspector()}
        onOpenChange={({ open }) => inspector.set(open)}
      >
        <InspectorPanel />
      </Window>
    </View>
  );
}
```

```rust tabs
#[component]
fn Inspector(open: Signal<bool>) -> impl IntoElement {
    window()
        .id("inspector")
        .kind(WindowKind::Panel)
        .title("Inspector")
        .default_size(size(px(320.0), px(560.0)))
        .open(open)
        .on_open_change(move |e| open.set(e.open))
        .content(inspector_panel)
}
```

In Rust, `window()` is a builder: `.id()`, `.kind()`, `.parent()`, `.modal()`, `.default_size()`, `.default_position()`, `.display()`, `.default_mode()`, `.restore_bounds()`, `.title()` and `.attributes(..)` (a `WindowAttributes`, a signal of one or a closure), `.open(..)`, `.on_open_change(..)`, `.on_close_press(..)` and `.content(..)` (made each time it opens); `current_window()` in its content is its `WindowRef`. Off the desktops `<Window>` and `window()` show their content in the one surface instead of a window.

### Window.open

`Window.open(Component, options)` is the imperative form of `<Window>`: it renders `Component` in a window of its own and returns its `WindowRef`. Opening an `id` that is open focuses that window and returns its ref. The window closes when the user closes it (with `closeOnPress`) or the app calls `close()`; no other window closes with it.

```tsx
import { signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const unread = signal(0);

function Chat() {
  return <View><Text>{`${unread()} unread`}</Text></View>;
}

const chat = Window.open(Chat, { id: "chat", title: "Chat", defaultSize: { width: 360, height: 480 } });
chat.focus();
```

In Rust, `open_window(window()...)` is the same (GPUI: `cx.open_window`): it opens the `window()` builder's window from anywhere, an event handler, a menu item or a task, and returns its `WindowRef` at once. With the id of a window that is already open (opened by `open_window` or declared with `window()`), it focuses that window and returns its ref. Where `Window.open` throws, off the desktops or when the capabilities do not grant the window, it returns `None` and logs a warning. Its `.open(..)` is not used; the window stays open until the user or `close()` closes it, and `.on_open_change(..)` hears it. For a window per document, give each its own id:

```rust
let Some(doc) = open_window(
    window()
        .id(format!("doc:{id}"))
        .title(name)
        .content(move || editor(id)),
) else {
    return;
};
```

`Window.get(id)` is the open window with `id`, or `null` (reactive). Every id is the app's own; `"main"` is a conventional id for the first window, with no special behavior. Off the desktops `Window.open` throws with `code` `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`; a window the app's [capabilities](#capabilities) do not grant throws with `ERR_ACCESS_DENIED`.

### Kinds

A window's `kind` says what it is for. Each kind is a set of defaults for the attributes, which any attribute the app sets overrides: `<Window kind="popup" closeOnBlur={false}>` is a popup that stays open when it loses the focus.

| Kind | For | Defaults |
|---|---|---|
| `"normal"` (the default) | Document windows, the first window | In the taskbar, activates, resizable. |
| `"dialog"` | Settings, about, confirmations | Owned by the window that opened it and centered on it; no minimize or maximize; Escape closes it; not in the taskbar. `modal: true` keeps its parent from taking input while it is open. |
| `"panel"` | Inspectors, palettes, tool windows | Floats over its parent; no minimize or maximize; not in the taskbar; does not activate the app. |
| `"popup"` | Launchers, tray popovers, command palettes | No frame; not resizable; Escape and losing the focus close it; floats on every workspace; not in the taskbar. |
| `"overlay"` | HUDs, captions, annotations, desktop pets | Transparent, the pointer passes through it (`pointerEvents: "none"`), never takes the focus, above the Dock and the taskbar, on every workspace, no shadow. Needs the `windows` capability's `overlay`. |

Each platform shows a kind as its own windows of that role: an `NSPanel` on macOS for panels and popups, a tool window owned by its parent on Windows, a transient window on Linux.

### Options

`WindowOptions` are what a window starts with: `<Window>`'s props and `Window.open`'s second argument. They hold every [attribute](#attributes) as well.

| Option | Rust (`window()`) | Description |
|---|---|---|
| `id` | `.id(id)` | The app's id for it (required): one window per id, and the key of `restoreBounds`. |
| `kind` | `.kind(kind)` | What it is for (above). |
| `parent` | `.parent(id)` | The window that owns it (a `WindowRef` or an id): it stays above it and closes with it. Dialogs and panels default to the window that opened them. |
| `modal` | `.modal(true)` | Its parent takes no input while it is open (dialogs). |
| `defaultSize` | `.default_size(size)` | Its content size when it opens, in points. |
| `defaultPosition` | `.default_position(position)` | Where it opens: a point on the screen (`{ x, y }`), `"center"` (its display's center) or `"parentCenter"`. Dialogs open at their parent's center; other windows where the system places them. |
| `display` | `.display(id)` | The display it opens on. |
| `defaultMode` | `.default_mode(mode)` | The mode it opens in: `"normal"`, `"maximized"` or `"fullScreen"`. |
| `restoreBounds` | `.restore_bounds(true)` | Opens where the user left it: its placement is kept under its `id` in the app's data and fitted on the displays there are when it opens again. |

### Attributes

`WindowAttributes` are what the app changes while a window is open: `<Window>`'s reactive props and `WindowRef.set(partial)`, which changes the attributes it names and keeps the others. Every attribute takes its kind's default until the app sets it. The changes of a commit reach the platform together.

| Group | Attribute | Description |
|---|---|---|
| Chrome | `title` | Shown in the title bar, the taskbar, the window switcher and to assistive technologies. In a browser there is no window: the page's title is its [`Head`](./nsh-web.md#head)'s, shown on its tab. |
| | `titleBar` | `{ style: "default" \| "hidden"; height?; controlsOffset?; controls?: "system" \| "app" }`: the system's title bar, or a title bar of the app's own ([below](#a-title-bar-of-your-own)). `controls: "app"` hides the system's window buttons in a hidden title bar, for an app that draws its own ([below](#window-buttons-of-your-own)); `"system"` (the default) keeps them. `controlsOffset` (`{ x, y? }`) places macOS's traffic lights in a hidden title bar (omitting `y` keeps them vertically centered in `height`); on Windows it moves the caption buttons `x` in from the top right corner and `y` down, with the same inset below them, so their hover fill stays inside an inset header; it has no effect on Linux (GTK follows the desktop's button layout). |
| | `frame` | `"default"`, or `"none"`: no title bar or border, the app draws everything. |
| Size | `minSize`, `maxSize` | The least and largest content size the user or `sizeToContent` may give it, `{ width, height }` in points; `null` clears it. |
| | `aspectRatio` | The shape the user's resizes keep the content at: width divided by height (`16 / 9`), so a video or a canvas fills the window as the user drags an edge or a corner. `null` clears it. It limits only the user's resizes: `setBounds`, `sizeToContent` and maximizing do not keep it, and the window keeps its current size until the user resizes it. Windows and macOS keep it (in GPUI apps, macOS only); Linux does not yet ([below](#aspect-ratio)). |
| | `sizeToContent` | `true`, `"width"` or `"height"`: the window follows its content's laid-out size, natively, without JS on the path. |
| Behavior | `resizable`, `movable`, `minimizable`, `maximizable`, `closable` | What the user may do with it. The app's requests are not limited by them. |
| | `focusable` | It takes the keyboard focus. |
| | `activate` | It activates the app and takes the focus when it opens or shows. On macOS a popup takes the focus without activating the app, as Spotlight does. |
| Closing | `closeOnPress` | A press of its close button or the close key closes it at once (`true`, the default); `false`: the app hears `closePress` and closes it when it decides ([Closing](#closing)). |
| | `closeOnEscape`, `closeOnBlur` | Escape, or losing the focus, closes it. |
| Layering | `level` | `"normal"`, `"floating"` (above normal windows), `"aboveDock"` (above the Dock and the taskbar), `"desktopIcon"` (macOS desktop icon level on every space or the bottom of the z-order on Windows), or `"screenSaver"` (above popup menus on macOS). |
| | `taskbar` | It has a taskbar button (Windows). |
| | `workspaces` | `"current"` or `"all"`: the workspaces (macOS's spaces) it shows on. On macOS, only a window that does not activate the app (every `"popup"`, and `"panel"` or `"overlay"` with `activate: false`, their default) shows over another app's full screen space; a `"normal"` window or a `"dialog"` stays on the desktop's spaces. |
| | `pointerEvents` | `"auto"`; `"none"`: clicks pass through it to what is below; or `"box-none"`: its root is like a view's `box-none`, so it takes clicks on its views and passes the rest through, as for a small panel in a larger transparent window ([below](#clicks-through-the-empty-areas)). `"none"` and `"box-none"` need the `windows` capability's `overlay`. |
| Look | `transparent` | Its background is transparent: the app's views are all it shows. |
| | `backdrop` | The system's material behind its content: `"none"`, `"window"`, `"sidebar"`, `"popover"` or `"hud"`. Each platform maps them to its own (macOS's visual effect materials, Windows 11 22H2's Mica and Acrylic); on earlier Windows and on Linux, the window keeps its own background. |
| | `shadow` | The system's shadow around it. |
| | `capture` | It shows in screen captures and recordings (`true`, the default). `false` leaves it, with the overlays of [`nsh/base`](./nsh-base.md) in it (popovers, menus, tooltips), out of screenshots, recordings and screen sharing, for a HUD or a window with private content: macOS's `NSWindowSharingNone`, Windows 10 2004 and later's `WDA_EXCLUDEFROMCAPTURE`. The system's own menus (this module's `Menu`) and dialogs do not take the setting and may still show in captures. Elsewhere, and on earlier Windows, the window still shows in captures. On macOS 27.2, once a window has been set back to `true`, a later `false` may not take effect: open a window that must stay private with `capture: false`. |
| Taskbar | `progress` | `{ value?, state? }` or `null`: progress on its taskbar button or the Dock's icon; `value` from 0 to 1, `state` `"normal"`, `"indeterminate"`, `"paused"` or `"error"`. |

For screenshot selection, set `level: "screenSaver"` and list `"screenSaver"` in
[`capabilities.windows.levels`](../docs/sandbox-and-capabilities.md#windows). macOS uses `NSScreenSaverWindowLevel`
(1000). On Windows it uses the same topmost level as `"aboveDock"`. An `"overlay"` defaults to `"aboveDock"` and
passes clicks through. Set `pointerEvents: "auto"` to receive clicks in the overlay.

An attribute a platform's windows do not have is kept and has no effect there: the window manager on Linux places and stacks windows itself, so positions, levels and `taskbar` are its.

### Aspect ratio

`aspectRatio` holds the content, not the frame, at its ratio: the title bar and borders come on top. A video player sets the video's ratio once it knows it:

```tsx
<Window id="player" aspectRatio={video.width / video.height} minSize={{ width: 320, height: 180 }}>
```

| Platform | What the user sees |
|---|---|
| macOS | AppKit's `contentAspectRatio`: every edge and corner keeps the ratio as the user drags. |
| Windows | The drag's rectangle is fixed in `WM_SIZING`: a side edge sets the height from the width, the top or bottom edge sets the width from the height, a corner follows its width. The edge the user holds stays under the pointer. `minSize` and `maxSize` still apply; a ratio they cannot meet gives way to them. |
| Linux | No effect yet. GTK 4 has no call for it; Wayland has no aspect ratio for a resize at all (the compositor picks the size), and on X11 GDK 4 rewrites the whole `WM_NORMAL_HINTS` property, without an aspect field, each time it lays the window out, which includes every step of a drag, so a ratio set beside it would vanish while the user resizes. Draw the content letterboxed, or correct the size in `onBoundsChange` if you must. |
| GPUI apps (Windows, Linux) | No effect: GPUI owns the window's resize loop. |
| iOS, Android, Web, terminal | No windows: no effect. |

### Clicks through the empty areas

A popup that grows and shrinks often opens in a transparent window sized for its largest state. With `pointerEvents: "box-none"` the window takes a click only where it lands on one of its views; a click on the empty area around the panel reaches the window below, which takes the focus, so a popup that closes when it loses the focus (`closeOnBlur`) closes.

The window's root is `box-none`, as a view's: its views follow their own `pointerEvents`, `hidden` and `hitSlop`, and a view that fills the window still takes the clicks on it. Mark such a wrapper `box-none` too; a background does not decide where the window takes clicks. The window's own title bar and frame let clicks through as well, so use it on frameless windows.

```tsx
<Window id="palette" kind="popup" transparent defaultSize={{ width: 640, height: 480 }} pointerEvents="box-none">
  <View pointerEvents="box-none" class="flex-1 items-center">
    <View class="w-96 rounded-xl bg-white p-3 shadow-lg">{/* the panel */}</View>
  </View>
</Window>
```

| Platform | What the user sees |
|---|---|
| macOS (AppKit and GPUI apps) | Clicks, wheels and hovers outside the views go to the window or desktop below. The window follows a layout change at once and a pointer move as it comes; a press keeps going to the window it started in until its button comes up. |
| Windows (Win32 and GPUI apps) | The same: clicks, wheels and hovers outside the views go to the window or desktop below, a layout change takes effect at once, and a press keeps going to the window it started in until its button comes up. The window follows the pointer about once a frame while it shows. |
| Linux (GTK and GPUI apps, Wayland and X11) | The window takes clicks only within its views, updated with every layout change; everything else goes to the window below. A rotated or skewed view and a rounded or `polygon()` `clipPath` count by the box around them. |
| iOS, Android, Web, terminal | No windows: no effect. |

### currentWindow

```ts
function currentWindow(): WindowRef;
function windows(): WindowRef[];
function focusedWindow(): WindowRef | null;
```

`currentWindow()` is the window the calling component renders in: the nearest `<Window>` (or `Window.open`'s window) around it. It follows the tree, never the focus, so a component shows the right window's state and acts on its own window wherever it is used. Call it while rendering and keep the `WindowRef`: called outside a component (in an event handler, a timer, after an `await`) it throws a `TypeError`. In the app root (outside every `<Window>`) it is the main window's ref: the implicit first window `mount` makes for a plain root, which it drops when the root declares `<Window>` scenes. Off the desktops it is the app's one surface ([`isAvailable`](#isavailable) is false), and `windows()` lists only it; `focusedWindow()` is `null`.

```tsx
function SaveButton() {
  const win = currentWindow(); // while rendering
  return <Button onPress={() => save().then(() => win.close())}><Text>Save</Text></Button>;
}
```

`windows()` is the open windows in the order they opened; `focusedWindow()` is the one with the keyboard focus, `null` while another app has it. Both are reactive and work in the app root and in any window.

Rust: `current_window() -> WindowRef`, the same lookup through the component's context. `main_window()` returns the ref the app root uses to address the host; it is not a user window.

### WindowRef

```ts
interface WindowRef {
  readonly id: string;
  readonly main: boolean;
  readonly parent: WindowRef | null;
  state(): WindowState | null;
  titleBar(): TitleBarArea;
  set(attributes: Partial<WindowAttributes>): void;
  show(): void;
  hide(): void;
  focus(): void;
  close(): void;
  minimize(): void;
  restore(): void;
  setMode(mode: WindowMode): void;
  setBounds(bounds: { origin?: Partial<Point>; size?: Partial<Size>; animated?: boolean }): void;
  setPlacement(placement: WindowPlacement): void;
  center(options?: { display?: DisplayId }): void;
  requestAttention(options?: { critical?: boolean }): void;
  on(event: WindowEventName, listener: (event) => void): () => void;
}

type WindowMode = "normal" | "maximized" | "fullScreen";
```

The Rust column names the methods of `WindowRef`.

| Member | Rust | Description |
|---|---|---|
| `id` | `id()` | The app's id for it. `"main"` is only the conventional first-window id. |
| `main` | `is_main()` | Whether its id is `"main"`; there is no privileged window. |
| `parent` | | The window that owns it, or `null`. |
| `state()` | `state()` | What the platform reports of it (reactive; [below](#the-windows-state-and-the-displays)). `null` off desktops, before it shows and once it closed. |
| `titleBar()` | `title_bar()` | Its hidden title bar's area ([below](#titlebar)). |
| `set(attributes)` | `set(WindowAttributes)` | Changes the [attributes](#attributes) it names; the others keep their values. An attribute the app's capabilities do not grant is left as it is, with a warning. |
| `show()`, `hide()` | `show()`, `hide()` | Shows it (restoring it when minimized), or hides it. On macOS a full screen window leaves full screen before it hides, as macOS apps' windows do, and shows again as a window. |
| `focus()` | `focus()` | Shows it, brings it to the front of its level and gives it the keyboard focus; the app activates. The window keeps its level. |
| `close()` | `close()` | Closes it, whatever `closeOnPress` says, destroying its tree and disposing its owner (`<Window>`: `onOpenChange` with `reason: "close"`). Other windows are untouched; the app quits only when the last window closes under its [quit mode](#quitting). |
| `minimize()`, `restore()` | `minimize()`, `restore()` | Minimizes it, or brings it back in the mode it had: a maximized window minimized comes back maximized. |
| `setMode(mode)` | `set_mode(mode)` | Puts it in `"normal"`, `"maximized"` or `"fullScreen"`; asking for the mode it is in changes nothing. A hidden window stays hidden: its `state()` reads the mode, which it takes when it shows. |
| `setBounds({ origin?, size?, animated? })` | `set_bounds(WindowFrame { .. })` | Moves and sizes it, in points; omitted fields keep their values. `origin` (`x`, `y`) is its top left corner from the primary display's top left, `y` growing down; a `height` without a `y` keeps the top edge where it is. On macOS and Windows `size` includes the window's decorations; on Linux it sets GTK's default window size. `animated: true` enables macOS's resize animation, and the content follows the frame while it animates. Widths and heights take positive finite numbers, `x` and `y` finite ones; other values keep the field's. |
| `setPlacement(placement)` | `set_placement(placement)` | Restores a placement saved from `state().placement`: restored to its bounds, then maximized or in full screen when its mode says so (a hidden window stays hidden and takes the mode when it shows). The bounds are first fitted on the displays there are now: they stay when the window's title bar can still be grabbed on a display, otherwise they are centered on the primary display, no larger than it. |
| `center({ display? })` | `center(display)` | Centers it on `display`, its own without one. |
| `requestAttention({ critical? })` | `request_attention(critical)` | Asks for the user's attention: the Dock's icon bounces, the taskbar button flashes; `critical` until the user activates the app. |
| `on(event, listener)` | `on_<event>(f)` | Listens to an [event](#events); returns a function that stops. |

Double-clicking a `windowDrag` view does the system's title bar action natively, so a title bar of the app's own needs no maximize toggle of its own.

### Events

| Event | Payload | When |
|---|---|---|
| `closePress` | `{ reason }` | The user asked to close it, whether or not `closeOnPress` lets it close. `reason`: `"closeButton"`, `"shortcut"`, `"menu"`, `"taskbar"` or `"system"`. |
| `close` | | It closed. |
| `focusChange` | `{ focused }` | It gained or lost the keyboard focus. |
| `modeChange` | `{ mode, minimized }` | Its mode changed, or it was minimized or restored. |
| `boundsChange` | `{ bounds }` | It moved or was resized, once the move or resize settles. |
| `displayChange` | `{ display }` | It moved to another display. |

`win.on("focusChange", l)` returns a function that stops the listener; a listener registered while a component renders goes with the component. `<Window>` takes the same as props (`onClosePress`, `onFocusChange`, …). Rust: `WindowRef::on_focus_change`, `on_mode_change`, `on_bounds_change`, `on_display_change`, and `window()`'s `.on_close_press(..)` and `.on_open_change(..)`.

### Closing

Closing is answered natively, at once: the platform reads the window's `closeOnPress` when the user presses its close button (or Cmd+W, Alt+F4, the taskbar's Close), so a window closes even while the app's JS is busy.

- `closeOnPress: true` (the default): the window closes; the app hears `closePress`, then `close` (`<Window>`: `onOpenChange` with `reason: "closePress"`).
- `closeOnPress: false`: the window stays and the app hears `closePress`. The app decides, then closes it with `close()` (or `open={false}`): an editor asks to save its changes first.
- `close()` and [`Application.quit()`](#application) close whatever `closeOnPress` says. A quit ends the app, not its windows one by one: its windows' `onOpenChange` may not run, so save in `Application.on("quit")` (or ask first with `quitRequest`).

```tsx
function Editor() {
  const win = currentWindow();
  win.set({ closeOnPress: false });
  win.on("closePress", () => {
    if (!edited()) win.close();
    else askToSave.set(true); // the app's own dialog, which calls win.close()
  });
  return <EditorView />;
}
```

`closeOnEscape` and `closeOnBlur` close a window the same way, with `reason` `"escape"` or `"blur"`; a window whose parent closes closes with it (`"parentClose"`).

### The app host and the first window

The app host is invisible: it owns the event loop, Storage, `Application`, the application menu, the window registry and the quit mode, and it survives every window. It is not a `WindowRef`; `currentWindow()` in the app root is the main window (the implicit first window, or the app's one surface), not the host.

nsh.json's `window` holds launch defaults for the first window the app declares, applied before its first frame:

```json
{
  "window": {
    "title": "Mail",
    "defaultSize": { "width": 1100, "height": 720 },
    "minSize": { "width": 640, "height": 420 },
    "titleBar": { "style": "hidden", "height": 40 },
    "backdrop": "sidebar"
  }
}
```

It takes the [options](#options) `defaultSize`, `defaultPosition`, `display`, `defaultMode` and `restoreBounds`, and every [attribute](#attributes); the first `<Window>` the app opens inherits them, and its own options and attributes override them. One nsh.json serves every build: the desktops apply these settings, a web page takes `title` as its title, and on iOS and Android the app fills its view in the screen. `"defaultVisible"` no longer applies: the host has nothing to show, and an app that starts without a window simply opens none (or keeps its first `<Window open={false}>` closed until it wants it).

A tray app can start with its window hidden and open it when its icon is clicked, keeping running when the window hides:

```tsx
import { mount, signal, View } from "nsh";
import { Tray, Window } from "nsh/desktop";
import icon from "./tray.svg";

function App() {
  const shown = signal(false);
  Tray.set({ icon, onClick: () => shown.set(true), menu: [{ role: "quit" }] });
  return (
    <Window id="main" title="Focus" open={shown()} closeOnPress={false} onClosePress={() => shown.set(false)}>
      <Timer />
    </Window>
  );
}

mount(App);
```

[`examples/tray`](https://github.com/longbridge/nsh/tree/main/examples/tray) starts with its window shown, hides it on close and shows it again from the tray icon.

### Capabilities

An app without `"capabilities"` in nsh.json may open windows of every kind except overlays. An app that declares its capabilities opens windows of its own when `capabilities.windows` grants them ([Sandbox and capabilities](../docs/sandbox-and-capabilities.md#windows)). Overlays and click-through windows (`pointerEvents: "none"` or `"box-none"`) are granted only when declared. `Window.open` and `<Window>` throw `ERR_ACCESS_DENIED` with `permission` `"windows"` and `resource` the window's id for a window not granted; an attribute not granted in `set()` is left as it is, with a warning.

## Application

```ts
const Application: {
  quit(): void;
  restart(): void;
  launch(): { args: string[]; cwd: string };
  launchAtLogin(): Promise<boolean>;
  setLaunchAtLogin(enabled: boolean): Promise<void>;
  on(event: "secondInstance", listener: (launch: { args: string[]; cwd: string }) => void): () => void;
  on(event: "openFiles", listener: (files: { paths: string[] }) => void): () => void;
  on(event: "openText", listener: (text: { text: string; subject: string }) => void): () => void;
  on(event: "quit", listener: () => void): () => void;
  on(event: "quitRequest", listener: () => void): () => void;
  on(event: "reopen", listener: () => void): () => void;
  on(event: "lastWindowClosed", listener: () => void): () => void;
  setQuitMode(quitMode: "platform" | "lastWindowClosed" | "explicit"): void;
};
```

| Member | Rust | Description |
|---|---|---|
| `quit()` | `quit()` | Quits the app, as the application menu's Quit item (`{ role: "quit" }`) and the platform's quit key do. |
| `restart()` | `restart()` | Quits the app as `quit()` does, then starts it again with the same arguments. |
| `launch()` | `launch()` | The first launch, in the same form as [`secondInstance`](#single-instance). |
| `launchAtLogin()` | `launch_at_login()` | Whether the system opens the app when the user logs in ([Opening at login](#opening-at-login)). |
| `setLaunchAtLogin(enabled)` | `set_launch_at_login(enabled)` | Turns opening the app at login on or off. |
| `on("secondInstance", listener)` | `next_second_instance()` | The app was launched again while it runs ([Single instance](#single-instance)). |
| `on("openFiles", listener)` | `next_open_files()` | The system opened the app with files of the types it declares ([Opening files](#opening-files)). |
| `on("openText", listener)` | `next_open_text()` | Another app shared text to this one ([Shared text](#shared-text)). |
| `on("quit", listener)` | `on_app_quit(f)` | The app is quitting: its cleanup runs ([Quitting](#quitting)). |
| `on("quitRequest", listener)` | `on_quit_request(f)` | The user asked to quit; while it listens, the app decides when to quit ([Quitting](#quitting)). |
| `on("reopen", listener)` | `on_reopen(f)` | The OS asked the app to show itself: a macOS Dock/Finder reopen, a later launch on Windows and Linux, or a notification press on Linux. The app opens or focuses the window it wants; nothing shows implicitly. |
| `on("lastWindowClosed", listener)` | `on_last_window_closed(f)` | The app's last window closed, after its own close path. Rust listeners run synchronously before the mode acts; JS listeners are posted asynchronously, after the decision. An app that stays alive with no windows sets `quitMode: "explicit"` at startup. |
| `setQuitMode(quitMode)` | `set_quit_mode(QuitMode)` | When closing the last window quits: `"platform"` (macOS stays; Windows and Linux quit), `"lastWindowClosed"` (every platform quits), `"explicit"` (the app decides) ([Quitting](#quitting)). |

`Application.quit()` is for a Quit of the app's own (a menu item with its own label, a button) and for restarting after an
update. It ends the app rather than closing its windows one by one: its windows' `onOpenChange` may not run. The app
stops as when its last window closes, then its run ends, also when closing the window alone would leave it running:
`quitMode: "explicit"` with no window open. Closing goes through the same steps as the Quit
item: the standalone app on macOS returns from `run_app` as with Cmd+Q; in a GPUI app that owns the window, the request
reaches its `AppView::on_close_request` handler as `CloseRequest::Quit`, which quits when the app is ready; elsewhere
the quit goes ahead as the Quit item's does. A view
embedded in another app leaves the app's lifecycle to that app. In the terminal the app ends, as with a quit role.

`Application.restart()` is for a setting that takes effect at the next start, such as the app's language: the app asks
the user first, then calls it. The app quits as with `quit()`, and once its process has exited the same program starts
again with the arguments it was started with; the two processes never run side by side. On macOS an app inside an
`.app` bundle comes back through Launch Services, as when the user opens it. It works in standalone apps on macOS,
Windows and Linux, including those `nsh package` builds; a view embedded in another app (a GPUI app's `AppView`, say)
leaves restarting to that app. Under `nsh run` the app quits, and `nsh run` ends with it: check restarting in an app
`nsh package` builds.

```tsx
import { Application } from "nsh/desktop";

async function changeLanguage(language: string) {
  await saveLanguage(language);
  if (await confirmRestart()) Application.restart();
}
```

### Quitting

The app owns its lifecycle. Closing a window closes that window only; closing the last window follows the quit mode:
`"platform"` (the default for apps that declare `<Window>` scenes) keeps a macOS app running in the Dock and quits on
Windows and Linux, `"lastWindowClosed"` quits on every platform, `"explicit"` leaves the app running so it can open
another window, show a tray menu or call `quit()`. A plain `mount(App)` root with no `<Window>` scenes uses an implicit
main window that quits on every platform when closed unless the app explicitly sets `application.quitMode` in nsh.json
or calls `Application.setQuitMode`. The app sets it with `Application.setQuitMode("platform")` (Rust:
`set_quit_mode(QuitMode::Platform)`); nsh.json's `application.quitMode` holds the same mode from launch.
`Application.on("lastWindowClosed")` hears the last window go, after its close path. Rust listeners run synchronously
before the quit mode acts; JS listeners run in a later commit, after the decision.

A macOS Dock or Finder reopen, a later launch on Windows and Linux, or a notification press on Linux reaches `Application.on("reopen")` (Rust:
`on_reopen`): the app opens or focuses the window it wants. NSH never shows a window of its own.

The application menu's `{ role: "quit" }` item and the platform's quit key (Cmd+Q, Ctrl+Q) quit at once while nothing
listens to `quitRequest`. An app that asks first (unsaved changes, a running upload) listens to it with
`Application.on("quitRequest", listener)` (Rust: `on_quit_request`), as AppKit's `applicationShouldTerminate:`: the
Quit item, the quit key and the Dock's Quit then reach the listener and nothing quits; the app asks, then calls
`quit()`, which always quits. Once the last listener stops, the Quit item and the key quit at once again. By default,
the system ending the app (the user logging out, the machine shutting down) runs the app's cleanup and quits. It
applies to standalone apps on macOS, Windows and Linux; a GPUI app that owns the window gets the request as
`CloseRequest::Quit`.

Standalone macOS, Windows and Linux apps can include the system's requests in the same confirmation:

```tsx
Application.setQuitRequestOptions({ system: true });
Application.on("quitRequest", async () => {
  if (await confirmSaveAndQuit()) Application.quit();
  else Application.cancelQuitRequest();
});
```

The option defaults to `false`, and each `setQuitRequestOptions` call replaces it. Rust uses
`set_quit_request_options(QuitRequestOptions)` and `cancel_quit_request()` from `nsh_core::element::desktop`;
`QuitRequestOptions` is in `nsh_core::desktop`. The options apply while a quit request listener is registered.
Rust callers can build the options with `QuitRequestOptions::default().system(true)`.
Replacing the app cancels its pending confirmation and restores the default options. `mainWindowClose` remains in the
type for embedding hosts; a standalone window-model-v2 app has no visible main window, so it never fires.

With `system: true`, logout, restart and shutdown wait for the app's answer. `quit()` approves the request after the
app's cleanup runs, then AppKit terminates the process. Rust hosts put that cleanup in `on_app_quit`, rather than
after `run_app`. `cancelQuitRequest()` cancels the system request and keeps the app running. An unanswered system
request is cancelled after 110 seconds, before AppKit's logout timeout. Removing the last listener or changing the
options also cancels a pending request.

On Windows, the app answers the system at once and holds the session open while it decides. Windows lists it among
the apps that keep the session from ending, and the session ends once `quit()` has quit the app. `cancelQuitRequest()`
keeps the app running, and the user can still end the session from that screen, which quits the app as before. An
installer that closes the app (the Restart Manager) and a forced shutdown always quit without asking.

On Linux, the request comes only where a session manager asks apps before the session ends: the GNOME session manager,
or the XDG desktop portal's Inhibit in a Flatpak or Snap sandbox. There the app holds a logout inhibitor while it
decides, and the session manager lists it among the apps keeping the session open. `quit()` releases it and quits the
app; `cancelQuitRequest()` keeps the app running and keeps the inhibitor until one of the app's windows has the focus
again, so the logout stays refused. Without a session manager (most tiling compositors), nothing asks before the
session ends: the app runs its cleanup and quits as before, also when systemd stops it with SIGTERM.

While a confirmation is pending, repeated Quit requests share it. If a system request arrives during that
confirmation, the same answer also approves or cancels the system request.

On the web, the user leaving the page (closing its tab, reloading, going to another site) is the quit request: it
reaches the listener as the user leaves, so the example below works there as it is. A listener that calls `quit()` right
away lets the page go without a question. A listener that asks first (here `askToSave()`) has the browser ask the user
whether to leave; when the user stays, the app's own question is on the page, and once the work is saved the next leave
goes at once. Desktop browsers show their question after the user has interacted with the page. However the user leaves,
the app's `quit` listeners start once as the page goes: what they do synchronously completes, and work they await runs
for as long as the page remains. A page the browser keeps in its back / forward cache keeps its app running, and the app
goes on when the user comes back. This works whatever `isAvailable` says; an app that declares capabilities lists
`"application": true` for it.

```tsx tabs
import { Application } from "nsh/desktop";

function Editor() {
  Application.on("quitRequest", () => (dirty() ? askToSave() : Application.quit()));
  // Runs however the app quits; it cannot keep it running.
  Application.on("quit", async () => {
    await saveSession();
  });
  return <EditorView />;
}
```

```rust tabs
use nsh_core::{
    element::desktop::{on_app_quit, on_quit_request, quit},
    prelude::*,
};

#[component]
fn Editor() -> impl IntoElement {
    let dirty = signal(false);
    on_quit_request(move || {
        if dirty.get_untracked() {
            ask_to_save(); // its Quit button calls `quit()`
        } else {
            quit();
        }
    });
    // Runs however the app quits; it cannot keep it running.
    on_app_quit(move || async move { save_session().await });
    editor()
}
```

`Application.on("quit", listener)` (Rust: `on_app_quit`) is the app's cleanup, as GPUI's `on_app_quit`: it runs
however the app stops (its Quit item, `quit()`, its last window closing, the Dock's Quit, the system ending it when the
user logs out, a host app removing its view, the web page going), and cannot keep it running. A promise the listener returns is awaited,
200 ms at most for all of them, while the platform waits for the app; past that the app stops. A listener added while a
component renders goes with the component; the function `on` returns stops it.

### Opening files

An app that opens documents (a media player, an editor) lists their types under `fileTypes` in nsh.json. `nsh package`
declares them to the system, so the app shows in Open With and opens the files the user double-clicks or drops on its
icon. The files come to `Application.on("openFiles")` as absolute paths, those that launched the app included. Links of
the app's [schemes](nsh.md#urlscheme) stay apart, on `UrlScheme.on("open")`. `Application` is imported from
`nsh/desktop`, and `openFiles` also comes on iOS and Android.

```json
{
  "fileTypes": [
    { "name": "Video", "extensions": ["mp4", "mov"], "mimeTypes": ["video/mp4", "video/quicktime"], "contentTypes": ["public.movie"] }
  ]
}
```

```tsx
import { Application } from "nsh/desktop";

Application.on("openFiles", ({ paths }) => {
  for (const path of paths) play(path);
});
```

| Key | Description |
| --- | --- |
| `name` | What the system calls the kind of file (`"Video"`). Required. |
| `extensions` | The extensions, without the dot (`["mp4", "mov"]`). |
| `mimeTypes` | The MIME types (`["video/mp4"]`): Linux lists the app for them, and Android lists it in the share sheet and Open with (wildcards such as `image/*` work there). |
| `contentTypes` | Uniform Type Identifiers (`["public.movie"]`): iOS lists the app for them. |
| `role` | `"viewer"` (the default) or `"editor"`. |

Each type names `extensions` or `contentTypes`. Rust code awaits `next_open_files()` of `nsh_core::prelude`, a
`Vec<PathBuf>`. Files that come while nothing listens go to the next listener at once (up to 64, the oldest dropped).
NSH takes opened files only for an app that declares file types.

| Platform | How the app opens files |
| --- | --- |
| macOS | `CFBundleDocumentTypes` in `Info.plist`; Launch Services opens the app, or hands the files to the one that runs |
| iOS, Mac Catalyst | `CFBundleDocumentTypes` in `Info.plist` (by `contentTypes`); the system hands the app a copy of the file |
| Windows | The app, under `HKEY_CURRENT_USER\\Software\\Classes`, each time it starts: a ProgID per type, listed in each extension's `OpenWithProgids`; an [MSIX](../docs/packaging.md#msix) package's manifest (`windows.fileTypeAssociation`). A second launch with files hands them to the running app |
| Linux | `MimeType` of the desktop entry, with `Exec … %U`; the app runs once and a second launch hands its files to the running app |
| Android | The share sheet and Open with (a file manager, a mail app's attachments, Downloads): `SEND` and `SEND_MULTIPLE` intent filters and a `VIEW` filter of `content:` URIs for the `mimeTypes`; a type with only `extensions` is not listed. `AppActivity` copies each shared or opened stream into the app's cache and hands the app the copy's path |
| Web | Not declared; `fileTypes` is left out of its packages |

On Android the app receives the files other apps share to it (Share, Send to) or open with it (Open with), when a type
names `mimeTypes`: only `content://` streams of those types are taken, at most 16 files and 256 MiB each (512 MiB per
share), and a running app keeps its activity (`singleTask`). The paths point to temporary cache copies, which Android can evict.
NSH also removes copies older than one week when it receives another share.

With [`singleInstance`](#single-instance) a second launch also reports `secondInstance`, with its arguments as given.

#### Opening folders

An app that opens folders (an editor that opens a project, a file browser) adds a type for them: `contentTypes`
`public.folder` (macOS) and `mimeTypes` `inode/directory` (Linux); Windows takes either. A folder comes to `openFiles`
like a file, as its absolute path, and the app tells the two apart itself. Without such a type, Linux and Windows drop
folders; macOS hands the app whatever Launch Services opens it with (`open -a`), and its folder paths may end in `/`.

```json
{
  "fileTypes": [
    { "name": "Folder", "contentTypes": ["public.folder"], "mimeTypes": ["inode/directory"] }
  ]
}
```

| Platform | How the app opens folders |
| --- | --- |
| macOS | `public.folder` in `LSItemContentTypes`: a folder dropped on the app's icon in the Dock, or `open -a <App> <folder>` |
| Windows | An `Open with <name>` entry on folders' context menu in File Explorer (`HKEY_CURRENT_USER\\Software\\Classes\\Directory\\shell\\<app id>`, written at startup and removed when the app stops declaring folders; on Windows 11 under "Show more options"), and a folder given as an argument. MSIX packages do not declare it |
| Linux | `inode/directory` in the desktop entry's `MimeType`: the file manager's Open With, and a folder given as an argument |
| iOS, Android | Not supported: the systems hand apps no folders |

### Shared text

Text another app shares comes to `Application.on("openText")`: what the user selected in a browser, a message, a note.
It is Android's share sheet today, so the app takes it there when it lists `text/plain` among its `fileTypes`'
`mimeTypes`; the text arrives with the subject the sender gave it, `""` for none. Text that came while nothing
listened, the share that launched the app included, goes to the next listener at once (up to 16, the oldest dropped).
A share that carries files too reports them apart, on [`openFiles`](#opening-files).

```json
{ "fileTypes": [{ "name": "Text", "extensions": ["txt"], "mimeTypes": ["text/plain"] }] }
```

```tsx
import { Application } from "nsh/desktop";

Application.on("openText", ({ text, subject }) => compose(text, subject));
```

Rust code awaits `next_open_text()` of `nsh_core::prelude`, whose `SharedText` has `text` and `subject`. The text is
another app's input: keep it as text, never as markup or a command.

### FileDialog

`FileDialog` shows the desktop's native open and save file and folder dialogs (`NSOpenPanel` / `NSSavePanel` on macOS,
`IFileOpenDialog` / `IFileSaveDialog` on Windows, `GtkFileDialog` / XDG FileChooser portal on Linux) and resolves with
the local absolute path(s) the user chose. Nothing is read or created by the dialog itself; use `fs/promises` on the
returned path(s). Rust code uses `file_dialog()` (`nsh_core::prelude::FileDialog`).

```ts
const FileDialog: {
  openFile(options?: OpenFileOptions): Promise<string | null>;
  openFiles(options?: OpenFileOptions): Promise<string[]>;
  openFolder(options?: OpenFolderOptions): Promise<string | null>;
  openFolders(options?: OpenFolderOptions): Promise<string[]>;
  saveFile(options?: SaveFileOptions): Promise<string | null>;
};

interface FileFilter {
  name: string;
  extensions: string[];
}

interface OpenFileOptions {
  title?: string;
  buttonLabel?: string;
  directory?: string;
  filters?: FileFilter[];
}

interface OpenFolderOptions {
  title?: string;
  buttonLabel?: string;
  directory?: string;
}

interface SaveFileOptions {
  title?: string;
  buttonLabel?: string;
  directory?: string;
  fileName?: string;
  filters?: FileFilter[];
}
```

Single-selection dialogs (`openFile`, `openFolder`, `saveFile`) resolve with `null` when the user cancels;
multi-selection dialogs (`openFiles`, `openFolders`) resolve with `[]`.

For the rest of the run, `fs/promises` automatically receives minimal access to what the user explicitly chose
(still bounded by any narrower host grant):

- `openFile` / `openFiles`: read access to the exact chosen file path(s).
- `openFolder` / `openFolders`: read access to the chosen folder(s) and everything below them; writing still needs
  `capabilities.fs.write`.
- `saveFile`: write and read access to the exact chosen destination file path (so `writeFile` and `revealPath` work
  without declaring broad `capabilities.fs.write`). Sibling paths stay out of reach, so the "write `name.tmp` next to
  it, then rename" pattern is refused for the temporary file: write the chosen path directly, or declare
  `capabilities.fs.write` for the folder when the app needs atomic saves.

```tsx
import { FileDialog, revealPath } from "nsh/desktop";
import { readdir, writeFile } from "fs/promises";

const workspace = await FileDialog.openFolder({
  title: "Open Workspace",
  buttonLabel: "Open",
});
if (workspace) {
  const entries = await readdir(workspace);
}

const path = await FileDialog.saveFile({
  fileName: "Report.md",
  filters: [{ name: "Markdown", extensions: ["md"] }],
});
if (path) {
  await writeFile(path, markdown);
  await revealPath(path);
}
```

All five methods require `"picker": true` when the app declares capabilities (`ERR_ACCESS_DENIED` otherwise), reject
with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on iOS, Android and the web, reject with a `TypeError` for a relative
`directory`, and reject with a `RangeError` for a filter without extensions. For cross-platform photo and attachment
picking (including mobile and web), use [`Picker`](./nsh.md#picker) in `nsh`.

### Local files

`openPath(path)` opens a local file or folder in its default app, `revealPath(path)` shows it selected in the file
manager (Finder, File Explorer, the desktop's file manager) and `moveToTrash(path)` moves it to the trash (the Recycle
Bin on Windows). They are imported from `nsh/desktop`; Rust code awaits `open_path`, `reveal_path` and
`move_to_trash` of `nsh_core::prelude`, which they call.

`openPath` and `revealPath` take an absolute path that `capabilities.fs.read` grants, or a path the user picked, saved,
pasted or dropped; otherwise they reject with `ERR_ACCESS_DENIED`. `openUrl` opens
no `file:` URLs; `openPath` is their way. Opening a program, a script or an app bundle runs it, as a double-click in
the file manager does, so grant `fs.read` only to folders the app means to open from. `moveToTrash` removes the item,
so it needs `capabilities.fs.write` to cover the absolute path (or a path chosen in `FileDialog.saveFile`). It resolves
with where the item went when the system says (macOS) and `null` otherwise; a link is moved itself, not what it points
to. All three reject with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on iOS, Android and the web.

### Single instance

`Application.launch()` (Rust: `nsh_core::element::desktop::launch()`) reads the arguments after the program name
and the working directory of the first launch, even without `singleInstance`. Resolve relative paths against
`cwd` (empty if unknown). Under `nsh run`, only arguments [after `--`](../docs/cli.md#nsh-run) reach the app.
On macOS a Finder or Dock launch has no arguments; documents arrive through `openFiles`. In an embedded view,
in headless tests and outside the three desktop platforms the result is `{ args: [], cwd: "" }`.

A desktop app usually runs once: opening it again asks the running app to show itself. An app opts in with
`"singleInstance": true` in nsh.json. A second launch then hands its command line to the running app and exits before it
opens a window or starts its engine; the running app reports the launch as `secondInstance`, with the arguments (the
program's path not included) and the directory it was started in, and reports `reopen` so the app can show the window
it chooses:

```json
{ "singleInstance": true }
```

```tsx
import { Application } from "nsh/desktop";

function openLaunch({ args, cwd }: ReturnType<typeof Application.launch>) {
  const file = args.find((arg) => !arg.startsWith("-"));
  if (file) openDocument(resolve(cwd, file));
}

openLaunch(Application.launch());
Application.on("secondInstance", openLaunch);
```

Rust code awaits `next_second_instance()` of `nsh_core::prelude`, a `SecondInstance` with `args` and `cwd`. A launch that
comes while nothing listens waits for the next listener (up to 16, the oldest dropped). Anyone can start the app with
any arguments, so check them as any other input. Links of the app's [schemes](nsh.md#urlscheme) among the arguments
also come through `UrlScheme.on("open")`.

| Platform | How the app runs once |
| --- | --- |
| Windows | A mutex named after the app's id; the second launch sends its arguments and working directory to the running app's window (`WM_COPYDATA`) |
| Linux | GApplication's uniqueness on the session bus, by the app's id; the second launch's command line goes to the running app |
| macOS | Launch Services runs one instance of an app bundle and activates it when it is opened again, so `secondInstance` is not reported; files come through `openFiles` and links through `UrlScheme` |
| iOS, Android, web | The system runs the app once; `secondInstance` is not reported |

The release runners of `nsh package` read the setting; `nsh run` starts its development host as before.

### Opening at login

`Application.launchAtLogin()` says whether the system opens the app when the user logs in, as the system has it now,
and `Application.setLaunchAtLogin(enabled)` turns it on or off. Rust code awaits `launch_at_login()` and
`set_launch_at_login(enabled)` in a task. Like `quit` and `restart`, an app that declares capabilities needs
`"application": true` for them: without it `launchAtLogin()` resolves `false` and `setLaunchAtLogin` rejects with
`ERR_ACCESS_DENIED`.

```tsx
import { signal } from "nsh";
import { Application } from "nsh/desktop";

const openAtLogin = signal(false);
// Read when the app shows its setting: the user may change it in the system's settings.
Application.launchAtLogin().then(openAtLogin.set);

async function setOpenAtLogin(enabled: boolean) {
  await Application.setLaunchAtLogin(enabled);
  openAtLogin.set(await Application.launchAtLogin());
}
```

```rust
use nsh_core::element::desktop::{launch_at_login, set_launch_at_login};
use nsh_core::prelude::*;

let open_at_login = signal(false);
spawn(async move { open_at_login.set(launch_at_login().await) });
// When the user turns the app's own setting on or off:
let turn = move |enabled: bool| {
    spawn(async move {
        if let Err(error) = set_launch_at_login(enabled).await {
            log::warn!("{error}");
        }
        open_at_login.set(launch_at_login().await);
    });
};
```

Call `setLaunchAtLogin` when the user turns the app's own setting on or off, never on the app's own (at every start,
say): what the user chose in the system's settings stands. Turning on what is on and off what is off succeed, and the
changes run in the order the app makes them. `launchAtLogin()` is `false` wherever the app cannot launch at login (a
view embedded in another app, `nsh run`, iOS, Android and the web), and on macOS while the system waits for the user to
approve the app in Login Items. `setLaunchAtLogin` rejects with `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` where the app
cannot launch at login, and a failure of the system with its code, among them `EACCES` when the system does not permit
the change, `ENAMETOOLONG` when the app's quoted path is longer than a Windows login item holds (260 characters),
`EINVAL` when the app's id or path cannot name a login item, and `EIO` when the failure has no code of its own.

| Platform | What it sets | Shown in |
|---|---|---|
| macOS | The app bundle's login item (`SMAppService.mainApp`), kept for its bundle id: every copy of the app shares it. | System Settings, Login Items |
| Windows | A value of the current user's `Run` key named by the app id, holding this executable's path. A value naming another copy reads as `false`; the installer `nsh package` builds removes it when it uninstalls the copy it names. | Settings' startup apps, Task Manager's Startup apps |
| Linux | An XDG autostart entry, `~/.config/autostart/<app id>.desktop`, starting this executable. One the desktop's settings turned off reads as `false`, and turning it on writes it on again. Not in a Flatpak or Snap sandbox. | The desktop's autostart settings |

It works in standalone apps, those `nsh package` builds among them; under `nsh run` it reads `false`, so check it in a
packaged app. [`examples/tray`](https://github.com/longbridge/nsh/tree/main/examples/tray) offers it in its tray's menu.

## A title bar of your own

With the title bar hidden (`titleBar: { style: "hidden" }`), the app draws its own bar and says which parts of it move the window, with `.window_drag(true)` in Rust and `desktop={{ windowDrag: true }}` in TSX. Only those views move the window: every `<Window>` you declare needs them, and so does the main window on Windows and Linux. The first window takes `titleBar` from nsh.json's [`window`](#the-app-host-and-the-first-window), so its first frame already has it; every `<Window>` also takes it as a prop.

```tsx tabs
import { Text, View } from "nsh";
import { Input } from "nsh/base";
import { currentWindow } from "nsh/desktop";

function TitleBar() {
  const win = currentWindow();
  win.set({ titleBar: { style: "hidden", height: 40 } }); // a bar 40 points tall
  return (
    <View
      desktop={{ windowDrag: true }}
      style={{
        height: win.titleBar().height || 40,
        paddingLeft: win.titleBar().left + 8, // macOS's traffic lights
        paddingRight: win.titleBar().right + 8, // the caption buttons on Windows, GTK's buttons
        flexDirection: "row",
        alignItems: "center",
      }}
    >
      <Text>My App</Text>
      <View style={{ flex: 1 }} />
      <Input placeholder="Search" style={{ width: 180 }} />
    </View>
  );
}
```

```rust tabs
use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop::{current_window, title_bar},
    prelude::*,
};

#[component]
fn TitleBar() -> impl IntoElement {
    let win = current_window();
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(40.0)); // a bar 40 points tall
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    win.set(attributes);
    view()
        .window_drag(true)
        .h(move || match title_bar().top {
            top if top > px(0.0) => top,
            _ => px(40.0),
        })
        .pl(move || title_bar().left + px(8.0)) // macOS's traffic lights
        .pr(move || title_bar().right + px(8.0)) // the caption buttons on Windows, GTK's buttons
        .flex_row()
        .items_center()
        .child(text("My App"))
        .child(view().flex_1())
        .child(input().placeholder("Search").w(px(180.0)))
}
```

Pressing a view with `windowDrag` drags the window as the system's title bar would: a double click maximizes it (or does what the user set: on macOS, "Double-click a window's title bar to"), and on Windows and Linux a right click opens the window menu. In GPUI apps on Linux, a right click goes to the app instead when the draggable view under it, or a view inside that one, listens to `onContextMenu`; listeners on views around it, the root included, do not take the window menu away.

- The nearest view that sets `windowDrag` decides: `.window_drag(false)` (`desktop={{ windowDrag: false }}`) keeps a part of a draggable view clickable.
- Text fields and views with press or touch handlers (`onPress`, `onTouch*`, responders) inside a draggable view stay clickable without it: the search field and any buttons in the example above work as usual.
- `windowDrag` also works with the system's title bar: a sidebar or toolbar can move the window too.

A window without a frame (`frame: "none"`) or with its title bar hidden can draw its window buttons and resize edges itself:

| Prop | Rust | Description |
|---|---|---|
| `desktop={{ windowControl }}` | `.window_control(WindowControl::Close)` | `"minimize"`, `"maximize"` or `"close"`: the view is that system window button. The platform carries out its press (a close press goes through `closeOnPress`), assistive technologies see the button, and on Windows hovering a maximize view shows Windows 11's snap layouts. Its look is the app's (`hover:`, `active:`). |
| `desktop={{ windowResize }}` | `.window_resize(ResizeEdge::BottomRight)` | `"top"`, `"bottom"`, `"left"`, `"right"`, `"topLeft"`, `"topRight"`, `"bottomLeft"` or `"bottomRight"`: pressing the view resizes the window by that edge or corner. |

```tsx
<View style={{ flexDirection: "row", gap: 8 }}>
  <View desktop={{ windowControl: "minimize" }} class="size-3 rounded-full bg-amber-400" />
  <View desktop={{ windowControl: "maximize" }} class="size-3 rounded-full bg-green-500" />
  <View desktop={{ windowControl: "close" }} class="size-3 rounded-full bg-red-500" />
</View>
```

### Window buttons of your own

With the title bar hidden, the system's window buttons stay over the app's bar. An app that draws its own with `windowControl` views turns them off with `controls: "app"`:

```tsx
win.set({ titleBar: { style: "hidden", height: 40, controls: "app" } });
```

```rust
let mut bar = TitleBarOptions::default();
bar.style = TitleBarStyle::Hidden;
bar.controls = TitleBarControls::App;
```

The platform then draws no window buttons, and `titleBar()` reports `left` and `right` as 0 (its `height` stays the bar's). `closable`, `minimizable` and `maximizable` keep their meaning: the app's `windowControl` views follow them as the system's buttons would, and the close key and the window menu still work. It is a switch of its own rather than following whether the bar holds `windowControl` views, so the system's buttons do not come and go with the app's state. It applies to a hidden title bar only: the system's title bar keeps its buttons.

| | With `controls: "app"` |
|---|---|
| macOS | The traffic lights are hidden (also in full screen); `controlsOffset` has no effect. |
| Windows | NSH draws no caption buttons, so Windows 11's snap layouts show only over an app's `windowControl: "maximize"` view. |
| Linux | No GTK window buttons are added over the app. The window keeps its client-side frame: shadow, rounded corners and resize edges. |

The GPUI backend does not support it yet: its windows keep the buttons it draws.

### titleBar

```ts
function titleBar(): TitleBarArea; // currentWindow().titleBar()

interface TitleBarArea {
  height: number;
  left: number;
  right: number;
}
```

The hidden title bar's area of the current window, in points (reactive): its `height`, and the widths the system's window controls take at its `left` and `right` ends. Lay your bar out with it so that nothing goes under the controls. All three are 0 while the system shows its title bar (and in full screen, off the desktops, in a terminal app, or when the window is closed). Called outside a render (in an event handler, timer or async callback), it reads the open `"main"` window for compatibility (all 0 when none is open); in multi-window apps, capture `currentWindow()` while rendering and call `win.titleBar()`. Rust: `title_bar() -> Edges<Points>`, whose `top` is the height and `left` and `right` the controls' widths; reading it subscribes to changes.

| | `height` | `left` | `right` |
|---|---|---|---|
| macOS | `height`, else the title bar's (28 or 32, by macOS version) | The traffic lights' width | 0 |
| Windows | `height`, else 32 | 0 | The three caption buttons (138) |
| Linux | `height`, else the header bar's | The window buttons at the start (the desktop's button layout) | The window buttons at the end |

With [`controls: "app"`](#window-buttons-of-your-own), `left` and `right` are 0 on every platform.

On macOS the traffic lights are centered in `height` and the window keeps the corners of a window with a plain title bar. On Windows the caption buttons are drawn by NSH in Windows 11's style and follow the app's appearance; hovering the maximize button shows Windows 11's snap layouts. The window keeps its resize borders, shadow and rounded corners on every platform. An embedding app's existing toolbar keeps its own height, which `titleBar()` reports.

## The window's state and the displays

```ts
function windowState(): WindowState | null; // currentWindow().state()
const displays: Accessor<Display[]>;

interface WindowState {
  mode: WindowMode;            // "normal", "maximized" or "fullScreen"
  minimized: boolean;
  visible: boolean;            // on the screen: not hidden, not minimized
  focused: boolean;            // it has the keyboard focus
  bounds: Bounds;              // its outer frame now, decorations included
  contentBounds: Bounds;       // its content area now
  nativeContentBounds: { x: number; y: number; width: number; height: number } | null;
                              // macOS points, Windows/X11 pixels; null without global positioning
  placement: WindowPlacement;  // its mode and the bounds it is restored to
  display: Display | null;     // the display with most of it
  scaleFactor: number;         // device pixels per point
}
interface WindowPlacement {
  mode: WindowMode;
  bounds: Bounds;
}
interface Display {
  id: string;                  // the same in the app's next launch
  name: string;
  bounds: Bounds;
  visibleBounds: Bounds;       // without the menu bar, the Dock or the taskbar
  primary: boolean;
  scaleFactor: number;
  refreshRate: number | null;  // in hertz
  cutouts: Bounds[];           // what a camera housing hides: a MacBook's notch
}
```

`win.state()` is a window as the platform reports it, `windowState()` the current window's (or the open `"main"` window's when called outside a render such as an event handler, timer or async callback, returning `null` when closed or none is open; in multi-window apps, capture `currentWindow()` while rendering and call `win.state()`), and `displays()` the displays, the primary one first; all are reactive. Except `nativeContentBounds`, every rectangle is in points, in screen coordinates: from the primary display's top left corner, with `y` growing down, as `setBounds` takes them. A change of mode, of display, of focus, or of being minimized or visible is reported at once; a move or a resize once the window stops for a moment, so what reads them runs once per move rather than at every step. Press handlers flush any pending position first so they read the current location. Rust: `WindowRef::state() -> Option<WindowState>` and `displays() -> Vec<Display>` (`nsh_core::desktop`'s types); reading them subscribes to changes.

A display's `cutouts` are the parts of it a camera housing covers, in the same screen coordinates: on a MacBook with a notch, one rectangle at the top's middle, as tall as the menu bar. A window can sit beside the notch, or show content that grows out of it; on every other display the list is empty.

```tsx
const notch = () => displays().flatMap((d) => d.cutouts)[0] ?? null;
```

While the window is on the screen, [`lifecycle()`](./nsh.md#device) reporting `"background"` means other windows cover it.

`placement` is what to save to open the window as the user left it: a maximized or full screen window carries the bounds it returns to. `<Window restoreBounds>` keeps and restores it per window id. An app that restores its whole window set saves each window's `placement` itself and calls `setPlacement` on the window it opens; the same entry serves a Rust window component and a TSX one, as `WindowPlacement`'s serde form is the object TSX saves. Read the window inside itself: `currentWindow()` in the component, not `Window.get` at module top level (the scene has not opened then).

```tsx tabs
import { effect, Storage } from "nsh";
import { currentWindow } from "nsh/desktop";

function Restore() {
  const main = currentWindow();
  Storage.getItem("window").then((saved) => {
    if (saved) main.setPlacement(JSON.parse(saved)); // fitted on today's displays
  });
  effect(() => {
    const state = main.state();
    if (state) Storage.setItem("window", JSON.stringify(state.placement));
  });
  return <></>;
}
// <Window id="main"><Restore />…</Window>
```

```rust tabs
#[component]
fn App() -> impl IntoElement {
    let main = current_window();
    if let Some(saved) = Storage::get_item("window")
        .and_then(|json| serde_json::from_str::<WindowPlacement>(&json).ok())
    {
        main.set_placement(saved); // fitted on today's displays
    }
    effect(move || {
        if let Some(state) = main.state() {
            let json = serde_json::to_string(&state.placement).unwrap();
            let _ = Storage::set_item("window", json);
        }
    });
    view() // ...
}
```

The desktops report the windows' state and the displays. On iOS, Android and the web, and in a terminal app, `windowState()` is `null` and `displays()` is empty.

## Menu

```ts
const Menu: {
  setApplicationMenu(items: MenuItem[] | null): void;
  setDockMenu(items: MenuItem[] | null): void;
  setMenuBar(mode: "shown" | "autoHide"): void;
  perform(role: MenuRole): void;
  popup(items: MenuItem[], at?: Point): Promise<void>;
};
```

| Member | Description |
|---|---|
| `setApplicationMenu(items)` | Sets the application menu: one submenu per top-level item (`File`, `Edit`, ...). On macOS it is the menu bar, whose first menu is the app menu (AppKit titles it with the app's name). On Windows it is the menu bar of each normal window (not of dialogs, panels, popups or overlays), except while the window's title bar is hidden or it is in full screen, and window roles such as `close` act on the window whose menu, or whose shortcut, was used. Window model v2 does not yet show it on Linux: there the menu goes to the app host, so draw the app's own controls (a `⋯` button opening `Menu.popup`) and bind their shortcuts with `keymap`. `null` restores the platform's default menu. |
| `setDockMenu(items)` | Sets the menu of the app's Dock icon on macOS, shown above the items the system adds (Options, Show All Windows, Hide, Quit): a "New Window" item for a multi-window app, say. Items are those of the application menu, and a chosen item's `onSelect` runs in the running app. `null` removes it. Other platforms have no such menu, so it does nothing there. Rust: `set_dock_menu(items)`. |
| `setMenuBar(mode)` | On Windows and Linux in GPUI apps, where the window draws the application menu as a bar above the app: `"shown"` (the default) shows it always; `"autoHide"` shows it after Alt is pressed and released alone, until Alt alone hides it again, as in Windows and GNOME apps. F10 and Alt with a menu's initial open a menu either way, and the bar shows while it is open. macOS's menu bar is the system's. Rust: `set_menu_bar(mode)`. |
| `perform(role)` | Runs `role` as the application menu's item of that role does: `"copy"`, `"paste"` and the other edit roles act on the focused field, window roles on the focused window, and `"quit"` asks as the Quit item does. For menus the app draws itself. Standalone desktop apps; elsewhere it does nothing. Rust: `perform_menu_role(role)`. |
| `popup(items, at?)` | Shows a context menu with its top left corner at `at` (the window's coordinates, in points: an `onContextMenu`'s `e.pagePosition`), or at the pointer. The promise resolves once the menu closes, whether an item was chosen or not: a button that opened it can stay pressed until then. |

In Rust, `set_application_menu(items)` takes a `Vec<MenuItem>` (`None` restores the platform's default menu), and `popup_menu(items)` (at the pointer) and `popup_menu_at(items, at)` return an `Answer<()>` that comes once the menu closes (awaiting it is optional). An item's handler runs under the owner that set the menu, while that owner lives.

Call `setApplicationMenu` again to change the menu. Inside an `effect` it follows the signals it reads: a check mark or a disabled state that depends on app state stays current.

### Standard menus

Every application menu gets the platform's standard menus, so an app lists only its own: on macOS, the app menu (About, Hide, Hide Others, Show All, Quit) first, an Edit menu after the app's first menu, and a Window menu (Minimize, Zoom, Full Screen, Close) last; on Windows and Linux, the Edit menu after the first menu and Exit at the end of the first menu. The edit roles pass Undo, Redo, Cut, Copy, Paste and Select All to the focused text field, and the platform labels the added items in the app's language. A menu that already has the part keeps its own: an edit role anywhere keeps NSH's Edit menu out, About or Hide in the first menu makes it the app menu, a window role makes a Window menu. On macOS, a `quit` role in another menu (a cross-platform File menu's Exit) moves to the app menu. Without `setApplicationMenu`, macOS shows the standard bar and Windows and Linux show none.

### A menu bar in the title bar

An app that draws its own title bar on Windows and Linux shows the same menu with `MenuBar` from `nsh/base`: it draws what `setApplicationMenu` set, with the standard menus above, and runs each choice as the platform's menu does. On macOS it draws nothing, because the menus are in the system menu bar. It has no look of its own; style its parts with classes.

```tsx
import { MenuBar } from "nsh/base";

<MenuBar
  titleClass="h-7 justify-center rounded-md px-2.5 text-[13px] hover:bg-accent aria-expanded:bg-accent"
  popupClass="min-w-[220px] rounded-lg border border-border bg-popover p-1 shadow-lg"
  itemClass="h-[26px] gap-2 rounded-md px-2 text-[13px] hover:bg-accent focus:bg-accent disabled:opacity-50"
  checkClass="w-3.5"
  shortcutClass="text-xs text-muted-foreground"
  separatorClass="mx-1 my-1 h-px bg-border"
/>
```

### Menu items

```ts
type MenuItem =
  | { type: "separator" }
  | {
      label?: string;
      role?: MenuRole;
      shortcut?: string;
      when?: "always" | "auto" | "notEditing";
      disabled?: boolean;
      checked?: boolean;
      onSelect?: () => void;
      icon?: ImageAsset | string;
      symbol?: string;
      destructive?: boolean;
      submenu?: MenuItem[];
      inline?: boolean;
    };
```

| Field | Description |
|---|---|
| `label` | What the item shows. A role's item has a label of its own without it. |
| `onSelect` | Called when the item is chosen, by a click or its shortcut. |
| `shortcut` | Its keyboard shortcut: modifiers and one key joined by `+`, such as `"mod+n"`, `"mod+shift+z"`, `"alt+f4"` or `"f11"`. The modifiers are in the table below. Keys are letters, digits and punctuation, written as the character the key types on a US keyboard without Shift (`,`, `/`; `"shift+/"` for `?`), or a name: `plus` (the `=` / `+` key, also `=`), `minus` (also `-`), `space`, `enter` (`return`), `escape` (`esc`), `tab`, `backspace`, `delete` (`del`), `insert`, the arrows `up`, `down`, `left`, `right` (`arrowup`, …), `home`, `end`, `pageup`, `pagedown`, `printscreen` (`print`; a global shortcut or menu key only, not for `keymap`), `f1`–`f24`. Case does not matter (`"Mod+Shift+N"` is `"mod+shift+n"`; a capital letter is the same key, not Shift), and lowercase is the recommended style. An invalid shortcut (`"mod-n"`, `"mod++"`, `"mod+?"`) throws an error that gives the right spelling. `keymap` takes the same keystrokes. Menus show it in the platform's own style (`⇧⌘N` on macOS, `Ctrl+Shift+N` on Windows). |
| `when` | When the shortcut chooses the item while a text field has the keyboard focus, on the GPUI backend: `"always"` (the default), `"auto"` (unless the field uses the key itself: keys that type, move the caret or delete, and the editing shortcuts, as with [`keymap`](./nsh.md#keymap)'s bindings) or `"notEditing"`. A key the item leaves goes to the field. |
| `disabled` | `true` grays the item out (default `false`). |
| `checked` | Set (to `true` or `false`) for an item with a check mark. |
| `icon` | The image beside its label, as `<Image>`'s `src` takes it (an imported file or a URL). Fitted to the menu's icon size; see the TypeScript declaration for platform notes. For an SF Symbol name in iOS header menus, use `symbol` instead. |
| `symbol` | An SF Symbol name beside its label in iOS header menus and in macOS menus (an unknown name shows `icon`, if any); ignored elsewhere. Takes the place of `icon` when both are set. |
| `destructive` | `true` marks a destructive action: iOS draws it red (`UIMenuElementAttributesDestructive`). The desktops ignore it. |
| `submenu` | Makes the item a submenu (it needs a `label`). With `inline: true`, an inline section: on iOS, `UIMenuOptions.displayInline` with `label` as the section title; on the desktops, its items between separators, its label not shown. |
| `inline` | An inline section when `submenu` is set (see `submenu`). |
| `role` | A standard item the platform carries out (below). |

`null`, `undefined` and `false` items are left out, so `cond && { … }` works in a list.

In Rust, an item is `MenuItem::new(label)`, `MenuItem::role(role)`, `MenuItem::separator()` or `MenuItem::submenu(label, items)`, with the fields as methods: `.shortcut("mod+n")` (it panics on an invalid shortcut, with the right spelling), `.shortcut_when(When::Auto)`, `.disabled(true)`, `.checked(on)`, `.on_select(f)`, `.icon(..)`, `.symbol(..)`, `.destructive(true)`, `.inline(true)` on a submenu, and `.label(..)` for a role's item.

Modifiers:

| Modifier | macOS | Windows | Linux |
|---|---|---|---|
| `mod` (also `cmdorctrl`) | Command (⌘) | Ctrl | Ctrl |
| `cmd` (also `command`, `meta`, `super`, `win`) | Command (⌘) | Windows key | Super |
| `ctrl` (also `control`) | Control (⌃) | Ctrl | Ctrl |
| `alt` (also `option`, `opt`) | Option (⌥) | Alt | Alt |
| `shift` | Shift (⇧) | Shift | Shift |

Use `mod` for an app's own shortcuts: it is the key each platform's apps use for them (⌘N on macOS, Ctrl+N on Windows and Linux), so one spelling fits everywhere. The Windows key and Super mostly belong to the system (Win+E, the GNOME overview), so `cmd` is rarely right outside macOS.

Roles:

| Role | Does | Platforms |
|---|---|---|
| `about`, `hide`, `hideOthers`, `showAll` | The app menu's standard items | macOS (left out elsewhere) |
| `quit` | Quits the app | All |
| `undo`, `redo`, `cut`, `copy`, `paste`, `selectAll` | Edit the focused text field (its own shortcuts stay its own) | All |
| `minimize`, `zoom`, `toggleFullScreen`, `close` | The window | macOS (key window); Windows and Linux still target the host in this version |

On macOS, the first top-level menu holding a window role is the app's Window menu: macOS adds "Bring All to Front" and the open windows (by title) at its end, and keeps them up to date. The default menu bar's Window menu does the same. Other platforms have no such list.

A role's item has the platform's label and shortcut unless it sets its own (macOS adds the app's name to `about`, `hide` and `quit`).

Menu shortcuts come first, as in native apps: a key an item takes never reaches the focused text field or NSH's own keys. Only a binding of [`keymap`](./nsh.md#keymap) of the same keystroke comes before them. So give the editing shortcuts (`mod+c`, `mod+v`, `mod+x`, `mod+a`, `mod+z`) only to the edit roles, which pass them to the text field, and avoid keys without a modifier (`escape`, the arrows, letters), which would take them from text fields and from back navigation. On the GPUI backend, `when: "auto"` lets an item share a key with text fields: `delete` or `mod+z` choose the item while no field has the focus and edit the text while one has it.

On the GPUI backend, a native component with the keyboard focus sees each key first. A key it handles itself never reaches the keymap or the menu. A key it lets through reaches the keymap as if a text field were focused, then the menu.

```tsx tabs
import { effect, signal } from "nsh";
import { Menu } from "nsh/desktop";

const wrap = signal(true);

// The app's own menus only: NSH adds the app menu, Edit and Window on
// macOS, and Edit and Exit on Windows and Linux.
effect(() => {
  Menu.setApplicationMenu([
    {
      label: "File",
      submenu: [
        { label: "New", shortcut: "mod+n", onSelect: () => createDocument() },
        { label: "Open…", shortcut: "mod+o", onSelect: () => openDocument() },
      ],
    },
    {
      label: "View",
      submenu: [
        { label: "Word Wrap", checked: wrap(), onSelect: () => wrap.update((w) => !w) },
        { role: "toggleFullScreen" },
      ],
    },
  ]);
});
```

```rust tabs
use nsh_core::{
    desktop::MenuRole,
    element::desktop::{MenuItem, set_application_menu},
    prelude::*,
};

#[component]
fn AppMenu() -> impl IntoElement {
    let wrap = signal(true);
    effect(move || {
        set_application_menu(vec![
            MenuItem::submenu("File", [
                MenuItem::new("New").shortcut("mod+n").on_select(create_document),
                MenuItem::new("Open…").shortcut("mod+o").on_select(open_document),
            ]),
            MenuItem::submenu("View", [
                MenuItem::new("Word Wrap")
                    .checked(wrap.get())
                    .on_select(move || wrap.update(|w| *w = !*w)),
                MenuItem::role(MenuRole::ToggleFullScreen),
            ]),
        ]);
    });
    view()
}
```

A context menu, from a button's press:

```tsx tabs
<View
  onPress={() =>
    Menu.popup([
      { label: "Rename", onSelect: rename },
      { label: "Duplicate", onSelect: duplicate },
      { type: "separator" },
      { label: "Delete", onSelect: remove },
    ])
  }
>
  <Text>More</Text>
</View>
```

```rust tabs
text("More").on_press(|| {
    let _ = popup_menu(vec![
        MenuItem::new("Rename").on_select(rename),
        MenuItem::new("Duplicate").on_select(duplicate),
        MenuItem::separator(),
        MenuItem::new("Delete").on_select(remove),
    ]);
})
```

> [!NOTE]
> Menus are the system's (NSMenu, Win32 menus, GTK popover menus): they look and behave like every other app's, follow the system's (or the app's) appearance and are keyboard accessible. `examples/desktop` is an app with a title bar of its own, an application menu and context menus.

## Tray

```ts
interface TrayModule {
  set(options: TrayOptions | null): void;
}
```

`Tray.set` shows the app's icon in the system tray, or changes it; `null` removes it. There is one per app. The tray is the notification area on Windows, the right side of the menu bar on macOS, and a StatusNotifierItem on Linux, which Plasma, Waybar and most panels show (GNOME needs the AppIndicator extension).

| Option | Description |
| --- | --- |
| `icon` | The icon, as `<Image>`'s `src` takes it. Panels draw it at 16 to 24 pixels, so keep it simple and square. On macOS and Windows an SVG is a template drawn in the color of the menu bar's or taskbar's text. Without it, Windows shows the app's icon. |
| `tooltip` | Shown when the pointer rests on the icon; the app's name without it. |
| `title` | Text beside the icon, as runs `{ text, color? }`, each in its own color (a CSS color; without one, the menu bar's text color): what the app keeps in sight, such as a price. macOS's menu bar shows it in the menu bar's font. Linux's panels that show AppIndicator labels (GNOME's AppIndicator extension, Unity, MATE, Budgie) show its text right of the icon, in the panel's color; Plasma, Waybar and Windows' notification area show the icon alone. |
| `titlePlacement` | Which side of the icon the title shows on: `"right"` (the default) or `"left"`. macOS only; Linux's panels always draw the title right of the icon. |
| `menu` | Its menu, made of the same items as `Menu`'s. A secondary click opens it, and so does a primary one when there is no `onClick`. |
| `onMenuOpen` | Runs just before the menu opens. Call `Tray.set` synchronously to update this opening, including the handler again for future openings. Promises are not awaited. On Linux the panel must send `AboutToShow`. |
| `onClick` | Called when the icon is clicked with the primary button (on Windows, Enter or Space on the icon too), with `{ bounds }`: where the icon is ([below](#a-window-at-the-icon)). |

Call `set` again to change it; inside an `effect` it follows the signals it reads.

```tsx
import { Tray, Window } from "nsh/desktop";
import icon from "./tray.svg";

Tray.set({
  icon,
  tooltip: "Mail",
  onClick: () => Window.get("main")?.focus(),
  menu: [
    { label: "New Message", onSelect: compose },
    { type: "separator" },
    { role: "quit" },
  ],
});
```

A window the app shows or focuses in `onClick` or in a menu item's `onSelect` comes to the front, on Linux's Wayland desktops too, where the panel hands the app the activation token of the click.

A title keeps something in sight beside the icon in macOS's menu bar, such as a price, its change in a color of the app's theme. A run's color is fixed when `set` is called; set the tray inside an `effect` that reads the color scheme for a theme color to follow light and dark:

```tsx tabs
import { token } from "nsh";

Tray.set({
  icon,
  title: [{ text: "AAPL 228.00 " }, { text: "+1.33%", color: token("up") }],
});
```

```rust tabs
use nsh_core::desktop::TrayTitleRun;

set_tray(tray().icon(icon).title([
    TrayTitleRun::new("AAPL 228.00 "),
    TrayTitleRun::new("+1.33%").color(color(tokens().color("up").unwrap())),
]));
```

### A window at the icon

`onClick`'s `bounds` is the icon's frame on the screen when it was clicked, in points, in the coordinates of `displays()` and `setBounds`: from the primary display's top left corner, `y` growing down. On macOS it is the status item's place in the menu bar, on Windows the icon's place in the notification area or its overflow. On Linux it is `null`, as the window manager places the app's windows there; it is `null` too whenever the system reports a click without a frame. A popup window opened from it shows next to the icon: below a menu bar at the top of the screen, above a taskbar at the bottom.

```tsx
import type { Bounds, Point, Size } from "nsh";
import { Tray, Window, displays } from "nsh/desktop";
import { TrayPanel } from "./TrayPanel";

const size = { width: 320, height: 240 };

Tray.set({
  icon,
  onClick: ({ bounds }) => {
    if (!bounds) return Window.get("main")?.focus();
    Window.open(TrayPanel, {
      id: "tray-panel",
      kind: "popup",
      defaultSize: size,
      defaultPosition: atIcon(bounds, size),
    }).focus();
  },
});

/** Centered on the icon, on the side of its display with more room, kept
 * in the display's visible area. */
function atIcon(icon: Bounds, size: Size): Point {
  const inside = (b: Bounds, p: Point) =>
    p.x >= b.origin.x && p.x < b.origin.x + b.size.width && p.y >= b.origin.y && p.y < b.origin.y + b.size.height;
  const display = displays().find(d => inside(d.bounds, icon.origin)) ?? displays()[0];
  if (!display) return { x: icon.origin.x, y: icon.origin.y + icon.size.height };
  const area = display.visibleBounds;
  const below = icon.origin.y < area.origin.y + area.size.height / 2;
  const x = icon.origin.x + (icon.size.width - size.width) / 2;
  const y = below ? icon.origin.y + icon.size.height + 4 : icon.origin.y - size.height - 4;
  const clamp = (v: number, min: number, max: number) => Math.min(Math.max(v, min), max);
  return {
    x: clamp(x, area.origin.x, area.origin.x + area.size.width - size.width),
    y: clamp(y, area.origin.y, area.origin.y + area.size.height - size.height),
  };
}
```

In Rust, `set_tray(tray()...)` is the same (`None` removes it): `tray()` is a builder with `.icon(..)`, `.tooltip(..)`, `.title(runs)` (`TrayTitleRun::new(text)`, with `.color(..)`), `.title_placement(..)` (`TrayTitlePlacement`), `.menu(items)` (the same `MenuItem`s as `set_application_menu`) and `.on_click(|e| ..)`, whose `TrayClickEvent` carries `bounds: Option<Bounds<Points>>`. Its handlers run under the owner that set it, while that owner lives; in an `effect` it follows the signals it reads. One tray per app, shared with TSX: the last set wins.

```rust
use nsh_core::element::desktop::{MenuItem, open_window, quit, set_tray, tray, window};

// The window the icon brings forward; `open_window` returns its ref.
let mail = open_window(window().id("main").title("Mail").content(Timer));
set_tray(
    tray()
        .icon("tray.svg")
        .tooltip("Mail")
        .on_click(move |_| {
            if let Some(mail) = &mail {
                mail.focus();
            }
        })
        .menu([
            MenuItem::new("New Message").on_select(compose),
            MenuItem::separator(),
            MenuItem::new("Quit").on_select(quit),
        ]),
);
```

## GlobalShortcut

```ts
interface GlobalShortcutModule {
  register(shortcut: string, onPress: () => void): Promise<boolean>;
  unregister(shortcut: string): void;
  unregisterAll(): void;
}
```

A global shortcut reaches the app whichever app has the keyboard. `register` takes a keystroke written as a menu item's `shortcut` (`"mod+shift+k"`) and resolves with whether the system took it: `false` when another app holds it, or off desktops. Registering a keystroke again replaces its function.

On macOS they ask the user for no permission. A letter is the key that types it on the keyboard layout at registration, so `k` stays `k` on Dvorak.

On Windows a keystroke is the app's alone: one another app holds, or one the system keeps (Win+L), resolves `false`. Holding the keys down presses once.

On Linux, shortcuts go through the desktop portal (`org.freedesktop.portal.GlobalShortcuts`), the only way on Wayland. The keystroke is only a preference: the desktop may ask the user to confirm it or pick another. Hyprland binds them in its own configuration, by the app's id and the keystroke written in lowercase: `bind = CTRL ALT, K, global, com.example.mail:ctrl+alt+k`, or in a Lua configuration `hl.bind("CTRL + ALT + K", hl.dsp.global("com.example.mail:ctrl+alt+k"))`. The portal knows the app by its id, which needs the app's `.desktop` file: `nsh package` installs one, and `nsh run` writes one for an app with URL schemes.

```tsx
import { GlobalShortcut, Window } from "nsh/desktop";

const ok = await GlobalShortcut.register("mod+shift+space", () => Window.get("main")?.focus());
```

In Rust, `register_global_shortcut(keystroke, on_press)` returns an `Answer<bool>`, awaited in a task or left alone; it panics on a keystroke that is not one, as `MenuItem::shortcut` does. `unregister_global_shortcut(keystroke)` and `unregister_all_global_shortcuts()` give them back, and a shortcut is also given back when the owner that registered it goes.

```rust
use nsh_core::element::desktop::{open_window, register_global_shortcut, window};

// The window the shortcut shows, as the app declares it.
let mail = open_window(window().id("main").title("Mail").content(Inbox));
let taken = register_global_shortcut("mod+shift+space", move || {
    if let Some(mail) = &mail {
        mail.focus();
    }
});
spawn(async move {
    if !taken.await {
        log::warn!("mod+shift+space is taken");
    }
});
```
