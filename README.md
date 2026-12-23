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

**Baka in action** — dispatch parallel workers and triage approvals from one Waiting-on-you action queue:

https://github.com/user-attachments/assets/074b684d-0a70-4a21-8990-2184ce08be92

## Why Maka

Most agent tools are either a thin chat box wrapped in Electron or a headless CLI that loses state the moment a terminal closes. **Apache Maka (Incubating)** puts a single background **Rust Runtime Host** underneath every surface — owning model execution, permissions, OS sandboxes, and crash-recoverable SQLite state — so you can switch between Desktop, Terminal, iOS, and Web without interrupting running work.

### Native Everywhere — Zero Electron

- **Desktop**: Native AppKit on **macOS**, Direct2D on **Windows**, and GTK4 on **Linux** — fast startup, low idle memory, smooth high-refresh rendering.
- **GUI in Terminal**: Run the exact same graphical workbench (including live charts and interactive cards) right inside your terminal.
- **iOS & Self-Hosted Web**: Native UIKit companion for iPhone/iPad plus an embedded Web workspace and **Fleet** console for managing multiple computers over your own server or relay.
- **Detach Safely**: Closing any window only detaches the frontend; accepted background runs finish cleanly on the Host.

**Pixel-accurate graphical workbench inside your terminal** — same session, sidebar, and live UI against the same background Host:

https://github.com/user-attachments/assets/0a63945d-d5e0-4342-ac10-f143a66797bf

### Baka, Action Queue & 6 IM Channels

- **Baka**: Your always-on personal agent with a single **Waiting on you** action queue for approvals and decisions, plus **Proactive Discovery**, persistent **Goals**, and scheduled **Automations**.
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

---

## Feature Demos

<details>
<summary><strong>Live native theming in one sentence</strong> — restyle colors, contrast, and typography on the fly</summary>

https://github.com/user-attachments/assets/e6b93884-c5ef-4e78-a6db-0f2df6a9f697

</details>

<details>
<summary><strong>Stage PDF & Excel region ask</strong> — drag-select tables or clauses and ask directly inline</summary>

https://github.com/user-attachments/assets/e5edd96c-95c4-4645-ae87-002bcc57853a

</details>

<details>
<summary><strong>Zero-WebView Generative UI</strong> — native interactive calculators and cards rendered directly on GPU</summary>

https://github.com/user-attachments/assets/8ffb3221-5210-4bf0-8550-a8004e602758

</details>

<details>
<summary><strong>More workflow demos (4)</strong> — Notes Diff review, V8 Code Mode & zero-token automation, Compaction & model handoff, Settings Diff & detachable sessions</summary>

#### Agent-Native Notes & Diff Approval

https://github.com/user-attachments/assets/64da544e-10fb-470a-b80d-80aecde608ac

#### Single-Turn V8 Code Mode & Zero-Token Automation

https://github.com/user-attachments/assets/ae72e594-e296-42f6-8529-007889758fb9

#### Context Compaction, Model Handoff & Recall

https://github.com/user-attachments/assets/ad583750-7190-4914-a637-7657ef5c77d6

#### Conversational Settings Diff & Detachable Terminal Takeover

https://github.com/user-attachments/assets/066956b0-90a0-4f7c-b9c4-77db134f546d

</details>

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

[Website](https://maka.apache.org/en/) · [Architecture](ARCHITECTURE.md) · [Remote & Headless CLI](docs/remote-cli.md) · [UI Design](DESIGN.md) · [Plugins & SDK](plugins/README.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [GitHub Discussions](https://github.com/apache/maka/discussions) · [Dev Mailing List](https://lists.apache.org/list.html?dev@maka.apache.org)

---

Apache Maka is an effort undergoing incubation at The Apache Software Foundation (ASF), sponsored by the Apache Incubator PMC. See [DISCLAIMER](DISCLAIMER), [LICENSE](LICENSE), and [NOTICE](NOTICE).
