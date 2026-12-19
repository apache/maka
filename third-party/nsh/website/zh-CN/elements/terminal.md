---
title: Terminal
description: Terminal 组件：用平台自己的文字引擎绘制程序输出，把用户的按键发回程序，所有平台可用；应用可以替换终端模拟器。
group: base
demo: el-terminal
---

# Terminal

终端显示一个程序（shell、构建、远程会话）的输出，并像终端应用一样把用户输入发回程序。它解释程序的转义序列（颜色、光标移动、擦除、滚动区域、全屏程序的备用屏幕、标题、响铃），并用平台自己的文字引擎绘制每一行，因此在 NSH 运行的每个平台上都可用：macOS、Windows、Linux、iOS、Android、Web 和终端后端。它保留可以像列表一样滚动的回滚缓冲区，用户停在底部时自动跟随最新输出。输入法在光标处组字：正在组的文字带下划线显示在光标处，候选框在它下方打开。

组字期间终端光标隐藏，组字结束后恢复。`onData` 在组字结束时一次收到已确认的文字，包括组字过程中分段确认的部分；取消组字不会发送未确认的文字。

程序由应用负责。`Terminal` 不启动任何东西：应用通过 ref 的 `write` 和 `onData` 事件把它接到字节来源上（桌面上的伪终端、WebSocket、SSH 通道），并把 `onResize` 报告的行列数告诉程序。

```tsx tabs
import { mount } from "nsh";
import { Terminal, type TerminalRef } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  let term: TerminalRef | undefined;
  const socket = new WebSocket("wss://example.com/shell");
  socket.onmessage = (e) => term?.write(e.data);
  return (
    <Terminal
      ref={(r) => (term = r)}
      onData={({ data }) => socket.send(data)}
      onResize={({ cols, rows }) => socket.send(JSON.stringify({ cols, rows }))}
      accessibilityLabel="Shell"
      cursorClass="bg-foreground/50"
      class="flex-1 rounded-xl bg-card px-3 py-2"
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
use nsh_base::terminal;
use nsh_core::prelude::*;

fn shell() -> impl IntoElement {
    terminal()
        .accessibility_label("Shell")
        .cursor_class("bg-foreground/50")
        .on_data(|data: &SharedString| send_to_program(data))
        .flex_1()
}
```

`Terminal` 来自 [`nsh/base`](../modules/nsh-base.md)，在 Rust 中是 `nsh-base` crate（feature `term`，默认开启）。

## 属性

| 属性 | 类型 | 默认值 | 说明 |
|---|---|---|---|
| `scrollback` | `number` | `1000` | 滚出顶部后保留的行数。 |
| `fontFamily` | `string` | 主题的 `font-mono` | 等宽字体。 |
| `fontSize` | `number` | `13` | 字号，单位为点。 |
| `lineHeight` | `number` | `18` | 每行高度，单位为点。 |
| `accessibilityLabel` | `string` | 无 | 屏幕阅读器读出的终端名称。 |
| `cursorClass`、`cursorStyle` | `string`、`StyleProp<ViewStyle>` | 无 | 覆盖默认光标样式：聚焦时为半透明前景色方块，失焦时为空心框，只读时隐藏。 |
| `cursorBlink` | `boolean` | `true` | 聚焦时每 530 毫秒切换一次显示状态。输入或移动光标会让光标重新显示。开启减少动态效果时，或在 Linux 上空闲 10 秒后，光标保持常亮。 |
| `readOnly` | `boolean` | `false` | 停止向程序发送用户输入，释放键盘焦点并取消待处理的聚焦请求。仍可滚动、选择和复制文本，模拟器也会继续应答程序的查询。 |
| `palette` | `TerminalPalette` | 无 | 可选的 `foreground`、`background` 和 `ansi`（16 个 CSS 颜色，先普通后高亮）。 |
| `sendComposing` | `boolean` | `false` | 键盘正在组字时就逐次发送，而不只在提交时发送：手机键盘尚在组字的单词，每个字母一输入就送达程序（同一会话的其他屏幕也能看到）；已发送的字母被改写（自动更正、选用建议）时，发送退格和新文本。此时组字内容不在光标处绘制，由程序回显。用字母组字的输入法（拼音、假名）会先发送这些字母再删除。 |
| `class`、`style` | `string`、`StyleProp<ViewStyle>` | 无 | 终端本身：背景、内边距、边框。 |

## 事件

| 事件 | 参数 | 触发时机 |
|---|---|---|
| `onData` | `{ data }` | 发给程序的文本：用户输入或粘贴的内容（程序要求时使用括号粘贴）、没有文字的按键按程序期望的编码，以及对程序查询的应答。 |
| `onResize` | `{ cols, rows }` | 行列数变化时，首次布局后也会触发。 |
| `onTitleChange` | `{ title }` | 程序设置了标题。 |
| `onBell` | | 程序响铃。 |

## Ref

| 方法 | 说明 |
|---|---|
| `write(data)` | 显示程序的输出。 |
| `write_bytes(data)` | *（Rust）* 直接向模拟器喂入原始输出字节（`&[u8]`），不要求每个分块本身是合法 UTF-8。 |
| `reset()` | 清空屏幕和回滚缓冲区。 |
| `clear_input()` | 像 Enter 一样忘掉隐藏输入框中已输入的内容：供自行向程序发送 Enter 的应用（按键栏）使用，使手机键盘只对接下来输入的内容组字。 |
| `text()` | 所有行的文本，返回 Promise。 |
| `focus()` | 输入框完成布局后获取键盘焦点，手机上会弹出软键盘。只读时忽略此请求。 |

## 颜色

默认情况下，前 16 个 ANSI 颜色使用 VS Code 终端配色，未指定颜色的文字使用主题的 `foreground`，未指定背景色的单元格显示终端自身的背景。可用 `palette` 覆盖这些默认值。其余索引色和 24 位颜色按程序给出的值显示。

## 替换模拟器

内置的模拟器是 NSH 自己用 Rust 基于 `vte` 实现的。Rust 应用要使用其他模拟器（libghostty、`alacritty_terminal` 等），只需基于它实现 `TerminalEmulator`，再给下方的终端提供一个 `TerminalEmulatorFactory`；视图、按键和事件保持不变：

```rust
provide_context(TerminalEmulatorFactory::new(|size, scrollback| {
    Box::new(MyEmulator::new(size, scrollback))
}));
```

如果应用想使用另一个终端的完整视图（包括它自己的渲染器），把它注册为[原生组件](../docs/native-components.md)。
