---
title: 沙箱与能力
description: 每个 NSH 应用运行时受到的限制（内存、时间、节点），release 构建的语言加固，以及在 nsh.json 中声明、由宿主应用授予的能力。
order: 60
group: delivery
---

# 沙箱与能力

沙箱让宿主应用可以在自己制定的规则下运行别人写的代码，例如第三方小程序或下载的更新。

应用运行的 TSX 和 JavaScript（它自己的，或它下载的[签名包](./signed-packages.md)）在每个视图一个的 QuickJS VM 中运行，它们在 VM
之外能做的一切都要经过 NSH 的原生运行时。Rust 代码不同：它是编译进应用的原生代码，以应用的信任运行；它对 NSH 服务的调用
（`fetch`、图片、web view、状态栏）仍和 TSX 一样经过同样的原生检查，受宿主授予的范围约束。运行时提供三层保护：

- **限制（Limits）** 约束单个应用可使用的内存、时间和原生资源。
- **加固（Hardening）** 在 release 构建中移除所有把字符串变成代码的途径。
- **能力（Capabilities）** 列出应用可以访问什么：可以向哪些主机发起 fetch、web view 可以显示哪些页面、是否可以修改
  状态栏。能力由应用声明；宿主应用可以授予得更少。

bundle 中只有应用自己的代码：响应式图、渲染器以及应用导入的所有模块都是原生的。因此 JS 中的任何东西都不受信任，所有
限制和检查都在 Rust 中执行；应用没有任何 JS 代码可以打补丁来绕过它们。

## 限制

限制约束的是 VM：它们作用于 TSX 和 JavaScript。嵌入在其他应用中的应用，在宿主应用决定的限制内运行。独立运行的应用（用 `nsh package` 打包的应用，包括 Web，以及用
`nsh run` 运行的应用）是你自己的代码，和原生应用一样：它可以使用设备给它的内存和时间；4096 KB 的解释器栈让过深的递归
抛出应用可以捕获的 `RangeError`。

嵌入的应用有以下限制：

| 限制 | 默认值 | 触发时 |
|---|---|---|
| JS 堆 | 256 MB | VM 停止。 |
| 解释器栈 | 4096 KB（也是上限） | 过深的递归抛出 `RangeError`，应用可以捕获。 |
| 执行 bundle 的时间 | 10 s | 执行被中断。 |
| 其他任意一次进入 JS 的调用的时间 | 2 s | 该调用被中断；应用继续运行。 |
| 保留的节点数 | 200 000 | VM 停止。 |
| 一次性的变更（排队的操作） | 8 000 000 个值 | VM 停止。 |
| 单次 canvas 绘制中的操作数 | 1 000 000 | VM 停止。 |

**时间按调用计算，而不是按应用计算。** 一次“调用”是运行时让 JS 做的一件事：处理一个事件（包括它引起的渲染）、绑定
一个列表行、运行一个定时器、运行一帧的 `requestAnimationFrame` 回调、清空微任务队列。长时间运行的应用不会累积时间
而触及限制；只有某一次没能按时返回的调用才会被中断。嵌套在另一次调用中的调用共享外层调用的预算。
一次调用按它实际运行的时间计：在 Linux、Android、macOS、iOS 和 Windows 上是其线程的 CPU 时间，在 Web 上是单调时钟时间。
系统把应用冻结或挂起在后台的时间、等待 CPU 的时间，都不算在这次调用里。

被中断的调用会以一个任何 `catch` 都无法吞掉的异常结束，报告的错误中会写明超出的预算：

```text
the script was interrupted: a call into JS exceeded its budget of 2000 ms
```

VM 会继续运行：下一个事件、定时器或帧照常执行。

**内存耗尽或超出配额会停止 VM。** 错误只报告一次（报告给宿主应用的错误处理器，在开发构建中还会显示在应用上方），此后
不再运行任何 JS，视图保持原样。之所以有节点和操作配额，是因为原生视图和排队的变更位于原生内存中，不受 JS 堆限制约束：
如果没有这些配额，应用就可能通过 UI 耗尽设备内存。

