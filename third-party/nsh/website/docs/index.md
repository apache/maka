---
title: Introduction
description: "What Native Shell is: a Rust-first native UI framework for iOS, Android, macOS, Windows, Linux and the web, with each platform's own UI and interaction. Apps are written in TSX and extended with Rust where they need it."
order: 10
group: start
---

# Introduction

Native Shell (NSH) is a Rust-first native UI framework for iOS, Android, macOS, Windows, Linux and the web. You build your app once with one component, signal and style model, and each platform renders it with its own views, text system and interaction conventions.

Write apps in **TSX** and add **Rust** through [nshm](./nshm.md) where you need native compute or system access, or write the entire app in **Rust**. Shipped apps can also load signed TSX modules at run time inside a host-configured sandbox.

> [!IMPORTANT]
> NSH provides native views and interaction while your app owns its visual design. Components, state and APIs stay shared across platforms; colors, typography, spacing and shapes come from your app. See [Goals and design principles](./goals.md).

## What native means

Each backend uses the platform's own views, text shaping and text input:

| Platform | Views | Text | Text input |
|---|---|---|---|
| iOS | UIKit | CoreText | System text fields and text views |
| Android | Android views | `StaticLayout` | `EditText` |
| macOS | AppKit, Core Animation | CoreText | `NSTextField`, `NSTextView` |
| Windows | Win32 with Direct2D | DirectWrite | Windowless RichEdit with IMM32 and TSF |
| Linux | GTK 4 | Pango | GTK `Text` and `TextView` |
| Web | HTML elements styled with CSS | Browser fonts | Browser inputs |

Text selection, input methods, accessibility and scrolling come directly from the OS. Host views such as maps, web views or video players mount as regular views in the same hierarchy ([Native components](./native-components.md)).

Shared components in [`nsh/base`](../modules/nsh-base.md) also adapt their interaction to each device:

| Component | Desktops (and desktop browsers) | Phones and tablets |
|---|---|---|
| `Menu` | Popup at the trigger; cascading submenus | Bottom sheet; submenus replace current items |
| `ContextMenu` | Right click opens at the pointer | Long press opens as a bottom sheet |
| `Tooltip` | Shown on pointer hover | Shown when opened by the app |
| `Popover` | Outside press closes and passes through | Outside press closes |

Navigation stacks, back gestures, dialogs and keyboard shortcuts follow the same platform rules ([Navigation](./navigation.md)).

## Retained views

NSH keeps native platform views across updates and mutates only what changed:

