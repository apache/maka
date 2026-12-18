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
  <p><strong>A local-first, native AI agent workspace — zero Electron.</strong></p>
  <p>
    One Rust Runtime Host and one native UI engine across <strong>macOS, Windows, Linux, iOS, Terminal, and self-hosted Web</strong>,<br />
    recording every run, approval, and tool receipt in an append-only SQLite log.
  </p>
  <p>
    <a href="https://maka.apache.org/en/"><img src="https://img.shields.io/badge/Website-maka.apache.org-111827?style=flat" alt="Website" /></a>
    <a href="https://maka.apache.org/en/downloads/"><img src="https://img.shields.io/badge/Apache%20Release-0.3.0%20(incubating)-2563eb?style=flat" alt="Apache Release 0.3.0 (incubating)" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-16a34a?style=flat" alt="Apache-2.0 License" /></a>
  </p>
  <p><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a></p>
</div>

<p align="center">
  <img src="assets/screenshots/hero-workbench.png" alt="Apache Maka native desktop workbench with inline Generative UI dashboard" width="100%" />
</p>

## Why Maka

Most agent tools are either a thin chat box wrapped in Electron or a headless CLI that loses state the moment a terminal closes. **Apache Maka (Incubating)** puts a single background **Rust Runtime Host** underneath every surface — owning model execution, permissions, OS sandboxes, and crash-recoverable SQLite state — so you can switch between Desktop, Terminal, iOS, and Web without interrupting running work.

### Native Everywhere — Zero Electron

- **Desktop**: Native AppKit on **macOS**, Direct2D on **Windows**, and GTK4 on **Linux** — fast startup, low idle memory, smooth high-refresh rendering.
- **GUI in Terminal**: Run the exact same graphical workbench (including live charts and interactive cards) right inside your terminal.
- **iOS & Self-Hosted Web**: Native UIKit companion for iPhone/iPad plus an embedded Web workspace and **Fleet** console for managing multiple computers over your own server or relay.
- **Detach Safely**: Closing any window only detaches the frontend; accepted background runs finish cleanly on the Host.

<p align="center">
  <img src="assets/screenshots/terminal-workbench.png" alt="The same Maka conversation and live charts running natively inside a terminal" width="100%" />
  <br />
  <sub><em>The same session, sidebar, and live dashboard — running natively inside your terminal against the same background Host.</em></sub>
</p>

### Personal Bot, Action Queue & 6 IM Channels

- **Maka Bot**: An always-on personal assistant with a single **Waiting on you** action queue for approvals and decisions, plus **Proactive Discovery**, persistent **Goals**, and scheduled **Automations**.
- **Built-in IM Bridges**: Connect your local workspace to **WeChat**, **Feishu**, **DingTalk**, **Slack**, **Discord**, and **Telegram**.

### Rooms & Parallel Workers

- **Shared Rooms**: Bring people and multiple agents into one room with `@mentions`, threaded replies, pins, and synced unread cursors.
- **Parallel Worktrees & Roles**: Spawn isolated **Git worktree** workers in parallel and define reusable Markdown **Agent Roles** with model, permission, and skill presets.

### Any Model, Any Coding Agent, Real Action

- **70+ Built-in Model Providers**: Anthropic, OpenAI, Google Gemini, DeepSeek, Kimi, MiniMax, Qwen, GLM, Groq, OpenRouter, Ollama, LM Studio, and OpenAI/Anthropic-compatible endpoints.
- **External Coding Agents**: Drive installed **Claude Code**, **Codex**, and **Antigravity** directly in your project workspace while keeping Maka's durable session history, MCP bridge, and live steering.
- **Open Protocols & Computer Use**: Native **MCP** client (stdio & Streamable HTTP), bidirectional **ACP** (v1/v2 server & executor), **Browser** (CDP / Chrome extension) and **macOS Desktop** automation with live **Computer Stage** cards, plus **V8 / Python Code Mode**.
- **Fail-Closed OS Sandboxing**: Per-command isolation backed by **Seatbelt** (macOS), **bubblewrap** (Linux), and **Microsoft MXC** (Windows) with Host-owned outbound network allowlists.

### Built-In Daily Workspace

- **Agent-Native Notes**: Unified personal notes and workspace Markdown browser with checklists, live outline, diff review, and an inline Agent follow-up bar.
- **Quick Tools**: System-wide launcher with application search, clipboard history, screenshot, file search, calculator, symbols, and dictation.
- **Generative UI & Personalization**: Interactive dashboards, charts, tables, and forms rendered natively on GPU and Terminal — with **12 UI languages**, **40 app icon palettes**, and an extensible **Plugin & Skills** system.

<p align="center">
  <img src="assets/screenshots/notes-workspace.png" alt="Built-in Notes workspace with unified Markdown browser, checklists, and live Agent follow-up" width="100%" />
  <br />
  <sub><em>Built-in Notes with unified workspace Markdown indexing, task checklists, and live Agent follow-up.</em></sub>
</p>

---

## Get Started

- **Desktop App** *(convenience builds, not official ASF releases)* — Download the macOS `.dmg`, Windows `-setup.exe`, or Linux `.tar.gz` installer from [GitHub Releases](https://github.com/apache/maka/releases).
- **CLI & Terminal Workbench** *(convenience npm launcher for native binaries)* — Install globally and run `maka` (terminal workbench) or `maka desktop`:
  ```sh
  npm install --global @maka-agent/cli
  maka
  ```
- **Official Apache Release** — The latest approved ASF release is **Apache Maka `0.3.0` (incubating)**. Official Apache releases are the signed source archives available on the [Downloads page](https://maka.apache.org/en/downloads/) (verification steps in [`.github/ASF_SOURCE_RELEASE.md`](.github/ASF_SOURCE_RELEASE.md)).

---

## Learn More & Community

[Website](https://maka.apache.org/en/) · [Architecture](ARCHITECTURE.md) · [UI Design](DESIGN.md) · [Plugins & SDK](plugins/README.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [GitHub Discussions](https://github.com/apache/maka/discussions) · [Dev Mailing List](https://lists.apache.org/list.html?dev@maka.apache.org)

---

Apache Maka is an effort undergoing incubation at The Apache Software Foundation (ASF), sponsored by the Apache Incubator PMC. See [DISCLAIMER](DISCLAIMER), [LICENSE](LICENSE), and [NOTICE](NOTICE).
