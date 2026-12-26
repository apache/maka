---
title: 开发服务器与调试
description: 用 nsh run 和 nsh dev 运行 TSX 和 Rust 应用，连接模拟器、Android 模拟器和真机，并使用重新构建、模块热替换、日志、错误浮层和经 source map 映射的调用栈。
order: 20
group: tools
---

# 开发服务器与调试

开发期间，NSH 会在每次保存时构建应用。Rust 应用（`nsh.json` 写明 `"root"`）构建成它自己的 runner，由 `nsh run` 启动；修改它的
crate 会重新构建并重启应用。TSX 应用则推送给所有已连接的宿主，宿主就地更新。有两条命令可以做到这一点：

- `nsh run` 构建应用 **并且** 启动它：macOS 上的 AppKit 窗口、Linux 上的 GTK 窗口、Windows 上的 Win32 窗口、iOS 模拟器、
  Android 真机或模拟器，或者一个浏览器页面。对 TSX，它还会启动开发服务器，由开发宿主连接。
- `nsh dev --server-only` 为 TSX 启动开发服务器，宿主由你自己启动：集成了开发版 SDK 的自有应用、网络中的某台设备，或同时连接多个宿主。

```sh
# Rust 应用，在它的目录里
nsh run                             # AppKit window (macOS); GTK window (Linux); Win32 window (Windows)
nsh run --target ios                # iOS simulator
nsh run --target android            # Android device or emulator

# TSX 应用
nsh run App.tsx                     # AppKit window (macOS); GTK window (Linux); Win32 window (Windows)
nsh run App.tsx --target macos      # AppKit window (macOS)
nsh run App.tsx --target ios        # iOS simulator
nsh run App.tsx --target android    # Android device or emulator
nsh dev App.tsx --server-only       # server only
```

`nsh dev` 默认也打开原生宿主；移动端需要指定 `--target ios` 或 `--target android`。

## `nsh run`

| 参数 | 说明 |
|---|---|
| `--target <macos \| linux \| windows \| ios \| android \| gpui \| web \| catalyst>` | 在哪里运行。macOS 上默认 `macos`（AppKit 窗口），Linux 上默认 `linux`，Windows 上默认 `windows`。Rust 应用可以在除 `gpui` 之外的所有目标上运行；GPUI 应用嵌入它的根组件（[GPUI](./gpui.md)）。 |
| `--device <name, UDID or serial>` | 要使用的 iOS 模拟器，按名称或 UDID 指定。默认：已启动的那个，否则使用最新的 iPhone（会自动为你启动）。配合 `--target android`：要使用的设备或模拟器，按序列号（`adb devices` 列出的那个）指定。默认：`ANDROID_SERIAL` 指定的那台，否则第一台。 |
| `--port <port>` | 开发服务器端口，并替换该端口上之前的 NSH 会话。默认使用此应用上次的端口并替换它之前的会话，否则使用从 8790 起第一个空闲端口。 |
| `--release` | 提供 TSX 的 release 构建（压缩、无调试信息、无热更新）。 |
| `--trace` | 在宿主上记录每次提交（commit）的耗时（TSX 应用）。 |

各个目标的行为：

- **`macos`**（macOS）在一个 1200×800 的窗口中以桌面应用的形式运行 AppKit 开发宿主。停止 `nsh run`（Ctrl-C 或 `kill`）会关闭它，关闭窗口也会结束
  `nsh run`；Cmd+R 重新加载最新构建。
  需要 macOS 14 及以上（[macOS](./macos.md)）。
- **`linux`**（Linux）在一个 390×844 的窗口中运行 GTK 开发宿主，行为相同：Ctrl-C 会关闭它，关闭窗口也会结束 `nsh run`。
  需要 GTK 4.14 及以上（[Linux](./linux.md)）。
- **`windows`**（Windows）在一个 1200×800 的窗口中运行 Win32 开发宿主，行为相同；即使关闭控制台，宿主也不会比 `nsh run`
  活得更久。需要 Windows 10 1809 及以上（[Windows](./windows.md)）。
