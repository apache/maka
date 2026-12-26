---
title: Slider
description: "The Slider component: a value, or a range of two, picked along a track, with presses and drags on touch screens and with a mouse, WAI-ARIA's slider keys and a value for screen readers on each thumb, and a track, an indicator, a range and thumbs the app styles."
group: base
demo: el-slider
---

# Slider

A slider picks a value along a track (a volume, a brightness), or a range of two values with a thumb each (a price
range). It owns its behavior: a press on the track moves the nearer thumb there, a thumb follows a drag, with a mouse
or a finger; values snap to the `step`; each thumb is a stop of the keyboard focus and moves with the arrow keys, and is
an adjustable element for screen readers with its own value. The look is the app's: a `Slider` has no colors, sizes,
radii or motion of its own. It is made of a track with an indicator inside it, the range and the thumbs on the
indicator, then its children (a label, the value as text), and the app styles each part.

```tsx tabs
import { mount, signal, Text } from "nsh";
import { Slider } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const strength = signal(64);
  return (
    <Slider
      value={strength()}
      onChange={({ value }) => strength.set(value as number)}
      accessibilityLabel="Option strength"
      class="flex-row items-center gap-2"
      trackClass="h-2 flex-1 px-2 rounded-full bg-muted disabled:opacity-35"
      indicatorClass="h-full"
      rangeClass="-ml-2 rounded-full bg-linear-to-r from-primary via-primary to-muted-foreground"
      thumbClass="h-2 w-4 rounded-full bg-muted-foreground transition hover:brightness-110 active:brightness-125 focus-visible:outline-3 focus-visible:outline-primary/36 disabled:brightness-100 motion-reduce:transition-none"
      thumbStyle={{ boxShadow: "inset 0 1px 0 rgba(255, 255, 255, 0.18), 0 0 0 1px rgba(0, 0, 0, 0.42)" }}
    >
      <Text class="w-[42px] text-right font-mono text-[11px] text-muted-foreground">{`${strength()}%`}</Text>
    </Slider>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::{SliderValue, slider, theme};
use nsh_core::prelude::*;

fn strength(level: Signal<SliderValue>) -> impl IntoElement {
    let percent = move || format!("{}%", level.get().end());
    slider()
        .value(move || level.get())
        .accessibility_label("Option strength")
        .on_change(move |next: &SliderValue| level.set(*next))
        // The value in a column after the rail.
        .flex_row()
        .items_center()
        .gap_2()
        // An 8-point rail; the thumbs travel inside it.
        .track_style(|s| s.h(px(8.0)).flex_1().px(px(8.0)).rounded_full().bg(move || theme().muted))
        .indicator_style(|s| s.h_full())
        // The fill, from the rail's edge, fading into the thumb's tone.
        .range_style(|s| {
            s.ml(-px(8.0))
                .rounded_full()
                .bg_linear_to_r()
                .gradient_from(move || theme().primary)
                .gradient_to(move || theme().muted_foreground)
        })
        // A 16 x 8 pill sitting in the rail.
        .thumb_style(|s| {
            s.w(px(16.0))
                .h(px(8.0))
                .rounded_full()
                .bg(move || theme().muted_foreground)
                .hover(|s| s.brightness(1.1))
                .active(|s| s.brightness(1.25))
        })
        .child(
            text(percent)
                .w(px(42.0))
                .text_right()
                .text_xs()
                .tabular_nums()
                .text_color(move || theme().muted_foreground),
        )
}
```

`Slider` comes from [`nsh/base`](../modules/nsh-base.md), the `nsh-base` crate in Rust. In Rust, `slider()` makes one
with a setter per prop (`.value(..)`, `.thumb_style(..)`), a listener method per event (`.on_change(..)`), the typed
style methods for the slider itself and `.child(..)` for its label. Its value is a `SliderValue`: `Single(f64)` or
`Range(f64, f64)`.

## Value

The value is a number, or `[start, end]` for a range with two thumbs; the shape of the value decides how many thumbs
there are. The app owns it with `value` and sets the one `onChange` reports, as for every control of `nsh/base`; or it
leaves the value to the slider with `defaultValue`, and hears the changes all the same. During a drag the thumbs and the
range follow the pointer in the same frame, natively; when the pointer lifts, the app's `value` shows again, as the app
set it for the drag's last change; screen readers hear the drag's values as it goes while one runs, and its end value
otherwise.

