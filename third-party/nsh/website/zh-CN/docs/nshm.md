---
title: nshm
description: "nshm（NSH 模块）：任何 Native Shell 应用都能用 nsh add 安装的组件、模块和类，可以是 Rust crate 或纯 TSX；版本、锁文件、共享安装、平台 nshm，以及如何编写和发布。"
order: 20
group: rust
---

# nshm

**nshm**（NSH 模块）为 Native Shell 应用提供组件、模块和类，就像 crate 为 Rust 程序提供代码。它有两种：

- **Rust nshm** 是一个 Rust crate，发布在 crates.io 或 Git 上。应用可以在 TSX 和 Rust 中使用它：同一份实现，在每个平台上都是原生的。
- **TSX nshm** 是 TSX 代码，发布为带版本标签的 Git 仓库，或发布到 crates.io。它被打进应用的 bundle，所以只用 TSX nshm 的应用不需要 Rust，nshm 也随应用的包和 OTA 更新一起发布。

例如 [nsh-omarchy](https://github.com/native-shell/nsh-omarchy) 为应用带来 [Omarchy](https://omarchy.org) 的风格：按钮、输入框、菜单、对话框、表格和图表，并随系统的 Omarchy 主题实时切换。

```sh
nsh add nsh-omarchy                  # 来自 crates.io
nsh add github:native-shell/nsh-omarchy  # 或来自 GitHub
```

然后用应用所写的语言使用它。**TSX 应用**中，只要 nshm 向 TSX 导出了组件、模块或类，`nsh add` 安装后就能直接使用：按它的标识导入即可，这里是 `nsh-omarchy`。不需要升级 NSH，也不需要自己写 Rust 代码来扩展，`nsh` 会用这个 crate 构建应用的宿主。

```tsx
// App.tsx
import { mount, signal, View } from "nsh";
import { Body, Button, Omarchy, Panel, Switch, Toaster, toast } from "nsh-omarchy";

function App() {
  // 使用系统当前的 Omarchy 主题绘制，并跟随它的变化。
  Omarchy.followSystem();
  const notify = signal(true);
  const saved = signal(0);
  const save = () => {
    saved.set(saved() + 1);
    toast({ title: "Settings saved" });
  };
  return (
    <View class="flex-1 gap-4 p-6 bg-background">
      <Panel title="Settings">
        <Switch label="Notifications" checked={notify()} onChange={({ checked }) => notify.set(checked)} />
        <Button label="Save" variant="primary" onPress={save} />
      </Panel>
      <Body>{`Saved ${saved()} times`}</Body>
      <Toaster />
    </View>
  );
}

mount(() => <App />);
```

**Rust 应用**中，它的组件就是 crate 里的函数：

```rust
// src/lib.rs：应用的根组件
use nsh_core::prelude::*;
use nsh_omarchy::tokens;

#[component]
pub fn App() -> impl IntoElement {
    // 使用系统当前的 Omarchy 主题绘制，并跟随它的变化。
    nsh_omarchy::init();
    let notify = signal(true);
    let saved = signal(0_u32);
    view()
        .flex_1()
        .p(px(tokens::SPACE_6))
        .gap(px(tokens::SPACE_4))
        .bg(move || tokens::background())
        .child(
            nsh_omarchy::panel("Settings")
                .child(
                    nsh_omarchy::switch("Notifications")
                        .checked(move || notify.get())
                        .on_change(move |on: &bool| notify.set(*on)),
                )
                .child(nsh_omarchy::button("Save").primary().on_press(move || {
                    saved.update(|n| *n += 1);
                    nsh_omarchy::toast(nsh_omarchy::Toast::new("Settings saved"));
                })),
        )
        .child(nsh_omarchy::body(move || format!("Saved {} times", saved.get())))
        .child(nsh_omarchy::toaster())
}
```

nshm 让功能不必成为 NSH 的一部分，也能交到需要它的应用手中：它按自己的节奏发布，只有安装它的应用才承担它的体积、构建时间和依赖。

## 使用 nshm

`nsh add` 可以从 crates.io、GitHub、任意 Git 地址或本地目录安装 nshm：

```sh
nsh add nsh-omarchy                                             # crates.io：最新版本
nsh add github:native-shell/nsh-omarchy                             # GitHub：默认分支，或 @<标签>
nsh add https://github.com/native-shell/nsh-omarchy.git --rev main  # 任意 Git 地址
nsh add --path ../nsh-omarchy                                   # 本地目录，按当前内容使用
```

它像 `Cargo.toml` 一样按包名把 nshm 记录到 `nsh.json` 的 `"dependencies"`：crates.io 上的写版本要求（`nsh add nsh-omarchy` 写入 `"^<解析到的版本>"`，`nsh add nsh-omarchy@0.3` 保留 `"0.3"`），其他来源写带 `"github"`、`"git"` 或 `"path"` 的对象。Git 上的 nshm 以标签（`v1.4.0` 或 `1.4.0`）作为版本，所以同样写版本要求；`--tag` 或 `--rev` 则固定到某个标签或提交。

```json
{
  "dependencies": {
    "nsh-omarchy": "^0.3.2",
    "acme-ui": { "github": "acme/ui", "version": "^1.4" },
    "my-gauge": { "path": "../my-gauge" }
  }
}
```

NSH 为应用用到的每个 nshm（包括 nshm 自己依赖的 nshm）解析出一个版本：所有要求都接受的最新版本。解析结果锁定在 `nsh.json` 旁的 `nsh.lock`（两者都随应用提交），所有命令都用锁定的版本构建，所以在你改动之前，应用在每台机器上构建出的都一样：

```sh
nsh update                 # 把每个 nshm 更新到其要求接受的最新版本（nsh-extra 提到当前 nsh 的版本）
nsh update nsh-omarchy     # 只更新这一个
nsh remove nsh-omarchy     # 从 nsh.json、nsh.lock 和应用的 crate 中移除
```

每个版本在一台机器上只安装一次，放在 `~/.nsh/nshms`（`NSH_HOME` 可以改 `~/.nsh` 的位置），所有用到它的应用共享这一份：来自 crates.io 的是 `nsh-omarchy/0.3.2/`，来自标签的是 `github.com/acme/ui/1.4.0/`，来自提交的是 `github.com/acme/ui/<提交>/`。用 `--path` 添加的目录就地读取。

如果某个目标平台的 Rust 依赖全部来自已安装的 nshm，框架会在 `~/.nsh/builds` 中以优化方式构建一次，供使用相同 nshm 的应用共享。第一次 `nsh run` 之后，直到 nshm 或 nsh 有更新才需要重新编译。切换到这个平台时，其他平台链接应用自有 crate 所用的本地 Cargo 工作区会保留。共享构建连续 30 天未使用后会被清理。

应用有自己的 crate 时，Rust nshm 还会加入该 crate 的 `[dependencies]`，应用的 Rust 代码可以直接使用。只要应用的 nshm 里有 Rust nshm，nsh 就会像对带 crate 的应用一样用它构建宿主，因此开发机和 CI 需要 Rust 工具链（[用 Rust 开发](./rust.md)）。nshm 全是 TSX 的应用只需 `nsh` 即可构建。

Rust 只来自 nshm 的应用，宿主用运行它的那个 nsh 构建：正式版用 crates.io 上它那个版本的 crate，nightly 用它自己那个提交的 crate，在源码目录里构建的 `nsh` 用该目录里的 crate。`nsh-extra` 与 nsh 一起发布，所以按版本要求依赖它的应用拿到的就是同一个 nsh 的 `nsh-extra`（有自己 crate 的应用，则是该 crate 所用 nsh 的那一份），并记录在 `nsh.lock` 中。为更早 nsh 写的要求（如 nsh 0.8 下的 `"^0.7"`）使用当前 nsh 的版本，`nsh update` 会把要求改成该版本；要求更新的 nsh 时会报错，同时指出两者，并提示用 `nsh upgrade` 升级 nsh（与 `bun upgrade` 升级 Bun 一致）。写了 `"path"`、`"github"` 或 `"git"` 的条目按原样使用。

有自己 crate 的应用也可以只在 `Cargo.toml` 里依赖 Rust nshm，和依赖其他 crate 一样，来自 crates.io、Git（仓库子目录里的 crate 也可以）或本地路径。`nsh` 会在该 crate 的依赖（直接或间接）里找出 Rust nshm，像 `"dependencies"` 里的一样链接：它们的 `#[native_module]` 入口在应用启动时运行，启用该 crate 打开的 feature，`nsh run`、`nsh test` 和打包都一样，TSX 也按标识导入它们。签名包会把 bundle 导入的这类 nshm 列入它需要的 nshm，和 `nsh.lock` 里的一样（[签名包](./signed-packages.md)）。同时列在 `"dependencies"` 里的只链接一次。

包含多个模块的 crate 把每个模块放在一个 Cargo feature 后面，应用只开启自己用到的，也只承担这些模块的体积、权限和商店声明。`--features` 用来开启它们，条目随之写成对象形式：

```sh
nsh add nsh-extra --features camera
```

```json
{
  "dependencies": { "nsh-extra": { "version": "^0.6.0", "features": ["camera"] } }
}
```

只有部分 target 需要其 Rust 的 nshm，可以用 `"targets"` 只为这些 target 链接，名字与 `platform.os` 相同：`macos`、
`windows`、`linux`、`ios`、`android` 和 `web`（Mac Catalyst 算 `ios`；GPUI 和终端宿主算所在机器的系统）。例如在 Web 上
用浏览器自己的识别器听写的应用：

```json
{
  "dependencies": {
    "nsh-extra": { "version": "^0.7", "features": ["speech"], "targets": ["macos", "windows", "ios", "android"] }
  },
  "resolve": { "alias": { "nsh-extra": "./src/speech-web.ts" } }
}
```

其他 target 不构建它的任何 Rust：这里 `nsh run --target web` 和 `nsh package --target web` 用预构建的 Web 运行时。
`nsh.lock` 在每个 target 上都一样。`nsh run`、`nsh dev` 和 `nsh package` 为它们构建的 target 链接 nshm，`nsh test`
为它运行的 target 链接（无头运行时是本机的系统）。`nsh check`、`nsh build`、`nsh publish` 和 `nsh dev --server-only`
面向所有 target，链接所有 nshm，因此应用的 TSX 会按 nshm 的声明检查，为其他 target 运行命令时 `.nsh/types` 也保留这些声明。

在不带这个 nshm 的 target 上，它的模块不存在。静态 `import` 它会让构建失败，除非像上面那样用 `"resolve"` 的 `"alias"`
给这个标识一个替身：只有不带这个 nshm 的 target 用替身，其他 target 导入模块本身。`import()` 它在每个 target 上都能构建，
在没有链接它的 target 上会 reject，所以放在 `platform.os` 判断后面的代码可以加载它。`"targets"` 只用于带 Rust 的
nshm（TSX nshm 在每个 target 上都是 bundle 的一部分），也只用于应用自己的条目：nshm 的依赖在它被链接的地方都会链接，
被某个已链接的 nshm 依赖的 nshm 也会链接，不论应用自己的条目怎么写。

[CLI：nsh add](./cli.md#nsh-add) 介绍了每种来源写法；[nsh update](./cli.md#nsh-update) 和 [nsh remove](./cli.md#nsh-remove) 介绍了其他命令。

## nsh-extra

`nsh-extra` 是 Native Shell 的官方模块集：只有部分应用需要的功能，每个都是这个 crate 的一个 Cargo feature，TSX 从 `nsh-extra` 导入，Rust 里调用 `nsh_extra::<模块>`。

| Feature | TSX | 作用 |
|---|---|---|
| `camera` | `Camera` | 在 iOS 和 Android 上用系统相机拍一张照片 |
| `location` | `Location` | 在用户允许后读取设备位置，支持 macOS、iOS、Android、Windows 和 Web |
| `photos` | `Photos` | 在用户允许后读取 iOS 上用户最近的照片 |
| `push` | `Push` | 在 iOS 上接收任意推送服务发来的远程通知，在 Android 上通过该服务的绑定接收 |
| `share` | `Share` | 在 iOS、Android、macOS、Windows 和 Web 上把文本、链接或本地文件交给系统的分享面板 |
| `speech` | `Speech` | 在 macOS、iOS、Android、Windows 和 Web 上把用户说的话随说随转成文字 |

### Camera

`Camera` 用系统相机拍一张照片：iOS 全屏显示系统相机，Android 启动相机应用。

```sh
nsh add nsh-extra --features camera
```

```tsx
import { Camera } from "nsh-extra";

if (await Camera.available()) {
  // 照片和 `Picker.pickImages` 选出的图片一样：JPEG、方向已摆正、在原生侧缩放。
  const photo = await Camera.takePhoto({ maxDimension: 2048 });
  if (photo) upload(photo.file);
}
```

用户取消时 `takePhoto` 返回 `null`；用户不允许应用使用相机时，它以错误码 `EACCES` 拒绝。应用可以在同一次点按里关掉 sheet 并请求拍照：相机会在 sheet 关好之后出现。没有相机可用的地方（桌面、Web、模拟器）`available()` 为 `false`，`takePhoto` 以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 拒绝。开启这个 feature 后，打包的应用会带上它需要的条目：iOS 上的相机用途说明（应用可以在 `ios.infoPlist` 里写自己的 `NSCameraUsageDescription` 文案），Android 上对相机应用的查询声明。

### Location

`Location` 在用户允许后读取设备位置：用 `current` 读一次，或用 `watch` 在位置变化时持续收到，形式和浏览器的 `navigator.geolocation` 一致。macOS 和 iOS 用 CoreLocation 读取，Android 用系统的 `LocationManager`（Android 12 起用它的融合定位，不需要 Google Play 服务），Windows 用 `Windows.Devices.Geolocation.Geolocator`，Web 用浏览器的 `navigator.geolocation`；应用第一次读取时，系统或浏览器会询问用户。只在应用使用期间读取，不支持后台定位。

```sh
nsh add nsh-extra --features location
```

```tsx
import { Location } from "nsh-extra";

if (await Location.available()) {
  const position = await Location.current({ accuracy: "high", timeout: 10_000 });
  showOnMap(position.coords.latitude, position.coords.longitude, position.coords.accuracy);

  const stop = Location.watch(
    (position) => moveMarker(position.coords),
    (error) => showError(error.code),
    { distanceFilter: 10 },
  );
  // 之后调用 stop()；启动它的组件销毁时也会停止。
}
```

- `available()` 在开启了该 feature 构建的 macOS、iOS、Android 应用（Android 上包括 `nsh run`）、Windows，以及有 `navigator.geolocation` 的浏览器中为 `true`；在 Linux、终端、headless 运行，以及以裸二进制运行的 Apple 应用（`nsh run --target macos`，没有 `Info.plist`，系统不会询问）中为 `false`。
- `authorization()` 不询问用户，直接给出当前允许的范围：`"notDetermined"`、`"whenInUse"`、`"always"`、`"denied"` 或 `"restricted"`。Web 只有 `"whenInUse"`（已允许）、`"denied"` 和 `"notDetermined"`（会询问）。`requestAuthorization()` 询问用户并给出回答；读取时会自动询问，只在想自己决定询问时机时才需要先调用。Android 12 起用户可以选择精确位置或大致位置，两者都是 `"whenInUse"`；用户第一次拒绝后 Android 还允许应用再问一次，所以 `authorization()` 在用户第二次拒绝前为 `"notDetermined"`，之后为 `"denied"`。Windows 上用户在“设置 > 隐私和安全性 > 位置”中控制访问权限。
- `current({ accuracy, timeout })` 给出一个 `Position`（`coords.latitude`、`longitude`、以米为单位的 `accuracy`、`altitude`、`altitudeAccuracy`、`heading`、`speed`，设备不知道的为 `null`；以及自 epoch 起的毫秒数 `timestamp`）。`altitude` 是海拔高度：Android 上取 Android 14 起定位结果携带的海拔（定位结果自身的高度是相对 WGS84 椭球面的），Windows 上取使用大地水准面（geoid）参考系时的海拔；没有时为 `null`。十秒内读到过的位置会立即返回。`accuracy` 可以是 `"best"`、`"high"`、`"balanced"`（默认）或 `"low"`。
- `watch(listener, onError?, { accuracy, distanceFilter })` 每有新位置就调用 `listener`，返回一个停止它的函数。`onError` 收到使 watch 结束的错误。
- 读取失败时得到一个 `Error`，其 `code` 为 `"EACCES"`（用户不允许）、`"ETIMEDOUT"`（`timeout` 内没有结果）、`"ERR_POSITION_UNAVAILABLE"`（设备找不到位置）或 `"ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"`（这里读不到位置）；选项超出范围时抛出 `RangeError`。

该 feature 会在 iOS 和 macOS 应用的 `Info.plist` 中加入 `NSLocationWhenInUseUsageDescription`，为沙盒化的 macOS 应用加入定位 entitlement，并在 Android 清单中加入 `ACCESS_FINE_LOCATION` 和 `ACCESS_COARSE_LOCATION` 权限。Windows 非打包应用无需声明任何条目。Rust 代码使用 `nsh_extra::location`：`available()`、`authorization().await`、`request_authorization().await`、`current(LocationRequest).await`，以及 `watch(LocationRequest)`，它的 `next().await` 给出每个位置（丢弃即停止）。

Rust 宿主可以通过 `nsh_extra::location::set_backend(Some(backend))` 为进程内的所有应用提供 `LocationBackend`。宿主负责请求授权和处理超时，通过 `LocationSink` 上报位置。`start` 为每次请求返回独立的 `LocationControl`。模块在 `current` 收到第一个结果后，或在应用停止或释放监听时，通过该句柄停止定位。`set_backend(None)` 让后续请求恢复使用平台定位服务。

### Photos

`Photos` 在用户允许后读取用户的相册：最近的照片、每张用来显示的缩略图，以及用户选中的那张照片，后者和 `Picker.pickImages` 选出的图片一样交给应用。它用于一条最近照片，用户按一下就能添加；`Picker.pickImages` 不需要权限，仍是从整个相册里挑选的方式。

```sh
nsh add nsh-extra --features photos
```

```tsx
import { Photos } from "nsh-extra";

if (Photos.access() === "notDetermined") await Photos.requestAccess();
const access = Photos.access();
if (access === "full" || access === "limited") {
  const recent = await Photos.recent({ limit: 20 });
  // 缩略图是小的 JPEG，字节留在原生侧。
  const thumbs = await Promise.all(recent.map((photo) => Photos.thumbnail(photo.id, { maxDimension: 240 })));
  const urls = thumbs.map((thumb) => URL.createObjectURL(thumb.file));
  // 按下时：照片按选中的图片那样准备好。
  const photo = await Photos.load(recent[0].id, { maxDimension: 2048 });
  upload(photo.file);
}

// 拍了新照片、删了照片或改了选择：重新读这条。
Photos.on("change", () => refreshStrip());
```

- `access()` 不询问用户，只告诉用户允许了什么：`"full"`、`"limited"`（用户选中的照片）、`"notDetermined"`、`"denied"` 或 `"unavailable"`。`requestAccess()` 第一次时询问用户并以回答 resolve；之后只有系统设置能改。
- `recent({ limit })` 按从新到旧给出图片（不给时 30 张，最多 1000 张），不含隐藏的照片，每张带 `id` 和 `size`。`thumbnail(id, { maxDimension })` 给出最长边不超过 `maxDimension` 像素（默认 256）、方向已摆正的 JPEG；`load(id, { maxDimension, quality })` 给出和 `Picker.pickImages` 一样准备好的照片。只存在 iCloud 上的照片会下载。没有访问权限时它们以 `EACCES` 拒绝，照片不存在时以 `ENOENT` 拒绝。
- 有限访问时，`presentLimitedPicker()` 显示系统的选择面板让用户更改选择，并以用户选中的 `id` resolve。
- `on("change")` 在相册变化时通知应用，用户允许读取后生效。
- Android、桌面和 Web 上 `access()` 为 `"unavailable"`，读取以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 拒绝。Android 只允许以照片为核心用途的应用读取整个相册（Google Play 对 `READ_MEDIA_IMAGES` 的政策）；其他应用使用系统的照片选择器，也就是 `Picker.pickImages` 显示的那个。
- 声明了 `"capabilities"` 的应用用 [`"picker": true`](./sandbox-and-capabilities.md#picker) 授予 `Photos`，和 `Picker` 用的是同一项能力：除 `access()` 外的每个函数都会先检查它。

开启这个 feature 后，打包的 iOS 应用会带上相册的用途说明（应用可以在 `ios.infoPlist` 里写自己的 `NSPhotoLibraryUsageDescription` 文案）。Rust 代码使用 `nsh_extra::photos`；用 `set_backend` 设置的 `PhotosBackend` 会代替系统相册应答（嵌入方自己的相册，或测试的照片）。

#### 内嵌的照片选择器

`PhotosPicker` 把系统的照片选择器放进应用的布局：iOS 17 及以上是一排相册照片，用户在里面选中照片、也能再取消选中，就像主流聊天应用在附件选项上方显示的那样。它由系统在应用进程外运行，所以不需要相册权限：应用只拿到用户选中的照片。

```tsx
import { PhotosPicker, Photos } from "nsh-extra";
import { Picker } from "nsh/picker";

let picker: { deselect(id: string): void } | undefined;
const selected = signal<string[]>([]);

{Photos.pickerViewAvailable() ? (
  <PhotosPicker
    ref={(node) => (picker = node)}
    selectionLimit={10}
    onChange={({ ids }) => selected.set(ids)}
    style={{ height: 120, borderRadius: 16, overflow: "hidden" }}
  />
) : (
  <Button onPress={() => Picker.pickImages({ multiple: true, limit: 10 })}>照片</Button>
)}

// 发送消息时：每张照片都按选中的图片那样准备好。
const photos = await Promise.all(selected().map((id) => Photos.loadPicked(id, { maxDimension: 2048 })));
// 附件上的移除按钮同时在选择器里取消选中。
picker?.deselect(id);
```

- 用户每次选中或取消选中一张照片，`onChange` 都给出当前所有选中照片的 id，按用户选中的先后排列，选择器上也按这个顺序给每张照片标序号。id 是不透明的；照片的字节留在原生侧，直到 `loadPicked(id, options)` 读取（选项同 `load`）。照片选中且选择器还在显示时 id 可读；之后以 `ENOENT` 拒绝。
- `selectionLimit` 限制最多选几张（默认 100，与 `Picker.pickImages` 一致；0 表示系统允许的最多张数），`filter` 显示 `"images"`（默认）、`"livePhotos"` 或 `"screenshots"`。
- 尺寸由样式决定：给它一个高度，用 `borderRadius` 和 `overflow: "hidden"` 做圆角。
- `pickerViewAvailable()` 为 `false` 的地方（iOS 16 及以下、Android、桌面和 Web）它不占空间、什么也不显示；应用改用 `Picker.pickImages` 让用户挑选。Android 的照片选择器需要较新设备上的系统扩展才能内嵌，Native Shell 暂未使用。
- `loadPicked` 和 `Photos` 的其他函数一样需要 `picker` 能力。

Rust 代码用 `photos_picker()` 创建它（`.selection_limit(10).on_change(..)`），通过 `component_ref::<PhotosPicker>()` 的 `PhotosPickerApi` 取消选中，用 `nsh_extra::photos::load_picked` 读取。

### Push

`Push` 向推送服务注册设备，把设备 token 交给应用，应用再把它发给自己的服务器。之后通知以事件的形式到达。iOS 上用的是系统的推送服务；Android 没有每台设备都有的推送服务，因此应用要链接一个推送服务的绑定，即基于 `nsh_extra::push`、封装该服务 SDK 的 crate：

```sh
nsh add nsh-extra --features push
```

```tsx
import { Notifications } from "nsh";
import { Push } from "nsh-extra";

if (await Push.available()) {
  // 显示通知需要用户授权；后台投递不需要。
  await Notifications.requestPermission();
  // token 可能晚于这次调用才到（离线时）：用事件接收，不要等待它。
  Push.on("token", ({ token }) => sendTokenToServer(token));
  Push.register().catch((error) => console.warn("not registered", error));
}

Push.on("press", ({ payload }) => openChat(payload));
Push.on("notification", ({ threadId }) => refreshInbox(threadId));
Push.on("background", async ({ payload }) => {
  const changed = await syncInbox(payload);
  return changed ? "newData" : "noData";
});

// 某个会话打开时，它的通知不弹横幅、不响铃。
function openConversation(threadId: string) {
  Push.setForegroundPresentation({ banner: false, sound: false }, { threadId });
}
function closeConversation(threadId: string) {
  Push.setForegroundPresentation(null, { threadId });
}
```

- `register()` 以 `{ token }` 完成，`token` 是推送服务要的字符串（iOS 上是十六进制）；设备未能注册时以服务给出的原因拒绝。服务要能连上才会答复，离线时这个 Promise 会一直等待：可靠的做法是 `on("token")`，token 变了它也会报告。每次启动都注册一次，`token()` 读取最近的一个。
- `press` 报告用户点按的通知，包括启动应用的那一条，它会等到第一个监听者。`notification` 报告应用在前台时到达的通知。两者都带它的 `id`、`threadId` 和推送服务发来的 `payload`。payload 是不可信输入。
- `background` 报告唤醒应用或在前台到达的投递（iOS 上是带 `content-available` 的那种，可见且带 `content-available` 的推送在前台到达时，也会报告给 `notification`；Android 上是绑定交来的投递）。系统会等它的监听者：返回一个 Promise 表示这项工作及其结果，须在投递到达后 25 秒内完成。到达时没有监听者的投递，最多等到到达后 5 秒。
- `setForegroundPresentation(presentation)` 决定应用在前台时通知怎么显示，`setForegroundPresentation(presentation, { threadId })` 决定某个 thread 的通知怎么显示；传 `null` 撤销。它们要在通知到达前设好（系统会立即询问），并对应用的所有界面生效。Android 上由绑定按它们发出通知。
- `closeThread(threadId)` 移除某个 thread（Android 上是通知分组）里已送达的通知，`Notifications.show` 显示的除外；`Notifications.close(id)` 移除单条。
- 独立运行的 iOS 应用里，以及应用链接了推送服务绑定的地方，`available()` 为 `true`。其他地方为 `false`，`register` 以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 拒绝；`closeThread` 也一样，Android 除外。
- 声明了 `"capabilities"` 的应用用 [`"notifications": true`](./sandbox-and-capabilities.md#notifications) 授予 `Push`，与 `Notifications` 用的是同一项能力。token、投递和它们的显示方式属于整个应用，所以除 `available()` 外的每个函数都先检查这项能力。

开启这个 feature 后，打包的 iOS 应用会带上 `remote-notification` 后台模式。`aps-environment` entitlement 来自应用签名所用的描述文件（[iOS 真机](./packaging.md#ios-真机)）。Android 上它不添加任何条目：推送服务的 SDK 自带它的 manifest 所需。Rust 代码（比如某个推送服务 SDK 的绑定）使用 `nsh_extra::push`：`on_event` 收到同样的事件，并带 token 的原始字节；`set_foreground_presentation_decider` 在原生侧决定每条通知怎么显示；iOS 的启动参数从 `nsh_platform_ios::on_application_event` 取得（[应用事件](./ios.md#应用事件)）。绑定实现 `PushProvider`（向它的服务注册设备），在自己的 `#[native_module]` 入口里用 `set_provider` 设上，再用 `provide_token`、`provide_registration_failure`、`provide_notification` 和 `provide_background` 报告服务送来的内容。点按绑定发出的通知会以 intent 的 extras 携带 payload 打开应用，`press` 收到的 `payload` 就是这些 extras（Android 不告诉是哪条通知，所以没有 `id` 和 `threadId`）。

### Share

`Share` 把文本、链接或本地文件交给系统的分享面板，由用户继续发送：发给另一个应用、消息、邮件、AirDrop 或存成文件。iOS 上是 `UIActivityViewController`，Android 上是 `Intent.ACTION_SEND` 的选择器，macOS 上是分享菜单（`NSSharingServicePicker`），Windows 上是系统分享面板（`DataTransferManager`），浏览器里是 `navigator.share`。

```sh
nsh add nsh-extra --features share
```

```ts
const Share: {
  available(): Promise<boolean>;
  show(content: ShareContent): Promise<ShareResult>;
};

interface ShareContent {
  title?: string; // 主题（邮件的主题行），面板有标题时也是它的标题
  text?: string;
  url?: string; // 链接：http(s)、mailto、应用自己的 scheme
  files?: string[]; // 本地文件的绝对路径，或 `${dataDir}/…`（最多 100 个）
  anchor?: ViewRef; // 面板是 popover 时（iPad、macOS）指向的视图
}

interface ShareResult {
  action: "shared" | "dismissed";
  target: string | null; // 用户分享到了哪里，用平台给的名字
}
```

一个旅行计划应用从分享按钮分享行程：

```tsx
import { Text, View, type ViewRef } from "nsh";
import { Share } from "nsh-extra";

function ShareButton(props: { trip: string }) {
  let button: ViewRef | undefined;
  const share = async () => {
    try {
      const { action } = await Share.show({
        title: "Weekend in Kyoto",
        url: `https://example.com/trips/${props.trip}`,
        anchor: button,
      });
      if (action === "shared") console.log("shared");
    } catch (e) {
      console.warn("cannot share", e);
    }
  };
  return (
    <View ref={button} role="button" accessibilityLabel="Share" onPress={share}>
      <Text>Share</Text>
    </View>
  );
}
```

- `show` 以用户的操作 resolve：`"shared"`，带上用户分享到的 `target`（iOS 上是 activity type，Android 上是应用的包名，macOS 上是服务的标题，Windows 上是所选应用的名称或 `AppUserModelId`，平台不告诉时为 `null`）；或 `"dismissed"`，表示用户关掉了面板。关掉面板是用户的回答，不是失败。`"shared"` 的含义以平台能知道的为准：iOS 上目标已完成分享（取消的邮件为 `"dismissed"`）；macOS 上服务报告已完成，或服务没有报告结果而用户回到了弹出菜单的窗口（拷贝、加入列表之后，邮件草稿仍开着时也算），服务报告取消、或没有报告且用户十分钟内没有回来时为 `"dismissed"`；Windows 上系统报告已完成，或用户选了目标后回到窗口（或窗口已关闭），取消、关闭面板或十分钟内没有回来时为 `"dismissed"`；Android 上用户选了一个应用，Android 不告诉该应用之后做了什么；Web 上 `navigator.share` 已 resolve。
- `show` 在以下情况 reject：`text`、`url`、`files` 一个都没有（空文本视同没有），或 URL 解析不了、会运行代码（`javascript:`）、指向本地文件（`file:`；请用 `files` 分享）时为 `TypeError`；超过 100 个文件、文本或标题超过 1 MiB、URL 超过 16 KiB 时为 `RangeError`；`capabilities.fs.read` 没有授予的文件为 `ERR_ACCESS_DENIED`，不存在的文件为 `ENOENT`，文件夹为 `EISDIR`；没有分享面板的地方，或平台不分享的内容（Android 应用自有存储之外的文件、浏览器里的文件、浏览器在此不允许分享或仍在显示之前那次分享的面板）为 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`。
- 面板打开时再调用 `show`，之前的 promise 立即 resolve 为 `"dismissed"`。iOS、macOS 和 Windows 上新面板取代旧面板；Android 和 Web 上旧面板留到用户关掉为止，旧面板打开期间浏览器拒绝新的分享。
- iPad 和 macOS 上面板是 popover：把打开它的视图（分享按钮，可以在页面、标题栏、对话框或另一个窗口里）交给 `anchor`，没有时显示在窗口中央。
- 应用的能力授予了分享时，iOS、Android、macOS（AppKit 窗口）、支持分享面板的 Windows 以及提供 `navigator.share` 且页面允许 `web-share` 的浏览器里 `available()` resolve 为 `true`；Linux、GPUI 窗口、终端应用，以及测试作答之前的无界面运行中为 `false`，此时 `show` 以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` reject，应用可以提供别的方式（比如复制链接）。
- 声明了 `"capabilities"` 的应用用 [`"share": true`](./sandbox-and-capabilities.md#share) 授予 `Share`，分享的每个文件也要能被 `fs.read` 读取。没有授予时 `available()` resolve 为 `false`，`show` 以一个 `Error` reject，其 `code` 为 `"ERR_ACCESS_DENIED"`，`permission` 为 `"share"`。

| 平台 | 分享面板 | 文件 |
|---|---|---|
| iOS | `UIActivityViewController`；iPad 上是 popover | 应用能读的任何文件 |
| Android | `ACTION_SEND` 的选择器（多个文件时 `ACTION_SEND_MULTIPLE`） | 应用自己存储中的文件（`process.dataDir`、缓存），以 `content:` URI 分享 |
| macOS | 分享菜单 `NSSharingServicePicker` | 应用能读的任何文件 |
| Windows | 分享面板 `DataTransferManager` | 应用能读的任何文件 |
| Web | 浏览器提供的 `navigator.share`，且页面允许 `web-share` | 文本和链接 |

这个 feature 不需要任何声明。iOS 上，应用说明了写入相册的理由时，面板才提供把图片存到“照片”：在 `ios.infoPlist` 中写 `NSPhotoLibraryAddUsageDescription`（[Info.plist 键与 entitlements](./packaging.md#infoplist-键与-entitlements)）。

Rust 代码使用 `nsh_extra::share`：`show(ShareRequest).await` 以 `ShareOutcome`（`action` 是 `ShareAction`，以及 `target`）或 `ShareError`（`code`、`message`）结束，`available().await` 告诉这里能否显示面板。

Rust 宿主可以通过 `nsh_extra::share::set_backend(Some(backend))` 为进程内的所有应用提供 `ShareBackend`。模块先检查应用的权限和分享内容，再调用宿主。宿主返回的 `ShareFuture` 在用户完成分享、取消分享或分享失败时给出结果。同一引擎里的新分享会取消上一次分享并释放仍在等待的 Future。`set_backend(None)` 恢复使用平台分享面板。

| TS | Rust |
|---|---|
| `await Share.available()` | `available().await -> bool` |
| `await Share.show(content)` | `show(request).await -> Result<ShareOutcome, ShareError>` |
| `title`、`text`、`url`、`files` | `ShareRequest::new().title(..).text(..).url(..).file(..)` |
| `anchor` | `.anchor(&element_ref)` |
| `result.action`、`.target` | `outcome.action`（`ShareAction`）、`outcome.target` |
| `error.code` | `error.code` |

```rust
use nsh_core::prelude::*;
use nsh_extra::share::{self, ShareAction, ShareRequest};

