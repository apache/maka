---
title: Button
description: Button 组件：一个负责按压、禁用和选中状态以及屏幕阅读器角色的按压目标，样式由应用决定。
group: base
demo: el-button
---

# Button

按钮是一个按压目标。它负责行为：按压、通过应用的状态样式呈现的按压反馈、禁用和选中状态、键盘焦点，以及它对屏幕阅读器而言的角色。外观由应用决定：`Button` 没有自己的颜色、尺寸、内边距或文字，所以同一个组件可以按你给它的样式和子元素，成为主按钮、图标按钮、菜单的触发按钮或列表的一行。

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

`Button` 来自 [`nsh/base`](../modules/nsh-base.md)，在 Rust 中来自 `nsh-base` crate。在 TSX 中，它的外观是 `class` 和 `style`，配合状态变体 `active:`、`hover:`、`focus-visible:`、`selected:` 和 `disabled:`（或对应的 `activeStyle`、`hoverStyle`、`focusVisibleStyle`、`selectedStyle` 和 `disabledStyle`）。在 Rust 中，`button()` 像 `view()` 创建视图那样创建按钮：每个属性一个设置方法（`.disabled(..)`、`.selected(..)`），每个事件一个监听方法（`.on_press(..)`），类型化的样式方法（`.px_4()`、`.bg(..)`）决定外观，状态方法（`.active(..)`、`.hover(..)`、`.focus(..)`、`.selected_style(..)`、`.disabled_style(..)`）设置各状态的样式，`.child(..)` 添加内容。

<a id="props"></a>

## 属性

| 属性 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `disabled` | `.disabled(..)` | `boolean` | `false` | 不响应按压，也没有按压反馈；`disabled:` 样式生效，屏幕阅读器会报告它不可用。 |
| `selected` | `.selected(..)` | `boolean` | `false` | 选中：当前项（文件夹、筛选条件）或菜单打开期间的触发按钮。开或关的东西用 `Toggle`。屏幕阅读器会报告。值由应用持有，样式也由应用决定。 |
| `selectedStyle` | `.selected_style(\|s\| ..)` | `StyleProp<ViewStyle>` | 无 | `selected` 且未禁用时的样式，与 `selected:` 类相同。 |
| `busy` | `.busy(..)` | `boolean` | `false` | 忙碌：它的操作正在进行，比如“保存中…”按钮。屏幕阅读器会报告。按压仍然有效；要拒绝按压，同时设置 `disabled`。 |
| `expanded` | `.expanded(..)` | `boolean` | 无 | 展开或收起，用于会打开内容的按钮：打开的内容显示时为 `true`。屏幕阅读器会报告；不设置表示按钮不打开任何内容。 |
| `hasPopup` | `.has_popup(..)` | `boolean` | `false` | 打开弹出层：应用自己显示的菜单或浮层，是否打开由 `expanded` 表示。不设置时，带 `expanded` 的按钮是就地显示内容的展开按钮。 |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | 无 | 内容不足以说明时（比如只有图标），屏幕阅读器读出的文字。 |
| `accessibilityHint` | `.accessibility_hint(..)` | `string` | 无 | 向屏幕阅读器说明激活按钮会做什么，与视图的 `accessibilityHint` 相同。 |
| `role` | `.role(..)` | `AccessibilityRole` | `"button"` | 当 `nsh/base` 没有对应的组件时，它对屏幕阅读器而言是什么：`"link"`（打开一个 URL）等。 |
| `hitSlop` | `.hit_slop(..)` | `number \| Partial<Edges>` | 无 | 按压在边界之外多远仍然算数，单位为点：一个数字表示每一边，或分别指定各边。与视图的 `hitSlop` 相同。 |
| `children` | `.child(..)` | `JSX.Element` | 无 | 内容：文字、图标或任意布局。 |
| `class`、`style` | 样式方法 | `string`、`StyleProp<ViewStyle>` | 无 | 它的全部外观。 |
| `activeStyle`、`hoverStyle`、`focusStyle`、`disabledStyle` | `.active(\|s\| ..)`、`.hover(..)`、`.focus(..)`、`.disabled_style(..)` | `StyleProp<ViewStyle>` | 无 | 按下、悬停、获得焦点或禁用时的样式，与对应的 `<state>:` 类相同。后面的状态优先，`disabled` 优先于所有状态。 |

在 Rust 中，每个属性是一个设置方法，接受值、信号或闭包；没有设置的属性保留默认值：

```rust
button()
    .disabled(move || saving.get())
    .accessibility_label("Save")
```

<a id="events"></a>

## 事件

| 事件 | Rust | 说明 |
|---|---|---|
| `onPress` | `.on_press(\|\| ..)` | 按钮被按下：轻点、单击、拥有键盘焦点时按 Return 或空格，或屏幕阅读器激活它。 |
| `onPressDown` | `.on_press_down(\|\| ..)` | 一次按压在它上面按下。 |
| `onPressUp` | `.on_press_up(\|\| ..)` | 按压结束：松开、移开或被取消。 |

