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

# Agent 插件域

[English](README.md)

`plugins/agent/` 实现 Maka 的会话引擎、模型协议栈、多方协作 Room、工具编排以及外部 Agent CLI 接入。内部按严格的单向 crate 依赖分层，确保持久化事实、确定性状态机与底层系统句柄互不耦合：

| 层级 | Crates | 职责 |
| --- | --- | --- |
| 纯数据与契约 | [`facts/`](facts/src/lib.rs)、[`api/`](api/src/lib.rs)、[`ports/`](ports/src/lib.rs) | 持久化事实结构、对外 RPC/工具协议契约（`schemars`）与抽象执行接口 |
| 存储与状态折叠 | [`state/`](state/src/lib.rs) | `RootStore` 上的 SQLite 迁移、原子事实写入、历史快照、FTS/Recall 索引与同事务确定性状态投影 |
| 执行循环与沙箱单元 | [`engine/`](engine/src/lib.rs)、[`tools/`](tools/src/lib.rs)、[`tool-catalog/`](tool-catalog/src/lib.rs) | 基于义务前沿（Obligation Frontier）的调谐驱动、上下文压缩，以及 V8/Python Code Mode 执行单元 |
| 模型协议与 MCP | [`provider-protocol/`](provider-protocol/src/lib.rs)、[`model/`](model/src/lib.rs)、[`providers/`](providers/src/lib.rs)、[`mcp/`](mcp/src/lib.rs) | 纯 Rust 实现的 OpenAI Responses / Chat Completions / Anthropic Messages 协议栈、OAuth/API Key 提供商，以及基于 `rmcp` 的 stdio / Streamable HTTP 客户端 |
| 扩展能力模块 | [`assistant/`](assistant/src/lib.rs)、[`goal/`](goal/src/lib.rs)、[`scheduler/`](scheduler/engine/src/lib.rs)、[`session-title/`](session-title/src/lib.rs)、[`session-import/`](session-import/src/lib.rs)、[`insights/`](insights/src/lib.rs)、[`acp-executor/`](acp-executor/native/src/lib.rs) | 系统提示词与 Recall 检索、持久 Goal 循环、定时任务、自动标题、会话导入、统计分析与独立 ACP 执行器 |
| 原生运行时宿主 | [`authority/`](authority/src/lib.rs)、[`native/`](native/src/lib.rs) | 活跃实例租约、工作区权限求交、RPC 服务路由、`Session*` 工具实现以及内置外部 CLI 驱动 |

## 会话、Room 与协同工具

前端工作台直接消费 [`maka-agent-api`](api/src/contract.rs) 的细粒度 RPC（`observe`、`history`、`watch`、`create`、`send`、`fork` 等）；面向模型的协同能力则收敛为 `Read` 加 7 个与人类操作对称的 `Session*` 工具：

- **`Read("maka://session/<id>")`** — 直接把任意可读会话或 Room 渲染为精炼的 Markdown 对话摘要（跨页翻阅自动锚定同一 `through` 水位线），工具大输出按需通过 `maka://session/<id>/tool-results/<event-id>` 无损调阅。
- **`SessionList` / `SessionRead`** — 检索会话，或单次读取会话元数据、当前/最近一次 `RunId` 状态、阻塞原因、待处理审批、排队消息与分页历史。
- **`SessionCreate`** — 创建 Agent 会话或共享 Room（`kind: "room"`），支持 `forkFrom` 分支、托管 Git `worktree` 隔离或通过 `role` 直接套用 Agent Role。
- **`SessionSend`** — 向 Room 发言（原子提交 `@mentions` 与 `replyTo`）或向 Agent 会话发消息/插话引导（Steer）。Agent 派发给子会话的消息默认开启 `onComplete: "notify_caller"`，完工后自动携带 `<worker_result>` 结论摘要唤醒调用方。对于可独立回答的单条聊天请求，Baka 可向受管的委派 Worker 排队派发任务并指定 `onComplete: "deliver_to_user"`。Host 将符合条件的最终原文及 Worker 和 Run 来源一次性投递到原对话，无需唤醒 Baka。需复核的任务、不完整的结果和审批请求仍走原通知流程。
  - 直达仅适用于单一请求产生的成功纯文本终稿，最多 64 KiB。带交付物、混合请求、输出不完整或缺少终稿时，保留原有复核流程。远端 Host 明确不支持直达时也会回到复核。用户接管任务后，原派发的直达授权失效。
  - 用户下次在应用内发言时，`<delivered_worker_answers>` 会列出已展示的结果。将 `read` 传给 `SessionRead` 可读取原文，长文可用 `next` 继续翻页。追查执行过程时，按 `trace.tool` 和 `trace.input` 调用工具。本机用 `SessionRead` 定位原始记录，跨 Host 用带 Root 和历史位置的 `Read` 地址。
- **`SessionRespond` / `SessionStop` / `SessionManage`** — 回复子会话提问与权限请求、终止运行、编辑待发队列、续跑已结束的原生模型轮次，以及改名/归档/恢复/删除会话。

### 断线后重试提交消息

用 `agent.submitMessage` 把消息排入队列，不会改变当前轮次的执行。`queued` 表示 Host 已受理，不代表消息已送达或 Agent 已回复。省略 `idempotencyKey` 或传 `null` 时，每次调用都独立提交。

断线后，在同一会话重试时使用原键。如果原消息还在排队或已经送达，Host 返回 `duplicate` 和原消息 ID，不会重复入队。如果原消息在送达前被取消，用原键重试会重新入队，拿到新的消息 ID。`agent.lookupSubmission` 必须传键，只返回排队中或已送达的消息 ID；没有则返回 `null`。