fn share_button(trip: &'static str) -> impl IntoElement {
    let button = element_ref();
    view()
        .element_ref(&button)
        .role(AccessibilityRole::Button)
        .accessibility_label("Share")
        .on_press(move || {
            let request = ShareRequest::new()
                .title("Weekend in Kyoto")
                .url(format!("https://example.com/trips/{trip}"))
                .anchor(&button);
            spawn(async move {
                match share::show(request).await {
                    Ok(outcome) if outcome.action == ShareAction::Shared => log::info!("shared"),
                    Ok(_) => {}
                    Err(error) => log::warn!("cannot share: {error}"),
                }
            });
        })
        .child(text("Share"))
}
```

在 `nsh test`（以及 `nsh_testing::Headless`）中，分享交给模块的模拟分享面板，它的名称是 `"nsh-extra/share"`。测试作答之前没有面板：`available()` resolve 为 `false`，`show` 以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` reject。测试通过 [`app.fake`](./testing-and-trace.md)（Rust 中是 `Headless::call_fake`）代替用户作答：

| 方法 | `args` | 作用和回答 |
|---|---|---|
| `answer` | `[{ action, target }]` | 这次运行从此有分享面板，用户按它回答每次分享：`"shared"`（有 `target` 时分享到它）或 `"dismissed"`。resolve 为 `null`。 |
| `hold` | `[]` | 这次运行从此有分享面板，用户让每个面板都开着：下一次分享把它回答为 `"dismissed"`。resolve 为 `null`。 |
| `shares` | `[]` | resolve 为应用分享过的内容，按顺序：`[{ title, text, url, files, anchored }]`（没给的为 `null`，`files` 是真实路径，`anchored` 表示面板是否指向这次分享的 `anchor`）。 |

