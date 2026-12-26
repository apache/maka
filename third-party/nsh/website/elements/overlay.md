---
title: Overlay
description: "The Overlay element: content shown on top of the screen whatever clips its parent, laid out as a fixed box or placed against an anchor that it follows, with presses outside and Escape reported."
order: 100
group: primitives
demo: el-overlay
---

# Overlay

An overlay shows its children on top of everything in the root view it is in: the window, or the dialog around it.
Its parent's size, `overflow: hidden` and scroll views do not clip it. It stays where you wrote it for everything
else: it reads the context around it, its handlers are its component's, and it goes away with its parent. Popovers,
menus, tooltips and sheets are built on it; [`nsh/base`](../modules/nsh-base.md) has them ready
([Popover](./popover.md), [Menu](./menu.md), [Tooltip](./tooltip.md), [Sheet](./sheet.md)), and an overlay is what you
use to build your own.

```tsx tabs
import { Overlay, signal, Text, View, type ViewRef } from "nsh";

function MoreButton() {
  const open = signal(false);
  let anchor: ViewRef | undefined;
  return (
    <View>
      <View ref={anchor} onPress={() => open.set(!open())} class="px-3 py-2">
        <Text>More</Text>
      </View>
      <If when={open()}>
        <Overlay
          anchor={anchor}
          placement="bottom"
          align="start"
          offset={6}
          margin={8}
          onPressOutside={() => open.set(false)}
          onCancel={() => open.set(false)}
          class="rounded-lg bg-white p-3 shadow-lg"
        >
          <Text>Shown above everything</Text>
        </Overlay>
      </If>
    </View>
  );
}
```

```rust tabs
use nsh_core::prelude::*;

fn more_button() -> impl IntoElement {
    let open = signal(false);
    let anchor = element_ref();
    view()
        .child(
            view()
                .element_ref(&anchor)
                .on_press(move || open.update(|o| *o = !*o))
                .px_3()
                .py_2()
                .child(text("More")),
        )
        .child(when(move || open.get(), move || {
            overlay()
                .anchor(&anchor)
                .placement(Placement::Bottom)
                .align(Align::Start)
                .offset(px(6.0))
                .margin(px(8.0))
                .on_press_outside(move |_: &Point<Points>| open.set(false))
                .on_cancel(move || open.set(false))
                .rounded_lg()
                .bg(white())
                .p_3()
                .shadow_lg()
                .child(text("Shown above everything"))
        }))
}
```

`Overlay` comes from `nsh` in TSX and `overlay()` from `nsh_core::prelude` in Rust. It is shown while it is in the
view: put it in an `If` (Rust: `when(..)`) to open and close it. Overlays shown later are on top of earlier ones, and
an overlay inside another is on top of it.

## Placement

Without `anchor`, an overlay is laid out as a `position: fixed` box of its root view: its `top`, `left`, `inset`,
size and margins are against the whole window (or dialog). `class="inset-0"` covers it, which is a backdrop or a
full-window layer; `class="bottom-0 left-0 right-0"` is a bar along the bottom.

With `anchor`, NSH places it next to the anchor:

- `anchor` is a view (a `ref`), a `Point` (`{ x, y }`) in the root view's coordinates, the `pageX` / `pageY` of a touch
  (a menu where the pointer is), or a `Bounds` (`{ origin, size }`) there: an input's caret (`onCaretMove`'s `pageBounds`), where suggestions
  for what is being typed open.
- `placement` is the side it goes on: `"top"`, `"bottom"` (the default), `"left"` or `"right"`. When it does not fit
  there and fits on the other side, it goes there; when it fits on neither, it goes on the side with more room.
- `align` lines it up along that side: `"start"`, `"center"` (the default) or `"end"`. Above and below the anchor,
  start and end follow the layout direction: start is the left edge, or the right edge in a right-to-left layout.