- **`ios`** 将开发宿主安装到模拟器中，启动它并指向开发服务器，然后持续监听。模拟器与 Mac 共享网络，因此宿主通过
  `127.0.0.1` 即可访问服务器；已配对的 iPhone 或 iPad（`--device`，用 `--sign` 和 `--profile` 签名）通过 Mac 的局域网地址访问，
  Mac 没有局域网地址时，经 USB 线走设备的 CoreDevice 隧道访问。停止 `nsh run`（Ctrl-C）会关闭宿主，否则它会接入下一次会话。需要 Xcode。
- **`android`** 安装开发宿主 APK（运行时或清单有变化时会重新构建），执行 `adb reverse tcp:<port> tcp:<port>`，使设备
  自己的 `127.0.0.1` 能访问到服务器，然后启动它。支持模拟器或 USB 连接的设备。需要 Android SDK（`ANDROID_HOME`）。
  `nsh run` 结束时（包括 Ctrl-C）会停止宿主并移除这条端口转发，因此该宿主不会接入下一次会话。

**开发工具：**`catalyst`（macOS）以 Mac Catalyst 应用的形式运行 iOS 开发宿主，仅在确有需要时使用：检查 Catalyst 特有的行为，或在 Mac Catalyst 应用中嵌入 NSH。它和 `macos` 一样随 `nsh run` 启动和停止。

无论 `nsh run` 怎样结束，都会停掉它启动的宿主：关闭 macOS、Linux 或 Windows 宿主，结束模拟器里的开发宿主，强制停止设备上的宿主，或者退出 Catalyst 应用。

对 Rust 应用，每个目标都运行应用自己的、用它的 crate 构建的 runner：桌面平台直接运行 debug 构建，输出显示在终端；iOS 和 Android
安装它的一个包。对 TSX，这些宿主是通用的：服务器发来的任何 NSH 应用都能运行，因此不需要为每个应用单独构建宿主（带有自己 crate
的应用会得到用它构建的宿主）。

开发宿主仍以应用的身份运行：它从 `nsh.json` 取应用的 `id`、`name` 和 `icon`，主屏幕、启动器、Dock 和应用切换器显示的都是这个应用，
它存下的内容也都归在应用自己的 id 下。在 iOS 和 Android 上，宿主以应用的 id 安装（Android 上和打包时一样转换成包名），带着应用的名称和
该平台的 `icon`；其中任何一项变了，宿主都会重新安装。它的钥匙串项（iOS）、数据和权限属于这个 id，两个应用不会共用，宿主更新时也会保留。
`nsh.json` 里没有 `id` 的应用运行在共用的宿主 `com.longbridge.nsh.host` 中，名为 NshDev；没写 `name` 或 `icon` 时宿主沿用 NSH
自己的，图标文件读不了只会警告，不会报错。macOS 和 Windows 宿主没有应用包，同样显示应用的名称和图标。`nsh test` 让测试打开的所有
应用都在共用宿主中运行；`--target catalyst` 保留共用身份，以免和应用的 Mac 包冲突。

## `nsh dev`

```sh
nsh dev App.tsx --server-only
```

```text
✓ Built App.tsx (3.2 KB js, 9.8 KB bytecode, 21ms)
→ dev server ws://127.0.0.1:8790/ws
  devices on this network: ws://192.168.1.20:8790/ws
```

| 参数 | 说明 |
|---|---|
| `--port <port>` | 开发服务器端口。规则与 `nsh run` 相同；使用 `--server-only` 时默认 8790，并替换该端口上之前的 NSH 会话。 |
| `--host <ipv4>` | 绑定的 IPv4 地址。`--server-only` 以及 `--target ios`、`android`、`web` 默认绑定 `0.0.0.0`，本机目标默认绑定 `127.0.0.1`。使用 `--target android` 时仅支持 `127.0.0.1` 和 `0.0.0.0`（`adb reverse` 转发到本机 `127.0.0.1`）。 |
| `--release` | 提供 release 构建。 |

