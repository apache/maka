---
title: ShortcutInput
description: ShortcutInput 组件：录制一个键盘快捷键（设置页里“按下新建标签页的按键”），值是 keymap 接受的按键文本，本身没有外观。
group: base
demo: el-shortcut-input
---

# ShortcutInput

快捷键输入框用来录制一个键盘快捷键，例如设置页里让用户按下“新建标签页”按键的那一行。获得焦点后（点击、轻点或 Tab），用户按下的下一个键连同修饰键就是它的值，写法与 [`keymap`](../modules/nsh.md#keymap) 的按键一致（`ctrl+shift+t`、`cmd+k`、`f11`），应用可以直接交给自己的 keymap。它按菜单的方式显示快捷键：macOS 和 iOS 上是 `⌃⇧T`，其他平台是 `Ctrl+Shift+T`。获得焦点期间所有按键都归它：应用的快捷键和窗口自己的按键（F11 全屏）都不会执行。外观由应用决定：`ShortcutInput` 没有自己的颜色、尺寸或边框。

```tsx tabs
import { mount, signal } from "nsh";
import { ShortcutInput } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const newTab = signal("ctrl+t");
  return (
    <ShortcutInput
      value={newTab()}
      onChange={({ value }) => newTab.set(value)}
      placeholder="Record shortcut"
      accessibilityLabel="New Tab"
      class="h-8 min-w-32 px-3 justify-center rounded-md border border-input text-sm focus:border-ring data-empty:text-muted-foreground"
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
use nsh_base::shortcut_input;
use nsh_core::prelude::*;

fn new_tab_shortcut() -> impl IntoElement {
    let shortcut = signal(SharedString::from("ctrl+t"));
    shortcut_input()
        .value(move || Some(shortcut.get()))
        .on_change(move |next: &SharedString| shortcut.set(next.clone()))
        .placeholder("Record shortcut")
        .accessibility_label("New Tab")
        .class("h-8 min-w-32 px-3 justify-center rounded-md border border-input text-sm focus:border-ring data-empty:text-muted-foreground")
}
```

`ShortcutInput` 来自 [`nsh/base`](../modules/nsh-base.md)，在 Rust 中是 `nsh-base` crate。Rust 里用 `shortcut_input()` 创建，每个属性有一个 setter，每个事件有一个监听方法（`.on_change(..)`）。

## 录制

- **受控**：传入 `value`，并在 `onChange` 里更新。应用自己设置的值不会被回报。
- **非受控**：传入 `defaultValue`（或不传），从 `onChange` 读取快捷键。

获得焦点期间：

| 用户按下 | 快捷键 |
|---|---|
| 一个键，带或不带修饰键（`Ctrl+Shift+T`、`F11`、`Cmd+K`） | 成为新值：`onChange` 回报 `ctrl+shift+t`、`f11`、`cmd+k`。 |
| 单独的修饰键（Shift、Control） | 不变，继续等待一个键。 |
| 单独的 Backspace 或 Delete | 清空：`onChange` 回报 `""`。 |
| 单独的 Escape | 结束录制（输入框失去焦点），保留原值。 |
| 单独的 Tab 或 Shift+Tab | 像其他控件一样移动焦点。 |

字母取当前键盘布局在该键上输入的字母，与 keymap 匹配方式一致（AZERTY 上的 Ctrl+A 是 `ctrl+a`）；平台提供物理按键位置时，数字和标点按位置读取，所以 Shift+1 是 `shift+1` 而不是 `!`。按住不放不会重复录制。

## 属性

| 属性 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `value` | `.value(..)` | `string` | 无 | 由应用控制的快捷键，写法与 `keymap` 一致（`"ctrl+shift+t"`）；`""` 表示没有。不传时输入框自己保存。 |
| `defaultValue` | `.default_value(..)` | `string` | 无 | 未设置 `value` 时的初始快捷键。 |
| `placeholder` | `.placeholder(..)` | `string` | 无 | 没有快捷键时显示的文字。 |
| `disabled` | `.disabled(..)` | `boolean` | `false` | 不获得焦点，不录制；应用 `disabled:` 样式，屏幕阅读器会读出不可用。 |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | 无 | 屏幕阅读器读出的名称：这个快捷键执行的命令。 |
| `class`、`style` | 样式方法 | `string`、`StyleProp<ViewStyle>` | 无 | 输入框及其文字；录制时用 `focus:`，没有快捷键时用 `data-empty:`。 |

## 事件

| 事件 | Rust | 参数 | 触发时机 |
|---|---|---|---|
| `onChange` | `.on_change(\|value: &SharedString\| ..)` | `(e: { value: string })` | 用户录制了快捷键，或清空了它（`""`）。 |
| `onFocus` / `onBlur` | `.on_focus` / `.on_blur` | 无 | 输入框获得 / 失去键盘焦点：开始 / 停止录制。 |

## 无障碍

- 屏幕阅读器把它识别为按钮，名称是 `accessibilityLabel`（写命令名，如“New Tab”），文字是当前显示的快捷键。
- Tab 能像其他控件一样到达它；Escape 离开且不改变快捷键。
- `disabled` 时不获得焦点，屏幕阅读器会读出不可用。

## 平台说明

- 操作系统自己保留的按键（Command+Tab、Control+Alt+Delete、Windows 键的菜单）不会到达应用，无法录制。
- 在手机和平板上，它从外接硬件键盘录制，不会弹出软键盘。
