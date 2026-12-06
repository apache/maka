---
title: NSH MCP 服务器
description: Native Shell 的 MCP 服务器 https://mcp.nsh.dev 为 Claude、ChatGPT 和编程智能体提供对应版本的 NSH 文档，并把它们写出的界面在对话里作为可交互的 NSH 应用运行起来，可直接下载为 nsh 项目。
order: 59.5
group: tools
---

# NSH MCP 服务器

NSH MCP 服务器（NSH Preview）把 AI 模型接入 Native Shell。它把某个 NSH 版本的文档提供给模型，让模型写出的代码与该版本的 API 一致。在 Claude 或 ChatGPT 里，它还会运行这些代码：你描述想要的界面，模型写成 NSH TSX，对话里随即出现一个实时运行的 NSH 应用。你可以直接点按操作，切换手机尺寸或深色模式，把错误发回给模型修改。结果可以下载为 `nsh init` 项目，在 NSH 的所有目标平台上运行。

服务器地址：

```text
https://mcp.nsh.dev
```

在浏览器里打开这个地址，可以看到同样的连接步骤，并且能一键复制。

MCP（Model Context Protocol，模型上下文协议）是对话应用和编程智能体连接外部工具的标准方式。实时预览用的是 MCP Apps，它是 MCP 的扩展，允许工具结果在对话里显示一个可交互的页面。这个服务器不需要账号、密钥，也不用登录。