**NSH 在原生代码中读取的数组最多 2^20（1 048 576）项，所有应用都是如此。** 子节点（嵌套的数组合计）、`<Each>` 的
项、菜单（子菜单合计）、托盘的标题、`Animated.sequence` / `parallel` / `stagger`、`split` 的键、导航栈的路由、原生组件的
`props`、`events` 和传给它的值、平移手势的 `touches`、画布调用的参数、样式（连同嵌套的样式、阴影和变换）、属性里的列表、
动画的范围和缓动以及组合动画运行的动画（各自合计）都在原生代码中读取，调用预算管不到那里；而数组的长度就是它声称的长度，
不论是否为空（`new Array(2 ** 32 - 1)`）。更长的数组会抛出应用可以捕获的错误：`RangeError`，菜单和托盘则是 `TypeError`；
动画的 `start` 会让它的 Promise 被拒绝；画布调用会忽略它并给出警告。导航栈最多容纳同样多的页面：超出后 `push` 会抛出
`RangeError`。子节点、子菜单和样式嵌套超过 64 层会抛出 `TypeError`。`<List>` 的 `each` 行数不受此限。

**视图最多嵌套 1024 层，所有应用都是如此。** 布局和挂载在原生代码中逐层遍历视图树，解释器的栈限制管不到那里。
视图嵌套得更深的应用会被停止，与超出配额时一样：

```text
the app nested views more than 1024 deep and was stopped
```

> [!TIP]
> 对普通应用来说，这些限制相当宽松。如果你触到了 2 s 的调用预算，说明这项工作本来就不该放在一个事件里：它会让应用的
> 更新冻结那么久。可以用 `setTimeout` 把它拆开，或者把它移出事件处理函数。

宿主应用按视图设定限制：[iOS](./ios.md) 上用 `NshAppView.limits`，
[Android](./android.md) 上用 `NshView.setLimits`，[GPUI 应用](./gpui.md) 里用 `AppOptions::limits` / `AppView::set_limits`。修改从下一次加载开始生效。

