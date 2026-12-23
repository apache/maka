---
title: Drag and drop
description: "Drag and drop inside the app with props any view takes: a drag value and a preview on the source, canDrop and drag events on the destination, a drag-over state and the pointer's place for an insertion line, and Escape to cancel."
order: 135
group: primitives
demo: el-drag-and-drop
---

# Drag and drop

Any view can be dragged onto another inside the app: a row into a group, a category above another, a card to another
column. A view with a `dragValue` is a drag source carrying that value; a view with `onDrop` is a drop destination.
The destination decides whether it takes the value (`canDrop`), shows that a drag is over it (`data-drag-over:`
classes), learns where the pointer is in it (`onDragOver`, for an insertion line before or after) and receives the
value on release (`onDrop`). These props sit next to `onFileDrop`, which takes files and links dragged in from other
apps.

```tsx tabs
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

type Bot = { id: string; name: string };

function App() {
  const groups = signal<Record<string, Bot[]>>({
    Support: [{ id: "scout", name: "Scout" }],
    Research: [{ id: "ledger", name: "Ledger" }],
  });
  const move = (bot: Bot, to: string) => {
    const next: Record<string, Bot[]> = {};
    for (const [name, bots] of Object.entries(groups())) next[name] = bots.filter((b) => b.id !== bot.id);
    next[to].push(bot);
    groups.set(next);
  };
  return (
    <View class="gap-3 p-4">
      <Each of={Object.keys(groups())}>
        {(name) => (
          <View
            canDrop={(bot) => !groups()[name()].some((b) => b.id === (bot as Bot).id)}
            onDrop={({ value }) => move(value as Bot, name())}
            class="gap-1 rounded-lg p-2 data-drag-over:bg-accent"
          >
            <Text class="text-xs font-semibold text-muted-foreground">{name()}</Text>
            <Each of={groups()[name()]}>
              {(bot) => (
                <View
                  dragValue={bot()}
                  dragPreview={<Text class="rounded-md bg-primary px-3 py-1 text-primary-foreground">{bot().name}</Text>}
                  onPress={() => console.log("open", bot().name)}
                  class="rounded-md bg-muted px-3 py-2 data-dragging:opacity-40"
                >
                  <Text>{bot().name}</Text>
                </View>
              )}
            </Each>
          </View>
        )}
      </Each>
    </View>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_core::prelude::*;

#[derive(Clone, Copy, PartialEq)]
struct BotId(&'static str);

fn sidebar() -> impl IntoElement {
    let moved = signal(None::<&'static str>);
    view()
        .gap_3()
        .child(
            view()
                .drag_value(DragValue::new(BotId("scout")))
                .drag_preview(text("Scout"))
                .child(text("Scout")),
        )
        .child(
            view()
                .can_drop(|v: &DragValue| v.downcast_ref::<BotId>().is_some())
                .on_drop(move |e: &DragEvent| moved.set(e.value.downcast_ref::<BotId>().map(|b| b.0)))
                .child(text("Research")),
        )
}
```

The core runs the drag: the gesture, the hit testing, the preview and the scrolling. No platform code takes part, so
it behaves the same on every platform and in `nsh test`, and JS hears only the events it listens to. The look is the
app's: `data-dragging:` styles the source while it is dragged and `data-drag-over:` the destination under the pointer
(`group-data-*:` inside, under `group`).

## The gesture

A drag starts once a pointer moved 4 points from where it pressed (a mouse, a trackpad, a pen; on a desktop any
press), and once a finger moved after a long press, so a click on the source is still a press, a context menu still
opens and a swipe over a list still scrolls it. The press under the drag then ends without its `onPress`, and the
scroll views around stop taking the gesture.

