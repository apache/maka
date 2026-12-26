---
title: 测试
description: 无界面测试应用：用 Rust 配合 cargo test 和 nsh_testing，或用 TypeScript 配合 nsh test：像用户一样打开应用、点击、输入、滚动和等待，模拟网络和存储；读懂 --trace 打印的原生视图操作和耗时；以及用于 UI 测试的 testID。
order: 30
group: tools
---

# 测试

NSH 以 **无界面（headless）** 方式运行应用：使用真实的引擎（与设备上相同的响应式图、渲染器、组件、布局和列表虚拟化，
TSX 还有 QuickJS），以 60 Hz 提供显示帧，但不需要模拟器、设备或窗口。只要 Cargo 或 CLI 能运行的地方它都能运行，包括
Linux CI 机器。它做两件事：

- 运行测试：每个测试打开应用，像用户一样操作（点击、输入、滚动），并检查屏幕上的内容。Rust 应用的测试用 Rust 编写，由
  `cargo test` 配合 `nsh-testing` crate 运行；用 TypeScript 编写的测试由 `nsh test` 运行，TSX 应用和 Rust 应用都适用；
- 加上 `--trace` 时，打印运行时发送给原生视图的每一个操作并附带耗时：首帧、一次点击或一帧滚动的开销。

## 编写测试

同一个测试，分别用 Rust 和 TypeScript 编写：它在存储中放一个空的待办列表打开应用，输入、点击，并检查屏幕显示的内容。

```tsx tabs
// App.test.tsx
import { expect, open, test } from "nsh/test";

test("adds a todo", async () => {
  const app = await open("./App.tsx", { storage: { todos: "[]" } });
  await app.type("id:new-todo", "Buy milk");
  await app.press("text:Add");
  await app.waitFor("text:Buy milk");
  expect(app.texts()).toContain("1 item left");
});
```

```rust tabs
// tests/app/main.rs
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{Headless, MemoryStorage};

#[test]
fn adds_a_todo() {
    let mut config = EngineConfig::new(Root::of::<my_app::App>());
    config.storage = Some(MemoryStorage::new([("todos".to_owned(), "[]".to_owned())]));
    let mut app = Headless::start(config).unwrap();
    app.type_text("id:new-todo", "Buy milk").unwrap();
    app.press("text:Add").unwrap();
    app.wait_for("text:Buy milk").unwrap();
    assert!(app.screen().texts().contains(&"1 item left"));
}
```

## 用 cargo test 编写 Rust 测试

Rust 应用的测试是它的 crate 的集成测试，以 `nsh-engine` 和 `nsh-testing`（默认 feature，不含 QuickJS）作为 dev-dependencies：

```toml
[dev-dependencies]
nsh-engine = "0.1"
nsh-testing = "0.1"
```

```sh
cargo test                    # crate 的所有测试
cargo test adds_a_todo        # 名称包含 "adds_a_todo" 的测试
```

`EngineConfig::new(root)` 是一个手机尺寸（390×844 点）、其余都未设置的引擎；它的字段对应下文 `open` 的选项：`storage`
（`MemoryStorage::new(entries)`）、`network`（`StubNetwork`，见下文）、`viewport`、`environment`（外观、区域设置、减少动态效果）、
`clock`（`Clock::manual(time)`，见下文）。`nsh_testing::Headless::start(config)` 启动应用，并维护它所显示视图的模型。它的步骤就是
下文 `nsh test` 的步骤，选择器相同，只是用 Rust 写：`press`、`long_press`、`clear`、`type_text`、`submit`、
`scroll(selector, px(3000.0))`、`back`、`wait`、`wait_for`、`wait_for_gone`、`wait_until`、`run_for`、`fast_forward`、
`set_system_time`、`set_viewport`、`set_clipboard` 和 `on_dialog`；`app.shows(text)` 和 `app.screen()`（`texts()`、
`count(selector)`、`enabled(selector)`、`dialogs()`、`clipboard()`、`commands()`）读取屏幕上的内容。无法执行的步骤会返回一个错误，
附带屏幕上的文字。`app.clear_commands()` 让 `commands()` 从头记起，长测试只留下它要检查的那些步骤发出的命令。

