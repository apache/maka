---
title: 扩展包
description: "让单独交付的附加功能运行在已安装的应用之上：声明扩展 API、编写扩展的 activate、发布、随应用分发和更新。"
order: 50
group: delivery
---

# 扩展包

扩展包是一种签名包（`.nshpkg`），它给应用添加功能，而不是替换应用。扩展按应用声明的 API 构建一次，应用在同一个引擎里把它和自己的代码一起加载。只要应用保持这个 API，扩展在应用的后续版本里都能继续运行。

扩展适合按自己节奏发布的代码：付费功能、可选工具集、其他团队做的附加功能。这类代码不适合用 [OTA 包](./ota-updates.md)发布。OTA 包是某个版本的整个应用，应用每发一版，附加功能就得跟着重新打一个包；为旧版本应用打的附加功能包，还会把那个版本的界面一起带回来。

| | OTA 包 | 扩展包 |
| --- | --- | --- |
| 内容 | 整个应用的 TSX | 一个附加模块和它的文件 |
| 构建依据 | 应用的某个版本 | 应用的扩展 API（`MAJOR.MINOR`） |
| 运行方式 | 替换应用的代码 | 和应用的代码并列运行，由应用调用 |
| 信任来源 | `updater.packages.roots` | `extensions.roots` |

## 最小示例

宿主应用在 `nsh.json` 里声明 API：

```json
{
  "id": "com.example.notes",
  "extensions": {
    "api": "1.0",
    "roots": ["<keys/extensions-root.pub 的内容>"]
  }
}
```

应用在自己的注册表准备好之后，把 API 交给扩展：

```tsx
import { Extensions } from "nsh/extensions";

const api: NotesApi = { addTool, currentNote };
const results = await Extensions.activate(api);
for (const r of results) if (!r.ok) console.warn(`${r.id}: ${r.error}`);
```

扩展是一个模块，默认导出接收这个 API：

```tsx
import type { NotesApi } from "notes-api"; // 宿主应用发布的类型
import { View, Text } from "nsh";

export default function activate(notes: NotesApi) {
  notes.addTool({ id: "word-count", label: "字数", page: () => <WordCount notes={notes} /> });
}
```

构建并签名：

```sh
nsh publish Tools.tsx --extension --host com.example.notes --api 1.0 \
  --key keys/tools.secret --cert keys/tools.cert
```

## 声明 API

宿主应用 `nsh.json` 的 `"extensions"` 有三个键：

