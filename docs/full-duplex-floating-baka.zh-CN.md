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

# 全双工悬浮 Baka 架构设计

[English](full-duplex-floating-baka.md)

全双工悬浮 Baka 将 **Baka**（Maka 的常驻个人协调 Agent，整体分层参见[系统架构](../ARCHITECTURE.zh-CN.md)）延伸到 Maka 主窗口之外的桌面环境。平时它以不抢占键盘焦点的悬浮胶囊停靠在屏幕边缘；发起语音通话仅让桌面悬浮胶囊保持可见，内容面板展开仍依赖存在活跃浮层请求（由 `attention === 'expand'` 或用户操作触发），在同一个窗口内以半透明玻璃展示决策选择卡、生成式视图或实时 Agent 对话，不打断前台应用输入，也不遮挡底层内容。

## 1. 设计目标与三条架构底线

整套实现守住三条不可妥协的底线：

1. **在用户眼里只有一个 Baka**：挂断实时语音通话后后台 worker 继续运行，关闭浮窗后对话状态完整保留，把全双工后端在本机 MiniCPM-o 5.5、OpenAI Realtime 与 Gemini Live 之间切换时，依然共享同一份人格、个人记忆、工作项进度与持久历史。
2. **两个时钟循环，一套状态真源**：实时媒体循环与秒到小时级持久化、幂等的编排循环分开运行。本机采音/播音与语音插话（barge-in）打断按 20 ms 音频帧响应，上行媒体节拍则按各后端要求运行（MiniCPM-o 5.5 每攒满 1 秒音频发一个 unit，底层采屏 500 ms，实时 JPEG 编码节拍 1 秒）。所有持久状态、工具权限、审批回执与对话历史全部归属 `plugins/agent` 中现有的 Baka 对话，不造第二套记忆或第二套消息系统。
3. **零打扰与零额外配置负担**：浮层默认不抢占键盘焦点、非交互区自动透传鼠标事件、连续采屏时自动排除自身浮窗以杜绝视觉自激反馈循环（防止视觉模型拍到自身浮窗并反复响应）、用户手动拖过的位置绝对优先，且无需额外配置任何“摘要专用模型”。

```mermaid
flowchart LR
    subgraph Desktop["桌面客户端 (macOS / Windows)"]
        Audio["platform/audio-duplex\n(VoiceProcessingIO / Windows Audio Session API (WASAPI) 声学回声消除)"]
        Screen["desktop-shell/screen_capture\n(ScreenCaptureKit / Windows Graphics Capture, 排除自身浮窗)"]
        Stop["computer-use/physical_stop\n(PhysicalStopMonitor)"]
        Runner["desktop-shell/realtime\n(语音活动检测, 播放游标, 帧泵)"]
        UI["workbench/app/floating\n(单窗融合玻璃 baka-capsule + voice_relay 预览条)"]
        Audio --> Runner
        Screen --> Runner
        Stop --> Runner
        Runner <--> UI
    end

    subgraph Host["Maka Host (plugins/agent)"]
        RPC["Agent RPC\nrealtimeCall / realtimePush\nwatchDesktopOverlay / bakaOutbox"]
        Driver["owner/realtime/{stream,driver,connection}\n(通话 Run + 三层预算上下文投影)"]
        Adapters["model/duplex/RealtimeModelAdapter\n(MiniCPM-o 5.5 函数调用 / OpenAI / Gemini)"]
        Baka["Baka 对话与 SQLite RootStore\n(0127_realtime_calls.sql, BakaOutbox,\nDesktopOverlayState, DelegateToMainModel)"]
        RPC <--> Driver
        Driver <--> Adapters
        Driver <--> Baka
    end

    Runner <-->|"Subscription + Push"| RPC
    UI <-->|"浮层 / 外发流 / 消息提交"| RPC
```

## 2. 三个核心原语与真相归属

系统只保留三个边界清晰的核心原语：

