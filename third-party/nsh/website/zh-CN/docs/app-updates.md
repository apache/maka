---
title: 应用更新
description: "让打包后的应用自我更新：从 GitHub Releases 或自己的服务器，清单签名，下载校验。"
order: 40
group: delivery
---

# 应用更新

`nsh/updater` 让打包后的应用检查新版本、下载并替换自己。界面由你自己画，模块只提供状态和动作。它更新的是整个应用；如果只想更新打包应用的 TSX，请看 [OTA 更新](/zh-CN/docs/ota-updates)；如果只想给宿主应用下发 NSH 界面，请看[签名包](/zh-CN/docs/signed-packages)。

| 平台 | 行为 |
| --- | --- |
| macOS、Windows、Linux | 检查、下载、替换应用并重启 |
| Android（直发 `.apk`） | 检查、下载并校验 APK，拉起 Android 系统安装器 |
| iOS、Android（Play 商店 `.aab` / `--link`） | 只检查，并给出引导用户前往的链接 |
| Web | 无需处理，部署即更新，`checkForUpdate` 返回 `null` |
| 所有原生平台 | 以签名包运行更新的 TSX 版本（见 [OTA 更新](#ota-更新)） |

## 设置来源

从 GitHub Releases 更新，写在 `nsh.json`：

```json
{ "version": "1.2.0", "updater": { "github": "owner/repo" } }
```

从自己的服务器更新必须配签名密钥，否则谁控制了服务器，谁就控制了应用运行的代码（`nsh keygen keys/update`，`.secret` 不要放进仓库）：

```json
{
  "version": "1.2.0",
  "updater": {
    "url": "https://dl.example.com/app/latest.json",
    "publicKey": "<keys/update.pub 的内容>"
  }
}
```

`github` 也可以配 `publicKey`，配了之后会拒绝未签名的清单。

想让自愿参加的用户收到 beta，再加一个频道：按名字声明的另一份清单。应用代码把用户的选择作为名字传入（`checkForUpdate({ channel: "beta" })`），不能传地址，所以更新从哪来仍由包决定（[频道](../modules/nsh-updater.md#频道)）。

```json
"updater": {
  "url": "https://dl.example.com/app/latest.json",
  "channels": { "beta": "https://dl.example.com/app/beta/latest.json" },
  "publicKey": "<keys/update.pub 的内容>"
}
```

### 运行时指定的更新源

应用在运行时才知道服务器地址时，可以在打包时配置签名公钥，并允许应用代码指定清单。

```json
{
  "updater": {
    "source": "runtime",
    "publicKey": "<keys/update.pub 的内容>"
  }
}
```

调用 `checkForUpdate({ url })` 时传入清单地址。配置 `packages.roots` 后，OTA 也可以通过
`checkForPackage({ url })` 使用这项授权。两种检查可以使用同一份签名清单，也可以使用各自的清单。
每次检查时都传入地址的应用可以省略 `nsh.json` 里的 `github` 和 `url`。

明文 HTTP 更新源需要在 `updater` 下显式配置 `"allowHttp": true`。签名与清单放在同一目录。
通过明文 HTTP 获取的压缩包、增量补丁、更新说明和 OTA 包必须与清单同源。NSH 内置的下载客户端允许重定向到 HTTPS，或从 HTTP 跳转到同源 HTTP，也允许跳转到本机的 HTTP 地址以便本地测试。应用仍使用打包时配置的公钥验签。

## 使用

```tsx
import { checkForUpdate, downloadUpdate, installAndRestart } from "nsh/updater";
import { openUrl } from "nsh";

const update = await checkForUpdate(); // 已是最新时为 null
if (update?.canInstall) {
  await downloadUpdate(({ received, total }) => setProgress(received / (total ?? 1)));
  await installAndRestart();
} else if (update) {
  await openUrl(update.url);
}
```

`update` 包含 `version`、`notes`、`url` 和 `canInstall`。装在用户可写位置的桌面打包应用，以及清单提供了带 `sha256` 的 APK 且声明了 `REQUEST_INSTALL_PACKAGES` 与 `UpdateApkProvider` 的直发 Android `.apk` 上，`canInstall` 为 true；iOS、Android Play 商店 `.aab` 包（省略这两项声明，且在混合清单中仅选择 `"android"` 下的商店链接）、商店 `--link` 条目以及装在只有系统可写目录的桌面系统包上为 false。开发运行时 `checkForUpdate` 返回 `null`。

桌面上 `installAndRestart` 像 `Application.restart()` 一样重启应用：当前进程像用户退出时那样退出，进程结束后新版本启动。Android 上 `installAndRestart` 会检查「安装未知应用」权限（未授权时打开系统设置供用户开启），然后拉起系统包安装器安装已校验的 APK。失败或取消时应用保持原样。桌面上不想打断用户时改用 `installOnQuit()`：更新现在就校验好，应用退出时替换，下次启动就是新版本。每个函数、它的错误以及 `nsh.json` 的键见 [nsh/updater 参考](../modules/nsh-updater.md)。

## 发布新版本

`nsh.json` 的 `version` 必须符合 [semver](https://semver.org)，并且每次发布都要增大。设置 `"updater"` 后，`nsh package` 还会写出一个以平台命名的压缩包。在各平台分别打包，然后生成清单：

```sh
nsh package --target linux   # My-App-1.3.0-linux-x86_64.tar.gz
nsh package --target macos --sign "Developer ID Application: …"  # My-App-1.3.0-macos-aarch64.tar.gz
nsh package --target windows # My-App-1.3.0-windows-x86_64.zip
nsh package --target android --keystore release.jks --key-alias upload  # My-App-1.3.0-android-aarch64.apk、My-App-1.3.0-android-arm.apk

nsh update-manifest My-App-1.3.0-*.tar.gz My-App-1.3.0-*.zip My-App-1.3.0-*.apk \
  --notes CHANGES.md \
  --key keys/update.secret \
  --base-url "https://github.com/<owner>/<repo>/releases/download/<tag>" \
  --link ios=https://apps.apple.com/app/id000000000 \
  --link android=https://play.google.com/store/apps/details?id=com.example.app
```

Android 直发 APK 更新时，每个版本都必须用同一份 `--keystore` 和 `--key-alias` 签名，系统才会允许覆盖安装。`nsh package --target android` 会按 APK 实际包含的每个 ABI 写出带版本号的更新包（`arm64-v8a` 对应 `"android-aarch64"`，`armeabi-v7a` 对应 `"android-arm"`，`x86_64` 对应 `"android-x86_64"`），因此仅含 ARM 的包不会推送给 `x86_64` 设备，也可在同一份清单里与 `--link android=<Play 商店链接>` 共存。Google Play 的 `.aab` 构建（`--format aab`）省略 `REQUEST_INSTALL_PACKAGES` 与 `UpdateApkProvider`，不会触发应用内 APK 安装，且只选择 `"android"` 商店链接。

把压缩包、`latest.json` 和 `latest.json.sig`（使用 `--key` 时）上传为 GitHub Release 的附件，或放到自己服务器的同一目录。GitHub 上标记为 draft 或 prerelease 的版本不会被推送。

在 GitHub 上，把 `<tag>` 换成这个 Release 的 tag。应用从 `releases/latest/download/latest.json` 读取清单，这个地址总是指向最新的 Release。压缩包的相对地址也会跟着移动。如果检查到更新后、下载前正好发布了下一个版本，应用就会去新版本里找旧的压缩包，导致下载失败。设置了 `updater.github` 却没传 `--base-url` 时，`nsh update-manifest` 会给出警告。

更新说明有多种语言时，每种语言加一个 `--notes <标签>=<文件>`，标签用 BCP 47，例如 `--notes zh-TW=CHANGES.zh-TW.md`。每种语言写成 `latest.json` 旁边的 `notes.<标签>.md`，清单里记录它的 SHA-256；和清单一起上传。用 `checkForUpdate({ locale })` 检查时，`update.notes` 就是该语言的说明，只下载这一个文件；没有该语言时用不带标签的说明。旧版运行时的应用照旧显示不带标签的说明。

### 更小的下载

用 `--previous` 传入上一版本的压缩包，`nsh update-manifest` 会为每个平台在清单旁写出从该版本到新版本的 zstd 补丁，一起上传即可。运行上一版本的应用会下载补丁而不是整个压缩包，用已安装的文件还原出新应用，再照常安装。已安装的文件与发布时不一致、补丁失败或结果与签名清单中的 SHA-256 不符时，自动改为下载整个压缩包。更早版本或旧版运行时的应用照旧下载压缩包。

```sh
gh release download v1.2.0 -p 'My-App-1.2.0-*' -D previous
nsh update-manifest *.tar.gz *.zip --previous previous/* --notes CHANGES.md --key keys/update.secret \
  --base-url "https://github.com/<owner>/<repo>/releases/download/<tag>"
```

在 NSH 自己的发布包上，相邻版本的补丁是压缩包的 24–37%。每个平台生成约需一分钟、最多 0.7 GB 内存，适合放在发布 CI 里；还原不到一秒。

## OTA 更新

只改了 TSX 的版本不需要新应用：[OTA 更新](/zh-CN/docs/ota-updates)把它作为签名包下发，已安装的应用从下次启动开始运行它，所有原生平台（包括 iOS 和 Android）都适用。优先用 OTA，改动需要更新的 NSH 运行时或原生代码时再发新应用。一份清单可以同时包含两者，应用先检查包，再检查新应用：

```tsx
import { checkForPackage, checkForUpdate, downloadPackage } from "nsh/updater";

if (await checkForPackage()) {
  await downloadPackage(); // 下次启动时运行
} else {
  const update = await checkForUpdate();
  // …同上
}
```

密钥、`"packages"` 配置、从 CI 发布以及设备上的行为，见 [OTA 更新](/zh-CN/docs/ota-updates)。

## 校验内容

- 清单签名（配了 `publicKey` 时）。
- 版本号：只提供更新的版本，旧清单无法让应用降级。
- URL：只允许 HTTPS（明文 HTTP 仅限本机测试）。
- 压缩包的大小和 SHA-256。
- 新应用：必须是一个可运行的应用（可执行文件，macOS 上还有代码签名）。它的 id 和可执行文件名可以和已安装的不同，所以更新可以给应用改名或换 id：把更新绑定到应用的是清单签名。共用签名密钥的应用会安装各自 `"updater"` 来源提供的任何内容。
- 当前进程就是这个包本身：运行在其他应用内的 NSH 模块无法替换宿主。
- OTA 包：按 `packages.roots` 校验签名、应用 id、比当前运行及之前运行过的都新的构建号、所需的运行时和原生代码（nshm 与运行时部件，下载前看清单条目，下载后看包本身）、大小和 SHA-256。

macOS 上 `nsh package` 只为它签了名的应用（`--sign`）生成更新压缩包，未签名的应用没有（见[未签名的包](./packaging.md#未签名的包)）。`--sign -` 是 ad hoc 签名，可用于测试，但在其他 Mac 上可能被 Gatekeeper 拦截。正式分发时，请用 Developer ID 给 `.app` 签名并公证，再以同样的文件名重新打包（`tar -czf <压缩包> <Name>.app`），然后运行 `nsh update-manifest`。

## Rust 应用

原生 Rust 应用直接使用 `nsh-updater`，并提供自己的 HTTP 传输。
用 `Config::check` 验证清单，用 `Download` 验证更新包；之后调用
`Installation::install`，成功后调用 `nsh_core::element::desktop::restart()`：
应用像 `Application.restart()` 那样退出，进程结束后新版本启动。`install`
失败时，应用保持原样。

`Config`、`Manifest`、`Asset` 和 `Available` 均为非穷尽结构体。
使用 `Default::default()` 创建，再给所需字段赋值。