```tsx
await app.fake("nsh-extra/share", "answer", [{ action: "shared", target: "com.apple.UIKit.activity.Mail" }]);
await app.press("label:Share");
expect(await app.fake("nsh-extra/share", "shares")).toHaveLength(1);
```

### Speech

`Speech` 把用户说的话变成文字（听写）：应用开始一个会话，系统监听麦克风，转写文本随说话逐步到达。macOS 和 iOS 使用系统的 Speech 框架识别，Android 使用设备上的语音识别服务（`SpeechRecognizer`），Windows 使用系统的听写（`Windows.Media.SpeechRecognition`），Web 使用浏览器的 Web Speech API；系统或浏览器会向用户请求一次麦克风权限（Apple 平台上还有语音识别权限）。Windows 的听写使用用户的联机语音识别，由用户在“设置 > 隐私和安全性 > 语音”中打开；关闭时会话以 `"not-allowed"` 结束。Linux 上没有识别器，终端应用（TUI 宿主，在任何操作系统上）也没有；用 GPUI 嵌入的应用在 macOS 和 Windows 上使用平台的识别器。显示麦克风按钮前先检查 `Speech.available()`：没有识别器的地方，会话会立即以 `"unavailable"` 结束。

```sh
nsh add nsh-extra --features speech
```