- `offset` is the gap between the anchor and the overlay; `margin` the distance it keeps from the edges of the
  safe area, which it stays inside of: it slides along its side to fit. It is laid out within that room too, so
  content wider than it, such as a paragraph, wraps to fit, and its percentage sizes and insets (`w-full`,
  `max-w-[50%]`) are against that room. On the desktops the room is the screen the window is on, less the taskbar,
  the menu bar or the Dock: an anchored overlay reaches past the window's edges, as the system's own menus do (see
  the platform notes). On macOS a window above the Dock and the menu bar (`level: "aboveDock"` or `"screenSaver"`) is
  drawn over them, and its overlays reach over them too, short of the camera housing.

An anchored overlay follows its anchor: when the anchor scrolls, moves or changes size, the overlay moves with it in
the same frame NSH lays it out. `onPosition` tells where it went, so an arrow can point at the anchor or a long menu can
limit its height:

```tsx
<Overlay
  anchor={anchor}
  onPosition={(e) => {
    side.set(e.placement); // "top" when it flipped
    maxHeight.set(e.available.height);
  }}
/>
```

An overlay limited this way still chooses its side at its full size: when its content grows past the room below, or it
opens again with that room still set, it goes above as soon as it fits there whole, and `available` tells the new room.

## Dismissing

An overlay reports what usually closes a popup and leaves the decision to you:

- `onPressOutside` fires when a finger or a mouse button goes down outside the overlay, its anchor and the overlays
  inside it. The press goes on to what is under it. A right click does not: see
  [Keep the context menus around a panel](#keep-the-context-menus-around-a-panel).
- `onCancel` fires on Escape, the Android back button and VoiceOver's escape gesture on iOS, for the top overlay that
  listens to it only, in the window where the key is pressed: each window of the app's own closes its own overlays. It
  takes them before the pages and `BackHandler`. A [Dialog](./dialog.md) opened above the overlay takes them first;
  the overlay hears them again once no dialog is open above it.

To block the screen behind a popup, put a second overlay under it with `class="inset-0"` and an `onPress` that closes
both: that is how [Sheet](./sheet.md) and the phone presentation of [Popover](./popover.md) work.

To animate a popup out, keep the overlay mounted while its exit animation runs and set `closing` until you remove it.
A closing overlay is still drawn, but it no longer hears `onPressOutside` or `onCancel`: presses outside, Escape and
the back button go to what is under it, as if it were already gone.

```tsx
<Overlay anchor={anchor} closing={leaving} onPressOutside={close} onCancel={close}>
  …
</Overlay>
```

### Keep the context menus around a panel

While an open overlay listens to `onPressOutside`, a right click outside it does not reach the view under the pointer.
That view hears no `onContextMenu`. A menu needs this: the first click closes the menu and opens nothing else.

A panel beside a list does not. To close the panel and open a row's menu in one click, leave `onPressOutside` out.
Listen on the content around the panel instead:

```tsx tabs
import { Overlay, signal, Text, View } from "nsh";
import { Menu } from "nsh/desktop";

function Files(props: { names: string[] }) {
  const open = signal(true);
  const close = () => open.set(false);
  return (
    <View class="flex-1 flex-row">
      <View class="flex-1" onTouchStartCapture={close} onContextMenu={close}>
        <Each of={props.names}>
          {(name) => (
            <View
              onContextMenu={(e) => {
                close();
                Menu.popup([{ label: `Rename ${name()}` }], e.pagePosition);
              }}
            >
              <Text>{name()}</Text>
            </View>
          )}
        </Each>
      </View>
      <If when={open()}>
        <View class="w-64">
          <Text>Details</Text>
          <Overlay onCancel={close} />
        </View>
      </If>
    </View>
  );
}
```

```rust tabs
use nsh_core::{
    TouchPhase,
    element::{
        TouchEvent,
        desktop::{MenuItem, popup_menu_at},
    },
    prelude::*,
};

fn files(names: Vec<String>) -> impl IntoElement {
    let open = signal(true);
    view()
        .flex_1()
        .flex_row()
        .child(
            view()
                .flex_1()
                .on_touch(move |e: &TouchEvent| {
                    if e.phase == TouchPhase::Start {
                        open.set(false);
                    }
                })
                .on_context_menu(move |_: &ContextMenuEvent| open.set(false))
                .children(names.into_iter().map(move |name| {
                    let rename = format!("Rename {name}");
                    view()
                        .on_context_menu(move |e: &ContextMenuEvent| {
                            open.set(false);
                            let _ = popup_menu_at(vec![MenuItem::new(rename.clone())], e.page_position);
                        })
                        .child(text(name))
                })),
        )
        .child(when(move || open.get(), move || {
            view()
                .w(px(256.0))
                .child(text("Details"))
                .child(overlay().on_cancel(move || open.set(false)))
        }))
}
```

- `onTouchStartCapture` (Rust: `.on_touch(..)`) hears a finger or the primary mouse button, and the press still reaches
  the row. The event's `pageX` and `pageY` tell where it went down.
- A right click sends no touch, and only the nearest view with `onContextMenu` hears it. Each row therefore closes the
  panel itself, and the content's own handler hears right clicks beside the rows.
- The empty overlay hears Escape and back. Without `onPressOutside`, it does not hold back right clicks.

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `anchor` | `.anchor(&element_ref)`, `.anchor_point(point)`, `.anchor_bounds(bounds)` | `ViewRef \| Point \| Bounds \| null` | none | The view, the point or the box it is placed against. Without one it is a fixed box of its root view. |
| `placement` | `.placement(..)` | `"top" \| "bottom" \| "left" \| "right"` | `"bottom"` | The side of the anchor it goes on. |
| `align` | `.align(..)` | `"start" \| "center" \| "end"` | `"center"` | How it lines up with the anchor along that side. |
| `offset` | `.offset(px(..))` | `number` | `0` | The gap between the anchor and the overlay. |
| `margin` | `.margin(px(..))` | `number` | `0` | The distance it keeps from the edges of the safe area (on the desktops, of the screen's work area). |
| `closing` | `.closing(..)` | `boolean` | `false` | It is on its way out: presses outside, Escape and back go to what is under it. |
| `children` | `.child(..)` | `JSX.Element` | none | What it shows. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | none | Its look and, without an anchor, where it is. |

It also takes the [common props](./index.md#common-props) of a view.

## Events

| Event | Rust | Description |
|---|---|---|
| `onPressOutside` | `.on_press_outside(\|point\| ..)` | A press went down outside it, its anchor and the overlays inside it (`pagePosition`, a `Point`). |
| `onCancel` | `.on_cancel(\|\| ..)` | Escape, the Android back button or VoiceOver's escape gesture, while it is the top overlay listening in its window. |
| `onPosition` | `.on_position(\|position\| ..)` | NSH placed it: `placement` (the side it went on), `bounds` in the root view, and `available` (a `Size`: the room on that side). |

## Platform notes

- Every platform shows an overlay as a native view of the window's (or the dialog's) root view, drawn and hit-tested
  as the views around it are: UIKit, Android views, AppKit, GTK, Win32, GPUI and the DOM.
- An overlay inside a [Dialog](./dialog.md) shows in that dialog, above its content.
- On Windows, macOS and Linux, an anchored overlay of a window (a menu, a popover, a select's list, a tooltip)
  shows in a popup window of its own over the window, so it reaches past the window's edges to the edges of the
  screen, as the system's menus do. It keeps everything else of the window's: the window keeps the keyboard focus,
  and presses, the wheel and the pointer's position are the window's at the same place. A press on the window's
  title bar or in another app is outside it (`onPressOutside`). Its shadow and rounded corners show over what is
  behind it, and presses on its shadow reach what is below.
- On Linux the compositor places the popup, as it places the system's menus: NSH asks for the side and alignment
  you gave, and the compositor flips or slides the popup to keep it on screen; `onPosition` reports where it went.
  On an X11 desktop without a compositing manager, which cannot show a popup's see-through shadow, overlays stay
  in their window.
- An app embedded in another app's window shows its overlays past that window too
  ([Windows](../docs/windows.md#embedding-in-a-win32-app), [macOS](../docs/macos.md#embedding-in-a-mac-app),
  [Linux](../docs/linux.md#embedding-in-a-gtk-app)).
- On the other platforms, overlays stay in their window: a menu that would reach past the window's edge slides back
  inside it.