开发时想看 TSX 应用在宿主应用的限制下表现如何，用 [`--limits`](./cli.md#nsh-run) 运行它：`nsh run App.tsx --limits` 使用上面的默认值，
`nsh run --limits memory=128MB,call=500ms` 像宿主应用那样设置这两项，其余保持默认值。

## 加固

release 构建（所有并非从开发服务器加载的代码）在加载时会被加固：

- 移除 `eval`，`Function`、`AsyncFunction`、`GeneratorFunction` 和 `AsyncGeneratorFunction` 构造函数会抛出异常。
  NSH 不运行由字符串生成的代码：

  ```text
  TypeError: the Function constructor is disabled: nsh runs no code from strings (development builds allow it)
  ```

- 所有模块共享的原型（`Object`、`Array`、`Function`、`String`、`Number`、`Promise`、`Map`、类型化数组等）都被冻结，
  因此一个模块（或一个库）无法为其他所有人修改 `Array.prototype`。`Error.prototype` 保持可写，以便错误子类设置
  `this.name`。

冻结原型通常会破坏一种常见写法，即所谓的 “override mistake”：当继承来的属性已被冻结时，赋值
`Sub.prototype.constructor = Sub` 或 `obj.toString = …` 会抛出异常。NSH 把常被覆盖的成员（`constructor`、`toString`、
`valueOf`、`toJSON` 等）改成访问器，其 setter 会在被赋值的对象上定义该属性，因此这类代码（以及 axios 等使用它的库）
依然可以正常工作。

由 `nsh dev` / `nsh run` 提供的 bundle（无论是否带 `--release`）都不加固，所以你可以用 `eval` 调试。在发布依赖动态
代码的功能之前，请用 `nsh test`（会加固）或打包后的构建测试 release 下的行为。

## 能力

应用在 `nsh.json` 中声明它可以访问 VM 之外的哪些东西：

```json
{
  "name": "Quotes",
  "id": "com.example.quotes",
  "version": "1.0.0",
  "build": 3,
  "capabilities": {
    "network": {
      "hosts": ["api.example.com", "*.cdn.example.com"],
      "http": [{ "host": "quotes.example.com", "methods": ["GET"], "pathPrefix": "/v1/" }],
      "sockets": ["feed.example.com:7000"]
    },
    "webview": { "hosts": ["*.example.com"], "input": true },
    "statusBar": true,
    "clipboard": true,
    "picker": true,
    "share": true,
    "speech": true,
    "notifications": true,
    "mediaSession": true,
    "audio": true,
    "application": true,
    "homeDir": true,
    "host": ["getUserInfo", "bridge.*"],
    "openUrl": { "schemes": ["https", "mailto"] },
    "windows": { "kinds": ["normal", "dialog", "panel"], "max": 4 }
  }
}
```

**没有 `"capabilities"` 的应用可以做任何事**：独立应用归开发者自己所有，不受任何限制。原始 TCP socket 在每个应用中都按名称授予，即
`network.sockets`；宿主的函数也一样，即 `host`。**有 `"capabilities"` 的应用
只能做其中列出的事**：其他一律拒绝。NSH 读不懂的键或值不授予任何权限，构建时会给出警告，因此拼写错误会在构建时被发现，而不会变成运行时缺失的权限。由更新的 NSH 签名的
[签名包](./signed-packages.md#由更新版本的-nsh-签名的包)可能声明了旧运行时不认识的能力：旧运行时不会授予它们。

### `network`

涵盖 `fetch`（包括每一次重定向）、WebSocket、远程图片（`<Image>`、`placeholder`、canvas 图片、`Image.getSize` /
`Image.prefetch`）、视频和声音源以及原始 TCP socket（`net.connect`）。

| 键 | 类型 | 说明 |
|---|---|---|
| `hosts` | `string[]` | 应用可以用任意方法和协议（`http`、`https`、`ws`、`wss`）访问的主机。 |
| `http` | `object[]` | 更细粒度的授权：一个主机，由下面任意的键进一步限定。 |
| `http[].host` | `string` | 主机或主机模式（必填）。 |
| `http[].methods` | `string[]` | 允许的方法，例如 `["GET", "HEAD"]`。缺省：任意。 |
| `http[].schemes` | `string[]` | 允许的协议（`scheme`：以字符串写一个）。缺省：`http`、`https`、`ws`、`wss` 中的任意一种。 |
| `http[].port` | `number` | 端口；URL 未写端口时按其协议的默认端口（`https` 为 443）。缺省：任意。 |
| `http[].paths` | `string[]` | 精确路径，例如 `["/v1/quote"]`（查询参数不属于路径）。 |
| `http[].pathPrefixes` | `string[]` | 按完整路径段匹配的前缀：`/v1` 覆盖 `/v1` 和 `/v1/quote`，`/v1/` 覆盖其后的路径。`pathPrefix`（以字符串写一个）和 `path_prefixes` 含义相同。 |
| `sockets` | `string[]` | [`net.connect`](../modules/standard-modules.md) 可连接的原始 TCP 目标，每项是精确的 `"host:port"`（IPv6 写作 `"[::1]:9000"`）。 |

`http` 规则没有列出 `paths` 或 `pathPrefixes` 时覆盖所有路径；两者都列出时，匹配其一的路径即被覆盖。

路径按请求实际发出的样子匹配：先由 WHATWG 的 URL 解析器解析点段（包括百分号编码的点段），所以 `/v1/../admin` 和
`/v1/%2e%2e/admin` 都是 `/admin`，不在 `pathPrefix: "/v1"` 的覆盖范围内。请求发出的就是检查过的 URL，服务器收到的路径
正是规则匹配的那一个。规则自己的路径也按同样方式读取：`/my photos` 覆盖 `/my%20photos`，带 `.` 或 `..` 路径段的路径会报错。
编码后的 `/` 或 `\`（`%2F`、`%5C`）保持原样，所以 `/v1/x%2F..%2F..%2Fadmin` 落在 `/v1` 之下；如果服务器先解码它们再解析点段，
就会访问另一个路径。

主机模式可以是 `*`（任意主机）、`*.example.com`（`example.com` 的任意子域名，不包括 `example.com` 本身）或一个确切的
主机名。匹配时忽略大小写和端口。主机取最后一个 `@` 之后的部分，因此 `https://api.example.com@evil.io/` 会按 `evil.io`
检查。各平台可能解析出不同主机或路径的 URL 只有 `hosts` 中的 `*`（或不限定端口和路径的 `*` 规则）能授权：查询之前含反斜杠
（应写成 `%5C`）、含控制字符，或主机含百分号编码或主机不能包含的字符（空格、`<`、`>`、`^`、`|`，以及 IPv6 地址之外的
`[`、`]`）。

WebSocket 握手是一次 HTTP GET：`ws://` 按 `http://`、`wss://` 按 `https://` 检查，因此允许以 GET 访问该 URL 的主机和
`http` 授权也允许这个 WebSocket。原始 socket 不经过任何 HTTP 规则，所以 `sockets` 精确列出每个主机和端口，也只有
`sockets` 能授予它们。

`asset:` URI（应用自己的文件）只要路径留在应用的文件之内就始终允许，与 `fetch`
一样：不能有空的、`.` 或 `..` 路径段（编码与否都不行），也不能有反斜杠、冒号或编码后的
`/`。图片、视频和声音还可以使用 `data:`、`blob:` URI。相对路径在 Web
上相对于页面；原生应用没有页面，所以声明了 capabilities
的应用在原生平台上用相对路径加载不到任何内容（声音的相对路径表示打包的文件）。以 `//` 开头的源指向一个主机：在
Web 上它沿用页面的协议，按补全后的 URL 检查；原生应用没有页面可以提供协议，所以它不会加载任何内容（请写成
`https://…`）。其他带协议的源都按 URL 检查，加载的就是检查过的 URL。源首尾的空格和控制字符会像 URL 解析器那样被去掉，
加载的是清理后的 URL。各平台读法不同的源（中间含反斜杠、控制字符、制表符或换行，或主机不寻常）只有 `*` 能授权，
并按原样加载（在原生应用中，这样以 `//` 开头的源不会加载任何内容）。

媒体源中的本地文件（`file:` URL，或原生应用中的绝对路径，例如 `/Users/a/x.png`、`C:\pictures\x.png`）和
`fs/promises` 读文件一样，按 [`fs`](../modules/standard-modules.md) 能力的 `read` 根目录检查，在每个原生平台上都可用。设置源时
会先解析其中的符号链接，平台加载的也是解析后的路径，所以这时授权根目录里的链接不会把加载引到根目录之外；之后在那里新建的
链接，在该源保持设置期间会被跟随。在 Web 上，
`/x.png` 是页面自己的路径。没有声明 `capabilities` 的应用照旧加载本地文件。

### `webview`

| 键 | 类型 | 说明 |
|---|---|---|
| `hosts` | `string[]` | [web view](./web-view-and-video.md) 可以显示和导航到的主机（`http` 和 `https`）。没有 `webview` 时，应用完全不能显示网页。 |
| `input` | `boolean` | web view 的 ref 可以向页面发送可信输入（[`sendInput`](./web-view-and-video.md#像用户一样输入)）。只有声明了才会授予，没有 `"capabilities"` 的应用也不例外。 |
| `media` | `string[]` | 网页可以通过 `getUserMedia` 采集的媒体：`"microphone"`、`"camera"`。只有声明了才会授予，没有 `"capabilities"` 的应用也不例外。 |
| `runtimeOrigin` | `boolean` | web view 的 `allowOrigin` 可以在应用运行时为这个 web view 增加一个可显示的源（[`allowOrigin`](../elements/web-view.md)）。只有声明了才会授予，没有 `"capabilities"` 的应用也不例外。 |

web view 内的顶层导航也会在加载前由平台的导航代理检查。页面自身的子资源（脚本、图片、XHR）属于网页内容自己的事，
不做检查。`about:blank` 和内联 HTML（`html`）只要求 web view 被授予即可：`"webview": { "hosts": [] }`
允许它们，但不允许任何远程页面。在原生 web view 中，`baseUrl` 让内联 HTML 获得该 URL 的源，
所以基准 URL 需要与该地址的页面相同的授权：它的主机在 `hosts` 中。
应用自己提供的 URL scheme 的页面同样不需要主机：web view 可以显示
[应用在其中打开的](./web-view-and-video.md#应用自带的页面)那个 scheme 的页面。

页面可以显示和下载它自己创建的 `blob:` URL（`URL.createObjectURL`、`<a download>` 链接）：blob URL
内嵌创建它的文档的源，因此只有当该源是 `hosts` 中的主机时才允许；页面不能显示的主机的 blob，以及不透明
blob（`blob:null/…`），都不允许。所有平台的检查方式相同。

来自主机的下载遵循同一规则：响应来自不在 `hosts` 中的主机的下载不会被保存，`onDownload` 报告 `failed`，`code` 为
`"ERR_ACCESS_DENIED"`。在 iOS、macOS 和 Linux 上，无论经过怎样的重定向都是如此；在 iOS 和 macOS 上，指向这类主机的
重定向在发出请求之前就会被取消。页面自身内容（`data:` 和 `blob:` URL）的下载不来自任何主机，照常保存。

`input` 与 `hosts` 分开，是因为可信输入带有用户激活，而 `injectJavaScript` 永远得不到它：页面因此可以打开窗口、写入剪贴板、
打开系统的文件面板、发起 WebAuthn 或权限提示，以及按下任何检查 `isTrusted` 的按钮。没有它时，核心会丢弃 `sendInput`
并在日志中说明要添加哪个键。

`media` 负责回应 web view 自己的媒体采集请求：在 macOS、iOS、Android、Windows 和 Linux 上，已声明的种类会被允许，其余一律拒绝。
系统第一次仍会询问用户，所以安装包要声明系统需要的内容：`nsh package` 会写入 `NSMicrophoneUsageDescription` /
`NSCameraUsageDescription`（可以用 `ios.infoPlist` / `macos.infoPlist` 改成自己的措辞）、macOS 的
`com.apple.security.device.audio-input` / `com.apple.security.device.camera` 权利（entitlements），以及 Android 的
`RECORD_AUDIO` / `CAMERA` 权限，应用会在页面第一次需要时请求它们。开发宿主（`nsh run`）为任何应用都带有这些用途说明。页面需要处于安全上下文（`https:` 或 `localhost`）才能使用 `getUserMedia`。

```json
{ "capabilities": { "webview": { "hosts": ["phone.example.com"], "media": ["microphone"] } } }
```

### `statusBar`

`"statusBar": true` 允许应用修改状态栏（[`nsh/base`](../modules/nsh-base.md#status-bar) 中页面和对话框的 `statusBar`，以及 `nsh.json` 中 `"statusBar"` 的默认值）。

### `clipboard`

`"clipboard": true` 允许应用读写系统剪贴板（[`Clipboard`](../modules/nsh.md#clipboard)）。从可选文本的编辑菜单复制是用户自己的操作，不需要这项能力。

### `picker`

`"picker": true` 允许应用显示系统的照片选择器（[`Picker`](../modules/nsh.md#picker)）：由用户决定哪些内容交给应用。

开启了 `nsh-extra` 的 [`Photos`](./nshm.md#photos) 的应用，也由它授予相册：读取最近的照片、它们的缩略图和照片本身。用户允许的范围对整个应用有效，所以由这项能力决定哪些代码能拿到照片。

### `share`

`"share": true` 允许应用显示系统的分享面板（`nsh-extra` 的 [`Share`](./nshm.md#share)）：由用户决定内容发往哪里。分享的文件还需要能在 `fs.read` 下读取。

### `speech`

`"speech": true` 允许应用识别用户说的话（`nsh-extra` 的 [`Speech`](./nshm.md#speech)）：使用麦克风和系统的语音识别器，转写文本交给应用。系统仍会向用户请求一次权限。

### `audio`

`"audio": true` 允许应用出声（[`Sound` 和 `AudioPlayer`](../modules/nsh.md#sound)）。远程音源还需要 `network` 授权其主机。

### `mediaLibrary`

`"mediaLibrary": true` 允许图片、视频和声音的来源使用 Android MediaStore 条目（`content://media/…`），例如相册应用列出的照片和视频。Android 仍会按应用自己的媒体权限（`READ_MEDIA_*`）逐项检查，所以这项能力不会多给系统没有授予的访问。其他 `content://` 提供方仍被拒绝，因为它们可能暴露其他应用的文件。没有 `capabilities` 的应用本来就能加载这些条目。

### `notifications`

`"notifications": true` 允许应用显示系统通知并设置应用图标的角标（[`Notifications`](../modules/nsh.md#notifications)）。需要询问的系统仍会向用户请求一次权限。

开启了 `nsh-extra` 的 [`Push`](./nshm.md#push) 的应用，也由它授予远程通知：注册设备并读取 token、监听投递和点按、决定通知在前台怎么显示、移除某个 thread 里已送达的通知。注册和后台投递从不询问用户，用户允许的权限又属于整个应用，所以由这项能力决定哪些代码能用到它们。

### `mediaSession`

`"mediaSession": true` 允许应用通过 [`MediaSession`](../modules/nsh.md#mediasession) 向系统媒体控件发布曲目元数据与播放状态，并处理媒体传输动作（`play`、`pause`、`stop`）。即使应用声明了 `"mediaSession": true`，嵌入视图也不会占用宿主应用的媒体会话。

### `application`

`"application": true` 允许应用作用于整个应用：在桌面上（[`nsh/desktop`](../modules/nsh-desktop.md)）是应用菜单（`Menu.setApplicationMenu`）、托盘、全局快捷键、`Application.quit()`、`Application.setQuitMode()`、`Application.restart()` 和 `Application.setLaunchAtLogin()`，在 iOS 和 Android 上是系统设置中本应用的页面（`nsh/mobile` 的 [`AppSettings.open()`](../modules/nsh-mobile.md#appsettings)；嵌入的视图打开宿主应用的页面）。没有这项能力时它们什么也不做，`Application.launchAtLogin()` 和 `AppSettings.available()` 返回 `false`，`setLaunchAtLogin` 和 `AppSettings.open()` 以 `ERR_ACCESS_DENIED`（`permission` 为 `"application"`）拒绝。右键菜单（`Menu.popup`）显示在应用自己的视图中，应用打开的窗口由 [`windows`](#windows) 授权，两者都不需要这项能力。nsh.json 的 [`window`](./project-structure.md) 启动设置属于读取它的宿主，在应用运行前应用，同样不需要这项能力。平台的标准菜单和编辑菜单按应用显示的语言显示，也不需要这项能力。

### `homeDir`

`"homeDir": true` 允许 [`os.homedir()`](../modules/standard-modules.md) 返回用户的主目录；没有这项能力时调用会抛出 `code` 为 `ERR_ACCESS_DENIED` 的错误。这个路径只是名称：在那里读写文件仍需要 `fs` 授权。

### `openUrl`

允许应用在应用之外打开 URL（[`openUrl`](../modules/nsh.md#openurl)，以及 `links="open"` 的 `TextView` 中的链接）：`"openUrl": true` 允许所有 scheme，`"openUrl": { "schemes": ["https", "mailto"] }` 只允许列出的 scheme。scheme 未被授予的 URL 以 `ERR_ACCESS_DENIED` reject（`permission` 为 `"openUrl"`，`resource` 为该 URL）。会执行代码或访问应用自身数据的 URL（`javascript:`、`data:`、`file:` 等）无论能力如何都不会打开。

### `windows`

允许应用在桌面平台上打开自己的窗口（[`Window`](../modules/nsh-desktop.md#窗口)）：`"windows": true` 允许除浮层外的所有种类，
也可以写成一个对象来缩小范围：

| 键 | 类型 | 说明 |
|---|---|---|
| `kinds` | `string[]` | 可以打开的种类：`"normal"`、`"dialog"`、`"panel"`、`"popup"`、`"overlay"`。缺省：除 `"overlay"` 外的所有种类。 |
| `levels` | `string[]` | 窗口可以使用的层级。省略或留空时允许 `"normal"`、`"floating"`、`"aboveDock"` 和 `"desktopIcon"`。使用 `"screenSaver"` 需要明确列出它。 |
| `max` | `number` | 同时可以打开的自己的窗口数，包含第一个窗口。缺省：不限。 |
| `overlay` | `boolean` | 浮层和点击穿透的窗口（`pointerEvents: "none"` 或 `"box-none"`）。只有声明了才会授予，没有 `"capabilities"` 的应用也不例外。 |

`overlay` 单独列出，是因为一个透明、点击穿透、位于所有窗口之上的窗口可以冒充系统自己的界面。每个窗口都需要授权，第一个窗口也不例外：没有特权窗口。

### 存储

每个应用都可以用 [`Storage`](../modules/nsh.md#storage) 在设备上保存自己的数据，无需任何能力：存储里只有该应用自己的数据，保存位置由宿主应用决定。

### `host`

`host` 列出 `nsh` 的 `host.call(name, args)` 可以调用的、嵌入 NSH 的宿主应用的函数：确切的函数名
（`"getUserInfo"`），或以 `*` 结尾的前缀（`"bridge.*"` 匹配 `bridge.call` 和 `bridge.share`）。`"host": true`
允许所有函数。没有列出的函数会被拒绝，没有 `"capabilities"` 的应用也一样：宿主的函数从不默认授予；构建从 `nsh` 导入了
`host` 却没有声明 `host` 的应用时会警告每次调用都会被拒绝。函数名由 `A`–`Z`、`a`–`z`、`0`–`9`、`_`、`.`、`:`、`-`
组成，长度 1 到 128，不含 `..`；其他名字的调用在检查授权之前就被拒绝。前缀以分隔符结尾（`"bridge.*"`）：`"bridge*"`
也会匹配 `bridgeAdmin`。宿主发来的事件（`host.on(event, listener)`）在宿主发送时
送到应用的监听函数。

```ts
import { host } from "nsh";

if (host.available()) {
  const user = await host.call("getUserInfo");
  const stop = host.on("loginChanged", (payload) => console.log(payload));
  stop();
}
```

在嵌入了宿主的平台上 `host.available()` 为 true；在其他平台上 `host.call` 会以 `code`
`"ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"` reject。

### 被拒绝时的表现

| 请求 | 结果 |
|---|---|
| `fetch` | Promise 像每个失败的请求一样以 `TypeError` 被 reject，其 `code` 为 `ERR_ACCESS_DENIED`，`permission` 为 `"network"`，`resource` 为该 URL（请求的或重定向的）；请求根本不会发到网络。 |
| `Image.getSize`、`Image.prefetch` | Promise 以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"network"`，`resource` 为该 URL；图片不会被请求。 |
| 远程图片、视频源、web view 源或 `html` | 不显示任何内容，元素的 `onError` 以 `code` `"ERR_ACCESS_DENIED"` 报告。web view 跳到未授权主机的导航会被取消，并以同样方式报告。 |
| 状态栏修改、画布图片 | 不修改也不绘制任何东西；拒绝会记录在日志中。 |
| 通知的 `icon` | 通知照常显示，只是没有图片；拒绝会记录在日志中。 |
| 剪贴板 | `Clipboard` 的每个函数都以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"clipboard"`，`resource` 为 `""`；不会访问系统剪贴板。 |
| 选择器与文件对话框 | `Picker.pickImages`、`Picker.pickFiles` 以及 `nsh/desktop` 的 `FileDialog` 方法不显示任何内容，以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"picker"`，`resource` 为 `""`。 |
| 分享 | `Share.available()` resolve 为 `false`，`Share.show` 不显示任何内容，以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"share"`，`resource` 为 `""`。 |
| 声音 | `Sound.load` reject、`new AudioPlayer` 抛出 `ERR_ACCESS_DENIED`，`permission` 为 `"audio"`，`resource` 为音源；不读取也不播放任何内容。 |
| 语音 | `Speech.start` 抛出 `ERR_ACCESS_DENIED`，`permission` 为 `"speech"`，`resource` 为 `""`；麦克风不会打开。 |
| 通知 | `Notifications` 的函数 reject 或抛出 `ERR_ACCESS_DENIED`，`permission` 为 `"notifications"`，`resource` 为 `""`；不会显示任何东西。 |
| 媒体会话 | 写入 `MediaSession.metadata`、`MediaSession.playbackState` 或调用 `MediaSession.setActionHandler` 会抛出 `ERR_ACCESS_DENIED`，`permission` 为 `"mediaSession"`，`resource` 为 `""`；读取 `metadata` 和 `playbackState` 仍返回 `null` / `"none"`，且不会向系统发布任何内容。 |
| 相册 | `nsh-extra` 的 `Photos` 除 `access()` 外的函数 reject 或抛出 `ERR_ACCESS_DENIED`，`permission` 为 `"picker"`，`resource` 为 `""`；不读取相册，也不询问用户。 |
| 推送 | `nsh-extra` 的 `Push` 除 `available()` 外的函数 reject 或抛出 `ERR_ACCESS_DENIED`，`permission` 为 `"notifications"`，`resource` 为 `""`；设备不会注册，token 和投递都不会到达应用。 |
| `openUrl` | Promise 以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"openUrl"`，`resource` 为该 URL；不会打开任何东西。 |
| 宿主调用 | `host.call` 以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"host"`，`resource` 为函数名（`host.post` 抛出同样的错误）；调用不会到达宿主。 |
| 文件（`fs/promises`） | Promise 以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"fs"`，`resource` 为该路径；不会访问磁盘。 |
| 进程（`process`） | `run` 被 reject，`spawn` 和 `exit` 抛出，错误为 `ERR_ACCESS_DENIED`，`permission` 为 `"process"`，`resource` 为该命令（`exit` 为 `"exit"`）；不会启动子进程。 |
| TCP socket（`net.connect`） | Promise 以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"network"`，`resource` 为 `"host:port"`；发生在任何 DNS 查询之前。 |
| 窗口（`Window.open`、`<Window>`） | 抛出 `ERR_ACCESS_DENIED`，`permission` 为 `"windows"`，`resource` 为窗口的 id；不会打开任何窗口。`set()` 中未授权的属性保持不变，并给出警告。 |
| WebSocket | `websocket` 模块的 `connect` 以 `ERR_ACCESS_DENIED` 被 reject，`permission` 为 `"network"`，`resource` 为该 URL；全局 `WebSocket` 像连接失败时那样先触发 `error`，再触发 `close`（code 为 1006）。 |

[标准模块](../modules/standard-modules.md#失败)的错误带有 `code` `"ERR_ACCESS_DENIED"`，应用借此区分被拒绝与操作失败；
错误的 `permission` 和 `resource` 指出所需的能力和所请求的对象。[`nsh`](../modules/nsh.md) 的模块也以同样方式拒绝：它们的
Promise 以带有 `permission` 和 `resource` 的 `ERR_ACCESS_DENIED` reject（`fetch` 用 `TypeError`，即每个失败请求的类）。

```ts
import { Clipboard } from "nsh";

try {
  await Clipboard.writeText(link);
} catch (error) {
  if (error.code !== "ERR_ACCESS_DENIED") throw error;
  console.warn(`${error.permission} is not granted`); // "clipboard"
}
```

Rust 组件以 Rust 的方式得到同样的拒绝：被拒绝的剪贴板读取得到空剪贴板的回答，被拒绝的选取没有文件，被拒绝的 `open_url`
为 `false`，被拒绝的 `fetch` 为带有消息的 `Err`。

每种拒绝只记录一次日志，并说明需要添加哪个键：

```text
fetch GET https://evil.example.org/x is not granted: add `evil.example.org` to capabilities.network in nsh.json
```

重定向由 NSH 跟随，而不是由平台的 HTTP 栈跟随，因此每一跳都会按能力检查。（流式请求体不会发送两次，所以流式上传遇到
`307` / `308` 重定向会失败。）

### 能力随应用传递

声明会随应用一起走到任何地方：

- `nsh build` 和 `nsh package` 把它作为 `capabilities.json` 写在 bundle 旁边；
- `nsh publish` 把它放进[签名包](./signed-packages.md)的头部，受签名保护；
- `nsh dev` 每次构建都会发送它，因此开发时执行的是同样的规则。修改 `capabilities` 会重新加载应用，而不是热更新；
- 以 Rust 组件为根的应用（`nsh.json` 的 `"root"`）把它和根一起编译进去，所以每个运行器（包括 Web 和 `nsh test`）都按它
  检查应用的调用，和 TSX 应用一样。没有 `"capabilities"` 时，它能访问的和任何没有声明的应用相同。

## 授权：宿主应用允许什么

嵌入 NSH 的宿主应用可以用同样的 JSON 格式授予 **至多** 哪些能力：

```rust
// iOS，用 Rust（nsh_platform_ios::AppView）
let grant = nsh_engine::Capabilities::from_json(&serde_json::json!({
    "network": { "hosts": ["api.example.com"] }
}))?;
app.set_granted_capabilities(Some(grant));
```

```swift
// iOS
try app.grantCapabilities(#"{ "network": { "hosts": ["api.example.com"] } }"#)
```

```java
// Android
nsh.setGrantedCapabilities("{ \"network\": { \"hosts\": [\"api.example.com\"] } }");
```

一个请求必须 **同时** 被应用的声明和宿主的授权所允许。在上面的授权下，即使应用声明了 `"hosts": ["*"]`，也只能访问
`api.example.com`，并且不能显示网页或修改状态栏。没有授权时（`nil` / `null`，即默认值），以各应用自己的声明为准。

授权从下一次加载开始生效。第三方小程序的典型配置是：只授予每个小程序它自己的 API 主机，从你审核过声明的
[签名包](./signed-packages.md)运行它，并保持默认限制或调低限制。

> [!WARNING]
> 宿主应用注册的[原生组件](./native-components.md)是宿主自己的代码：能力对它们不起作用。只注册对该视图可能运行的
> 每个应用都安全的组件。

## 小结

| 层 | 由谁执行 | 由谁设定 |
|---|---|---|
| 限制（堆、栈、时间、节点） | 运行时，按 VM | 宿主应用按视图设定（嵌入的应用） |
| 加固 | 运行时，在加载时 | 开发环境之外始终开启 |
| 能力 | 运行时（fetch、图片、视频、web view、状态栏、窗口、文件、进程、socket） | 应用（`nsh.json`）和宿主应用（授权） |
| 代码完整性 | 签名验证 | `nsh publish`；宿主应用信任的根密钥 |

## 另请参阅

- [签名包](./signed-packages.md)
- [网络](./networking.md)
- [嵌入 iOS 应用](./ios.md)、[嵌入 Android 应用](./android.md)