```ts
const Speech: {
  available(): Promise<boolean>;
  start(options?: SpeechOptions): SpeechSession;
};

interface SpeechOptions {
  /** 说话的语言，BCP 47 标签（"en-US"、"zh-CN"）；省略时为用户的语言。 */
  lang?: string;
  /** 用户说话时就报告结果（true，默认），或者只报告最终结果。 */
  interim?: boolean;
}

interface SpeechSession {
  on(event: "start", listener: () => void): () => void;
  on(event: "result", listener: (result: SpeechResult) => void): () => void;
  on(event: "end", listener: (end: SpeechEnd) => void): () => void;
  /** 到目前为止的完整转写。 */
  readonly text: string;
  readonly ended: boolean;
  stop(): void;
  abort(): void;
}

interface SpeechResult { text: string; isFinal: boolean }
interface SpeechEnd { text: string; error?: SpeechErrorCode }

type SpeechErrorCode =
  | "not-allowed" | "no-speech" | "audio-capture" | "network"
  | "language-not-supported" | "unavailable" | "failed";
```

```tsx
import { signal } from "nsh";
import { Speech, type SpeechSession } from "nsh-extra";

const transcript = signal("");
let session: SpeechSession | null = null;

function toggle() {
  if (session && !session.ended) {
    session.stop();
    return;
  }
  session = Speech.start({ lang: "en-US" });
  session.on("result", ({ text }) => transcript.set(text));
  session.on("end", ({ text, error }) => {
    if (error) console.warn("dictation ended:", error);
    else transcript.set(text);
  });
}
```