| 核心原语 | 归属层与主要模块 | 职责与真相归属 |
| :--- | :--- | :--- |
| **1. Baka 对话与通话 Run** | Maka Host (`plugins/agent/facts`, `state`, `native/src/owner/realtime*`) | **唯一业务真源。** 每次全双工实时通话都是现有 Baka 对话内一个带 `Trigger::Realtime` 的长生命周期 `BackendSpec::Realtime { provider, model }` Run（持久落盘于 State Root 的 SQLite 事件存储 `RootStore`），直接继承 `ExecutionIdentity`、工作区权限沙箱、操作幂等性、`ToolSettlement`、`BakaOutbox`（Baka 面向用户发布的持久化外发消息流，含文本消息、决策选择卡与交接卡）与后台 worker 调度。 |
| **2. 双工感官运行时与协议适配层** | 桌面客户端 (`platform/audio-duplex`, `desktop-shell/src/realtime*`, `desktop-shell/src/screen_capture*`, `computer-use/src/desktop/physical_stop.rs`) + Host 模型层 (`plugins/agent/model/src/duplex/`) | **可插拔的感官与协议边界。** 客户端贴近设备负责硬件声学回声消除（Acoustic Echo Cancellation，AEC）采音、带真实播放游标的可打断播音、本地语音活动检测（Voice Activity Detection，VAD）、防自激采屏与物理急停；Host 通过受控模型套接字驱动 `RealtimeModelAdapter`，将各家模型协议细节隔离在适配器内部。 |
| **3. 单窗融合玻璃桌面浮层** | Host 瞬态状态 (`plugins/agent/native/src/owner/baka.rs`) + NSH 工作台 UI (`products/maka/workbench/app/floating/`) | **零内容副本的声明式投影层。** Host 仅在内存保存极薄的 `DesktopOverlayState` 指针 (`Hidden` 或 `Shown { target, attention, placement }`)，绝不复制消息或对话内容。客户端基于 NSH（Maka 的原生跨平台桌面 UI 运行时）在单个融合玻璃窗 (`baka-capsule`) 内复用 `BakaChoiceCard`、`BakaHandoffCard`、`SpecView` 与悬浮态 `SessionSurface`。 |

### 持久化与单活跃通话约束

迁移脚本 `plugins/agent/state/migrations/0127_realtime_calls.sql` 为 `agent_runs` 增加 `realtime` 与 `utterance_count` 列，并建立部分唯一索引：

```sql
CREATE UNIQUE INDEX agent_active_call ON agent_runs(owner,session)
    WHERE realtime=1 AND local=1 AND terminal IS NULL;
```

这从数据库层保证了同一个 Baka 对话最多只存在一个活跃的本地实时通话。通话记录与普通轮次事实共存于 `plugins/agent/facts/src/durable.rs`，以 `Fact::CallUtterance(CallUtterance)`、`Fact::CallToolAdmitted` 与 `Fact::CallToolSettled` 持久落盘。

### Host 通信契约

`plugins/agent/api/src/contract.rs` 与 `contract/baka.rs` 通过四个方法打通桌面客户端与 Baka 对话：

- `realtimeCall`（Subscription，`RealtimeStart` -> `RealtimeUpdate`）：开启一次全双工通话（当 `test: true` 时执行轻量联调与测麦握手），持续下推 `Ready`、`Audio`、`StopAudio`、`AwaitPlayout`、`Caption` 与 `Closed`。
- `realtimePush`（Query，`RealtimePush { id, command: RealtimeCommand }`）：上行推送音视频帧（`Media { audio, jpeg, force_listen }`）、扬声器播放回报（`Playout`）、本地 VAD 语音端点（`UserEndpoint { through_ms }`）、前台打断（`Interrupt`）与挂断（`Hangup`）。
- `watchDesktopOverlay`（Subscription，`DesktopOverlayRead` -> `DesktopOverlayState`）：订阅由 `ShowOnDesktop` / `HideFromDesktop` 驱动的瞬态桌面浮层指针变化。
- `bakaOutbox`（Query，wire 协议使用 camelCase，支持可选 `callId`，对应 Rust 字段 `call_id`）：读取正式外发消息，并在展开 `VoiceCallCard` 时按 `bakaOutbox({ sessionId, callId, after, limit: 32 })` 分页懒加载已定稿的 `CallUtterance`。

## 3. 统一硬件 AEC 双工音频底座

`platform/audio-duplex/`（`lib.rs`、`playout.rs`、`macos.rs`、`voice.m`、`wasapi.rs`）提供跨平台声学回声消除（AEC）采音与可打断播音能力，由全双工 Baka、群组音视频（`platform/room-media`）和听写（`products/maka/workbench/src/bindings/dictation.rs`）共用：

