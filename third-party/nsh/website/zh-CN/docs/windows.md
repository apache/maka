---
title: Windows
description: 在 Windows 上用 Direct2D 绘制的 Win32 窗口运行 TSX 和 Rust 编写的 NSH 应用、打包应用、用 AppView 嵌入 Win32 应用，以及 Windows 上的差异。
order: 60
group: platforms
---

# Windows

NSH 应用也能在 Windows 上运行。Windows 后端在 Win32 窗口中用 Direct2D 绘制应用，用 DirectWrite 排版文字；核心、响应式图、
渲染器、Taffy 布局以及原生模块与 iOS、Android 上完全相同，因此同一个应用可以在所有平台上运行。在 Windows 上，
`os()` 为 `Os::Windows`（TSX 中 `platform.os` 为 `"windows"`），并会应用 TSX 的 `desktop={{…}}` 属性。窗口标题、自定义标题栏、
菜单栏和右键菜单在 Rust 中由 `nsh_core::element::desktop` 提供（[桌面标题栏](./rust.md#桌面标题栏)），在 TSX 中由
[`nsh/desktop`](../modules/nsh-desktop.md) 提供。

## 环境要求

- **Windows 10 1809** 及以上，或 Windows 11。
- Web 视图需要 **WebView2 Runtime**。Windows 11 自带，Windows 10 上随 Microsoft Edge 安装；没有它时 `WebView` 显示一个占位视图。
- 应用要播放的视频格式对应的 **Media Foundation 解码器**（视频通过 Windows 自带的媒体栈播放）。
- 构建 Rust 应用的 runner 需要带 C++ 工作负载的 Visual Studio Build Tools 和 Windows SDK。构建 NSH 的 Windows 运行时
  （从源码构建，或在 Windows 上运行 `cargo xtask dist`）还需要 LLVM（用于生成 QuickJS 的绑定）。

## 运行应用

在 Windows 上，`nsh run` 会在一个窗口中打开应用。Rust 应用在自己的目录里运行：

```sh
nsh run                        # 在 Windows 上默认就是 --target windows
```

`nsh` 用你的 crate 构建一个 debug runner 并打开应用，在终端显示它的日志（`log::info!` 等）；修改 crate 的 Rust 代码会重新构建
runner 并重启应用。`cargo run` 从 crate 的 `src/main.rs`（由 `nsh init --template rust` 生成）启动同一个根组件：用
`AppSource::Rust` 调用 [`run_app`](#嵌入-win32-应用)。如果不通过 `nsh package`，而是自行构建并分发该可执行文件，见[使用自己的 Rust 可执行文件](#使用自己的-rust-可执行文件)。

TSX 应用需写明入口，默认在 1200×800 的窗口中打开，和其他目标一样支持热重载、在终端显示日志并提供错误浮层：

```sh
nsh run App.tsx
```

在源码仓库中，`nsh run` 会先构建开发宿主（`nsh-windows-host.exe`）；在 Windows 上制作的发行版把它放在 `runtime\windows\` 中。
Ctrl-C 会关闭窗口，关闭窗口也会结束 `nsh run`；无论 `nsh` 以何种方式结束，宿主都不会比它活得更久。宿主也可以单独运行一个构建好的 bundle：

```sh
nsh build my-app --release -o build
dist\nsh\runtime\windows\nsh-windows-host --bundle build\bundle.nshc --window-size 390x844   # 源码仓库中：target\debug\nsh-windows-host
```

`--window-size` 是窗口的尺寸，单位为点（`<宽>x<高>`；TSX 应用）。

### 性能监视器

`--fps`（`nsh run App.tsx --target windows --fps`、`nsh test --target windows --fps`、宿主的 `--fps`、Rust 应用在
`run_app` 中用 `AppOptions { fps: true, .. }`、环境变量 `NSH_FPS=1`，或应用自己调用 `setFpsEnabled(true)`）每秒输出一行性能监视器读数（target `nsh::fps`）：显示的帧数与显示器刷新率、
主线程每帧的耗时及其各阶段（`tick`、`drain`、`paint`、`present`、`canvas`）、引擎的 commit、CPU 和内存，以及每帧重绘了窗口的多少（`drawn`：每帧重绘像素占窗口的平均比例；`whole`：整窗重绘的帧数），格式与其他桌面平台一致
（毫秒，依次为 mean/p50/p95/max）。`nsh test --fps -v` 会显示这些读数，`examples/gallery/tools/perf.py` 会读取它们
（[性能报告](./performance-report.md#windowswin32direct2d)）。请测量 release 构建；监视器关闭时没有任何开销。

## 打包

```sh
nsh package --target windows [--run]           # Rust 应用，在它的目录里
nsh package App.tsx --target windows [--run]   # TSX 应用
```

会写出一个目录、同样内容的压缩包，以及安装程序：

文件和目录名使用应用名去掉 Windows 文件名禁止字符后的形式，末尾的点和空格也会去掉，`NUL` 这类设备名会加上 `_` 前缀；显示元数据仍使用原始名称。

```text
.nsh\out\<Name>\
  <Name>.exe             可执行文件，带应用图标：Rust 应用是用它的 crate 构建的自有 runner；TSX 应用是 nsh 的发布版运行器
  nsh\bundle.nshc         编译后的 TSX 应用
  nsh\assets\…           应用导入的资源（也包括 Rust crate 的 `assets!()`）
  nsh\app.json           窗口标题、应用 id、版本、外观和 nsh.json 中的窗口设置
.nsh\out\<Name>.zip
.nsh\out\<Name>.iss        安装程序的 Inno Setup 脚本
.nsh\out\<Name>-setup.exe  安装程序，装有 Inno Setup 6 时生成
```

可执行文件会在自身旁边找到 `nsh\`；把整个目录复制到（或把 `.zip` 解压到）应用要放的位置即可，也可以分发安装程序。`nsh package` 还会写出
`.nsh\out\<Name>.iss`，一个 [Inno Setup](https://jrsoftware.org/isinfo.php) 脚本；装有 Inno Setup 6 时（`winget install
JRSoftware.InnoSetup`）会把它编译成 `.nsh\out\<Name>-setup.exe`。安装程序不需要管理员权限：它为当前用户安装到
`%LOCALAPPDATA%\Programs\<Name>`，添加开始菜单快捷方式（带应用 id，任务栏和通知都用它），并在“已安装的应用”中添加可卸载它的条目。
它的 AppId 就是应用 id，所以新版本的安装程序会先关闭应用，再原地升级已安装的版本；升级和卸载都会保留应用的数据，只有 `nsh.json` `windows.removeOnUninstall` 列出的除外：它们是应用数据目录
（`%APPDATA%\<id>`，或 `"dataDir"`）里的路径，卸载程序会删掉，比如应用解压或缓存在那里的文件
（`"windows": { "removeOnUninstall": ["engine"] }`）。卸载程序会删除
应用的[登录项](../modules/nsh-desktop.md#登录时打开)，前提是它启动的正是被卸载的这个副本。卸载程序还会删除应用的通知注册（AppUserModelID，以及点通知时启动应用的类），设置里不再列出应用，点旧通知也不会去启动已删除的
可执行文件。用其他安装器（Velopack、MSIX 工具或自己的安装器）时，在卸载步骤里用 `--nsh-unregister` 运行应用：它会删除同样的注册，然后退出，不打开窗口。`nsh.json`
中的图标会直接嵌入可执行文件（资源管理器和任务栏都会显示它），不需要额外的工具；在其他系统上打包则保留默认图标。应用 id
用于在任务栏中归组应用的窗口。`--run` 会在打包后启动应用。可执行文件没有签名：要分发，请用你自己的证书签名（`signtool`）。

TSX 应用的可执行文件只包含应用导入的 `nsh/base` 部件。在 x86_64 上，`nsh package` 用 nsh 发布版运行器预先编好的目标文件
（`runtime\windows\nsh-windows-app.link\`）重新链接，去掉其余部件。这一步不需要 Rust，也不需要 Visual Studio：链接器是
`windows-linker` [组件](./installation.md#组件)，第一次打包时下载。链接失败时，应用使用预编译的运行器，包含所有部件。

## 使用自己的 Rust 可执行文件

需要自定义命令行参数、窗口打开前的初始化，或使用自己的安装器时，Rust 应用可以直接构建并分发自己的 Windows 可执行文件。程序从
`src/main.rs` 启动并调用 `nsh_platform_windows::run_app`，而不走 `nsh package`。`nsh init --template rust`
生成的模板已包含 `#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]`，运行时不会弹出控制台窗口。

`nsh-platform-windows` 本身是库 crate，不会往你的可执行文件里写入 Windows 资源。自行分发可执行文件时，需要留意三件事：

- **应用清单与资源。** 在 Windows 上打包时，`nsh package` 会往可执行文件中嵌入版本信息（`RT_VERSION`，id `1`）、
  图标组（`RT_GROUP_ICON`，id `1`）和应用清单（`RT_MANIFEST`，id `1`）。`nsh-platform-windows` 的窗口类会加载 id `1`
  作为窗口图标。未嵌入图标资源时，可在 `AppOptions::icon` 中传入 `.ico` 文件路径用于窗口和通知图标，但文件资源管理器仍会显示默认可执行文件图标。
  应用清单用于启用 Common Controls 6.0（让系统对话框使用视觉样式）并声明 `PerMonitorV2` DPI 感知。即使没有清单，`run_app`
  在创建窗口前仍会调用 `SetProcessDpiAwarenessContext` 并传入 `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` 兜底，
  但系统对话框会回退到旧样式，且 `run_app` 之前的代码不具备每显示器 DPI 感知。在 `build.rs` 中将编译好的 `.res` 文件通过
  `cargo:rustc-link-arg-bins` 链接进可执行文件，即可嵌入清单、图标和版本信息。`link.exe` 和 `lld-link` 都直接支持 `.res`
  文件，无需 `mt.exe`。`nsh package` 嵌入的清单内容如下：

  ```xml
  <?xml version="1.0" encoding="UTF-8" standalone="yes"?>
  <assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
    <dependency>
      <dependentAssembly>
        <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
      </dependentAssembly>
    </dependency>
    <application xmlns="urn:schemas-microsoft-com:asm.v3">
      <windowsSettings>
        <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      </windowsSettings>
    </application>
  </assembly>
  ```

- **进程退出与清理。** UI 线程启动后，`nsh_platform_windows::run_app` 会在保持该线程驻留的同时直接调用
  `std::process::exit` 结束进程。这样做是为了避免显卡驱动在线程退出时于 Windows loader lock 下释放线程局部图形资源而死锁。
  因此，程序运行起来后，`run_app` 在 Windows 上不会返回，`main` 中位于其后的代码和栈上的 `Drop` 守卫都不会执行。在 macOS
  和 Linux 上，`run_app` 通常会返回，方便 `main` 完成收尾。请把退出时的清理逻辑放进
  `nsh_core::element::desktop::on_app_quit`，引擎在停止前会统一等待所有 `on_app_quit` future，最多等待
  `QUIT_TIMEOUT`（200 毫秒）。如果退出前需要弹窗确认或执行耗时更长的工作，请监听 `on_quit_request`，完成后再调用 `quit()`
  （见[退出](../modules/nsh-desktop.md#退出)）。
- **通知与 `--nsh-unregister`。** `run_app` 总会把 `AppOptions::notifications` 设为 `true`。请把
  `AppOptions::app_id` 设为自己的应用 id，不要沿用默认的 `"com.longbridge.nsh.host"`。应用使用通知时，Windows 会在
  `HKEY_CURRENT_USER` 下注册该 id。如果 `main` 自己解析命令行参数，请让 `--nsh-unregister` 带着相同的 `app_id` 传入
  `run_app`。使用自定义安装器时，在卸载步骤里带 `--nsh-unregister` 调用可执行文件，即可在不打开窗口的情况下清理上述注册，详情见[打包](#打包)。

## 嵌入 Win32 应用

`nsh-platform-windows` crate（位于 NSH 仓库中）为 Rust 编写的 Win32 应用提供 `AppView`：一个在你的窗口的子窗口中运行的 NSH
引擎。每个 `AppView` 相互独立，可以同时运行多个。它运行一个 Rust 根组件，即你的 crate 的根组件：

```rust
use std::rc::Rc;
use nsh_platform_windows::{
    windows::{self, Win32::{Foundation::HWND, System::Ole::OleInitialize, UI::WindowsAndMessaging::MoveWindow}},
    set_ui_sets, AppOptions, AppView, Root,
};

/// 在运行消息循环的线程上调用，传入你的窗口。
fn embed(parent: HWND) -> windows::core::Result<Rc<AppView>> {
    // 每个线程一次：COM 和 OLE（剪贴板、图片解码）。
    unsafe { OleInitialize(None)? };
    // 在第一个视图之前设置一次：应用导入的 UI 集合（NSH 的和你的 crate 的）。
    set_ui_sets(vec![nsh_base::registry(), my_app::registry()]);
    let view = AppView::new(
        Some(parent),
        AppOptions {
            app_id: "com.example.host".into(),
            ..AppOptions::default()
        },
    )?;
    // 在加载之前注册原生组件
    view.load(Root::of::<my_app::App>().into());
    Ok(view)
}

// 在 `parent` 的 WM_SIZE 中：
// unsafe { MoveWindow(view.hwnd(), 0, 0, width, height, true) };
```

`nsh build` 写出的 TSX bundle 也加载到同一种视图中，`asset_base` 设为它的 `assets` 目录：

```rust
let code = std::fs::read_to_string("app/bundle.js").expect("bundle");
view.load(Bundle::source(code).into());
```

视图是一个子窗口：由你的消息循环驱动，父窗口改变大小时用 `MoveWindow` 摆放它的 `hwnd()`。请在它所在窗口的线程上创建它：它的生命周期跟随该窗口的顶层窗口，即创建它时所在的那个窗口。`AppView::load` 会替换正在运行的
内容；`stop`（或销毁窗口）结束应用。`asset_base` 指定 `asset:/` URI 从哪里解析（`AssetBase::Directory` 或 `AssetBase::Http`）。
字节码 bundle（`bundle.nshc`）用 `unsafe { Bundle::bytecode(bytes) }`（或同样是 unsafe 的 `Bundle::read_trusted(path)`）加载：
QuickJS 字节码是受信任的输入，只能从你自己应用的文件中加载。独立窗口用 `nsh_platform_windows::run_app(source, options)`，传入 `AppSource::Rust(root)` 或
`AppSource::Bundle(bundle)`。`Root::tokens` 为根组件设置[主题](./rust.md#主题)，`Root::app_id` 设置保存其数据所用的 id。

`AppOptions::notifications` 把进程的[通知](../modules/nsh.md#notifications)交给视图运行的应用：横幅、点击和角标都归它。默认关闭，这时嵌入应用的通知是 `unavailable`，你的应用的通知仍归你；`run_app` 会打开它。

`AppOptions::login_item` 让 `run_app` 运行的应用拥有[登录项](../modules/nsh-desktop.md#登录时打开)：当前用户 `Run` 键下
以 `app_id` 命名、启动本可执行文件的值。默认关闭，且只有 `run_app` 读取它，所以嵌入应用 不会登录时打开；
`nsh package` 构建的应用的运行器会打开它。

`AppOptions::cache`（或 `AppView::set_cache`，作用于之后加载的应用）设置应用保存缓存（[下载的图片](./images-and-assets.md#磁盘缓存)）的位置和每种缓存的大小（`CacheOptions`：默认为系统的缓存目录和 256 MiB 图片）。

应用的[锚定浮层](../elements/overlay.md)（菜单、弹出框、`Select` 的列表、工具提示）可以伸出你的窗口边缘，每个浮层显示在窗口上方一个独立的弹出窗口里，和系统菜单一样。弹出窗口属于你的顶层窗口并跟随它移动。

`AppView::set_locale(Some(locale))` 和 `AppView::set_font_scale(Some(scale))` 用你的应用的语言和文字大小代替系统的设置（`None` 恢复跟随系统）：`locale()`、`Intl`、`fontScale()` 和文字立即跟随（[设备与环境](./device-and-environment.md#在嵌入它的应用中)）。

`AppView::set_appearance(Appearance::Dark)`（或 `Light`）用你的应用的浅色或深色模式代替系统的设置，立即生效，之后加载的应用也一样；`Appearance::System` 恢复跟随系统。应用自己设置的外观（`nsh.json` 的 `"appearance"`、`setColorScheme`）仍然优先，和它优先于系统设置一样。

开启 `dev` feature 后，`view.connect_dev_server(url)` 从 `nsh dev` 服务器（`ws://host:port/ws`）加载应用，编辑时重新加载，错误显示在视图上（Ctrl+R 或 F5 重新加载最新构建）。先调用 `nsh_platform_windows::dev::init_logging()`，应用的日志才会出现在 `nsh dev` 终端里。

`AppView::set_ui_scale(scale)` 是你的应用对 NSH 应用的界面缩放（默认 1，范围 0.5 到 3）：文字、间距、尺寸、边框和图片一起放大，应用在相应缩小的窗口中布局（[界面缩放](./device-and-environment.md#界面缩放)）。

`AppView::set_theme_overrides(Some(json))` 把你的应用的品牌加在应用的[主题](./tailwind.md#主题-token)之上：格式与 `nsh.json` 的 `"theme"` 相同的主题文件，其中的 token 在浅色和深色模式下都覆盖应用的同名 token，应用的其他 token 保持不变；`bg-primary` 等类名立即更新样式，之后加载的应用一开始就使用它（`None` 恢复应用自己的主题；无法解析的文件返回错误，不做任何改动）。

原生组件通过 `AppView::register_component` 注册，见[原生组件](./native-components.md#在-windows-上注册rust)。

在 `NativeComponent::window` 中返回嵌入 `AppView` 的 `hwnd()` 的组件，会按视图顺序叠放在你的窗口合成树中：之后绘制的内容（对话框、菜单、后面的兄弟节点）覆盖它，位于圆角裁剪父节点中的组件也会被裁成相同的圆角。嵌入视图内部的 web view 和组合组件同样叠放在它里面。它的窗口保留焦点、IME、UI Automation 和输入处理，并在你的内容盖住组件时将指针交还给你的窗口。用 `MoveWindow` 放置 `AppView::new(Some(parent), ..)` 的纯 Win32 宿主保持原有的 HWND swap chain 与不透明背景不变。

`set_ui_sets(sets)` 设置每个引擎提供的 UI 集合：NSH 的（`nsh_base::registry()`）和你的 crate 的（`my_app::registry()`，
由 `#[native_module]` 生成），这样视图加载的 TSX 也能导入你的 Rust 组件和模块。

## 在 Rust 中显示系统界面

需要显示系统界面（菜单、对话框、分享浮出控件）的 Rust 代码，从发起调用的那个 surface 显示它。在主线程任务（`run_on_main_thread`）里，
`nsh_platform_windows::presenting_window()` 是拥有没有元素作为锚点的界面的顶层窗口：surface 中用户所在的可见窗口；surface 不在任何可见窗口里时为
`None`。NSH 自己绘制元素，元素没有自己的窗口：`element_bounds(node)` 给出这个 surface 中某个元素（元素 `ref` 的节点，即模块函数的
`NodeRef` 参数；`ROOT_ID` 是 surface 的根）所在的窗口、它在该窗口客户区中的边界（单位为点），以及窗口的缩放比例，供在元素处弹出的菜单使用。
两者都要在任务运行时读取。它们只用于锚定和显示系统界面：模块绝不修改、重新挂载、改变样式或销毁 NSH 拥有的窗口，也不在其中绘制。

## Windows 上的差异

运行环境是桌面环境：安全区和键盘高度为 0，`idiom()` 是桌面（`platform.idiom` 为 `"desktop"`），`os_version()`（`platform.version`）为 `"10.0"`
（Windows 11 上也是：Windows 沿用了这个版本号）。深色模式实时跟随“设置 > 个性化 > 颜色”，`fontScale()` 跟随“文本大小”设置，
减少动态效果跟随“动画效果”设置，区域设置跟随用户的区域格式。见[设备与环境](./device-and-environment.md)。

鼠标停在视图上时，`cursor` 样式也会跟随更新。批次改变光标后，Windows 会在整个批次应用完成时，
根据应用窗口客户区内指针下方的视图显示新形状或应用 `"none"`，包括应用拥有的独立窗口。
移除设置了 `cursor: "grab"` 或 `"grabbing"` 的视图（例如拖动预览）也会刷新指针光标。
标题栏和调整窗口大小的边框使用系统光标。

应用用 [`<Window>` 和 `Window.open`](../modules/nsh-desktop.md#窗口) 声明自己的窗口：每个都是顶层窗口，
由应用的引擎绘制，并运行在应用唯一的 JS 运行时中，因此直接共享应用的 signal 和模块。普通窗口在任务栏有自己的按钮；
带 parent 的对话框、面板和弹出窗口属于那个窗口。应用宿主是不可见的 message-only 调度窗口，加上一个隐藏的 surface：
关闭任何用户窗口只关闭那个窗口，只有关闭最后一个窗口且应用的退出模式允许时才退出（Windows 的默认行为）。

### 键盘

| 按键 | 作用 |
|---|---|
| Return | 在 `Input` 中按 `submitBehavior` 行事：提交（`onSubmit`）、提交并离开输入框，或换行（多行输入框） |
| Shift+Return、Alt+Return | 在回车即提交的多行输入框中换行（Ctrl+Return 提交） |
| Tab、Shift+Tab | 移到下一个 / 上一个文本框，只在最上层的对话框之内；与 Windows 的对话框一样，文本框中的文字会被选中 |
| Escape | 离开对话框外有焦点的输入框（位于最新对话框内的输入框会把 Escape 交给该对话框）；否则清除文本选区，再关闭最上层的对话框或返回上一页 |
| Alt+Left、浏览器后退键、鼠标的后退键 | 返回上一页（在输入框中也是） |
| Ctrl+方向键、Home / End、Ctrl+Home / End，加 Shift；Ctrl+Backspace / Delete | 在输入框中按词和行移动、选择、删除，与其他 Windows 应用一致 |
| Ctrl+Z、Ctrl+Y、Ctrl+X / C / V / A；Shift+Delete、Ctrl+Insert、Shift+Insert | 撤销、重做、剪切、复制、粘贴、全选（`masked` 输入框拒绝剪切和复制）；Ctrl+A / Ctrl+C 选择并复制 可选择的文本 |
| 方向键；Page Up / Down、Space、Shift+Space；Home / End、Ctrl+Home / End | 滚动有焦点的视图所在或鼠标下方的滚动视图：一行、一页、到开头 / 结尾（输入框有焦点时不滚动） |
| F11、Alt+F4 | 让有键盘焦点的窗口全屏（该窗口可调整大小并可最大化时）、关闭窗口（`nsh package` 和 `nsh run` 的应用） |
| Ctrl+R、F5 | 重新加载最新的构建（`nsh run`） |

快捷键适用于任何键盘布局（在西里尔或希腊字母布局下，Ctrl+C 是美式布局中输入 C 的那个键）。确认输入法组合文字（中文、日文等）的回车
不会提交。`onKeyPress` 报告的与 React Native 一致：输入的文字、`"Enter"`、`"Backspace"` 和 `"Escape"`；粘贴的文字不报告。

应用自己的快捷键（[`keymap`](../modules/nsh.md#keymap)）先于有焦点的输入框、导航和滚动处理按键；Alt+F4、F11 和 Ctrl+Q 不能被绑定。

不同之处或不支持的功能：

- **`WebView`**：位于 3D 变换（透视）视图内的网页不显示；网页上方的 `backdropFilter` 不会模糊网页。`baseUrl`
  只接受 `http(s)` 地址和网页视图所提供 scheme 的地址。自带窗口的原生组件始终位于 NSH 绘制的所有内容之上。
- **视频**：只能播放已安装解码器支持的格式；开启 `controls` 时控制栏始终显示。
- **`mixBlendMode` 和 `backdropFilter`** 会绘制，但在带 `filter` 或 3D 变换的视图内部不生效。
- **`borderCurve: "continuous"`** 让视图的背景、边框、阴影和裁剪都使用平滑圆角。WebView2 等独立原生表面仍使用圆弧。
- **文本**：彩色 emoji 只支持 COLR 字体；小型大写字母只在字体提供时可用。
- **文本输入**：手指点按 `Input` 或 `Editor` 会打开 Windows 的触摸键盘，是否打开由“设置 > 时间和语言 > 输入 > 触摸键盘”
  决定（默认是没有连接键盘时）；`focus()` 不会打开它。键盘类型和自动填充不适用；Tab 在文本框之间切换。右键打开编辑菜单
  （撤销、剪切、复制、粘贴、删除、全选），可选中的文本右键也有菜单（复制、全选）。
- **输入辅助视图**和**状态栏**（桌面上没有对应物）。

## 另见

- [签名与分发](./packaging.md#sign-and-distribute)
- [CLI](./cli.md)：`nsh run --target windows`、`nsh package --target windows`
- [打包](./packaging.md)
- [平台特定代码](./platform-specific.md)
