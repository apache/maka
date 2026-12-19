---
title: Getting started
description: Create your first Native Shell app, run it natively, edit it with hot reload, and verify it with headless tests.
order: 30
group: start
demo: guide-getting-started
---

# Getting started

Create a Native Shell counter app, run it natively on your machine, edit it with live hot updates, and run its headless test.

Complete [Installation](./installation.md) first so `nsh` is on your `PATH`.

## Create an app

Create a TSX project (the default template):

```sh
nsh init my-app --template ts
cd my-app
```

Want to add Rust crates to a TSX app (`--template mixed`) or write a pure Rust app (`--template rust`)? See [nshm](./nshm.md) and [Building with Rust](./rust.md).

`nsh init` creates a minimal project:

| File | Purpose |
|---|---|
| `App.tsx` | Entry component rendered by `mount` |
| `App.test.tsx` | Headless test run by `nsh test` |
| `nsh.json` | App name, bundle id, version and theme ([Project structure](./project-structure.md#nshjson)) |
| `.nsh/types/` | Generated TypeScript declarations for your editor |

## The root component

`App.tsx` (and `src/lib.rs` in `--template rust`) builds a reactive counter:

```tsx tabs
// App.tsx
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const count = signal(0);
  return (
    <View class="flex-1 items-center justify-center gap-4 bg-background pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)]">
      <Text class="text-3xl font-semibold text-foreground">{count()}</Text>
      <View
        onPress={() => count.update((c) => c + 1)}
        role="button"
        class="rounded-(--radius) bg-primary px-5 py-3 active:bg-primary/90"
      >
        <Text class="text-lg text-primary-foreground">Tap</Text>
      </View>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
```

```rust tabs
// src/lib.rs
use nsh_base::theme;
use nsh_core::{element::desktop::window as app_window, prelude::*};

#[native_module("my-app/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

#[component]
pub fn App() -> impl IntoElement {
    let count = signal(0_u32);
    app_window().id("main").content(move || {
        view()
            .flex_1()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .p_safe_area()
            .items_center()
            .justify_center()
            .gap_4()
            .child(text(move || format!("Count: {}", count.get())).text_size(px(28.0)))
            .child(
                view()
                    .px_5()
                    .py_3()
                    .rounded(px(10.0))
                    .bg(move || theme().primary)
                    .active(|s| s.opacity(0.6))
                    .on_press(move || count.update(|value| *value += 1))
                    .child(
                        text("Tap")
                            .text_size(px(17.0))
                            .text_color(move || theme().primary_foreground),
                    ),
            )
    })
}
```

How it works:

- **Components run once.** `App` creates the `count` [signal](./reactivity.md) and mounts native views once.
- **Signals update surgically.** Reading `{count()}` (or `count.get()` in Rust) subscribes only that text node. Tapping the button updates the text without re-running `App`.
- **Styles use Tailwind or typed builders.** Theme tokens (`bg-background`, `bg-primary`, `text-foreground`) automatically follow light and dark mode ([Tailwind](./tailwind.md)).
- **`<Window>` declares desktop windows.** On mobile and web, NSH renders `App` as the root screen.

> [!IMPORTANT]
> Render text inside `<Text>` (TSX) or `text(..)` (Rust). Raw text placed directly inside a `<View>` is rejected at build time.

## Run it

Start the app natively on your current desktop OS:

```sh
nsh run
```

`nsh run` starts the dev server, opens a native window (AppKit on macOS, Win32/Direct2D on Windows, GTK 4 on Linux), prints app logs in your terminal, and applies hot updates on every save.

Pass `--target` to run the same project elsewhere:

| Target | Command | Guide |
|---|---|---|
| macOS / Windows / Linux | `nsh run` (host OS default) | [macOS](./macos.md), [Windows](./windows.md), [Linux](./linux.md) |
| iOS simulator | `nsh run --target ios` | [iOS](./ios.md) |
| Android device or emulator | `nsh run --target android` | [Android](./android.md) |
| Web browser | `nsh run --target web` | [Web](./web.md) |
| Terminal (TUI) | `nsh run --target tui` | [TUI](./tui.md) |

## Edit with hot reload

Keep `nsh run` running and extract the button into its own component:

```tsx tabs
function TapButton(props: { onPress: () => void }) {
  return (
    <View
      onPress={props.onPress}
      role="button"
      class="rounded-(--radius) bg-blue-600 px-5 py-3 active:bg-blue-700"
    >
      <Text class="text-lg text-white">Tap</Text>
    </View>
  );
}

// Inside App: <TapButton onPress={() => count.update((c) => c + 1)} />
```

```rust tabs
fn tap_button(on_press: impl Fn() + 'static) -> impl IntoElement {
    view()
        .px_5()
        .py_3()
        .rounded(px(10.0))
        .bg(rgb(0x2563eb))
        .active(|s| s.opacity(0.6))
        .on_press(on_press)
        .child(text("Tap").text_size(px(17.0)).text_color(white()))
}

// Inside App: .child(tap_button(move || count.update(|value| *value += 1)))
```

Save the file. Tap the button a few times, then change the button color inside `TapButton` (for example `bg-blue-600` to `bg-emerald-600`) and save again: in TSX, `TapButton` updates in place while `count` in `App` keeps its value. Build and runtime errors appear both in the terminal and as a dismissible overlay ([Dev server and debugging](./dev-server-and-debugging.md)).

## Run tests

Run the template's headless UI test without launching a simulator or window:

```sh
nsh test
```

Inspect mount operations and per-commit timings with `--trace`:

```sh
nsh test App.tsx --trace
```

See [Testing](./testing-and-trace.md) for selectors, real-device targets, and Rust `Headless` tests.

## Next steps

- **Core UI model:** read [JSX and components](./jsx-and-components.md), [Reactivity](./reactivity.md), [Styling](./styling.md) and [Layout](./layout.md).
- **Add Rust:** extend a TSX app with [nshm](./nshm.md), or build a pure Rust app in [Building with Rust](./rust.md).
- **Embed in an existing app:** mount `NshAppView`, `NshView` or `AppView` with [Embedding](./embedding.md) and [Sandbox and capabilities](./sandbox-and-capabilities.md).
- **Ship standalone apps:** build installers and store bundles with [Packaging](./packaging.md) and [Publishing](./publish.md).
- **Ship dynamic updates:** deliver verified `.nshpkg` modules with [Signed packages](./signed-packages.md) and [OTA updates](./ota-updates.md).
