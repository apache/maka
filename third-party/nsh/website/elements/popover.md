---
title: Popover
description: "The Popover component: content anchored to a trigger, on top of everything, that the trigger, a press outside, Escape and back close, styled by the app."
group: base
demo: el-popover
---

# Popover

A popover shows content next to its trigger, on top of everything else: details, a small form, a color picker.
Pressing the trigger opens and closes it; a press outside, Escape, the Android back button and VoiceOver's escape gesture close it. It is placed
on a side of the trigger, moves to the other side when there is no room, stays inside the safe area and above the
software keyboard, and follows the trigger as it scrolls. It draws nothing of its own: the popup and its content are the app's.

```tsx tabs
import { Text, View } from "nsh";
import { Popover } from "nsh/base";

function Details() {
  return (
    <Popover
      offset={6}
      margin={8}
      popupClass="w-60 gap-1 rounded-lg bg-white p-3 shadow-lg"
      trigger={
        <View class="rounded-md bg-gray-200 px-3 py-2">
          <Text>Details</Text>
        </View>
      }
    >
      <Text class="font-semibold">Order #1024</Text>
      <Text>Shipped yesterday, arriving Friday.</Text>
    </Popover>
  );
}
```

```rust tabs
use nsh_base::{OpenChangeReason, PopoverEvent, popover};
use nsh_core::prelude::*;

fn details() -> impl IntoElement {
    popover()
        .offset(px(6.0))
        .margin(px(8.0))
        .trigger(view().px_3().py_2().rounded_md().bg(rgb(0xe5e7eb)).child(text("Details")))
        .on_open_change(|e: &PopoverEvent| {
            if let PopoverEvent::OpenChange(open, OpenChangeReason::PressOutside) = e {
                log::info!("closed by a press outside: {open}");
            }
        })
        .child(
            view()
                .w(px(240.0))
                .gap_1()
                .p_3()
                .rounded_lg()
                .bg(white())
                .shadow_lg()
                .child(text("Order #1024").font_weight(FontWeight::SEMIBOLD))
                .child(text("Shipped yesterday, arriving Friday.")),
        )
}
```

`Popover` comes from [`nsh/base`](../modules/nsh-base.md). Its content is made each time it opens, so state inside it
starts fresh.

## Open state

Without `open`, the popover keeps its own state, starting from `defaultOpen`. With `open`, the app owns it: change it
in `onOpenChange({ open, reason })`, which reports every request to open or close with its reason (`"triggerPress"`,
`"pressOutside"`, `"cancel"`).

```tsx
const open = signal(false);

<Popover open={open()} onOpenChange={(e) => open.set(e.open)} trigger={<Text>Filters</Text>}>
  <FilterForm onApply={() => open.set(false)} />
</Popover>
```

`closeOnEscape={false}` keeps it open on Escape and back (`onCancel` still hears them, to ask first);
`closeOnPressOutside={false}` keeps it open on presses outside (`onCancel` still hears them), and on the desktops a
secondary click outside it then opens the menu it asks for rather than only closing the popover.

## Keyboard focus

A popover leaves the keyboard focus where it is when it opens. For a popover that works like a small non-modal dialog,
focus its content in `onOpen`: it comes once the content is rendered, so refs inside it reach their views. Make the
view `focusable` (or give it a press handler) so it can hold the focus. When the popover closes with the focus inside
it, by Escape or by the app, the focus goes back to the trigger on the desktops as it starts to go, so a key pressed
during its exit is the trigger's (on macOS, opened by a pointer, it goes back where it was before the popover opened instead,
as a press there gives the trigger no focus); a press outside leaves it where the press put it, and so does a `focus()` of a
view outside the popover that your app calls in the same turn as it closes the popover.

```tsx tabs
let panel!: ViewRef;
<Popover onOpen={() => panel.focus()} trigger={<Text>Filters</Text>}>
  <View ref={panel} focusable>
    <FilterForm />
  </View>
</Popover>;
```

```rust tabs
let panel = element_ref();

popover()
    .on_open(move || panel.focus())
    .trigger(text("Filters"))
    .child(view().element_ref(&panel).focusable(true).child(filter_form()))
```

## Phones and desktops

A popover is anchored to its trigger on every device: what it shows belongs next to what opened it.

- On the desktops and in desktop browsers, a press outside closes it and goes on to what is under the pointer, so
  one click both closes the popover and presses the button it landed on.
- On phones and tablets, a press outside only closes it: a transparent backdrop takes the press, as the system's
  popovers do.

