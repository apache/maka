---
title: Linux
description: 在 Linux 上用 GTK 4 窗口运行 TSX 和 Rust 编写的 NSH 应用、打包应用、用 AppView 嵌入 GTK 应用，以及 Linux 上的差异。
order: 70
group: platforms
---

# Linux

NSH 应用也能在 Linux 上运行。Linux 后端用 GTK 4 控件渲染应用，用 Pango 排版文字；核心、响应式图、渲染器、Taffy 布局以及
原生模块与 iOS、Android 上完全相同，因此同一个应用可以在所有平台上运行。在 Linux 上，`os()` 为 `Os::Linux`（TSX 中
`platform.os` 为 `"linux"`），并会应用 TSX 的 `desktop={{…}}` 属性。窗口标题、自定义标题栏、
菜单栏和右键菜单在 Rust 中由 `nsh_core::element::desktop` 提供（[桌面标题栏](./rust.md#桌面标题栏)），在 TSX 中由
[`nsh/desktop`](../modules/nsh-desktop.md) 提供。

## 环境要求

- **GTK 4.14** 及以上。构建 Rust 应用的 runner 或 NSH 的 Linux 运行时（从源码构建，或在 Linux 上运行 `cargo xtask dist`）
  还需要它们的开发包和 clang：Debian 与 Ubuntu（24.04 及以上）为 `libgtk-4-dev clang`，Arch 为 `gtk4 clang`，Fedora 为
  `gtk4-devel clang`。
- Web 视图及下载决策需要 **WebKitGTK 6.0**（2.42 及以上）：构建运行时需要 Debian 与 Ubuntu 上的 `libwebkitgtk-6.0-dev`、Arch 上的
  `webkitgtk-6.0`、Fedora 上的 `webkitgtk6.0-devel`。开发宿主和发布运行器默认使用它，在第一个 Web 视图出现时才加载，
  因此显示 Web 视图的应用运行的机器上需要装有 WebKitGTK 6.0（Debian 与 Ubuntu 上为 `libwebkitgtk-6.0-4`；GNOME 桌面自带）。在没有它的开发包的机器上，`cargo xtask dist`
  构建的运行时中 Web 视图为占位视图，其应用只需要 GTK。自带 Rust crate 的应用只在会创建 `WebView` 时才带 WebKitGTK
  构建开发宿主和运行器，所以不用 Web 视图的应用 `nsh run` 时不编译它。
- **GStreamer** 1.14 及以上：GTK 通过它播放视频，NSH 用它播放声音。构建时不需要它：应用第一次播放声音时 NSH
  才加载 GStreamer。应用运行的机器上需要 GStreamer 及其 base 插件（桌面系统自带），以及应用要播放的视频和音频格式对应的插件。
  没有 GStreamer 时应用照常启动，加载声音会失败，错误信息会写明缺少哪个库。应用没有导入 `Sound` 时，`nsh package` 构建的
  TSX 应用 runner 不包含声音（运行时的 Cargo feature `sound`）；视频和 `AudioPlayer` 都通过 GTK 播放，不受影响。

## 运行应用

在 Linux 上，`nsh run` 会在一个 GTK 窗口中打开应用。Rust 应用在自己的目录里运行：

```sh
nsh run                        # 在 Linux 上默认就是 --target linux
```

`nsh` 用你的 crate 构建一个 debug runner 并打开应用，在终端显示它的日志（`log::info!` 等）；修改 crate 的 Rust 代码会重新构建
runner 并重启应用。`cargo run` 从 crate 的 `src/main.rs`（由 `nsh init --template rust` 生成）启动同一个根组件：用
`AppSource::Rust` 调用 [`run_app`](#嵌入-gtk-应用)。

TSX 应用需写明入口，默认在 390×844 的窗口中打开，和其他目标一样支持热重载、在终端显示日志并提供错误浮层：

```sh
nsh run App.tsx
```

在源码仓库中，`nsh run` 会先构建开发宿主（`nsh-linux-host`）；在 Linux 上制作的发行版把它放在 `runtime/linux/` 中。
Ctrl-C 会关闭窗口，关闭窗口也会结束 `nsh run`。宿主也可以单独运行一个构建好的 bundle：

```sh
nsh build my-app --release -o build
dist/nsh/runtime/linux/nsh-linux-host --bundle build/bundle.nshc --window-size 1024x768   # 源码仓库中：target/debug/nsh-linux-host
```

`--window-size` 是窗口的默认尺寸（TSX 应用）；平铺式窗口管理器可能会给窗口另一个尺寸。

## 打包

```sh
nsh package --target linux [--run]           # Rust 应用，在它的目录里
nsh package App.tsx --target linux [--run]   # TSX 应用
```

会写出一个目录，以及同样内容的压缩包：

```text
.nsh/out/<Name>/
  <Name>                 可执行文件：Rust 应用是用它的 crate 构建的自有 runner；TSX 应用是 nsh 的发布版运行器
  nsh/bundle.nshc        编译后的 TSX 应用
  nsh/assets/…           应用导入的资源（也包括 Rust crate 的 `assets!()`）
  nsh/app.json           窗口标题、应用 id 和 nsh.json 中的窗口设置
  <id>.desktop           桌面条目（StartupWMClass 为应用 id）
  <id>.png               图标（nsh.json 指定了图标时）
.nsh/out/<Name>.tar.gz
```

可执行文件会在自身旁边找到 `nsh/`（指向它的符号链接也可以，例如放在 `~/.local/bin` 中）。运行应用的机器上必须装有 GTK 4 和
Pango，显示 Web 视图还需要 WebKitGTK 6.0。要让应用出现在桌面的启动器中，把可执行文件（或其链接）放到 `PATH` 中，把 `.desktop` 文件放到
`~/.local/share/applications`，把图标放到图标主题目录中。`--run` 会在打包后启动应用。

TSX 应用的可执行文件只包含应用导入的 `nsh/base` 部件。在 x86_64 上，`nsh package` 用 nsh 发布版运行器预先编好的目标文件
（`runtime/linux/nsh-linux-app.link/`）重新链接，去掉其余部件。这一步不需要 Rust、C 编译器或 `-dev` 包：链接器是
`linux-linker` [组件](./installation.md#组件)，第一次打包时下载（没有它时使用系统的 `ld.lld`）。链接失败时，应用使用预编译的运行器，包含所有部件。

## 嵌入 GTK 应用

`nsh-platform-linux` crate（位于 NSH 仓库中）为 Rust 编写的 GTK 应用提供 `AppView`：一个作为 GTK 控件的 NSH 引擎。每个
`AppView` 相互独立，可以同时运行多个。它运行一个 Rust 根组件，即你的 crate 的根组件：

```rust
use std::rc::Rc;
use nsh_platform_linux::{gtk4 as gtk, set_ui_sets, AppOptions, AppView, Root};
use gtk::prelude::*;

fn main() -> gtk::glib::ExitCode {
    // 在第一个视图之前设置一次：应用导入的 UI 集合（NSH 的和你的 crate 的）。
    set_ui_sets(vec![nsh_base::registry(), my_app::registry()]);
    let app = gtk::Application::builder().application_id("com.example.host").build();
    app.connect_activate(|app| {
        let window = gtk::ApplicationWindow::builder().application(app).default_width(390).default_height(844).build();
        let view = AppView::new(AppOptions::default());
        // 在加载之前注册原生组件
        view.load(Root::of::<my_app::App>().into());
        window.set_child(Some(&view.widget()));
        // 窗口持有视图；关闭窗口即停止应用。
        let keep = std::cell::RefCell::new(Some(Rc::clone(&view)));
        window.connect_destroy(move |_| if let Some(view) = keep.take() { view.stop() });
        window.present();
    });
    app.run()
}
```

`Root::tokens` 为根组件设置[主题](./rust.md#主题)，`Root::app_id` 设置保存其数据所用的 id。`nsh build` 写出的 TSX bundle
也加载到同一种视图中，`asset_base` 设为它的 `assets` 目录：

```rust
use nsh_platform_linux::{AppOptions, AppView, AssetBase, Bundle};

let view = AppView::new(AppOptions {
    asset_base: Some(AssetBase::Directory("app/assets".into())),
    ..AppOptions::default()
});
let code = std::fs::read_to_string("app/bundle.js").expect("bundle");
view.load(Bundle::source(code).into());
```

`AppView::load` 会替换正在运行的内容；`stop` 结束应用。`asset_base` 指定 `asset:/` URI 从哪里解析（`AssetBase::Directory`
或 `AssetBase::Http`）。字节码 bundle（`bundle.nshc`）用 `unsafe { Bundle::bytecode(bytes) }` 加载：字节码是受信任的输入，
只能从你自己应用的文件中加载。独立窗口用 `nsh_platform_linux::run_app(source, options)`，传入 `AppSource::Rust(root)` 或
`AppSource::Bundle(bundle)`。

`AppOptions::login_item` 让 `run_app` 运行的应用拥有[登录项](../modules/nsh-desktop.md#登录时打开)：XDG 自启动条目
`~/.config/autostart/<app_id>.desktop`，启动本可执行文件。默认关闭，且只有 `run_app` 读取它，所以嵌入应用
不会登录时打开；`nsh package` 构建的应用的运行器会打开它。

`AppOptions::cache`（或 `AppView::set_cache`，作用于之后加载的应用）设置应用保存缓存（[下载的图片](./images-and-assets.md#磁盘缓存)）的位置和每种缓存的大小（`CacheOptions`：默认为系统的缓存目录和 256 MiB 图片）。

应用的[锚定浮层](../elements/overlay.md)（菜单、弹出框、`Select` 的列表、工具提示）可以伸出你的窗口边缘，每个浮层显示在一个独立的弹出 surface 里，由合成器贴着浮层的锚点放置，和系统菜单一样。没有合成管理器时（没有合成管理器的 X11 桌面），浮层留在 view 之内。

`AppView::set_locale(Some(locale))` 和 `AppView::set_font_scale(Some(scale))` 用你的应用的语言和文字大小代替系统的设置（`None` 恢复跟随系统）：`locale()`、`Intl`、`fontScale()` 和文字立即跟随（[设备与环境](./device-and-environment.md#在嵌入它的应用中)）。

`AppView::set_appearance(Appearance::Dark)`（或 `Light`）用你的应用的浅色或深色模式代替系统的设置，立即生效，之后加载的应用也一样；`Appearance::System` 恢复跟随系统。应用自己设置的外观（`nsh.json` 的 `"appearance"`、`setColorScheme`）仍然优先，和它优先于系统设置一样。

开启 `dev` feature 后，`view.connect_dev_server(url)` 从 `nsh dev` 服务器（`ws://host:port/ws`）加载应用，编辑时重新加载，错误显示在视图上（Ctrl+R 重新加载最新构建）。先调用 `nsh_platform_linux::dev::init_logging()`，应用的日志才会出现在 `nsh dev` 终端里。

`AppView::set_ui_scale(scale)` 是你的应用对 NSH 应用的界面缩放（默认 1，范围 0.5 到 3）：文字、间距、尺寸、边框和图片一起放大，应用在相应缩小的窗口中布局（[界面缩放](./device-and-environment.md#界面缩放)）。

`AppView::set_theme_overrides(Some(json))` 把你的应用的品牌加在应用的[主题](./tailwind.md#主题-token)之上：格式与 `nsh.json` 的 `"theme"` 相同的主题文件，其中的 token 在浅色和深色模式下都覆盖应用的同名 token，应用的其他 token 保持不变；`bg-primary` 等类名立即更新样式，之后加载的应用一开始就使用它（`None` 恢复应用自己的主题；无法解析的文件返回错误，不做任何改动）。

### 多个窗口共享数据

Rust 宿主可以打开任意多个窗口，每个窗口一个 `AppView`，窗口之间像任何 Rust 程序那样共享数据：同一个进程，
由根组件的 props 携带一个 `Arc`。窗口之间无需传递消息；每个根组件读取共享值，并像监听其他数据源（channel、watch、
store 调用的回调）那样监听它的变化：

```rust
use std::sync::{Arc, Mutex};
use nsh_platform_linux::{gtk4 as gtk, AppOptions, AppView, Root};
use gtk::prelude::*;

#[derive(Default)]
struct Store { count: Mutex<u32> }

fn open(app: &gtk::Application, title: &str, root: Root) {
    let window = gtk::ApplicationWindow::builder().application(app).title(title).build();
    let view = AppView::new(AppOptions::default());
    view.load(root.into());
    window.set_child(Some(&view.widget()));
    let keep = std::cell::RefCell::new(Some(view));
    window.connect_destroy(move |_| if let Some(view) = keep.take() { view.stop() });
    window.present();
}

app.connect_activate(|app| {
    let store = Arc::new(Store::default());
    let main = Arc::clone(&store);
    open(app, "Main", Root::new::<my_app::Main>(move || my_app::MainProps { store: Arc::clone(&main) }));
    let chat = Arc::clone(&store);
    open(app, "Chat", Root::new::<my_app::Chat>(move || my_app::ChatProps { store: Arc::clone(&chat) }));
});
```

TSX 应用用 [`<Window>` 和 `Window.open`](../modules/nsh-desktop.md#windows) 打开窗口：它们运行在应用唯一的 JS 运行时中，
因此直接共享信号和模块。对话框、面板和弹出窗口相对其父窗口是临时窗口，所有窗口由窗口管理器摆放。

原生组件通过 `AppView::register_component` 注册，见[原生组件](./native-components.md#在-linux-上注册rust)。
`set_ui_sets(sets)` 设置每个引擎提供的 UI 集合：NSH 的（`nsh_base::registry()`）和你的 crate 的（`my_app::registry()`，
由 `#[native_module]` 生成），这样视图加载的 TSX 也能导入你的 Rust 组件和模块。

## 在 Rust 中显示系统界面

需要显示系统界面（popover、对话框、文件选择器）的 Rust 代码，从发起调用的那个 surface 显示它。在主线程任务（`run_on_main_thread`）里，
`nsh_platform_linux::presenting_window()` 是对话框应当相对其成为临时窗口（transient）的窗口：surface 中用户所在的可见窗口；surface
不在任何可见窗口里时为 `None`。`native_view(node)` 是这个 surface 中某个元素的 GTK 控件（元素 `ref` 的节点，即模块函数的 `NodeRef`
参数；`ROOT_ID` 是 surface 的根控件），无论它在 surface 的哪个窗口里：属于这个元素的 popover 以它为父控件（popover 关闭后取消挂载，
与 NSH 自己的菜单一样）。两者都要在任务运行时取得。它们只用于锚定和显示系统界面：模块绝不修改、重新挂载、改变样式或移除 NSH 拥有的控件。

## Linux 上的差异

运行环境是桌面环境：安全区和键盘高度为 0，`idiom()` 是桌面（`platform.idiom` 为 `"desktop"`），`os_version()`（`platform.version`）为内核的主、次版本号，
深色模式实时跟随桌面的设置（通过 XDG 设置门户）。见[设备与环境](./device-and-environment.md)。

可缩放的滚动视图可围绕指针用触控板捏合、双指触摸捏合或 Ctrl+滚轮缩放，放大后可在两个方向上滚动。

### 键盘

| 按键 | 作用 |
|---|---|
| Return | 在 `Input` 中按 `submitBehavior` 行事：提交（`onSubmit`）、提交并离开输入框，或换行（多行输入框） |
| Shift+Return、Alt+Return | 在回车即提交的多行输入框中换行（Ctrl+Return 提交） |
| Tab、Shift+Tab | 按屏幕顺序移到下一个 / 上一个输入框，只在最上层的对话框之内 |
| Escape | 先取消正在进行的输入法组合；否则在聚焦输入框中，若输入框在对话框内则关闭该对话框，若窗口开启 `closeOnEscape` 则直接返回或关闭窗口，其余情况仅离开输入框；无聚焦输入框时清除文本选区，再关闭最上层的对话框或返回上一页 |
| Alt+Left、Back 键、鼠标的后退键 | 返回上一页（在输入框中也是） |
| Ctrl+方向键、Home / End，加 Shift；Ctrl+Backspace / Delete | 在输入框中按词和行移动、选择、删除，与其他 GTK 应用一致 |
| Ctrl+Z、Ctrl+Shift+Z、Ctrl+X / C / V / A | 撤销、重做、剪切、复制、粘贴、全选（`masked` 输入框拒绝剪切和复制）；Ctrl+A / Ctrl+C 选择并复制 可选择的文本 |
| 方向键；Page Up / Down、Space、Shift+Space；Home / End | 滚动有焦点的视图所在或鼠标下方的滚动视图：一行、一页、到开头 / 结尾（输入框有焦点时不滚动） |
| Ctrl+W、F11、Ctrl+Q | 关闭窗口、全屏、退出（`nsh package` 和 `nsh run` 的应用） |
| Ctrl+R | 重新加载最新的构建（`nsh run`） |

应用自己的快捷键（[`keymap`](../modules/nsh.md#keymap)）是一个窗口范围的快捷键控制器；Ctrl+Q 和 F11 不能被绑定。

快捷键适用于任何键盘布局（在西里尔或希腊字母布局下，Ctrl+C 是美式布局中输入 C 的那个键）。确认输入法组合文字（中文、日文等）的回车
不会提交。`onKeyPress` 报告的与 React Native 一致：输入的文字、`"Enter"`、`"Backspace"` 和 `"Escape"`；该回调仅用于通知，不会阻止 `closeOnEscape` 关闭窗口（如需先拦截 Escape，请使用 [`keymap`](../modules/nsh.md#keymap)），粘贴的文字不报告。

Web 视图是绘制在 NSH 视图之内的 WebKitGTK 页面：sheet、对话框、toast 以及排在它后面的视图会绘制在页面之上，父视图会裁剪它、改变它的透明度。
它的网站数据（cookie、存储、缓存）按应用分别保存在 `~/.local/share/<app id>/webkit` 和 `~/.cache/<app id>/webkit` 下。
`webview` 权限同样作用于框架中的页面：应用未获授权的主机的 `iframe` 保持空白。在页面中按 Escape 会离开页面，与文本框中一样
（除非页面自己用了它）；页面有历史记录时，Alt+Left 和鼠标的后退键在页面中后退。

不支持：

- **视频的 `rate`**：GTK 只能以正常速度播放。`onEnd` 只对不循环的视频触发。
- **`mixBlendMode` 和 `backdropFilter`**（背景色仍会绘制）。背景模糊尚未实现；使用 GTK 4.22 copy 和 paste 节点的实验不属于当前渲染实现。
- **窗口的 `backdrop`**：不绘制系统材质，窗口保留自身的背景。
- **输入辅助视图**和**状态栏**（桌面上没有对应物）。
- **无障碍**：`accessible` 分组、自定义 `accessibilityActions`；实时区域改为播报。

## 另见

- [分发 Linux 应用](./packaging.md#distribute)
- [CLI](./cli.md)：`nsh run --target linux`、`nsh package --target linux`
- [打包](./packaging.md)
- [平台特定代码](./platform-specific.md)
