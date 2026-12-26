---
title: macOS
description: 在 macOS 上用 AppKit 窗口运行 TSX 和 Rust 编写的 NSH 应用、打包为 .app、用 AppView 嵌入 Mac 应用，以及 macOS 上的差异。
order: 50
group: platforms
---

# macOS

NSH 应用也能作为原生 Mac 应用运行。macOS 后端用 AppKit 视图和 Core Animation 渲染应用，用 CoreText 排版文字；核心、响应式图、
渲染器、Taffy 布局以及原生模块与 iOS、Android 上完全相同，因此同一个应用可以在所有平台上运行。在 macOS 上，
`os()` 为 `Os::MacOs`（TSX 中 `platform.os` 为 `"macos"`），并会应用 TSX 的 `desktop={{…}}` 属性。窗口标题、自定义标题栏、
菜单栏和右键菜单在 Rust 中由 `nsh_core::element::desktop` 提供（[桌面标题栏](./rust.md#桌面标题栏)），在 TSX 中由
[`nsh/desktop`](../modules/nsh-desktop.md) 提供。

macOS 后端的行为是桌面应用：鼠标、触控板和键盘输入，可调整大小的窗口，覆盖窗口的对话框和菜单栏。

## 环境要求

- 运行应用的机器需要 **macOS 14** 及以上，或应用指定的更高版本（见[最低系统版本](./packaging.md#最低系统版本)）。
- Xcode 命令行工具（`xcode-select --install`），用于构建 Rust 应用的 runner、从源码构建 NSH 的 macOS 运行时以及打包应用
  （`codesign`、`sips`）。在 Mac 上用 `cargo xtask dist` 制作的发行版把 TSX 应用的运行时放在 `runtime/macos/` 中。

## 运行应用

Rust 应用在自己的目录里运行：

```sh
nsh run --target macos         # Mac 上的默认目标
```

`nsh` 用你的 crate 构建一个 debug runner，在窗口中打开应用，并在终端显示它的日志（`log::info!` 等）；修改 crate 的 Rust 代码会重新构建
runner 并重启应用。`cargo run` 从 crate 的 `src/main.rs`（由 `nsh init --template rust` 生成）启动同一个根组件：用
`AppSource::Rust` 调用 [`run_app`](#嵌入-mac-应用)。

TSX 应用需写明入口：

```sh
nsh run App.tsx --target macos
```

应用会在一个 AppKit 窗口（默认 1200×800）中打开，和其他目标一样支持热重载、在终端显示日志并提供错误浮层；Cmd+R 重新加载最新构建。
菜单栏和窗口显示应用的名称（nsh.json 的 `"name"`，否则是应用目录的名称）。在源码仓库中，`nsh run` 会先构建开发宿主（`nsh-macos-host`）。停止 `nsh run` 会关闭窗口，关闭窗口也会结束 `nsh run`。
宿主也可以单独运行一个构建好的 bundle：

```sh
nsh build my-app --release -o build
dist/nsh/runtime/macos/nsh-macos-host --bundle build/bundle.nshc --window-size 1200x800   # 源码仓库中：target/debug/nsh-macos-host
```

`--window-size` 是窗口的初始尺寸（TSX 应用）；窗口可以调整大小。`--display <n>`（`nsh run` / `nsh test --target macos --display <n>`）让窗口在第 `n` 个显示器上居中打开：`1` 是主显示器，即带菜单栏的那个。

`nsh test --target macos` 在 macOS 窗口中运行 TSX 应用的测试，有副显示器时窗口开在副显示器上（主屏留给你用；`--display <n>` 可以另选）：测试打开的每个应用都有自己的窗口，尺寸就是测试要求的尺寸，显示器比窗口矮时也一样；步骤用系统的输入在选择器指向的视图上点击、输入和滚动（[测试](./testing-and-trace.md#在真实平台上运行)）。应用在后台运行：窗口照常显示，键盘留在你正在输入的应用里（`--foreground` 让它们成为当前活跃的应用），点击会像在活跃窗口中一样到达应用的视图，隐藏的标题栏下也是如此。

### 为开发宿主签名

`nsh run` 的 macOS 宿主默认是 ad hoc 签名，即 Rust 工具链产出时的样子。macOS 把应用的钥匙串项和它的签名绑定，而 ad hoc
签名每次构建都会变：应用的 Rust 代码重新编译后，再读取之前保存的钥匙串项时，macOS 会先要求输入钥匙串密码。把你的签名身份
（即 [`nsh package --sign`](./packaging.md#macos) 使用的那个）传给 `nsh run`，用它给宿主签名：

```sh
security find-identity -v -p codesigning           # 这台 Mac 上的签名身份
nsh run --sign "Apple Development: Jane Doe (ABCDE12345)"
```

宿主随后以应用的 id 和你的证书签名，这个签名在每次构建之间保持不变，应用在重新编译后仍能访问它的钥匙串项。用同一身份签名的
安装包具有相同的签名要求。`nsh run` 签名的是应用 `.nsh/` 目录里的一份宿主副本，只在宿主重新构建或身份变化时重新签名。
`codesign` 第一次使用该身份的私钥时，macOS 可能会询问是否允许；选择**始终允许**，之后的重新编译就不会再询问。宿主签名时不启用
Hardened Runtime，调试器可以附加到它上面；`nsh package --sign` 会为分发加上 Hardened Runtime 和安全时间戳。

### 性能监视器

`--fps`（Rust 应用在 `run_app` 中用 `AppOptions { fps: true, .. }`，嵌入时用 `AppView::set_fps_monitor(true)`，
以及 `nsh run App.tsx --target macos --fps`、宿主的 `--fps`、打包后 TSX 应用的 `open -a MyApp --args --fps`、环境变量
`NSH_FPS=1`，或应用自己调用 `setFpsEnabled(true)`）会在应用右上角显示一个每秒刷新两次的面板。打包后的 TSX 应用也可以在
`Info.plist` 中把 `NSHPerformanceMonitor` 设为 `true`，这样无论从哪里打开应用都会显示面板。通过 `nsh.json` 的
`macos.infoPlist` 添加这个键（见[打包](./packaging.md#infoplist-键与-entitlements)）。打包应用也可以从 `Info.plist` 的
`LSEnvironment` 取得 `NSH_FPS`。

| 行 | 测量内容 |
|---|---|
| `FPS` | 最近一秒显示的帧数：应用有变化的屏幕刷新次数（空闲的应用读数低，这不代表慢）。`max` 是主线程能跟上的帧率，之后是显示器的刷新率（ProMotion 屏幕为 120 Hz）。 |
| `TICK` | 屏幕刷新实际到达的间隔（均值、p95），以及 `gap`：显示帧之间间隔的 p95。没有迟到时为一次刷新的时长（120 Hz 下 8.3 ms）。 |
| `MAIN` | 每帧的主线程耗时（应用引擎的变更、绘制文本和画布、动画、输入）、它的 95 分位数，以及 `drop`：超过一次刷新时长的帧所占比例。 |
| `JS` / `CORE` | 最近 5 秒的 commit 中，每次 commit：你的代码（事件处理、定时器、列表行）和 NSH 核心（布局、文本、diff）的耗时；每秒 commit 数、每次 commit 的原生视图变更数。 |
| `HOP` | 变更在引擎线程和主线程之间等待的时间；引擎线程的繁忙程度。 |
| `CPU` / `GPU` / `MEM` | 进程：CPU（100% 为一个核心）、它占用的 GPU 比例、内存占用（活动监视器中的数值）。 |

下方的柱状图是最近 120 帧的主线程耗时，与一次刷新的时长（横线）对比：在一半以内为绿色，在其以内为琥珀色，超过为红色。
面板显示时，读数也会每秒记录到日志一次（target `nsh::fps`，格式与 Linux 后端相同，帧阶段为 macOS 的 `tick`、`drain` 和 `canvas`；毫秒，依次为 mean/p50/p95/max），`nsh test --fps -v` 会显示这些日志，`examples/gallery/tools/perf.py` 会读取它们。请测量 release 构建；监视器关闭时没有任何开销。

点一下面板，它会收成一个只显示帧率的小药丸：帧的主线程耗时 95 分位数在一次刷新时长的一半以内为绿色，在其以内为琥珀色，超过为红色（与柱状图的颜色相同）；再点一下展开。VoiceOver 把它读成一个带这个数值的按钮，按下的效果相同。面板只接收落在它上面的点击，应用的其他区域照常收到鼠标，与没有面板时一样。应用用 `setFpsMode` 设置它的显示方式（`"expanded"`、`"collapsed"`，或 `"hidden"`：不显示任何东西，但照常测量并记录日志；Rust：`set_fps_mode(FpsMode::Collapsed)`，嵌入时用 `AppView::set_fps_mode`），立即生效，之后再显示时也照此显示；`NSH_FPS=collapsed` 或 `NSH_FPS=hidden` 让它以这种方式启动。

## 打包

```sh
nsh package --target macos [--run]           # Rust 应用，在它的目录里
nsh package App.tsx --target macos [--run]   # TSX 应用
```

会写出一个应用包：

```text
.nsh/out/<Name>.app/Contents/
  Info.plist
  MacOS/<Name>               可执行文件：Rust 应用是用它的 crate 构建的自有 runner；TSX 应用是 nsh 的发布版运行器
  PlugIns/<Ext>.appex        nsh.json `macos.extensions` 列出的预构建应用扩展（设置了该键时）
  Resources/nsh/bundle.nshc  编译后的 TSX 应用
  Resources/nsh/assets/…     应用导入的资源（也包括 Rust crate 的 `assets!()`）
  Resources/nsh/app.json     窗口标题、应用的外观、激活策略和 nsh.json 中的窗口设置
  Resources/AppIcon.icns     图标（nsh.json 指定了图标时，用 sips 转换）
```

不传 `--sign` 时，`.app` 不签名，也不生成更新压缩包，留给在别处签名的流程（见[未签名的包](./packaging.md#未签名的包)），它仍能在构建它的 Mac 上打开；`--sign -` 用 ad hoc 签名。传入 `--sign <identity>`（例如 `"Developer ID Application: …"`）会开启 Hardened Runtime 和安全时间戳（`codesign --options runtime --timestamp`），由内向外签名嵌套扩展和应用，以便公证和分发；NSH 随后用 `codesign --verify --deep --strict` 校验签名。`--run` 会在打包后打开应用。见[打包：macOS](./packaging.md#macos)。

TSX 应用的可执行文件只包含应用导入的 `nsh/base` 部件。在 Apple 芯片上，`nsh package` 用 nsh 发布版运行器预先编好的目标文件
（`runtime/macos/nsh-macos-app.link/`）重新链接，去掉其余部件。这一步不需要 Rust，也不需要 Xcode：链接器是
`macos-linker` [组件](./installation.md#组件)，第一次打包时下载；系统库按同一目录里的存根链接。链接失败时，应用使用预编译的运行器，
包含所有部件。通用包和 Intel 包（`--arch x86_64`）始终使用预编译的运行器。

应用把它的警告、错误以及 `console.log` 和 `console.info` 日志写入统一日志，以它的 id 为子系统：“控制台”应用会显示它们，
`log stream --predicate 'subsystem == "com.example.notes"'` 也会。从终端启动时（`.nsh/out/<Name>.app/Contents/MacOS/<Name>`），
它还会把日志打印在终端里；标准错误重定向到文件时（`2> app.log`、`open --stderr app.log`）也会写进文件
（[打包应用的日志](./dev-server-and-debugging.md#a-packaged-apps-logs)）。

## 菜单栏应用

菜单栏应用以[托盘图标](../modules/nsh-desktop.md#tray)的形式待在菜单栏里，不进入 Dock 和应用切换器（Cmd+Tab）。
nsh.json 的 `macos.activationPolicy` 让应用成为菜单栏应用：

```json
{
  "macos": { "activationPolicy": "accessory" }
}
```

| `activationPolicy` | 应用 |
|---|---|
| `"regular"`（默认） | 有 Dock 图标，处于活跃状态时有菜单栏，在应用切换器中占一个位置。 |
| `"accessory"` | 菜单栏应用。它的窗口和普通应用的一样显示；应用菜单不显示出来，而在它的某个窗口处于活跃状态时，菜单的快捷键（Cmd+W、Cmd+Q）照常可用。 |

无论 NSH 以哪种方式启动应用，应用从启动起、在它的代码运行之前就是菜单栏应用。`nsh package --target macos` 把 `LSUIElement`
写入包的 `Info.plist`（请设置 `macos.activationPolicy`，而不是在 [`macos.infoPlist`](./packaging.md#infoplist-键与-entitlements)
中设置 `LSUIElement`），并把策略写入运行器读取的 `app.json`。`nsh run --target macos` 用 `--activation-policy accessory`
启动开发宿主，自己启动宿主时也传这个参数；`nsh test --target macos --foreground` 同样如此，而在后台运行的测试（默认）
和以前一样运行。`cargo run` 启动 Rust 应用自己的 `main`，由它在 `run_app` 的选项里设置。这个选项属于 macOS 后端，
所以同时为 Windows 和 Linux 构建的 `main`（`nsh init --template rust` 生成的就是这样）只为 macOS 设置它：

```rust
platform::AppOptions {
    #[cfg(target_os = "macos")]
    activation_policy: platform::ActivationPolicy::Accessory,
    ..Default::default()
}
```

Dock 的功能跟着 Dock 图标走：`Notifications.setBadge` 的标记、`requestAttention()` 的弹跳以及从 Dock 重新打开隐藏的窗口
属于普通应用。菜单栏应用用托盘展示自己的状态（`Tray.set` 的图标和提示），并从托盘打开窗口：

```tsx
import { mount } from "nsh";
import { currentWindow, Tray, Window } from "nsh/desktop";
import icon from "./tray.svg";

function App() {
  // 关闭窗口时隐藏它：应用继续在菜单栏中运行。
  const main = currentWindow();
  main.set({ closeOnPress: false });
  main.on("closePress", () => main.hide());
  Tray.set({ icon, onClick: () => main.focus(), menu: [{ role: "quit" }] });
  return <Inbox />;
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

菜单栏应用常常提供登录时打开：用户打开它时，`Application.setLaunchAtLogin(true)` 把应用包登记为登录项（见
[登录时打开](../modules/nsh-desktop.md#登录时打开)）。

用 `AppView` 嵌入的应用按宿主应用的方式参与系统界面（宿主的 `LSUIElement`，或 `NSApplication.setActivationPolicy`）。

## 嵌入 Mac 应用

`nsh-platform-macos` crate（位于 NSH 仓库中）为 Rust 编写的 Mac 应用提供 `AppView`：一个作为 `NSView` 的 NSH 引擎。每个
`AppView` 相互独立，可以同时运行多个。它运行一个 Rust 根组件，即你的 crate 的根组件：

```rust
use std::rc::Rc;
use nsh_platform_macos::{
    objc2::MainThreadMarker, objc2_app_kit::NSWindow, set_ui_sets, AppOptions, AppView, Root,
};

fn show(window: &NSWindow) -> Rc<AppView> {
    // 在第一个视图之前设置一次：应用导入的 UI 集合（NSH 的和你的 crate 的）。
    set_ui_sets(vec![nsh_base::registry(), my_app::registry()]);
    let mtm = MainThreadMarker::new().expect("main thread");
    let view = AppView::new(mtm, AppOptions::default());
    // 在加载之前注册原生组件
    view.load(Root::of::<my_app::App>().into());
    window.setContentView(Some(&view.view()));
    // 窗口显示视图期间保留它；窗口关闭时调用 `stop`。
    view
}
```

`Root::tokens` 为根组件设置[主题](./rust.md#主题)（`nsh_base::Theme::from_json(json)?.into_tokens()`），`Root::app_id`
设置保存其数据所用的 id。`nsh build` 写出的 TSX bundle 也加载到同一种视图中：

```rust
use nsh_platform_macos::{AppOptions, AppView, AssetBase, Bundle};

let view = AppView::new(mtm, AppOptions {
    asset_base: Some(AssetBase::Directory("app/assets".into())),
    ..AppOptions::default()
});
let code = std::fs::read_to_string("app/bundle.js").expect("bundle");
view.load(Bundle::source(code).into());
```

`AppView::load` 会替换正在运行的内容；`stop` 结束应用。`asset_base` 指定 `asset:/` URI 从哪里解析（`AssetBase::Directory`
或 `AssetBase::Http`）。字节码 bundle（`bundle.nshc`）用 `unsafe { Bundle::bytecode(bytes) }` 加载：字节码是受信任的输入，
只能从你自己应用的文件中加载。如果应用只是一个 NSH 应用，`run_app(source, options)`（`AppSource::Rust(root)` 或 `AppSource::Bundle(bundle)`）会在窗口中打开一个 `AppView`，带有标准菜单
（关于、隐藏、退出、编辑、最小化、缩放、进入全屏、关闭），应用用 `Menu.setApplicationMenu`
（[`nsh/desktop`](../modules/nsh-desktop.md)）加入自己的菜单，这些标准菜单仍会保留在两侧，并运行到窗口关闭为止。

`AppOptions::handoff` 把应用用 [`UrlScheme.setUrl`](../modules/nsh.md#handoff) 设置的地址交给系统，Handoff 可以在用户的其他设备上接着打开它。应用自己 scheme 的地址需要在 Info.plist 的 `NSUserActivityTypes` 中声明 `<bundle id>.url`。应用包声明了这个类型时（`nsh.json` 的 `"handoff": true`），`run_app` 会打开它。

打包后的应用在 macOS 还在启动它时就开始运行代码，所以启动应用的链接（应用声明的 scheme、Web 链接或它打开的文档）可能在应用的代码运行之后、甚至首次渲染之后才到达，和运行中打开的链接一样。请在 [`UrlScheme.on("open")`](../modules/nsh.md#urlscheme)（文件用 [`Application.on("openFiles")`](../modules/nsh-desktop.md#打开文件)）里打开它，而不是在启动时读取 `UrlScheme.url()`。

`AppOptions::notifications` 把进程的[通知](../modules/nsh.md#notifications)交给视图运行的应用：横幅、点击和角标都归它。默认关闭，这时嵌入应用的通知是 `unavailable`，你的应用的通知仍归你；`run_app` 会打开它。

`AppOptions::login_item` 让 `run_app` 运行的应用拥有[登录项](../modules/nsh-desktop.md#登录时打开)：应用包的登录项
（`SMAppService.mainApp`）。默认关闭，且只有 `run_app` 读取它，所以嵌入应用 不会登录时打开；`nsh package`
构建的应用的运行器会打开它。

`AppOptions::cache`（或 `AppView::set_cache`，作用于之后加载的应用）设置应用保存缓存（[下载的图片](./images-and-assets.md#磁盘缓存)）的位置和每种缓存的大小（`CacheOptions`：默认为系统的缓存目录和 256 MiB 图片）。

应用的[锚定浮层](../elements/overlay.md)（菜单、弹出框、`Select` 的列表、工具提示）可以伸出你的窗口边缘，每个浮层显示在窗口上方一个独立的无边框面板里，和系统菜单一样。面板是你的窗口的子窗口，层级和它相同，随它移动。浮层会避开菜单栏和程序坞，除非你的窗口在它们之上：那时浮层也可以伸到它们上面。

`AppView::set_locale(Some(locale))` 和 `AppView::set_font_scale(Some(scale))` 用你的应用的语言和文字大小代替系统的设置（`None` 恢复跟随系统）：`locale()`、`Intl`、`fontScale()` 和文字立即跟随（[设备与环境](./device-and-environment.md#在嵌入它的应用中)）。

`AppView::set_appearance(Appearance::Dark)`（或 `Light`）用你的应用的浅色或深色模式代替系统的设置，立即生效，之后加载的应用也一样；`Appearance::System` 恢复跟随系统。应用自己设置的外观（`nsh.json` 的 `"appearance"`、`setColorScheme`）仍然优先，和它优先于系统设置一样。

开启 `dev` feature 后，`view.connect_dev_server(url)` 从 `nsh dev` 服务器（`ws://host:port/ws`）加载应用，编辑时重新加载，错误显示在视图上（Cmd+R 重新加载最新构建）。先调用 `nsh_platform_macos::dev::init_logging()`，应用的日志才会出现在 `nsh dev` 终端里。

`AppView::set_ui_scale(scale)` 是你的应用对 NSH 应用的界面缩放（默认 1，范围 0.5 到 3）：文字、间距、尺寸、边框和图片一起放大，应用在相应缩小的窗口中布局（[界面缩放](./device-and-environment.md#界面缩放)）。

`AppView::set_theme_overrides(Some(json))` 把你的应用的品牌加在应用的[主题](./tailwind.md#主题-token)之上：格式与 `nsh.json` 的 `"theme"` 相同的主题文件，其中的 token 在浅色和深色模式下都覆盖应用的同名 token，应用的其他 token 保持不变；`bg-primary` 等类名立即更新样式，之后加载的应用一开始就使用它（`None` 恢复应用自己的主题；无法解析的文件返回错误，不做任何改动）。

原生组件通过 `AppView::register_component` 注册，见[原生组件](./native-components.md#在-macos-上注册rust)。
`set_ui_sets(sets)` 设置每个引擎提供的 UI 集合：NSH 的（`nsh_base::registry()`）和你的 crate 的（`my_app::registry()`，
由 `#[native_module]` 生成），这样视图加载的 TSX 也能导入你的 Rust 组件和模块。

默认情况下，关闭窗口或选择退出会停止引擎，并从 `run_app` 返回；调用方可以继续完成清理或重新启动可执行文件。

设置 `AppOptions { keep_alive_on_close: true, ..Default::default() }` 可以在关闭窗口后保留独立应用的会话。
关闭操作会隐藏窗口，从 Dock 重开时会显示同一个窗口和引擎（[菜单栏应用](#菜单栏应用)从托盘显示它）。明确退出或更新重启时，可以从任意线程调用
`nsh_platform_macos::quit_app()`；它会关闭保留的窗口、停止引擎，并从 `run_app` 返回。
应用自己的代码用 `nsh_core::element::desktop::quit()`（TS：`Application.quit()`）以同样的方式退出，而
`current_window().close()`（`nsh_core::element::desktop`）遵循所选的窗口关闭策略。
`nsh_core::element::desktop::restart()`（TS：`Application.restart()`）以同样的方式退出，进程结束后由 `run_app`
以相同的参数重新启动应用：`.app` 包里的应用通过 Launch Services（`open -n`）打开，与用户打开它时相同。

`AppOptions { transparent: true, ..Default::default() }` 为自定义 Rust 宿主的 `run_app` 窗口提供透明的初始默认值，让未绘制的区域显示窗口后面的内容。显式主窗口属性及后续窗口更新优先于这个默认值。标准宿主保持此选项为 `false`，但可以通过窗口配置请求透明；视图的 `behindWindow` 材质本身不会让窗口透明。
嵌入的 `AppView` 不会改动它所在的窗口：需要同样效果时，请把自己的 `NSWindow` 设为 nonopaque，并给它透明的 `backgroundColor`。

## 在 Rust 中显示系统界面

需要显示系统界面（分享菜单、popover、sheet）的 Rust 代码，从发起调用的那个 surface 显示它。在主线程任务（`run_on_main_thread`）里，
`nsh_platform_macos::presenting_view(mtm)` 是没有元素作为锚点时显示它的视图：surface 中用户所在的可见窗口的内容视图，被嵌入时是
surface 自己的视图；surface 不在任何可见窗口里时为 `None`。`native_view(mtm, node)` 是这个 surface 中某个元素的 `NSView`（元素
`ref` 的节点，即模块函数的 `NodeRef` 参数；`ROOT_ID` 是 surface 的根视图），无论它在 surface 的哪个窗口里：属于这个元素的菜单从它弹出。
NSH 的视图是翻转坐标的（flipped）。两者都要在任务运行时取得。它们只用于锚定和显示系统界面：模块绝不修改、重新挂载、改变样式或移除 NSH 拥有的视图。

## 来自其他代码的通知

远程通知以及其他原生代码安排的通知不会触发 `Notifications` 的 `press`，而是交给 Rust 代码用
`nsh_platform_apple::notifications::set_foreign_handler` 设置的处理者，用法与 [iOS](./ios.md#来自其他代码的通知) 相同。处理者决定这些通知在应用位于前台时怎样显示，
并接收它们的点击。被嵌入的应用只有在嵌入方把通知交给它（`AppOptions::notifications`）、且嵌入方没有自己的通知中心 delegate 时才会收到。

## macOS 上的差异

运行环境是桌面环境：安全区和键盘高度为 0，`idiom()` 是桌面（`platform.idiom` 为 `"desktop"`），`os_version()`（`platform.version`）为 macOS 的版本号，
深色模式实时跟随系统外观。见[设备与环境](./device-and-environment.md)。

输入是桌面输入：鼠标、触控板（滚动、轻扫后的惯性滑行、越过边缘时的拉伸和回弹，都和 AppKit 的滚动视图一致；捏合和旋转）和键盘。触控板轻点产生的按下和抬起即使连续到达，也会短暂显示应用的 `active:` 反馈；按压回调仍在抬起时触发。开启减少动态效果时，视觉状态仍立即释放。可缩放的滚动视图用触控板捏合或 Control + 滚轮以指针为中心缩放，缩放后可以双向滚动。可选择的文本通过拖动、双击和三击选择，用 Cmd+C 复制。
Escape、Option+Left、Cmd+[ 和鼠标的后退键会关闭最新的对话框或在栈中返回（焦点在输入框或网页中时，未被页面消费的 Escape 默认只会离开它，但在开启 `closeOnEscape` 的窗口里仍会继续返回或关闭窗口；
网页先收到这些按键，它自己用掉的不会触发返回）；`Dialog` 是覆盖整个窗口的一层，显示应用的弹出层和背景。页面在顶部显示它的 `header`。
点击 `Input` 的任意位置（包括内边距）都会把光标放到最近的位置。
`AlertDialog` 显示 `NSAlert`：它是用户所在窗口上的表单；该窗口不可见时（如托盘应用隐藏的主窗口、应用被隐藏、窗口最小化或不在任何屏幕上），
它单独显示在所有窗口最前面，在得到回答之前接收应用的输入，应用本身照常运行。不超过两个操作的提示框操作排成一行（取消操作在最左边，最后一个普通操作是
Return 的默认操作）；更多操作以及操作表的操作按顺序竖排，取消操作在最后，没有默认操作；Escape 选择取消操作。

被按下的视图切换为 `cursor: "grabbing"` 时（用按下样式，或在自己的按下事件处理里设置），鼠标按住后会立即显示闭合手形，指针静止时也一样，并一直保持到松开鼠标按钮，指针移到别处也一样。
原生拖动手势开始时（在 `onPanStart` 中）把视图切换为 `cursor: "grabbing"`，会一直显示闭合手形，直到松开鼠标按钮，指针移到别处也一样；松开后显示指针下方内容的光标。
JS 响应器接管拖动后，指针下方设置了 `cursor: "grabbing"` 的视图可以在鼠标按钮仍按住时显示握手光标。
拖动结束并移除该视图时，光标会根据指针下方的内容刷新。

### 表格无障碍

VoiceOver 和 UI 自动化工具将 `Table` 和 `Grid` 读取为 `AXTable`，将 `Row` 读取为 `AXRow`，将 `Cell` 和
`ColumnHeader` 读取为 `AXCell`。表格会提供已挂载的行和列、可见的行和单元格，以及表头。
行和单元格的索引按树中的顺序从零开始，包含表头行，每个单元格占一行一列。
表格、列和单元格都关联到相应的列标题。带有 `onPress` 的行保留按压操作和行角色，
无障碍客户端仍可读取标签和文本子元素。

### 键盘

| 按键 | 作用 |
|---|---|
| Return | 在 `Input` 中按 `submitBehavior` 的设定：提交（`onSubmit`）、提交并离开输入框，或换行（多行输入框） |
| Shift+Return、Option+Return、Ctrl+Return | 在 Return 用于提交的多行输入框中换行 |
| Tab、Shift+Tab（加 Ctrl 亦可） | 按屏幕顺序切换到下一个 / 上一个输入框或可按压视图，限于最新的对话框内；Option+Tab 在多行输入框中输入制表符 |
| Escape | 先取消正在进行的输入法组合；否则在聚焦输入框中，若输入框在对话框内则关闭该对话框，若窗口开启 `closeOnEscape` 则直接返回或关闭窗口，其余情况仅离开输入框；无聚焦输入框时清除文本选区，再关闭最新的对话框或返回 |
| Option+Left、Cmd+[、鼠标后退键 | 返回（输入框有焦点时不会：此时 Option+Left 移动光标） |
| Option / Cmd + 方向键（可加 Shift）；Option+Delete、Cmd+Delete；Ctrl+A / E / K | 在输入框中按词和按行移动、选择和删除，与所有 Mac 应用一致 |
| Cmd+Z、Shift+Cmd+Z、Cmd+X / C / V / A | 撤销、重做、剪切、复制、粘贴、全选（`masked` 输入框拒绝剪切和复制）；Cmd+A / Cmd+C 选择并复制 可选择的文本 |
| Shift + 方向键（可加 Option 或 Cmd）；Shift+Home / End | 扩展最后按下的可选择视图的选区：按字符或按行，按词或按段落（Option），到行或视图的开头 / 结尾（Cmd、Home / End）；外围的滚动视图随之滚动 |
| 方向键；Page Up / Down、Space、Shift+Space、Option+Up / Down；Home / End、Cmd+Up / Down | 滚动有焦点的视图所在或鼠标下方的滚动视图：一行、一页、到开头 / 结尾（输入框有焦点时不滚动） |
| Cmd+W、Cmd+M、Ctrl+Cmd+F、Cmd+H、Option+Cmd+H、Cmd+Q | 关闭、最小化、全屏、隐藏、隐藏其他、退出（`nsh package` 和 `nsh run` 应用的菜单） |
| Cmd+R | 重新加载最新的构建（`nsh run`） |

应用自己的快捷键（[`keymap`](../modules/nsh.md#keymap)）先于以上按键处理，但聚焦的可按压视图优先接收其激活键；退出、隐藏、最小化和全屏不能被绑定。

输入法正在组字时，按键先交给输入控件，包括 `when: "always"` 在内的应用快捷键暂时让路。
实现 `NSTextInputClient` 的自定义原生输入控件也遵循这一规则；组字结束后，快捷键恢复正常。

快捷键在任何键盘布局下都可用（在西里尔或希腊字母布局下，Cmd+C 是美式布局中输入 C 的那个键）。确认输入法组字（中文、日文等）的
Return 不会提交。`onKeyPress` 报告的内容与 React Native 一致：输入的文本、`"Enter"`、`"Backspace"` 以及 `"Escape"`；该回调仅用于通知，不会阻止 `closeOnEscape` 关闭窗口（如需先拦截 Escape，请使用 [`keymap`](../modules/nsh.md#keymap)）。

不支持或有所不同：

- **`brightness()`** 大于 1，或视图背景并非完全不透明时小于 1，由 Core Animation 像 CSS 一样按颜色相乘绘制；截图回退、
  着色器输入图片和页面转场中看不到这种效果。
- **`mixBlendMode`** 和**背景材质**由 Core Animation 绘制：
  `mixBlendMode` 是视图图层的合成滤镜，`macos={{ backdrop: { material, blending, state } }}` 是视图下方的
  `NSVisualEffectView`（任意 AppKit 材质和状态，无论是否设置了 `backdropFilter`），`glassTintColor` 是 macOS 26 上
  `glassEffect` 的着色，`glassEffect: "regular interactive"` 在 macOS 27 及更高版本上启用互动 Liquid Glass（`NSGlassEffectView.effectIsInteractive`，并按玻璃形状裁剪内容）；macOS 26 之前由模糊代替玻璃。测试代理的合成器截图可以显示这些效果，进程内截图回退则不能。
  窗口属性或自定义宿主的 `AppOptions::transparent` 可以请求透明窗口；视图的 `behindWindow` 材质只有在窗口透明时才能显示桌面，本身不会改变窗口透明度。
- **输入框**：内容类型与自动填充、键盘类型、自动大写；输入辅助视图从不显示（没有软键盘），`keyboardShouldPersistTaps` 被忽略。
- **`WebView` 的 `scrollable={false}`** 让鼠标滚轮和触控板不再滚动页面，而是像 iOS 上一样滚动它外面的应用滚动视图。
  页面仍可用键盘（空格、方向键）和它自己的脚本滚动，触控板在页面之间的轻扫（`allowsBackForwardNavigationGestures`）也会停用。
- **状态栏**和**触感反馈**（桌面上没有对应物）。

带有 `onPress` 的已启用普通视图与输入框一起参与 Tab/Shift+Tab 焦点导航，范围限制在最上层对话框中。
聚焦的可按压视图会在 Return、数字键盘 Enter 或 Space 按下时触发一次按压事件；长按重复和按键抬起不会再次触发。
这些激活键优先交给聚焦的控件，带修饰键的快捷键沿用原有优先级。`focus:` 样式和无障碍焦点会同步键盘焦点。

## 另见

- [签名、公证与分发](./packaging.md#sign-notarize-and-distribute)
- [CLI](./cli.md)：`nsh run --target macos`、`nsh package --target macos`
- [打包](./packaging.md)
- [平台特定代码](./platform-specific.md)
