---
title: Web
description: 用 TSX 或 Rust 和 Native Shell 组件构建 HTML 和 CSS 界面，在浏览器里开发 Web 应用，并发布到任意静态托管服务或 CDN。
order: 80
group: platforms
demo: counter
---

# Web

用 Native Shell 构建 Web 应用，沿用原生平台上的组件、样式和业务逻辑。NSH 将界面渲染为 HTML 元素和 CSS：文字、图片、输入框、滚动、视觉样式和交互都使用浏览器的 DOM 和 Web API。

`nsh package --target web` 把应用发布成可放在任何 Web 服务器或 CDN 上的静态站点（[发布应用](#发布应用)），`nsh run --target web` 在你编辑时把它运行在浏览器里（[在浏览器里开发](#在浏览器里开发)）。本站每一个实时演示都使用这个 Web 后端。

发布的 TSX 应用使用浏览器的 JavaScript 引擎。打包时为每个应用链接一个专属运行时，只包含应用导入的 `nsh/base` 组件和标准模块：只用基础组件的应用下载约 1.2 MB 代码（Brotli 压缩后）。语法高亮数据在首次高亮代码时加载。

## 各部分在哪里运行

页面由 HTML 元素和 CSS 样式构成。NSH 将组件更新转换为批量 DOM 操作，浏览器负责界面显示、滚动、文字选择和输入。WebAssembly 承载共享的 Rust 引擎，负责组件状态、布局计算和更新：Rust 应用的 crate 编译在其中；TSX 应用的代码以 ES 模块的形式由浏览器的 JavaScript 引擎执行，发布的应用、开发服务器的页面、本站的演示和 playground 都是如此。

在每个原生平台上，引擎都有自己的线程，每次提交把一个 `MountBatch` 交给主线程。浏览器页面只有一个线程，所以 Web 版由页面的事件循环一步步驱动同一个引擎（`nsh_engine::LocalEngine`）：

```text
指针 / 键盘 / 滚动事件 ──────────┐
setTimeout（引擎给出的截止时间）─┼─▶ nsh.wasm：引擎的一轮（Rust 或 JS、核心、布局）─▶ 一个 JSON 批次 ─▶ nsh.js：DOM
requestAnimationFrame ───────────┘                                                   ▲
                                                           原生动画的输出 ────────────┘
```

- **布局由核心完成。** 每个视图都是一个绝对定位的元素，位置和大小就是 Taffy 算出的 frame，所以 flexbox、grid、`aspectRatio` 和百分比的表现与设备上完全一致，浏览器自身的布局不参与。
- **样式在 Rust 里转成 CSS。** 背景、边框、圆角、阴影（`boxShadow`、`textShadow`）、渐变、滤镜、`backdropFilter`、变换、`transformOrigin`、`outline`、`mixBlendMode`、过渡和内置的关键帧动画都会变成 CSS 属性。Tailwind 类、`active:`、`hover:`、`focus:` 状态和 `dark:` 与设备上一样在原生侧解析。
- **文本在 Rust 里排版**，字体度量来自浏览器（`CanvasRenderingContext2D.measureText`），再按排版确定的位置逐段绘制，所以测量的就是绘制的。换行发生在空格之后、CJK 字符前后和 `\n` 处；`numberOfLines` 会截断并加省略号。
- **原生动画在 Rust 里运行**，由 `requestAnimationFrame` 驱动：`Animated` 的 timing、spring、decay，`interpolate`，绑定到 `opacity`、`translate`、`rotate`、`scale`、`transform` 的步骤和 `backgroundColor` 的动画值，用 `pan` 绑定的拖拽、滚动联动的值和画布参数。和设备上一样，每一帧都不经过 JS。`LayoutAnimation`、样式过渡、`animate-*` 关键帧和页面切换的动效与桌面后端一致；开启 `prefers-reduced-motion` 时它们不再播放（页面切换改为淡入淡出）。
- **输入**：带 `activeStyle` / `active:` 反馈的按压和长按、响应者系统（`onTouch*`、`PanResponder`）、原生拖拽和双指捏合、旋转、滚动视图（浏览器自身的滚动）、下拉刷新、可缩放的滚动视图（双指捏合、Ctrl+滚轮和触控板捏合、`zoomTo`）、受控的 `<Input>`（焦点、提交）、`Canvas`、带页面 `header` 的 `NavStack` 和 `NavPage`、`Dialog`。
- **系统界面绘制在页面内**：`AlertDialog` 在桌面浏览器上与桌面后端的对话框外观一致，在手机上与 iOS 一致（即 `desktop` 界面类型，见下文）。自定义字体在浏览器加载完成后会重新测量文本，应用导入的字体加载好之前不显示第一帧。
- **对话框**与桌面后端一样，是覆盖整个应用的一层，显示应用的弹出层和背景。Escape、浏览器的返回按钮和点击背景会关闭它（`closeOnEscape`、`closeOnBackdropPress`），`animation`、`onOpen`、`onClose`、`onCancel` 和 `onOpenChange` 与设备上一致。页面把应用[嵌入](#嵌入到页面)在布局的一部分时，可以让对话框和提示框改为覆盖整个浏览器窗口（`dialogs: "viewport"`），就像 iOS 和 Android 上覆盖整个屏幕一样。


`Sheet` 与 `Dialog`、`AlertDialog` 共用这个展示设置。同源 iframe 中的弹层会自动覆盖外层页面，应用保留原有布局尺寸。
最后一个弹层关闭后，iframe 恢复原来的位置和尺寸，引擎与应用状态继续保留。文档示例已启用这个展示方式。

跨域或沙箱 iframe 由宿主页面在加载播放器前接入：

```js
import { hostPlayerFrame } from "./nsh.js";
const frame = document.querySelector("iframe");
const disconnect = hostPlayerFrame(frame);
frame.src = "https://apps.example.com/player.html"; // 播放器设置 dialogs: "viewport"
// 移除嵌入时调用 disconnect();
```

宿主只接受这个 iframe 窗口的请求。弹层显示期间，外围页面处于 inert 状态并锁定滚动，关闭后恢复。
每一层跨域嵌入都需要对应宿主配合；宿主尚未接入时，弹层在当前文档内展示，播放器会输出提示。

## 键盘、鼠标和触摸

发布出去的应用，在桌面浏览器里表现得像桌面应用，在手机浏览器里表现得像手机应用：

- **滚轮和触控板**滚动沿其方向、还能继续滚动的最内层滚动视图（没有可滚动的纵向视图时，纵向滚轮也会滚动横向列表），并且直到这次滚动结束都停留在这个视图上；浏览器本来就会滚动同一个视图时交给浏览器去滚，用它自己的平滑滚轮和触控板惯性，鼠标手感和普通网页一样；分页和吸附的视图每次滚动移动一页。Ctrl + 滚轮和触控板捏合会捏合带原生捏合值的视图，而不是缩放页面。和桌面平台一样，用鼠标拖动不会滚动：鼠标拖动交给拖拽手势、响应者系统和文字选择。滚动视图像桌面平台一样上报 `onScrollDragStart` / `onScrollDragEnd`、`onMomentumStart` / `End` 和 `onScrollEnd`。
- **键盘**：Tab 和 Shift+Tab 在可按压的视图和输入框之间移动（应用的 `focus-visible:` 样式标出键盘焦点）；回车按下获得焦点的视图，空格在松开时按下；方向键、Page Up / Page Down、空格、Home 和 End 滚动焦点所在或鼠标下方的滚动视图；对话框中的输入框里按 Escape 会关闭对话框，其他输入框里则离开输入框；不在输入框中时，Escape 先关闭对话框，再返回。`keymap` 的快捷键在浏览器里同样有效，当场匹配（Mac 上的 Safari 和 Chrome 里 `mod` 是 Command，其他地方是 Control）。
- **返回**：Escape、Alt+左方向键（Mac 上是 Cmd+[ 或 Cmd+左方向键）和鼠标的后退键会关闭最上层的对话框或弹出当前显示的最内层的栈（未选中的 tab 里的栈保留它的页面），和 Android 返回键一样；`popOnBack` 和 `onBackPress` 也照常生效。应用占据整个页面时，正在显示的栈里压入的每个页面和打开的每个对话框都是一条浏览器历史记录，浏览器的后退按钮会在应用内返回。`nsh.json` 的 `web.history` 为打包的页面和开发服务器的页面决定这一点：`false` 让浏览器历史只保留页面自己的记录，`true` 在 iframe 里也加入应用的记录。
- **地址**：应用占据整个页面时，[`UrlScheme.setUrl(url)`](../modules/nsh.md#urlscheme) 设置当前历史记录的地址，相对于页面地址（或站点的 `web.base`）解析，`UrlScheme.url()` 读取它。浏览器的后退按钮在应用内后退：栈的页面返回，地址变为那条记录的地址。用户输入的地址（`#fragment`）是应用在当前页面上的一条记录，后退或前进到页面相同的记录时，[`UrlScheme.on("change")`](../modules/nsh.md#urlschemeonchange) 把那条记录的地址告诉应用。`setUrl(url, { history: "push" })` 为应用自己的地址（标签页、筛选）新建这样一条记录。
- **触摸**：只有滚动视图可以平移；应用下面的页面本身不会滚动、缩放或下拉刷新，点按没有延迟。嵌在 iframe 里，或页面创建播放器时设置了 `embedded: true`（[嵌入到页面](#嵌入到页面)）时，应用不处理的滑动会滚动外层页面。在带原生平移、捏合的视图和响应者系统上的拖动都交给应用处理。
- **无障碍**：`role`、`accessibilityLabel`、`accessibilityHint`、`accessibilityDescription`、`accessibilityState`、`accessibilityValue`、`accessibilityLiveRegion` 和 `accessibilityElementsHidden` 会转成 ARIA；`announce` 通过实时区域朗读，`setAccessibilityFocus` 把焦点移过去（输入框则移到它的输入区）；用户正在某个输入框里打字时，它改为朗读该视图，焦点留在输入框里。对话框或提示框下面的视图不可交互。
- **选择和菜单**：在桌面浏览器中，文字默认可以选择，和网页一样，但交互元素里的文字（带按压或触摸处理的视图：按钮、可按压的列表行、标签栏）以及设置了 `userSelect: "none"` 或 `select-none` 的文字除外；在上面拖动鼠标会选择文字，Ctrl/Cmd+C 按行复制，Ctrl/Cmd+A 全选选区所在的这段文字。在手机和平板浏览器中，只有设置了 `userSelect: "text"` 的文字可以选择，和原生应用一样。右键默认打开浏览器菜单。视图可以通过 `onContextMenu` 显示自己的菜单。


## 带 Rust 组件的应用

用 Rust 编写的应用（[用 Rust 开发](./rust.md)）在自己的目录里发布和在浏览器中运行：

```sh
nsh package --target web           # .nsh/out/<Name>/：应用自己的 nsh.wasm，包含它的 crate
nsh run --target web               # 开发服务器的页面；修改 Rust 代码会重新构建
```

当 `nsh.json` 指定了应用的根组件（`"root"`）时，页面只包含应用的 Rust 代码和 NSH 的页面脚本：`nsh.wasm` 包含引擎、组件和应用的
crate；站点里没有 `app.js`；运行时和字体加载完后，页面直接挂载根组件。整个 Rust gallery 为
3.3 MB（gzip 后 1.06 MB，brotli 后 0.75 MB），比 TSX 应用的运行时还小。通过 TSX 入口（`nsh package App.tsx --target web`）时，
同一个应用由浏览器 JavaScript 引擎执行 TSX，并导入 crate 的组件和模块。

两种方式下，crate 的资源（`assets!()`）都会随应用的资源一起发布，其中的字体在第一帧之前加载。`nsh run --target web`
期间，修改 crate 的 Rust 代码会重新构建运行时，已打开的页面会自动加载新的运行时；TSX 的修改仍然是热更新。开发运行时以增量方式构建，修改 crate 后约一秒即可就绪；`nsh package` 构建的发布版运行时则针对体积进行优化。

要在包括 Web 在内的所有平台上运行的 Rust 代码，使用引擎提供的服务：`fetch(url).await` 通过与 JS `fetch` 相同的网络栈发出 HTTP
请求（这里是浏览器的网络栈，遵循它的 CORS 规则）；`timer`、`set_timeout` 和 `set_interval` 用于等待；`nsh_core::time::Instant`
和 `nsh_core::time::unix_ms()` 读取时钟。`background` 和 `blocking` 在原生目标的线程上运行任务。

构建需要 Rust 的目标和能编译到 WebAssembly 的 clang，与运行时本身的构建相同：`rustup target add wasm32-unknown-unknown`，
以及 `clang` 和 `llvm-ar`（macOS 上使用 LLVM 工具链，例如 Homebrew 的 `llvm`，通过 `CC_wasm32_unknown_unknown` 和
`AR_wasm32_unknown_unknown` 指定）。在 Windows 上，安装在 `C:\Program Files\LLVM\` 的 LLVM 无需加入 `PATH` 即可找到。

### 在 Rust 中使用浏览器 API

crate 可以通过 [wasm-bindgen](https://wasm-bindgen.github.io/wasm-bindgen/) 及其 `web-sys`、`js-sys` crate，在
`#[cfg(target_arch = "wasm32")]` 下调用浏览器自身的 API：WebSocket、`IndexedDB`、剪贴板以及任何 Web API，还有 crate 自己的
JS（`#[wasm_bindgen(inline_js = …)]`、`module = "/js/…"`）。当应用的 Web 运行时以这种方式调用 JS 时（包括 `JsValue` 转换），`nsh` 会对它运行
`wasm-bindgen` CLI，并把胶水代码和 crate 的 JS 放在运行时旁边，开发时和发布的站点都是如此。CLI 的版本就是运行时链接的
`wasm-bindgen` crate 的版本，`nsh` 会指出这个版本：用 `cargo install wasm-bindgen-cli --version <version> --locked` 安装
（`NSH_WASM_BINDGEN` 可以指定 `PATH` 以外的 CLI）。链接了 wasm-bindgen 但不通过它调用 JS 的运行时
（例如经由某个依赖的默认特性）与其他运行时一样构建。

crate 以 `web-sys` 特性列出它用到的 API；固定 `wasm-bindgen` 的版本，可以让它的版本以及 CLI 的版本在每次构建中保持一致：

```toml
[target.'cfg(target_arch = "wasm32")'.dependencies]
wasm-bindgen = "=0.2.129"
web-sys = { version = "0.3", features = ["WebSocket", "MessageEvent"] }
futures-channel = "0.3"
```

在应用自己的 crate 里这样固定。发布给其他应用用的 crate（例如 [nshm](./nshm.md)）写 `0.2.129`，不加 `=`：那里的精确版本
会与应用的锁文件里已有的其他版本冲突，Cargo 随之无法选定版本。

浏览器的回调（收到消息、页面的定时器）会唤醒应用的任务，任务随即运行：

```rust
#[cfg(target_arch = "wasm32")]
async fn echo(url: &str, text: String) -> Result<String, String> {
    use wasm_bindgen::{JsCast, prelude::*};
    let ws = web_sys::WebSocket::new(url).map_err(|e| format!("{e:?}"))?;
    let (tx, rx) = futures_channel::oneshot::channel();
    let tx = std::cell::RefCell::new(Some(tx));
    let on_message = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
        if let (Some(tx), Some(data)) = (tx.borrow_mut().take(), e.data().as_string()) {
            let _ = tx.send(data);
        }
    });
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let open = ws.clone();
    let on_open = Closure::<dyn FnMut()>::new(move || {
        let _ = open.send_with_str(&text);
    });
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    on_open.forget();
    rx.await.map_err(|_| "closed".to_owned())
}
```

crate 对浏览器 API 的调用以页面自身的权限运行，正如 crate 的原生代码在其他平台上以应用的权限运行：
`nsh.json` 的能力管理经由引擎的内容（`fetch`、应用的 JS），浏览器的规则（CORS、页面的 Content-Security-Policy）
管理页面发出的每个请求。

## 发布应用

```sh
# Rust 应用，在它的目录里
nsh package --target web                   # .nsh/out/<Name>/：一个静态站点
nsh package --target web --run             # 并在本机提供服务（打开它打印的地址）

# TSX 应用
nsh package App.tsx --target web
nsh package App.tsx --target web --run
```

`nsh package --target web` 写出 `.nsh/out/<Name>/`（用 `--out` 指定其他目录），结构与前端构建产物相同：一个页面，其余文件都以内容命名。

| 文件 | 内容 |
|---|---|
| `index.html` | 应用的页面：以应用名作为标题，带图标、按 `appearance` 设定的颜色、加载指示，以及应用无法加载或启动时的提示 |
| `manifest.webmanifest` | 浏览器安装应用时使用的名称、id、图标和颜色 |
| `nsh.<digest>.js` | DOM 运行时，已压缩（226 KB，brotli 后 62 KB） |
| `nsh.<digest>.wasm` | Rust 引擎、布局和组件，以及 Rust 应用自己的 crate。TSX 应用使用浏览器 JS；打包时只链接应用首屏导入的组件和标准模块。 |
| `nsh-<name>.<digest>.wasm` | 应用在首屏之外用到的组件、标准模块和着色器：首屏显示后在后台下载 |
| `<file>.br`、`<file>.gz` | 每个文件预先压缩的副本，供能直接发送预压缩文件的托管服务使用 |
| `nsh-syntaxes.<digest>.bin` | 代码高亮用的语法定义（bat 的语法集：0.92 MB，brotli 后 0.8 MB），代码块、`Editor` 或 `DiffView` 第一次显示某种语言的代码时下载 |
| `nsh-bindgen.<digest>.js` | 应用的 crate [在 Rust 中调用浏览器 API](#在-rust-中使用浏览器-api) 时所需的 wasm-bindgen 胶水代码，已压缩 |
| `snippets.<digest>/<crate>-<hash>/…` | 胶水代码导入的这些 crate 的 JS（`inline_js`、`module = "/js/…"`），保留 wasm-bindgen 给它们的路径 |
| `app.<digest>.js` | TSX 应用编译后的 ES 模块，由浏览器加载。 |
| `host.<digest>.js` | 页面的宿主，即 `nsh.json` 的 `web.host`（[宿主的函数](#宿主的函数)） |
| `<name>.<digest>.js` | `import()` 按需加载的 ES 模块。 |
| `assets/<path>.<digest>.<ext>` | 应用导入的每个资源，用到时才从其 URL 加载（字体在注册它们的代码运行前加载，因为文本要用它们测量：在应用启动前，或随导入它们的分块一起加载） |
| `icons/<size>.<digest>.png` | `nsh.json` 中的图标，尺寸为 32（favicon）、180（`apple-touch-icon`）、192 和 512 像素 |

`<digest>` 是文件内容 SHA-256 的前几位：文件名只在内容变化时才变化，所以新版本只会改动 `index.html` 和真正变化了的文件。默认情况下所有 URL 都是相对的，站点放在任何主机的任何目录下都能运行（`https://example.com/apps/counter/`）。页面在启动时把它们解析一次，所以应用把地址改到其他路径后，文件仍能加载。

页面在应用自己的地址下提供、文件放在 CDN 上时，用 `--asset-url` 指定 CDN 的地址：页面按这个地址引用它的每个文件，页面的 `connect-src` 也会放行它的源；CDN 要返回 `Access-Control-Allow-Origin`，因为页面会从它加载模块并发起请求。`index.html` 和 `manifest.webmanifest`（文件名不带摘要）仍然放在页面自己的地址下，应用自己的相对 URL 仍按页面地址解析（manifest 和不带它时一样按相对路径引用：页面在更深的路径下打开时，由上文的 `web.base` 让它按站点路径解析）。文件名这时都是完整的 URL，所以页面在任何路径下打开（如 `/debugger/logs/3`）都能同样加载它们：

```sh
nsh package --target web --asset-url https://cdn.example.com/debugger/
```

在自己的路径上打开的应用（[进入应用的链接](#进入应用的链接)）在 `nsh.json` 中写明站点所在的路径：

```json
{ "web": { "base": "/apps/counter/" } }
```

页面随之在 `/apps/counter/` 下引用自己的文件，应用的相对 URL 也相对于它解析，在 `https://example.com/apps/counter/sports/football` 和在 `https://example.com/apps/counter/` 一样能加载。`"base": "/"` 表示站点位于主机的根路径。`nsh package --target web --run` 在这个路径下提供站点。路径的各段由 ASCII 字母、数字、`-`、`.`、`_` 和 `~` 组成，其他字符按浏览器发送时的方式做百分号编码（`/应用/` 写作 `/%E5%BA%94%E7%94%A8/`）。

### 支持的浏览器

发布的应用需要 Safari 16.4（iOS 和 iPadOS 16.4）、Chrome 和 Edge 97、Firefox 108 及以上版本。页面通过 import map
加载模块，并使用这些版本才有的 JavaScript 内置函数（`Object.hasOwn`、`Array.prototype.findLastIndex`、
`OffscreenCanvas`）；更早的浏览器，例如 iOS 15 的 Safari 或旧版 Android 的 WebView，会显示空白页面。NSH 不为它们附带
polyfill，现代浏览器因此不必多下载任何内容。

### 运行时大小

打包时为每个应用链接一个专属的 `nsh.<digest>.wasm`：其中包含引擎，以及应用首屏导入的 `nsh/base` 组件、标准模块和着色器。应用其他页面导入的部分在首屏显示后于后台下载。应用的 crate [在 Rust 中调用浏览器 API](#在-rust-中使用浏览器-api) 时，它的 `nsh.<digest>.wasm` 包含整个运行时以及它自己的 crate。以下数据由 `nsh package --target web` 实测（MB 按 10^6 字节计）：

| 应用 | 用到的功能 | `nsh.<digest>.wasm` | gzip | Brotli |
|---|---|---|---|---|
| `examples/counter` | 基础组件 | 4.45 MB | 1.53 MB | 1.13 MB |
| `examples/gallery` | 全部组件、`zlib` 和着色器 | 6.03 MB | 1.93 MB | 1.41 MB |

#### 多个应用共用一个运行时

同一个站点上的多个应用可以共用一个运行时。打包每个应用时都加上 `--shared-runtime`（仅限 web，其他目标会忽略它）：

```sh
nsh package --target web --shared-runtime --asset-url https://cdn.example.com/nsh/
```

这时 `nsh.<digest>.wasm` 只包含引擎，每个 `nsh/base` 部分、标准模块和着色器各自是一个副模块（`nsh-<part>.<digest>.wasm`）。用同一版本 NSH 打包的应用，这些文件都相同，与在哪里打包、按什么顺序打包无关，所以每个应用可以在各自的 CI 任务里构建。从同一个位置提供它们（`--asset-url`），浏览器在整个站点只下载一次。

不加这个参数时，每个应用都有自己的运行时，只包含用到的部分，站点只有一个应用时更小。应用带有自己的 Rust 组件时使用自己的运行时，`--shared-runtime` 会对它报错。

应用自己的 Rust UI 集合也按同样的方式逐个组件链接（[只链接应用导入的组件](./rust.md#只链接应用导入的组件)）：首屏导入的组件在 `nsh.<digest>.wasm` 里，只有其他页面导入的组件随这些页面一起下载。集合的其余部分，在首屏导入了这个集合时放在 `nsh.<digest>.wasm` 里；只有之后加载的页面导入这个集合时，随这些页面一起下载。

### 部署

把目录上传到任意静态托管：CDN 后面的对象存储、Cloudflare Pages、Netlify、GitHub Pages、nginx。遵循两条规则，加载就快，更新也可靠：

| 文件 | `Cache-Control` |
|---|---|
| `index.html`、`manifest.webmanifest` | `no-cache`（每次加载都重新验证，新版本立即生效） |
| 其余所有文件 | `public, max-age=31536000, immutable` |

以 `application/wasm` 类型提供 `.wasm`（浏览器会边下载边编译），并把预压缩的副本发给支持它的浏览器：nginx 用 `brotli_static on; gzip_static on;`，Caddy 用 `file_server { precompressed br gzip }`，或使用支持 Brotli 的 CDN。用 Brotli 时运行时比 gzip 小约四分之一。`nsh package --target web --run` 就按这种方式在 `http://127.0.0.1:4173/` 上提供站点。

#### 进入应用的链接

把自己的路径显示在地址栏里的应用（`https://example.com/sports/football`）是单页应用：打开指向这类路径的链接，或在这里刷新，都会加载 `index.html`，再由应用显示路径对应的页面。托管服务把这类请求改写为 `index.html`：最后一段路径没有文件扩展名、`Accept` 头要求 `text/html` 的 `GET` 请求。文件仍用各自的 URL，应用自己的请求（`fetch` 接受 `*/*`）得到托管服务本来的应答。`nsh package --target web --run` 和开发服务器（`nsh run --target web`）都遵循这条规则；在托管服务上：

| 托管服务 | 改写方式 |
|---|---|
| nginx | `location / { try_files $uri /index.html; }` |
| Netlify | 在 `_redirects` 中写 `/*  /index.html  200`（已存在的文件照常提供） |
| Cloudflare Pages | 站点顶层没有 `404.html` 时自带 |
| GitHub Pages | 把 `index.html` 复制一份为 `404.html` |

在多段的路径上（`/sports/football`），`nsh.json` 写明站点路径时（上文的 `web.base`），页面从站点自己的路径加载它的文件；开发服务器的页面从 `/` 加载。

发布到 Web 的应用与打包的原生应用运行方式相同：以发布模式运行，具有其 `nsh.json` 声明的能力（[沙箱与能力](./sandbox-and-capabilities.md)），TSX 应用由浏览器的 JavaScript 引擎执行。当能力限制了 `network` 时，页面还会带上 Content-Security-Policy `connect-src`，其中列出声明的主机（以及页面自身的源和 `--asset-url` 的源），由浏览器自己拒绝发往其他主机的请求和重定向。导致应用无法启动的错误会显示在页面上；之后的错误输出到浏览器控制台。

#### 在严格的内容安全策略下运行

页面没有内联代码，也没有内联样式：它的脚本、样式和应用的模块都是站点里的文件，运行时自己的样式规则用就地构建的样式表加入。运行时自己生成的图片（内存中的图片、按文字颜色绘制的 `svg()`、剪贴板里的图片）是 `blob:` 和 `data:` URL，由 `img-src` 放行。服务器发送下面这样的严格策略时，页面无需改动即可运行：

```text
default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' blob: data:; base-uri 'none'
```

`nsh package` 会打印它需要的策略：

```text
✓ Packaged .nsh/out/Sports, 5.1 MB
  under a Content-Security-Policy it needs script-src 'self' 'wasm-unsafe-eval'; img-src 'self' blob: data:
```

设置了 `web.base` 时，页面用绝对路径引用自己的文件，并直接把站点的基址交给运行时，不用 `<base href>`，所以在 `base-uri 'none'` 下应用在它的每个路径上都能加载。整体加载原生模块的 TSX 应用（把 `import * as base from "nsh/base"` 当作值传递、`import(name)`）在启动时才链接它的模块，需要 `'unsafe-inline' blob:`，`nsh package` 会提示。Web 视图的桥（`window.nsh.postMessage`）也是文件；Web 视图自己的 `html` 里的脚本和 `injectedJavaScript*` 是内联的，由应用自己放行，`injectJavaScript` 需要 `'unsafe-eval'`。

### 用 iframe 嵌入

Web 上没有嵌入 API：用 `<iframe>` 嵌入已发布的应用，它的尺寸就是应用的窗口：

```html
<iframe src="https://apps.example.com/counter/" title="Counter"
        style="width: 390px; height: 844px; border: 0"></iframe>
```

## 在浏览器里开发

```sh
nsh run --target web               # Rust 应用，在它的目录里
nsh run App.tsx --target web       # TSX 应用
```

会启动开发服务器，并打印它的页面地址 `http://127.0.0.1:8790/`，在任意浏览器中打开即可。这个页面和其他开发宿主一样：运行应用的每次构建，在应用上方显示构建错误和运行时错误，并把应用的日志发送到终端。它的标签页显示 `nsh.json` 中应用的 `icon`。修改 Rust 应用的 crate 会重新构建它的运行时，已打开的页面会自动加载；TSX 的修改则就地应用（热更新）。同一网络中的手机打开 `nsh run` 在其下方打印的地址（`on this network: http://192.168.…:8790/`）即可。只要 Web 运行时存在（发行包中总是存在），`nsh dev` 也会提供同一个页面。

### 连接自己的 API 服务器

页面来自开发服务器，所以相对地址的 `fetch("/api/…")` 会发到开发服务器，得到 `404`。发布后的应用通常在站点自己的源上访问
API：用相对地址，并带上浏览器发往那里的 Cookie（见[网络](#网络)）。要在开发时以同样方式工作，在开发服务器前面放一个反向代理，
把 API 的路径转给你的后端，其余请求转给开发服务器；用固定端口启动开发服务器，然后打开代理的地址，而不是开发服务器的地址。
以 [Caddy](https://caddyserver.com) 为例：

```sh
nsh run App.tsx --target web --port 8790
caddy run --config Caddyfile --adapter caddyfile
```

```
http://127.0.0.1:8080 {
	reverse_proxy /api/* 127.0.0.1:3000   # 你的后端
	reverse_proxy 127.0.0.1:8790          # 开发服务器
}
```

任何反向代理都可以，只要它保留请求的 `Host` 头，并把 WebSocket 升级请求转给开发服务器：开发服务器只响应 IP 地址或
`localhost` 的请求，并且只接受 `Origin` 与 `Host` 一致的页面建立实时更新 WebSocket。Caddy 默认两者都满足。之后后端设置的
Cookie（包括 `HttpOnly` 的）属于代理的源，会随应用之后发往该源的请求一起发送。

`nsh test --target web` 直接打开开发服务器的页面，测试不会经过这样的代理：请改用 `open` 的
[`network` 路由](./testing-and-trace.md#模拟网络)应答应用的 API 请求。相对地址在那里按开发服务器的页面解析，
所以路由用 `*` 匹配它：`"GET */api/items"`。

## 构建本站的播放器

```sh
cargo xtask web                       # nsh.wasm、nsh.js、播放器页面，以及 website/demos/*.tsx
cargo xtask web --out target/play     # 输出到其他目录
```

输出目录包含：

| 文件 | 内容 |
|---|---|
| `gallery/nsh.<digest>.wasm` | gallery 的运行时，由 `nsh package` 为它链接，包含首屏用到的部分（约 6.0 MB，gzip 后 1.9 MB）；其他页面的组件、`zlib` 和着色器是它旁边的副模块 |
| `gallery/nsh-syntaxes.<digest>.bin` | 运行时高亮代码用的语法定义，演示第一次显示某种语言的代码时下载 |
| `nsh-playground.wasm` | 同上，另含 NSH 的 TSX 编译器，供[在线试用](#在线试用)使用（约 8 MB，gzip 后 2.4 MB） |
| `gallery/nsh.<digest>.js` | DOM 运行时（已压缩）：加载 wasm，应用批次，把输入转成事件 |
| `index.html` | 播放器页面：根据 `#<name>` 运行 `demos/<name>.js` |
| `nsh.wasm`、`nsh.js`、`browser/` | 播放器加载的运行时：引擎、DOM 运行时和浏览器宿主的模块 |
| `demos/<name>.js` | 用 `nsh build --release` 编译的各个演示：一个 ES 模块 |
| `gallery/` | 用 `nsh package --target web` 发布的示例应用 Gallery，显示在[示例应用](/zh-CN/gallery)页面 |

用任意静态服务器托管该目录即可（流式编译需要 `application/wasm` 这个 MIME 类型），然后打开 `index.html#counter`。

## 在线试用

[在线试用](/zh-CN/playground)页面可以在浏览器里编辑并运行应用：页面用 NSH 自己的 JSX 编译器（编进 `nsh-playground.wasm`，不需要 rolldown）编译 TSX，每次停止输入后立即在浏览器的 JavaScript 引擎上运行。本站每个演示都有「在线编辑」链接；「分享」会把代码直接放进链接里，不经过任何服务器存储。

链接带走的是源码。预览运行时的值留在当前页面。比如，代码里设置从零开始的计数器，即使你分享前点了几次，读者打开后也会从零开始。

打开分享链接时，编辑器优先显示链接里的源码。只要没编辑这份源码，从普通的「在线试用」入口打开就能回到原来的草稿。

在线试用的应用只有一个模块：可以导入 NSH 的模块（`nsh` 和 `nsh/*`），但不能导入其他文件或包。`console.log` 的输出和错误显示在手机下方。

编译器也是一个 Rust 函数：`nsh_bundler::compile_module(name, source, ui_sets)`，不开启该 crate 的 `bundle` 特性也能使用。

## 嵌入到页面

Rust 应用以发布后的站点嵌入，放在 [iframe](#用-iframe-嵌入) 里。对 TSX 而言，`nsh.js` 是一个 ES 模块。`createPlayer` 把运行时加载进一个容器，`runModule(url)` 在浏览器的 JavaScript 引擎上、在应用自己的 realm 里启动 `nsh build` 写出的应用包（`bundle.js`，一个 ES 模块），替换之前运行的应用。它返回一个 Promise：模块加载完成后 resolve；应用因错误停止时以该错误 reject，播放器同时通过 `onError` 报告这个错误：

```js
import { createPlayer } from "./nsh.js";

const player = await createPlayer(document.querySelector("#phone"), {
  wasm: "./nsh.wasm",
  assetBase: "./assets/",   // `asset:/…` URI（导入的图片）从这里加载
  // dark: true,            // 强制外观；不设置时跟随系统
  // idiom: "phone",        // 强制 "phone"、"pad" 或 "desktop"；不设置时由指针和尺寸决定
  // history: false,        // 页面和对话框是否作为浏览器历史记录；默认只在应用占据整个页面时开启，iframe 里不开启
  // dialogs: "viewport",   // Dialog 和 AlertDialog 覆盖整个浏览器窗口；默认覆盖容器
  // overlays: "viewport",  // Popover、菜单、提示等锚定浮层显示在整个浏览器窗口之上；默认在容器内
  // embedded: true,        // 应用不处理的滑动会滚动页面；默认只在 iframe 里开启
  // uiScale: 1.25,         // 页面对应用的界面缩放（0.5 到 3）；默认 1
});
await player.runModule(new URL("./bundle.js", location.href).href);
```

`assets`（从 `asset:/` 路径到 URL 的映射）可代替 `assetBase`，`readAsset(uri)` 返回引擎需要立即读取的资源（字体）的字节，或 `null`，`data` 把运行时第一次需要时才下载的文件映射到 URL（`syntaxes`：`nsh-syntaxes.<digest>.bin`；默认是 `nsh.js` 旁边的 `nsh-<name>.bin`），`glue` 是 crate [在 Rust 中调用浏览器 API](#在-rust-中使用浏览器-api) 的运行时的 wasm-bindgen 胶水代码的 URL（`nsh-bindgen.<digest>.js`），播放器会随运行时一起加载它；`player.runModule(url, { capabilities, appId })` 在应用声明的能力（它的 `capabilities.json`）下运行应用，并把它的存储保存在 `nsh.json` 的 id 之下（没有 id 时保存在页面路径之下）。这些选项和应用图片里的相对 URL 都相对于创建播放器时页面的 URL 解析，给了 `baseURL`（站点的基址）时相对于它（`player.baseURL`），所以页面把地址改到其他目录后，它们仍能加载。`nsh package --target web` 写出的页面都用到了。

`runModule(url, { chunks })` 还可以指定[拆分 bundle](#拆分-bundle) 的 chunk 所在位置；`runModule(url, { params })` 指定应用的 `host.params`：页面已经为应用准备好的 JSON 对象，比如首屏的数据。`nsh package --target web` 写出的页面里如果有 `<script type="application/json" id="nsh-params">`，就把它的 JSON 传给应用，这样提供页面的服务器可以随页面把数据交给应用，应用直接显示，不必再请求一次。参数和页面的[宿主](#宿主的函数)一起使用：应用的 `host.call` 照样交给 `createPlayer` 的 `host` 回答。

`player.runSource(code, { name, sourceMap, capabilities, appId })` 运行以源码文本给出的 ES 模块，选项相同。使用 `nsh-playground.wasm` 时，`player.compileAndRun(tsx, name, options)` 会先编译 TSX，再用 `runSource` 的选项运行，结果是编译错误或 `null`；`player.compile(tsx)` 返回 `{ code }` 或 `{ error }`。

容器的尺寸就是应用的窗口（`windowSize()`），调整容器大小会同步调整应用。`player.setDark(true)` 可在运行时切换外观，应用通过 `colorScheme()` 和 `dark:` 类感知到变化；`player.setUiScale(1.25)` 设置[界面缩放](./device-and-environment.md#界面缩放)。

应用的生命周期就是页面的生命周期。监听退出请求的应用（`Application.on("quitRequest")`，见
[退出](../modules/nsh-desktop.md#退出)）在用户离开嵌入它的页面时会被询问，浏览器可能询问用户是否离开；页面离开时它的
`quit` listener 会运行。想自己掌管离开的页面在不含 `"application": true` 的能力下运行应用
（`runModule(url, { capabilities })`）：用户离开时不会询问应用，页面离开时它的 `quit` listener 仍会运行。

Dialog、Sheet 和 AlertDialog 默认覆盖容器。设置 `dialogs: "viewport"` 后，它们像页面自己的模态对话框一样覆盖整个浏览器窗口，应用的窗口仍是容器：`Dialog` 按窗口的尺寸和安全区域布局，从窗口底边滑入，背景覆盖整个页面，在它上面滚动鼠标滚轮时页面保持不动。对话框显示在浏览器的顶层（Chrome 114、Safari 17、Firefox 125 及更新版本），所以无论容器在页面的什么位置，它都在页面其他内容之上；更早的浏览器里它覆盖容器。

Popover、菜单、提示、`Select` 和 `Combobox` 的列表、编辑器的联想列表，以及其他所有锚定在元素上的浮层（`<Overlay anchor>`）默认显示在容器内。页面只给应用布局中的一小块时，比如 250 像素高的短评发布框里有一个 360 像素高的话题选择层，可以设置 `overlays: "viewport"`：浮层改为显示在整个浏览器窗口之上，不再被容器裁掉。它们按窗口（而不是容器）的边缘和安全区域定位和翻转，页面滚动或容器移动时跟随锚点，点击页面上浮层之外的任何地方会像在应用里点击一样关闭它们。在浮层上的点击、键盘焦点和 Escape 行为不变，覆盖窗口的对话框仍在它们之上，所以设置 `overlays: "viewport"` 的页面也要设置 `dialogs: "viewport"`。浮层显示在浏览器的顶层（Chrome 114、Safari 17、Firefox 125 及更新版本）；更早的浏览器里它们留在容器内。没有锚点的浮层（`fixed` 视图、底部面板的背景等）留在容器内。

应用占据整个页面时，只有它的滚动视图可以平移，下面的页面不会滚动、缩放或下拉刷新。页面只把一部分区域留给应用时（比如文章里的一张卡片），设置 `embedded: true`。iframe 里的播放器默认就是这样。这时在按钮等不滚动的视图上，应用不处理的滑动会滚动页面，页面也保留自己的回弹和下拉刷新。点按和应用自己的滚动视图不受影响。设置 `embedded: false` 时，iframe 里的播放器会像应用占据整个页面时一样，自己处理所有滑动。`embedded` 不改变 `history`，所以只把一部分区域留给应用的页面通常也设置 `history: false`。

## 宿主的函数

在 Web 上，页面就是应用的宿主：它应答 [`host`](../modules/nsh.md#host) 的 `host.call(name, args)`，接收它的 `host.post(name, args)`，并发送 `host.on` 监听的事件。`createPlayer` 的 `host` 是一个对象，它的 `call(name, args)` 返回结果或结果的 Promise；抛出异常或 Promise 被拒绝时，应用的调用以错误消息被拒绝。它可选的 `post(name, args)` 接收应用的投递；没有 `post` 时，投递交给 `call`。投递没有回答：它的结果、抛出的异常或被拒绝的 Promise 都留在页面里。`player.hostEvent(event, payload)` 发送一个带 JSON 数据的事件（数据不是 JSON 时抛出异常）。传入 `host` 后，`host.available()` 为 `true`。

```js
const player = await createPlayer(container, {
  wasm: "./nsh.wasm",
  host: {
    async call(name, args) {
      if (name === "user.info") return { name: "Ada" };
      throw new Error(`no host function ${name}`);
    },
    post(name, args) {
      if (name === "analytics") navigator.sendBeacon("/analytics", JSON.stringify(args));
    },
  },
});
player.hostEvent("theme", { dark: true });
```

发布的应用从 `nsh.json` 得到宿主：`web.host` 指向应用目录内的一个 JS 模块（路径相对于 `nsh.json`），它导出 `createHost(player)`。`nsh package --target web` 把它以 `host.<digest>.js` 复制进站点，页面在应用启动前用播放器调用 `createHost`；它返回（或 resolve）的对象就是播放器的 `host`，必须带 `call` 函数，否则页面显示应用无法加载。`createHost` 拿到的播放器从此可以发送事件，也可以注册页面的[原生组件](./native-components.md#在网页上注册javascript)（`player.registerComponent`）：

```json
{
  "capabilities": {
    "host": ["user.*"]
  },
  "web": { "host": "./host.js", "connect": ["api.example.com"] }
}
```

```js
// host.js
const post = (url) => (args) =>
  fetch(url, { method: "POST", body: JSON.stringify(args) }).then((r) => r.json());

// 应用可以调用的函数，按完整名字登记。
const functions = new Map([
  ["user.info", post("https://api.example.com/user/info")],
  ["user.settings", post("https://api.example.com/user/settings")],
]);

export async function createHost(player) {
  addEventListener("online", () => player.hostEvent("online", {}));
  return {
    call(name, args) {
      const f = functions.get(name);
      if (!f) throw new Error(`no host function ${name}`);
      return f(args);
    },
  };
}
```

宿主按原样的名字在自己的函数表里查找（如上），URL 和路径由宿主自己决定：`capabilities.host` 按名字开头授权（`user.*`），宿主若把名字拼成路径，就可能访问到授权之外的地址。运行时只放行由 `A`–`Z`、`a`–`z`、`0`–`9`、`_`、`.`、`:`、`-` 组成、长度 1 到 128 且不含 `..` 的名字，其他名字的调用直接 reject。前缀授权以分隔符结尾（`bridge.*`）：`bridge*` 也会匹配 `bridgeAdmin`。

应用运行之前发送的事件（比如 `createHost` 里发送的）会在应用启动后立即按顺序送达，应用顶层注册的 `host.on` 监听器能收到它们。监听器注册之前发送的事件不会补发给它：应用通过调用（`host.call("user.info")`）读取启动时的状态，再通过事件跟进变化。

宿主模块运行在应用的页面里，与应用共用页面的 Content-Security-Policy：应用的能力限制了 `network` 时，页面的 `connect-src` 包含页面自身的源、`--asset-url` 的源、`capabilities.network` 列出的主机和 `web.connect` 列出的主机。`web.connect` 列出宿主模块自己的请求（`fetch`、`XMLHttpRequest`、`WebSocket`）访问的主机，写法与 `capabilities.network.hosts` 的模式相同（`api.example.com`、`*.example.com`、`"*"`），如上面的 `api.example.com`；应用自己的请求仍按它的 `capabilities` 检查。

模块按原样复制，所以它通过绝对 URL 导入其他代码。应用调用的每个函数仍需在 `host` [能力](./sandbox-and-capabilities.md)中声明。`nsh run --target web` 在开发页面上运行它，`nsh test` 会为测试打开的每个应用运行同一个模块，无界面运行或在浏览器中（`--target web`）都一样，从而一起测试应用和它的宿主（[测试](./testing-and-trace.md#页面的宿主)）。

## 浏览器作为平台

`platform.os` 为 `"web"`。浏览器所在设备的类型决定应用的行为，即 `platform.idiom`：

- `"desktop"`：有鼠标（能悬停的精确指针），且容器宽度至少 600 点。此时 `platform.desktop` 为 `true`，`platform.select` 选 `desktop`，`desktop={{…}}` 属性生效。
- `"pad"`：短边至少 600 点的触摸屏；其余为 `"phone"`。两者都属于移动端：`platform.select` 选 `mobile`。

界面风格在应用启动时确定，运行期间不变，与其他平台一致；变窄的桌面窗口仍是桌面，按自己的 `windowSize()` 布局。`web={{…}}` 属性、`platform.select({ web })` 和 `web:` 类只在浏览器中生效；`ios={{…}}`、`native` 和 `ios:` 在浏览器中不生效。

环境的其余部分由页面报告，并随时更新：

| 值 | 来自浏览器的 |
|---|---|
| 区域设置（`Intl` 的默认值） | `navigator.languages[0]` |
| 时区（`Date` 的本地时间、`Intl` 默认的 `timeZone`） | 浏览器的时区（`Intl.DateTimeFormat().resolvedOptions().timeZone`），包括夏令时 |
| 布局方向（`rtl:` / `ltr:`） | 设置了 `<html dir>` 时取它，否则取区域设置的书写方向 |
| `reduceMotion()` | `prefers-reduced-motion` |
| `fontScale()` | 根元素字号 / 16 px（浏览器的文字大小设置） |
| `pixelRatio()` | `devicePixelRatio`（随缩放和屏幕变化） |
| `colorScheme()` | `prefers-color-scheme` |
| `accentColor()` | 浅色和深色下的 `AccentColor` 系统颜色，浏览器没有时为 `null` |
| `safeArea()` | 与容器重叠部分的 `env(safe-area-inset-*)`（手机上 `viewport-fit=cover` 的页面） |
| `keyboardFrame()` | 屏幕键盘遮住容器的高度（`visualViewport`） |

`platform.version` 为 `"0.0"`，`screenReaderEnabled()` 始终为 `false`（浏览器不提供这一信息）。页面周围的栏属于浏览器；页面的 [`statusBar`](../modules/nsh-base.md#status-bar) 用于手机。

## 网络

`fetch`（包括流、`AbortController` 和 `FormData`）以及 `<Image>` 的 URL 都走浏览器自己的网络栈，在此之前 NSH 已按应用的[能力声明](./sandbox-and-capabilities.md)做过检查。请求是浏览器发出的，所以遵循浏览器的规则：

- **相对 URL**：`fetch`（参数为字符串或 `URL` 时）和应用的图片、视频、声音里的相对 URL 相对于应用启动时页面的 URL 解析，站点有 `web.base` 时相对于它：发布出去的应用用 `fetch("/api/items")` 就能访问自己的接口，`<Image src="/photos/a.jpg" />` 从自己的服务器加载。链接的 `href` 和 Web 视图的 `url` 在站点有 `web.base` 时也相对于它解析，否则相对于页面当前的地址。（原生平台没有页面，仍需使用绝对 URL。）
- **CORS。** 发往页面所在源以外的请求，只有对方服务器允许页面的源（`Access-Control-Allow-Origin`）才会成功，否则 `fetch` 以网络错误拒绝。只能读到服务器公开的响应头。
- **Cookie**（以及 HTTP 认证信息）只发送给页面自己的源（`credentials: "same-origin"`），浏览器禁止的请求头（`Cookie`、`User-Agent`、`Host` 等）会被丢弃。
- **重定向**由浏览器跟随。不应跟随重定向的请求遇到重定向时会失败：`redirect: "manual"` 和 `"error"`，以及能力声明限制了 `network` 的应用发出的请求（NSH 要逐跳检查，而浏览器在跟随之前不会透露重定向的目标）。
- 作为 `ReadableStream` 的**请求体**会先收齐再一次发出；响应体则随到随读，以流的形式交给应用。

## 拆分 bundle

Web 应用不必在第一个界面出现之前下载全部代码。Rust 应用按组件拆分（[Rust 应用](#rust-应用)）。`nsh package --target web` 以拆分方式发布 TSX 应用：每个 chunk 写成 `<name>.<digest>.js`，由页面把 chunk 映射到这些文件。要自己拆分 bundle，可以用 `nsh build --split`，它把 `import()` 加载的模块放进各自的 chunk，放在 `bundle.js` 旁边：

```sh
nsh build --release --split -o site/app
# bundle.js        应用到第一个界面为止的代码
# Screen.js        import("./Screen") 以及只有它用到的代码
# detail.js        两个 chunk 共用的代码（如果有，由打包器生成）
```

第一次 `import("./Screen")` 会一次性下载 `Screen.js` 和它导入的 chunk，然后执行它们；之后再导入会立即兑现。页面负责告诉运行时 chunk 在哪里：默认在应用包旁边，也可以为每个 chunk 指定一个 URL，例如带内容摘要的文件名，便于 CDN 永久缓存：

```js
await player.runModule(entry, {
  chunks: { "Screen.js": "/app.3f2a9c.js", "detail.js": "/app.81bb07.js" },
});
```

无法下载的 chunk 会让 `import()` 以一个指明该 chunk 的 `TypeError` 拒绝；下一次 `import()` 会重新尝试。chunk 名称是 bundle 中固定的文件名：应用无法让页面下载其他任何东西。

[示例应用](/zh-CN/gallery)就是这样加载每个演示的：`lazy`（位于 `examples/gallery/ui.tsx`）生成一个组件，它在第一次渲染时开始导入，导入完成前显示占位内容，之后渲染导入的组件。首次加载只有索引和最先显示的演示；演示导入的字体随该演示的 chunk 一起加载。原生构建包含所有模块，因此导入会立即完成：

```tsx
const Stocks = lazy(() => import("./demos/Stocks").then((m) => m.Stocks));
```

### Rust 应用

Rust 应用（`nsh.json` 的 `"root"`）按名字创建组件来按需加载一个界面：用 `ComponentElement::<C>::by_name(props)` 代替 `c()`。
在 Web 上，这个组件的代码以及只有它用到的代码是单独的模块，在第一次创建这个组件时才下载；在此之前它不显示任何内容，下载后带着传给它的
props 和事件处理函数出现。它和第一个界面共用的代码留在 `nsh.wasm` 里。在其他平台上，`by_name` 和 `c()` 一样创建组件。

Rust Web 应用也能按需加载 `nsh/base` 的基础控件。例如，按名字创建的 `Button` 在首次使用时才下载。
只显示文字的应用会排除用不到的控件。`Accordion` 和 `AccordionItem` 等配套控件会一起加载。

这也适用于应用自己的 UI 集合里、由 `#[native_module]` 函数用单独语句注册的组件
（[只链接应用导入的组件](./rust.md#只链接应用导入的组件)）。应用同时按类型创建的组件留在 `nsh.wasm` 里。应用自己的界面通常是更大的一块，
因为它按类型创建的组件会随它一起下载：

```rust
#[native_module("tasks/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.register::<TaskNotes>(); // 单独一条语句
}

// 任务页面上：备注以及其中的富文本编辑器，在第一次打开任务时才下载。
view().child(ComponentElement::<TaskNotes>::by_name(()).flex_1())
```

`nsh package --target web -v` 会列出按需加载的部分，以及留在 `nsh.wasm` 里的部分。

## 搜索引擎

用 `nsh package --target web` 发布的站点可以被搜索引擎收录，也能生成链接预览：视图带有文档结构，栈中的每个页面都有自己的 URL，每个页面设置文档的标题和描述。应用仍是同一个应用：同样的代码在手机和桌面上绘制同样的界面。

### 标题、段落和链接

在 Web 上，每个视图都绘制成它的属性所表明的 HTML 元素（[页面的标记](../elements/index.md#页面的标记)）：`role="header"` 是对应 `accessibilityLevel` 级别的标题，带 `href` 的 [`Link`](../elements/link.md) 是链接，其余元素用 `web={{ element }}` 指定。元素保留视图的布局、样式和事件，因此页面的外观和行为不变，而它的标记读起来就是一篇文档：

```tsx
<View web={{ element: "article" }}>
  <Text role="header" accessibilityLevel={1}>{note.title}</Text>
  <Text web={{ element: "time" }}>{note.date}</Text>
  <Each of={note.body}>{(paragraph) => <Text web={{ element: "p" }}>{paragraph()}</Text>}</Each>
  <Link href="/" openWith="app" onOpen={() => nav.pop()}>
    <Text>All notes</Text>
  </Link>
</View>
```

按压链接触发的是应用的 `onOpen`，应用照常导航；爬虫跟随 `href`，按住修饰键点击或用鼠标中键点击时在新标签页中打开它；右键点击显示浏览器的链接菜单（在新标签页中打开、复制链接），除非链接自己用 `onContextMenu` 监听，或者它位于 `ContextMenu` 的触发器内：触发器内的任何内容都会显示触发器的菜单，和其他平台一样。外层用 `onContextMenu` 监听的视图或页面会把链接的菜单留给浏览器。

### 标题和描述

[`nsh/web`](../modules/nsh-web.md) 的 `Head` 在挂载期间设置页面的 `<head>`：标题、描述、规范 URL、语言、更多 `<meta>`（Open Graph、Twitter 卡片、`robots`）以及结构化数据。每个页面放一个 head，描述正在显示的页面；最后挂载的 head 设置的内容生效：

```tsx
import { Head } from "nsh/web";

<NavPage title={note.title} header={<SiteHeader />}>
  <Head
    title={`${note.title} · Market Notes`}
    description={note.summary}
    canonical={`/notes/${note.slug}`}
    jsonLd={{ "@context": "https://schema.org", "@type": "Article", headline: note.title }}
  />
  …
</NavPage>
```

页面标题来自已挂载的 `Head`；没有 head 设置标题时，Rust 应用根窗口的标题（nsh.json `window.title` 或根组件的 `WindowAttributes` 标题）作为标签页标题。空标题让页面恢复它自己的 `<title>`。Web 只有应用的唯一表面，没有应用自己的窗口：`currentWindow()` 就是这个表面，它的标题就是页面标题；TSX 仍用 `<Head title>`（或 nsh.json 的 `window.title`）设置页面标题，而不是 `currentWindow().set({ title })`。浏览器历史的每一条记录都保留它的页面当时的标题，所以标题要和它所属的页面或地址在同一轮里设置。

```rust
use nsh_core::{desktop::WindowAttributes, element::desktop::main_window};

fn show_title(title: &str) {
    let mut attributes = WindowAttributes::default();
    attributes.title = Some(format!("{title} · Market Notes"));
    main_window().set(attributes);
}
```

## 限制

下列内容由浏览器决定，Web 后端遵循它：

- **其他网站的 Web 视图**：`WebView` 是一个 `<iframe>`。内联 HTML（`html`）功能完整：`onMessage`、`postMessage`、`injectJavaScript`、注入脚本和加载事件都可用（它在独立的源中运行，与所在页面隔离）。其他网站的页面只有 `postMessage` 和加载事件，事件中的 URL 是传入的那个：浏览器不向外层页面透露它的导航、标题、历史和错误，`userAgent` 也无法设置。
- **自动播放的有声视频**：`Video` 是一个 `<video>`，支持全部属性和事件，但浏览器只在用户操作之后才允许有声视频开始播放（静音视频可以自动播放）。
- **原生组件**：页面用 `player.registerComponent` 按名称注册（见[在网页上注册](./native-components.md#在网页上注册javascript)）；没有注册的名称视图保持为空，并在控制台给出警告。
- **平台服务**：读取剪贴板（`Clipboard.readText`，`hasText` 也一样）需要安全上下文（HTTPS），并可能询问用户。图片不报告 `onProgress`。
- **文本整形细节**：换行规则只是 UAX #14 的一个子集（空格、CJK、连字符，以及 CJK 标点的避头尾规则：`。`、`，`、`」` 这类收尾标点不放在行首，`（`、`「` 这类开头标点不放在行尾），没有自动断词，除段落方向外也不做双向重排。

播放器和开发服务器以开发模式运行应用，发布的应用以发布模式运行。两者都在浏览器的 JavaScript 引擎上、在应用自己的 realm 里运行 TSX 应用的代码。

## 另请参阅

- [托管站点](./packaging.md#host-the-site)
- [打包](./packaging.md)：`nsh package` 的其他目标。
- [架构](./architecture.md)：Web 版复用的引擎、核心和挂载批次。
- [测试](./testing-and-trace.md)：`nsh test` 以近似的文本引擎无界面地运行同一个引擎。