- **硬件 AEC 与优雅回退**：macOS 使用 `VoiceProcessingIO` AudioUnit；Windows 的 `wasapi.rs` 通过 Windows Audio Session API (WASAPI) 在音频端点存在 `AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION` 效果且控制接口可用时开启硬件 AEC 并绑定输出端点（`IAcousticEchoCancellationControl`），若设备缺少硬件 AEC 效果或控制不可用，则回退到 WASAPI communications processing。该链路可显著抑制扬声器外放回声，但实际消回声效果仍取决于底层系统音频驱动能力。
- **无锁环形缓冲与统一帧格式**：底层设备按 48 kHz 采样，统一抽取为 16 kHz 单声道 PCM16 帧（`SAMPLE_RATE = 16_000`，`FRAME_SAMPLES = 320`，每帧 20 ms）供上层消费。
- **精确扬声器播放核算**：每次播音提交携带 `OutputStreamId`，播放环实时追踪硬件实际消费进度并回报 `PlayoutResult { range: PlayedAudioRange, completion: PlayoutCompletion }`（终态为 `Drained`、`Interrupted` 或 `DeviceFailed`）。打断时立即截断未播缓冲，无需等待网络往返。

## 4. 全双工协议抽象与三家后端映射

所有全双工后端在 `plugins/agent/model/src/duplex/mod.rs` 实现 `RealtimeModelAdapter`，由 `plugins/agent/native/src/owner/realtime/{connection,driver,stream}.rs` 通过受控模型套接字异步驱动。系统仅接入原生具备函数调用（Function Calling，FC）或客户端委派能力的全双工模型。

### 适配器契约

- **输入（`Input`）**：`open(Setup)`（模型名、系统提示词、固定工具列表与 `Bootstrap { pinned, digest, recent }`）、`push_media(Media)`、`append_context(Context)`（`Background`、`UserEndpoint`、`RollWindow`、`ToolResult`、`Thinking`、`Commentary`）、`report_playout(Playout)` 与 `close()`。
- **输出（`Event`）**：`BakaAudio { bytes, output }`、`StopAudio`、`Transcript(TranscriptEvent::Updated | Finalized)`、`Action(ActionRequest::ToolCall | Delegation)`、`ActivityHint(Ready | Status | Rejected | AwaitPlayout | UnitStarted)` 与 `Closed(String)`。
- **结构化能力表（`RealtimeCapabilities`）**：显式声明 `input_hz`、`output_hz`、`encoding`（`Audio::Float32 | Pcm16`）、`unit_samples`、`vision`（`RequiredJpegPerUnit | OptionalJpeg | None`）、`context`（`StandaloneEvent | Delegation | ToolResultOnly`）与 `silence_interval`。

### 三家协议适配器对比

| 能力维度 | 本机 MiniCPM-o 5.5 函数调用 (`mini` / `MiniCPM-o5.5`) | OpenAI Realtime (`openai` / `gpt-live-1.2`) | Gemini Live (`gemini` / `gemini-live-duplex-1`) |
| :--- | :--- | :--- | :--- |
| **适配器文件** | `plugins/agent/model/src/duplex/minicpm_omni_fc.rs` | `plugins/agent/model/src/duplex/openai_live.rs` | `plugins/agent/model/src/duplex/gemini_live.rs` |
| **连接地址** | 仅允许本机回环 WebSocket（默认 `ws://127.0.0.1:19095/backend`，拒绝凭证与 fragment） | `wss://api.openai.com/v1/live/sessions`（复用已有 OpenAI 凭证） | `wss://generativelanguage.googleapis.com/v1beta/interactions/live`（复用已有 Gemini 凭证） |
| **音频规格** | 16 kHz Float32 上行（每 unit 1 秒 / 16,000 采样），24 kHz 下行 | 24 kHz PCM16 上下行 | 16 kHz PCM16 上行，24 kHz PCM16 下行 |
| **视觉输入** | `RequiredJpegPerUnit`（omni 模式）或 `None`（audio 模式） | `None` | `OptionalJpeg` |
| **上下文与动作模式** | `ContextSupport::StandaloneEvent`，原生 `ToolCall` | `ContextSupport::Delegation`，时间锚定 `Delegation` + `Thinking`/`Commentary` | `ContextSupport::ToolResultOnly`，原生 `ToolCall` |
| **播音回报与定稿** | 按 unit 确认播放（`Output::Fc { generation, unit }`）；有副作用的工具等到 unit 提交后才执行 | 按流确认播放（`Output::Stream`）；连续输入时钟上的多轮 `UserEndpoint` 定稿 | 按流确认播放 + `100 ms` `silence_interval` 静音推时钟；无挂起工具结果时不伪造用户发言 |

