---
title: Slider
description: "Slider 组件：沿轨道选取一个值或两个值组成的范围；支持触摸屏和鼠标的按压与拖动、WAI-ARIA 的滑块按键，每个滑块向屏幕阅读器报告自己的数值；轨道、指示条、范围和滑块由应用设置样式。"
group: base
demo: el-slider
---

# Slider

滑块沿轨道选取一个值（音量、亮度），或两个值组成的范围，每个值一个滑块（价格区间）。它负责行为：按压轨道时，较近的滑块跳到按下的位置；拖动滑块时它跟随指针或手指；数值按
`step` 对齐；每个滑块都是键盘焦点的一站，可以用方向键移动，并且对屏幕阅读器是带自己数值的可调节元素。外观由应用决定：`Slider`
没有自己的颜色、尺寸、圆角或动效。它由轨道、轨道里的指示条、指示条上的范围和滑块，以及之后的子元素（标签、文字形式的数值）组成，每个部件都由应用设置样式。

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
      accessibilityLabel="选项强度"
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
        .accessibility_label("选项强度")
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

`Slider` 来自 [`nsh/base`](../modules/nsh-base.md)，在 Rust 中是 `nsh-base` crate。在 Rust 中，`slider()`
创建一个滑块，每个 prop 有一个 setter（`.value(..)`、`.thumb_style(..)`），每个事件有一个监听方法（`.on_change(..)`），滑块本身用带类型的样式方法设置，标签用
`.child(..)` 添加。它的值是 `SliderValue`：`Single(f64)` 或 `Range(f64, f64)`。

## 值

值是一个数字，或两个滑块的范围 `[start, end]`；值的形状决定有几个滑块。应用用 `value` 持有它，并设置 `onChange` 报告的值，和 `nsh/base`
的每个控件一样；也可以用 `defaultValue` 把值交给滑块自己保存，修改照样会报告给应用。拖动时，滑块和范围由原生层与指针在同一帧移动，
指针抬起后重新显示应用的 `value`，即应用为拖动的最后一次修改设置的值；屏幕阅读器运行时随拖动读出每个值，否则在拖动结束时得到最终的值。

```tsx
const price = signal<[number, number]>([200, 800]);

<Slider
  value={price()}
  onChange={({ value }) => price.set(value as [number, number])}
  onChangeEnd={({ value }) => save(value)}
  min={0}
  max={1000}
  step={10}
  accessibilityLabel="最高价格"
  startAccessibilityLabel="最低价格"
/>;
```

- `onChange` 报告用户要的每个新值：按压轨道时、拖动的每一步、每次按键。每次报告都是一个新值。
- `onChangeEnd` 报告修改结束时的值，只报告一次：按压或拖动设置过值之后指针抬起时，以及每次按键或屏幕阅读器的步进之后（每一次都是完整的修改）。在这里保存或发送数值。
- 数值按 `step` 对齐，从 `min` 起算（`min={1} step={2}` 得到 1、3、5……），并保持在 `min` 和 `max` 之间；`max`
  总能取到，所以范围不是步长整数倍时最后一步更短。`step={0}` 可取任意值。
- 范围的两个滑块不会交叉：拖动的滑块停在另一个滑块处。从同一个值上的两个滑块开始拖动时，移动能朝指针方向走的那个。
- 显示的值是应用的值，限制在 `min` 和 `max` 之间（范围的两端按顺序），不在步长网格上的值显示在它所在的位置；用户下一次修改时对齐。

## Props