- `start` 立即返回会话。会话按顺序报告：麦克风打开、识别器开始监听时 `start`；转写每次变化时 `result`（`text` 始终是到目前为止的完整转写，应用照原样显示即可）；最后一次 `end`，之后不再有事件。`stop()` 停止监听，让识别器处理完已听到的内容。成功时会先收到一个 `isFinal: true` 的结果，再收到 `end`。`abort()` 立即结束会话，不带错误。麦克风只有一个，所以同一时间只运行一个会话：开始新会话会结束正在运行的会话。同一个应用在同一个视图里开始的新会话像 `abort()` 一样结束它，不带错误；进程里另一个应用或视图（嵌入应用的另一个 `AppView`）开始的会话以 `"audio-capture"` 结束它，因为麦克风被拿走了。
- `end` 带有最后的转写，会话失败时还带有 `error`，名称与 Web Speech API 一致：`"not-allowed"`（用户或系统不允许使用麦克风或语音识别，或应用在后台）、`"no-speech"`（没有听到说话）、`"audio-capture"`（无法使用麦克风）、`"network"`（识别器需要网络）、`"language-not-supported"`（识别器不认识 `lang`）、`"unavailable"`（这里没有识别器，或暂时不可用）和 `"failed"`。
- 选项类型不对时 `start` 抛出 `TypeError`，`lang` 不是语言标签时抛出 `RangeError`。
- macOS 和 iOS 上、有语音识别服务的 Android 设备上、有听写语言和麦克风的 Windows 上、支持 Web Speech API 的浏览器里（Chrome、Edge 等基于 Chromium 的浏览器，以及 Safari），以及应用给模块设置了自己的识别器的地方，`available()` 为 `true`。Linux 上和终端应用里为 `false`。
- 在 iOS 上，录音被打断或音频设备发生变化时，会话以 `"audio-capture"` 结束。识别失败或 `stop()` 超时时，请检查 `end.error`。`end.text` 可能仍是临时文本，只有 `isFinal: true` 的 `result` 才是最终结果。
- 在 Web 上，页面需要安全上下文（HTTPS，开发时也可以是 `localhost`）才能使用麦克风；用 iframe 嵌入应用的页面需要允许麦克风（`allow="microphone"`）。Chrome 使用它的在线服务识别，所以连接断开时报告 `"network"`。
- 声明了 `"capabilities"` 的应用用 [`"speech": true`](./sandbox-and-capabilities.md#speech) 授予 `Speech`。没有授予时 `start` 抛出一个 `Error`，其 `code` 为 `"ERR_ACCESS_DENIED"`，`permission` 为 `"speech"`。

开启这个 feature 后，打包的应用会带上它需要的条目：iOS 和 macOS 上的麦克风和语音识别用途说明（应用可以在 `ios.infoPlist` / `macos.infoPlist` 里写自己的文案），macOS 上的音频输入 entitlement，Android 上的 `RECORD_AUDIO` 权限和对语音识别服务的查询声明。在 Web 上，模块通过 wasm-bindgen 调用浏览器，所以 `nsh` 会用 `wasm-bindgen` CLI 构建应用的 Web 运行时（[在 Rust 中使用浏览器 API](./web.md#在-rust-中使用浏览器-api)）；站点本身不需要任何声明。

Rust 代码使用 `nsh_extra::speech`：`available().await`，以及 `recognize(SpeechRequest)` 返回的会话，它的 `next().await` 给出每个 `SpeechEvent`（`stop()`、`abort()`；丢弃它即中止）。用自己的方式识别语音的应用（自己的引擎或服务，比如嵌入 NSH 的应用）用 `set_backend` 给模块一个 `SpeechBackend`：之后每个会话都交给它，而不是系统的识别器。

```rust
use nsh_extra::speech::{self, SpeechEvent, SpeechRequest};

async fn dictate() -> String {
    let mut recognition = speech::recognize(SpeechRequest::default());
    let mut text = String::new();
    while let Some(event) = recognition.next().await {
        match event {
            SpeechEvent::Result { text: heard, is_final: true } => text = heard,
            SpeechEvent::End { .. } => break,
            _ => {}
        }
    }
    text
}
```

在 `nsh test`（以及 `nsh_testing::Headless`）中，会话运行在模块的模拟识别器上，它的名称是 `"nsh-extra/speech"`：会话立即开始监听，就像用户允许了麦克风；测试通过 [`app.fake`](./testing-and-trace.md)（Rust 中是 `Headless::call_fake`）调用这个模拟识别器，代替用户说话：

| 方法 | `args` | 作用和回答 |
|---|---|---|
| `hear` | `[text]` | 用户说出 `text`，即到目前为止的完整转写：正在运行的会话把它报告为非最终的 `result`（`interim: false` 时先留到结束）。resolve 为 `null`；没有会话运行时以 `no speech session listens` 拒绝。 |
| `end` | `[]` 或 `[error]` | 结束正在运行的会话：带 `error`（上面的错误码之一）时会话失败，否则像用户停下时一样：转写作为最终的 `result`，然后 `end`（什么都没听到时为 `"no-speech"`）。resolve 为 `null`；没有会话运行或 `error` 不是错误码时拒绝。 |
| `requests` | `[]` | resolve 为应用开始的会话，按顺序：`[{ lang, interim }]`，用户的语言时 `lang` 为 `null`。 |

```tsx
await app.press("label:Dictate");
await app.fake("nsh-extra/speech", "hear", ["hello"]);
await app.waitFor("text:hello");
await app.fake("nsh-extra/speech", "end");
```

## 应用自己的 Rust：`ext/`

需要自己写 Rust 的 TSX 应用（扫描器、解析器、数据库、原生视图）把 Rust 放在 `ext/`，与 `src/` 并列：`src/` 放应用的 TSX，`ext/` 放它的 Rust，每个目录一个 nshm crate。应用在 `nsh.json` 的 `"dependencies"` 里按路径列出每个 crate，TSX 像导入其他 nshm 一样导入它。`nsh init --template mixed` 创建的就是这种结构。

```text
my-app/
├── App.tsx                    入口
├── src/                       应用的 TSX 模块
├── ext/                       应用的 Rust
│   └── my-app-native/
│       ├── Cargo.toml         nsh-core 和这个 crate 自己的依赖
│       └── src/lib.rs         #[native_module("my-app-native")]
├── nsh.json                   "dependencies": { "my-app-native": { "path": "ext/my-app-native" } }
└── nsh.lock
```

磁盘占用分析工具 [Disktree](https://github.com/huacnlee/disktree) 就是这样构建的：界面是 `App.tsx` 和 `src/` 里的 TSX，文件系统扫描、SQLite 索引和删除文件是 `ext/disktree-native` 里的 Rust：

```json
// nsh.json
{
  "name": "disktree",
  "dependencies": {
    "disktree-native": { "path": "ext/disktree-native" }
  }
}
```

```rust
// ext/disktree-native/src/lib.rs（节选）
mod scanner;

use nsh_core::prelude::*;

/// Scans, browses and removes entries using the native disk index.
#[module]
pub struct DiskTree;

#[module]
impl DiskTree {
    /// Runs a filesystem operation with a JSON payload and returns its JSON result.
    pub async fn request(route: String, body: String) -> Result<String, String> {
        // async fn 在 TSX 中返回 Promise；blocking 让文件系统操作不占用 UI 线程。
        blocking(move || scanner::dispatch(&route, &body)).await
    }
}

#[native_module("disktree-native")]
fn native(registry: &mut Registry) {
    registry.module::<DiskTree>();
}
```

```ts
// src/runtime.ts
import { DiskTree } from "disktree-native";

const result = JSON.parse(await DiskTree.request("/scan", JSON.stringify({ path })));
```

为什么用 `ext/`，而不是把应用根目录做成 crate（`"rust": "."`）：

- **与其他 nshm 一样。** 应用自己的 Rust 和安装的 nshm 用同样的方式列出、锁定和构建；以后把 `ext/` 里的 crate 发布到 crates.io 或单独的仓库，只需改它在 `nsh.json` 里的条目。
- **每个 crate 独立。** 它有自己的 `Cargo.toml`、依赖和测试（在它的目录里 `cargo test`），并在 `~/.nsh/builds` 里优化构建一次，直到它改变。应用根目录仍是 TSX 项目。
- **接口小。** TSX 只能通过 `#[native_module]` 注册的内容访问 Rust，声明由 Rust 签名生成（`.nsh/types/<crate>.d.ts`），边界有类型，评审时一目了然。

把 crate 的 `Cargo.lock` 一起提交：在一份新检出的代码里，第一次构建从它锁定的版本开始。`ext/` 里有多个 crate 时，把它们放进同一个 Cargo workspace，共用一个锁文件；各有各的锁文件时，构建不会采用其中任何一个。

用 `cargo new --lib ext/<name>` 新增 crate，写上 `#[native_module("<name>")]`，再运行 `nsh add --path ext/<name>`。界面留在 TSX，需要原生性能、平台能力或 crates.io 生态的部分放进 Rust；必须原生的视图也可以由 crate 导出为组件（[Rust nshm](#rust-nshm)）。

## 编写 nshm

### Rust nshm

Rust nshm 是普通的 Cargo 库，根部有 `#[native_module("<标识>")]` 入口，与应用自己的 crate 相同：标识就是 TSX 导入它的名字，函数注册它导出的内容（[用 TSX 扩展 Rust 应用](./rust.md#用-tsx-扩展-rust-应用)）；TSX 应用的 Web 运行时只链接它导入的组件（[只链接应用导入的组件](./rust.md#只链接应用导入的组件)）。一个小例子：

```toml
# Cargo.toml
[package]
name = "my-gauge"
version = "0.1.0"
edition = "2024"
keywords = ["nshm"]

[dependencies]
nsh-core = "0.6"
```

```rust
// src/lib.rs
use nsh_core::prelude::*;

#[native_module("my-gauge")]
fn native(registry: &mut Registry) {
    registry.register::<Gauge>();
}

#[derive(Clone, PartialEq, Props)]
pub struct GaugeProps {
    /// The value shown, from 0 to 1.
    pub value: Prop<f32>,
}

/// A horizontal gauge.
#[component]
pub fn Gauge(props: GaugeProps) -> impl IntoElement {
    view()
        .h(px(8.0))
        .rounded_full()
        .bg(rgb(0xe5e7eb))
        .child(
            view()
                .h_full()
                .rounded_full()
                .bg(rgb(0x2563eb))
                .w(move || relative(props.value.get())),
        )
}
```

nshm 兼容的 NSH 版本就是它自己对 `nsh-core` 的版本要求（`nsh-core = "0.6"`，或用 `nsh-core.workspace = true` 沿用工作区的要求），`nsh add` 在编译前会与当前 `nsh` 比对。在 Cargo 工作区里开发的 nshm 会像 Cargo 一样从工作区取得版本号和这项要求；它本身就是工作区的根 package 时，取自它自己的清单。它的 TypeScript 声明由 Rust 类型生成，应用检查 TSX 时会像检查自己的 crate 一样检查对它的使用。

[nsh-omarchy 的 `src/lib.rs`](https://github.com/native-shell/nsh-omarchy/blob/main/src/lib.rs) 是一个完整的例子：它的组件由 `#[native_module("nsh-omarchy")]` 导出给 TSX，另有 `Omarchy` 主题模块。

应用按每个 `#[native_module]` set 所在的 crate 报告它链接的 Rust nshm：crate 的包名和版本。连同运行时版本和它提供的可选部件（`plot`、`rich-editor`、`zlib` 模块、`nsh-extra` 的 `extra-camera`……），这就是应用的宿主描述（`nsh_engine::host_profile`）；包在运行前会对照它检查自己的需要（[签名包](./signed-packages.md)）。发布 nshm 时像发布任何 crate 一样用版本号说明改了什么：链接 `0.3.4` 的应用能运行针对 `0.3.0` 到 `0.3.4` 构建的包；不兼容的改动发布 `0.4.0`。`nsh-extra` 等 NSH 自己的 nshm 跟随运行时的版本，包的 `minRuntime` 已经覆盖它们。

### 记录它的 API

宿主链接某个 nshm 的一个版本，却要运行针对其他版本构建的包，所以 Rust nshm 的每个版本都要说明自己提供了什么。在 nshm 的 crate 里运行 `nsh compat record`，写出它的 API 记录：

```text
nsh-api/
  types/my-gauge.d.ts   应用据以构建的声明
  since.txt             每个声明和成员首次出现的版本
```

```text
my-gauge.d.ts: Gauge 0.1.0
my-gauge.d.ts: GaugeProps 0.1.0
my-gauge.d.ts: GaugeProps.size 0.2.0
my-gauge.d.ts: GaugeProps.value 0.1.0
```

在设定好一次发布的版本号之后记录，并和 crate 一起提交：已记录的声明保留首次记录时的版本，新的声明取 crate 当前的版本。记录随 crate 一起发布，所以 `Cargo.toml` 的 `include` 列表要包含 `nsh-api/`。记录默认用 crate 的全部 feature 描述它，也就是任何应用都能链接到的 API；`--features` 可改为只描述指定的 feature。描述 crate 的程序生成在它的 `.nsh/` 里，和应用一样不纳入版本控制。

应用读取它锁定版本的记录。包要求的版本早于首次提供包所用内容（组件及其 props、模块的成员、类，以及它传入和拿到的值的类型）
的版本时，`nsh publish` 拒绝签名；应用的 `nsh.json` 接受这样的版本时，`nsh check` 给出警告
（[签名包](./signed-packages.md#native-code-a-package-needs)）。bundle 看不出的用法（例如用展开传入的 props）一律按全部
计算，类和函数返回的对象也是如此，因为包可能用到它们的任何成员。内联声明的成员（按所属导出计算）、给已有 prop 或参数的类型
新增的取值在记录里没有自己的版本，记录也不描述行为：检查看不到这些地方的变化。来自 Git 的 nshm 只按版本号区分：给每个版本打标签
（`v0.3.0`），打标签之后再改版本号；锁定的提交不是其版本标签时，`nsh publish` 和 `nsh check` 会给出警告。

### 在 CI 中检查它

在 nshm 的 crate 里运行 `nsh compat check`，当一次发布会让针对上个版本构建的包失效时，它会失败：

1. **最新。** 提交的 `nsh-api/` 与 `nsh compat record` 现在从源码写出的一致。
2. **随包发布。** `cargo package` 会把记录放进 crate。
3. **兼容。** 它把记录与不高于 crate 当前版本的最高已发布版本的记录比较。这个版本来自 crates.io；对 `publish = false` 的 crate，则来自其 `repository` 的版本标签（`v0.3.1`）。它像 `nsh add` 安装 nshm 一样被安装。在一条兼容的版本线内（宿主接受的范围，如 `0.3.0` 到 `0.3.4`），已发布的内容要保留：不能删除；声明只能放宽（联合类型增加取值、参数变为可选）；应用传入的对象只能增加可选成员；每个名字保留它的版本。新名字的版本要晚于上一次发布。不兼容的版本（`0.4.0`）会列出改动，但不会失败。出于安全原因的删除列在 `nsh-api/closed.txt` 中，每行一个 `<name> -- <reason>`，名字写法与检查报告的一致。

nshm 兼容或没有已发布的版本可比较时，它以 0 退出；不兼容、记录过时或没有随包发布时以 1 退出；读不到任何已发布版本（注册表或网络出错）时以 2 退出，这样 CI 能区分“未知”和“不兼容”。`--baseline 0.3.1` 与该版本比较，`--baseline <DIR>` 与某个目录中的 crate 比较，`--format json` 以带稳定代码的 JSON 输出结果。

```yaml
# .github/workflows/api.yml
name: API
on: [push, pull_request]
jobs:
  api:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: native-shell/setup-nsh@v1
      - run: nsh compat check
```

已发布的版本保留它发布时的记录，新名字在被记录时取 crate 当前的版本。所以在下一次发布的第一个 API 改动时就在 `Cargo.toml` 里设好它的版本，每次改动都运行 `nsh compat record` 并提交，然后发布。

### 打包的应用需要什么

用到系统功能的 nshm 在 `Cargo.toml` 里声明打包的应用需要什么：写在 `[package.metadata.nsh]` 下；只有某个 feature 需要时，写在 `[package.metadata.nsh.features.<feature>]` 下。`nsh` 构建安装包时，会把应用链接的每个 crate 的条目（按 Cargo 实际开启的 feature）加进去；开发宿主拿到其中的 iOS `Info.plist` 键和 Android 条目：

```toml
[package.metadata.nsh.features.scanner.ios.infoPlist]
NSCameraUsageDescription = "扫描相机对准的条码。"

[package.metadata.nsh.features.scanner.android]
permissions = ["CAMERA"]
queries = ['<intent><action android:name="android.media.action.IMAGE_CAPTURE"/></intent>']
application = ['<service android:name="com.example.scanner.Sync" android:exported="false"/>']
libraries = ["android/libs/scanner-glue.jar"]
```

| 键 | 添加的内容 |
|---|---|
| `ios.infoPlist` | iOS 应用 `Info.plist` 的键，与 `nsh.json` 的 `ios.infoPlist` 相同 |
| `ios.infoPlistStrings` | 这些键在其他语言下的文字，按语言给出，与 `nsh.json` 的 `ios.infoPlistStrings` 相同（[打包](./packaging.md#其他语言的-infoplist-文字)） |
| `ios.entitlements` | iOS 应用的 entitlements |
| `ios.linkerArgs` | 链接 iOS 应用二进制时使用的链接器参数，每一项都是独立的一项：静态框架的 category 需要 `-ObjC`，Swift 代码的运行时用 `-Wl,-rpath,/usr/lib/swift`，`-force_load` 后跟归档文件作为下一项 |
| `macos.infoPlist` | macOS 应用 `Info.plist` 的键，与 `nsh.json` 的 `macos.infoPlist` 相同 |
| `macos.infoPlistStrings` | 这些键在其他语言下的文字，与 `ios.infoPlistStrings` 相同 |
| `macos.entitlements` | macOS 应用的 entitlements |
| `android.permissions` | `<uses-permission>` 元素，写法与 `nsh.json` 相同（`CAMERA` 即 `android.permission.CAMERA`），支持字符串或 `{ name, maxSdkVersion?, usesPermissionFlags? }` 对象（例如 `{ name = "BLUETOOTH_SCAN", usesPermissionFlags = "neverForLocation" }`） |
| `android.features` | `<uses-feature>` 元素，写完整名称，支持字符串（必需）或 `{ name, required? }` 对象。声明了 `CAMERA` 但没有相机也能工作的 nshm 加上 `{ name = "android.hardware.camera", required = false }`，并为 `CAMERA` 同时对应的 `android.hardware.camera.autofocus` 加上同样的一条，Google Play 就会继续把应用提供给没有相机的设备（[硬件特性](./packaging.md#硬件特性)） |
| `android.queries` | manifest `<queries>` 里的 `<intent>`、`<package>`、`<provider>` 元素 |
| `android.application` | `<application>` 里的 `<service>`、`<receiver>`、`<provider>`、`<activity>`、`<meta-data>` 元素；`${applicationId}` 是应用的包名，其他占位符取应用的 `android.manifestPlaceholders` |
| `android.libraries` | Java 库：jar、Android 库（`.aar`）和 dex 文件，路径相对于 crate 的 `Cargo.toml`，打包方式与 `nsh.json` 的 `android.libraries` 相同（[Java 代码](./packaging.md#java-代码)） |

```toml
[package.metadata.nsh.ios]
# 静态框架的 category 能加载，它的 Swift 代码能找到运行时。
linkerArgs = ["-ObjC", "-Wl,-rpath,/usr/lib/swift"]
```

每一项是链接器的一个参数，而不是 `rustc` 的参数（`-ObjC`、`-Wl,-rpath,/usr/lib/swift`）。crate 依赖的框架不靠它：在 `build.rs` 里写 `cargo:rustc-link-lib=framework=<名称>`，Cargo 已经会把它带到应用的二进制，这个键是给前者表达不了的参数用的。这些参数按 crate 被读取的顺序合入应用 iOS 二进制，每个 crate 的条目挨在一起，`-force_load` 后面紧跟它要加载的归档文件；为应用构建的开发宿主也会带上，所以 `nsh run` 和 `nsh test` 不需要额外配置。

crate 不能设置 `android.manifestPlaceholders`，设置了会报错：占位符的值（例如某个服务的 key）属于应用，写在应用的 `nsh.json` 里。
两个 crate 带了同一个 Android 库的不同版本时，用应用在自己的 `android.libraries` 里列出的那个版本。两个库定义了同名资源时，
应用列出的库优先，其次是 crate 名排序靠前的（[Java 代码](./packaging.md#java-代码)）。

应用自己的 `nsh.json` 优先：它设置过的键保留它的值，数组（例如 `UIBackgroundModes`）合并，`android.permissions` 里列出的权限也保留应用自己的属性（覆盖 crate 和 AAR 库的声明；NSH 为自身内置功能声明的权限始终保持无条件声明）。多个 crate 或 AAR 库声明同一权限时，`maxSdkVersion` 取更宽的范围（省略表示适用全部 API 级别）；其中任何一个要求某个硬件特性，它就是必需的，除非应用在 `android.features` 里列出了它。两个 crate 给同一个键设置了不同的值（例如两段不同的相机用途说明），或多个 crate / AAR 库对同一 Android 权限设置了不同的 `usesPermissionFlags`（包括设置 `"neverForLocation"` 与省略的差异）时，由应用在 `ios.infoPlist`、`ios.entitlements`、`macos.infoPlist`、`macos.entitlements` 或 `android.permissions` 里写这个键来决定；应用没写之前，Android 构建（打包与 `nsh run --target android`）或对应 Apple 平台的打包会报错并指出冲突双方。NSH 自己设置的键（包标识、版本等）不能由 crate 设置。

crate 翻译的是各 crate 在 `ios.infoPlist`（macOS 是 `macos.infoPlistStrings` 翻译 `macos.infoPlist`）里设置的键，按它们的措辞翻译；按应用开启的 feature 没有 crate 设置的键（例如所在 feature 没开），它的翻译会被略过并给出警告。应用只采用自己支持的语言的 crate 翻译，即 `locales` 里的语言或应用自己 `ios.infoPlistStrings`（`macos.infoPlistStrings`）里的语言（写一个空的 `{}` 就是只声明语言、不写自己的文字），所以 crate 可以带上很多语言，而不会给应用增加语言。应用自己设置了的键不采用任何 crate 的翻译，因为那些翻译说的不是应用自己的文字。两个 crate 对同一个键给出不同的翻译时，同样由应用在 `ios.infoPlistStrings`（`macos.infoPlistStrings`）里写这个键来决定。

在应用旁边开发时用 `nsh add --path ../my-gauge`，按目录当前内容使用。发布方式与普通 crate 相同（`cargo publish`），加上关键词 `nshm`，便于在 [crates.io](https://crates.io/keywords/nshm) 上找到；也可以推送到 Git 并给版本打标签。

### 在 Rust 中显示系统界面和交出文件

显示系统界面（选择器、分享面板、菜单）或把文件交给系统的模块，使用与 NSH 自己的模块相同的公开扩展点，因此行为也一致：

| 需要 | 扩展点 |
|---|---|
| 检查应用传入的文件路径，规则与 `fs/promises` 读取相同 | `sys.readable_file(path)`（`sys: System` 参数）：在 `capabilities.fs.read` 内或用户粘贴、拖入的文件时返回真实路径，否则为 `ERR_ACCESS_DENIED`、`ENOENT`、文件夹为 `EISDIR`，Web 上为 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` |
| 在什么之上弹出（iOS） | `run_on_main_thread` 任务里的 `nsh_platform_ios::presenting_controller(mtm)`（[iOS](./ios.md#在-rust-中弹出视图)） |
| 从哪里显示（macOS） | `run_on_main_thread` 任务里的 `nsh_platform_macos::presenting_view(mtm)`（[macOS](./macos.md#在-rust-中显示系统界面)） |
| 在什么之上显示（Android） | `run_on_main_thread` 任务里的 `nsh::presenting_activity(env)`（[Android](./android.md#在-rust-中显示系统界面)） |
| 拥有它的窗口（Windows、Linux） | `run_on_main_thread` 任务里 `nsh_platform_windows`（`HWND`）或 `nsh_platform_linux`（`gtk::Window`）的 `presenting_window()`（[Windows](./windows.md#在-rust-中显示系统界面)、[Linux](./linux.md#在-rust-中显示系统界面)） |
| 某个元素的视图，供属于它的 popover 或菜单使用 | `native_view`，传入元素 `ref` 的节点（`NodeRef` 参数）：`nsh_platform_ios` 或 `nsh_platform_macos` 的 `native_view(mtm, node)`，Android 上的 `nsh::native_view(env, node)`，`nsh_platform_linux::native_view(node)`；Windows 上 NSH 自己绘制元素，用 `nsh_platform_windows::element_bounds(node)`：元素所在的窗口和它在其中的边界 |
| 启动另一个应用并取回结果（Android） | `nsh::activity::start_for_result`（[Android](./android.md#在-rust-中启动-activity)） |
| 让另一个应用读取应用存储中的文件（Android） | `nsh::activity::content_uri(env, path)` |
| Java 监听器或回调（Android） | `nsh::proxy::implement`（[Android](./android.md#用-rust-实现-java-监听器)） |
| API 以广播作答（Android） | `nsh::receiver::register(env, action, handler)`（[Android](./android.md#在-rust-中接收广播)） |

先检查路径再交出：应用无权读取的文件不会到达另一个应用。原生视图和窗口只用于锚定和显示系统界面：模块绝不修改、重新挂载、改变样式或移除 NSH 拥有的视图。在没有这些扩展点的嵌入后端（GPUI）下，视图和窗口为 `None`，模块应退回其他做法或报告该界面不可用。

### 封装原生 SDK

封装 Apple SDK 的 nshm 在 `#[cfg(target_os = "ios")]` 或 `#[cfg(target_os = "macos")]` 下从 Rust 调用它。通过 `objc2` 系列 crate 使用的系统 framework 无需更多设置。厂商预编译的库（`.xcframework` 或 `.a`）由 nshm 自己的 `build.rs` 链接：Cargo 会把所有依赖的 `rustc-link-lib` 和 `rustc-link-search` 传给应用的可执行文件，应用本身不用写任何配置，NSH 也没有按平台的 SDK 设置。

```rust
// build.rs
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("ios") {
        return;
    }
    // 模拟器和 Mac Catalyst（`nsh run --target catalyst`）也是 iOS 目标。
    let slice = match std::env::var("CARGO_CFG_TARGET_ABI").as_deref() {
        Ok("sim") => "ios-arm64_x86_64-simulator",
        Ok("macabi") => "ios-arm64_x86_64-maccatalyst",
        _ => "ios-arm64",
    };
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-search=native={root}/vendor/Sdk.xcframework/{slice}");
    // +whole-archive is -force_load: it keeps Objective-C categories, like -ObjC.
    println!("cargo:rustc-link-lib=static:+whole-archive=Sdk");
    println!("cargo:rustc-link-lib=framework=AdSupport");
}
```

- 用 `rustc-link-lib`，不要用 `rustc-link-arg`：链接参数只作用于本 crate 自己的目标。
- 静态库的隐私清单条目写进应用的 `ios.privacyManifest`。
- NSH 不嵌入动态 framework，优先使用 SDK 的静态版本。
- 许可证要求用户能替换的库（LGPL，例如 libmpv）只能动态链接，由应用自己携带；NSH 的打包没有对应设置。像上面那样在 nshm 的 `build.rs` 里链接它（`rustc-link-lib=framework=…`、`rustc-link-search=framework=…`）。可执行文件的运行路径写在应用的 `.cargo/config.toml` 里（在 `[target.aarch64-apple-darwin]` 下写 `rustflags = ["-C", "link-arg=-Wl,-rpath,@executable_path/../Frameworks", "-C", "link-arg=-Wl,-rpath,<framework 所在目录>"]`），因为 crate 的 `rustc-link-arg` 到不了 `nsh run`、`nsh check`、`nsh test`。`nsh package --target macos` 之后，把 framework 复制到应用的 `Contents/Frameworks/`，用 `install_name_tool -delete_rpath` 去掉开发时的运行路径，再按先 framework、后应用的顺序，用打包时的身份重新签名（`codesign --force --sign <身份> --options runtime --entitlements <应用的 entitlements>`，ad hoc 包用 `--sign -`），最后用 `codesign --verify --deep --strict` 检查。
- 在 Linux 和 Windows 上，同样由 `build.rs` 链接 SDK（Linux 上是 `.a` 和 `.so`，Windows 上是 `.lib`）。NSH 同样不会把共享库（`.so`、`.dll`）放进包里；请优先使用 SDK 的静态版本。

### TSX nshm

TSX nshm 是一个文件夹，通常就是整个 Git 仓库，由其中的 `nsh.json` 描述：包名和版本、适用的 NSH 版本，以及导出的内容，即每个标识对应的 TSX 入口文件：

```json
{
  "name": "acme-badge",
  "version": "0.1.0",
  "nsh": ">=0.6",
  "exports": { "acme-badge": "src/index.tsx" },
  "dependencies": { "acme-icons": { "github": "acme/icons", "version": "^1" } }
}
```

```tsx
// src/index.tsx
import { Text, View } from "nsh";

/** A rounded label. */
export function Badge(props: { label: string }) {
  return (
    <View class="rounded-full bg-primary px-2 py-0.5">
      <Text class="text-xs text-primary-foreground">{props.label}</Text>
    </View>
  );
}
```

导出的标识是包名本身或以它开头（`acme-badge`、`acme-badge/icons`），文件都在仓库之内。应用像导入自己的模块一样导入它，`nsh check` 用它的源码检查应用的 TSX。给版本打标签即发布（`git tag v0.1.0 && git push --tags`），标签的版本必须与 `nsh.json` 里的一致。

`nsh add` 读取 Git 仓库根目录的 `nsh.json`。如果 nshm 放在大仓库的某个文件夹里，或者一个仓库有多个 nshm，就从各自的文件夹分别发布到 crates.io。在 `nsh.json` 旁放一个 `Cargo.toml` 和一个空的 `src/lib.rs`：

```toml
[package]
name = "acme-badge"
version = "0.1.0"
edition = "2024"
license = "MIT"
description = "A rounded label for Native Shell apps"
keywords = ["nshm"]
include = ["nsh.json", "src/**"]
```

```json
{
  "nsh": ">=0.9",
  "exports": { "acme-badge": "src/index.tsx" }
}
```

这个 `nsh.json` 不写 `name` 和 `version`，它们取自 crate。用 `cargo publish` 发布后，应用运行 `nsh add acme-badge` 就能安装。crate 只用来携带 TSX，所以这些应用仍然不需要 Rust，但需要 NSH 0.9 或更高版本。

Rust nshm 也可以导出 TSX：在 `Cargo.toml` 旁放一个带同样 `"exports"` 的 `nsh.json`，写基于其原生模块的 TSX 辅助代码。这时它的名字和版本取自 crate。

### 依赖

nshm 在自己的 `nsh.json` 的 `"dependencies"` 中列出需要的 nshm，写法与应用相同：来自 crates.io 或 Git，版本要求尽量宽到它能工作的范围，这样应用和它用到的其他 nshm 才能协调出同一个版本。已发布的 nshm 不能依赖本地目录，也不能写 `"targets"`：链接到哪些 target 由应用决定（[使用 nshm](#使用-nshm)）。某个包从哪里来由应用自己的条目决定：应用可以从 fork 或本地目录取它的 nshm 所依赖的 nshm，而这些 nshm 的版本要求依然有效。

如果 nshm 的 Rust 代码用到另一个 nshm 的 crate（例如基于相机 nshm 的扫码 nshm），除了照常在 `Cargo.toml` 里依赖它，还要在旁边的 `nsh.json` 里列出它，来源和版本要求与 `Cargo.toml` 一致：

```json
{
  "exports": {},
  "dependencies": { "acme-camera": "^1" }
}
```

这样，只安装扫码 nshm 的应用会同时链接两者，相机的 `#[native_module]` 和 `#[native_components]` 入口也会运行。在没有自己 crate 的应用里，只写 Cargo 依赖做不到这一点：相机的代码会编译进去，但它的原生组件没有注册，显示为空白。

- **保留 `"exports"`，空对象也行。** `Cargo.toml` 旁的 `nsh.json` 只有写了 `"exports"` 或 `"platform"`，`nsh` 才把它当作 nshm 自己的配置。否则它会被当作应用的配置（例如 nshm 的演示应用），其中的 `"dependencies"` 会被忽略。
- **列出的 Rust nshm 要在 crate 根有 `#[native_module]`。** 不向 TSX 导出内容时，函数体留空即可。
- **发布 crate 时带上 `nsh.json`。** 如果 `Cargo.toml` 写了 `include`，把这个文件加进去。

### 构建脚本

当应用的 crate 或它使用的 nshm 要求的 NSH 版本与正在构建它的 `nsh` 不同时，nsh 会以*重定向*（retarget）方式构建它：在构建自己的工作区中生成一份清单副本，源代码、构建脚本和 features 都不变，只把 NSH 依赖换成当前版本。此时 Cargo 交给构建脚本的 `CARGO_MANIFEST_DIR` 是这个生成的文件夹，而不是 crate 自己的文件夹，Cargo 也没有任何设置可以改变这一点。按 crate 相对路径读取文件的构建脚本（`Cargo.toml` 旁的文件、用于读取版本的工作区根清单）可以从生成的清单旁的 `nsh-source-dir` 文件中找到自己的文件夹：其中是 UTF-8 编码的绝对路径。只有重定向构建才有这个文件，因此脚本应回退到 `CARGO_MANIFEST_DIR`：

```rust
// build.rs
use std::path::PathBuf;

/// The crate's own folder, also when nsh builds it retargeted.
fn crate_dir() -> PathBuf {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    match std::fs::read_to_string(format!("{manifest}/nsh-source-dir")) {
        Ok(dir) => {
            println!("cargo:rerun-if-changed=nsh-source-dir");
            PathBuf::from(dir.trim())
        }
        Err(_) => PathBuf::from(manifest),
    }
}

fn main() {
    let root = crate_dir().join("../../Cargo.toml");
    println!("cargo:rerun-if-changed={}", root.display());
    let version = std::fs::read_to_string(&root).unwrap();
    // …
}
```

脚本只在 `nsh-source-dir` 存在时才监视它：Cargo 会把不存在的被监视文件视为已更改，导致每次构建都重新运行脚本并重新编译 crate。构建脚本一旦输出任何 `cargo:rerun-if-changed`，Cargo 就不再在包内任意文件变化时重新运行它，只在列出的文件变化时运行：请列出脚本读取的每一个文件。以 crate 为基准的相对路径传给 `cargo:rerun-if-changed` 时同样会按 `CARGO_MANIFEST_DIR` 解析：请用 `crate_dir()` 得到的绝对路径。crate 源代码中的 `include_str!` 和 `include_bytes!` 相对于源文件，无需处理。

## 平台 nshm

nshm 可以提供自己的 target，例如 NSH 不构建的平台：在 `nsh.json` 中写 `"platform"`，并在 crate 中提供名为 `nsh-platform-<name>` 的二进制。crate 只提供 target 时不需要 `#[native_module]`；没有它时，应用不会链接这个 crate，也不会因此变成 Rust 应用：

```json
{ "name": "nsh-harmony", "version": "0.1.0", "platform": "harmony" }
```

`nsh add nsh-harmony` 之后，应用的 `nsh run`、`nsh dev`、`nsh test` 和 `nsh package` 带上 `--target harmony` 时，会构建这个二进制（在应用的 `.nsh/platforms/harmony` 中，不改动共享安装）并把它作为[外部 target](./cli.md#外部-target) 运行。以 `nsh-platform-<name>` 安装在 `PATH` 上的平台不必是 nshm，所有应用都能用；应用的 nshm 优先。[构建平台](./platform-extensions.md)介绍了平台需要实现什么。

## 安全

nshm 的构建脚本和过程宏会在应用构建时执行，它的代码（无论 TSX 还是 Rust）以应用的权限运行。应用依赖图里的任何 crate 还能通过 `[package.metadata.nsh]` 给打包的应用加系统权限、清单组件、Java 库和 Android 库（连同其中的原生代码）、entitlements 以及链接器参数。请像审查应用自己的代码一样审查它的源码和 `nsh.lock` 的变更。
