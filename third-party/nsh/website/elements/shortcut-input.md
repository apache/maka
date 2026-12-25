---
title: ShortcutInput
description: "The ShortcutInput component: records a keyboard shortcut (a settings page's \"press the keys for New Tab\") as the keystroke text keymap takes, with no look of its own."
group: base
demo: el-shortcut-input
---

# ShortcutInput

A shortcut input records a keyboard shortcut: the row of a settings page where the user presses the keys for "New
Tab". Focused (a click, a tap, Tab), the next key pressed with its modifiers becomes its value, written as
[`keymap`](../modules/nsh.md#keymap) writes a keystroke (`ctrl+shift+t`, `cmd+k`, `f11`), so the app passes
it straight to its keymap. It shows the shortcut as menus show it: `⌃⇧T` on macOS and iOS, `Ctrl+Shift+T` elsewhere.
While it has the focus every key is its own: the app's shortcuts and the window's own keys (F11's full screen) do not
run. The look is the app's: a `ShortcutInput` has no colors, sizes or borders of its own.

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

`ShortcutInput` comes from [`nsh/base`](../modules/nsh-base.md), the `nsh-base` crate in Rust. In Rust,
`shortcut_input()` makes one with a setter per prop and a listener method per event (`.on_change(..)`).

## Recording

- **Controlled**: pass `value` and set it in `onChange`. A value the app sets is never reported.
- **Uncontrolled**: pass `defaultValue` (or nothing), and read the shortcut from `onChange`.

While it has the focus:

| The user presses | The shortcut |
|---|---|
| A key with or without modifiers (`Ctrl+Shift+T`, `F11`, `Cmd+K`) | Becomes the value: `onChange` reports `ctrl+shift+t`, `f11`, `cmd+k`. |
| A modifier alone (Shift, Control) | Nothing changes: the recording waits for a key. |
| Backspace or Delete alone | Clears it: `onChange` reports `""`. |
| Escape alone | Ends the recording (the input loses the focus) and keeps the value. |
| Tab or Shift+Tab alone | Moves the focus, as from any control. |

A letter is the one the layout types on the key, as the keymap matches it (Ctrl+A on AZERTY is `ctrl+a`); digits and
punctuation are read from their physical position where the platform reports one, so Shift+1 is `shift+1`, not `!`.
Held keys repeat nothing.

## Props

| Prop | Rust | Type | Default | Description |
|---|---|---|---|---|
| `value` | `.value(..)` | `string` | none | The shortcut, controlled by the app, as `keymap` writes it (`"ctrl+shift+t"`); `""` for none. Without it the input keeps its own. |
| `defaultValue` | `.default_value(..)` | `string` | none | The shortcut at first, while `value` is not set. |
| `placeholder` | `.placeholder(..)` | `string` | none | What it shows while it holds no shortcut. |
| `disabled` | `.disabled(..)` | `boolean` | `false` | No focus and no recording; `disabled:` styles apply, and screen readers say it is dimmed. |
| `accessibilityLabel` | `.accessibility_label(..)` | `string` | none | What screen readers say for it: the command the shortcut runs. |
| `class`, `style` | style methods | `string`, `StyleProp<ViewStyle>` | none | The input and its text; `focus:` while it records, `data-empty:` while it holds no shortcut. |

## Events

| Event | Rust | Payload | When |
|---|---|---|---|
| `onChange` | `.on_change(\|value: &SharedString\| ..)` | `(e: { value: string })` | The user recorded a shortcut, or cleared it (`""`). |
| `onFocus` / `onBlur` | `.on_focus` / `.on_blur` | none | The input took / lost the keyboard focus: it starts / stops recording. |

## Accessibility

- Screen readers find a button named by `accessibilityLabel` (name the command: "New Tab"), with the shortcut it
  shows as its text.
- Tab reaches it as any control; Escape leaves it without changing the shortcut.
- While `disabled` it takes no focus, and screen readers say it is dimmed.

## Platform notes

- Keys the operating system keeps for itself (Command+Tab, Control+Alt+Delete, the Windows key's menus) never reach
  an app and cannot be recorded.
- On phones and tablets it records from a hardware keyboard; it brings up no software keyboard.