```tsx
const price = signal<[number, number]>([200, 800]);

<Slider
  value={price()}
  onChange={({ value }) => price.set(value as [number, number])}
  onChangeEnd={({ value }) => save(value)}
  min={0}
  max={1000}
  step={10}
  accessibilityLabel="Maximum price"
  startAccessibilityLabel="Minimum price"
/>;
```

- `onChange` reports each new value the user asks for: on a press on the track, at each step of a drag, for each key.
  Each report is a new value.
- `onChangeEnd` reports the value the change ended at, once: when the pointer lifts after a press or a drag that set a
  value, and after each key or screen reader step (each is a whole change). Save or send the value there.
- Values snap to `step`, counted from `min` (`min={1} step={2}` gives 1, 3, 5, ...), and stay between `min` and `max`;
  `max` is always reachable, so the last step is shorter when the range is not a whole number of steps. `step={0}`
  takes any value.
- A range's thumbs never cross: a dragged thumb stops at the other one. A drag that starts on two thumbs at one value
  moves the one that can go the pointer's way.
- The value shown is the app's, held to `min` and `max` (a range's ends in order), and a value off the step's grid
  shows where it is; the user's next change snaps.

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `value` | `.value(..)` | `number \| [number, number]` | none | The value (controlled): a number, or a range with two thumbs. The app sets the one `onChange` reports. |
| `defaultValue` | `.default_value(..)` | `number \| [number, number]` | `0` | The value at first while `value` is not set; the slider then keeps its own. |
| `min` | `.min(..)` | `number` | `0` | The smallest value. |
| `max` | `.max(..)` | `number` | `100` | The largest value; one below `min` is `min`. |
| `step` | `.step(..)` | `number` | `1` | The step values snap to, counted from `min`; `0` takes any value. |
| `scale` | `.scale(..)` | `"linear" \| "logarithmic"` | `"linear"` | How values spread along the track: evenly, or by orders of magnitude (from 1 to 1000, a third of the way is 10). Logarithmic needs `min` above 0; with a lower `min` it is linear. |
| `axis` | `.axis(..)` | `"horizontal" \| "vertical"` | `"horizontal"` | The track's direction: `min` at the start (the left, the right in a right-to-left layout), or at the bottom. Read when the slider is made. |
| `disabled` | `.disabled(..)` | `boolean` | `false` | No pointer, keyboard or screen reader changes; `disabled:` classes apply to the slider and its parts. |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | none | What screen readers say for the thumb (on a range, the end's). |
| `startAccessibilityLabel` | `.start_accessibility_label(..)` | `string` | `accessibilityLabel` | What screen readers say for a range's start thumb. |
| `accessibilityDescribedBy` | `.accessibility_described_by(..)` | `ViewRef \| null` | none | The element whose text describes it (its error or help line), read on each thumb after its name. As a view's `accessibilityDescribedBy`. |
| `trackClass`, `trackStyle` | `.track_style(\|s\| ..)` | `string`, `StyleProp<ViewStyle>` | none | The track: the area that takes presses and drags. |
| `indicatorClass`, `indicatorStyle` | `.indicator_style(\|s\| ..)` | `string`, `StyleProp<ViewStyle>` | none | The indicator, the rail the values map onto. |
| `rangeClass`, `rangeStyle` | `.range_style(\|s\| ..)` | `string`, `StyleProp<ViewStyle>` | none | The range, from `min` to the thumb (between a range's thumbs), placed by the slider. |
| `thumbClass`, `thumbStyle` | `.thumb_style(\|s\| ..)` | `string`, `StyleProp<ViewStyle>` | none | Each thumb, centered on its value. |
| `renderThumb` | `.render_thumb(\|thumb: &SliderThumbContext\| ..)` | `(thumb: SliderThumbContext) => JSX.Element` | none | Content in each thumb, from which thumb it is (`{ start }`): a value bubble. See [Content in a thumb](#content-in-a-thumb). |
| `children` | `.child(..)` | `JSX.Element` | none | The content after the track: a label, the value as text. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | none | The slider itself: the column (or row) around the track and the label. |

## Events

| Event | Rust | Payload | When |
|---|---|---|---|
| `onChange` | `.on_change(\|value: &SliderValue\| ..)` | `{ value: number \| [number, number] }` | The user asked for a new value: a press on the track, a step of a drag, a key, a screen reader's increment or decrement. |
| `onChangeEnd` | `.on_change_end(\|value: &SliderValue\| ..)` | `{ value: number \| [number, number] }` | The change ended: the pointer lifted, a key or a screen reader's step was done. Once per change. |

## Ref methods

Use `SliderRef` from `nsh/base` to move the keyboard focus to a thumb. For example, a volume control can call
`volume.focus()` when its popover opens so the arrow keys adjust the volume immediately. Focusing a thumb leaves
the value unchanged. A disabled slider leaves the focus where it is.

| TypeScript | Rust (`SliderApi`) | Target |
|---|---|---|
| `focus()` | `focus(None)` | The only thumb, or the first Tab stop of a range (its start). |
| `focus("start")` | `focus(Some(SliderThumb::Start))` | The lower value. |
| `focus("end")` | `focus(Some(SliderThumb::End))` | The upper value. |

For a single value, all three calls focus the same thumb. For the slider's host view, use `ref.node` in TypeScript
and `ComponentRef::node()` in Rust.

## Parts

| Part | Inside | Styled with |
|---|---|---|
| The slider | | `class`, `style` |
| The track | the slider, first | `trackClass`, `trackStyle` |
| The indicator | the track | `indicatorClass`, `indicatorStyle` |
| The range | the indicator, placed by the values | `rangeClass`, `rangeStyle` |
| A thumb (two on a range) | the indicator, centered on its value | `thumbClass`, `thumbStyle` |
| A thumb's content | the thumb, over its box | its own elements (`renderThumb`) |
| The label | the slider, after the track | its own elements (`children`) |

The track takes presses and drags. The indicator's length is the range of values, from `min` at its leading edge (at
its bottom when vertical); the slider places the range and the thumbs on it, a thumb centered on its value whatever its
size. Two ways to lay them out:

- The track is the rail (the example above): `h-2 px-2 rounded-full bg-muted` with an `h-full` indicator. The padding
  keeps the thumbs inside the rail at both ends, and the range's `-ml-2` starts the fill at the rail's own edge.
- The track is a band around the rail, taller so a finger finds it on a touch screen: `h-8 justify-center` with an
  `h-2 rounded-full` indicator (`w-8 items-center` and `w-2 h-full` on a vertical slider).

States the parts show:

- A thumb: `hover:` under the pointer, `active:` while it is dragged, `data-dragging:` while a press on it or on the
  track moves it (from the press, before any move, to the release), `focus-visible:` with the keyboard focus (`focus:`
  after a drag too), `disabled:`. Each thumb is a `group`, so its content takes `group-hover:`, `group-active:`,
  `group-data-dragging:` and `group-focus-visible:` from it.
- The track: `active:` while a press on it drags; it is a `group`, so the indicator, the range and the thumbs take
  `group-hover:` and `group-active:` from it.
- Every part: `disabled:` while the slider is.

The thumbs move as the value changes, and follow a drag at once. Motion of the thumbs' states is the app's choice
(`transition` for a thumb that brightens on `hover:` and `active:`), and `motion-reduce:` keeps it still for
people who ask for less motion. The keyboard focus is a thumb's: its `focus-visible:` classes ring it while the
keyboard moved the focus there, and not after a press or a drag.

## Content in a thumb

`renderThumb` draws content in each thumb: a bubble with the value above it, a grip. It is told which thumb it draws in
(`start` is `true` for a range's start thumb), never the thumb's state: the content shows the states of its own thumb
through `group-*:` classes, so a range's bubble appears over the thumb the pointer is on, the one being dragged (a press
on the track drags the nearer thumb) or the one the keyboard moves, and not over the other. The content moves with its
thumb in the same frame as the pointer, and the states change natively, so hovering, pressing and dragging draw nothing
again. It is laid out in the thumb's box, over the thumb (an `absolute` bubble places itself from the thumb), and takes
no pointer: presses beside the thumb reach the track. Screen readers skip it: each thumb tells them its own label and
value.

```tsx
const price = signal<[number, number]>([200, 800]);

<Slider
  value={price()}
  onChange={({ value }) => price.set(value as [number, number])}
  max={1000}
  step={10}
  accessibilityLabel="Maximum price"
  startAccessibilityLabel="Minimum price"
  trackClass="h-8 justify-center"
  indicatorClass="h-1.5 rounded-full bg-muted"
  rangeClass="rounded-full bg-primary"
  thumbClass="size-4 rounded-full bg-background shadow"
  renderThumb={({ start }) => (
    <View class="absolute bottom-6 left-1/2 -translate-x-1/2 rounded-md bg-foreground px-1.5 py-0.5 opacity-0 transition-opacity group-hover:opacity-100 group-data-dragging:opacity-100 group-focus-visible:opacity-100 motion-reduce:transition-none">
      <Text class="whitespace-nowrap text-xs text-background">{`$${price()[start ? 0 : 1]}`}</Text>
    </View>
  )}
/>;
```

The text follows the app's value; in a terminal a thumb is its glyph alone. Some details of the example:

- A range's end thumb draws over its start thumb, and so does its content. A bubble above its thumb clears the other
  thumb; where the two values meet and both bubbles show (the pointer over one thumb, the keyboard focus on the
  other), the end's covers the start's. To keep both in view there, place the start's bubble below the track:
  ``class={`absolute ${start ? "top-6" : "bottom-6"} ...`}``.
- `whitespace-nowrap` keeps the value on one line: the bubble is placed from the thumb's box, which is narrower than the
  text.
- The nearest `group` around the content is its thumb, so the content's `group-hover:` follows the thumb. Content that
  follows a `group` of the app around the slider (a card that shows the values while the pointer is over it) names it:
  `group/card` on the card, `group-hover/card:` in the content.

## Keyboard

On macOS and the web each thumb is a stop of the keyboard focus (Tab), and the focused thumb takes WAI-ARIA's slider
keys:

| Key | Does |
|---|---|
| Right, Up | One step up (also on a vertical slider). |
| Left, Down | One step down. |
| Page Up, Page Down | A tenth of the range up or down (along the scale), by at least one step. |
| Home, End | As far down or up as the thumb goes (a range's start up to its end). |

The horizontal slider follows its track's layout direction, including a `direction` set by an ancestor.
In a right-to-left track its `min` is at the right end: Left is a step up, Right a step down, and a drag to the left
raises the value. A vertical slider keeps Right and Up as a step up.

Each key that changes the value reports `onChange` and then `onChangeEnd`. Arrows and pages repeat while held. The keys
reach the slider only while no text input edits.

## Accessibility

- Each thumb is an adjustable element (`"adjustable"`, a slider in the browser) with its label, its value and the
  values it can take: a range's start from `min` up to the end, its end from the start up to `max`, so screen readers
  read and set both. The value is spoken with the decimals of `min`, `max`, and `step` (`2.5`). When `step` is `0`, 1%
  of the range sets the step's decimals.
- A screen reader's increment and decrement actions (VoiceOver's swipe up and down) step the thumb, as the arrow keys
  do.
- The thumbs are the slider's elements for screen readers, named by `accessibilityLabel` (and a range's start by
  `startAccessibilityLabel`); a visible label among its children is read where it is.
- While `disabled`, screen readers say the thumbs are dimmed, and they take no actions.

See [Accessibility](../docs/accessibility.md) for labels, roles and actions in general.

## Platform notes

- Every platform draws what the app styles. Presses and drags are followed in the core, for a mouse, a pen or a
  finger, and a scroll view around the slider does not take a drag that started on it.
- **Android**: under gesture navigation, a drag of a horizontal slider's thumb at the left or right edge of the screen
  moves the thumb, and does not go back (Android 10 and later). The edge beside the thumb, the track included, and a
  disabled thumb leave the swipe to the system.
- Tab moves the keyboard focus between thumbs on macOS and the web, where the focused thumb takes the slider keys.
- Screen readers: VoiceOver (iOS, macOS) and TalkBack adjust each thumb; UI Automation (Windows), GTK's accessibility
  (Linux) and the browser (`role="slider"`, `aria-valuenow`, `aria-valuetext`) get its range and value.
