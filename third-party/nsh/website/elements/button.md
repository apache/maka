---
title: Button
description: "The Button component: a press target that owns presses, the disabled and selected states and its role for screen readers, styled by the app."
group: base
demo: el-button
---

# Button

A button is a press target. It owns the behavior: presses, press feedback through the app's state styles, the
disabled and selected states, keyboard focus, and its role for screen readers. The look is the app's: a `Button` has no colors, sizes, paddings or label of its own, so one component becomes a primary button,
an icon button, a menu's trigger or the row of a list, depending on the styles and children you give it.

```tsx tabs
import { mount, signal, Text } from "nsh";
import { Button } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const count = signal(0);
  return (
    <Button
      onPress={() => count.update((n) => n + 1)}
      class="self-center rounded-xl bg-blue-600 px-5 py-3 active:bg-blue-700"
    >
      <Text class="text-base font-semibold text-white">{`Pressed ${count()}`}</Text>
    </Button>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::button;
use nsh_core::prelude::*;

fn counter() -> impl IntoElement {
    let count = signal(0_u32);
    button()
        .on_press(move || count.update(|n| *n += 1))
        .self_center()
        .px_5()
        .py_3()
        .rounded_xl()
        .bg(rgb(0x2563eb))
        .active(|s| s.bg(rgb(0x1d4ed8)))
        .child(
            text(move || format!("Pressed {}", count.get()))
                .text_color(white())
                .font_weight(FontWeight::SEMIBOLD),
        )
}
```

`Button` comes from [`nsh/base`](../modules/nsh-base.md), the `nsh-base` crate in Rust. In TSX its look is `class` and
`style`, with the state variants `active:`, `hover:`, `focus-visible:`, `selected:` and `disabled:` (or the matching
`activeStyle`, `hoverStyle`, `focusVisibleStyle`, `selectedStyle` and `disabledStyle`). In Rust, `button()` makes one as
`view()` makes a view: a setter per prop (`.disabled(..)`, `.selected(..)`), a listener per event (`.on_press(..)`),
the typed style methods (`.px_4()`, `.bg(..)`) for its look, the state methods (`.active(..)`, `.hover(..)`,
`.focus(..)`, `.selected_style(..)`, `.disabled_style(..)`) for its states and `.child(..)` for its content.

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `disabled` | `.disabled(..)` | `boolean` | `false` | No presses and no press feedback; `disabled:` styles apply and screen readers say it is dimmed. |
| `selected` | `.selected(..)` | `boolean` | `false` | Selected: the current item (a folder, a filter) or the trigger of an open menu. Something on or off is a `Toggle`. Screen readers say so. The app owns the value and styles it. |
| `selectedStyle` | `.selected_style(\|s\| ..)` | `StyleProp<ViewStyle>` | none | The style while `selected` and not disabled, as `selected:` classes. |
| `busy` | `.busy(..)` | `boolean` | `false` | Busy: its action is running, as a "Saving…" button. Screen readers say so. Presses still count; set `disabled` too to refuse them. |
| `expanded` | `.expanded(..)` | `boolean` | none | Expanded or collapsed, for a button that opens something: `true` while what it opens is shown. Screen readers say so; left out, the button opens nothing. |
| `hasPopup` | `.has_popup(..)` | `boolean` | `false` | Opens a popup: a menu or a popover the app shows itself, whose being open `expanded` says. Without it, an `expanded` button is a disclosure that shows its content in place. |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | none | What screen readers say when the content is not enough, as for an icon. |
| `accessibilityHint` | `.accessibility_hint(..)` | `string` | none | Explains what activating the button does, as a view's `accessibilityHint`. |
| `role` | `.role(..)` | `AccessibilityRole` | `"button"` | What it is for screen readers when no `nsh/base` component is that control: `"link"` (it opens a URL), ... |
| `hitSlop` | `.hit_slop(..)` | `number \| Partial<Edges>` | none | How far outside its bounds presses still count, in points: one number for every side, or the sides named. As a view's `hitSlop`. |
| `children` | `.child(..)` | `JSX.Element` | none | The content: text, an icon, any layout. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | none | Its look, all of it. |
| `activeStyle`, `hoverStyle`, `focusStyle`, `disabledStyle` | `.active(\|s\| ..)`, `.hover(..)`, `.focus(..)`, `.disabled_style(..)` | `StyleProp<ViewStyle>` | none | The style while pressed, hovered, focused or disabled, as the `<state>:` classes. Later states win; `disabled` wins over all. |