`nsh_testing::tsx(entry, sets)`（feature `bundle`）以同样的方式打开应用的 TSX 入口，基于 NSH 的和 crate 的 UI 集合构建
（[用 Rust 开发](./rust.md#测试)）。`examples/gallery-rs` 就这样测试它的 Rust 根组件，每个演示一个模块；`examples/rust-exports`
从 Rust 测试它的 TSX 入口。

`nsh test` 也会运行这些测试：传入带有 Rust crate 的应用（`nsh.json` `"rust"`）的目录时，它会在测试文件之前为其中每个 crate
运行 `cargo test`，并把 Rust 测试与 TypeScript 测试一起显示和计数（`✓ Src/lib.rs › tests::adds`），计入汇总和 `--junit`
报告。所以无论是 Rust 应用、带 crate 的 TSX 应用还是 TSX 应用，`nsh test` 都是同一个命令；`nsh check` 同样会先对 crate 运行
`cargo check --all-targets`，再对 TypeScript 做类型检查。

## 用 nsh test 编写测试

测试文件是放在代码旁边的 `*.test.tsx` 或 `*.test.ts` 文件，它导入 `nsh/test`，就像上面的 `App.test.tsx`：

```sh
nsh test                      # 当前目录中应用的所有测试文件，Git 忽略的除外
nsh test App.test.tsx         # 一个文件
nsh test --filter "adds"      # 名称包含 "adds" 的测试
```

```text
✓ App.test.tsx › adds a todo (84ms)
✗ App.test.tsx › keeps todos after a restart (312ms)
    expected ["Todos","0 items left"] to contain "1 item left"
    at <anonymous> (App.test.tsx:21:22)
    on screen: "Todos", "0 items left"
error 2 tests: 1 passed, 1 failed (0.9s)
```

失败的测试会显示抛出的内容、它在测试文件中的位置，以及所打开应用当时屏幕上的文字。这些文字会被截断到几 KB（尾部以
`… (<n> more characters)` 标出剩余内容），以免长文档刷屏输出；`-v` 会显示全部。只要有失败，`nsh test` 就以非零
退出码结束。`nsh init` 会随应用创建一个 `App.test.tsx`，`nsh check` 会连同其他代码一起对测试文件做类型检查
（`.nsh/types` 中声明了 `nsh/test`）。

每个测试文件在各自的引擎上运行，文件中的测试按顺序逐个运行。`open` 在另一个全新的引擎上启动应用，因此测试之间从不
共享状态；测试结束时，它打开的应用会被关闭。测试在抛出异常、返回的 promise 被 reject 或超时时失败：超时默认 30 秒，
也可以用 `test` 的第三个参数按毫秒指定（`test("syncs", body, 60_000)`）；`open` 等待平台 host 启动的时间（见[在真实平台上运行](#在真实平台上运行)）不计入超时。带有自己
Rust crate 的应用（`nsh.json` 的 `"rust"`）以同样的方式，在 NSH 用这些 crate 构建的无界面运行器中运行测试；在 Rust 应用
（`nsh.json` 的 `"root"`，[用 Rust 开发](./rust.md)）中，`open(".")` 启动它的根组件。加上 `--release` 会以
`cargo test --release` 运行其 crate 测试，以优化模式（`--release`）构建无界面运行器和开发宿主，并对被测应用 bundle 压缩代码、去掉调试信息。

### 测试覆盖率

运行 `nsh test --coverage`，报告会写入应用目录下的 `.nsh/coverage/lcov.info`。报告只统计行和函数，
而且只统计测试或测试所打开的应用实际加载的模块。覆盖率仅适用于无界面测试。具体范围见 [覆盖率选项](./cli.md#覆盖率)。

### 分组与准备测试

`describe`、各个钩子和 `test` 的变体与 Jest 的用法一致：

```tsx
import { beforeEach, describe, expect, open, test } from "nsh/test";
import type { App } from "nsh/test";

describe("the cart", () => {
  let app: App;
  beforeEach(async () => {
    app = await open("./App.tsx", { storage: { cart: "[]" } });
    await app.press("Cart");
  });

  test("starts empty", () => {
    expect(app.texts()).toContain("No items");
  });

  test.todo("applies a coupon");
});
```

| 函数 | 说明 |
|---|---|
| `describe(name, body)` | 把 `body` 声明的测试和块归为一组（在文件加载时立即声明）：它们的名称以 `name` 开头（`the cart › starts empty`），其中声明的钩子只在它们前后运行。块可以嵌套。 |
| `beforeEach(fn, timeout?)`、`afterEach(fn, timeout?)` | 在所在块（文件或某个 `describe`）的每个测试之前 / 之后运行 `fn`：`beforeEach` 外层块的先运行，`afterEach` 内层块的先运行。`beforeEach` 失败时该测试失败；无论如何 `afterEach` 都会运行。 |
| `beforeAll(fn, timeout?)`、`afterAll(fn, timeout?)` | 当所在块有测试要运行时，在第一个测试之前、最后一个测试之后各运行一次 `fn`。`beforeAll` 失败时，该块的测试都失败；`afterAll` 失败时报告为一个失败的 `<块> › afterAll`。`beforeAll` 打开的应用在该块的测试期间保持打开，在其 `afterAll` 之后关闭。 |
| `test.skip(name, body, timeout?)`、`describe.skip(name, body)` | 声明不运行的测试或块：它们报告为已跳过。 |
| `test.only(name, body, timeout?)`、`describe.only(name, body)` | 测试文件中有它们时，只运行这些测试和块；文件中的其他测试报告为已跳过。 |
| `test.todo(name)` | 还没写的测试，报告为 todo。 |

钩子可以是 `async` 函数；`timeout` 默认 30 秒。测试和钩子在文件加载时声明：在测试或钩子里声明测试会抛出异常。

### 打开应用

`open(entry, options?)` 构建 `entry` 处的应用（路径相对于测试文件；每次运行中每个入口只构建一次），以 390×844 的视口
启动它，并在它完成渲染且空闲后 resolve。使用 `--target` 时，应用按测试给出的每个选项运行；目标平台无法满足的选项会让
`open` 以 `ERR_NSH_TEST_UNSUPPORTED` reject，并在消息中指出该选项（见[在真实平台上运行](#在真实平台上运行)）。

| 选项 | 默认值 | 说明 |
|---|---|---|
| `storage` | 空 | `Storage` 初始保存的内容：`{ todos: "[]" }`。 |
| `network` | 无 | 应用的请求按路由得到的结果，见[模拟网络](#模拟网络)。`"live"`：请求、socket 和 WebSocket 都使用真实网络。 |
| `width`、`height` | 390、844 | 视口大小，单位为点：headless、桌面平台的窗口、web 的页面。在 iOS 和 Android 上应用占满设备屏幕。 |
| `safeArea` | 0 | 安全区域内边距，单位为点：`{ top: 47, bottom: 34 }`。 |
| `reservedRegions` | 无 | 设备保留的区域（`reservedRegions()`），比如布局要避开的折痕：`[{ kind: "division", bounds: { origin: { x: 460, y: 0 }, size: { width: 31, height: 669 } } }]`。只用于无头运行：加 `--target` 时由设备报告自己的，给出它会以 `ERR_NSH_TEST_UNSUPPORTED` 拒绝。 |
| `keyboardHeight` | 0 | 软键盘覆盖在视口上的高度，单位为点，就像手机上输入框获得焦点时那样（`keyboardFrame().height`、`env(keyboard-inset-height)`、`pb-[env(keyboard-inset-height)]`，以及避开键盘的浮层）。只用于无头运行：加 `--target` 时键盘是设备自己的，给出高度会以 `ERR_NSH_TEST_UNSUPPORTED` 拒绝。 高度大于 0 时，`type`、`clear` 和 `submit` 保留当前的 `inputModality()`。`keyboard.press` 始终模拟实体键盘。 |
| `clipboard` | 空 | 剪贴板初始的文字。 |
| `colorScheme` | `"light"` | 系统外观：`"light"` 或 `"dark"`（`colorScheme()`、`dark:` 类）。 |
| `locale` | `"en-US"` | 设备的区域设置，BCP 47 标签（`locale()`、`Intl` 的默认值）。 |
| `localeSettings` | 区域设置的，UTC | 用户的语言与地区设置（`localeSettings()`），列出的项覆盖区域设置的：`languages`（BCP 47 标签，按偏好从高到低排列；`[locale]`）、`timeZone`（IANA 名称；`"UTC"`）、`hourCycle`（`"h12"`、`"h23"`、`"h11"` 或 `"h24"`）、`firstDayOfWeek`（1 是星期一，7 是星期日）、`measurementSystem`（`"metric"`、`"us"` 或 `"uk"`）和 `temperatureUnit`（`"celsius"` 或 `"fahrenheit"`），后四项是区域设置所在地区的。时区只给出名称：`Date` 和 `Intl` 的本地时间仍是这台机器的，`Intl` 给出的时区也是。 |
| `reducedMotion` | `false` | 用户要求减少动态效果（`reduceMotion()`）。 |
| `fontScale` | `1` | 用户的文字大小相对默认值的比例（`fontScale()`）。使用 `--target` 时，测试没有给出就固定为 1，系统的文字大小设置（例如 Windows 的“文本大小”）不会改变测试的排版和截图。 |
| `uiScale` | `1` | 宿主应用的[界面缩放](./device-and-environment.md#界面缩放)（0.5 到 3）：应用按这个倍数放大绘制，并在相应缩小的窗口中布局；无界面运行和使用 `--target` 时都一样。 |
| `platform` | `"ios"` | headless 时应用运行所在的平台：`"ios"`、`"android"`，或桌面平台 `"macos"`、`"windows"`、`"linux"`，以及桌面形态的 `"web"`（`platform.os`、`ios={{…}}` / `android={{…}}` / `desktop={{…}}` 属性、键盘快捷键；桌面平台和 web 上页面的 `header` 放在页面顶部、与窗口同宽，iOS 和 Android 上导航头是系统的，左侧项在开头、右侧项在末尾、标题视图在两者之间，没有标题视图时是页面的 `title` 文字，在 iOS 上是标题（header））。使用 `--target` 时，应用以目标平台运行：桌面平台的 `platform` 可用于任何桌面目标和 web，且总以桌面形态运行（在浏览器中无论宽度都是桌面形态，`platform.os` 仍是 `"web"`），`"ios"` 和 `"android"` 只用于各自的目标。 |
| `clock` | 系统时钟 | 手动时钟，它的时间只随测试推进：`{}`，或者用 `{ time }` 从某个 `Date`（或自 Unix 纪元起的毫秒数）开始。见[控制时间](#控制时间)。 |
| `host` | 无 | 由测试扮演的宿主应用：`{ params, handlers }`。见[扮演宿主应用](#扮演宿主应用)。 |
| `modules` | 无 | 按模块标识替换应用导入的原生模块的导出：见[替换原生模块](#替换原生模块)。仅限 headless 运行。 |
| `urlScheme` | 无 | 启动应用的链接：应用认领了它的 scheme（`nsh.json` 的 `schemes`）时，`UrlScheme.on("open")` 会像从系统那里一样收到它（[UrlScheme](../modules/nsh.md#urlscheme)）。仅限 headless 运行。 |

### 扮演宿主应用

嵌入在原生应用中的应用通过 [`host`](../modules/nsh.md#host) 与宿主应用通信。在测试里由测试扮演宿主应用：`host.params` 是应用启动时读取的启动参数，`host.handlers` 按名称回答应用的 `host.call`、接收它的 `host.post`。处理函数可以是一个值，用它回答每次调用；也可以是一个函数，接收调用的数据并返回回答（或回答的 promise）。函数抛出的错误会让调用失败，与宿主应用出错时一样。`handlers` 没有列出的名称的调用会失败，与不处理任何调用的宿主应用一样。

```tsx
const app = await open("./App.tsx", {
  host: {
    params: { conversation: "c-42" },
    handlers: {
      "user.profile": async ({ id }) => ({ id, name: "Ada" }),
      "feature.flags": { search: true },
      analytics: null,
    },
  },
});
await app.press("Profile");
expect(app.host.calls()).toEqual([{ name: "user.profile", data: { id: 7 } }]);
expect(app.host.posts()).toEqual([{ name: "analytics", data: { screen: "profile" } }]);
// 应用的 `host.on("conversation.open", …)` 会收到它。
await app.host.send("conversation.open", { id: "c-43" });
expect(app.shows("Conversation c-43")).toBe(true);
```

`app.host.send(name, data)` 发送一个事件，然后等待应用空闲。`app.host.calls()` 和 `app.host.posts()` 按顺序列出处理函数收到的调用和投递：`name` 和 `data`。

### 替换原生模块

`modules` 用替身替换应用导入的原生模块的导出：应用自己 crate 的（`#[native_module]` UI 集）、`nsh/base` 的或运行时的。键先是模块标识，再是导出名（`"save"`）或某个导出的成员（`"Keychain.get"`）。应用的导入拿到的是替身；模块的其他导出保持原样，Rust 代码直接调用模块时仍运行模块本身。

替身是一个值或一个函数，应用的代码拿到什么取决于替身的种类，与真实导出的返回方式无关：

| 替身 | 应用拿到的 |
|---|---|
| 值 | 直接拿到这个值：本是函数的导出变成同步返回该值的函数，其他导出就是这个值。 |
| 函数 | 每次调用都拿到一个 promise，同步导出也是如此：函数收到调用的参数，promise 兑现为函数的返回值（或它返回的 promise 兑现的值），函数抛出的错误让 promise reject。 |

应用同步调用的函数，用值做替身就保持同步；应用 await 的函数，用函数做替身。

```tsx
const saved: unknown[][] = [];
const app = await open("./App.tsx", {
  modules: {
    "my-app/native": {
      "Keychain.get": async (key) => (key === "token" ? "t-1" : null),
      "Keychain.set": async (...args) => void saved.push(args),
      "Keychain.available": true,
    },
  },
});
await app.press("Sign out");
expect(saved).toEqual([["token", null]]);
```

参数和回答以 JSON 值传递。替换只在 headless 运行：使用 `--target` 时，`modules` 会以 `ERR_NSH_TEST_UNSUPPORTED` reject。使用 `--target` 时测试文件本身在 `nsh` 里运行，不在宿主里，所以它可以导入
应用的原生模块，但不能调用：这些导出是占位，一用就抛错。要用这个模块，请通过 `open` 启动的应用。

键对应一个导出或它自身的成员，例如类的静态方法：实例沿用类的方法，`#[class]` 导出的值替身会整个替换这个类。对不上任何导出或成员的键会被跳过，并在日志中给出警告。

应用打开的 URL（[`openUrl`](../modules/nsh.md#openurl)，以及 `links="open"` 的 `TextView` 中的链接）会被记录下来，并以“已打开”回报给应用，本机上不会真正打开任何东西。`app.openedUrls()` 列出它们：

```tsx
await app.press("Contact us");
expect(app.openedUrls()).toEqual(["mailto:help@example.com"]);
```

`app.failOpenUrls(url)` 让与它匹配的 URL 打开失败，就像设备上没有能打开它们的应用，测试便可检查链接没打开时应用显示什么：

```tsx
await app.failOpenUrls("https://example.com/*");
await app.press("Read the guide");
expect(app.shows("Could not open the link")).toBe(true);
```

### 模拟网络

`network` 按 `"<METHOD> <URL>"` 列出路由（只写 URL 表示 `GET`；`*` 匹配任意文字）。没有路由匹配的请求会失败，因此测试不会在
未经允许时访问网络。路由是一个响应，或者一个接收请求、返回响应（或响应的 Promise）的函数；在 Rust 中，
`StubNetwork::new(routes)` 接受同样的路由，每个是一个 `StubResponse` 或一个 `StubRoute::Handler`：

```tsx tabs
const app = await open("./App.tsx", {
  network: {
    "GET https://api.example.com/todos": { body: [{ id: 1, title: "Walk" }] },
    "POST https://api.example.com/todos": (request) => ({ status: 201, body: JSON.parse(request.body!) }),
    "GET https://api.example.com/todos/*": { status: 404 },
    "GET https://api.example.com/sync": { error: "offline" },
    "GET https://api.example.com/slow": { body: "done", delay: 2000 },
    "GET https://api.example.com/events": { body: "data: 1\n\n", parts: [{ body: "data: 2\n\n", delay: 5000 }], open: true },
  },
});
await app.press("Add");
expect(app.requests().map((r) => r.method)).toEqual(["GET", "POST"]);
```

```rust tabs
use std::sync::Arc;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{Headless, StubNetwork, StubResponse};

#[test]
fn adds_a_todo_on_the_server() {
    let mut todos = StubResponse::default();
    todos.status = 200;
    todos.headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    todos.body = br#"[{ "id": 1, "title": "Walk" }]"#.to_vec();
    let mut created = StubResponse::default();
    created.status = 201;
    let mut offline = StubResponse::default();
    offline.error = Some("offline".to_owned());
    let network = Arc::new(StubNetwork::new([
        ("GET https://api.example.com/todos".to_owned(), todos),
        ("POST https://api.example.com/todos".to_owned(), created),
        ("GET https://api.example.com/sync".to_owned(), offline),
    ]));
    let mut config = EngineConfig::new(Root::of::<my_app::App>());
    config.network = Some(network.clone());
    let mut app = Headless::start(config).unwrap();
    app.press("Add").unwrap();
    let methods: Vec<String> = network.requests().iter().map(|r| r.method.clone()).collect();
    assert_eq!(methods, ["GET", "POST"]);
}
```

| 响应成员 | 默认值 | 说明 |
|---|---|---|
| `status` | 200 | 状态码。 |
| `headers` | 无 | 响应头的名称和值。 |
| `body` | 空 | 字符串，或者作为 JSON 发送的值（`headers` 未指定时带上 `content-type: application/json`）。 |
| `error` | 无 | 请求改为以这条消息失败，就像设备离线时那样。 |
| `delay` | 0 | 响应需要的时间，单位为毫秒；步骤不会等它，`waitFor` 会。在手动时钟上，时钟走过这段时间后响应才到达。 |
| `parts` | 无 | 响应体后续的各部分，每部分是 `{ body, delay }`：一个字符串，在前一部分（先是 `body`）之后 `delay` 毫秒发送，和 `delay` 一样按应用的时钟计时。应用把每部分读作响应体流的一个分块，所以测试可以把一行或一条消息拆到两个部分里。带 `error` 的响应不发送任何部分。 |
| `open` | `false` | 最后一部分之后响应体不结束：响应保持打开，直到应用中止请求，或测试结束、应用关闭。步骤不会等它。 |

路由的函数接收请求（`method`、`url`、`headers`，以及文字形式的 `body`），在测试文件中运行，所以可以统计请求次数，或者根据
测试准备好的数据作答。步骤最多等函数的应答 2 秒。测试可以把应答压得更久（返回一个稍后才 resolve 的 promise），看看应用在这期间显示什么：
后面的步骤照常进行，应答给出后，由当时正在运行的步骤交给应用。即使永远不应答，测试也要保留这个 promise 的 `resolve`：`() => new Promise(() => {})` 会被垃圾回收，使步骤失败。函数抛出异常时，请求失败，抛出时正在运行的步骤也随之失败。`app.requests()` 以同样的形式按顺序列出应用发出的请求。路由应答重定向（3xx 状态码和 `Location` 头）时，会像服务器的重定向一样被跟随：下一个请求也需要有路由匹配，并同样会被列出。

连接同样留在测试之内：除非 `network` 为 `"live"`，应用的 socket（`net`）和 WebSocket（全局 `WebSocket` 和 `websocket` 模块）
不会建立连接。在应用自身的能力检查通过之后，`net.connect` 和 `websocket` 模块的 `connect` 以 `code` 为 `ERR_NSH_TEST_NETWORK` 的错误
reject，全局 `WebSocket` 先触发 `error`，再触发 `close`（1006，非正常关闭），与网络拒绝连接时一样。使用 `"live"` 时，它们和应用的请求一起
连接真实网络。在 Rust 中，`EngineConfig::refuse_connections` 对 `Headless` 应用做同样的事：它是一个函数，接收应用要连接的目标
（WebSocket 的 URL、socket 的 `host:port`），返回这次调用失败时的错误。

### 控制时间

在系统时钟上，应用的定时器和原生动画与在设备上耗时相同，等待它们的测试也一样慢。使用手动时钟（Rust 中的
`EngineConfig::clock`，TypeScript 中 `open` 的 `clock`）时，应用改在手动时钟上运行，就像 Jest 的假定时器或 Playwright 的
`page.clock`：时间只随测试推进，并且立即推进。`app.clock` 就是这个时钟，应用使用系统时钟时它为 `null`：

```tsx tabs
const app = await open("./App.tsx", { clock: { time: new Date("2026-01-01T09:00:00Z") } });
await app.type("label:Note", "Milk");
await app.clock!.runFor(10_000);           // 十秒后的自动保存
expect(app.texts()).toContain("Saved at 09:00:10");
```

```rust tabs
use std::time::{Duration, SystemTime};
use nsh_engine::{Clock, EngineConfig, Root};
use nsh_testing::Headless;

#[test]
fn autosaves() {
    let mut config = EngineConfig::new(Root::of::<my_app::App>());
    // 2026-01-01T09:00:00Z
    config.clock = Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_258_000));
    let mut app = Headless::start(config).unwrap();
    app.type_text("label:Note", "Milk").unwrap();
    app.run_for(Duration::from_secs(10)).unwrap(); // 十秒后的自动保存
    assert!(app.shows("Saved at 09:00:10"));
}
```

响应带 `delay` 的 `StubNetwork` 用 `.with_clock(clock.clone())` 跟随手动时钟。下面是 `nsh test` 的步骤；`Headless` 都有对应的方法
（`run_for`、`fast_forward`、`set_system_time`、`pause_clock`、`resume_clock`）。

| 步骤 | 说明 |
|---|---|
| `await app.clock.runFor(ms)` | 把时钟推进 `ms` 毫秒，每次一个显示帧：定时器、`requestAnimationFrame`、原生动画和延迟的响应在到期时按顺序执行，各自在自己的时刻；推进途中发出的请求，会等路由函数给出响应，响应在请求发出的时刻执行；应用空闲后 resolve。 |
| `await app.clock.fastForward(ms)` | 一次把时钟推进 `ms` 毫秒，就像设备从睡眠中醒来：期间到期的定时器各执行一次。 |
| `app.clock.setSystemTime(time)` | 把墙上时间（`Date.now()`、`new Date()`）设为某个 `Date` 或毫秒数，不触发任何定时器。 |
| `app.clock.pause()` | 从此只有 `runFor`、`fastForward` 和手势（按其本身耗费的时间：长按的按住时长、拖动的各帧）推进时钟。其他步骤只执行当前时刻已到期的内容，时钟保持不动：应用请求的帧要等到下一次推进，原生动画停在当前值。`wait`、`waitFor` 和 `waitUntil` 只按真实时间等待，超时即 reject。无头运行可用，`--target windows`、`--target linux` 和 `--target macos` 也可用：Windows、Linux 和 macOS 上平台的动画按被暂停的时钟计时，所以 `runFor` 之后截图得到的就是那一刻的画面（Linux 和 macOS 上图片的淡入和动图仍按真实时间进行）。其他真实平台会以 `ERR_NSH_TEST_UNSUPPORTED` 拒绝。 |
| `app.clock.resume()` | 恢复 `pause()` 之前的行为：应用在动画时，步骤和等待会再次推进时钟。被平台按时钟暂停的动画（Windows、Linux、macOS）从停下的地方继续。 |

测试打开的应用运行在手动时钟上时，测试里的 `performance.now()` 读取的是和应用相同的时钟（有多个这样的应用时，取最新打开的那个）：
即应用启动后时钟推进的毫秒数，不取整，与应用自己的 `performance.now()` 相同，就像 `tokio::time::Instant::now()` 读取暂停后的运行时时间一样。
请在测试运行时读取它，而不是在测试文件的顶层读取：测试里的 `performance.now()` 在顶层代码运行之后才设置好，所以在顶层保存了 `performance` 或 `performance.now` 的文件（`const now = performance.now`）读取的仍是系统时间。测试里的 `Date` 和 `performance.timeOrigin` 仍是系统时间。
所以在 `pause()` 之后，`await app.clock.runFor(500 - performance.now())` 会到达应用打开后的 500 毫秒。
目前仅支持无头运行：使用 `--target` 时，只要这样的应用还开着，`performance.now()` 就会抛出 `ERR_NSH_TEST_UNSUPPORTED`。
在 Rust 中，保留交给 `EngineConfig::clock` 的 `Clock` 的一个克隆（`config.clock = clock.clone()`）：在 `Headless::start` 之前取 `let opened = clock.now();`，
`clock.now() - opened` 就是时钟推进了多少。

`Date`、`performance.now()` 和 `Intl` 的默认日期都跟随这个时钟。步骤不再等待正在进行的内容：只要应用在请求帧或有原生
动画在运行，帧就一帧接一帧地立即到来，每帧在时钟上相隔一帧的时间（1/60 s）；300 ms 的转场只需几毫秒，期间到期的
定时器也会执行。无限循环的动画（加载指示器）随时钟运行：测试推进时钟时它跟着转动。`app.wait(ms)` 和长按会把时钟推进它们各自的时长。更晚到期的定时器只有在测试把时钟推进到那里时才会执行。
`waitFor` 和 `waitUntil` 在等待时推进时钟，每次一个显示帧，每帧之后检查一次，所以定时器显示的内容会在等待中很快出现：
`waitFor("Saved", { timeout: 15_000 })` 最多把时钟推进十五秒。它们的超时同时按两个时钟计算：等待最多把应用的时钟推进这么久，
并且在真实时间也过去这么久之后才 reject，所以来自应用外部的内容（路由的函数、网络）和在系统时钟上一样有足够的时间到达。gallery 的测试就是这样运行的
（`examples/gallery/tests`）：其中十二个要等动画的测试用 6 s，而不是 28 s。

### 操作步骤

步骤用 **选择器** 指定视图，写法和 Playwright 一致：

| 选择器 | 匹配 |
|---|---|
| `id:<testID>` | 设置了该 `testID` 的视图。 |
| `label:<label>` | 设置了该 `accessibilityLabel` 的视图。 |
| `text:<text>` | 内容为该文字的文本（忽略首尾空格）、文本中可以按的片段（嵌套的 `<Text onPress>`、`TextView` 的链接），或者内容为该文字、空着时占位文字为该文字的输入框。文字颜色透明的输入框（组件不可见的键盘输入框，例如 `RichEditor` 的）不按其内容匹配。 |
| `role:<role>`、`role:<role>[<name>]` | 设置了该 `role` 的视图（`role:button`），并且名称为 `<name>`：它的标签，没有标签时取它内部的文字（`role:button[Save]`）。 |
| `view:<id>` | `--trace` 输出中该 id 的视图。 |
| 其他写法 | 依次按 `testID`、标签、文字匹配。 |

以小写单词加冒号开头的部分表示前缀（`id`、`label`、`role`、`text`、`view`），所以 `tapped: solo` 会让步骤报错，错误信息列出这些前缀。
以这种形式开头的文字、标签或 test id 写上它的前缀，前缀之后的内容按原样匹配：`text:tapped: solo`、`label:note: draft`、`id:row:2`。
以后新增前缀时，已有选择器的含义保持不变。

`label:`、`text:` 和角色的名称也可以写正则：`text:/^Buy/i`，语法为 Rust `regex` crate 的语法（与 JavaScript 相同的字符类、
分组、锚点和量词，以线性时间匹配；标志 `i`、`m` 和 `s`）。` >> ` 在前一部分匹配到的视图内部继续查找
（`id:cart >> role:button[Remove]`），`nth=<n>` 只保留第 n 个匹配，从 0 开始（`text:Delete >> nth=1`）。选择器找到的是用户
最先会看到的视图：先在最上层的模态窗口中找，再在屏幕上找；对于导航栈只看最上面的页面；滚动视图和列表
里的内容按它在屏幕上的次序排列，从上到下（横向的从左到右），与 Tab 和读屏的次序一致。它只匹配用户看得见的视图：有面积、不在
`visibility: hidden` 之内、位于窗口和裁剪它的视图（`overflow: hidden`）之内，或者位于用户可以滚动的滚动视图内容中的任何位置（滚动就能
把它带进来）；`opacity` 和 transform 不影响，与 Playwright 一致。作用于视图的步骤（`press`、`type`、
`clear`、`submit`、`scroll`、`longPress`）要求恰好匹配一个视图：匹配到多个时步骤失败，错误信息会说明怎样缩小范围。

| 步骤 | 说明 |
|---|---|
| `await app.press(selector, options?)` | 按下该视图，或者它外层最近的可按压视图（文字外面的按钮）：手指按下后触发 `onPressDown`，抬起后再触发 `onPressUp` 和 `onPress`，与各平台报告一次点按的顺序一致：外层监听触摸的视图都能收到这根手指（例如 Overlay 的 `onPressOutside`），响应者的 `onResponderRelease` 在 `onPress` 之前。文本中的片段按在它的文字上（`await app.press("Privacy policy")`），headless 以及 iOS、Android 和桌面平台都支持。500 ms 内再次按下同一视图算作第二次点击（`clicks: 2`，即双击），与各平台的计数方式一致。在 iOS 上，`ios.headerLeftItems` 或 `ios.headerRightItems` 的标题栏按钮（由 UIKit 绘制）也能按 `id:<key>` 或它的标签按下：触发按下，或打开它的菜单。视图被禁用时 reject。`options.button` 改为用鼠标的 `"middle"`、`"back"` 或 `"forward"` 按键按下（默认为 `"primary"`）：该视图及外层监听的视图收到对应 `button` 的 `onMouseUp`，在 `"back"` 未触发返回导航时随后还会收到 `onAuxClick`，不会触发 `onPress`；目前在桌面和 Web 的 headless 以及 `--target windows` 下可用，其他 `--target` 宿主以 `ERR_NSH_TEST_UNSUPPORTED` reject；手机没有鼠标。 |
| `await app.longPress(selector)` | 按住它（或它外层最近的可按压或监听触摸的视图），持续它的 `delayLongPress`（500 ms）：依次触发 `onPressDown`、`onLongPress`，手指抬起后触发 `onPressUp`，之后不再触发 `onPress`。触摸处理函数能收到这根手指（`ContextMenu`、`Tooltip` 会打开），按 `timestamp` 算，抬起正好在按下这段时间之后。 |
| `await app.clear(selector)` | 清空输入框，相当于全选后删除。 |
| `await app.type(selector, text)` | 在输入框（或该视图内的第一个输入框；`text:` 也匹配输入框的内容或占位文字）已有内容的末尾逐键输入：输入框先获得焦点，然后每个字符触发一次 `onKeyPress` 和一次 `onChange`，不超过 `maxLength`。单行输入框中的 `\n` 相当于回车键。 |
| `await app.submit(selector)` | 在输入框中按回车键，行为由它的 `submitBehavior` 决定：触发 `onSubmit`（单行输入框随后失去焦点），或者在多行输入框中换行。 |
| `await app.scroll(selector, distance)` | 沿滚动视图或列表（该视图、它外层的滚动视图，或它内部的第一个）的方向拖动 `distance` 点，每帧 10 点，不超出内容范围，前提是用户可以滚动它（`scrollable`）。负数表示往回滚。 |
| `await app.hover(selector)` | 把鼠标移到视图中央：鼠标离开的视图收到 `onMouseLeave`，移入的视图收到 `onMouseEnter` 并应用 `hover:` 样式，监听的视图收到带位置、没有按下按键的 `onMouseMove`。用于桌面和任意宽度的 web，包括手机形态的浏览器（headless 时使用桌面或 `"web"` `platform`），以及 Android（`--target android`，像平板或 Chromebook 的鼠标那样移动）；iPhone 没有鼠标，在那里会 reject。 |
| `await app.wheel(selector, { x?, y? })` | 在视图中央滚动鼠标滚轮 `x`/`y` 点，正负号与 DOM 相同（`y` 为正：内容向上移动，即 `deltaY`）。该位置最近的监听视图收到 `onWheel`，并带上 `keyboard.down` 按住的修饰键（Ctrl + 滚轮缩放可先 `await app.keyboard.down("ctrl")`）；没有视图接收时，由平台规则选中的滚动视图沿滚轮方向滚动。目前在桌面、Web 和 Android 的 headless、`--target windows` 以及 `--target android`（使用平板或 Chromebook 的鼠标，每格滚动距离由系统决定）下可用，其他 `--target` 宿主以 `ERR_NSH_TEST_UNSUPPORTED` reject；iPhone 没有鼠标。 |
| `await app.rightClick(selector)` | 在视图中央按下鼠标右键：该视图或其外层最近的监听视图收到 `onContextMenu`，随后收到 `onMouseUp`（`"right"`），且未被 `onContextMenu` 消费时还会收到 `onAuxClick`。菜单或弹层开着时，在它外面右键只会把它收起（设置了 `closeOnPressOutside={false}` 时除外：这时单击还会继续传下去），和各平台一样：macOS、Windows、Linux 上点在哪里都是这样；web 上只有点在监听的视图上才会收起。用于桌面、web（headless 时使用桌面 `platform`）和 Android（`--target android`，像平板或 Chromebook 的鼠标那样按下右键）；iPhone 没有鼠标，在那里会 reject。 |
| `await app.paste(selector, { text?, html?, files?, uris? })` | 像剪贴板上有这些内容时用户粘贴一样粘贴到输入框：输入框获得焦点并收到 `onPaste`（`html` 是带格式的同一内容，`files` 是文件路径或 `file:` URL，其字节以 `File` 交给它，`uris` 是 `file:` URL），然后按 `pasteBehavior` 插入文本。支持 headless、macOS、iOS 和 web；本机剪贴板保持不变。在 headless 以外的宿主上，一次粘贴的文件合在一条消息里送达，文件总共最多约 48 MB。 |
| `app.menu()` | 应用显示的上下文菜单（`Menu.popup`）中的操作，或编辑器在手机上于选区处显示的系统编辑菜单（`RichEditor` 的，标签与平台一致：`Cut`、`Copy`、`Paste`、`Select All`）中的操作：`label`（子菜单中的项写在子菜单名之后，如 `"Share > Mail"`）、`disabled`，可勾选项还有 `checked`；没有打开的菜单时为 `null`。 |
| `await app.chooseMenuItem(label)` | 选择已打开上下文菜单中的操作，如同点击它：应用收到 `onMenu`（其 `onSelect` 运行），然后菜单关闭（iOS 和 Android 上，带 `closeOnSelect: false` 的条目让菜单保持打开）。在编辑菜单中选择时，由编辑器执行该操作；Paste 粘贴测试自己的剪贴板。在 iOS 和 Android 上从系统显示的菜单（`MenuButton`、`ContextMenu` 的菜单；iOS 上还有标题栏按钮的菜单）里选，如同点按。该项被禁用或不存在时 reject。 |
| `await app.closeMenu()` | 关闭已打开的上下文菜单，不选择任何项，如同按下 Escape（iOS 上是点按系统菜单之外，Android 上是返回键）。 |
| `await app.keyboard.press(keys)` | 按下一个带修饰键的按键，写法同 `keymap`（`"mod+k"`、`"shift+/"`、`"escape"`；`mod` 是平台的命令键），如同硬件键盘，在所有平台上都可用（手机和平板也可以接硬件键盘）：由应用的对应快捷键接收（`keymap.bind`、`onKeyCommand`），否则由获得焦点的视图接收（`onKeyDown`；在带 `onTextInput` 的视图里输入文字除外），该视图或外层视图的 `captureKeys` 规则可以截住它（在桌面和 Web 上，输入框外层的规则也可以截住功能键，以及单行输入框的 Tab），否则在桌面上选中应用菜单里带这个快捷键的项（`Menu.setApplicationMenu`，输入框有焦点时遵守它的 `when`），否则在 macOS 和 Web 上由 Tab 和 Shift+Tab 在输入框和可按压的视图之间移动键盘焦点（`onFocus`、`onBlur`、`focus:` 样式；有对话框开着时只在最新的对话框里移动，对话框关闭后焦点回到打开前所在的视图），Return 或空格按下焦点所在的视图（该视图须在最新的对话框里，或没有对话框开着；否则按键交给快捷键）；`NavStack` 推入新页面或返回弹出页面时，焦点离开不再显示的页面（它的视图收到 `onBlur`），在 Web 上（`platform: "web"`）Shift+F10 为它请求上下文菜单（`onContextMenu`，`pointerType` 为 `null`），否则由获得焦点的输入框接收字符、Backspace 或回车（在桌面和 Web 上还有 Escape：输入框通过 `onKeyPress` 上报它并失去焦点（`onBlur`），和这些平台的输入框一样；在桌面和 Web 上，位于最新对话框内的输入框保持焦点，由对话框接收这次 Escape，与原生对话框按一次 Escape 即关闭一致），否则 Escape 执行返回。 |
| `await app.keyboard.down(keys)` / `up(keys)` | 按住修饰键（`"mod"`、`"shift"`、`"alt"`、`"ctrl"`、`"meta"`，用 `+` 连接）直到 `up`：期间的按压、拖动和悬停都带着这些键，如同 Mod 加点击或 Shift 加拖动。目前在 headless、Linux 和 Windows 上可用。 |
| `await app.dragAndHold(selector, by, options?)` / `app.drop()` | 像 `drag` 一样拖动，但手指一直按着，直到 `drop()` 在当前位置抬起，抬起时手指已停稳，和按住不动的手指一样（没拖过一半的返回手势会退回）：其间的步骤可以查看拖动中的画面（拖动预览、放置线），这些步骤经过的时间（如 `wait`）也算在手指上，抬起时触摸事件的 `timestamp` 会计入这段时间。目前在 headless、Linux 和 iOS 上可用。 |
| `await app.touch(pointers)` | 同时驱动多根手指，形式参照 W3C WebDriver Actions 的触摸指针。每个 `TouchPointer` 是 `{ id, actions }`；每个 tick 执行每根手指的第 n 个动作，然后经过一个显示帧（或该 tick 中最长的 `pause`）。动作可以是 `{ type: "down", target, position? }`（落在 `target` 指定的视图上，`position` 从其左上角算起，默认在中心）、`{ type: "move", position }`（移到手指落下时所在视图中的 `position`）、`{ type: "up" }`、`{ type: "cancel" }` 或 `{ type: "pause", duration? }`。监听触摸的视图会收到这些触摸（`onTouch*`、`onResponder*`、`PanResponder`），`pointerType` 为 `"touch"`，每根手指的 `id` 就是它的 `identifier`；手指在多个步骤之间保持按下，直到抬起或被取消；步骤之间经过的时间（如 `wait`）也计入它们触摸事件的 `timestamp`。原生按压、平移和滚动视图不接收这些触摸。目前仅在 headless 下可用。 |
| `await app.dropFiles(selector, uris)` | 把本地文件（`file:` URL，如同从文件管理器拖来）或网页链接（`http:` 或 `https:` URL，如同从浏览器拖来）放到视图中央。该视图或外层最近一个监听的视图会收到 `onFileDrop`，`file:` URL 进入 `uris`，网页链接进入 `links`。传入其他 URL 会让该步骤 reject。桌面平台，目前在 headless、Linux 和 macOS 上可用。 |
| `await app.drag(selector, { x, y }, options?)` | 手指落在视图中央，停留 100 ms，再移动 `x`、`y` 点（每帧 10 点）后抬起，由平台的输入系统处理：pan 跟随手指（`pan={{ x, y }}`、`onPanStart`，以及带松手速度的 `onPanEnd`），监听触摸的视图会收到触摸事件（`onTouchStart`、`PanResponder`），滚动视图随手指滚动，拉过顶部足够远时触发刷新（`onRefresh`），手指移开后其下的按压会被取消。手指在移动中抬起，和快速轻扫一样。在 iOS 上从屏幕边缘开始的拖动按从边缘划入处理，和从边缘轻扫一样：会触发屏幕边缘 pan（`panActivation={{ edge }}`）和系统的返回手势。在桌面和 web 上由鼠标完成，无头测试里也一样：触摸事件的 `pointerType` 是 `"mouse"`，滚动视图不随它滚动，和这些平台上一样。从可选择视图（`View selectable`、设置了 `selectable` 的 `TextView`）里开始的拖动会跨视图里的文字选择，该视图收到 `onSelectionChange`（复制会得到的文字、它的起始位置和外框）；从别处开始的拖动会清除选区。 |
| `await app.wait(ms)` | 让应用运行 `ms` 毫秒：定时器、动画、请求。在手动时钟上，把时钟推进 `ms`（`app.clock.runFor`）。 |
| `await app.waitFor(selector, options?)` | 有视图匹配时 resolve；传 `{ state: "gone" }` 时，等到没有视图匹配才 resolve；`timeout` 毫秒（5000）后 reject。在手动时钟上，等待时每次把时钟推进一个显示帧，最多推进 `timeout`。 |
| `await app.waitUntil(condition, options?)` | 应用每发生一次变化就重新检查，`condition()` 返回 true 时 resolve：用于选择器表达不了的条件（`() => app.storage().note === "Milk"`）。在手动时钟上，两次检查之间把时钟推进一个显示帧，最多推进 `timeout`。 |
| `app.shows(selector)` | 当前是否有视图匹配。 |
| `app.count(selector)` | 当前匹配的视图个数。 |
| `app.enabled(selector)` | 视图是否接受输入：它本身和外层视图都没有被禁用，输入框还要求不是 `readonly`。 |
| `app.texts(selector?)` | 不带选择器时，返回当前屏幕上的文字，按顺序排列。带选择器时，返回每个匹配视图显示的文字，每个匹配一项，顺序与 `count` 计数的顺序相同（没有匹配时为 `[]`），与 Playwright 的 `allInnerTexts()` 一致：`texts()` 列出的该视图及其中所有视图的文字，按该顺序直接拼接（与 `innerText` 不同，视图之间不加换行）；嵌套文字在所在文字的字符中，行内视图在所在文字中的位置。与 `texts()` 一样，不显示的部分不计入：`visibility: hidden` 下的视图、文字中隐藏的片段，以及被裁掉（被 `overflow: hidden`、用户不能滚动的滚动视图或窗口裁掉）或没有尺寸的视图。不去掉首尾空白，也不读 `accessibilityLabel`；输入框的内容由 `value` 读取，不计入其中。无界面测试和各个 `--target` 都支持。 |
| `app.value(selector)` | 输入框的内容，没有匹配时为 `null`。 |
| `app.spanStyle(selector)` | 返回匹配到的第一个字符的解析样式（无界面测试和各个 `--target` 都支持）：`color`、可选的 `backgroundColor`、`fontSize`、`fontWeight`、可选的 `lineHeight`（使用字体自然行高时不返回）、`letterSpacing`、可选的 `fontFamily`（应用设置的字体族，按原样返回；使用系统字体时不返回）、`italic`、`underline` 和 `lineThrough`。颜色为 `#rrggbbaa`，尺寸单位为 pt。 |
| `app.viewStyle(selector)` | 返回匹配视图由应用设置的样式（无界面测试和各个 `--target` 都支持）：可选的 `backgroundColor`（透明时不返回）、自身的 `opacity`、`effectiveOpacity`（自身透明度乘以所有祖先视图的透明度），以及存在时的 `cornerRadii`（左上、右上、右下、左下，单位为点）和 `borderWidths`、`borderColors`（上、右、下、左）。颜色为 `#rrggbbaa`。没有匹配时返回 `null`，匹配不唯一时报错。 |
| `app.layout(selector)` | 返回匹配视图的布局位置（根坐标，单位 pt）：`x`、`y`、`width`、`height`，`hidden`（自身或祖先为 `visibility: hidden`），以及 `clipped`（被 `overflow: hidden` 的祖先或滚动视图裁掉一部分）。在 macOS 上，滚动视图内的坐标计入滚动偏移，忽略视觉变换。屏幕上没有匹配时返回 `null`，匹配不唯一时报错。 |
| `app.layoutTree()` | 以树的形式返回屏幕上的所有视图，用于 UI lint 等布局检查：每个节点含 `type`（`view`、`text`、`image`、`scroll`、`input` 等）、`testID`（没有时省略）、`frame`（根视图坐标下的 `x`、`y`、`width`、`height`）、`hidden`（自身或祖先设了 `visibility: hidden`）、`clipped`（被设了 `overflow: hidden` 的祖先或滚动视图裁掉了一部分）和 `children`。不含样式，样式用 `app.viewStyle` 和 `app.spanStyle` 读取。无界面测试和各个 `--target` 均支持，并计入原生滚动偏移。 |
| `app.nativeProps(selector)` | 返回匹配视图承载的已注册原生组件（`native()`、`nativeComponent`）：`name` 和应用最后设置的 `props`（JSON）。没有匹配时返回 `null`；视图不承载原生组件或选择器匹配不唯一时报错。仅无界面运行支持。 |
| `await app.nativeEvent(selector, name, data?)` | 让匹配的原生组件像它的平台视图一样发出事件 `name`，携带 `data`（任意 JSON 值）：应用的 `onNativeEvent` 或组件的 `on<Name>` 处理函数会收到。应用安静后 resolve。组件没有声明的事件名找不到处理函数，会被忽略，与真实平台一致（拼错的事件名不会让该步骤失败）。没有匹配的视图、选择器匹配不唯一、视图不承载原生组件，或没有任何监听接收它的事件（没有 `onNativeEvent`；声明了 `events` 的 `nativeComponent` 有监听）时报错。仅无界面运行支持。 |
| `app.nativeCommands(selector)` | 返回匹配的原生组件自挂载以来收到的命令（`ref.command`），按顺序排列：每条命令含 `name` 和 `args`（任意 JSON 值）。读取不会清除记录，视图移除时记录一并丢弃。没有匹配时返回 `null`，一条都没收到时返回 `[]`；视图不承载原生组件或选择器匹配不唯一时报错。仅无界面运行支持，加 `--target` 时报 `ERR_NSH_TEST_UNSUPPORTED`。 |
| `app.accessibility(selector?)` | 返回无障碍树：屏幕上带 `role` 或 `accessibilityLabel` 的视图，每个节点含 `role`、`label`、`name`（`role:<role>[<name>]` 匹配的无障碍名称：有 `accessibilityLabel` 时取它，否则把视图内的文字拼起来；根节点为空字符串）、`disabled`、`selected`、`checked`（`"true"`、`"false"` 或 `"mixed"`）、`expanded`、`pressed`（切换按钮的切换状态：`"true"`、`"false"` 或 `"mixed"`；未设置 `accessibilityState.pressed` 时省略）、`current`（ARIA 标记，如 `"page"` 或 `"true"`，未设置时省略）、`busy`（`accessibilityState.busy`）、`value`（`accessibilityValue.text`；未设置时省略）、`level`、`description` 和 `children`。传 selector 时从匹配视图开始（屏幕上没有匹配时返回 `null`）；不传时从没有 role 的根节点开始。 |
| `app.storage()` | 应用存储当前保存的内容。 |
| `await app.back()` | 像用户那样返回（导航栏的返回按钮、下滑关闭弹出页；弹出页里推入了页面时按它标题栏的返回按钮）：最新的模态窗口里（没有模态窗口时就在整个屏幕上）最内层、布局尺寸不为零（不在尺寸为零的标签页里）的导航栈弹出栈顶页面（`onDismiss`），栈顶页面设置了 `preventBack` 时改为询问它（`onBackRequest`）；没有可返回的栈时，最新的模态窗口请求关闭（`onRequestClose`）。没有可返回的内容时 reject。 |
| `await app.forward()` | 像浏览器的前进按钮那样在浏览器历史中前进。仅限 `--target web`；其他情况下以 `ERR_NSH_TEST_UNSUPPORTED` reject。 |
| `app.onDialog(handler)` | 回答应用之后弹出的对话框（`Alert.alert`、操作表）：`handler` 接收对话框（`title`、`message`、`buttons`、`cancelable`、`sheet`），返回要按的按钮文字，返回 `null` 则不按按钮直接关闭；也可以返回其中之一的 promise（等别的事发生后再回答）。 |
| `app.dialogs()` | 应用弹出过的对话框，按顺序排列。 |
| `app.onPick(handler)` | 回答应用之后发起的选取（`Picker.pickImages`、`Picker.pickFiles`）：`handler` 接收这次选取的要求（`kind`：`"images"` 或 `"files"`，`multiple`、`limit`、`maxDimension`、`quality`、`format`、`filters`、`maxSize`），返回用户选中的文件（`{ name, type?, data: Uint8Array }`，原样交给应用；超过 `maxSize` 的文件到应用时不带内容，`status` 为 `"tooLarge"`），返回 `null` 则取消，也可以返回其中之一的 promise。没有 handler 时选取都会被取消。无界面运行和每个 `--target` 均支持，不会弹出系统选取器。 |
| `app.picks()` | 应用发起过的选取，按顺序排列。 |
| `await app.fake(name, method, args?)` | 按名称调用原生模块在无界面运行中代替设备的模拟实现，`args` 是一个数组，应用静止后 resolve 为它的 JSON 回答。模拟实现有哪些方法由模块自己的文档说明：`nsh-extra` 的语音识别器是 `"nsh-extra/speech"`（[`Speech`](./nshm.md#speech)：`app.fake("nsh-extra/speech", "hear", ["hello"])` 代替用户说话），分享面板是 `"nsh-extra/share"`（[`Share`](./nshm.md#share)：`app.fake("nsh-extra/share", "answer", [{ action: "shared" }])` 代替用户作答）。仅限无界面运行。 |
| `app.audio()` | 应用对扬声器发出的请求（`Sound`、`AudioPlayer`），按顺序：`command`（`"load"`、`"play"`、`"stop"`、`"unload"`、`"open"`、`"preload"`、`"resume"`、`"pause"`、`"seek"`、`"set"`、`"close"`）、`src`，以及适用时的 `volume`、`rate`、`position`。仅限无界面运行。 |
| `app.endAudio()` | 正在播放的播放器播到结尾（`end`；循环的从头再播）。仅限无界面运行。 |
| `app.workCounts()` | 应用自打开以来做的工作：`ops`（应用代码发出的操作数）、`commits` 及其 `mountItems`、`layouts`（重新布局的视图数）和 `textMeasures`（重新测量的文本数）。每一项只增不减，只由应用和测试步骤决定；见[把工作量写成断言](#把工作量写成断言)。仅限无界面运行。 |
| `app.clipboard()` | 剪贴板当前的文字，没有时为 `null`。 |
| `app.clipboardItem()` | 剪贴板当前的条目 `{ text, html? }`（`Clipboard.write`；只有文字时没有 `html`），没有时为 `null`。 |
| `app.requests()` | 应用发出的请求，按顺序排列：`method`、`url`、`headers`、`body`。 |
| `await app.host.send(name, data?)` | 以宿主应用的身份向应用发送事件（`host.on`），然后等待它空闲。见[扮演宿主应用](#扮演宿主应用)。 |
| `app.host.calls()`、`app.host.posts()` | `open` 的 `host.handlers` 收到的应用调用和投递，按顺序排列：`name`、`data`。 |
| `app.openedUrls()` | 应用打开的 URL（`openUrl`），按顺序排列：只记录，不打开。 |
| `await app.openWithUrl(url)` | 系统把一个打开应用的链接交给应用，就像用户在应用运行时打开链接一样（`UrlScheme.on("open")`；应用未认领的 scheme 的链接会被丢弃，与设备上一致），然后等待应用安静下来。仅限 headless 运行。 |
| `await app.failImages(url)` | 从此刻起，来源为 `url` 的图片都加载失败，正在加载的也包括在内：每张图片都像在设备上一样用 `onError` 报告失败，测试便可检查应用改为显示的内容（头像的首字母、占位图）。`url` 整体匹配，其中的 `*` 匹配任意内容（`"https://cdn.example.com/avatars/*"`），与 `network` 路由的写法相同；打包图片的来源是 `asset:/<path>`。然后等待应用安静下来。仅限 headless 运行。 |
| `await app.failOpenUrls(url)` | 从此刻起，应用打开的、与 `url` 匹配的 URL 都打开失败：`openUrl` resolve 为 `{ opened: false }`，就像设备上没有能打开它们的应用，测试便可检查应用此时显示的内容。`url` 整体匹配，其中的 `*` 匹配任意内容（`"https://example.com/*"`），与 `network` 路由的写法相同；`app.openedUrls()` 仍会列出它们。然后等待应用安静下来。仅限 headless 运行。 |
| `await app.setViewport(width, height)` | 改变视口大小，就像旋转设备或调整窗口大小那样（`windowSize()`）。 |
| `await app.setColorScheme(scheme)` | 像用户那样把系统外观切换为 `"light"` 或 `"dark"`。 |
| `await app.setLifecycle(state)` | 把应用移到 `"background"`、`"inactive"` 或 `"active"`，就像用户离开应用、切换到另一个应用或窗口、再回来时系统所做的那样（`lifecycle()`）。仅限 headless 运行。 |
| `await app.wake()` | 让系统从睡眠中唤醒，就像用户打开笔记本的盖子：`wakeCount()` 加一，`lifecycle()` 保持不变。仅限 headless 运行。 |
| `await app.setReservedRegions(regions)` | 把设备保留的区域（`reservedRegions()`）整个换成 `regions`，每项是 `kind` 和 `bounds`，格式同 `open` 的 `reservedRegions`（`[]` 表示没有），就像显示屏折叠或展开时系统报告的那样。仅限 headless 运行。 |
| `await app.setKeyboardHeight(height)` | 让覆盖在视口上的软键盘高 `height` 点，传 `0` 表示收起，就像手机上输入框获得焦点时那样：`keyboardFrame()` 和读取 `env(keyboard-inset-height)` 的样式随之变化，避开键盘的浮层也一样。高度为负数或非有限数时拒绝。仅限 headless 运行。 与 `keyboardHeight` 一样，正值让文本操作使用软键盘，传 `0` 恢复实体键盘输入。 |
| `await app.setNetworkState(state)` | 按 `state` 修改设备连到网络的方式（`{ kind: "none" }` 离线、`{ kind: "cellular", expensive: true }`、`{ cellularData: "restricted" }`；还有 `constrained`），就像路由或用户设置变化时系统报告的那样；没列出的保持不变（`network()`）。headless 应用启动时 kind 为 `"unknown"`，按在线处理。请求仍按路由应答（`open` 的 `network`）。仅限 headless 运行。 |
| `await app.setLocaleSettings(settings)` | 修改 `settings` 中列出的语言与地区设置（`{ hourCycle: "h23", timeZone: "Asia/Tokyo" }`；还有 `languages`、`firstDayOfWeek`、`measurementSystem` 和 `temperatureUnit`，与 `open` 的 `localeSettings` 相同），就像用户修改系统设置或出行时那样；其余不变（`localeSettings()`）。仅限 headless 运行。 |
| `await app.screenshot(path?)` | 应用截图（`Uint8Array`）：图形平台返回应用窗口的 PNG，`tui` 返回 UTF-8 Cell JSON；给出 `path` 时同时保存到本机的这个路径（相对当前目录）。只有真实平台会绘制应用：见[在真实平台上运行](#在真实平台上运行)。 |
| `app.windowIds()` | 应用已打开窗口的 id，按打开顺序；非桌面平台或没有窗口时为空。 |
| `app.window(id)` | 桌面上应用的一个窗口，按应用给它的 id 找（`"main"`：约定的首窗口 id）。headless 运行模拟桌面的窗口：一块显示器，每个窗口在它要求的位置打开，除非是面板或要求不获得焦点，否则获得焦点。 |
| `app.window(id).state()` | 平台报告给应用的窗口状态（`WindowState`：`mode`、`minimized`、`visible`、`focused`、`bounds`、`contentBounds`、`display`），窗口未打开时为 `null`。 |
| `await app.window(id).pressClose()` | 像用户那样按下窗口的关闭按钮：窗口报告这次按下（`onClosePress`，reason 为 `"closeButton"`），`closeOnPress` 允许时关闭。 |
| `await app.window(id).screenshot(path?)` | 窗口内容的截图（`Uint8Array`，PNG），与 `app.screenshot` 截取应用界面一样；给出 `path` 时同时保存。只有真实平台会绘制应用。 |
| `await app.reopen()` | 向应用发送系统的 reopen 事件，就像 Dock/Finder 重新打开或再次启动那样（`Application.on("reopen")`）。仅限 headless 运行。 |
| `await app.quitRequest()` | 像 Quit 菜单项那样请求退出：运行 `Application.on("quitRequest")`，应用只有调用 `Application.quit()` 才会退出。仅限 headless 运行。 |
| `app.quit()` | 应用是否已退出（`Application.quit()`、Quit 菜单项或最后窗口策略）。退出后后续步骤会报告应用已停止。 |

步骤会等到应用连续 100 ms 没有渲染、没有正在运行的、会自行结束的原生动画，并且（`--target macos` 或 `linux` 时）应用打开的窗口都已显示出来（对一直在渲染的应用最多等 2 s；在手动时钟上，同时最多等应用时间的 2 s）后才 resolve，所以下一行
代码运行时，这一步带来的变化已经在屏幕上；之后才出现的内容（响应、定时器）用 `waitFor` 等待。在手动时钟上，步骤不等这
100 ms：应用一旦跑完这一步和当前时钟时间带来的全部工作（此刻到期的定时器、promise、立即应答的桩响应），且不再需要帧，步骤
就 resolve（仍有请求在途时除外），所以手动时钟上的测试在步骤之间没有停顿。应用正在读取的打包文件（`fetch("asset:/…")`）
会被等待，最多 2 s。在使用手动时钟的无界面 `nsh test` 测试中，驱动会在步骤完成前等待应用空闲。此时每推进一帧，驱动都会先等
`open` 中的路由函数返回。等待期间，手动时钟保持不动。驱动会先按当前时钟时间处理返回结果，再推进下一帧。这些等待共用
2 s，从开始等待应用空闲时算起，不占用原有的等待时间。2 s 后，驱动继续推进帧，不再等路由函数返回。由其他线程应答的结果
（`nsh/host` 调用、应用自己的文件读写、Rust 任务在线程上做的工作）在步骤
resolve 之后才到，用 `waitFor` 等待它显示的内容。

歌曲进度条这类持续很久的有限动画，可能让每个步骤都等满 2 s。步骤返回后，动画会继续运行。
要在无界面测试中检查播放期间的应用状态，可以用[手动时钟](#控制时间)打开应用，在开始播放前调用
`app.clock!.pause()`。这会暂停整个应用的时钟。用 `await app.clock!.runFor(ms)` 按需推进时间。

无限循环的动画（比如加载
指示器）在后台持续运行，步骤和 `waitFor` 照常进行，就像浏览器测试中的无限 CSS 动画一样。选择器没有匹配到任何视图
（错误信息会列出屏幕上的文字）、应用在此期间抛出了异常，或者应用请求了只有真实平台才能回答的内容时，步骤会 reject，
测试随之失败。

测试可能要预期的失败都带有一个 `code`，它保持不变；错误消息是给人看的，可能会变，所以测试匹配 code：

| `code` | 步骤或查询 |
|---|---|
| `ERR_NSH_TEST_NOT_FOUND` | 屏幕上没有视图匹配选择器，或者打开的菜单没有这一项。 |
| `ERR_NSH_TEST_DISABLED` | 选择器指向的视图已禁用（用户不能滚动的滚动视图、已禁用的菜单项）。 |
| `ERR_NSH_TEST_COVERED` | `press` 指向的视图上面盖着另一个视图，手指按在那里会按到它（盖住按钮的浮层、滚到底栏下面的行、盖住视图的选区编辑菜单）。视图按 transform 绘制的位置计算，动画中的取当前值：移出屏幕的遮罩不会盖住任何东西。上层视图的[点击区域扩展](./touch-and-gestures.md#点击区域hitslop)同样会盖住下面的视图。 |
| `ETIMEDOUT` | `waitFor` 或 `waitUntil` 超时，或者应用在 `open` 之后没有渲染任何内容。 |
| `ERR_NSH_TEST_NO_BACK` | `back()` 没有可以返回的地方。 |
| `ERR_NSH_TEST_UNSUPPORTED` | 使用 `--target` 时，`open` 收到了目标平台无法满足的选项：iOS 和 Android 上的 `width` 或 `height`、桌面或 web 上的手机 `platform`、iOS 或 Android 上的桌面平台或另一种手机的 `platform`、`host.handlers`、`modules`、`urlScheme`、`reservedRegions`。消息会指出是哪一个。不使用 `--target web` 时的 `forward()` 也是如此；使用 `--target` 时，测试用 `clock` 打开的应用还开着时，测试里的 `performance.now()` 也是如此。 |

```tsx
await expect(app.press("Pay")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
```

`app.viewStyle("id:card")` 可以不截图就检查视图是否变暗或高亮。`boxShadow` 按 CSS 顺序列出视图解析后的阴影层，没有阴影层时省略。每层包含以点为单位的 `x`、`y`、`blur` 和 `spread`，格式为 `#rrggbbaa` 的解析后颜色 `color`，以及 `inset`。

它读取的是应用设置的值：动画进行中返回动画的终值，而不是屏幕上的当前帧。原生控件自己绘制的默认背景不在结果里，需要用 `app.screenshot` 检查。

无界面运行不绘制原生组件，但会保留它注册的名称和最后的属性，因此用到原生组件的界面不需要设备也能测试：

```tsx
await app.nativeEvent("id:wifi", "change", { checked: true });
expect(app.nativeProps("id:wifi")).toEqual({
  name: "acme.toggle",
  props: { checked: true, title: "Wi-Fi" },
});
```

组件在无界面运行中没有 role 和 label，请用 `id:` 选择。使用 `--target` 时由平台运行真实组件，`app.press` 可以操作它。

它收到的命令同样会被保留，这些命令原本只有宿主应用能看到：按下调用 `ref.command("pulse")` 的视图后，`expect(app.nativeCommands("id:wifi")).toEqual([{ name: "pulse", args: null }]);` 能读到它。

`app.spanStyle("id:guide")` 读取嵌套的 `<Text testID="guide">`；`text:word` 读取匹配文字的第一个字符。
用 `id:note >> text:word` 限定范围，用 `>> nth=0` 选择重复匹配中的一个。
没有匹配、匹配不唯一或 span 为空时会报错。更新 span 的 `testID` 会复用文本排版，保持 `onTextLayout` 的回调次数。

`lineHeight` 和 `letterSpacing` 按 span 自己的字号换算：10 pt 的 span 加 `leading-loose` 读到 `lineHeight: 20`，加 `tracking-wide` 读到 `letterSpacing: 0.25`。`fontFamily` 是应用要求的字体族（`"Inter, sans-serif"` 仍是列表），不是平台为缺字回退到的字体；设计系统测试用它检查设置的字体族，实际绘制效果用截图检查：

```tsx
expect(app.spanStyle("id:title")).toMatchObject({ fontSize: 20, lineHeight: 28, fontFamily: "Inter" });
```

`press` 的第二个可选参数是 `PressOptions`：`{ position?: { x: number; y: number }; button?: "primary" | "middle" | "back" | "forward" }`。`position` 是按压落在视图内的位置，以点为单位，从视图左上角算起；省略时按视图中心，与以前相同。它可以按到视图中没有被其他视图盖住的部分，比如对话框面板周围的背景层：

```tsx
await app.press("id:backdrop", { position: { x: 12, y: 12 } });
```

`button` 用其他鼠标按键按压，比如用中键点击关闭标签页：

```tsx
await app.press("id:tab-2", { button: "middle" });
expect(app.shows("Tab 2")).toBe(false);
```

该点在选择器指向的视图内（对 span 来说是文本视图）。如果该点上盖着其他内容，按压会和按中心一样以 `ERR_NSH_TEST_COVERED` 失败。无头运行和 `--target` 宿主定位的方式相同。

`drag` 和 `dragAndHold` 的第三个可选参数是 `DragOptions`：`{ hold?: number }`。`hold` 是落指后、开始移动前停留的总毫秒数，省略时保持 100 ms。无头和 iOS 测试支持自定义停留；其他原生 agent 会在开始新的拖动前以 `ERR_NSH_TEST_UNSUPPORTED` 拒绝不支持的自定义停留。负值、非有限值和不可表示的时长会被拒绝。需要长按后拖动时可传 `{ hold: 600 }`，并用 `try` / `finally` 保证 `drop()` 抬起同一根手指。

### 无界面运行替平台做了什么

无界面运行有真实的运行时，但没有平台。它只扮演 NSH 协议规定的平台角色，不模拟只有真实平台才能做的事：

- **原生动画会运行**，逐帧跑到结束：`start(callback)` 的回调会执行，等待动画结束的逻辑也会继续。没有终点的循环一直运行，直到应用停止它。
- **返回**会像平台那样弹出页面、关闭模态窗口（`app.back()`）。
- **对话框会被回答**：由测试的 `onDialog` 回答，否则按它的取消按钮，否则在可以关闭时直接关闭；只能用其他按钮回答的对话框，
  会让弹出它的步骤失败，直到测试指定要按哪个按钮。
- **剪贴板保存文字**：应用复制的内容，粘贴时可以读回来（用 `clipboard` 设定初始内容）。
- **页面的宿主应答 `host`**：应用的 `nsh.json` 在 `web.host` 中指定了宿主时（[页面的宿主](#页面的宿主)）。
- **应用在它的能力下运行**：`nsh.json` 的 `capabilities` 与设备上一样生效，没有声明的都会被拒绝。
- **URL 只被记录**：应用打开的 URL 以“已打开”回报（测试用 `app.failOpenUrls` 让它失败的除外），`app.openedUrls()` 列出它们。
- **选取会被回答**：用测试给的文件（`onPick`），否则视为取消，`Picker.pickImages` 和 `Picker.pickFiles` resolve 为 `[]`。
- **原生模块运行在模拟实现上**：会访问设备的模块在无界面运行中提供一个模拟实现代替设备，由测试驱动（`app.fake`）。开启 `nsh-extra` 的 `speech` 时，`Speech.available()` resolve 为 `true`，会话立即开始，听到模拟实现的 `hear` 说的内容。开启它的 `share` 时，模拟实现的 `answer` 给出分享面板后，每次分享都按它的回答；在此之前 `Share.available()` resolve 为 `false`。模拟实现在整个进程内生效，所以启动带模拟实现模块的 `Headless` 应用的 Rust 测试在同一进程里轮流运行；用同一个 registry 的克隆启动的应用可以同时运行。
- **声音交给假扬声器**：音效按 WAV 解码（时长取自文件头，其他字节以 `decode` 失败），播放器立即播放其源的一分钟，在 `endAudio()` 时播到结尾。
- **模态窗口立即出现**：弹出时就会触发 `onShow`。
- **图片不会加载**：不会有 `onLoad`，也不会有 `onError`，除非测试让这张图片加载失败（`app.failImages`）；`Image.getSize` 和 `Image.prefetch` 会 reject，app 里和测试文件里都一样。`blob:` URL 的尺寸直接从它的数据读取，所以对它调用 `Image.getSize` 会 resolve。
- **只有真实平台才能回答的请求会让步骤失败**：剪贴板里的图片或文件。

### 页面的宿主

发布到 Web 的应用从页面得到宿主：`nsh.json` 的 `web.host`，一个导出 `createHost(player)` 的模块
（[Web](./web.md#宿主的函数)）。无界面运行时，测试每打开一个应用，都会在应用启动前，在独立的 JavaScript 上下文中加载
这个模块（有定时器和 `console`，没有浏览器的 API，不能 import）：它的 `call` 应答应用的
[`host.call`](../modules/nsh.md#host)，它的 `post`（没有时用 `call`）接收应用的 `host.post`，它的 `player.hostEvent` 送到 `host.on`，`host.available()` 为 `true`。
`call` 抛出异常、Promise 被拒绝或返回值不是 JSON 时，应用的调用以它的消息被拒绝，与页面上一致；应用启动前发送的事件
会在应用启动后送到它顶层注册的监听器。`--web-host <module>` 指定另一个模块。应用调用的函数必须列在它的 `capabilities.host` 中，
与页面上一致。调用的超时和宿主自己的定时器都按应用的时间计算，手动时钟（`app.clock.runFor`）会推进它们。在浏览器中（`--target web`），开发页面像发布的页面一样为每个应用运行 `nsh.json` 的 `web.host`；在其他平台上（`--target`）应用没有宿主：`host.available()` 为 `false`。

```tsx
// nsh.json：{ "capabilities": { "host": ["echo"] }, "web": { "host": "./host.js" } }
import { open, test } from "nsh/test";

test("calls reach the page's host", async () => {
  const app = await open("./App.tsx");
  await app.press("label:call");
  await app.waitFor('text:{"n":1}');
});
```

`examples/host-echo` 有一个应用、它的宿主和它们的测试。

### 断言

`expect(value)` 按 Jest 的方式检查值，比较的是 JS 创建的值本身：`toBe` 使用 `Object.is`，`toEqual` 逐个成员比较，
`Date`、`Map`、`Uint8Array` 都按它们本来的类型比较。每个检查不成立时都会抛出异常。`.not` 把检查反过来：
`expect(app.texts()).not.toContain("Error")`。给出函数时，`toThrow` 检查调用它抛出的异常；给出 promise 或返回 promise
的函数时，`rejects` 和 `resolves` 检查它的结果，与 Jest 相同：
`await expect(save()).rejects.toMatchObject({ code: "ERR_ACCESS_DENIED" })`。

| 检查 | 成立条件 |
|---|---|
| `toBe(expected)` | 按 `Object.is` 的规则，值就是 `expected`：相同的原始值（`NaN` 等于 `NaN`，`0` 不等于 `-0`）或同一个对象。 |
| `toEqual(expected)` | 与 Jest 的 `toEqual` 相同，值逐个成员地等于 `expected`：对象比较自身的可枚举属性（值为 `undefined` 的属性视为不存在），数组逐项比较，日期比较时间，正则表达式比较源码和标志，`Map` 和 `Set` 比较条目（不计顺序），`ArrayBuffer` 和类型化数组比较字节，错误比较名称和消息；`NaN` 等于 `NaN`。类的实例等于具有相同属性的普通对象。 |
| `toMatchObject(subset)` | 值具有 `subset` 的每个属性，且各自按 `toEqual` 的规则相等，其中的对象也依次匹配；不看其他属性，数组逐项匹配，项数相同。 |
| `toContain(item)` | 数组、`Set`、类型化数组或其他可迭代对象包含 `item`（`===`），或者字符串包含它。 |
| `toContainEqual(item)` | 数组、`Set` 或其他可迭代对象包含一项按 `toEqual` 的规则等于 `item`。 |
| `toBeTruthy()`、`toBeFalsy()` | 按 JS 的规则，值为真 / 为假。 |
| `toMatch(pattern)` | 字符串包含 `pattern`（字符串），或者匹配它（`RegExp`，由 JS 引擎执行：后行断言、反向引用和命名分组都与 JavaScript 相同）。 |
| `toHaveLength(n)` | 值的 `length` 为 `n`：字符串的 UTF-16 单元数，数组或类型化数组的项数。 |
| `toBeNull()` | 值为 `null`。 |
| `toBeUndefined()`、`toBeDefined()` | 值为 `undefined` / 不是 `undefined`。 |
| `toBeNaN()` | 值为 `NaN`。 |
| `toBeGreaterThan(n)`、`toBeGreaterThanOrEqual(n)`、`toBeLessThan(n)`、`toBeLessThanOrEqual(n)` | 数字与 `n` 满足相应的大小关系。 |
| `toThrow(expected?)` | `expect(fn)`：调用 `fn` 会抛出异常。给了 `expected` 时，异常要匹配它：消息包含字符串或匹配 `RegExp`；错误类（`TypeError`、应用自己的类）要与异常的 `name` 相同，`Error` 匹配所有错误；错误对象要消息相同。 |
| `rejects.toThrow(expected?)` | `expect(promise)`：promise 会 reject，异常按 `toThrow` 的规则匹配 `expected`。 |
| `rejects.toMatchObject(subset)` | `expect(promise)`：promise 会 reject，reject 的值按 `toMatchObject` 的规则匹配 `subset`：错误自身的属性（`code`、`permission` 等），加上它的 `name` 和 `message`。 |
| `resolves.toBe(expected)`、`resolves.toEqual(expected)`、`resolves.toMatchObject(subset)` | `expect(promise)`：promise resolve 的值满足相应的检查。 |

检查不成立时，消息会写出得到的值和期望的值，写法与 JS 相同：
`expected Date(2024-01-02T00:00:00.000Z) to equal Date(2024-01-01T00:00:00.000Z)`。

`rejects` 和 `resolves` 也有自己的 `.not`：`await expect(load()).resolves.not.toBe(null)`。

### 在真实平台上运行

`nsh test --target macos`（或 `linux`、`windows`、`gpui`、`tui`、`web`、`ios`、`android`）在平台的开发 host 上运行同样的测试，而不是 headless：每次 `open` 都在一个新窗口里启动应用，并使用全新的
数据目录；步骤用平台自己的输入作用在选择器指向的视图上，就像 Playwright 在浏览器里那样：

- 按压是在视图中心点击，长按是按住不放，`type` 先点击输入框再逐键输入，`scroll` 是在滚动视图上的触控板手势，`back` 是用户的操作（macOS 和 Linux 上按 Escape，Windows 和 GPUI 里按鼠标的后退键，web 上是浏览器的后退按钮，iOS 上是把 sheet 往下滑，菜单、弹出框或 `Sheet` 打开时是 VoiceOver 的退出手势，否则点标题栏的返回按钮，Android 上是返回键）；
- 不在屏幕上的视图会先被滚动到可见，每次一个手势；在触摸屏上，手指像用户那样落在页面本身接收拖动的地方，避开跟随拖动的视图（滑块、绘图区域）；滚动视图已经到头时，贴在它边缘的视图就地操作，不会把滚动视图拖过头（那样会触发下拉刷新或关掉页面 sheet）；滚动视图内容从边缘下面经过的部分（iOS 上透明的标题栏、Tab 栏、键盘）里的视图会先被滚出来，仍留在那下面、被系统绘制的栏或选区的编辑菜单盖住的视图，操作会以 `ERR_NSH_TEST_COVERED` 失败，而不是按到盖住它的东西上；
- 选择器、等待和查询看到的应用模型与 headless 相同，由 host 绘制的内容建立，所以找到的是同样的视图；
- 对话框是平台自己的：`app.dialogs()` 读取它们，回答对话框（`onDialog`，或测试没有回答时按它的取消按钮）会按下对应的按钮；
- `Picker.pickImages` 和 `Picker.pickFiles` 交给测试自己的选取器，不会弹出系统选取框：`app.onPick` 回答选取（没有 handler 时取消），`app.picks()` 按顺序记录，与无界面运行一致；
- `app.screenshot(path)` 截取应用显示的窗口（测试指定的窗口，否则最前面的那个），`app.window(id).screenshot(path)` 截取应用的其他窗口。两者都会像普通步骤一样，先等应用静止、没有会自行结束的原生动画在运行（最多 2 秒），所以画面出现时开始的过渡会以结束状态被截下。在 macOS 上，两者随后还会等窗口里显示的图片（看不见的图片视图和画布除外）读取、解码、绘制并淡入完成，最多 5 秒：超时照常截图，并在日志里列出缺了哪些图片；加载失败的图片按应用当时的样子截下。

```sh
nsh test --target macos                       # 在 macOS 窗口里运行应用的测试
nsh test --target linux                       # 在 GTK 窗口里运行（没有显示器的机器上加 --headless）
nsh test --target windows                     # 在 Win32 窗口里运行
nsh test --target ios                         # 在 iOS 模拟器里运行
nsh test --target android                     # 在 Android 设备或模拟器上运行（--device <serial>，否则第一台）
nsh test --target gpui                        # 在 GPUI 窗口里运行（macOS、Windows、Linux）
nsh test --target web                         # 在 headless 的 Chrome、Edge 或 Chromium 里运行
nsh test --target tui                         # 在内存终端里运行
nsh test tests/form.test.tsx --target macos   # 只运行一个文件
nsh test --target macos --headless            # 屏幕上什么都不显示：每个平台都支持
```

窗口按视口大小打开（除非 `open` 指定，否则为 390 × 844），并且不会超出屏幕（在 macOS 上，`setViewport` 改变大小后窗口也不会超出屏幕；比屏幕还大时，左上角留在屏幕内）；在 iOS 和 Android 上，应用以设备的尺寸占满屏幕。在 macOS、Windows、GPUI 和 Linux 上，应用在后台运行：窗口照常显示，键盘留在你正在输入的应用里，步骤的点击、按键和快捷键直接发给这些窗口（`--foreground` 让它们成为当前活跃的应用）。应用以目标平台运行（`platform.os`）。
手动 `clock` 和 headless 时一样：`app.clock.runFor`、
`fastForward` 和 `setSystemTime` 立即推进应用的时间（计时器、每隔一帧的 `requestAnimationFrame`、`Date`），`app.wait(ms)`、`waitFor` 和 `waitUntil` 也会推进它；
平台每显示一帧，时钟前进一帧（1/60 秒），所以应用在动画时时间照常流逝。平台自身的动画、路由的 `delay` 及其 `parts` 的延迟按真实时间进行。`app.clock.pause()` 在 Windows、Linux 和 macOS 上可用：平台的动画按被暂停的时钟计时，停在原地直到 `runFor` 推进它，`resume()` 之后从停下的地方继续；其他真实平台以 `ERR_NSH_TEST_UNSUPPORTED` 拒绝。应用的请求和 headless
时一样交给测试：由 `network` 路由应答，没有路由匹配的请求会失败，`"live"` 则放行到 host 的真实网络；`app.requests()` 列出全部请求。
使用 `"live"` 时，socket 和 WebSocket 在 host 的网络上连接，否则和 headless 时一样被拒绝。
`storage` 在应用启动时就已写入应用存储，`app.storage()` 从应用中读取。`open` 给出的 `locale`、`localeSettings` 列出的语言与地区设置、`reducedMotion` 和 `safeArea`（包括取默认值时），`fontScale`（没有给出时为 1）以及 `uiScale` 不随平台上报的值变化，给出的 `colorScheme` 会切换系统外观（`"light"` 也一样），没有给出的则沿用平台自己的；
应用的剪贴板调用由测试自己的剪贴板应答（`clipboard` 是它的初始文本，`app.clipboard()` 和 `app.clipboardItem()` 读取它），机器的剪贴板保持不变；文本输入框自身的复制和
粘贴使用系统剪贴板。`host.params` 会传给应用，`app.host.send` 发送事件，应用打开的 URL 被记录下来供 `app.openedUrls()` 读取，而不会真正打开。
`host.handlers` 在 headless 运行，由测试回答应用的调用。`open` 会按目标检查它的选项：iOS 和 Android 上的 `width` 与
`height`、属于另一类设备的 `platform`（桌面或 web 上的手机平台，iOS 或 Android 上的桌面平台或另一种手机）、`host.handlers`、`modules`、`urlScheme`、`reservedRegions` 以及 `keyboardHeight` 会以
`ERR_NSH_TEST_UNSUPPORTED` reject，这样测试要么按写的那样运行，要么说明它需要什么。桌面平台的 `platform`（例如用 `"macos"` 获得桌面的鼠标和按键）
可以在任何桌面目标和 web 上运行，应用以该目标的平台运行，且总是桌面形态：在浏览器中页面无论宽度都以桌面形态启动；
不给 `platform`（或给 `"web"`）时，页面像浏览器一样自己判断形态（宽度至少 600 点时为桌面）。带有自己 Rust crate 的应用运行在 NSH 为该平台用这些 crate 构建的开发 host 中（Android 上和 `nsh run` 一样，只为设备的 ABI 构建）；
Rust 应用的 host 运行它的 root，所以 `open(".")` 在那里启动它，和 headless 时一样。

`nsh test --target tui` 在内存终端中使用终端渲染器运行测试，适合 CI。每次 `open` 使用独立的 surface 和数据目录。
用 `open(entry, { width, height })` 指定 point 尺寸；尺寸按应用 `nsh.json` 的 `tui.pointsPerCell` 向上取整为完整 Cell，
默认每个 Cell 为 8 × 16 points。`app.screenshot("cells.json")` 返回并保存 UTF-8 JSON：`format: "nsh-tui-cells"`、
`version: 1`、`width`、`height`，以及 `rows[y][x]` 中每个 Cell 的 `symbol`、`fg`、`bg`、`underline` 和 `modifiers`。
颜色使用 `reset`、小写 ratatui 颜色名、`#rrggbb` 或 `indexed:N`；修饰符是已启用样式名的数组，例如 `bold`、`italic`、
`underlined`。用 `new TextDecoder().decode(bytes)` 解码返回的字节，再解析 JSON，即可断言 Cell 快照。

在 web 上，应用运行在 headless 的 Chrome、Edge 或 Chromium 打开的开发 host 页面里：使用本机安装的浏览器，或
`--browser <PATH>` 指定的可执行文件（需要有浏览器：找不到时 `nsh test` 会列出它找过的位置）。整个运行共用一个浏览器，
每次 `open` 得到一个拥有独立存储的页面。输入是浏览器的可信输入，与用户的输入一样：鼠标点击、滚轮滚动和按键。

在 iOS 上，应用运行在 iOS 模拟器里的开发 host 中：使用 `--device` 指定的模拟器（名称或 UDID），否则使用已启动的模拟器，
再否则 `nsh test` 会启动最新的 iPhone。模拟器应用在你正在输入的应用后面打开，步骤直接发给模拟器中的应用。步骤是手指的触摸和软键盘的输入，
UIKit 收到它们的方式与在设备上相同。`setColorScheme` 切换模拟器的外观，`nsh test` 会在应用结束后把它恢复原样；屏幕是所模拟设备的尺寸。
`nsh test` 环境中由应用在 `capabilities.process.env` 里声明的变量，会传给模拟器中的应用，与桌面上一样（`nsh run --target ios` 也会传递）；
`HOME`、`TMPDIR` 和 `PATH` 是模拟器为应用设置的路径。

在 Android 上，应用运行在设备或模拟器上的开发 host 中：使用 `--device` 指定的那台（按序列号），否则使用 `ANDROID_SERIAL`
指定的那台，否则使用 `adb devices` 列出的第一台；并拥有独立的存储。像 `apksim`（`droidsim`）这样的宿主进程运行时直接连接 `127.0.0.1`，不需要 `adb reverse`。在本机 Android 模拟器（`emulator-<端口>`）上，测试 host
通过 `10.0.2.2` 连接开发机，接收测试步骤并加载资源。其他设备使用 `adb reverse`。安装和启动仍需要 ADB。
步骤是手指的触摸和键盘的按键，
应用的视图收到它们的方式与在设备上相同；`back` 是系统的返回。`setColorScheme` 切换设备的深色主题，`nsh test` 会在应用结束后把它恢复原样。
`nsh test` 环境中由应用在 `capabilities.process.env` 里声明的变量，会传给设备上的应用，与桌面上一样（`nsh run --target android`
运行 TSX 应用时也会传递）；`PATH`、`HOME`、`TMPDIR` 以及 Android 为每个应用设置的其他路径保持设备上的值。打包的应用
（`nsh package --target android`）使用设备上的环境。

### 不显示窗口

加上 `--headless`，运行时屏幕上什么都不会出现，就像 headless 的 Chrome：没有窗口、对话框、菜单和文件面板，没有 Dock 图标和托盘图标，也没有
Simulator 或 Android 模拟器的窗口。应用仍然运行在平台自己的开发 host 里，由它绘制、接收步骤的输入，`app.screenshot()` 也和有窗口时一样。
因此你可以一边工作，一边用一条命令在每个平台上检查应用和它的截图，在无人值守的机器上也可以：

```sh
nsh test --target macos --headless
nsh test --target ios --headless                            # 最新的 iPhone
nsh test --target ios --headless --device "iPad mini (A17 Pro)"   # 其他型号
nsh test --target android --headless
nsh test --target linux --headless                          # 不需要显示器
```

| 平台 | 运行方式 | 需要 |
|---|---|---|
| `macos`、`windows`、`gpui` | 窗口以完整帧率绘制，但不在屏幕上。 | 已登录的会话 |
| `linux`，以及 Linux 上的 `gpui` | 在 `nsh` 为这次运行启动的虚拟显示器上。 | Xvfb（`xvfb` 软件包） |
| `ios` | 在 NSH 自己的模拟器里，和你的模拟器互不影响。 | 带 iOS runtime 的 Xcode |
| `android` | 在 NSH 自己的无窗口模拟器里，或 `--device`、`ANDROID_SERIAL` 指定的已连接设备上。 | Android 模拟器和一个系统镜像 |
| `web`、`tui` | 本来就不显示任何东西。 | |

运行期间启动的东西（虚拟显示器、iOS 和 Android 模拟器）会随运行一起结束，按 Ctrl-C 也一样。两种模拟器保存在 NSH 的缓存目录里供下次使用：
第一次要等系统完成初始化，时间较长，之后几秒即可启动。同时进行的多次运行各用一台。`--device` 写你的某台模拟器，
运行所用的模拟器就和它同型号、同系统；Android 上可以写你的某个虚拟设备的名称，运行后它保持原样。

如果要一步步操作应用，又不想每次都重新启动，可以让它 headless 地开着，再附着上去（[驱动正在运行的会话](#驱动正在运行的会话)）：

```sh
nsh run --target ios --headless               # 在一个终端里
echo 'await app.press("text:+1"); await app.screenshot("now.png")' | nsh test --attach
```

不带 `--target` 时，`nsh test` 不依赖任何平台，只运行应用的逻辑和布局，是测试流程最快的方式；需要检查平台才有的部分（输入、文字和截图）时，
再加上平台和 `--headless`。

### 从标准输入给出步骤

如果传入的是应用的入口而不是测试，`nsh test` 会在真实网络下打开应用，让它运行 1.2 s，然后执行标准输入给出的步骤，
其中 `app` 就是这个应用：

```sh
echo 'await app.press("text:+1"); expect(app.texts()).toContain("1");' | nsh test App.tsx
```

这 1.2 s 让引擎的空闲垃圾回收在第一步之前运行，这样，如果应用丢掉了它仍在使用的对象，问题就会暴露出来：它的处理函数
不再生效。

### 驱动正在运行的会话

`nsh test --attach` 直接驱动你已经用 `nsh run` 或 `nsh dev` 打开的应用，就在它的窗口里，保持它现在的样子。有些问题只在那个
窗口里出现，比如开发了很久、热更新了很多次之后，这时就用它。另起的 `nsh test` 实例从头开始，复现不出这类问题。

在应用目录里运行，步骤从标准输入给出：

```sh
nsh run --target gpui                         # 一个终端里：你正在用的窗口
echo 'console.log(app.texts()); await app.press("text:+1"); await app.screenshot("now.png")' | nsh test --attach
```

可用的步骤和查询与[在真实平台上运行](#在真实平台上运行)相同：`press`、`type`、`scroll`、`hover`、`waitFor`、`texts()`、
`shows()`、`layout()`、`accessibility()`、`screenshot(path)` 等。它们用平台自己的输入作用在正在运行的应用上。`app` 就是这个
应用，马上可用，不会先等 1.2 s。

- `--attach` 选本机正在运行的会话。同时有几个会话时，选当前目录这个应用的那个。`--attach=<port>` 按端口指定会话
  （`nsh run` 打印的端口）。
- 一个会话可以连着几个宿主，比如一个 GPUI 窗口加一个浏览器。步骤默认发给最后连上的宿主。用 `--device <name>` 换一个：
  按会话终端里显示的名字，或按 `--target` 的平台名（`--device gpui`）。`nsh test --attach` 会打印它选中的宿主和其余宿主。
- 也可以给一个测试文件：`nsh test tests/repro.test.tsx --attach`。文件里的 `open("./App.tsx")` 会附着到正在运行的应用。
  这时 `open` 不接受选项，因为选项是给新应用做准备的：`storage`、`network`、`width`、`colorScheme` 等都会以
  `ERR_NSH_TEST_UNSUPPORTED` 拒绝。
- 步骤结束后应用照常运行，测试里关闭应用也不会让它退出。应用的请求照常走网络，所以 `app.requests()` 是空的。
- 步骤看到的是应用已经创建的视图。长列表在行接近屏幕时才创建它们，所以靠下的行要先 `scroll` 才能找到。
- `--target`、`--trace`、`--fps`、`--display`、`--foreground` 和 `--headless` 是给测试打开的应用做准备的，不能和 `--attach` 一起用。

macOS、Linux、Windows、GPUI 和 iOS 的开发宿主接受附着的步骤。其他宿主（Android、终端和浏览器）会明确报告不接受。

只有本机能驱动会话。开发服务器只在回环地址上接受附着的步骤，拒绝任何网页（包括它自己的页面），还要求一个令牌。会话把令牌
写在只有你的用户能读的文件里。网络上的其他机器、本机的其他用户和浏览器里打开的网页都无法驱动你的应用。

附着只用于开发。只有 `nsh run` 和 `nsh dev` 的宿主会连开发服务器、保留步骤需要的模型；打包的应用（`nsh package`）和正式构建的应用
两样都没有，也就无法附着。

示例中有可以参考的测试：Rust 应用见 `examples/gallery-rs`（`cargo test`，每个演示一个模块，以及 `App.test.tsx`），带 Rust crate
的应用见 `examples/rust-exports`，TSX 应用见 `examples/counter` 和 `examples/gallery/tests`（存储、输入框、长列表、模拟请求、
深色模式、手动时钟）。

## 用 --trace 跟踪

`--trace` 会打印测试所打开应用的每个挂载批次，标注它所属的步骤，以及每次提交的耗时。在 Rust 中，测试也能打印同样的内容：
`observe` 把每个批次连同它的步骤交给测试，`EngineConfig::trace` 通过 `log` crate 记录 `perf` 行（target `nsh::perf`；在测试中
安装一个 logger，例如 `env_logger`）：

```rust
let mut config = EngineConfig::new(Root::of::<my_app::App>());
config.trace = true;
let mut app = Headless::start(config).unwrap();
app.observe(|step, batch| nsh_testing::print_batch(&mut std::io::stdout(), step, batch));
app.press("Add").unwrap();
```

`nsh test` 可以对测试文件使用 `--trace`，也可以对应用入口使用，并从标准输入给出步骤：

```sh
nsh test App.test.tsx --trace
nsh test App.tsx --trace                                   # 首帧，然后空闲 1.2 s
echo 'await app.press("Add")' | nsh test App.tsx --trace    # 再加一次点击
echo 'await app.press("Add")' | nsh test App.tsx --trace --target ios   # 在 iOS 模拟器中做同样的事
```

加上 `--target` 时，跟踪来自真实平台：host 应用的批次标注在带来它们的步骤下，并附带 host 自己在设备硬件上测得的每次 commit
和事件的耗时。

它的用途：

- 检查应用（或某个 demo）能否无错误地构建、执行和渲染；
- 准确查看一次改动创建、移动或更新了哪些原生视图，以及数量；
- 测量首帧、一次点击以及每一帧滚动的开销；
- 在 CI 中发现回归。

### 读懂输出

下面是计数器示例按一次按钮的输出（`echo 'await app.press("+1")' | nsh test examples/counter/App.tsx --trace`），
有删节：

```text
✓ Bundled App.tsx (3255 B in 6.2 ms)
perf commit: 56 ops, 271µs (list js 5µs), 50 mount items, 15 nodes
perf first frame: eval 187µs, total 820µs
── open(App.tsx): 49 items
   LayoutDirection { rtl: false }
   Create { id: 2, kind: View }
   Create { id: 4, kind: Text }
   Insert { parent: 2, child: 4, before: None }
   ...
   Frame { id: 2, x: 0, y: 0, w: 390, h: 844 }
   Frame { id: 4, x: 24, y: 64, w: 342, h: 34 }
   ...
   Text { id: 4, text: "nsh counter", content: 342x34 @ 0,0 }
   Text { id: 14, text: "0", content: 36x77 @ 0,0 }
perf event Press on view 26
perf event js: 413µs
perf commit: 10 ops, 672µs (list js 7µs), 7 mount items, 18 nodes
── press(+1): 7 items
   Create { id: 42, kind: Text }
   Insert { parent: 32, child: 42, before: None }
   Frame { id: 32, x: 24, y: 366, w: 342, h: 43 }
   Frame { id: 42, x: 0, y: 23, w: 342, h: 20 }
   Text { id: 14, text: "1", content: 36x77 @ 0,0 }
   Text { id: 42, text: "• 1", content: 342x20 @ 0,0 }
   Text { id: 34, text: "Recent values: 1", content: 342x17 @ 0,0 }
✓ App.tsx › steps (1.4s)
```

#### 批次与 mount item

每个 `── step: N items` 块是一个 **mount 批次（mount batch）**，标注它所属的步骤：平台在一帧内应用到原生视图上的全部内容，一次性切换到
主线程完成。其中的每一行是一个 **mount item**：

| Item | 含义 |
|---|---|
| `Create { id, kind }` | 创建一个原生视图（`View`、`Text`、`Image`、`Scroll` 等）。 |
| `Insert { parent, child, before }` | 把视图放进父视图，位于某个兄弟视图之前（`None`：放在末尾）。 |
| `Remove` / `Delete` | 将视图从父视图中移除 / 释放视图。 |
| `ViewStyle { id, style }` | 视图的装饰：背景、边框、圆角、阴影、不透明度、变换等。 |
| `ViewProps { id, props }` | 触摸和无障碍设置、`testID`。 |
| `Events { id, events }` | 视图上报哪些事件（`EventMask(1)` 表示按压）。 |
| `Frame { id, x, y, w, h }` | 它在父视图中的位置和大小，单位为点。 |
| `Text { id, text, content }` | 文本视图排版后的文本。 |
| `Image { id, source, ... }` | 要加载的图片。 |

只发送发生变化的内容：一次只改变一个数字的点击只发送一个 `Text` item；视图不会收到默认样式，也不会收到空的事件掩码；
未变化的 frame 不会发送。一帧滚动如果没有露出新行，**根本不会产生批次**。

#### `perf` 日志行

| 行 | 含义 |
|---|---|
| `✓ Bundled App.tsx (3255 B in 14.3 ms)` | 打包耗时和 bundle 大小（开发配置）。 |
| `commit: 56 ops, 395µs (list js 6µs), 49 mount items, 21 nodes` | 一次提交：JS 排队的操作数、核心花费的时间（渲染组件、布局、diff）、绑定列表行花费的 JS 时间、产生的 mount item 数，以及存活的节点数。 |
| `turn: 2640µs (timers and tasks 1964µs)` | 一次带提交的轮次：总时间，以及提交前 JS 定时器和 Rust 组件任务花费的时间（Rust 组件在提交中渲染）。 |
| `first frame: eval 271µs, total 1235µs` | 执行 bundle 的时间，以及从启动到第一个批次的时间。 |
| `event Press on view 20` / `event js: 196µs` | 分发了一个事件，以及它的处理函数（及其引起的一切）在 JS 中花费的时间。 |

> [!NOTE]
> 无界面模式下文本使用近似的文本引擎测量，因此文本尺寸与设备上（使用 CoreText 或 Android 的文本布局）略有差异。
> 显式设置的 `lineHeight` 会用于行高；未设置时，行高为字号的 1.2 倍。字符宽度仍为近似值。布局逻辑、视图数量和操作数量则完全相同。

单次运行的耗时很大程度上取决于 CPU 的频率状态（刚从空闲中唤醒的机器会比较慢）。请在同一台机器上比较多次运行，取多次
运行中的最小值，并且更多地相信操作数和 item 数，而不是微秒数。

### 把工作量写成断言

`app.workCounts()` 在测试运行时读取 `--trace` 关注的那些计数，让测试把一个步骤的工作量固定下来。这些计数在每台机器、
每次运行上都相同，耗时则不然。一个步骤的工作量是前后两次读数之差：

```tsx
const before = app.workCounts();
await app.press("id:recolor");
const after = app.workCounts();
// 换一种颜色，不重新布局任何视图，也不测量任何文本。
expect(after.layouts - before.layouts).toBe(0);
expect(after.textMeasures - before.textMeasures).toBe(0);
expect(after.mountItems - before.mountItems).toBe(1);
```

在 Rust 中，`Headless::work_counts` 返回同样的计数（`nsh_core::WorkCounts`）。

### 滚动

```rust
app.scroll("id:photos", px(3000.0)).unwrap();
```

```sh
echo 'await app.scroll("id:photos", 3000)' | nsh test examples/gallery/Bench.tsx --trace
```

`scroll` 以每秒 60 帧、每帧 10 点的速度滚动列表，并打印每一帧的批次：

```text
perf commit: 55 ops, 1667µs (list js 771µs), 46 mount items, 414 nodes
── scroll(id:photos, 3000): 46 items
   Create { id: 792, kind: View }
   Insert { parent: 94, child: 792, before: None }
   ...
```

对于[列表](./lists.md)，这能展示虚拟化的实际效果：哪些帧绑定了新行、一行需要多少操作，以及没有露出新行的帧不产生任何
内容。要得到有意义的耗时，请使用 release 构建（`cargo test --release`、带 Rust crate 的应用用 `nsh test --release`，或源码检出中的 `./target/release/nsh`）。

### 在 CI 中

无界面测试不需要设备或显示器，因此可以在 Linux runner 上运行：Rust 应用的测试用 `cargo test`，`nsh test` 则只需要 CLI。只要有测试
失败，两者都以非零退出码退出：测试本身失败、应用无法构建或什么都没渲染、应用在某一步中抛出异常、应用的引擎因 panic
而停止（失败信息给出 panic 的内容和位置，该应用之后的步骤立即失败），都算失败。

```yaml
# .github/workflows/test.yml
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: native-shell/setup-nsh@v1
      - run: cargo test                            # Rust 应用的测试
      - run: nsh test --junit test-results.xml     # 它的 TypeScript 测试，或 TSX 应用的测试
```

（[native-shell/setup-nsh](https://github.com/native-shell/setup-nsh) 会在 Linux、macOS 和 Windows runner 上安装并缓存 `nsh` CLI；版本固定和其他 CI 系统的安装方式见[安装](./installation.md#github-actions)。）

`--junit <FILE>` 还会把结果写成 JUnit XML 报告，CI 服务（GitHub Actions 的测试报告、GitLab、Jenkins、Azure Pipelines）
会按测试展示它：每个测试文件一个 `testsuite`，每个测试一个 `testcase`，并附上失败的内容、位置和屏幕上的文字。

要守住性能，可以记录几个交互的 item 数（`--trace` 输出中的 `── … : N items` 行以及 `ops` / `mount items` 的数字），在它们
增长时让 CI 失败。这些计数是确定的；共享 CI 机器上的耗时则不是。

> [!NOTE]
> 测试在应用 `nsh.json` 声明的 `capabilities` 下运行，与设备上一致：应用没有声明的，在测试中同样被拒绝。

## 用于 UI 测试的 `testID`

无界面测试检查的是运行时渲染出的内容，它们的 `id:` 选择器按测试 id 查找视图。如果要用平台的测试工具（XCUITest、Espresso / UI Automator、Appium、Maestro）
驱动真实的原生 UI，请给视图设置测试 id：Rust 中用 `.test_id(…)`，TSX 中用 `testID`：

```tsx tabs
<View testID="add-to-cart" onPress={add} style={{ padding: 12 }}>
  <Text testID="cart-count">{`${count()} items`}</Text>
</View>
```

```rust tabs
view()
    .test_id("add-to-cart")
    .p_3()
    .on_press(add)
    .child(text(move || format!("{} items", count.get())).test_id("cart-count"))
```

| 平台 | `testID` 对应到哪里 |
|---|---|
| iOS | 视图的 `accessibilityIdentifier`（在 XCUITest 中为 `app.otherElements["add-to-cart"]`）。 |
| Android | 无障碍节点的 view id 资源名（在 UI Automator 中为 `By.res("add-to-cart")`）。 |

在 Rust 中测试 id 是每个元素的方法，组件的元素也不例外（`button().test_id("save")` 为组件的根视图命名）；`testID` 是每个元素以及每个 Rust 组件（`Button`、`Dialog` 等）都有的 prop。它不会改变屏幕阅读器读出的内容；那应该用
`accessibilityLabel`（参见[无障碍](./accessibility.md)）。在 `--trace` 的输出中，它出现在视图的 `ViewProps` item 里，
形如 `test_id: Some("add-to-cart")`。

## 另请参阅

- [性能](./performance.md)：这些数字里该关注什么
- [开发服务器与调试](./dev-server-and-debugging.md)
- [架构](./architecture.md)：操作、提交和 mount 批次
