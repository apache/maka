<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

<div align="center">
  <img src="assets/logo.png" alt="Apache Maka" width="80" />
  <h1>Apache Maka (Incubating)</h1>
  <p><strong>本地优先的原生 AI Agent 工作台 — 零 Electron。</strong></p>
  <p>
    一套 Rust 运行时与原生 UI 引擎覆盖 <strong>macOS、Windows、Linux、iOS、终端与自托管 Web</strong>，<br />
    将每次运行、审批决策与工具调用回执完整落盘于追加式 SQLite 事件日志。
  </p>
  <p>
    <a href="https://maka.apache.org/zh-CN/"><img src="https://img.shields.io/badge/官网-maka.apache.org-111827?style=flat" alt="官网" /></a>
    <a href="https://maka.apache.org/zh-CN/downloads/"><img src="https://img.shields.io/badge/Apache%20Release-0.3.0%20(incubating)-2563eb?style=flat" alt="Apache 正式版 0.3.0 (incubating)" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-16a34a?style=flat" alt="Apache-2.0 许可证" /></a>
  </p>
  <p><a href="README.md">English</a> · <strong>简体中文</strong></p>
</div>

<p align="center">
  <img src="assets/screenshots/hero-workbench.png" alt="Apache Maka 原生桌面工作台与行内 Generative UI 仪表盘" width="100%" />
</p>

## 为什么选择 Maka

市面上的 Agent 工具要么是套着 Electron 的轻聊天框，要么是关掉终端就丢现场的无头 CLI。**Apache Maka (Incubating)** 在所有客户端之下统一运行同一个后台 **Rust Runtime Host**——接管模型执行、权限边界、系统级沙箱与可崩溃恢复的 SQLite 状态——让你在桌面端、终端、iOS 与 Web 之间无缝切换，绝不打断后台正在执行的任务。

### 真正原生全端 — 零 Electron

- **原生桌面端**：macOS（AppKit）、Windows（Direct2D）、Linux（GTK4）原生渲染，秒级冷启动、低常驻内存、高刷跟手。
- **终端内的图形工作台**：直接在终端里跑同一套图形界面工作台（连同实时图表与交互卡片）。
- **iOS 与自托管 Web**：原生 UIKit 移动端配套应用，以及内嵌于自托管 Server 的 Web 工作台与多机 **Fleet** 控制台。
- **安全热分离**：关掉任意窗口只是断开前端视图，已接纳的后台任务会在 Host 中安静跑完。

<p align="center">
  <img src="assets/screenshots/terminal-workbench.png" alt="完全相同的 Maka 对话与实时图表原生运行在终端工作台中" width="100%" />
  <br />
  <sub><em>同一场会话、同一套侧栏与实时仪表盘——连接同一个后台 Host，直接原生跑在你的终端里。</em></sub>
</p>

### 常驻个人 Bot、待办队列与 6 大 IM 渠道

- **Maka Bot**：常驻个人搭档，内置聚焦的「待你处理」队列集中收口审批与决策，支持**主动发现**、持久 **Goals** 与定时**自动化**任务。
- **开箱即用的 6 个 IM 渠道**：将你的本地工作台直接接通**微信**、**飞书**、**钉钉**、**Slack**、**Discord** 与 **Telegram**。

### 多方协作 Rooms 与并行分身

- **协作房间（Rooms）**：人类与多个 Agent 在同一房间内通过 `@提及`、线程引用、置顶与同步未读游标协同推进复杂任务。
- **并行 Worktree 与可复用角色**：一键并行派发隔离的 **Git Worktree** Worker，并通过 Markdown **Agent Roles** 沉淀模型、权限与技能预设。

### 全模型、全编码 Agent 与真实执行

- **70+ 内置模型 Provider**：覆盖 Anthropic、OpenAI、Google Gemini、DeepSeek、Kimi、MiniMax、通义千问、智谱、Groq、OpenRouter、Ollama、LM Studio 以及 OpenAI / Anthropic 兼容接口。
- **原生调度外部编码 Agent**：在项目工作区内直接驱动本地已安装的 **Claude Code**、**Codex** 与 **Antigravity**，同时完整保留 Maka 的持久化历史、MCP 桥接与实时纠偏（steering）。
- **开放协议与 Computer Use**：原生支持 **MCP**（stdio / Streamable HTTP）与双向 **ACP**（v1/v2 服务端与执行器）；支持 **Browser**（CDP / Chrome 扩展）与 **macOS 桌面**操控及实时 **Computer Stage** 窗口卡片；内置 **V8 / Python Code Mode**。
- **默认拒绝的 OS 级沙箱**：基于 macOS **Seatbelt**、Linux **bubblewrap** 与 Windows **Microsoft MXC** 的命令级隔离，并通过 Host 代理严格控制出网白名单。

### 不止聊天框，更是完整日常工作台

- **Agent 原生 Notes**：打通个人笔记与工作区 Markdown 文档索引，内置任务清单、大纲、Diff 审阅以及底部悬浮 Agent 追问栏。
- **Quick Tools 快捷工具集**：系统级启动器，集成应用搜索、剪贴板历史、截图、文件检索、计算器、符号选择与语音听写。
- **Generative UI 与个性化**：GPU 与终端双端原生渲染交互式仪表盘、图表、表格与表单；支持 **12 种界面语言**、**40 款图标主题**与可扩展的**插件和技能体系**。

<p align="center">
  <img src="assets/screenshots/notes-workspace.png" alt="内置 Notes 工作台，包含工作区 Markdown 索引、任务清单与实时 Agent 追问栏" width="100%" />
  <br />
  <sub><em>内置 Notes 活文档工作台：统一工作区 Markdown 索引、任务清单与实时 Agent 联动。</em></sub>
</p>

---

## 快速开始

- **桌面端安装包** *（便利构建，非 ASF 官方正式发行版）* — 前往 [GitHub Releases](https://github.com/apache/maka/releases) 下载 macOS `.dmg`、Windows `-setup.exe` 或 Linux `.tar.gz`。
- **CLI 与终端工作台** *（按平台拉取原生二进制的便利 npm 启动器）* — 全局安装后运行 `maka`（终端工作台）或 `maka desktop`：
  ```sh
  npm install --global @maka-agent/cli
  maka
  ```
- **Apache 官方正式版** — 最新获批的 ASF 正式版为 **Apache Maka `0.3.0`（孵化中）**。带签名的源码归档为唯一官方发行版，下载与验签步骤请见[官方下载页](https://maka.apache.org/zh-CN/downloads/)与 [`.github/ASF_SOURCE_RELEASE.md`](.github/ASF_SOURCE_RELEASE.md)。

---

## 延伸阅读与社区

[项目官网](https://maka.apache.org/zh-CN/) · [系统架构](ARCHITECTURE.zh-CN.md) · [界面设计规范](DESIGN.md) · [插件与 SDK](plugins/README.zh-CN.md) · [贡献指南](CONTRIBUTING.zh-CN.md) · [安全策略](SECURITY.md) · [GitHub Discussions](https://github.com/apache/maka/discussions) · [开发者邮件列表](https://lists.apache.org/list.html?dev@maka.apache.org)

---

Apache Maka 正在 Apache 软件基金会（ASF）孵化，由 Apache Incubator PMC 赞助。详见 [DISCLAIMER](DISCLAIMER)、[LICENSE](LICENSE) 与 [NOTICE](NOTICE)。