### OpenAI Live 多轮 `UserEndpoint` 定稿

在 `products/maka/desktop-shell/src/realtime.rs` 中，`Capture::measure` 维护单调递增的连续输入时钟（`through_ms`）与基于均方根（RMS）能量的本地 VAD（触发阈值 `rms >= 0.018` 连续 2 帧，保持 8 帧）。在 `ContextSupport::Delegation` 后端上，当本地检测到用户发言停顿时，客户端发送 `Context::UserEndpoint { through_ms }`。由于服务端转写增量可能略晚于桌面 VAD 边界到达，`OpenAiLive` 会记录 `user_through_ms`，在下一轮增量跨越该时间点时先将晚到的前缀按边界定稿再开启新语句，保证多轮转写与委派文本严格对齐。

### 外部本机 MiniCPM-o 5.5 服务端联调要求

以下三项属于外部本机 MiniCPM-o 5.5 服务（默认 `127.0.0.1:19095`）的联调前置要求，不在 Maka 仓库内实现：

1. **静态前缀状态快照**：按 `(model, system, tools)` 缓存混合 attention + recurrent 状态，使二次建连与上下文窗口滚动可在毫秒级恢复。
2. **纯内存媒体 prefill 与输出**：取消每个 unit 写临时 WAV/JPEG 磁盘文件，避免长通话磁盘膨胀。
3. **FC 模式近端打断**：支持 FC 模式下通过 `force_listen` 立即打断播音，并在 omni 视频分支保留近端打断检测。

## 5. 防半截转录、前缀缓存保卫与上下文投影

### 把最终定稿边界做成物理边界

实时识别中间态（`TranscriptEvent::Updated`）仅停留在内存（经 Host 瞬态转发给客户端渲染字幕），永远不写 SQLite。只有最终定稿（finalized）的语句才会作为 `CallUtterance { call_id, sequence, occurred_at, speaker, text, interrupted, outbox_ref }` 进入 Host 持久化：

- **用户侧**：按语音端点（`UserEndpoint`）或服务端最终转写事件定稿。
- **Baka 侧**：严格以扬声器真实播放终态（`Played::Complete` 或 `Played::Interrupted { aligned_prefix }`）定稿。在 MiniCPM-o 5.5 与 OpenAI Live 上，中途被打断时仅将对齐可证实的已播前缀写入历史并标记 `interrupted = true`，绝不用原始采样数推算字数；在 Gemini Live 上，被打断的 Baka 转写直接丢弃，不生成 `interrupted = true` 语句。
- **发生时间与提交序号分离**：后端提供 `start_ms` 时（OpenAI Live），`occurred_at` 按通话起点加 `start_ms` 计算；MiniCPM-o 5.5 与 Gemini Live 的 `start_ms` 为 `None`，此时 `occurred_at` 取 Host 定稿时间。所有后端统一由 `sequence` 记录 Host 提交顺序，避免工具先结算、最终转写晚到时的历史乱序。

### 双侧前缀缓存保卫

- **Baka 主对话侧（同时兼容原生 `BackendSpec::Model` 与外部 `BackendSpec::Executor`）**：系统提示词与工具定义在轮次间保持稳定，记忆快照除上下文压缩（Compaction，将较早对话历史折叠为摘要）边界外，在切换后端、记忆过期或策略变更时也会重新捕获；已定稿的 `CallUtterance` 与工具结算记录严格追加进当前 Run。`DelegateToMainModel` 在**同一个** Baka 对话内串行排队执行（绝不另开临时子对话），让主模型或外部执行器的前缀缓存持续命中。在主窗口对话流（`plugins/agent/conversations/ui/Conversation.tsx`）中，非空通话（`utterance_count > 0`）折叠为一张内联 `VoiceCallCard`（`products/maka/workbench/app/VoiceCallCard.tsx`），保持对话流简洁，也不推进正式消息的未读水位 `readThrough`。
- **本机 MiniCPM-o 5.5 侧**：`session.init` 仅携带稳定的系统提示词与固定顺序的 `system.tools`，动态上下文与后台 worker 回报在 `session.created` 之后通过 `standalone_event` 增量追加。

