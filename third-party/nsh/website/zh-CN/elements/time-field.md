---
title: TimeField
description: TimeField 组件：逐段编辑一天中的时间，时、分、秒，使用键盘或手机的数字键盘，样式由应用决定。
group: base
demo: el-date-picker
---

# TimeField

时间输入框逐段编辑一天中的时间：小时、分钟，在 `precision="second"` 时还有秒，在 `hourCycle="h12"` 时还有上午或下午。一个提醒的时间、一场会议的开始、一家店的营业时间。它就是 [DatePicker](./date-picker.md) 在 `timePrecision` 时日历下方的时间，单独放在页面中。

时间输入框负责行为：时间（应用的，或它自己的）、按键编辑哪一段、输入和步进数字，以及屏幕阅读器听到的内容。外观由应用决定：应用为各段和它们之间的 `:` 设置样式，或者自己绘制各段。

```tsx tabs
import { mount, signal } from "nsh";
import { TimeField } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const at = signal("09:30");
  return (
    <TimeField
      value={at()}
      onChange={({ value }) => at.set(value)}
      hourCycle="h12"
      accessibilityLabel="Reminder time"
      class="h-9 w-32 flex-row items-center rounded-md border border-input px-2"
      segmentClass="rounded-sm px-0.5 text-sm tabular-nums focus:bg-accent focus:text-accent-foreground"
      separatorClass="text-sm text-muted-foreground"
    />
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use chrono::NaiveTime;
use nsh_base::{HourCycle, TimeFieldSegmentEntry, TimeOfDay, time_field};
use nsh_core::prelude::*;

fn reminder_time() -> impl IntoElement {
    let at = signal(TimeOfDay(NaiveTime::from_hms_opt(9, 30, 0).unwrap()));
    time_field()
        .value(move || Some(at.get()))
        .on_change(move |next: &TimeOfDay| at.set(*next))
        .hour_cycle(HourCycle::H12)
        .accessibility_label("Reminder time")
        .segment_class("rounded-sm focus:bg-accent disabled:opacity-50")
        .render_segment(|segment: &TimeFieldSegmentEntry| view().px_1().child(text(segment.label.clone())))
}
```

`TimeField` 来自 [`nsh/base`](../modules/nsh-base.md)，在 Rust 中是 `nsh-base` crate。在 Rust 中，`time_field()` 创建一个时间输入框，每个属性有一个设置方法（`.value(..)`、`.precision(..)`、`.hour_cycle(..)`），每个事件有一个监听方法（`.on_change(..)`）。它的时间是 `TimeOfDay`，即一个 `chrono::NaiveTime`。

<a id="value"></a>

## 值

值是 24 小时制的一天中的时间，与 HTML `<input type="time">` 的相同：`"HH:MM"`，在 `precision="second"` 时为 `"HH:MM:SS"`，不论输入框显示哪种 `hourCycle`。有 `value` 时，值由应用持有：输入框显示它，并用 `onChange({ value })` 报告每次编辑；应用把 `value` 设为报告的值以跟随它。省略 `value` 时，输入框自己保存时间，初始为 `defaultValue`（默认 `00:00`）。