默认情况下，`nsh dev --server-only` 监听这台电脑的所有地址（`0.0.0.0`），网络中的手机和其他电脑都可以连接。`nsh run` 和 `nsh dev` 在这台电脑上启动宿主
（窗口、终端、Catalyst）时默认监听 `127.0.0.1`；使用 `--target ios`、`android` 或 `web` 时与 `--server-only` 一样默认监听所有地址。传入 `--host <ipv4>` 可覆盖绑定地址，例如 `nsh dev App.tsx --server-only --host 127.0.0.1` 让 `--server-only` 仅监听本机回环地址。

将宿主连接到打印出的 URL：

- **你自己的 iOS 应用**，链接 `NativeShellDev.xcframework`：
  `try app.connectDevServer(URL(string: "ws://192.168.1.20:8790/ws")!)`。参见[嵌入 iOS 应用](./ios.md)。
- **你自己的 Android 应用**，使用 `nsh-dev.aar`：`nsh.connectDevServer("ws://192.168.1.20:8790/ws")`，或者执行
  `adb reverse tcp:8790 tcp:8790` 后使用 `ws://127.0.0.1:8790/ws`。参见[嵌入 Android 应用](./android.md)。

可以同时连接任意数量的宿主；每次构建都会发给所有宿主。后连接的宿主会立即收到当前构建。无法运行该应用的宿主（缺少应用导入的某个
UI 集，例如为另一个应用构建的开发宿主）不会收到构建：它会在屏幕上说明原因，终端也会打印一行 `warn`，给出安装该应用宿主的命令。

> [!NOTE]
> 局域网中的设备需要能通过开发服务器端口访问你的电脑：处于同一网络，中间没有防火墙。资源也通过同一端口
> 以普通 HTTP 提供：应用导入的文件，以及应用目录中隐藏目录以外的图片、字体、音频和视频。应用的源代码和配置（`nsh.json`、
> `.env`）留在你的电脑上。WebSocket 接受开发宿主和开发服务器自己的网页。

## 由你决定何时重新加载