### 三层预算上下文投影（L0 / L1 / L2）与 `LiveDigestCache`

全双工模型的上下文窗口远小于主文本模型，且音视频 token 消耗很快。`plugins/agent/native/src/owner/realtime/context.rs` 将持久对话状态按三层预算（下文称 L0、L1、L2，总上限占窗口的 3/4）投影为启动负载 `Bootstrap { pinned, digest, recent }`：

1. **L0 置顶锚点（`pinned`，按 2,700 字节上限执行 `truncate`）**：未过期的置顶个人记忆、通话场景标签（固定为 `"voice call"`，由 `driver::open` 传入）、未决的 `BakaOpenChoice`（内含 `BakaChoicePrompt`）摘要以及活跃（非 `Done`）工作项。L0 优先于 L1/L2 分配，但在超过 2,700 字节时仍会按字符边界截断。
2. **L1 结构化前情（`digest`，上限 7,200 字节）**：
   - **平时零额外开销**：由 Host 用纯 Rust 确定性拼装最新上下文压缩摘要（或已持久化的 `LiveDigestCache`）、其后的 `BakaOutbox` 正式消息以及按 `occurred_at` 排序的非 outbox `CallUtterance`。预算够用时零次 LLM 调用。
   - **单趟有界按需摘要折叠**：仅当待拼装前情超过 7,200 字节，**且** `PinCapture::Realtime` 解析出可用的原生 `BackendPreference::Model`（见 `plugins/agent/native/src/owner/send.rs`）时，在后台启动同对话同时仅运行一次的总结任务（single-flight，输出上限 800 token，保留已确认决策、未决选择卡与 worker ID），并原子更新 `LiveDigestCache { up_to_sequence, digest_text, outbox_through, session }`。
   - **零建连等待、`RollWindow` 现状与安全降级**：发起通话从不等待后台总结，立即使用确定性投影建连；总结完成后更新 `LiveDigestCache` 供后续通话或上下文窗口滚动（`Context::RollWindow`）复用。当前 `Context::RollWindow` 已在 `RealtimeModelAdapter` 适配器层实现，生产通话实际接入的是建立通话时的 `Boundary::Open` 投影（`driver::open`）。当 Baka 使用外部 `BackendSpec::Executor` 或无可用原生模型时，`basis.model` 为 `None`，自动走确定性裁剪，绝不劫持外部执行器，也不要求额外配置摘要模型。
3. **L2 近期高保真原文（`recent`）**：按时间倒序用最新几轮原文填满剩余预算，更早的溢出条目则截取尾部短片段补入 L1。

## 6. 工具执行、防自批准安全边界与五种停止语义

### 实时工具面与防自批准边界

实时通话期间，实时工具目录（`plugins/agent/native/src/owner/realtime.rs`）取 `owner.baka.tools()`（剔除 `sleep`）与当前对话冻结工具目录的交集（例如 `ShowOnDesktop`、`HideFromDesktop`、`SendUser`、`DismissChoice`、`GroupWork`、`GetRuntimeSnapshot`），再追加 `voice_actions(&provider)`。实时模型**不**直接暴露单步桌面操控工具或 `SessionStop`，这类操作经 `DelegateToMainModel` 委派给主 Baka 对话执行；此外，`OpenAiLive` 走原生客户端委派（`delegation: { type: "client" }`），在 `session.start` 时不下发 `setup.tools`。

`voice_actions(&provider)` 追加的两个语音动作为：

- `DelegateToMainModel`：把复杂多步编排、桌面操控或指名停止 worker 排入当前 Baka 对话，不阻塞实时语音流。
- `RespondBakaChoice`：通过语音直接确认选择卡，受**严格的防自批准不变量**保护：
  1. 仅向具备权威用户转写的后端提供（对 `mini` 显式省略）。
  2. `VoiceChoice.utterance_id` 在模型 JSON Schema 中被隐藏（`#[schemars(skip)]`）。
  3. `plugins/agent/native/src/owner/realtime/driver.rs` 会直接拒绝模型试图自行传入的 `utteranceId`（返回 `unexpected_utterance_id`），而由 Host 驱动注入最新已提交 `CallSpeaker::User` 语句的 `FactId`，再由 `plugins/agent/native/src/owner/baka/choices.rs` 校验该证据后落盘。
