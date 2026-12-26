---
title: Tooltip
description: "The Tooltip component: a hint about the element it is in, shown on the desktops when the pointer rests on it, styled by the app."
group: base
demo: el-tooltip
---

# Tooltip

A tooltip is a short hint next to what it is about: what an icon button does, a command's shortcut. A truncated text needs none: it [shows all of itself](../docs/text.md#truncation).
On the desktops and in desktop browsers it shows once the pointer has rested on its trigger for `delay` (500 ms), and
hides when the pointer leaves or presses the trigger. Once one tooltip has shown, the pointer reads on without
waiting: moving to another trigger within 300 ms of leaving shows that one's tooltip at once, so each
tool of a toolbar tells what it is as the pointer passes; a press on a trigger ends it, and the next
tooltip waits for its `delay` again. On macOS and iOS, the pointer or the app opens the tooltip.
On other platforms and in terminals, the tooltip also opens at once when the keyboard moves focus to the trigger.
This includes Tab, arrow keys, shortcuts and the app's `focus()` after a key. Moving focus away hides it.
A click or a tap that focuses the trigger
leaves the tooltip to the pointer, as `focus-visible:` styles do: the press hides it, and the pointer resting on the
trigger again shows it. Phones and tablets otherwise show a tooltip only when the app opens it (`open`). It never
takes the pointer, presses or keys, so the trigger, and Escape, work exactly as they do without it.

`Tooltip` from [`nsh/base`](../modules/nsh-base.md) is given as the `tooltip` prop every element has
([Common props](index.md#tooltips)), as GPUI's `.tooltip(..)`: the element is what the pointer rests on and what it
is placed against. The tooltip itself is the bubble: style it with `class` / `style`, and its children are what it says.

```tsx tabs
import { Text, View } from "nsh";
import { Tooltip } from "nsh/base";

function SaveButton(props: { onSave: () => void }) {
  return (
    <View
      onPress={props.onSave}
      accessibilityLabel="Save"
      class="p-2"
      tooltip={
        <Tooltip placement="bottom" class="rounded-md bg-gray-900 px-2 py-1">
          <Text class="text-white">Save the document</Text>
        </Tooltip>
      }
    >
      <Text>💾</Text>
    </View>
  );
}
```

```rust tabs
use nsh_base::tooltip;
use nsh_core::prelude::*;

fn save_button(on_save: impl Fn() + 'static) -> impl IntoElement {
    view()
        .on_press(on_save)
        .accessibility_label("Save")
        .p_2()
        .child(text("💾"))
        .tooltip(
            tooltip()
                .placement(Placement::Bottom)
                .rounded_md()
                .bg(rgb(0x111827))
                .px_2()
                .py_1()
                .child(text("Save the document").text_color(white())),
        )
}
```

It goes above its trigger by default (`placement`), on the other side when there is no room, and stays inside the safe
area. With `open` the app decides when it shows: it follows `onOpenChange`, which reports the pointer resting on the
trigger or leaving it. Where keyboard focus opens tooltips, the event also reports focus arriving or leaving.
An app can open a tooltip on any device.

In a terminal a tooltip is a line, as terminal apps show a hint: what it says shows at once on the bottom row of
the screen, in the terminal's own colors, while the focus the keyboard moved or the pointer is on its trigger, and the
row clears when they leave. The pointer's hint shows over the focus's while the pointer is on its trigger; a toast's
message takes the row while it shows. `delay` is not waited for there (`Infinity` still keeps it to the app's
`open`), and the tooltip's own look and transitions apply only to the bubble the other devices show; its children, a
shortcut's `Kbd` included, show as they are.

It comes and goes with your transitions: `startingClass` is its look in its first frame and `endingClass` its look
once hidden, which it keeps while the `transition-*` classes of its `class` run; `onClose` follows.

```tsx
<Tooltip
  class="rounded-md bg-gray-900 px-2 py-1 transition-opacity duration-100"
  startingClass="opacity-0"
  endingClass="opacity-0"
>
  <Text class="text-white">Save the document</Text>
</Tooltip>
```

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `children` | `.child(..)` | `JSX.Element` | none | What it says. |
| `class`, `style` | `.app_class(..)`, `Styled` methods | `string`, `StyleProp<ViewStyle>` | none | The look of the bubble: the tooltip itself. |
| `startingClass`, `startingStyle` | `.starting_class(..)`, `.starting_style(..)` | `string`, `StyleProp<ViewStyle>` | none | Its look in its first frame: its transitions run from it. |
| `endingClass`, `endingStyle` | `.ending_class(..)`, `.ending_style(..)` | `string`, `StyleProp<ViewStyle>` | none | Its look once hidden: it stays while its transitions run. |
| `open` | `.open(..)` | `boolean` | none | Shown, controlled by the app. |
| `defaultOpen` | `.default_open(..)` | `boolean` | `false` | Shown at first, without `open`. |
| `delay` | `.delay(..)` | `number` | `500` | Milliseconds the pointer rests on the trigger before the tooltip shows. On platforms that open tooltips on keyboard focus, focus opens it immediately. With `Infinity`, the app opens it with `open`. |
| `disabled` | `.disabled(..)` | `boolean` | `false` | It never shows. |
| `placement` | `.placement(..)` | `"top" \| "bottom" \| "left" \| "right"` | `"top"` | The side of the trigger it goes on. |
| `align` | `.align(..)` | `"start" \| "center" \| "end"` | `"center"` | How it lines up with the trigger along that side. |
| `offset` | `.offset(..)` | `number` | `4` | The gap between the trigger and the tooltip. |
| `margin` | `.margin(..)` | `number` | `4` | The distance it keeps from the edges of the safe area. |

## Events

| Event | Rust | Description |
|---|---|---|
| `onOpenChange` | `.on_open_change(\|e\| ..)` | Reports pointer changes with reason `"hover"`. Where keyboard focus opens tooltips, it reports focus changes with reason `"focus"`. |
| `onOpen` | `.on_open(\|\| ..)` | It is shown. |
| `onClose` | `.on_close(\|\| ..)` | It is gone, after its exit; also when the app hid it. |

## Accessibility

A tooltip repeats what its trigger says to screen readers: give the trigger an `accessibilityLabel` too, so the
hint is there for everyone.
