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

# maka-eval

[English](README.md)

`maka-eval` 在 Docker 容器内对原生 Maka Host 和 Pi 等内置 Harbor agent 跑 [Harbor](https://github.com/laude-institute/harbor) 基准评测。

## 子命令

- **`maka-eval run`**（[`src/harbor.rs`](src/harbor.rs)）— 对 Maka subject，将内嵌的 [`MakaHostAgent`](harbor/maka_host_agent.py) 适配器与任务配置写入 `--out`，把 Linux 原生二进制包（`maka`、`maka-python-worker`、`maka-eval`）只读挂载到容器 `/opt/maka-agent` 后拉起 `harbor run`（支持 `--thinking-level`、默认不限步的 `--max-steps`、默认跟随 `task.toml` `[agent].timeout_sec` 并额外预留收尾宽限的 `--timeout-ms`，以及只接收宿主环境变量引用 `KEY` 或 `KEY=${HOST_VAR}`、拒收字面值并透传给 Harbor `--verifier-env` 以防落盘泄露的 `--verifier-env`），在 `guest-run` 非零退出或容器 exec/upload 失败时抛出 `MakaInfraError` 阻止进入 Verifier 判分，在 `run()` 中与 `run-summary.json` 共同消费 `guest-result.json` 里的单源 Rust 结算结果并回填 Harbor `AgentContext`，最后校验评测证据完整性。
- **`maka-eval batch`**（[`src/batch.rs`](src/batch.rs)）— 按 `--concurrency` 并发调度 `(task × repeat × subject)` 矩阵，通过 `--task` / `--tasks-dir` 以及单配置 CLI 参数或 `--subjects-file` JSON 数组声明被测对象，两类 subject 可以混跑。每格复用 `run_trial` 遵循题目原生预算并将日志与产物保存在 `cells/<task>/<subject>/r<repeat>/`，原子写入 `plan.json` 与每格 `cell.json`；支持 `--resume`（仅补未完成格）与 `--retry-infra`（仅补跑 `pending` 与 `infra_failed` 格，绝不重抽已 `scored` 格），最终原子输出 `summary.json` 及多 subject 时的 `paired.csv`。已评分的 `cell.json` 记录 `toolScope` 和可用的 `cellTools`。subject 汇总记录 `toolScope`，跨版本口径不一致时标为 `mixed`，并在所有已评分 trial 均支持对应计数时报告 `providerToolCalls` 和 `cellToolCalls`。存在 `infra_failed` 或 `pending` 时仍写出完整报告但返回非零退出码。
- **`maka-eval guest-run`**（[`src/guest.rs`](src/guest.rs)）— 在评测容器内部执行：通过 `maka host init --settings-stdin` 初始化独立 State Root，拉起 `maka host serve --root`，直接经由 `HostClient` / `maka-app-client` 驱动会话跑完任务，等待执行进入终态后，把模型与模型侧工具的汇总写入 `guest-result.json` 的 `hostUsage`，在同一记账水位保留完整的 `byModel` 和 `byTool` 分组。Cell 内层调用写入 `cellTools`。同一记账水位线下，`modelCalls` 记录主会话和委派会话已结算模型调用的结果、耗时、已报告 Token 及来源，涵盖已结算的重试和中止调用。未结算的调用仍计入 `hostUsage.summary.pending`。`transcript.json` 包含主会话历史。`maka-eval run` 将 `usage`、`cellTools` 和 `modelCalls` 一并带入 `run-summary.json`。

## 主动发现评估

- **`maka-eval discovery`**（[`src/discovery.rs`](src/discovery.rs)）— 在全新的隔离本地 Host（临时 HOME 与 State Root）上运行内嵌的 [`seeded-inbox`](fixtures/discovery/scenario.json) 场景，通过真实 proactive-discovery 调度器与 Baka outbox 推进多轮。该工具只做测量，不修改发现提示词、调度、限制或其他产品行为。报告包含 `told`、`misses`（在 `fromRound` 及之后从未被告知的发现）、`repeats`（没有实质变化却再次通知）、`latencyMs`（`perRound` 与 `totalMs`，从触发到调度结算且 Baka 空闲）、`cost`（来自 Host 用量账本的已结算模型汇总），以及每轮 `notified`/`usage` 明细。`--api-key-env` 接收宿主环境变量名，不要把密钥直接写在命令行。场景文件中的日期占位符（`{{date:+N}}`）会按评测运行时间渲染。

```sh
maka-eval discovery --out /tmp/discovery-report \
  --provider deepseek --model deepseek-chat --api-key-env DEEPSEEK_API_KEY
```

## Harbor subject

Harbor subject 用 `batch --subjects-file` 的 JSON 数组配置。单题调试用 `batch --task TASK --subjects-file SUBJECTS.json`。Maka subject 可以写 `"kind": "maka"` 或省略 `kind`，两类 subject 共用并发池。

```json
[{"id":"pi","kind":"harbor","agent":"pi","provider":"deepseek","modelId":"deepseek-flash","apiKeyEnv":"DEEPSEEK_API_KEY","thinkingLevel":"low","version":"0.85.1","maxTurns":12}]
```

可选字段还有 `baseUrl`、`modelApiFormat`、`timeoutMs` 和 `setupTimeoutMs`。显式安装超时的倍率为 1.0。`baseUrl` 接受不含用户信息、查询参数、片段或空白的 HTTP(S) 地址。`apiKeyEnv` 填宿主环境变量名。Agent 的 `env` 和 verifier env 接受宿主引用 `KEY` 或 `KEY=${HOST_VAR}`。

通过 `mounts: [{"source": "/host/cache", "target": "/opt/pi"}]` 声明只读挂载。容器目标必须是规范的绝对路径，不能重复，也不能是 `/`、`/logs` 或其子路径。

## 动态推理强度

开启动态推理强度后，决策模型为每个回合选择思考等级，出现失败或执行多步后 Maka 会再次调高。要与固定等级对比，给两个其余配置相同的 Maka subject 设置下面的 `decisionModel`，其中一个把 `dynamicEffort` 设为 `false`：

```json
{"protocol":"openai_decisions","url":"https://api.openai.com/v1/decisions","model":"gpt-6-luna","apiKeyEnv":"OPENAI_API_KEY","dynamicEffort":true}
```

`run`、`batch` 和 `discovery` 可用 `--decision-model JSON` 传入同样的对象。`protocol` 取 `openai_decisions`、`gemini_decisions` 或 `jev`。两种情况下，工具与 Skill 推荐以及电脑操作风险检查都保持关闭。在 `discovery` 中，Baka 休眠前还会用决策模型检查自己的承诺，因此两次运行都要设置。

动态推理强度要求使用 OpenAI 或 Anthropic 官方端点（不设自定义 `baseUrl`），模型除 `off` 外至少有两个思考等级，且 `thinkingLevel` 不为 `off`。不满足时，或决策模型调用失败、超过 1.5 秒时，该回合保持固定等级，也不会报错。早于此设置构建的二进制包会忽略它。报表不显示每一步的推理强度，Token 与成本合计也不含决策模型调用。

## 报表

单次运行和每格记录都保存 Harbor 提供的分段耗时，例如 `agentExecutionMs`。`summary.json` 对有耗时记录的已判分格求 setup、execution 和 verifier 平均耗时，并汇总已知的 reasoning token 和工具结果。`paired.csv` 在原列后追加双方分段耗时。

第三方 token 用量按 Maka 的内置价目表计费，可以直接与 Maka 成本对比。Agent 自报的金额保留在 `reportedCostUsd`。所有已判分格都有自报成本时，批次报表才会给出自报成本合计。Harbor agent 产出轨迹时，对应的 cell 会记录 `trajectoryPath`。

Harbor 的模型侧工具计数来自主轨迹和内嵌的子 agent 轨迹。轨迹为空或缺失时，`toolScope` 和 `providerToolCalls` 为 null。Maka 单次运行在 `guest.toolScope` 记录工具统计口径。

## 结果分类与生命周期

Host 启动或会话异常时，可在 Harbor Agent 日志的 `maka/host.stderr.log` 查看 stderr 尾部。启动早期的错误可能出现在 `maka/host-serve.stderr.log`。

内置 Harbor agent 的安装、API、verifier 失败，以及无步数且无模型用量记录的崩溃会记为 `infra_failed`，即使 Harbor 给出了 reward。执行开始后发生的已知终止可以按有效 reward 判分。Aider 等 agent 正常完成后即使没有轨迹或 token 用量也可以判分，计量只给下界，完整成本为空。

`GuestRunResult` 区分基础设施与计量故障（`infraFailed`）、被测 Agent 策略/能力终止（`subjectStopped`）与正常完结（`completed`）。`infraFailed` 会保留已采到的原始证据，并通过 `override_error_policy` 同时阻止 `MakaInfraError` 与外层 `AgentTimeoutError` 进入 Verifier 判分；其余状态继续执行 Verifier 判分，其中 `completed` 在判分阶段保持 Host 与后台服务存活，直到容器销毁时一并回收。