- 实时目录内直调的 Baka 工具复用当前通话的取消令牌，前台触发 `Interrupt` 时仅取消正在执行的前台工具。

### 五种相互独立的停止语义

| 用户动作 | 立即停止的对象 | 判定方 | 不受影响的对象 |
| :--- | :--- | :--- | :--- |
| **语音插话（barge-in）** | 立即停播扬声器（MiniCPM-o 5.5 与 OpenAI Live 按已播前缀以 `interrupted = true` 定稿，Gemini Live 直接丢弃被打断的 Baka 转写） | 适配器轮次判断 + 本地语音检测 | 前台工具、后台 worker |
| **口头说“停 / 别点了”** | 阻止模型继续发起下一步前台动作 | 实时模型 | 后台 worker |
| **物理打断（按 `Esc`）** | 通过 `RealtimeCommand::Interrupt` 立即停播并取消执行中的前台工具 | 客户端 `PhysicalStopMonitor::escapes`（普通键鼠操作不打断通话） | 后台 worker |
| **点名停止某个任务** | 仅停止被点名的 worker | 实时模型经 `DelegateToMainModel` 委派主 Baka 对话调用指名 `SessionStop` | 其他 worker、当前通话 |
| **挂断通话（胶囊通话按钮 / 快捷键）** | 仅结束当前 `BackendSpec::Realtime` Run，不会主动取消正在执行的前台工具（仅 `Interrupt` 会触发前台工具取消令牌） | 用户动作经 `live.toggle`（`RealtimeCommand::Hangup` -> `Input::Close`） | 后台 worker 继续运行，结果回到 `BakaOutbox` |

### 跨平台物理急停（`PhysicalStopMonitor`）

`platform/computer-use/src/desktop/physical_stop.rs` 在 macOS 与 Windows 上提供物理急停监听。实时通话期间，`desktop-shell/src/realtime.rs` 安装 `PhysicalStopMonitor::escapes`，因此只有按下 `Esc` 会触发 `RealtimeCommand::Interrupt`，日常移动鼠标或打字不会误打断通话：

- **macOS**：通过 `CGEventTap` 监听物理键盘事件，并校验私有事件标记 `CUA_TAG`（`maka-cua`），把真实人工按键与 Maka 桌面操作自动化模块（Computer Use Agent，CUA）合成的事件准确区分开。
- **Windows**：`WindowsEscapes` 封装底层 CUA Esc 钩子，并在每次按下 `Esc` 后自动重新挂起新的监听线程（因为底层 CUA 单次钩子触发一次 `Esc` 即停且无法在回调中 join 自身线程），从而支持在长通话中连续多次按 `Esc` 触发前台打断。

## 7. 防自激连续采屏

当用户在实时通话中开启“允许全双工时看屏幕”开关，`products/maka/desktop-shell/src/screen_capture.rs`（`macos.rs`、`windows.rs`）与 `desktop-shell/src/realtime/screen.rs` 会在排除 Baka 自身浮窗的前提下安全采帧，避免视觉自激反馈循环：

- **帧泵、编码节拍与静止过滤**：底层采屏按 500 ms 间隔（`screen_capture.rs` 中的 `INTERVAL`）采样，缩放到 `max_edge = 1280`，通过 `Changes` 帧差过滤器跳过无变化的静止画面，并在 `desktop-shell/src/realtime/screen.rs` 将实时 JPEG 编码节流到 1 秒（`Duration::from_secs(1)`）。
- **macOS（ScreenCaptureKit `SCStream` + `SCContentFilter`）**：`screen_capture/macos.rs` 通过 `window_list::shareable` 与 ScreenCaptureKit `SCStream`、`SCContentFilter` 采帧，自动排除不可共享面板（`capture={false}`）及本应用新建浮窗。
- **Windows（Windows Graphics Capture，WGC）**：`panels()` 仅在 Windows 编译（`realtime/screen.rs`），用于收集浮窗句柄传入 `exclude_windows`；`screen_capture/windows.rs` 在 WGC Direct3D11 回读前校验窗口已设置 `WDA_EXCLUDEFROMCAPTURE`（`capture={false}`），避开传统 `BitBlt` 拍到透明浮层的问题。
- **只读窗口几何查询**：`products/maka/desktop-shell/src/window_list.rs` 提供可见窗口矩形查询，用于悬浮胶囊的确定性避让布局。

