---
title: Terminal
description: "The Terminal component: a program's output drawn with the platform's own text, the keys the user types sent back, on every platform; the emulator replaceable by the app."
group: base
demo: el-terminal
---

# Terminal

A terminal shows the output of a program (a shell, a build, a remote session) and sends what the user types back to
it, as a terminal application does. It interprets the program's escape sequences (colors, cursor moves, erasing,
scroll regions, the alternate screen of full-screen programs, titles, the bell) and draws the lines with the
platform's own text engine, so it runs everywhere NSH does: macOS, Windows, Linux, iOS, Android, the web and the
terminal backend. It keeps a scrollback that scrolls like a list and follows the end while the user is there. An
input method composes at the cursor: what it composes shows there, underlined, and its candidates open under it.
The terminal cursor stays hidden during composition and returns when it ends. `onData` receives the committed
text once composition ends, including any parts confirmed during that composition; cancelling sends no composed text.

The program is the app's. A `Terminal` starts nothing: the app connects it to a source of bytes (a pseudo-terminal
on the desktop, a WebSocket, an SSH channel) with the ref's `write` and the `onData` event, and tells the program the
size in cells that `onResize` reports.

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

`Terminal` comes from [`nsh/base`](../modules/nsh-base.md), the `nsh-base` crate in Rust (feature `term`, on by
default).

## Props

| Prop | Type | Default | Description |
|---|---|---|---|
| `scrollback` | `number` | `1000` | How many lines scrolled off the top are kept. |
| `fontFamily` | `string` | the theme's `font-mono` | The monospaced font. |
| `fontSize` | `number` | `13` | The font size, in points. |
| `lineHeight` | `number` | `18` | The height of a row, in points. |
| `accessibilityLabel` | `string` | none | What screen readers say the terminal is. |
| `cursorClass`, `cursorStyle` | `string`, `StyleProp<ViewStyle>` | none | Override the default cursor: a translucent foreground block when focused, an outline when blurred, hidden when read-only. |
| `cursorBlink` | `boolean` | `true` | Toggle the focused cursor every 530 ms. Input and cursor movement restart the visible phase. The cursor stays steady with reduced motion or after 10 idle seconds on Linux. |
| `readOnly` | `boolean` | `false` | Stop sending user input, release keyboard focus and cancel pending focus. You can still scroll, select and copy text. The emulator still answers program queries. |
| `palette` | `TerminalPalette` | none | Optional `foreground`, `background` and `ansi` (16 CSS colors, normal then bright). |
| `sendComposing` | `boolean` | `false` | Send what a keyboard composes as it changes, not only what it commits: each letter of a word a phone's keyboard is still composing reaches the program at once (another screen on the same session shows it), and a change to letters sent already (autocorrect, a suggestion) sends backspaces and the new text. The composition is then not drawn at the cursor; the program echoes it. An input method that composes characters from letters (pinyin, kana) would send those letters and erase them. |
| `class`, `style` | `string`, `StyleProp<ViewStyle>` | none | The terminal itself: its background, padding, border. |

## Events

| Event | Payload | When |
|---|---|---|
| `onData` | `{ data }` | Text for the program: what the user typed or pasted (bracketed when the program asks), the keys with no text as the program expects them, and answers to the program's queries. |
| `onResize` | `{ cols, rows }` | The size in cells changed, first once laid out. |
| `onTitleChange` | `{ title }` | The program set the title. |
| `onBell` | | The program rang the bell. |

## Ref

| Method | Description |
|---|---|
| `write(data)` | Shows the program's output. |
| `write_bytes(data)` | *(Rust)* Feeds raw output bytes (`&[u8]`) directly to the emulator without requiring valid UTF-8 chunk boundaries. |
| `reset()` | Clears the screen and the scrollback. |
| `clear_input()` | Forgets what was typed into the hidden input, as Enter does: for an app that sends Enter to the program itself (a key bar), so a phone's keyboard composes only what is typed next. |
| `text()` | The text of every line, as a promise. |
| `focus()` | Takes keyboard focus once the input is laid out, showing the software keyboard on phones. Ignored while read-only. |

## Colors

By default the first 16 ANSI colors use VS Code's terminal palette, uncolored text uses the theme's
`foreground`, and cells without a background show the terminal's own. Override these with `palette`.
The other indexed colors and 24-bit colors stay as the program requested.

## Another emulator

The emulator built in is NSH's own, written in Rust on `vte`. A Rust app uses another one (libghostty,
`alacritty_terminal`, ...) by implementing `TerminalEmulator` over it and giving the terminals below a
`TerminalEmulatorFactory`; the view, the keys and the events stay the same:

```rust
provide_context(TerminalEmulatorFactory::new(|size, scrollback| {
    Box::new(MyEmulator::new(size, scrollback))
}));
```

An app that wants another terminal's whole view, its renderer included, registers it as a
[native component](../docs/native-components.md).
