---
title: nshpkg
description: "nshpkg 是把 JS/TSX 模块构建成的一个文件，已安装的应用可以加载它：替换随应用发布的模块，或在旁边加上新功能。它不包含 Rust。包里能放什么、不能放什么、适合哪些场景，以及开源应用闭源 Pro 版的例子。"
order: 10
group: delivery
---

# nshpkg

nshpkg（`.nshpkg`）是 `nsh publish` 把一个 JS/TSX 模块构建成的一个文件。里面只有模块的 JS 代码（由 TSX 或 TS 构建出的 JS 和 QuickJS 字节码）、source map，以及它导入的资源。已安装的 NSH 应用可以用两种方式加载它：

- **替换随应用发布的模块。** 应用改为运行包里的页面和逻辑。应用就是这样在不发新应用构建的情况下更新界面和逻辑。
- **和原有模块一起运行。** 包给所在的应用加上页面、工具或菜单项。

> [!IMPORTANT]
> nshpkg 只分发 JS/TSX 模块。Rust，无论是应用 `ext/` 里自己的 crate 还是 [nshm](./nshm.md)，都编译进宿主应用、随应用构建发布，不能放进包里，也不能通过包更新。包只能调用已安装应用里已有的 Rust。

宿主应用可以是 TSX 应用、运行 TSX 模块的 Rust 应用，也可以是嵌入了 NSH 的 iOS、Android 或桌面原生应用。无论哪种，包替换或添加的都是 JS/TSX 部分，不是 Rust 部分。

包带有签名，应用运行前会用自己信任的密钥校验。签名用来保护包，不是包的用途。

## 包里有什么

包里是 `nsh publish` 从 JS/TSX 模块构建出的内容：JS 代码、代码导入的图片和字体，以及声明的能力。其余部分属于已安装的应用。

| 改动 | 包 | 新的应用构建 |
| --- | --- | --- |
| 页面、逻辑、样式、导入的图片和字体（TSX） | 是 | |
| 应用的 Rust 代码：`ext/` 里的 crate 和用到的 [nshm](./nshm.md) | | 是 |
| TSX 需要更新的 NSH 运行时 | | 是 |
| 名称、图标、URL scheme、权限、`nsh.json` 里的平台配置 | | 是 |
| 超出已安装应用声明的[能力](./sandbox-and-capabilities.md) | | 是 |

Rust 和运行时的改动排进应用构建，用到它们的 TSX 再通过包下发。

## 能做什么

- **更新应用的界面和逻辑。** 不发新的应用构建，就把修复或新页面推到已安装的应用上，iOS 和 Android 也一样。基于 nshpkg 做更新见 [OTA 更新](./ota-updates.md)。
- **发布后加功能。** 新页面或工具做好就能上线，不用等下一次应用构建。
- **Beta 和抢先体验。** 选择加入的用户加载另一个包。
- **客户定制版。** 给某家公司的额外页面，作为单独的包下发。
- **小程序。** 宿主应用运行其他团队的包，每个包受自己声明的[能力](./sandbox-and-capabilities.md)限制，并用各自的应用 id 签名。
- **开源应用的付费版**，见下文。

## 构建一个包

照常开发应用，用 `nsh dev` 和热重载。同一份源码用 `nsh package` 构建成应用，用 `nsh publish` 构建成包：

```sh
nsh publish --key keys/release.secret --cert keys/release.cert -o dist/com.example.studio-13.nshpkg
```

密钥、证书和校验见[签名与校验](./signed-packages.md)。应用怎样发现、下载并切换到新包，见 [OTA 更新](./ota-updates.md)。

## 案例：开源应用的 Pro 版

这是一个真实做法，来自一个桌面工具：免费版在 GitHub 开源，另有付费 Pro 版。

- 开源应用本身完整可用，任何人都能阅读、构建和修改。
- Pro 代码放在私有仓库，只以 nshpkg 的形式下发。
- 用户只装一个应用。Pro 的页面以标签页、菜单项和按钮的形式出现在他们已经在用的界面里。

包替换的是应用的模块，所以 Pro 和免费版界面是同一个程序，共用状态、主题和组件。正因如此，Pro 才能在已有界面里加一个标签页，而不是另开一个窗口。

```text
public repository                         private repository
─────────────────                         ──────────────────
src/…            (the whole app)          the public repository, checked out at a release
src/pro/registry.ts  extension points     + src/pro/index.tsx   registers Pro's parts
src/pro/index.tsx    registerPro() {}     + src/pro/…           Pro's pages and tools
        │ nsh package                             │ nsh publish
        ▼                                         ▼
   the app (free edition)  ◄── downloads ──  pro-<version>.nshpkg (signed)
```

**扩展点。** 免费版用一个由 signal 组成的注册表声明 Pro 可以加东西的位置，界面渲染注册表里的内容。没有注册内容的标签页不显示，所以免费版里没有空的 Pro 标签页：

```tsx
// src/pro/registry.ts (public)
import { type JSX, signal } from "nsh";

export type Tool = { id: string; label: () => string; order: number; render: () => JSX.Element };

const toolList = signal<Tool[]>([]);

export function registerTool(tool: Tool) {
  toolList.update((all) => [...all.filter((t) => t.id !== tool.id), tool].sort((a, b) => a.order - b.order));
}
export const tools = () => toolList();
```

这个应用有十个左右这样的扩展点：编辑器标签页里的页面、Tools 菜单项、编辑器顶部的一个位置、搜索对话框，以及应用事件的钩子。免费版自己的页面也通过同样的函数注册，每个扩展点都有人用，不需要维护第二条路径。

**只有一个文件不同。** 公开仓库的 `src/pro/index.tsx` 是空实现 `export function registerPro(): void {}`，由 `App.tsx` 在启动时调用一次。私有仓库只替换这个文件，在里面导入自己的模块并注册。Pro 构建就是公开仓库某个发布 tag 的代码，再覆盖上私有文件。

**按账号控制，而不是按包。** 每一份安装都可以运行 Pro 包；账号决定页面打开什么。没有 Pro 时打开演示数据，用户可以先试再买：

```tsx
// src/pro/planner/PlannerTool.tsx (private)
export function PlannerTool() {
  return (
    <If when={isPro()} else={<Demo page="planner" />}>
      <Planner />
    </If>
  );
}
```

`isPro()` 向你的服务器查询，并把结果缓存一段时间，让应用离线也能用。付款在网站上完成，应用里只登录。

> [!NOTE]
> 包只签名，不加密。有心人可以解开它读到打包后的 JS。这里的闭源是指不公开源码，权益由服务器判定。密钥和付费数据都要留在服务器后面。

## 另请参阅

- [OTA 更新](./ota-updates.md)：用 nshpkg 更新已安装的应用
- [签名与校验](./signed-packages.md)：密钥、证书、校验和吊销
- [沙箱与能力](./sandbox-and-capabilities.md)：包能做什么
- [nshm](./nshm.md)：随应用发布的 Rust