`precision` 是输入框编辑的最小单位，`"minute"`（默认）或 `"second"`。`hourCycle` 是小时的计法：`"h23"`（默认）从 00 到 23，`"h12"` 从 12 到 11，并在数字后加一个上午/下午段。`localeSettings().hourCycle` 为 `"h11"` 或 `"h12"` 时用户的是 `"h12"`，否则是 `"h23"`（[地区偏好](../docs/device-and-environment.md#地区偏好)）。

`min` 和 `max` 限定时间的范围，与 `value` 一样使用 `"HH:MM"` 或 `"HH:MM:SS"`：营业时间、预约时段。将要越过边界的一步会停在边界上；在边界上再向外走的一步不做任何事（不会回绕出范围）。输入的数字若使时间超出范围，会在这一段输入完成时被限制在最近的边界上（只输入了一半的段在移动选择或离开输入框时被限制到边界）。`min` 晚于 `max` 时两者都不生效。没有它们时，输入框接受任意时间，与以前一样。

<a id="editing"></a>

## 编辑

总有一段被选中；按键编辑它，与 `gpui-base` 的时间输入框相同：

- Up 和 Down 把这一段加减一，到头后回绕（59 到 00），不会进位到相邻的段。有 `min` / `max` 时，会越过边界的一步停在边界上。
- 数字输入到这一段，每段两位：一个不能作为更长数值开头的数字（小时里的 `7`）会直接填完这一段并移到下一段。
- `a` 和 `p` 设为上午和下午。
- Backspace 和 Delete 重置这一段。

按下某一段会选中它。按下已选中的上午/下午段会切换它，因为手机上没有 `a` 和 `p` 键。按键交给各段后面一个透明的原生文本输入框，与 [OtpInput](./otp-input.md) 的一样：在手机和平板上它会弹出数字键盘。

<a id="props"></a>

## 属性

| 属性 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `value` | `.value(..)` | `string` | 无 | 时间，由应用持有。 |
| `defaultValue` | `.default_value(..)` | `string` | `"00:00"` | 没有 `value` 时的初始时间。 |
| `min` | `.min(..)` | `string` | 无 | 最早的时间；步进停在它上面，输入的时间早于它时会被限制到它。 |
| `max` | `.max(..)` | `string` | 无 | 最晚的时间；与 `min` 相同，从上方限制。 |
| `precision` | `.precision(..)` | `"minute" \| "second"` | `"minute"` | 编辑的最小单位。 |
| `hourCycle` | `.hour_cycle(..)` | `"h23" \| "h12"` | `"h23"` | 小时的计法；`"h12"` 会加一个上午/下午段。 |
| `disabled` | `.disabled(..)` | `boolean` | `false` | 不接受焦点和编辑；输入框和各段应用 `disabled:` 样式。 |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | 无 | 屏幕阅读器对输入框的称呼。 |
| `accessibilityDescribedBy` | `.accessibility_described_by(..)` | `ViewRef \| null` | 无 | 描述输入框的元素（错误或帮助文字），每次聚焦时在名称之后读出。同 view 的 `accessibilityDescribedBy`。 |
| `segmentClass`、`segmentStyle` | `.segment_class(..)`、`.segment_style(..)` | `string`、`StyleProp<TextStyle>` | 无 | 每一段：输入框有焦点时选中的段应用 `focus:`，随输入框应用 `disabled:`；加上 `group` 时其内容跟随（`group-focus:`、`group-disabled:`）。 |
| `separatorClass`、`separatorStyle` | `.separator_class(..)`、`.separator_style(..)` | `string`、`StyleProp<TextStyle>` | 无 | 数字之间的每个 `:`。 |
| `renderSegment` | `.render_segment(..)` | `(segment: TimeFieldSegmentEntry) => JSX.Element` | 无 | 由应用根据段显示的内容绘制；否则显示其标签。 |
| `class`、`style` | 样式方法 | `string`、`StyleProp<ViewStyle>` | 无 | 输入框，包住各段（一行）。 |

`renderSegment` 得到一个 `TimeFieldSegmentEntry`：`segment`（`"hour"`、`"minute"`、`"second"` 或 `"period"`）、`value`（输入框钟面上的小时、分钟或秒；上午为 `0`，下午为 `1`）和 `label`（两位数字，或 `AM` / `PM`）。它从不包含段的状态：按键编辑的段是 `focus:`，输入框禁用时段是 `disabled:`；在 `segmentClass` 里加上 `group`，内容就用 `group-focus:` 和 `group-disabled:` 跟随。所以一个段只在它的值变化时重新绘制，在段之间移动、焦点进出都不绘制：

```tsx
<TimeField
  segmentClass="group rounded-sm px-0.5 focus:bg-primary"
  renderSegment={(segment) => <Text class="text-sm tabular-nums text-foreground group-focus:text-primary-foreground">{segment.label}</Text>}
/>
```

<a id="events"></a>

## 事件

| 事件 | Rust | 说明 |
|---|---|---|
| `onChange` | `.on_change(\|value\| ..)` | 用户改变了时间：`{ value }`。设置 `value` 以跟随它。应用传入的 `value` 从不被报告。 |

<a id="parts"></a>

## 部件

| 部件 | 位置 | 样式 |
|---|---|---|
| 输入框 | 根，一行 | `class`、`style` |
| 段 | 输入框中：小时、分钟、秒、上午/下午 | `segmentClass`、`segmentStyle`、`renderSegment`（其中用 `group-focus:`、`group-disabled:`，`segmentClass` 里加 `group`） |
| 分隔符 | 输入框中，两个数字之间 | `separatorClass`、`separatorStyle` |

<a id="keyboard"></a>

## 键盘

Tab 到达输入框时停在选中的段上。然后：

| 按键 | 操作 |
|---|---|
| Left / Right | 前一段或后一段。 |
| Tab / Shift+Tab | 后一段或前一段；在最后一段按 Tab、在第一段按 Shift+Tab 会离开输入框。 |
| Up / Down | 把这一段加减一，到头回绕；越过 `min` / `max` 的一步停在边界上。 |
| 0 到 9 | 输入到这一段。 |
| A / P | 上午或下午。 |
| Backspace、Delete | 重置这一段。 |

<a id="accessibility"></a>

## 无障碍

- 输入框是一个文本输入框，名称来自 `accessibilityLabel`；屏幕阅读器读出它显示的时间。`disabled` 时它显示为不可用。
- 手机和平板显示数字键盘。

关于标签、角色和播报的一般说明，见[无障碍](../docs/accessibility.md)。
