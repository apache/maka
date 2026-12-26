---
title: nsh/updater
description: "打包后的应用自我更新：向 nsh.json 指定的来源检查新版本，带进度下载压缩包，替换应用并重启，或运行代码的新签名包。"
order: 12.7
---

# nsh/updater

`nsh/updater` 为打包后的应用检查新版本、下载并替换应用。更新从哪里来由 [`nsh.json` 的 `"updater"`](#nshjson) 决定，调用模块的代码无法指定。每一步都在 Rust 中校验：清单签名、版本更新、压缩包的大小和 SHA-256。`promptForUpdate()` 用内置的提示询问用户；想自己画界面时，其他函数负责返回状态和完成工作。从设置来源到发布版本的完整流程见[应用更新](../docs/app-updates.md)。

它也能只更新应用的代码：一个更新构建号的[签名包](../docs/signed-packages.md)，应用在所有原生平台（包括 iOS 和 Android）下次启动时运行它（见 [OTA 更新](#ota-更新)）。

```tsx
import { promptForUpdate } from "nsh/updater";
import { checkForUpdate, downloadUpdate, installAndRestart, installOnQuit } from "nsh/updater";
import { checkForPackage, downloadPackage, restartToPackage, runningPackage, shellInfo } from "nsh/updater";
```

这个模块在所有平台上都可以导入：

| 平台 | `checkForUpdate` | `downloadUpdate`、`installAndRestart`、`installOnQuit` | 包 |
| --- | --- | --- | --- |
| macOS、Windows、Linux（打包后） | 检查来源 | 下载并替换应用 | 检查、下载，`restartToPackage` 重启进入新包 |
| Android（直发 `.apk`） | 检查来源（`android-<arch>`，无精确匹配时回退到 `android`） | `downloadUpdate` 和 `installAndRestart` 下载、校验并拉起系统 APK 安装器（`installOnQuit` 拒绝） | 检查并下载；包在下次启动时运行 |
| iOS、Android（`.aab` / `--link`） | 检查来源；`url` 是应用商店链接（`nsh update-manifest --link`） | 拒绝：引导用户打开 `url` | 检查并下载；包在下次启动时运行 |
| Web、开发运行、没有 `"updater"` 的应用 | 返回 `null` | 拒绝 | `checkForPackage` 返回 `null`，`runningPackage()` 为 `null`，`shellInfo()` 没有 `version` |

它不需要任何能力声明，`capabilities.network` 对它不生效，因为应用代码无法决定这些请求发往哪里。请求走平台自己的网络栈，和 `fetch` 一样。

## promptForUpdate

```ts
function promptForUpdate(options?: UpdatePromptOptions | null): Promise<void>;

interface UpdatePromptOptions {
  channel?: string | null;
  locale?: string | null;
  quiet?: boolean | null;
}
```

像 [`checkForUpdate`](#checkforupdate) 一样检查新版本（`channel` 和 `locale` 与它的选项相同），然后用 NSH 内置的提示询问用户，就像 macOS 应用的 Sparkle：新版本、更新说明、「Skip This Version」「Remind Me Later」和「Install Update」，接着是下载进度和「Install and Relaunch」或「Install on Quit」。桌面上它是一个独立的小窗口；iOS 和 Android 上 `canInstall` 为 false，用系统提示框，「Update」打开更新的 `url`。样式固定。这个窗口属于 NSH，不属于应用：不需要 `nsh.json` 声明 `capabilities.windows`，也不计入它的 `max`。

提示把用户选择的「跳过这个版本」和「以后自动下载并安装更新」保存在应用的数据目录。传 `quiet: true`（启动时或后台检查）时，已是最新版本、检查失败或用户跳过了这个版本都不显示任何东西；用户选择自动更新后，更新会在后台下载，并在应用退出时安装，不再询问。不传时（「检查更新…」菜单项），用户也会看到已是最新版本或检查失败的提示。提示显示后或没有需要显示的内容时 resolve，从不 reject。

```tsx
promptForUpdate({ quiet: true }); // 启动时
<Button onPress={() => promptForUpdate()}><Text>Check for Updates…</Text></Button>;
```

提示文字为英文。应用名称来自 `nsh.json` 的 `"name"`。

## checkForUpdate

```ts
function checkForUpdate(options?: UpdateCheckOptions | null): Promise<AppUpdate | null>;

interface UpdateCheckOptions {
  url?: string | null;
  channel?: string | null;
  locale?: string | null;
}

interface AppUpdate {
  version: string;
  notes?: string | null;
  url: string;
  canInstall: boolean;
  shell: boolean;
}
```

从 `nsh.json` 中的来源获取清单，返回其中描述的新版本；应用已是最新、没有 `"updater"`，或运行在不更新的环境（Web、`nsh run`）时返回 `null`。比较的是已安装应用自身的版本，即安装时的版本。正在运行该版本或更高版本的[包](#checkforpackage)时仍会返回更新，`shell` 为 true：代码已经是该版本的，只有已安装的应用（运行时和原生外壳）落后。

| 字段 | 含义 |
| --- | --- |
| `version` | 新版本号，semver |
| `notes` | 更新说明，即清单的 `--notes` 文件内容；传了 `locale` 且清单有该语言（或更短的标签，如 `zh-Hant-TW` 依次找 `zh-Hant`、`zh`）时为该语言的说明，只下载这一个文件 |
| `url` | 用户手动获取的地址：压缩包或 APK，或 iOS、Android 商店构建的商店页面。`canInstall` 为 false 时交给 [`openUrl`](./nsh.md#openurl) |
| `canInstall` | 本次运行中 `downloadUpdate` 和 `installAndRestart` 是否可用（`installOnQuit` 仅桌面端）：装在用户可写位置的桌面打包应用，或声明了 `REQUEST_INSTALL_PACKAGES` 且清单提供了带 `sha256` 的 APK 的直发 Android `.apk` 为 true；iOS、Android `.aab` 商店构建、商店链接和装在只有系统可写目录的系统包上为 false |
| `shell` | 是否只有已安装的应用落后：本次运行的[包](#checkforpackage)已是该版本或更高，更新带来的是更新的运行时和原生外壳，而不是新代码。用包更新的应用可以把它作为更安静的可选步骤提供 |

来源无法访问或清单不可接受时会 reject：设置了 `publicKey` 但签名错误或缺失、URL 不是 HTTPS。版本相同或更旧的清单不算更新，因此过期的清单无法让应用降级。

`channel` 改查 `nsh.json` 声明的某个[频道](#频道)，而不是默认来源。它只能是名字，不能是地址：包里没有声明的名字在发出任何请求之前就会 reject。`downloadUpdate`、`installAndRestart` 和 `installOnQuit` 使用上一次检查找到的结果，不管它读的是哪个来源。

打包时设置了 `"updater": { "source": "runtime" }` 的应用可用 `url` 检查[运行时更新源](../docs/app-updates.md#运行时指定的更新源)。
传入 `url` 时省略 `channel`。没有打包时配置的默认来源或频道时，每次检查都要传入运行时 URL。

`locale` 是应用显示的语言，BCP 47 标签，例如 `zh-TW`，可以和系统语言不同。清单里有该语言（`nsh update-manifest --notes zh-TW=<文件>`）的说明，或者有它更短的标签的说明时（和应用的翻译一样逐级去掉最后一段，如 `zh-Hant-TW` 依次找 `zh-Hant`、`zh`；`_` 视同 `-`），`notes` 就是它：只下载这一个文件，并按签名清单里的 SHA-256 校验。否则，或者这个文件取不到时，`notes` 是清单的默认说明。标签只会退到更短的标签，不会换成别的地区或书写体系：`zh-TW` 找不到 `zh-Hant`，`zh-Hant-TW` 也找不到 `zh-TW`。要让繁体中文用户看到繁体说明，就按应用实际报出的标签提供文件，例如同时提供 `zh-Hant` 和 `zh-TW`，否则会退到 `zh`。`checkForPackage` 也接受 `locale`。

### 频道

想让自愿参加的用户提前拿到新版本的应用，在 `nsh.json` 里再声明一份清单（`"channels": { "beta": "<url>" }`），每次检查时传入用户的选择：

```tsx
const update = await checkForUpdate(wantsBeta() ? { channel: "beta" } : undefined);
```

每个频道和默认来源按同样的规则检查：同一个 `publicKey`，只给更新的版本。所以离开频道不会降级：装着 `1.3.0-beta.2` 的应用改查默认来源后，拿到的是 `1.3.0`，不是 `1.2.0`。每个频道的清单照常用 `nsh update-manifest` 生成；频道里压缩包的相对 URL 按它自己的清单所在位置解析。

## downloadUpdate

```ts
function downloadUpdate(
  onProgress?: ((progress: UpdateProgress) => void) | null,
  options?: DownloadUpdateOptions | null,
): Promise<void>;

interface UpdateProgress {
  received: number;
  total?: number | null;
}

interface DownloadUpdateOptions {
  signal?: AbortSignal | null;
}
```

把上一次 `checkForUpdate` 找到的更新压缩包下载到应用的数据目录，收到数据时调用 `onProgress`（服务器未给出大小时没有 `total`），然后按清单校验大小和 SHA-256。下载中途中断后会按资源保留分片文件，下次调用时在服务器支持的情况下通过 HTTP `Range` 请求断点续传；服务器忽略 `Range` 或资源已变更时则从头下载。没有找到更新或 `canInstall` 为 false 时以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` reject；下载失败或校验不符时也会 reject。

`signal` 取消下载，和它取消 `fetch` 一样：信号一触发，Promise 就以 `AbortError`（`error.name`，code 为 `ABORT_ERR`）reject，服务器不发数据或正在等待重试时也一样；分片文件会被删除，下一次 `downloadUpdate` 从头下载。已经触发的信号在发出任何请求之前就 reject。取消后马上开始的下载会等被取消的传输放开文件（服务器没有响应时最多等到 60 秒的停滞超时）。

```tsx
const progress = signal(0);
await downloadUpdate(({ received, total }) => progress.set(total ? received / total : 0));

// 进度条旁的「取消」按钮。
const controller = new AbortController();
downloadUpdate(onProgress, { signal: controller.signal }).catch((e) => {
  if (e.name !== "AbortError") throw e;
});
controller.abort();
```

## installAndRestart

```ts
function installAndRestart(): Promise<void>;
```

桌面上，NSH 在应用旁解压更新包，检查包内是否只有一个可运行的应用。macOS 还会校验代码签名。新版本可以更改应用 ID 和名称。
NSH 替换应用后，按 `Application.restart()` 的方式重启。当前进程退出后，新版本才会启动。Promise 仅在失败时结束，原应用保持不变。

Android 上，NSH 会在应用私有缓存目录中重新校验摘要并写出只读 APK 副本，确认安装包名与当前应用一致后，通过专用的只读 `UpdateApkProvider` 提供 `content:` URI，若尚未授予「安装未知应用」（`REQUEST_INSTALL_PACKAGES`）权限则打开系统设置引导用户开启，随后拉起 Android 系统包安装器。系统安装器打开后 Promise 即 resolve。

如果无法开始安装，可以根据 `installAndRestart` 和 [`installOnQuit`](#installonquit) 返回的 `error.code` 决定下一步操作。

| 错误码 | 处理方式 |
| --- | --- |
| `ERR_NSH_UPDATE_NOT_DOWNLOADED` | 先调用 `downloadUpdate()`，再安装。即使版本号没变，再次检查更新时也可能选中另一个压缩包。 |
| `ERR_NSH_UPDATE_PERMISSION_REQUIRED` | 仅 Android：用户从系统设置返回但未开启「安装未知应用」。已下载的 APK 会保留，可再次调用 `installAndRestart()` 重试。 |
| `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` | 确认 `checkForUpdate()` 找到了更新，且 `canInstall` 为 `true`（`installOnQuit` 仅支持桌面端）。 |

Linux 和 macOS 上整个目录或 `.app` 一起替换，保留用户给它起的名字；Windows 上逐个文件替换，有一个失败就全部恢复。在 Windows 上，如果当前应用自身以不允许删除共享的方式打开了安装目录内的文件（例如正在播放的本地视频或音频），`installAndRestart` 会等到应用退出并关闭窗口后再完成替换并启动新版本；如果退出时替换仍然失败，已安装的应用保持不变，保留已下载的更新包，失败写入日志，并重新启动旧版本。如果文件被其他程序占用，`installAndRestart` 会立即 reject 并保持应用打开，同时在系统报告占用进程时写出其名称。

## installOnQuit

```ts
function installOnQuit(): Promise<void>;
```

用于「退出时安装」按钮。NSH 立即解压并校验更新包，准备就绪后 Promise 就会完成。用户退出时，NSH 替换应用，下次打开时运行新版本。
如果校验失败，原应用保持不变。缺少更新包时，[错误码与 `installAndRestart` 相同](#installandrestart)。

再次调用会替换等待中的更新（下载了更新的版本后再调一次），调用 `installAndRestart` 则改为立即安装。只有应用正常退出时才会安装，包括为重启而退出（`Application.restart()`，随后启动的就是新版本）；崩溃或被强制结束时不会安装，下一次 `checkForUpdate` 会再次提供这个更新。如果退出时移到位失败（比如用户期间移动了应用），应用保持原样并照常退出，失败写入日志。

```tsx
await downloadUpdate();
await installOnQuit(); // 应用继续运行；下次打开时是新版本
```

## OTA 更新

OTA（over-the-air，空中下发）更新把打包应用的 TSX 作为签名包（`nsh publish`）下发，而不必发新应用。设置、发布和设备上的行为见 [OTA 更新](../docs/ota-updates.md)。`nsh.json` 信任包根密钥（`"updater": { "packages": { "roots": [...] } }`，见[下文](#nshjson)）的应用会在同一份清单里找到它，下载后从下次启动开始运行。NSH 运行时本身的改动仍然需要新的应用构建：每个包都写明能运行它的最低运行时，较旧的应用不会收到它。

### checkForPackage

```ts
function checkForPackage(options?: {
  locale?: string | null;
  url?: string | null;
}): Promise<PackageUpdate | null>;

interface PackageUpdate {
  version: string;
  build: number;
  notes?: string | null;
  size?: number | null;
}
```

像 `checkForUpdate` 一样获取清单，当其中的包构建号比当前运行的更新（正在运行的包的构建号，否则是应用自带的构建号），并且应用能运行它时，返回这个包：应用的运行时、链接的 Rust nshm 和运行时部件满足清单条目写明的包的需要。没有新包（应用无法运行的条目会在日志里写明原因）、应用没有信任任何包根密钥，或运行在不更新的环境（Web、`nsh run`）时返回 `null`。出错时与 `checkForUpdate` 一样拒绝。

传入 `url` 时改为检查这个清单，前提是应用构建时将 `updater.source` 或 `updater.packages.source` 设为 `"runtime"`（见[运行时指定的更新源](../docs/ota-updates.md#运行时指定的更新源)）。签名仍按 `nsh.json` 里的密钥校验，和其他来源一样；`downloadPackage` 下载的是这次检查找到的包。应用没有 `"source": "runtime"`、URL 不是 HTTPS（配了 `"allowHttp": true` 时可以是明文 HTTP），或 URL 带用户名或密码时拒绝。配了 `"source": "runtime"` 又没有 `github` 或 `url` 的应用必须传 `url`。

### downloadPackage

```ts
function downloadPackage(onProgress?: ((progress: UpdateProgress) => void) | null): Promise<void>;
```

下载上一次 `checkForPackage` 找到的包，按清单核对大小和 SHA-256，并按应用下次启动时的方式验证它：由某个根密钥认证的发布密钥签名、属于本应用、构建号比当前运行的以及之前运行过的都新、适用于当前运行时。之后它在应用的数据目录中等待下次启动。下载中途中断后会按包保留分片文件，下次调用时在服务器支持的情况下通过 HTTP `Range` 请求断点续传；服务器忽略 `Range` 或包已变更时则从头下载。上次检查没有找到包时以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 拒绝；下载失败或包被拒绝时以说明原因的错误（`package refused: …`）拒绝，被拒绝的包不会留下任何文件。

### restartToPackage

```ts
function restartToPackage(): Promise<void>;
```

在 macOS、Windows 和 Linux 上，应用会像调用 `Application.restart()` 一样重启，随后运行下载好的包。Promise 仅在失败时结束。
启用更新功能后，若还没有下载好的包，调用会以 `ERR_NSH_UPDATE_NOT_DOWNLOADED` 拒绝。请先调用 `downloadPackage()`。
在 iOS 和 Android 上，下载好的包会在下次启动时运行，此时调用会以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 拒绝。

### runningPackage

```ts
function runningPackage(): RunningPackage | null;

interface RunningPackage {
  version: string;
  build: number;
}
```

本次运行的代码所来自的包；运行应用自带的代码时为 `null`。

### shellInfo

```ts
function shellInfo(): ShellInfo;

interface ShellInfo {
  version: string | null;
  build: number | null;
  nshVersion: string;
  packages: boolean;
}
```

本次代码所运行在的已安装应用，即它的外壳：打包时的 `version` 和 `build`（来自 `nsh.json`；在 iOS 上就是它的
`CFBundleShortVersionString` 和 `CFBundleVersion`）、外壳内置的 NSH 运行时版本，以及它能否运行签名包。包替换的是应用的代码，
不是外壳：`runningPackage()` 说明运行的是哪份代码，`shellInfo()` 说明由什么来运行它，所以需要更新运行时（`minRuntime`）的包，
可以据此提示用户安装完整的新应用。没有在 `nsh.json` 中配置 `"updater"` 的应用，以及 Web 和开发运行时，`version` 和
`build` 为 `null`，`packages` 为 `false`。

### 下次启动时

应用运行通过验证、且比自带构建号更新的最新包。新包第一次运行是试运行：从第一帧起运行 10 秒，或用户退出应用后，它成为已安装的包。如果它启动失败、VM 被停止，或在此之前应用崩溃，应用会回到之前运行的包（或自带的代码），并删除新包。包以已安装应用的身份运行：使用它的 id、URL scheme 和更新来源，能力最多为已安装应用声明的能力。构建号更新的应用更新会替换旧构建的包。

```tsx
import { checkForPackage, downloadPackage, restartToPackage } from "nsh/updater";

const found = await checkForPackage();
if (found) {
  await downloadPackage();
  // 桌面端：立即重启。iOS 和 Android：下次启动时运行。
  await restartToPackage().catch(() => {});
}
```

## 扩展

`nsh.json` 声明了 `"extensions"`（应用提供给扩展的 API 和为扩展签名的根密钥）的应用，会在自己的代码之上运行扩展包，
由 `nsh/extensions` 列出、激活、热安装和卸载。以下函数让扩展保持最新，规则与 OTA 包相同：每个扩展有自己的已下载、试运行和已安装版本。
通过 `downloadExtension` 下载的新版本默认在下次启动时生效，也可以调用 `Extensions.install(id)` 在不重启应用的情况下立即激活。

### checkForExtension

```ts
function checkForExtension(id: string, options?: {
  locale?: string | null;
  url?: string | null;
}): Promise<ExtensionUpdate | null>;

interface ExtensionUpdate {
  id: string;
  version: string;
  build: number;
  notes?: string | null;
  size?: number | null;
}
```

获取扩展的清单（`url`，用于 `nsh.json` 设置了 `"extensions": { "source": "runtime" }` 的应用），当其中的包比已安装的版本新
（未安装时任何版本都算）且应用能运行它时（与 `checkForPackage` 相同），返回这个包。清单用应用的 `publicKey` 签名，且必须写明扩展的 `id`。
没有新版本、应用不运行扩展，或在应用不更新的地方（Web、`nsh run`）时返回 `null`；`id` 不是单个路径段、没有传 `url`，
以及 `checkForPackage` 会拒绝的情况下拒绝。

### downloadExtension

```ts
function downloadExtension(
  available: ExtensionUpdate,
  onProgress?: ((progress: UpdateProgress) => void) | null,
): Promise<void>;
```

下载 `checkForExtension` 找到的版本，断点续传和重试与 `downloadPackage` 相同，并像应用下次启动时那样校验它：由
`extensions.roots` 之一认证的发布密钥签名、是本应用的扩展且针对应用提供的 API、比已安装版本新、本运行时能运行。
没有检查找到这个版本时以 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 拒绝；下载失败或包被拒绝时以 `extension refused: …` 拒绝。

### installedExtensions

```ts
function installedExtensions(): InstalledExtension[];

interface InstalledExtension {
  id: string;
  version: string;
  build: number;
  api: string;
  state: "running" | "trial" | "incompatible" | "failed";
}
```

本次运行看到的、为应用安装的扩展，按 id 排序：已加载（`"running"`；首次运行时为 `"trial"`；激活抛出异常后为 `"failed"`）
或未加载（`"incompatible"`：为应用的其他 API 构建）。在应用不更新的地方为空。

## 进行中的调用

同一时间只运行一个检查、下载或安装：其中一个进行时再调用任何一个都会 reject。进行期间请禁用按钮。

```tsx
import { openUrl, signal } from "nsh";
import { checkForUpdate, downloadUpdate, installAndRestart, type AppUpdate } from "nsh/updater";

const update = signal<AppUpdate | null>(null);
const busy = signal(false);

async function run<T>(work: () => Promise<T>) {
  busy.set(true);
  try {
    return await work();
  } finally {
    busy.set(false);
  }
}

export const check = () => run(async () => update.set(await checkForUpdate()));

export const install = () =>
  run(async () => {
    const found = update();
    if (!found) return;
    if (!found.canInstall) return openUrl(found.url);
    await downloadUpdate();
    await installAndRestart();
  });
```

## nsh.json

`"updater"` 指定一个来源：`github`，即最新 GitHub Release 中带有 `latest.json` 的 `owner/repo`；或 `url`，即自己服务器上的清单，此时必须配 `publicKey`。`publicKey` 是 `nsh keygen` 生成的 `.pub` 文件内容；配了它，未签名的清单会被拒绝。`channels` 声明应用代码可以[按名字选择](#频道)的其他清单。

```json
{
  "id": "com.example.notes",
  "version": "1.2.0",
  "updater": { "github": "example/notes", "publicKey": "<keys/update.pub 的内容>" }
}
```

| 键 | 类型 | 含义 |
| --- | --- | --- |
| `github` | string | `owner/repo`：清单是其最新 Release 的附件 `latest.json`，跳过 draft 和 prerelease |
| `url` | string | 自己服务器上清单的 HTTPS 地址；压缩包的相对地址相对它解析 |
| `source` | `"runtime"` | 应用在 `checkForUpdate({ url })` 或 `checkForPackage({ url })` 中指定清单。需要 `publicKey` |
| `allowHttp` | boolean | 配合 `source: "runtime"`，允许使用明文 HTTP 运行时更新源 |
| `channels` | object | 频道名（字母、数字、`-`、`_`、`.`）到它的清单 HTTPS URL，供 `checkForUpdate({ channel })` 使用。需要 `publicKey` |
| `publicKey` | string | 给清单签名（`latest.json.sig`）的 Ed25519 公钥。使用 `url` 或 `channels` 时必填 |
| `packages.roots` | string[] | 根公钥（`nsh keygen` 的 `root.pub`），由它们认证的发布密钥为应用的 [OTA 包](#ota-更新)签名。没有它时应用不运行任何包 |
| `packages.source` | `"runtime"` | 应用代码在每次检查时指定包清单：`checkForPackage({ url })`。需要 `publicKey`；`github` 和 `url` 可以不写 |
| `packages.allowHttp` | boolean | 配合 `source: "runtime"`：更新源可以是明文 HTTP。通过明文 HTTP 提供的签名、说明和包必须与清单同源 |

`nsh package` 会校验更新配置，并把它和应用的 `build` 一起写入包。`version` 必须是 semver。`nsh update-manifest` 为一个版本的压缩包和包生成 `latest.json` 和签名（[CLI](../docs/cli.md#nsh-update-manifest)）。

## Rust

Rust 应用（`nsh.json` 的 `"root"`）用 `nsh_core::runtime::prompt_for_update` 显示同样的提示，作为任务运行：

```rust
use nsh_core::runtime::{UpdatePromptOptions, prompt_for_update};

spawn(prompt_for_update(UpdatePromptOptions::default().quiet(true)));
```

如果更新需要应用持有的凭据才能下载（私有 GitHub 仓库、SSO 后面的 CDN），应用可以自己下载，其余流程不变。在启动时、第一次检查之前调用一次 `set_updater_transport`：

```rust
nsh_core::runtime::set_updater_transport(|url, from, sink| {
    // 用应用自己的凭据，从第 `from` 字节开始获取 `url`（`Range: bytes=<from>-`），
    // 每段数据交给 `sink(offset, bytes, total)`。
    my_fetch(url, from, sink)
});
```

地址仍来自打包的 `nsh-updater.json`，应用不能把更新指向别处。NSH 照常校验签名、版本、大小和 SHA-256，自己仍不发送凭据。

自己实现流程时，直接使用 `nsh-updater` crate，并自带 HTTP 客户端：`Config::check` 校验清单，`Download` 校验压缩包，`Installation::install` 替换应用，`nsh_core::element::desktop::restart()` 启动新版本（[应用更新](../docs/app-updates.md#rust-应用)）。