- **Fine-grained signals.** Components run once. Changing a [signal](./reactivity.md) updates only the text, style or binding that reads it.
- **Batched updates.** Changes from one turn are laid out together by [Taffy](https://github.com/DioxusLabs/taffy) and sent to the main thread as one batch per frame.
- **Native animations.** Timing, spring, decay and scroll-linked animations run on the platform's frame clock ([Animation](./animation.md)).

Everyday screens such as chats, forms, lists and streaming AI replies stay near idle at rest and hold 120 FPS on ProMotion displays. See [Performance](./performance.md) and [Architecture](./architecture.md) for measurements and engine details.

> [!NOTE]
> The main thread never waits on app code. Synchronous system decisions (such as `maxLength`, `popOnBack` or `closeOnSwipe`) are answered natively from mounted props, and events follow afterwards.

## TSX and Rust on one engine

Every NSH app uses the single `nsh` CLI and the same Rust engine for reactivity, Taffy layout, text measurement and rendering:

| Mode | Written in | Runtime | Best fit |
|---|---|---|---|
| **TSX app** | TypeScript + JSX | QuickJS (browser JS on web) + Rust engine | Most apps, fast hot reload, dynamically delivered UI |
| **TSX + Rust** | TSX + Rust crates via [nshm](./nshm.md) | QuickJS + your native crates + Rust engine | TSX UI with heavy compute, parsing or OS APIs in Rust |
| **Rust app** | Rust ([Building with Rust](./rust.md)) | Rust engine + your crate only | Demanding core logic with native speed end to end |

TSX apps need only the `nsh` binary, which bundles, type-checks and compiles JSX to QuickJS bytecode. Generated TypeScript declarations in `.nsh/types` and the [NSH MCP server](./mcp.md) give both editors and coding agents a typed contract.

## Dynamic UI and AI-generated UI

Existing native apps can embed NSH as a regular view (`NshAppView` on iOS, `NshView` on Android, `AppView` on desktop and GPUI, or `createPlayer` on the web) to load TSX modules after release ([Embedding](./embedding.md)).

Modules ship as signed packages (`.nshpkg`) verified against trusted keys and revocation lists ([Signed packages](./signed-packages.md)). Each module runs in its own QuickJS VM with memory, call-time and node limits, reaching only the capabilities the host grants ([Sandbox and capabilities](./sandbox-and-capabilities.md)).

The same pipeline lets an app render AI-generated UI safely:

<div class="diagram-scroll">
<img class="diagram diagram-light" src="/diagrams/ai-flow-light.svg" alt="From a prompt to native UI: a model writes a TSX module; your server builds, checks and signs it; across the trust boundary, the app verifies the package, runs it in a sandbox with the limits and capabilities it set, and shows it with the platform's own UI.">
<img class="diagram diagram-dark" src="/diagrams/ai-flow-dark.svg" alt="From a prompt to native UI: a model writes a TSX module; your server builds, checks and signs it; across the trust boundary, the app verifies the package, runs it in a sandbox with the limits and capabilities it set, and shows it with the platform's own UI.">
</div>

## Where it runs

| Platform | Requires | Backend | Embedded with |
|---|---|---|---|
| [iOS](./ios.md) | iOS 15.0+ | UIKit | `NativeShell.xcframework` |
| [Android](./android.md) | Android 8+ | Android views | `nsh.aar` |
| [macOS](./macos.md) | macOS 14+ | AppKit | `AppView` |
| [Windows](./windows.md) | Windows 10 1809+ | Win32, Direct2D | `AppView` |
| [Linux](./linux.md) | GTK 4.14+ | GTK 4 | `AppView` |
| [Web](./web.md) | Modern browsers | HTML | `createPlayer`, iframe |
| [TUI](./tui.md) | Terminals (macOS, Windows, Linux) | ratatui | `AppView` (ratatui area) |
| [GPUI](./gpui.md) | Desktops | GPUI | `AppView` (GPUI and GPUI Kit apps) |

<div class="diagram-scroll">
<img class="diagram diagram-light" src="/diagrams/platforms-light.svg" alt="One module, many hosts: the same bundle and Rust runtime on iOS, Android, Linux, macOS with AppKit and Windows with Win32 / Direct2D, GPUI on all three desktops, and web pages drawn with HTML.">
<img class="diagram diagram-dark" src="/diagrams/platforms-dark.svg" alt="One module, many hosts: the same bundle and Rust runtime on iOS, Android, Linux, macOS with AppKit and Windows with Win32 / Direct2D, GPUI on all three desktops, and web pages drawn with HTML.">
</div>

## Native Shell and GPUI Shell

[Longbridge](https://longbridge.com) built NSH starting from the mobile plugin need behind [GPUI Shell](https://gpui-kit.com/shell) on [GPUI](https://gpui-kit.com). Rendering with each platform's native UI kept OS text selection, input methods and accessibility intact on phones, and grew into a full cross-platform framework.

GPUI Shell extends GPUI desktop apps, while Native Shell targets phones, desktops, terminals and the web — and embeds inside GPUI apps through its [GPUI backend](./gpui.md). See [Comparing approaches](./comparison.md) for how NSH compares with React Native, Flutter, Electron, Tauri, Qt, GPUI and Slint.

## Next steps

- [Installation](./installation.md) and [Getting started](./getting-started.md): install `nsh`, build your first counter app and run it with hot reload.
- [JSX and components](./jsx-and-components.md) and [Reactivity](./reactivity.md): learn the component and signal model.
- [nshm](./nshm.md) and [Building with Rust](./rust.md): extend TSX with Rust crates or write full Rust apps.
- [Platforms](./platforms.md) and [Embedding](./embedding.md): target each OS or embed NSH views inside an existing app.
- [Signed packages](./signed-packages.md) and [Sandbox and capabilities](./sandbox-and-capabilities.md): deliver modules safely after release.