`onPressDown` 和 `onPressUp` 用于你自己的按压反馈，比如状态样式表达不了的弹簧效果或高亮。禁用的按钮不会报告这些事件。

<a id="styling"></a>

## 样式

按钮的外观属于你的应用：什么是主按钮、什么是次按钮，由应用决定。用两个小组件就能把这个决定集中在一处：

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

状态变体在原生侧应用：按下时按钮在主线程上变暗，不需要运行任何 JS 或 Rust。在 Rust 中，状态方法就是这些变体：`.active(..)`、`.hover(..)`、`.focus(..)`、`.selected_style(..)` 和 `.disabled_style(..)` 跟随按钮自身的状态。主题颜色的用法相同：TSX 中写 `bg-primary`，Rust 中写 `theme().primary`（见[主题 token](../docs/tailwind.md#主题-token)）。

<a id="disabled"></a>

## 禁用

禁用的按钮不响应按压，也没有反馈，屏幕阅读器会报告它不可用。它禁用时的外观由你决定，使用 `disabled:` 类或 `disabledStyle`：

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

<a id="the-current-item-with-selected"></a>

## 用 selected 标出当前项

`selected` 把按钮标为同类中的当前项，或正在打开的内容的触发器：侧栏当前显示的文件夹、生效中的筛选条件、菜单打开期间的菜单按钮（见设计指南的“交互状态”）。值由应用持有，选中状态的样式也由应用设置；屏幕阅读器会报告按钮已选中。在 Web 上读作已按下，用来打开内容的按钮（设置了 `hasPopup` 或 `expanded`）则按它的 `expanded` 状态读出（见[无障碍](../docs/accessibility.md)）。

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

开或关的东西（工具栏的加粗、收藏、视图选项）用 [`Toggle`](./toggle.md)：它自带按下状态，屏幕阅读器会把它报告为切换按钮。标签行用 [`Tabs`](./tabs.md)，开或关的设置项用 [`Switch`](./switch.md)（均来自 `nsh/base`）：它们自带该类控件的角色、状态和键盘行为，用 `role="tab"` 或 `role="switch"` 的 `Button` 做不到这些。

<a id="a-small-target-with-hitslop"></a>

## 用 hitSlop 扩大小目标

图标按钮可能比手指还小。`hitSlop` 让落在它附近的按压也算数，单位为超出每一边的点数，不改变它的布局和外观：一个数字表示每一边，或分别指定各边（`{ top: 8, bottom: 8 }`），与[视图的 `hitSlop`](./index.md#按压与反馈) 取值相同。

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

<a id="accessibility"></a>

## 无障碍

- 标签不能说明按下按钮的结果时，设置 `accessibilityHint`。它跟随响应式值变化；设为 `undefined` 会移除提示。
- 对屏幕阅读器而言，按钮是一个元素，角色为 `"button"`，除非 `role` 另有指定。它的标签是它的文字内容；内容是图标或说明不足时，设置 `accessibilityLabel`。
- `disabled`、`selected`、`busy` 和 `expanded` 按平台的方式播报（VoiceOver、TalkBack、UI Automation、浏览器的无障碍树）。
- 打开应用自己的菜单或浮层的按钮，设置 `hasPopup` 和 `expanded={open()}`，屏幕阅读器就会说它打开弹出层、弹出层是否已打开。`nsh/base` 的 `Menu`、`Popover` 和 `Select` 的触发按钮自己会报告。
- 在 macOS 和 Web 上，按钮是键盘焦点的一站：Tab 可以到达它，Return 和空格按下它，`focus-visible:` 样式显示焦点所在。

标签、角色和播报的一般用法见[无障碍](../docs/accessibility.md)。

<a id="a-pressable-inside-a-button"></a>

## 按钮里的可按视图

只有最内层的可按视图会响应（见[触摸与手势](../docs/touch-and-gestures.md)）：按下 `Button` 里的 `Button`，响应的是里面那个，外面的不会触发。屏幕阅读器也把按钮当作一个元素读出，标签是它的文字；在 Web 上，按钮角色会让子元素变成纯展示，里面的控件无法单独到达。改用下面的写法：

- 把链接放在按钮旁边的段落里，不要放进按钮：`Text` 里的 `<Text onPress role="link">` 是段落内的链接。VoiceOver 会在链接转子里列出它，在 Android、终端和浏览器里它是键盘焦点的一站（见[Text](./text.md#links)）。按钮只保留一个操作（展开收起），标题文字放在按钮外。
- 并列：把链接和按钮并排放进一个 `View`，各自是独立的元素和独立的 Tab 停留点。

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

<a id="platform-notes"></a>

## 平台说明

- iOS、Android 和 Mac Catalyst：一次按压是在按钮上结束的轻点；移开会取消它，与系统自己的按钮一致。
- 桌面平台（macOS、Windows、Linux、GPUI）和 Web：一次按压是一次单击。在 macOS 和 Web 上，Return 和空格也会按下拥有键盘焦点的按钮。`hover:` 样式在鼠标或触控板指针下生效。
- 每个平台都只绘制应用设定的样式：按压反馈是 `active:` / `activeStyle` 或你自己的动画。
