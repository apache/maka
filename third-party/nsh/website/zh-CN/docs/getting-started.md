---
title: 快速开始
description: 创建第一个 Native Shell 应用，在本地原生运行，体验热更新，并运行无头测试。
order: 30
group: start
demo: guide-getting-started
---

# 快速开始

创建第一个 Native Shell 计数器应用，在本机原生运行、保存即热更新，并用无头测试验证界面。

开始前请先完成[安装](./installation.md)，确保 `nsh` 已加入 `PATH`。

## 创建应用

创建一个 TSX 项目（默认模板）：

```sh
nsh init my-app --template ts
cd my-app
```

需要在 TSX 中加入 Rust crate（`--template mixed`）或编写纯 Rust 应用（`--template rust`），见 [nshm](./nshm.md) 与[用 Rust 开发](./rust.md)。

`nsh init` 会生成精简的工程骨架：

| 文件 | 作用 |
|---|---|
| `App.tsx` | 应用入口，通过 `mount` 挂载根组件 |
| `App.test.tsx` | 由 `nsh test` 执行的无头界面测试 |
| `nsh.json` | 应用名称、Bundle ID、版本与主题配置（[项目结构](./project-structure.md#nshjson)） |
| `.nsh/types/` | 生成的 TypeScript 类型声明，供编辑器补全与检查 |

## 根组件

`App.tsx`（纯 Rust 模板为 `src/lib.rs`）实现了一个响应式计数器：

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

核心工作方式：

- **组件只执行一次**：`App` 创建 `count` [signal](./reactivity.md) 并挂载一次原生视图。
- **Signal 精确更新**：读取 `{count()}`（Rust 中为 `count.get()`）只订阅对应的文本节点；点击按钮只更新该文本，不会重跑 `App`。
- **样式使用 Tailwind 或类型化方法**：主题 token（`bg-background`、`bg-primary`、`text-foreground`）自动跟随浅色与深色模式（[Tailwind](./tailwind.md)）。
- **`<Window>` 声明桌面窗口**：在移动端与 Web 端，NSH 直接将 `App` 渲染为根页面。

> [!IMPORTANT]
> 文本必须放在 `<Text>`（TSX）或 `text(..)`（Rust）中；直接写在 `<View>` 里的裸文本会在构建期报错。

## 运行

在当前桌面系统上原生启动应用：

```sh
nsh run
```

`nsh run` 会启动开发服务器并打开原生窗口（macOS 使用 AppKit、Windows 使用 Win32/Direct2D、Linux 使用 GTK 4），在终端输出日志，并在每次保存时自动热更新。

通过 `--target` 可在其他平台运行同一项目：

| 目标平台 | 命令 | 平台指南 |
|---|---|---|
| macOS / Windows / Linux | `nsh run`（默认当前系统） | [macOS](./macos.md)、[Windows](./windows.md)、[Linux](./linux.md) |
| iOS 模拟器 | `nsh run --target ios` | [iOS](./ios.md) |
| Android 真机或模拟器 | `nsh run --target android` | [Android](./android.md) |
| Web 浏览器 | `nsh run --target web` | [Web](./web.md) |
| 终端（TUI） | `nsh run --target tui` | [TUI](./tui.md) |

## 热更新编辑

保持 `nsh run` 运行，将按钮抽成一个独立组件：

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

// 在 App 中使用：<TapButton onPress={() => count.update((c) => c + 1)} />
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

// 在 App 中使用：.child(tap_button(move || count.update(|value| *value += 1)))
```

保存文件后点几次按钮，再修改 `TapButton` 的按钮颜色（例如将 `bg-blue-600` 改为 `bg-emerald-600`）并保存：TSX 会就地更新 `TapButton`，同时保留 `App` 中的 `count` 状态。构建与运行期错误会同步显示在终端和浮层提示中（[开发服务器与调试](./dev-server-and-debugging.md)）。

## 运行测试

无需启动模拟器或窗口，直接无头运行模板自带的界面测试：

```sh
nsh test
```

加上 `--trace` 可查看挂载操作与每次提交耗时：

```sh
nsh test App.tsx --trace
```

选择器、真机测试与 Rust `Headless` 测试见[测试](./testing-and-trace.md)。

## 下一步

- **核心界面模型**：阅读 [JSX 与组件](./jsx-and-components.md)、[响应式](./reactivity.md)、[样式](./styling.md)与[布局](./layout.md)。
- **接入 Rust**：用 [nshm](./nshm.md) 扩展 TSX 应用，或在[用 Rust 开发](./rust.md)中编写纯 Rust 应用。
- **嵌入现有应用**：通过[嵌入现有应用](./embedding.md)与[沙箱与权限](./sandbox-and-capabilities.md)挂载 `NshAppView`、`NshView` 或 `AppView`。
- **发布独立应用**：使用[打包](./packaging.md)与[商店发布](./publish.md)产出安装包与上架产物。
- **动态下发更新**：通过[签名包](./signed-packages.md)与 [OTA 更新](./ota-updates.md)安全分发 `.nshpkg` 模块。