Claude Code、Codex 等编程智能体也通过这个服务器读文档，并在你的项目里配合 `nsh` CLI 和 NSH 技能使用（见[本地开发](#develop-locally)）。

## 连接客户端

| 客户端 | 添加方式 | 能否显示实时预览 |
|---|---|---|
| [ChatGPT](#chatgpt)（网页版） | 开发者模式下的应用 | 能 |
| [Claude](#claude-web-and-desktop)（网页版和桌面版） | 自定义连接器 | 暂时不能：有文档，预览只显示控件、不运行应用 |
| [Claude Code](#claude-code) | `claude mcp add` | 不能：只有文档和文字结果 |
| [Codex](#codex) | `codex mcp add` | 不能：只有文档和文字结果 |
| [其他客户端](#other-clients)（Cursor、VS Code 等） | JSON 配置 | 取决于客户端是否支持 MCP Apps |

Claude 和 ChatGPT 是从它们自己的服务器发起连接的，所以必须用上面的公网 HTTPS 地址，访问不到 `localhost`。

### Claude（网页版和桌面版）

Claude 暂时还不能显示实时预览。预览要在来自 `https://mcp-preview.nsh.dev` 的框架里运行应用，而 Claude 不允许应用内部嵌入来自其他地址的框架，应用声明了也不行（[anthropics/claude-ai-mcp#40](https://github.com/anthropics/claude-ai-mcp/issues/40)）。预览会显示控件，并提示应用无法在这里运行。模型照样能读文档、写出项目，你可以下载后用 `nsh run` 运行（见[继续开发](#keep-working-on-it)）。等 Claude 放开这类框架，预览就能直接在 Claude 里使用，你这边不用做任何改动。在那之前，实时预览请用 [ChatGPT](#chatgpt)。

1. 在 Claude 里打开「Customize → Connectors」（`claude.ai/customize/connectors`）。
2. 点击「Add custom connector」，名称填 `NSH Preview`，服务器地址填 `https://mcp.nsh.dev`。
3. OAuth Client ID 和 Secret 留空，点击「Add」。这个服务器不需要登录。
4. 在对话中点击「+」→「Connectors」，打开 **NSH Preview**。
5. 直接提需求，比如：“用 NSH 做一个计算器。”

Free、Pro、Max 用户可以自己添加自定义连接器，Free 最多一个。Team 和 Enterprise 需要组织 Owner 先在「Organization settings → Connectors」里添加，成员再打开它。

### ChatGPT

1. 在 ChatGPT 设置的「Settings → Security and login」里打开「Developer mode」。Business、Enterprise 和 Edu 需要工作区管理员先允许。
2. 在设置里打开「Apps」，点击「Create」，名称填 `NSH Preview`，MCP 服务器地址填 `https://mcp.nsh.dev`。
3. 「Authentication」选择不需要认证，确认信任这个应用，然后创建。
4. 在对话中点击「+」，选择 **NSH Preview**，再提需求，比如：“用 NSH 做一个计算器。”

新版 ChatGPT 把已连接的应用放在侧栏的「Plugins」里。ChatGPT 的菜单名称会随版本变化，可用的套餐以 OpenAI 当前的说明为准。

### Claude Code

```sh
claude mcp add --transport http nsh-preview https://mcp.nsh.dev
```

Claude Code 运行在终端里，显示不了实时预览，模型仍可以通过 `docs` 工具读 NSH 文档。要在项目里用 Claude Code 开发 NSH 应用，请安装 `nsh` CLI 和 NSH 技能（见[本地开发](#develop-locally)）。它们同样把文档提供给模型，还能做类型检查、运行和测试。

### Codex

```sh
codex mcp add nsh-preview --url https://mcp.nsh.dev
```

和 Claude Code 一样，Codex 能拿到文档和文字结果，但没有预览。本地开发请用 [CLI 和技能](#develop-locally)。

### 其他客户端

大多数用 JSON 配置服务器列表的客户端都能用下面这段。各客户端的字段名不完全一样，请以它们的文档为准：

```json
{
  "mcpServers": {
    "nsh-preview": { "type": "http", "url": "https://mcp.nsh.dev" }
  }
}
```

在终端里测试服务器：第一条命令列出工具，第二条输出服务器状态和 NSH 版本。

```sh
curl -s https://mcp.nsh.dev \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'

curl -s https://mcp.nsh.dev/health
```

## 使用预览

用平常的话描述你想要的界面就行。模型会先读 NSH 文档，再带着代码调用 `preview`。预览出现在模型回复的下方：

```text
┌ Calculator · Running                                                     [▭|▯]  ☾  ↻  <>  ↓  ⤢ ┐
│                                                                                                    │
│                         你的界面，运行在 NSH 的 Web 运行时上                                         │
│                                                                                                    │
├ 诊断信息（有错误时显示）                                                                             ┤
└ [Send errors to AI]  [Ask for a change…                                                   ] [Send] ┘
```

工具栏按钮都是图标，鼠标悬停可以看到名称。

| 控件 | 作用 |
|---|---|
| **Desktop / Phone**（显示器、手机图标） | 把运行中的界面调整为桌面尺寸或手机尺寸的框，状态保留。形态沿用界面启动时的；按 **Restart** 会以当前尺寸对应的形态重新运行。 |
| **Dark / Light**（月亮、太阳图标） | 切换界面的浅色和深色主题。预览默认跟随对话的主题。 |
| **Restart**（环形箭头） | 从干净的状态重新启动界面。 |
| **Source**（`<>`） | 查看模型写的文件，带语法高亮。 |
| **Download**（向下箭头） | 把项目下载为 ZIP（见[继续开发](#keep-working-on-it)）。 |
| **Full screen**（展开箭头） | 让预览铺满整个对话区域，需要对话支持全屏。 |
| **Send errors to AI** | 把编译错误或运行时错误发给模型，模型修好后再次调用 `preview`。 |
| **Ask for a change** | 把你的修改要求连同当前的错误一起发给模型。 |

标题旁边的状态说明预览进行到哪一步：

| 状态 | 含义 |
|---|---|
| Starting NSH… | 正在加载运行时。 |
| Compiling… | 正在你的浏览器里编译 TSX。 |
| Running | 界面已显示，可以操作。 |
| Compile error | 代码编译不通过。诊断信息会给出文件、行、列和出错的代码片段。 |
| Runtime error | 代码运行时抛出了异常，或者运行时没能启动。 |
| Invalid project | 服务器拒绝了这个项目（见[限制](#limits)）。 |
| Closed | 对话关闭了预览。 |

每次调用 `preview` 都会带着完整的项目显示一个新预览，模型不会在旧预览上打补丁。

### 把反馈发给模型

**Send errors to AI** 和 **Ask for a change** 发出的消息类似这样：

```text
NSH preview feedback for "Calculator" (revision 431c7e6db00261ef, NSH 0.7.2).

Diagnostics:
- compile App.tsx:6:18: Unexpected token

Fix it and call the preview tool again with the complete project.
```

消息怎么送达取决于对话应用：

- 如果应用允许预览发消息，这条消息会出现在对话里，模型直接回复。
- 如果应用只允许预览补充上下文，状态会显示“Added to the conversation's context: send a message to continue”。随便发一条消息，比如“修一下”，模型就能看到这些反馈。
- 如果两者都不允许，预览会把这段文字显示出来，你复制后自己发送。

### 继续开发

**Download** 下载的 ZIP 和 `nsh init` 生成的应用结构一样：

```text
calculator/
├── App.tsx          预览里的代码
├── nsh.json
├── tsconfig.json
├── .gitignore
└── README.md
```

解压后用 [NSH CLI](./cli.md) 在任意目标上运行：

```sh
cd calculator
nsh run                    # 本机的后端
nsh run --target ios       # iOS 模拟器
```

有些对话应用会拦截预览里的下载。这时预览会提示你，并打开 **Source**，你可以直接复制文件。

## 本地开发

在对话里开始的设计，可以在本机的项目里接着做。在项目里，你和 Claude Code、Codex 等编程智能体都用 `nsh` CLI：

```sh
curl -fsSL https://nsh.dev/install.sh | sh     # Windows：irm https://nsh.dev/install.ps1 | iex
npx skills add longbridge/nsh                  # 把编码指南和设计指南作为技能装给智能体
nsh init my-app
cd my-app
nsh run
```

在项目里，CLI 还提供：

- **类型检查**，依据为你所用 NSH 版本生成的声明（`.nsh/types`）。
- **所有目标平台**：`nsh run --target ios`、`android`、`macos`、`windows`、`linux` 或 `web`。
- **无界面测试**：`nsh test` 会报告错误和生成的视图。
- **完整的项目**：多个模块、资源、Rust 扩展和打包发布。

从预览下载的项目本身就是 `nsh init` 应用，随时可以从对话转到本机继续开发。参见[安装](./installation.md)和[快速开始](./getting-started.md)。

## 模型能写什么

预览运行的是某一个 NSH 版本，也就是 `https://mcp.nsh.dev/health` 里报告的版本。模型读到的文档也是这个版本的。

- **单个文件。** 预览只编译入口文件，通常是 `App.tsx`，模型也会被要求把整个界面写在里面。其他文件会保留在项目和下载内容里，但预览会提示它们没有被加载。
- **只能用 NSH 的模块。** 可以导入 `nsh` 及其模块，不能用 npm 包。
- **没有网络。** 界面不能从互联网获取数据，模型会把示例数据直接写进代码。
- **这是 Web 预览。** 界面在你的浏览器里运行在 NSH 的 Web 后端上，表现和 [Web](./web.md) 目标一致，而不是 iOS 或 Android 设备。想在设备上看效果，就下载项目后用 `nsh run` 运行。

## 工具

服务器提供两个工具，由模型调用，你不需要手动调用。对话应用按标题列出它们：**Read NSH docs** 和 **Preview UI**。

### docs

读取服务器所用 NSH 版本的文档。

| 参数 | 类型 | 说明 |
|---|---|---|
| `topic` | string，可选 | 元素、模块或指南页面，比如 `button`、`list`、`layout`、`style-reference`。不传时返回概览：最小应用、预览的规则、模块列表和响应式规则。 |
| `section` | string，可选 | 页面里的某个 `##` 小节。超过 40 KB 的长页面在不传它时只返回开头和目录。 |
| `version` | string，可选 | NSH 版本，只能是服务器所用的版本。 |

找不到对应页面时，会返回最多八个相近的候选。

### preview

在对话里显示一个项目。它校验项目，然后把项目连同版本号一起返回。编译和运行发生在之后的预览里，所以调用成功不代表代码编译通过了。

| 参数 | 类型 | 说明 |
|---|---|---|
| `title` | string | 界面是什么，比如 `Mail client`，最多 120 个字符。 |
| `project.schemaVersion` | `1` | 项目格式。 |
| `project.runtimeVersion` | string | NSH 版本，必须和服务器的一致。 |
| `project.entry` | string | 入口文件，通常是 `App.tsx`。 |
| `project.files` | object | 所有文件，键是相对路径，值是文本内容。 |
| `preview.viewport` | `"desktop"` 或 `"phone"`，可选 | 预览开始时的尺寸，默认 `desktop`。 |
| `preview.theme` | `"light"` 或 `"dark"`，可选 | 预览开始时的主题，默认跟随对话的主题。 |

版本号（revision）取项目 SHA-256 哈希的前 16 位十六进制数，同样的代码总是得到同样的版本号。

## 限制

| 限制 | 值 |
|---|---|
| 每个项目的文件数 | 32 |
| 单个文件大小 | 256 KB |
| 所有文件总大小 | 1 MB |
| 路径长度 | 128 个字符 |
| 路径 | 相对路径，不含 `..`，以 `.tsx`、`.ts` 或 `.json` 结尾 |
| 反馈消息 | 4,000 个字符 |

超出限制的项目会显示“Invalid project”，并给出具体的文件和问题。

## 隐私与隔离

- **服务器不保存任何东西。** 它只校验项目，然后在工具结果里原样返回。对话由对话应用保存，服务器不留副本，也不运行代码、不调用模型。
- **代码在你的浏览器里运行，** 放在来自独立地址 `https://mcp-preview.nsh.dev` 的框架里。这个地址没有 Cookie，也没有登录状态。浏览器会把代码和对话页面、预览的控件隔开。
- **代码访问不了互联网。** 预览的内容安全策略只允许连接它自己的地址。
- 每次重启或显示新版本，都会换一个新框架，旧框架和里面运行的一切都会被移除。

如果界面陷入不让出执行的死循环（比如 `while (true)`），预览会卡住，直到你关闭它。

## 常见问题

| 问题 | 解决方法 |
|---|---|
| 模型回复了，但没有预览 | 检查这个对话里是否打开了 NSH Preview 连接器或应用。不支持 MCP Apps 的客户端只会显示文字结果。 |
| “This chat doesn't allow the preview's frame from https://mcp-preview.nsh.dev” | 这个对话应用不允许在应用内部嵌入来自其他地址的框架，Claude 目前就是这样（见 [Claude](#claude-web-and-desktop)）。实时预览请用 ChatGPT，或者下载项目，用 `nsh run` 运行。 |
| “runtimeVersion … is not available; this server runs NSH …” | 模型用了另一个 NSH 版本。模型会在工具结果里看到这个错误，通常会自己改用服务器的版本重新提交。 |
| 点 Download 没反应 | 对话应用拦截了下载，请从 **Source** 复制文件。 |
| 运行时错误的行号和代码对不上 | 运行时错误指向编译后的代码，行号可能和 TSX 差几行。编译错误指向的是 TSX 本身。 |
