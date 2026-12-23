---
title: 简介
description: Native Shell 是什么：Rust First 的全平台 Native UI 框架，覆盖 iOS、Android、macOS、Windows、Linux 和 Web，每个平台使用系统自己的界面与交互。应用用 TSX 编写，需要时用 Rust 扩展。
order: 10
group: start
---

# 简介

Native Shell（简称 NSH）是一个 Rust First 的全平台原生 UI 框架，覆盖 iOS、Android、macOS、Windows、Linux 与 Web。你用同一套组件、signal 和样式模型编写应用，每个平台都用自己的原生视图、文本系统和交互习惯运行它。

应用默认用 **TSX** 编写，在需要原生算力或系统能力的地方通过 [nshm](./nshm.md) 接入 **Rust**；也可以从头到尾完全用 **Rust** 编写。已发布的应用还能在运行时加载签名 TSX 模块，运行在宿主配置的沙箱中。

> [!IMPORTANT]
> NSH 提供原生视图与平台交互，视觉设计由应用掌控。组件、状态与 API 跨平台共享，颜色、字体、间距和圆角由应用自行定义。详见[目标与设计原则](./goals.md)。

## Native 的含义

每个后端都建立在对应平台的原生视图、文本排版与输入系统之上：

| 平台 | 视图 | 文本 | 文本输入 |
|---|---|---|---|
| iOS | UIKit | CoreText | 系统文本框与文本视图 |
| Android | Android 视图 | `StaticLayout` | `EditText` |
| macOS | AppKit、Core Animation | CoreText | `NSTextField`、`NSTextView` |
| Windows | Direct2D 绘制的 Win32 窗口 | DirectWrite | 无窗口 RichEdit，配合 IMM32 与 TSF 输入法 |
| Linux | GTK 4 | Pango | GTK `Text` 与 `TextView` |
| Web | CSS 样式的 HTML 元素 | 浏览器字体 | 浏览器输入框 |

文本选择、输入法、无障碍和滚动直接来自系统。地图、网页视图、视频播放器等宿主视图也能作为普通节点融入同一视图树（[原生组件](./native-components.md)）。

[`nsh/base`](../modules/nsh-base.md) 中的通用组件会自动适配设备交互习惯：

| 组件 | 桌面端（及桌面浏览器） | 手机与平板 |
|---|---|---|
| `Menu` | 在触发点弹出；子菜单旁侧级联展开 | 底部升起面板；子菜单替换当前列表 |
| `ContextMenu` | 右键在指针处打开 | 长按以底部面板打开 |
| `Tooltip` | 指针悬停时显示 | 由应用主动打开时显示 |
| `Popover` | 点击外部关闭并穿透点击 | 点击外部关闭 |

导航栈、返回手势、对话框与快捷键同样遵循各平台约定（[导航](./navigation.md)）。

## Retained Mode

NSH 跨帧保留原生视图，每次更新只改动真正变化的属性：