保存代码不会打断正在使用的应用。第一个构建到达后直接运行；之后宿主会保留每个新构建，并在窗口顶部显示一个小的
**Update ready · Reload** 按钮。点击它，或按 Cmd+R（Linux 和 Windows 上是 Ctrl+R），应用最新的构建：能套用到当前运行版本时
用热更新（见下文），否则加载整个 bundle。重新加载前的多次保存只合并成一个提示，使用最新构建；因此你或 agent 修改代码时，
表单里正在输入的内容不会丢失。构建错误仍会立即显示[错误浮层](#错误浮层)，应用继续运行上一个成功的构建。

测试会话会立即应用每个构建：`nsh test` 运行自己的会话；`nsh test --attach` 驱动的宿主会在每一步之前先应用等待中的构建。桌面宿主
（macOS、Linux、Windows 和 GPUI 后端）会先询问；iOS、Android、Web 和终端宿主仍在构建到达时直接应用。

想让桌面宿主也在构建到达时直接应用，运行时加上 `--auto-reload`（或设置 `NSH_AUTO_RELOAD=1`）：`nsh run --auto-reload`、
`nsh dev --auto-reload`。这时不再显示提示，修改应用的 Rust 代码也会立即重启应用。它默认关闭；适合快速调整布局，或在提示无法点到时
作为退路。

## 修改 Rust 代码

Rust 需要编译：修改应用的 crate，或它以路径依赖的 crate，会重新构建应用。连接着会先询问的宿主时，`nsh run` 在后台构建新代码，
正在运行的应用保持打开、可以继续使用；构建完成后宿主显示同样的 **Update ready · Reload** 提示，重新加载时用新代码重启应用。
构建错误会打印在终端并显示在应用里，应用继续运行；下一次能编译通过的保存会再次提示重新加载。没有这样的宿主时，`nsh run`
在代码变更后直接重启应用。重启后应用的状态从头开始；需要在重启后保留的内容请放进[存储](../modules/nsh.md#storage)。在同时有
TSX 和 Rust 的应用中，修改 TSX 仍是热更新（见下文）。

## 模块热替换

TSX 的开发构建为每个源文件保留一个模块。保存时，NSH 重新构建，把各模块与上一次成功的构建比较，然后只发送包含变更模块的
**补丁**。宿主在远不到一毫秒的时间内就地应用补丁；从保存文件到看到变化大约需要 120 ms。

对你的应用来说，会发生这些事：

- **只有你编辑过的组件会重新渲染。** 每个顶层组件（返回 JSX 的首字母大写函数）都被包裹在一个稳定的代理中。当它的代码
  （或它可能用到的、所在模块的其余代码）发生变化时，它的实例会用新代码重新渲染；代码没有变化的组件则保留其实例，以及
  其中的 signal 和状态。修改一个按钮的样式，屏幕会停留在原处，输入框文本和滚动位置都不变。
- **正在输入的输入框保留焦点。** 它所在的组件重新渲染后，输入框仍有焦点，光标位置不变，手机上的键盘也不收起。
  保存在组件外的 signal 里的文本同样保留。`Editor` 和 `RichEditor` 只保留焦点，不保留光标位置；在浏览器中，只有当浏览器
  窗口处于活动状态时，输入框才会保留焦点。
- **变化的模块会重新运行**，导入了变化模块且自身无法接收该更新的模块也会重新运行，一直到入口为止。因此模块级代码会
  重新运行，但下面这些会保留状态：
- **顶层 signal 和导航栈保留状态。** 在模块顶层用 `signal(…)` 或 `createNavStack(…)` 创建的 `const`，只要初始化表达式不变，
  编辑后仍保留原值（导航栈保留它的页面）。想重新开始，就改一下初始化表达式（比如 `signal(0)` 改成 `signal(10)`）。
- **顶层的 `context()` 对象保持同一身份**，只采用新的默认值，因此位于不同模块的 provider 和 consumer 依然能对应上。
- **顶层的 `effect`、`computed` 和 `resource` 会重新创建。** 旧的 `effect` 在模块重新运行前结束。旧的 `computed` 和
  `resource` 只有在还被读取时才继续运行，比如你没有编辑的组件还在用它。在 Web 上，旧的都会继续运行，直到你刷新页面。
- **编辑入口时，应用保持挂载。** `mount(App)`（或 `mount(() => <App />)`）用同一个组件再次运行时，会保留已挂载的内容，
  只有你编辑过的组件重新渲染。如果编辑的是 `App` 本身，它会连同子组件一起重新渲染，子组件的状态从头开始。
  但模块顶层创建的导航器保留路由，已经 push 的页面不会退回。如果 `mount` 调用本身变了（换了组件或 props），应用会重新挂载。
- **抛出异常的组件** 会报告错误，并在你修复之前不渲染任何内容；应用的其余部分继续运行。下一次成功的保存即可恢复。

在以下情况下，宿主会 **重新加载整个应用**，而不是打补丁：

- 变更导入了正在运行的应用此前未导入过的 NSH 模块（例如第一次 `import … from "nsh"`）；
- `nsh.json` 中应用的 `capabilities` 发生变化；
- 宿主运行的不是补丁所基于的那个构建（它刚刚连接，或者上一次加载失败）；
- 补丁无法应用。

> [!TIP]
> 希望在编辑后保留的状态，请放在组件内部（或放在你没有在编辑的模块中），而不是放在你正在修改的模块顶层。

`--release` 提供 release 构建，没有热更新：每次保存都会重新加载应用。可用它检查压缩后的构建。从开发服务器加载的任何
代码，无论是否带 `--release`，都会跳过运行时的加固（`eval` 仍然可用）；参见
[沙箱与能力](./sandbox-and-capabilities.md)。

## 日志

Rust 应用用 `log` crate 记录日志（`log::info!`、`log::warn!`、`log::error!`）：在桌面平台和 iOS 模拟器上，`nsh run` 把这些日志行和应用的
输出一起显示在终端。

在 TSX 中，`console.log`、`console.info`、`console.debug`、`console.warn` 和 `console.error` 会以 target `js` 输出到原生日志。
宿主连接期间，它的日志行会转发到运行 `nsh run` / `nsh dev` 的终端：你的 `console.log` 原样输出（连接了多台设备时前面加上
设备名），警告和错误写在设备名之后：

```text
• iPhone 16 Pro connected, build 1
loading more after 1000
warn iPhone 16 Pro: deprecated option
error iPhone 16 Pro: uncaught exception: TypeError: cannot read property 'id' of undefined
          at Row (demos/Photos.tsx:18:22)
```

`console.log` 像浏览器控制台一样格式化值：字符串原样输出，错误附带调用栈，函数显示名称，对象和数组输出为 JSON。宿主
未连接时，日志在 iOS 上写入 Xcode 控制台（由 Xcode 运行应用时），在 Android 上写入 `adb logcat`；打包后的应用的日志写入
平台日志（[打包应用的日志](#a-packaged-apps-logs)）。

被 reject 的 Promise，如果在引起它的那段工作结束（它的微任务都已运行）时仍然没有处理函数，也会像浏览器那样记录为一条错误：
没人 await 的 `async` 函数抛出了异常、没人 catch 的 `Promise.reject(…)`、没有人等待结果的 Rust 调用失败了。这一行和
`console.error` 去往同样的地方（终端、平台日志，Web 上是浏览器控制台），调用栈指向你的源码：

```text
error iPhone 16 Pro: unhandled rejection: Error: HTTP 404
          at loadProfile (App.tsx:12:11)
```

在同一轮中稍后附加的处理函数（`const p = load(); …; p.catch(…)`）也算作处理了它。失败需要处理的地方，请 await 这个
Promise 或给它加上 `.catch`。

终端里的其余内容是每个步骤一行（`✓` 完成，`→` 连接地址，`•` 设备的动态）；NSH 调用的工具（cargo、宿主本身）的输出
只在出错时打印。`nsh run -v`（或 `NSH_VERBOSE=1`）打印全部内容：每条日志及其级别和来源、cargo 的输出以及宿主自己的输出。

`--trace` 会额外输出每次提交的开销：

```text
perf commit: 10 ops, 151µs (list js 2µs), 8 mount items, 27 nodes
```

这些数字的含义参见[测试](./testing-and-trace.md)。

### 打包应用的日志

在 macOS 和 iOS 上，打包后的应用把日志写入统一日志：它的警告和错误，以及它的 `js` 日志（`console.log`、
`console.info`、`console.warn`、`console.error`、未处理的 rejection）。子系统（subsystem）是应用的 id（`nsh.json` 的
`"id"`，即 bundle identifier），类别（category）是这一行的 target：`console.*` 是 `js`，Rust 的日志是所在模块的路径
（`nsh_engine::updates`）。在“控制台”应用中选中这台 Mac 或连接的 iPhone，开始流式传输，再搜索
`subsystem:com.example.notes`；在终端里用 `log` 读取：

```sh
log stream --predicate 'subsystem == "com.example.notes"'                              # 实时查看
log show --last 1h --predicate 'subsystem == "com.example.notes" AND category == "js"'   # 最近一小时的 console.* 日志
xcrun simctl spawn booted log stream --predicate 'subsystem == "com.example.notes"'     # iOS 模拟器里的应用
```

错误是统一日志里的错误（谓词中写 `messageType == error`），警告以 `WARN` 开头；超过约 1 KB 的一行会接着写入后面的几条。
Mac 应用还会把日志写到它的标准错误所指向的地方：启动它的终端、文件（`2> app.log`、`open --stderr app.log`、launchd 的
`StandardErrorPath`）或管道。嵌入了 `NativeShell.xcframework` 的 iOS 应用以它自己的 bundle identifier 记录同样的日志，由 Xcode
运行时 Xcode 控制台也会显示，scheme 中设了 `OS_ACTIVITY_MODE=disable` 时也一样。

Android 应用写入 logcat（`adb logcat -s nsh`），Windows 应用写入调试器输出（`OutputDebugString`，DebugView 和 Visual
Studio 会显示），Linux 应用写入标准错误。在 Android 上，Rust 代码 panic 时也会记录一条以 `panic:` 开头的错误，包含线程、位置和
消息，应用装了自己的日志器时也一样。

应用也可以自己收集这些日志：应用自己的 crate 在 `#[native_module]` 入口中安装的 `log` 日志器（`log::set_logger`）会取代 NSH 的日志器，
并沿用它设置的级别，未捕获的异常和未处理的 Promise 拒绝也会交给它。macOS、iOS、Windows、Linux 和 Android 都支持。

#### 桌面上的日志文件和级别

打包后的 macOS、Windows、Linux 应用除了写入平台日志，还把日志写到它数据目录下的文件 `logs/app.log`。应用可以用 `nsh.json` 的 `logDir` 另选目录（见[项目结构](./project-structure.md)），下表是默认位置：

| 平台 | 日志文件 |
|---|---|
| macOS | `~/Library/Application Support/<应用 id>/logs/app.log` |
| Windows | `%APPDATA%\<应用 id>\logs\app.log` |
| Linux | `$XDG_DATA_HOME/<应用 id>/logs/app.log`（`~/.local/share/<应用 id>/logs/app.log`） |

每一行依次是 UTC 时间、级别、target 和消息：`2026-11-12T08:30:05.123Z INFO  js: signed in`。文件到 5 MB 时改名为
`app.1.log`，再开始新的 `app.log`；保留之前的三个文件（`app.1.log` 到 `app.3.log`）。文件写不进去时，应用照常运行。

Rust 中的 `log_file()`、TSX 中的 `process.logFile` 给出这个文件的路径，应用可以把它附进诊断报告，或者提供“打开日志文件夹”；
日志只写入平台日志时（开发宿主、嵌入应用、移动端、Web）为 `None`（`null`）。

```tsx tabs
import process from "process";

const report = { logFile: process.logFile, version: "1.4.0" };
```

```rust tabs
use nsh_core::prelude::*;

// The log file shown selected in Finder, File Explorer or the file manager.
if let Some(file) = log_file() {
    spawn(async move {
        let _ = reveal_path(file).await;
    });
}
```

默认情况下，打包应用记录它的警告、错误和 `js` 日志（`nsh run` 下记录 info 及以上的所有日志）。环境变量 `RUST_LOG`
可以改为指定级别，语法与 `env_logger` 相同，对日志文件和平台日志同样生效：

```sh
RUST_LOG=info ./notes                                  # info 及以上的所有日志
RUST_LOG=warn,notes=debug,js=info ./notes              # 应用自己的 crate 记录得更详细
```

在 Windows 上，可以在 PowerShell 中为一次运行设置（`$env:RUST_LOG="info"; .\Notes.exe`），或者在系统的环境变量中为当前用户设置。

Rust 代码 panic 时，无论级别怎么设，文件里都会记下它：一行 `ERROR panic:`，后面是 Rust 打印的同一段话（线程、位置和消息），
`RUST_BACKTRACE=1` 时还附上调用栈。打包应用的标准错误常常无处可看（Windows 的 GUI 程序、从 Finder 打开的 Mac 应用），
应用崩溃的原因就在这个文件里。

## 错误浮层

以下错误会在宿主上的应用上方显示红色浮层，包含错误信息和调用栈：

- 构建失败（语法错误、未知元素、缺失的导入），并附带指向出错行的代码片段；
- 执行 bundle 时出错；
- 事件处理函数、定时器或 effect 中未捕获的异常。

点击浮层即可关闭，下一次成功重新加载时它也会消失。构建失败也会打印到终端：

```text
error building App.tsx failed
App.tsx

  x <Buton> names nothing in scope
   ,-[3:11]
 2 | function App() {
 3 |   return <Buton />;
   :           ^^^^^
 4 | }
```

打包器只会移除 TypeScript 类型，不做类型检查；类型错误请运行 [`nsh check`](./cli.md#nsh-check)
（TypeScript 的原生编译器，使用 `nsh init` 生成的 `tsconfig.json`，不需要 Node）或依靠编辑器发现。

在 release 构建中（使用 release 版 SDK 的嵌入式应用、打包后的应用），错误会被记录并传给宿主应用的错误处理器
（`NshAppView.onError`、`NshView.setErrorListener`），但不会显示在应用上方。

## Source map 与调用栈

打包会生成一份串联了每个步骤（TypeScript → JSX → bundle）的 source map，并随每次构建一起发送。在打印或显示调用栈之前，
运行时会把 bundle 中的位置改写为你的源码位置，因此调用栈指向 `App.tsx:2:28`，而不是 bundle：

```text
error Mac Catalyst: uncaught exception: Error: tap boom
          at <anonymous> (App.tsx:2:58)
```

`nsh build` 把 source map 写为 `bundle.js.map`；从文件夹加载 bundle 的嵌入式应用会从 bundle 旁边读取它，
[签名包](./signed-packages.md)中也带有它，除非把它放在包旁边、再用 `nsh symbolicate` 映射（[已发布包的报错](./signed-packages.md#已发布包的报错)）。

### 打包应用的报错

`nsh package` 把 source map 写到包的旁边，不放进应用，所以你分发出去的应用里没有源码：

```text
✓ Wrote the source map to .nsh/out/Notes-macos.map (6.1 KB)
```

打包后的应用在日志里记录 bundle 中的位置，用 `nsh symbolicate` 换成源码位置，一段调用栈或整个日志文件都可以：

```sh
nsh symbolicate .nsh/out/Notes-macos.map app.log
```

```text
2026-12-23T11:01:06.399Z ERROR js: uncaught exception: Error: boom
    at a (App.tsx:4:3)
```

文件名是 `<Name>-<target>.map`，下次为同一目标运行 `nsh package` 时会被覆盖。source map 只对应同时生成的那次构建，
请随每个发布版本各存一份；它包含应用的原始源码，上传安装包时不要一起上传。Rust 应用没有 bundle，不会生成；
Web 也不生成，浏览器报告的是站点自身文件中的位置。

## 调试技巧

- **编辑后没有任何更新**：查看终端是否有构建错误；宿主上的浮层也会显示它。
- **应用保留了你以为会重置的旧状态**：热替换会刻意保留未变化组件的状态。用 Ctrl-C 后重新 `nsh run` 重启，或者修改入口
  模块。
- **请求只在打包或嵌入的构建中失败**：检查应用的[能力](./sandbox-and-capabilities.md)；被拒绝时日志会写明需要添加的键。
- **某些操作很慢**：用 [`nsh test --trace`](./testing-and-trace.md) 以无界面方式复现，它会打印每一个原生视图操作；
  或者给 TSX 应用加上 `--trace` 运行。
- **编辑器中出现类型错误**：`nsh run` 和 `nsh dev` 会保持 `.nsh/types` 为最新；参见[项目结构](./project-structure.md)。
- **网页视图里的页面行为不对**：在 `nsh run` 和 `nsh dev` 中用网页引擎的开发者工具打开它（见[检查页面](./web-view-and-video.md#检查页面)）；
  打包后的应用，页面不能被检查。

## 另请参阅

- [CLI](./cli.md)
- [测试](./testing-and-trace.md)
- [嵌入 iOS 应用](./ios.md)、[嵌入 Android 应用](./android.md)