In Rust each prop is a setter that takes a value, a signal or a closure; the props you leave out keep their defaults:

```rust
button()
    .disabled(move || saving.get())
    .accessibility_label("Save")
```

## Events

| Event | Rust | Description |
|---|---|---|
| `onPress` | `.on_press(\|\| ..)` | The button was pressed: a tap, a click, Return or Space while it has the keyboard focus, or a screen reader's activation. |
| `onPressDown` | `.on_press_down(\|\| ..)` | A press went down on it. |
| `onPressUp` | `.on_press_up(\|\| ..)` | The press ended: released, moved away or cancelled. |

`onPressDown` and `onPressUp` are for press feedback of your own, such as a spring or a highlight that the state
styles do not express. A disabled button reports none of them.

## Styling

The look of a button is your app's: the app decides what a primary or a secondary button is. A pair of small components keeps
that decision in one place:

```tsx tabs
import { Text } from "nsh";
import { Button } from "nsh/base";

function Primary(props: { label: string; onPress: () => void; disabled?: boolean }) {
  return (
    <Button
      onPress={props.onPress}
      disabled={props.disabled}
      class="items-center rounded-lg bg-blue-600 px-4 py-3 active:bg-blue-700 disabled:opacity-40"
    >
      <Text class="font-semibold text-white">{props.label}</Text>
    </Button>
  );
}

function Secondary(props: { label: string; onPress: () => void }) {
  return (
    <Button
      onPress={props.onPress}
      class="items-center rounded-lg border border-neutral-300 px-4 py-3 active:bg-neutral-100 hover:bg-neutral-50"
    >
      <Text class="text-neutral-900">{props.label}</Text>
    </Button>
  );
}
```

```rust tabs
use nsh_base::button;
use nsh_core::prelude::*;

/// A filled button, darker while pressed.
fn primary(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .on_press(on_press)
        .items_center()
        .rounded_lg()
        .px_4()
        .py_3()
        .bg(rgb(0x2563eb))
        .active(|s| s.bg(rgb(0x1d4ed8)))
        .disabled_style(|s| s.opacity(0.4))
        .child(text(label).text_color(white()).font_weight(FontWeight::SEMIBOLD))
}

/// An outlined button.
fn secondary(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .on_press(on_press)
        .items_center()
        .rounded_lg()
        .px_4()
        .py_3()
        .border_1()
        .border_color(rgb(0xd4d4d4))
        .hover(|s| s.bg(rgb(0xfafafa)))
        .active(|s| s.bg(rgb(0xf5f5f5)))
        .child(text(label).text_color(rgb(0x171717)))
}
```