## 8. 单窗融合玻璃浮层、按需获焦打字与 `voice_relay` 闭环

### 单窗融合半透明玻璃悬浮 Baka

桌面浮层将停靠胶囊顶栏与可展开内容面板合在**单个融合 NSH 面板窗口**（`capsuleWindowId = "baka-capsule"`）中，无需跨窗口同步位置与动画。该层由 `products/maka/workbench/app/floating/BakaCapsuleWindow.tsx`、`BakaFloatingPanel.tsx`、`FloatingOverlayController.ts` 与 `FloatingOutbox.tsx` 协同实现：

- **零打扰窗口属性**：`kind="panel"`、`frame="none"`、`level="aboveDock"`、`workspaces="all"`、`activate={false}`、`capture={false}`、`pointerEvents="box-none"`、`closeOnEscape={false}`。
- **同心圆角玻璃与亮暗自适应**：使用 `headerHeight = 56`、`glassRadius = 24`、`glassInset = 12` 与 `controlRadius = 12`（`glassRadius - glassInset`）。`BakaCapsule.tsx` 中的 `desktopGlass(active)` 自动适配亮暗双色主题，静息态保持通透可读，交互激活时加深背景遮罩以提升对比度，点击可直接命中内部控件。
- **确定性布局与用户拖拽绝对优先**：`solveOverlay` 自动选择活跃显示器、避让刘海等 cutout 区域，并施加 1,600 ms 移动冷却防止频繁抖动；展开 308 ms、收起 232 ms（尊重系统降低动态效果设置）。一旦用户手动拖动过胶囊，坐标将持久化到 `maka.baka.desktop.pin`，此后始终优先尊重用户固定位置。
- **全局单胶囊与五种实时状态**：当桌面浮层可见且存在活跃浮层请求（`shown() && request() !== null`）时，抑制主窗内重复胶囊，并将按住说话听写（`holdDictation.tsx`）集成到同一胶囊。通话中 `BakaCapsule.tsx` 的 `CallStatus` 清晰区分五态：`connecting`（连接中）、`listening`（5 柱实时声波电平）、`thinking`（思考中）、`speaking`（正在说话）与 `muted`（已静音）。

### 按需获焦快捷打字

在存在活跃浮层请求（`request() !== null`）且当前未处于听写状态时，平时偏好打字或在通话中途静音麦克风的用户可以直接在浮窗内回复，无需切回主窗口：

- 浮窗在常规展示下保持 `focusable={false}`，前台应用的键盘焦点与输入法组合态（IME）完全不受影响。
- 点击底部快捷输入框、按下快捷打字快捷键（固定键位 `mod+alt+shift+b`，macOS 显示为 `⌘⌥⇧B`），或在选择卡点击补充说明时，窗口瞬时切为 `focusable={true}` 并聚焦 `baka-capsule`。
- 按 `Enter` 发送或 `Esc` 取消后调用 `release()`，立即关闭可聚焦标志并归还前台键盘焦点，退回非激活透明浮窗。

### `voice_relay` 双槽草稿隔离与两层预览条

`voice_relay` 是浮窗专用的独立草稿槽，使在浮窗内向某个打开的对话（`DesktopTarget::Session`）口述或速记发送消息时，与主窗口当前选中的对话和手打草稿完全解耦：

- **双槽草稿隔离**：`products/maka/workbench/src/bindings.rs` 通过显式 `draft_slot` 参数隔离不同视图的草稿。主窗口固定使用 `"composer"`，浮窗 `RelayBar.tsx` 则绑定 `host.session(sessionId, 'voice_relay')`（底层由 `products/maka/client/src/journal.rs` 独立持久化）。浮窗提交走标准用户发送事务，保留真实用户身份，绝不覆盖主窗口草稿，也不会改变主窗口的选中对话。
- **两层预览条与受控自动发送**（`products/maka/workbench/app/floating/voiceRelay.ts`、`RelayBar.tsx`、`relayJournal.ts`）：
  - 同时展示原始速记（`raw`）与整理后草稿（`text`）。
  - 符合 `canAutoSend` 的完整、低风险只读指令进入 **1,500 ms** 倒计时后原子发送，发后提供 **2,000 ms** 撤销/停下窗口（`stopRelay`），口述补充则经 `steerSelection`（`delivery: "steer"`）追加引导。
  - 存在歧义、不完整或带副作用的指令将 `deadline` 设为 `null`，暂停自动发送并等待显式确认。