要撤回排队的消息，用 `sessionId` 和 `messageId` 调用 `agent.withdrawSubmission`。返回 `cancelled` 表示消息在送达前已取消，返回 `delivered` 表示已经送达、无法撤回。会话内找不到该消息 ID 会报错，不算取消成功。

这些方法是公开的 Agent service 接口，不是 ACP 专属权限。幂等键在目标会话内共享，不是密钥，也不能证明调用方身份。Host 独立检查方法 grant 和目标会话的控制、执行权限。自定义 Host 如果显式列举允许的方法，需要按需授权。

## 记忆记录（Memory）

Baka 独享的记忆接口（[`api/src/contract/memory.rs`](api/src/contract/memory.rs) 中的 `memories`、`memory`、`changeMemory`、`manageMemory` 与 `loadedMemories`）管理持久化在 `baka_memories` 表、刷新元数据表（`baka_memory_meta`）及派生 CJK+identifier FTS5 索引（`baka_memory_terms`）中的个人记忆。普通对话、Baka 派出的 worker 子会话、Room 与非 DM 群聊均与 Baka 记忆硬隔离。Baka 对话（同时覆盖内置模型与外部执行器）在热聊期间复用冻结的热层快照（最多 20 条/1,000 tokens 置顶 + 最多 40 条/1,500 tokens 非置顶且临时条目 ≤ 15）以保护 Prompt Cache，仅在显式变更、过期、压缩、切换或空闲 60 分钟且数据变化时刷新；冷层记忆按需通过 `ManageMemory(list)` 或 `Recall` 检索。模型侧读取需开启偏好设置中的 `memory.enabled` 与 `memory.agentReadEnabled`（关闭模型读取不影响用户管理）。

自动压缩和模型标记的 Run 共用后台提取队列。

## 主动发现

启用 Baka 和定时任务后，Baka 可以提议发现计划。新计划默认只读，用户批准工作区、模型和所选工具。Host 按绑定的服务或内置工具的用途确定类别，新建调查会话只获得当前工具上限内已批准的具体工具。一次性复查沿用这份清单，扩大范围需要用户批准。

一次调查从启动到执行清理和报告交接期间占用同一个执行位。worker 调用 `DiscoveryComplete` 静默结算或将发现交给 Baka，由 Baka 决定是否通知用户。计划、回执和共享调查记忆复用调度器存储，恢复时沿用原 Run 和回执。用户可以通过引用将反馈关联到原调查记录。

发现计划也可以使用调度器的有状态 Script 计划作为事件触发器。每次检查沿用计划持久化的游标、去重键、退避与重启恢复，使用已批准的发现工具授权运行，并把触发摘要和数据传入调查输入。只读计划的检查保持只读，新建的脚本计划仍需等待用户批准。

参见[产品指南](../../products/maka/README.zh-CN.md#主动发现)、[调度契约](api/src/contract/scheduler.rs)和 [Host 测试](native/src/owner/driver/tests/model_recovery/discovery.rs)。

## Agent 角色（Agent Roles）

文件驱动的统一 Agent 角色定义在 [`api/src/role.rs`](api/src/role.rs)（提供 `roles`、`watchRoles`、`role`、`saveRole`、`deleteRole` 接口，Baka 通过精简的 `AgentRole` 工具管理，普通会话直接读写 Markdown 文件）。角色以带 YAML frontmatter 的 Markdown 文件存放，按项目优先于个人的 4 级顺序发现：`<workspace>/.maka/agents/<slug>.md`、`<workspace>/.agents/agents/<slug>.md`、`~/.maka/agents/<slug>.md`、`~/.agents/agents/<slug>.md`。角色可声明原生模型或外部执行器（缺省继承当前/父会话或全局默认）、单调受限于调用方上限的权限（`inherit` / `read_only` / `workspace_write`）、工作区模式（`same` / `worktree`）、关联 `skills` 以及指令正文；在单聊、Room 或委派子会话创建时冻结为不可变的 `AppliedRole` 快照，并在 fork 与 checkpoint handoff 中完整保留。

## MCP 服务接入

`maka-agent-mcp` 基于 `rmcp` 连接本地 stdio 与远端 Streamable HTTP MCP 服务，发现的工具统一接入直接调用、`tool_search` 以及 JS/Python Code Mode，并复用同一套审批与操作回执链路。可在 **Settings → MCP servers**（或项目目录及主目录下的 `.maka/mcp.json` / `.agents/mcp.json`）管理配置；ACP 客户端也可在加载会话时挂载当前会话生命周期内的临时 MCP 服务。

已配置的 MCP 服务属于受信任扩展：stdio 进程以当前系统用户身份运行在会话文件沙箱之外，仅注入精简基础环境变量与显式配置的密钥。

## 内置外部 CLI 执行器

在 `agent.external.runtimes` 中启用 `claude`、`codex` 或 `antigravity` 后，会话可直接在项目工作区内驱动本机已安装的原厂 CLI（Claude Code 走交互式 PTY、Codex 走托管 `app-server`、Antigravity 走 ACP），同时完整接入 Maka 的持久化历史、Host MCP 工具桥、可编辑消息队列与运行中插话（Steer）：

- **保留原厂系统提示词与缓存前缀** — 外部 CLI 始终保留各自原厂系统提示词；Maka 将 `<maka_system_instructions>` 作为独立普通消息在摘要变化时同步一次，后台唤醒轮次自动继承既有指令摘要，绝不来回抖动破坏前缀缓存。
- **严格结算边界** — 子进程由 `TaskOwner` 托管；单纯的进程退出、静默或 EOF 不会当作执行成功，未确认结果的异常中断也绝不触发盲目重放。