The state variants are applied natively: a press darkens the button on the main thread with no JS or Rust running.
In Rust the state methods are the same variants: `.active(..)`, `.hover(..)`, `.focus(..)`, `.selected_style(..)` and
`.disabled_style(..)` follow the button's own states. Your theme's colors work the same way: `bg-primary` in TSX,
`theme().primary` in Rust (see [Theme tokens](../docs/tailwind.md#theme-tokens)).

## Disabled

A disabled button takes no presses and gives no feedback, and screen readers announce it as dimmed. Its look while
disabled is yours, with `disabled:` classes or `disabledStyle`:

```tsx tabs
<Button disabled={saving()} onPress={save} class="rounded-lg bg-blue-600 px-4 py-3 disabled:opacity-40">
  <Text class="text-white">Save</Text>
</Button>
```

```rust tabs
fn save(saving: Signal<bool>) -> impl IntoElement {
    button()
        .disabled(saving)
        .on_press(move || saving.set(true))
        .rounded_lg()
        .px_4()
        .py_3()
        .bg(rgb(0x2563eb))
        .disabled_style(|s| s.opacity(0.4))
        .child(text("Save").text_color(white()))
}
```

## The current item with selected

`selected` shows a button as the current one of its kind or as the trigger of what is open: the folder a sidebar
shows, the active filter, a menu button while its menu is open (Design Guides, "Interaction states"). The app holds
the value and styles the selected state; screen readers announce the button as selected. On the web they announce it as
pressed, and a button that opens something (`hasPopup`, `expanded`) by its `expanded` state (see
[Accessibility](../docs/accessibility.md)).

```tsx tabs
<Button
  selected={folder() === "Inbox"}
  onPress={() => folder.set("Inbox")}
  class="rounded-(--radius) px-3 py-2 selected:bg-accent"
>
  <Text>Inbox</Text>
</Button>
```

```rust tabs
use nsh_base::{button, theme};

fn folder(name: &'static str, current: Signal<&'static str>) -> impl IntoElement {
    let selected = move || current.get() == name;
    button()
        .selected(selected)
        .on_press(move || current.set(name))
        .px_3()
        .py_2()
        .rounded(move || theme().radius)
        .selected_style(|s| s.bg(move || theme().accent))
        .child(text(name))
}
```

Something that is on or off (bold in a toolbar, a favorite, a view option) is a [`Toggle`](./toggle.md): it owns
the pressed state, and screen readers announce it as a toggle button. A row of tabs is [`Tabs`](./tabs.md) and a
setting that is on or off is [`Switch`](./switch.md), from `nsh/base`: they own the role, the state and the keyboard
of their kind, which a `Button` with `role="tab"` or `role="switch"` does not.

## A small target with hitSlop

An icon button can be smaller than a finger. `hitSlop` makes presses that land near it count, in points past each side,
without changing its layout or its look: one number for every side, or the sides named (`{ top: 8, bottom: 8 }`), as
a [view's `hitSlop`](./index.md#presses-and-feedback) takes them.

```tsx tabs
<Button hitSlop={12} accessibilityLabel="Close" onPress={() => open.set(false)} class="size-5 items-center justify-center">
  <Text>×</Text>
</Button>
```

```rust tabs
fn close(open: Signal<bool>) -> impl IntoElement {
    button()
        .hit_slop(EdgeInsets::all(px(12.0)))
        .accessibility_label("Close")
        .on_press(move || open.set(false))
        .size(px(20.0))
        .items_center()
        .justify_center()
        .child(text("×"))
}
```

## Accessibility

- Give `accessibilityHint` when the label does not explain the result of pressing the button. It follows reactive
  values; setting it to `undefined` removes the hint.
- A button is one element for screen readers, with the role `"button"` unless `role` says otherwise. Its label is its
  text content; give `accessibilityLabel` when the content is an icon or says too little.
- `disabled`, `selected`, `busy` and `expanded` are announced as the platform announces them (VoiceOver, TalkBack, UI
  Automation, the browser's accessibility tree).
- A button that opens a menu or a popover of the app's own gives `hasPopup` and `expanded={open()}`, so screen readers
  say that it opens a popup and whether the popup is open. The triggers of `nsh/base`'s `Menu`, `Popover` and `Select`
  say this themselves.
- On macOS and the web a button is a stop of the keyboard focus: Tab reaches it, Return and Space press it, and
  `focus-visible:` styles show where the focus is.

See [Accessibility](../docs/accessibility.md) for labels, roles and announcements in general.

## A pressable inside a button

Only the innermost pressable view responds (see [Touch and gestures](../docs/touch-and-gestures.md)): a press on a
`Button` inside a `Button` goes to the inner one and the outer does not fire. Screen readers also read a button as one
element with its text as the label, and on the web the role makes its children presentational, so a control inside it
is not reached on its own. Prefer one of these:

- A link in a paragraph beside the button, not inside it: a `<Text onPress role="link">` span in a `Text` is a link
  inside its paragraph. VoiceOver lists it with the Links rotor, and on Android, in a terminal and in a browser it is
  a stop of the keyboard focus (see [Text](./text.md#links)). Keep the button for the one action (the disclosure) and
  leave the title text outside it.
- Siblings: put the link and the button side by side in a `View`, so each is its own element and its own Tab stop.

```tsx tabs
<View class="flex-row items-center gap-2">
  <Button onPress={toggle} expanded={open()} class="flex-1">
    <Text>Transcript</Text>
  </Button>
  <Button onPress={openPage} role="link" accessibilityLabel="Open the transcript page">
    <Text class="underline">Open</Text>
  </Button>
</View>
```

```rust tabs
view()
    .flex_row()
    .items_center()
    .gap_2()
    .child(button().on_press(toggle).expanded(open).flex_1().child(text("Transcript")))
    .child(
        button()
            .on_press(open_page)
            .role(AccessibilityRole::Link)
            .accessibility_label("Open the transcript page")
            .child(text("Open").underline()),
    )
```

## Platform notes

- iOS, Android and Mac Catalyst: a press is a tap that ends on the button; moving away cancels it, as with the
  system's own buttons.
- Desktops (macOS, Windows, Linux, GPUI) and the web: a press is a click. On macOS and the web, Return and Space also
  press the button that has the keyboard focus. `hover:` styles apply under a mouse or a trackpad's pointer.
- Every platform draws what the app styles: press feedback is `active:` / `activeStyle` or an animation of your own.