## 9. 「Baka 实时互动」设置页与主窗口 `VoiceCallCard`

### 设置页（`BakaRealtimeSettings.tsx`）

`products/maka/workbench/app/BakaRealtimeSettings.tsx` 与 `bakaRealtime.ts` 将相关开关收口在「Baka 实时互动」单分区中，本地配置持久化于 `maka.baka.realtime`：

- **模式切换**：`仅桌面浮窗`（快捷打字与按住听写）与 `全双工实时互动` 两段切换。
- **三家预设后端**：
  - `本机 MiniCPM-o 5.5`：默认地址 `http://127.0.0.1:19095`，实时探测在线、预热及 `omni` / `audio` 模式状态。
  - `OpenAI Realtime`：直接复用已配置的 OpenAI 凭证。
  - `Gemini Live`：直接复用已配置的 Gemini 凭证。
  - 每个后端展示来自 `host.realtimeCapabilities()` 的真实能力标签（语音、看屏幕、使用工具），并提供一键「试连并测麦」（执行真实 `RealtimeStart { test: true }` 握手与实时麦克风电平显示）。
- **屏幕权限与集中热键**：提供「允许全双工时看屏幕」显式开关（注明自动排除 Baka 浮窗）；设置页只读展示固定键位的「快捷打字」（`mod+alt+shift+b` / `⌘⌥⇧B`），并为「按住说话」与「开关连麦」提供带冲突检测的自定义快捷键录制。

### 主窗口 `VoiceCallCard`

`products/maka/workbench/app/VoiceCallCard.tsx` 直接渲染在 `plugins/agent/conversations/ui/Conversation.tsx` 的 Baka 对话流列宽内。空通话（`utterance_count == 0`）不生成通话卡；非空通话折叠为一张单层轻量卡片，展示语句条数并在通话结束后（`endedAt != null`）以等宽数字展示时长，点击展开时通过 `bakaOutbox({ sessionId, callId, after, limit: 32 })` 分页懒加载已定稿的 `CallUtterance`。

## 10. 核心模块索引

| 领域 | 关键代码路径 |
| :--- | :--- |
| **双工音频（AEC 与播音游标）** | `platform/audio-duplex/src/{lib,playout,macos,wasapi}.rs`、`platform/audio-duplex/src/voice.m` |
| **跨平台物理急停** | `platform/computer-use/src/desktop/physical_stop.rs` |
| **防自激采屏与窗口几何** | `products/maka/desktop-shell/src/screen_capture.rs`、`screen_capture/{macos,windows}.rs`、`window_list.rs` |
| **桌面实时设备运行时** | `products/maka/desktop-shell/src/realtime.rs`、`realtime/{playback,screen}.rs`、`products/maka/workbench/src/bindings/realtime.rs` |
| **Host 契约与持久事实** | `plugins/agent/api/src/contract.rs`、`contract/baka.rs`、`plugins/agent/facts/src/{duplex,durable}.rs`、`plugins/agent/state/migrations/0127_realtime_calls.sql` |
| **Host 实时编排与上下文投影** | `plugins/agent/native/src/owner/realtime.rs`、`realtime/{connection,context,driver,stream}.rs`、`owner/baka.rs`、`owner/baka/choices.rs`、`owner/send.rs` |
| **全双工协议适配器** | `plugins/agent/model/src/duplex/{mod,minicpm_omni_fc,openai_live,gemini_live}.rs` |
| **单窗融合浮层与 `voice_relay`** | `products/maka/workbench/app/floating/{BakaCapsuleWindow,BakaFloatingPanel,FloatingOutbox,RelayBar}.tsx`、`floating/{FloatingOverlayController,voiceRelay,relayJournal,watchFloating,windowBounds}.ts` |
| **胶囊五态、设置页与通话卡** | `products/maka/workbench/app/{BakaCapsule,BakaRealtimeSettings,VoiceCallCard}.tsx`、`app/bakaRealtime.ts`、`plugins/agent/conversations/ui/{Conversation,SessionSurface}.tsx` |