| Prop | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `value` | `.value(..)` | `number \| [number, number]` | 无 | 值（受控）：一个数字，或带两个滑块的范围。应用设置 `onChange` 报告的值。 |
| `defaultValue` | `.default_value(..)` | `number \| [number, number]` | `0` | 未设置 `value` 时的初始值；之后由滑块自己保存。 |
| `min` | `.min(..)` | `number` | `0` | 最小值。 |
| `max` | `.max(..)` | `number` | `100` | 最大值；小于 `min` 时取 `min`。 |
| `step` | `.step(..)` | `number` | `1` | 数值对齐的步长，从 `min` 起算；`0` 可取任意值。 |
| `scale` | `.scale(..)` | `"linear" \| "logarithmic"` | `"linear"` | 数值沿轨道的分布：均匀，或按数量级（从 1 到 1000，三分之一处是 10）。对数刻度需要 `min` 大于 0；`min` 更小时为线性。 |
| `axis` | `.axis(..)` | `"horizontal" \| "vertical"` | `"horizontal"` | 轨道的方向：`min` 在起始端（左边；从右到左的布局里是右边），或在底部。创建滑块时读取。 |
| `disabled` | `.disabled(..)` | `boolean` | `false` | 指针、键盘和屏幕阅读器都不能修改；`disabled:` 类作用于滑块及其部件。 |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | 无 | 屏幕阅读器为滑块（范围时为终点的滑块）读出的内容。 |
| `startAccessibilityLabel` | `.start_accessibility_label(..)` | `string` | `accessibilityLabel` | 屏幕阅读器为范围起点的滑块读出的内容。 |
| `accessibilityDescribedBy` | `.accessibility_described_by(..)` | `ViewRef \| null` | 无 | 描述它的元素（错误或帮助文字），在每个滑块的名称之后读出。同 view 的 `accessibilityDescribedBy`。 |
| `trackClass`、`trackStyle` | `.track_style(\|s\| ..)` | `string`、`StyleProp<ViewStyle>` | 无 | 轨道：接收按压和拖动的区域。 |
| `indicatorClass`、`indicatorStyle` | `.indicator_style(\|s\| ..)` | `string`、`StyleProp<ViewStyle>` | 无 | 指示条：映射数值的滑轨。 |
| `rangeClass`、`rangeStyle` | `.range_style(\|s\| ..)` | `string`、`StyleProp<ViewStyle>` | 无 | 范围：从 `min` 到滑块（范围时在两个滑块之间），由滑块放置。 |
| `thumbClass`、`thumbStyle` | `.thumb_style(\|s\| ..)` | `string`、`StyleProp<ViewStyle>` | 无 | 每个滑块，以它的值为中心。 |
| `renderThumb` | `.render_thumb(\|thumb: &SliderThumbContext\| ..)` | `(thumb: SliderThumbContext) => JSX.Element` | 无 | 每个滑块里的内容，按它是哪个滑块绘制（`{ start }`）：例如数值气泡。见[滑块里的内容](#滑块里的内容)。 |
| `children` | `.child(..)` | `JSX.Element` | 无 | 轨道之后的内容：标签、文字形式的数值。 |
| `class`、`style` | 样式方法 | `string`、`StyleProp<ViewStyle>` | 无 | 滑块本身：包住轨道和标签的列（或行）。 |

## 事件

| 事件 | Rust | 参数 | 何时 |
|---|---|---|---|
| `onChange` | `.on_change(\|value: &SliderValue\| ..)` | `{ value: number \| [number, number] }` | 用户要一个新值：按压轨道、拖动的一步、按键、屏幕阅读器的增加或减少。 |
| `onChangeEnd` | `.on_change_end(\|value: &SliderValue\| ..)` | `{ value: number \| [number, number] }` | 修改结束：指针抬起，一次按键或屏幕阅读器的步进完成。每次修改一次。 |

## Ref 方法

可以通过 `nsh/base` 的 `SliderRef` 把键盘焦点移到滑块上。例如，音量浮层打开时调用 `volume.focus()`，
用户就能直接用方向键调整音量。聚焦本身不会改变数值。控件禁用时，焦点留在原处。

| TypeScript | Rust（`SliderApi`） | 聚焦目标 |
|---|---|---|
| `focus()` | `focus(None)` | 单值滑块，或按 Tab 进入范围控件时的第一个滑块（起点）。 |
| `focus("start")` | `focus(Some(SliderThumb::Start))` | 范围的下限。 |
| `focus("end")` | `focus(Some(SliderThumb::End))` | 范围的上限。 |

对于单值控件，三种调用都会聚焦同一个滑块。如需访问宿主视图，TypeScript 使用 `ref.node`，Rust 使用
`ComponentRef::node()`。

## 部件

| 部件 | 位于 | 样式 |
|---|---|---|
| 滑块控件 | | `class`、`style` |
| 轨道 | 滑块控件内，第一个 | `trackClass`、`trackStyle` |
| 指示条 | 轨道内 | `indicatorClass`、`indicatorStyle` |
| 范围 | 指示条内，按数值放置 | `rangeClass`、`rangeStyle` |
| 滑块（范围时两个） | 指示条内，以它的值为中心 | `thumbClass`、`thumbStyle` |
| 滑块里的内容 | 滑块内，覆盖它的区域 | 它自己的元素（`renderThumb`） |
| 标签 | 滑块控件内，轨道之后 | 它自己的元素（`children`） |

轨道接收按压和拖动。指示条的长度就是数值范围，`min` 在它的起始边（垂直时在底部）；滑块把范围和滑块放在指示条上，无论大小，滑块都以它的值为中心。有两种布局：

- 轨道就是滑轨（上面的例子）：`h-2 px-2 rounded-full bg-muted`，指示条 `h-full`。内边距让滑块在两端都留在滑轨内，范围的 `-ml-2` 让填充从滑轨自己的边缘开始。
- 轨道是包住滑轨的一条带，更高，在触摸屏上手指才容易按到：`h-8 justify-center`，指示条 `h-2 rounded-full`（垂直滑块用 `w-8 items-center` 和 `w-2 h-full`）。

部件显示的状态：

- 滑块：指针悬停时 `hover:`，拖动时 `active:`，按压它或按压轨道让它移动时 `data-dragging:`（从按下、尚未移动时起，到抬起为止），获得键盘焦点时
  `focus-visible:`（拖动之后也有 `focus:`），以及 `disabled:`。每个滑块都是一个 `group`，所以它里面的内容可以用 `group-hover:`、`group-active:`、
  `group-data-dragging:` 和 `group-focus-visible:`。
- 轨道：按压轨道并拖动时 `active:`；它是一个 `group`，所以指示条、范围和滑块可以用 `group-hover:` 和 `group-active:`。
- 每个部件：滑块禁用时 `disabled:`。

滑块随数值移动，拖动时立即跟随。滑块各状态的动效由应用决定（例如 `transition` 让滑块在 `hover:` 和 `active:` 时变亮），
`motion-reduce:` 为要求减少动效的用户保持静止。键盘焦点在滑块上：键盘把焦点移到滑块时，滑块的 `focus-visible:` 类给它加上焦点环；按下或拖动之后不显示。

## 滑块里的内容

`renderThumb` 在每个滑块里绘制内容：滑块上方显示数值的气泡、握把等。它得到的是自己画在哪个滑块里（范围起点的滑块 `start` 为
`true`），而不是滑块的状态：内容通过 `group-*:` 类显示所在滑块自己的状态，所以范围的气泡只出现在指针所在、正在拖动（按压轨道时拖动较近的滑块）或键盘正在移动的那个滑块上方，另一个不显示。
内容和滑块在与指针同一帧移动，状态变化由原生层处理，悬停、按压和拖动都不会重新绘制内容。内容排布在滑块的区域里、覆盖在滑块上（`absolute`
的气泡相对滑块定位），并且不接收指针：滑块旁边的按压会到达轨道。读屏软件会跳过它：每个滑块自己告诉读屏软件它的标签和数值。

```tsx
const price = signal<[number, number]>([200, 800]);

<Slider
  value={price()}
  onChange={({ value }) => price.set(value as [number, number])}
  max={1000}
  step={10}
  accessibilityLabel="最高价格"
  startAccessibilityLabel="最低价格"
  trackClass="h-8 justify-center"
  indicatorClass="h-1.5 rounded-full bg-muted"
  rangeClass="rounded-full bg-primary"
  thumbClass="size-4 rounded-full bg-background shadow"
  renderThumb={({ start }) => (
    <View class="absolute bottom-6 left-1/2 -translate-x-1/2 rounded-md bg-foreground px-1.5 py-0.5 opacity-0 transition-opacity group-hover:opacity-100 group-data-dragging:opacity-100 group-focus-visible:opacity-100 motion-reduce:transition-none">
      <Text class="whitespace-nowrap text-xs text-background">{`¥${price()[start ? 0 : 1]}`}</Text>
    </View>
  )}
/>;
```

文字跟随应用的值；在终端里滑块只显示它的字形。示例中的几处细节：

- 范围的终点滑块绘制在起点滑块之上，它的内容也是。滑块上方的气泡不会碰到另一个滑块；但两个值相遇、两个气泡又同时显示时（指针在一个滑块上，
  键盘焦点在另一个上），终点的气泡会盖住起点的。要让两个都看得见，可以把起点的气泡放在轨道下方：
  ``class={`absolute ${start ? "top-6" : "bottom-6"} ...`}``。
- `whitespace-nowrap` 让数值保持一行：气泡从滑块的区域定位，而滑块比文字窄。
- 离内容最近的 `group` 是它所在的滑块，所以内容里的 `group-hover:` 跟随滑块。如果内容要跟随应用在滑块外面的 `group`
  （例如指针移到卡片上时显示数值），就给它命名：卡片上写 `group/card`，内容里写 `group-hover/card:`。

## 键盘

在 macOS 和 Web 上，每个滑块都是键盘焦点（Tab）的一站，获得焦点的滑块响应 WAI-ARIA 的滑块按键：

| 按键 | 作用 |
|---|---|
| 右、上 | 增加一步（垂直滑块也是）。 |
| 左、下 | 减少一步。 |
| Page Up、Page Down | 增加或减少范围的十分之一（沿刻度），至少一步。 |
| Home、End | 滑块能到达的最低或最高处（范围的起点最高到终点）。 |

横向滑块跟随轨道的布局方向，包括从祖先继承的 `direction`。轨道从右到左时，`min` 在右端，左键增加一步，右键减少一步，向左拖动增大数值。垂直滑块仍是右、上键增加一步。

每次改变数值的按键都先报告 `onChange`，再报告 `onChangeEnd`。按住方向键和翻页键会重复。只有在没有文本输入框正在编辑时，按键才会到达滑块。

## 无障碍

- 每个滑块都是可调节元素（`"adjustable"`，在浏览器中是 slider），带有标签、数值和可取值的范围：范围的起点从 `min` 到终点，终点从起点到
  `max`，所以屏幕阅读器可以读出和设置两个滑块。数值按 `min`、`max` 和 `step` 的小数位读出（`2.5`）。`step` 为 `0` 时，改按范围的 1% 确定步长的小数位。
- 屏幕阅读器的增加和减少操作（VoiceOver 的上下轻扫）像方向键一样让滑块走一步。
- 滑块是这个控件面向屏幕阅读器的元素，由 `accessibilityLabel` 命名（范围的起点由 `startAccessibilityLabel` 命名）；子元素中可见的标签在它所在的位置读出。
- `disabled` 时，屏幕阅读器报告滑块已变暗，滑块不接受操作。

标签、角色和操作的一般说明见[无障碍](../docs/accessibility.md)。

## 平台说明

- 每个平台都绘制应用设置的样式。按压和拖动由核心跟踪，鼠标、触控笔和手指都可以，从滑块开始的拖动不会被外层的滚动视图接管。
- **Android**：使用手势导航时，从屏幕左右边缘拖动横向滑块，移动的是滑块，不会触发返回（Android 10 及以上）。滑块以外的边缘（包括轨道）和禁用的滑块仍由系统的返回手势处理。
- 在 macOS 和 Web 上，Tab 在滑块之间移动键盘焦点，获得焦点的滑块响应滑块按键。
- 屏幕阅读器：VoiceOver（iOS、macOS）和 TalkBack 可以调节每个滑块；UI Automation（Windows）、GTK 的无障碍（Linux）和浏览器（`role="slider"`、`aria-valuenow`、`aria-valuetext`）获得它的范围和数值。