For a list of actions use a [Menu](./menu.md), which becomes a sheet on phones; for a panel use a [Sheet](./sheet.md).
For suggestions that stay open while the user types, moves the caret or selects text in a field, use an
[Overlay](./overlay.md#dismissing) anchored to the field: to an overlay a press on its anchor is not a press outside,
while a popover's `anchor` only places it.

## Entrance and exit

A popover comes and goes with your transitions. `popupStartingClass` is the popup's look in its first frame, and the
`transition-*` classes of `popupClass` carry it to its own look: its entrance. `popupEndingClass` is its look once
closed: the popover stays, taking no presses or keys, while those transitions run, then goes, and `onClose` follows. Opened
again on its way out, it returns to its look from where it is. `popupStartingStyle` and `popupEndingStyle` do the same
with inline styles. When the user asks for less motion, it appears and goes at once.

```tsx
<Popover
  popupClass="rounded-lg bg-white p-3 shadow-lg transition-all duration-150 ease-out"
  popupStartingClass="opacity-0 scale-95"
  popupEndingClass="opacity-0 scale-95"
  onPosition={({ placement }) => side.set(placement)}
  trigger={<Text>Details</Text>}
>
  <OrderSummary />
</Popover>
```

`onPosition({ placement, bounds, available })` says where the popup went: the side of the trigger (the other one when
`placement` had no room), its frame and the room on that side, so an arrow or an entrance can point at the trigger.

### Long content

When the content can be taller than the room next to the trigger, limit the popup to `available.height` and scroll the
content inside it, as a [Menu](./menu.md) does:

```tsx
const maxHeight = signal<number | undefined>(undefined);

<Popover
  popupStyle={{ maxHeight: maxHeight() }}
  onPosition={(e) => maxHeight.set(e.available.height)}
  trigger={<Text>Filters</Text>}
>
  <Scroll>
    <FilterList />
  </Scroll>
</Popover>
```

The popover still picks its side at its full size: when the whole content fits above, it goes there and `available`
reports the new room.

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `open` | `.open(..)` | `boolean` | none | Open, controlled by the app. |
| `defaultOpen` | `.default_open(..)` | `boolean` | `false` | Open at first, without `open`. |
| `placement` | `.placement(..)` | `"top" \| "bottom" \| "left" \| "right"` | `"bottom"` | The side of the trigger it goes on. |
| `align` | `.align(..)` | `"start" \| "center" \| "end"` | `"center"` | How it lines up with the trigger along that side. |
| `offset` | `.offset(..)` | `number` | `0` | The gap between the trigger and the popup. |
| `margin` | `.margin(..)` | `number` | `0` | The distance it keeps from the edges of the safe area. |
| `closeOnEscape` | `.close_on_escape(..)` | `boolean` | `true` | Escape and the Android back button close it. |
| `closeOnPressOutside` | `.close_on_press_outside(..)` | `boolean` | `true` | A press outside closes it. |
| `popupClass`, `popupStyle` | `.popup_class(..)`, `.popup_style(..)` | `string`, `StyleProp<ViewStyle>` | none | The look of the popup, the box the content is in. |
| `popupStartingClass`, `popupStartingStyle` | `.popup_starting_class(..)`, `.popup_starting_style(..)` | `string`, `StyleProp<ViewStyle>` | none | The popup's look in its first frame, over its own: its transitions run from it. |
| `popupEndingClass`, `popupEndingStyle` | `.popup_ending_class(..)`, `.popup_ending_style(..)` | `string`, `StyleProp<ViewStyle>` | none | The popup's look once closed, over its own: it stays while its transitions run. |
| `popupMacos`, `popupWindows` | `.popup_macos(..)`, `.popup_windows(..)` | `MacOSProps`, `WindowsProps` | none | The view props of that platform for the popup, as a view's `macos` / `windows` take: `backdrop` gives it the system's material, `{ material: "menu", blending: "behindWindow" }` on macOS, `{ material: "blur" }` on Windows 11. Give the popup a translucent background, or none, for it to show. |
| `anchor` | `.anchor(..)` | `ViewRef` | none | An external element in the same root view to place the popup against instead of `trigger`. Placement only: a press on it is a press outside, and the focus is still restored as for the trigger. |
| `trigger` | `.trigger(..)` | `JSX.Element` | none | What opens it; it is placed against it unless `anchor` is set. While the popover is open its `aria-expanded:` classes and `expandedStyle` apply. |
| `children` | `.child(..)` | `JSX.Element` | none | The content. |

## Events

| Event | Rust | Description |
|---|---|---|
| `onOpenChange` | `.on_open_change(\|e\| ..)` | It opened or closed, with why: `"triggerPress"`, `"pressOutside"` or `"cancel"`. |
| `onOpen` | `.on_open(\|\| ..)` | It is shown, its content rendered: refs inside it reach their views. |
| `onClose` | `.on_close(\|\| ..)` | It is gone, after its exit; also when the app closed it. |
| `onCancel` | `.on_cancel(\|\| ..)` | The user tried to close it (Escape or back, a press outside), whether or not it closed. |
| `onPosition` | `.on_position(\|e\| ..)` | The popup was placed: `placement` (the side it went on), `bounds` (its frame), `available` (the room on that side). |

## Accessibility

The trigger tells screen readers whether the popover is expanded. Escape and the back button close it, as users expect
of a popup. In TSX the trigger is the element you pass, a `Button` or a view of your own: it takes the presses and the
expanded state itself, so its own `active:` classes and `activeStyle` show while it is pressed, and its own `onPress`
runs too.