The innermost destination under the pointer that takes the value is the one the drag is over. Releasing over it drops
there (the destination's `onDrop`). Releasing anywhere else,
pressing Escape, or the system taking the touch away cancels the drag, and nothing is dropped. A disabled view starts
no drag and takes no drop.

## canDrop

`canDrop` is asked once per drag for each destination in the source's window: when the drag starts, or when the
destination comes into view during the drag (a list's new rows). A JS function answers in the next JS turn, within a
frame; until it answers the destination takes nothing. Its answer holds for the whole drag. Everything else is looked
at again on every move from the current layout: whether the view is still a destination, still enabled, and where it is
now. A destination that moved, scrolled or was removed during the drag is never hit at its old place, and a release
drops on what is under the pointer then. Without `canDrop` a destination takes every value.

## Where the pointer is

`onDragOver` and `onDrop` give `x` and `y`: the pointer in the destination, in logical points from the top left corner
of its border box as laid out, with scrolling counted and its own transforms not applied. `width` and `height` are that
box's size. `y > height / 2` puts an insertion line after the destination.

## The value

`dragValue` is any value but `null` or `undefined` (which make the view no source). It stays inside the app: TSX's is
kept as its JSON value, and the listeners get a new value equal to it, so keep it small (an id and a kind). In Rust it
is a `DragValue` holding any `Send + Sync` value, read back with `downcast_ref`; a destination in TSX reads a Rust
value as `undefined`. Dragging to another window or out of the app is not part of this API.

## Scrolling

While a drag is held near the edge of a scroll view or a `List`, it scrolls toward that edge, faster the closer the
pointer is, so an item reaches a destination out of view. It is the innermost scroll view under the pointer that can
still move, wherever the source is. In a `List`, the rows that come into view are destinations as soon as they are
rendered. An inverted `List` does not scroll this way.

## Props

| Prop | Rust | Type | Description |
|---|---|---|---|
| `dragValue` | `.drag_value(..)` | `unknown` | Makes the view a drag source carrying this value. |
| `dragPreview` | `.drag_preview(..)` | `JSX.Element` | What follows the pointer while the view is dragged, its top left corner at the pointer, over everything and taking no touches. Without it nothing follows the pointer. |
| `canDrop` | `.can_drop(..)` | `(value: unknown) => boolean` | Whether this destination takes a value, asked once per drag. Without it, it takes every value. |

## Events

| Event | Rust | Payload | When |
|---|---|---|---|
| `onDragEnter` | `.on_drag_enter(..)` | `{ value }` | A drag the destination takes came over it. |
| `onDragOver` | `.on_drag_over(..)` | `{ value, x, y, width, height }` | The pointer moved over the destination (and as it came). |
| `onDragLeave` | `.on_drag_leave(..)` | `{ value }` | The drag left the destination without dropping, or was cancelled over it. |
| `onDrop` | `.on_drop(..)` | `{ value, x, y, width, height }` | The drag was released over the view. Listening makes the view a destination. |

The source hears no events of its own: `data-dragging:` styles it while it is dragged, and the destination's
`onDrop` says where it went. In Rust every listener takes a `DragEvent`: `value`, and `position` and `size` for
`onDragOver` and `onDrop`.

## Reordering

A list reorders with each item both a source and a destination. The item keeps where a drop would land from
`onDragOver`, draws its insertion line from that (a top or bottom border), and clears it in `onDragLeave` and
`onDrop`. Its `canDrop` refuses the item itself, so dropping an item on its own place does nothing.

```tsx
<View
  dragValue={item.id}
  canDrop={(id) => id !== item.id}
  onDragOver={({ y, height }) => line.set(y > height / 2 ? "after" : "before")}
  onDragLeave={() => line.set(null)}
  onDrop={({ value, y, height }) => {
    line.set(null);
    moveItem(value as string, item.id, y > height / 2);
  }}
  style={{ borderTopWidth: 2, borderTopColor: line() === "before" ? accent : "transparent", borderBottomWidth: 2, borderBottomColor: line() === "after" ? accent : "transparent" }}
>
  {/* the row */}
</View>
```

## Accessibility

Dragging is a pointer gesture: screen readers and the keyboard do not drag. Give the same moves another way as well,
such as a "Move to" menu or move up and move down actions on the item.

## Testing

`nsh/test`'s `app.drag(source, target)` drags the source onto the middle of what a selector names; `app.drag(source,
{ x, y })` drags it by points, to land on a destination's upper or lower half; `app.dragAndHold` and `app.drop()` hold
the drag to look at it, or to press Escape, midway.

```tsx
await app.drag("id:bot-scout", "id:category-Research");
await app.waitFor("Scout moved to Research");
```