- **细粒度 signal**：组件函数只执行一次。修改 [signal](./reactivity.md) 时，只更新读取它的文本、样式或绑定。
- **批量提交**：同一轮修改由 [Taffy](https://github.com/DioxusLabs/taffy) 统一排版，每帧作为一次批量操作发给主线程。
- **原生动画**：时序、弹簧、衰减和滚动联动动画直接运行在平台帧时钟上（[动画](./animation.md)）。

聊天、表单、列表和流式 AI 回复等常见页面在静止时几乎零开销，在 ProMotion 屏幕上稳定保持 120 FPS。实测数据与引擎细节见[性能](./performance.md)与[架构](./architecture.md)。

> [!NOTE]
> 主线程从不等待应用代码。系统同步询问的边界（如 `maxLength`、`popOnBack`、`closeOnSwipe`）直接由已挂载的属性在原生层决定，事件随后再派发给应用。

## 在同一引擎上使用 TSX 与 Rust

所有 NSH 应用都共用单个 `nsh` 命令行与同一套 Rust 引擎（负责响应式图、Taffy 布局、文本测量与渲染）：

| 方式 | 编写语言 | 运行时 | 适用场景 |
|---|---|---|---|
| **TSX 应用** | TypeScript + JSX | QuickJS（Web 端为浏览器 JS）+ Rust 引擎 | 大多数应用、热更新开发、运行时动态下发界面 |
| **TSX + Rust** | TSX + [nshm](./nshm.md) Rust crate | QuickJS + 业务原生 crate + Rust 引擎 | TSX 写界面，计算密集或系统 API 放进 Rust |
| **纯 Rust 应用** | Rust（[用 Rust 开发](./rust.md)） | 仅 Rust 引擎与业务 crate | 核心逻辑复杂、追求端到端原生性能的应用 |

TSX 应用只需单个 `nsh` 二进制即可完成打包、类型检查与 QuickJS 字节码编译。`.nsh/types` 生成的类型声明与 [NSH MCP 服务器](./mcp.md) 为编辑器和编程 Agent 提供准确的类型契约。

## 动态界面与 AI 生成的界面

现有原生应用可以把 NSH 作为普通视图嵌入（iOS 为 `NshAppView`、Android 为 `NshView`、桌面与 GPUI 为 `AppView`、Web 为 `createPlayer`），在发布后动态加载 TSX 模块（[嵌入现有应用](./embedding.md)）。

模块以签名包（`.nshpkg`）下发，运行前校验证书链与吊销列表（[签名包](./signed-packages.md)）。每个模块运行在独立的 QuickJS VM 中，受内存、调用时长与节点数上限约束，仅能访问宿主授予的能力（[沙箱与权限](./sandbox-and-capabilities.md)）。

同一套机制让应用可以安全地直接渲染 AI 生成的原生界面：

<div class="diagram-scroll">
<img class="diagram diagram-light" src="/diagrams/ai-flow-light.svg" alt="从提示词到原生界面：模型编写 TSX 模块；服务端构建、检查并签名；越过信任边界后，应用校验签名包，在带限额与权限控制的沙箱中运行，并以平台原生界面呈现。">
<img class="diagram diagram-dark" src="/diagrams/ai-flow-dark.svg" alt="从提示词到原生界面：模型编写 TSX 模块；服务端构建、检查并签名；越过信任边界后，应用校验签名包，在带限额与权限控制的沙箱中运行，并以平台原生界面呈现。">
</div>

## 运行平台

| 平台 | 系统要求 | 渲染后端 | 嵌入方式 |
|---|---|---|---|
| [iOS](./ios.md) | iOS 15.0+ | UIKit | `NativeShell.xcframework` |
| [Android](./android.md) | Android 8+ | Android 视图 | `nsh.aar` |
| [macOS](./macos.md) | macOS 14+ | AppKit | `AppView` |
| [Windows](./windows.md) | Windows 10 1809+ | Win32、Direct2D | `AppView` |
| [Linux](./linux.md) | GTK 4.14+ | GTK 4 | `AppView` |
| [Web](./web.md) | 现代浏览器 | HTML | `createPlayer`、iframe |
| [TUI](./tui.md) | 终端（macOS、Windows、Linux） | ratatui | `AppView`（ratatui 区域） |
| [GPUI](./gpui.md) | 桌面端 | GPUI | `AppView`（GPUI 与 GPUI Kit 应用） |

<div class="diagram-scroll">
<img class="diagram diagram-light" src="/diagrams/platforms-light.svg" alt="一个模块，多个宿主：同一份产物与 Rust 运行时运行在 iOS、Android、Linux、macOS（AppKit）、Windows（Win32 / Direct2D）、三端桌面 GPUI 以及 HTML 网页上。">
<img class="diagram diagram-dark" src="/diagrams/platforms-dark.svg" alt="一个模块，多个宿主：同一份产物与 Rust 运行时运行在 iOS、Android、Linux、macOS（AppKit）、Windows（Win32 / Direct2D）、三端桌面 GPUI 以及 HTML 网页上。">
</div>

## Native Shell 与 GPUI Shell

[Longbridge](https://longbridge.com) 最初为移动端插件层打造 NSH，灵感源自 [GPUI](https://gpui-kit.com) 上的 [GPUI Shell](https://gpui-kit.com/shell)。采用各平台原生视图保留了系统的文本选择、输入法与无障碍能力，随后演进为覆盖全平台的原生应用框架。

GPUI Shell 专注扩展 GPUI 桌面应用；Native Shell 面向手机、桌面、终端与 Web，并可通过 [GPUI 后端](./gpui.md) 嵌入 GPUI 应用。与其他框架的详细对比见[方案对比](./comparison.md)。

## 下一步

- [安装](./installation.md)与[快速开始](./getting-started.md)：安装 `nsh`，创建第一个计数器应用并体验热更新。
- [JSX 与组件](./jsx-and-components.md)与[响应式](./reactivity.md)：掌握组件与 signal 模型。
- [nshm](./nshm.md)与[用 Rust 开发](./rust.md)：用 Rust crate 扩展 TSX 或开发纯 Rust 应用。
- [平台概览](./platforms.md)与[嵌入现有应用](./embedding.md)：了解各端差异或在现有原生应用中嵌入 NSH。
- [签名包](./signed-packages.md)与[沙箱与权限](./sandbox-and-capabilities.md)：在发布后安全下发模块。
