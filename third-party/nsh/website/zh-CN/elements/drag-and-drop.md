---
title: Drag and drop
description: "任何视图都可使用的应用内拖放属性：拖动源上的拖动值和预览，放置目标上的 canDrop 与拖动事件，拖入状态和指针位置以绘制插入线，按 Escape 取消。"
order: 135
group: primitives
demo: el-drag-and-drop
---

# Drag and drop

在应用内，任何视图都可以拖到另一个视图上：把一行拖进一个分组、把一个分类拖到另一个之上、把卡片拖到另一列。带有 `dragValue` 的视图是携带该值的拖动源；带有 `onDrop` 的视图是放置目标。放置目标决定是否接受该值（`canDrop`），用 `data-drag-over:` 类显示有拖动经过，通过 `onDragOver` 得知指针在其中的位置（用来在前或后绘制插入线），并在松开时收到该值（`onDrop`）。这些属性与 `onFileDrop` 并列，后者接收从其他应用拖入的文件和链接。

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

拖动由核心运行：手势、命中测试、预览和滚动。不涉及平台代码，因此在所有平台和 `nsh test` 中表现一致，JS 只收到它监听的事件。外观由应用决定：拖动期间 `data-dragging:` 为拖动源设置样式，`data-drag-over:` 为指针下的放置目标设置样式（在设置了 `group` 的视图内部用 `group-data-*:`）。

## 手势

指针（鼠标、触控板、触控笔；桌面上任何按下）从按下处移动 4 点后开始拖动，手指则在长按后移动才开始，因此单击拖动源仍是一次按下，上下文菜单照常打开，在列表上滑动仍会滚动列表。拖动开始后，其下方的按下结束且不触发 `onPress`，周围的滚动视图不再接管该手势。

指针下接受该值的最内层放置目标就是拖动当前经过的目标。在其上松开即放下（放置目标的 `onDrop`）。在其他位置松开、按 Escape 或系统收回触摸都会取消拖动，不会放下任何内容。禁用的视图不会开始拖动，也不接受放置。

## canDrop

每次拖动中，拖动源所在窗口里的每个放置目标只被询问一次 `canDrop`：在拖动开始时，或在拖动期间进入视图时（列表新渲染的行）。JS 函数在下一个 JS 轮次内回答，一帧之内；回答之前该目标不接受任何内容。它的回答在整个拖动期间有效。其他一切在每次移动时都按当前布局重新检查：视图是否仍是放置目标、是否仍可用、现在位于何处。拖动期间移动、滚动或被移除的放置目标不会在旧位置被命中，松开时放到此刻指针下的目标上。没有 `canDrop` 的放置目标接受任何值。

## 指针位置

`onDragOver` 和 `onDrop` 提供 `x` 和 `y`：指针在放置目标中的位置，单位为逻辑点，以其布局后的边框盒左上角为原点，计入滚动，不应用它自身的变换。`width` 和 `height` 是该盒的大小。`y > height / 2` 时把插入线放在其后。

## 拖动值

`dragValue` 可以是除 `null` 和 `undefined` 之外的任意值（这两个值表示视图不是拖动源）。它只在应用内使用：TSX 中保存为其 JSON 值，监听器收到一个与之相等的新值，因此请保持其精简（例如 id 和类型）。在 Rust 中它是持有任意 `Send + Sync` 值的 `DragValue`，用 `downcast_ref` 取回；TSX 中的放置目标读到 Rust 值时为 `undefined`。拖到另一个窗口或应用之外不在此 API 的范围内。

## 滚动

拖动停在滚动视图或 `List` 边缘附近时，它会朝那个边缘滚动，指针越靠近边缘滚得越快，因此可以把一项拖到当前看不到的放置目标上。滚动的是指针下方仍能移动的最内层滚动视图，与拖动源所在的位置无关。在 `List` 中，滚入视图的行一经渲染就是放置目标。反向（inverted）的 `List` 不会以这种方式滚动。

## 属性

| 属性 | Rust | 类型 | 说明 |
|---|---|---|---|
| `dragValue` | `.drag_value(..)` | `unknown` | 使视图成为携带该值的拖动源。 |
| `dragPreview` | `.drag_preview(..)` | `JSX.Element` | 视图被拖动时跟随指针的内容，左上角位于指针处，显示在一切之上且不接收触摸。不提供时没有内容跟随指针。 |
| `canDrop` | `.can_drop(..)` | `(value: unknown) => boolean` | 该放置目标是否接受某个值，每次拖动询问一次。不提供时接受任何值。 |

## 事件

| 事件 | Rust | 参数 | 触发时机 |
|---|---|---|---|
| `onDragEnter` | `.on_drag_enter(..)` | `{ value }` | 放置目标接受的拖动进入其上方。 |
| `onDragOver` | `.on_drag_over(..)` | `{ value, x, y, width, height }` | 指针在放置目标上移动（以及刚进入时）。 |
| `onDragLeave` | `.on_drag_leave(..)` | `{ value }` | 拖动未放下就离开了放置目标，或在其上被取消。 |
| `onDrop` | `.on_drop(..)` | `{ value, x, y, width, height }` | 在该视图上松开。监听它即使视图成为放置目标。 |

拖动源没有自己的事件：拖动期间 `data-dragging:` 为其设置样式，放置目标的 `onDrop` 说明它去了哪里。在 Rust 中每个监听器都接收 `DragEvent`：`value`，以及用于 `onDragOver` 和 `onDrop` 的 `position` 和 `size`。

## 重新排序

可重新排序的列表中，每一项既是拖动源也是放置目标。该项在 `onDragOver` 中记录放下的位置，据此绘制插入线（上边框或下边框），并在 `onDragLeave` 和 `onDrop` 中清除。它的 `canDrop` 拒绝该项自身，因此把一项放回原位不会有任何效果。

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

## 无障碍

拖动是一种指针手势：屏幕阅读器和键盘不会拖动。请同时用其他方式提供相同的移动操作，例如"移动到"菜单，或该项上的上移和下移操作。

## 测试

`nsh/test` 的 `app.drag(source, target)` 把拖动源拖到选择器所指视图的中央；`app.drag(source, { x, y })` 按点数拖动，用来落在放置目标的上半部或下半部；`app.dragAndHold` 和 `app.drop()` 让拖动停在中途，以便查看或按 Escape。

```tsx
await app.drag("id:bot-scout", "id:category-Research");
await app.waitFor("Scout moved to Research");
```