| 键 | 含义 |
| --- | --- |
| `api` | 应用提供的 API，格式为 `MAJOR.MINOR`。新增内容时升 minor，修改或删除内容时升 major。 |
| `roots` | 根公钥（`nsh keygen` 生成的 `.pub` 文件内容），由它们认证的发布密钥才能签名扩展。至少一个。可以和 OTA 包的根不同。 |
| `source` | 可选。设为 `"runtime"` 时，由应用代码在每次检查时指定每个扩展的更新源，用法和 [`packages.source`](./ota-updates.md#运行时指定的更新源) 一样。需要配置 `updater.publicKey`。 |

为 API `1.2` 构建的扩展，可以在提供 `1.2`、`1.3` 或 `1.9` 的应用里运行，不能在提供 `1.1` 或 `2.0` 的应用里运行。NSH 只检查声明的版本号，API 的实际形状由你负责保持稳定：如果 API 对象在 `1.5` 去掉了一个函数，为 `1.2` 构建的扩展就会出错。

`nsh package` 会把 `"extensions"` 和 `"updater"` 一起写进应用。应用只从构建时的配置读取它，从不从包里读取。

### 发布 API 的类型

扩展从不导入应用的 JS。应用的 bundle 没有稳定的导出名，而字节码在编译时就按名字链接导入。所以应用把 API 作为一个对象传给每个扩展的 `activate`。请把这个对象的 TypeScript 声明发布出去（npm 包或 `.d.ts` 文件），扩展作者用 `import type` 引入它来检查代码。类型导入在构建时会被擦除。

## 编写扩展

扩展是一个目录，包含自己的 `nsh.json` 和入口模块：

```json
{
  "id": "com.example.notes.tools",
  "name": "Notes Tools",
  "version": "1.0.0",
  "build": 1,
  "entry": "Tools.tsx"
}
```

- `id` 是扩展自己的 id。证书、吊销和回滚保护都按它工作，所以为 `com.example.notes.*` 签发的证书可以覆盖应用的所有扩展。
- 入口的默认导出就是 `activate`，应用会用自己的 API 调用它。没有默认导出时构建失败。`activate` 可以选择返回一个清理函数（`() => void | Promise<void>`），在运行时热升级或卸载该扩展前由 NSH 自动调用。
- `capabilities` 声明扩展用到的能力，必须在应用的授权范围内，否则应用会拒绝它。
- 扩展不能有自己的 Rust 代码（`"rust"`、`"root"`）。它运行在应用的二进制里，那里只有应用自己的原生代码。

扩展可以导入三类模块：

| 导入 | 处理方式 |
| --- | --- |
| NSH 的模块（`nsh`、`nsh/base`、`nsh/desktop` 等） | 保留为导入。扩展和应用共用同一个实例，包括响应式图、context 和组件。 |
| 宿主应用的 Rust 模块 | 同样保留为导入。用 `--app` 传入宿主应用的目录，构建才能识别它们。 |
| 其他模块 | 打包进扩展。解析不到的导入会让构建失败。 |

扩展的文件（图片、字体、`?url` 导入）放在扩展包里，URL 以 `asset:/ext/<id>/` 开头，不会和应用的文件冲突。

扩展不设置主题、翻译或 `appInfo()`，这些都属于应用。

## 发布

```sh
nsh publish --extension --host com.example.notes --api 1.0 \
  --key keys/tools.secret --cert keys/tools.cert
```

| 参数 | 含义 |
| --- | --- |
| `--extension` | 构建扩展包，而不是应用包。 |
| `--host <app id>` | 扩展运行的应用。应用会拒绝其他应用的扩展。 |
| `--api <MAJOR.MINOR>` | 扩展针对的应用 API。 |
| `--app <dir>` | 宿主应用的目录。它的 Rust crate 提供的模块保留为导入；不写 `--host` 和 `--api` 时，从它的 `nsh.json` 读取。如果该应用不能运行给定的 `--api`，`nsh publish` 会拒绝。 |

`--id`、`--app-version`、`--build`、`--source-map`、`--strip-debug` 和 `--min-runtime` 的用法和应用包相同（[`nsh publish`](./cli.md#nsh-publish)）；扩展所需的 Rust nshm 是宿主应用（`--app`）链接的 nshm（其 `nsh.lock` 中的，以及其 crate 在 `Cargo.toml` 里依赖的）中被扩展导入了模块的那些（不带 `--app` 时一个也不列出；扩展导入了 NSH 以外的模块时，`nsh publish` 会给出警告）。发布密钥的证书必须覆盖扩展的 id：

```sh
nsh keygen keys/extensions-root     # 宿主应用信任它
nsh keygen keys/tools               # 在 CI 里签名扩展
nsh certify --root keys/extensions-root.secret --key keys/tools.pub \
  --apps 'com.example.notes.*' -o keys/tools.cert
```

`nsh verify` 会显示扩展的宿主和 API：

```text
$ nsh verify .nsh/out/com.example.notes.tools-1.nshpkg --root keys/extensions-root.pub
valid: com.example.notes.tools (an extension of com.example.notes, API 1.0) 1.0.0 (build 1), ...
```

## 随应用分发

把扩展包放进 `nsh.json` 旁边的 `extensions/` 目录。`nsh package` 会像应用那样逐个检查：由 `extensions.roots` 签名、属于这个应用、API 在应用支持的范围内。检查通过后随应用一起打包，应用第一次启动时安装它们。这样应用发版时就能直接带上附加功能，用户无需另外下载。

## 更新

扩展有自己的更新源：在扩展目录里用 `nsh update-manifest` 写出的清单。

```sh
nsh update-manifest --package .nsh/out/com.example.notes.tools-2.nshpkg --key keys/update.secret
```

清单按扩展自己的 id 提供这个包。如果希望命令同时检查签名，在扩展的 `nsh.json` 里把宿主的扩展根列为 `updater.packages.roots`。

在应用里，用 [`nsh/updater`](../modules/nsh-updater.md) 检查和下载，也可以直接通过 `nsh/extensions` 在不重启应用的情况下立即激活：

```tsx
import { Extensions } from "nsh/extensions";
import { checkForExtension, downloadExtension, installedExtensions } from "nsh/updater";

const available = await checkForExtension("com.example.notes.tools", { url });
if (available) {
  await downloadExtension(available);
  const result = await Extensions.install("com.example.notes.tools");
  if (!result.ok) console.warn(result.error);
}
```

`installedExtensions()` 列出每个已安装扩展的版本、构建号和状态。

## 运行时热安装、升级与卸载

带有应用内扩展目录或按需插件市场的应用，可以在不重启应用的情况下安装、升级和卸载签名的 `.nshpkg` 扩展包：

```tsx
import { Extensions } from "nsh/extensions";

// 直接从已签名的 .nshpkg 字节安装或热升级（复用传给 Extensions.activate 的 api）
const bytes = new Uint8Array(await response.arrayBuffer());
const result = await Extensions.install(bytes);
if (!result.ok) console.warn(result.error);

// 停用（调用扩展返回的清理函数）并从磁盘移除
await Extensions.uninstall("com.example.notes.tools");
```

若仅需下载并暂存到下次启动再激活，请使用 [`nsh/updater`](../modules/nsh-updater.md) 的 `downloadExtension()`。每次运行时安装都会在触碰磁盘或 VM 之前执行与启动时完全相同的加密与策略校验：受信任的 `extensions.roots`、吊销列表、回滚底线、宿主应用 id、API 版本、宿主能力画像（`minRuntime` 与所需的 nshm）以及权限上限。若 `activate(api)` 返回清理函数，升级和卸载前会自动执行清理；若激活抛出异常，试运行会立刻回滚并保留之前运行的版本，不影响应用自身。卸载会清理扩展文件，同时在信任库中保留回滚底线。

## 试运行和回滚

每个扩展都有自己的试运行，和 OTA 包一样。`activate` 抛出异常，或者扩展自己模块里的错误让应用停止，都会让它的试运行失败。失败的扩展会退回之前运行的版本，但不会影响应用自己的试运行。`Extensions.list()` 报告每个扩展的状态：`running`、`trial`、`incompatible` 或 `failed`。

## 开发扩展

运行宿主应用，并在上面加载扩展：

```sh
nsh run ../notes --extension .
```

`nsh run` 会和应用一起构建并提供扩展。修改应用代码时原地热更新；修改扩展时应用会重新加载，因为模块无法卸载，而且 `activate` 已经运行过。如果宿主在应用新构建前会先询问（比如 Windows 宿主），重新加载要等你确认。应用必须在 `nsh.json` 里声明 `"extensions"`。`--extension` 可以写多次。

## 限制

- 扩展和应用代码享有同样的信任。它运行在同一个 VM 里，权限也相同。需要和应用隔离的代码，请改用嵌入的小应用（[嵌入](./embedding.md)）。
- QuickJS 在应用重启前不会释放已求值的 ES 模块记录。请在 `activate(api)` 中返回清理函数，确保运行时升级和 `Extensions.uninstall()` 能干净地撤销界面注册、定时器和监听器。
- 扩展和应用共用存储，请用扩展的 id 作为键的前缀。
