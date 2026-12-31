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

[简体中文](README.zh-CN.md)

`maka-eval` runs containerized [Harbor](https://github.com/laude-institute/harbor) benchmark trials inside Docker with native Maka Host and built-in Harbor agents such as Pi.

## Subcommands

- **`maka-eval run`** ([`src/harbor.rs`](src/harbor.rs)) — For Maka subjects, writes the embedded [`MakaHostAgent`](harbor/maka_host_agent.py) adapter and Harbor job config into `--out`, bind-mounts a Linux binary bundle (`maka`, `maka-python-worker`, `maka-eval`) read-only at `/opt/maka-agent`, invokes `harbor run` (forwarding optional `--thinking-level`, `--max-steps` defaulting to unlimited, `--timeout-ms` defaulting to `task.toml` `[agent].timeout_sec` with separate teardown grace, and `--verifier-env KEY[=${HOST_VAR}]` accepting host env references only so secrets are never written to Harbor artifacts), raises `MakaInfraError` on non-zero `guest-run` exit or container exec/upload failures to block verifier grading, populates `AgentContext` during `run()` from the single-source Rust settlement in `guest-result.json`, writes `run-summary.json` (`metering`: `complete` or `lower_bound` on evidenced trials, plus paths to `guest-result.json`, `transcript.json`, and Harbor's `result.json`), and validates trial evidence completeness.
- **`maka-eval batch`** ([`src/batch.rs`](src/batch.rs)) — Runs a `(task × repeat × subject)` matrix concurrently (`--concurrency`) from `--task` / `--tasks-dir` using either single-subject CLI flags or a mixed `--subjects-file` JSON array, plus `--repeats` and `--verifier-env`. Each cell runs through `run_trial` (honoring task-native `task.toml` timeouts and writing logs under `cells/<task>/<subject>/r<repeat>/`), atomically commits `plan.json` and per-cell `cell.json`, supports `--resume` (pending cells only) and `--retry-infra` (pending + `infra_failed` cells, never resampling `scored` cells), and exports `summary.json` and (for 2+ subjects) `paired.csv`. Scored cells record `toolScope` and available `cellTools` in `cell.json`. The subject summary reports `toolScope`, including `mixed` across bundle versions, and includes `providerToolCalls` and `cellToolCalls` where every scored trial supports the count. Exits non-zero if any cell is `infra_failed` or `pending` while still persisting complete reports.
- **`maka-eval guest-run`** ([`src/guest.rs`](src/guest.rs)) — Executed inside the trial container. Initializes a fresh State Root (`maka host init --settings-stdin`), starts `maka host serve --root`, drives the task directly over `HostClient` / `maka-app-client`, waits for terminal `agent.execution` state, writes model and provider-facing tool totals to `hostUsage` in `guest-result.json`, with complete `byModel` and `byTool` breakdowns at the same accounting fence. Nested Cell calls appear in `cellTools`. `modelCalls` records settled model calls from the root and delegated sessions at the same accounting fence, including settled retries and aborted attempts. Each record includes the outcome, timing, reported token counters, and origin. Unsettled calls remain in `hostUsage.summary.pending`. `transcript.json` contains the root session history. `maka-eval run` carries `usage`, `cellTools`, and `modelCalls` into `run-summary.json`.

## Discovery evaluation

- **`maka-eval discovery`** ([`src/discovery.rs`](src/discovery.rs)) — Runs the embedded [`seeded-inbox`](fixtures/discovery/scenario.json) scenario against a fresh isolated local Host (temporary HOME and State Root), driving the real proactive-discovery scheduler and Baka outbox over multiple rounds. It is measurement-only: it does not change discovery prompts, scheduling, limits, or other product behavior. The report contains `told`, `misses` (findings never told at or after their `fromRound`), `repeats` (findings told again with no material change), `latencyMs` (`perRound` and `totalMs`, from trigger to settled schedule and idle Baka), `cost` (settled model totals from the Host usage ledger), and per-round `notified`/`usage` details. `--api-key-env` names a host environment variable; never pass secrets on the command line. Fixture date placeholders (`{{date:+N}}`) are rendered relative to the evaluation run time.

```sh
maka-eval discovery --out /tmp/discovery-report \
  --provider deepseek --model deepseek-chat --api-key-env DEEPSEEK_API_KEY
```

## Harbor subjects

Declare Harbor subjects in the JSON array passed to `batch --subjects-file`. Use `batch --task TASK --subjects-file SUBJECTS.json` to debug one task. Maka subjects use `"kind": "maka"` or omit `kind`, and share the same concurrency pool.

```json
[{"id":"pi","kind":"harbor","agent":"pi","provider":"deepseek","modelId":"deepseek-flash","apiKeyEnv":"DEEPSEEK_API_KEY","thinkingLevel":"low","version":"0.85.1","maxTurns":12}]
```

Optional fields include `baseUrl`, `modelApiFormat`, `timeoutMs`, and `setupTimeoutMs`. An explicit setup timeout uses a multiplier of 1.0. `baseUrl` accepts HTTP(S) endpoints without userinfo, queries, fragments, or whitespace. `apiKeyEnv` names a host environment variable. Agent `env` and verifier env accept host references (`KEY` or `KEY=${HOST_VAR}`).

Use `mounts: [{"source": "/host/cache", "target": "/opt/pi"}]` for read-only mounts. Targets must be unique, normalized absolute container paths. The root path and the `/logs` tree are reserved.

## Dynamic effort

With dynamic effort, a Decision Model picks the thinking level of each turn, and Maka raises it again after a failure or several steps. To compare it with a fixed level, give two otherwise identical Maka subjects this `decisionModel`, one of them with `dynamicEffort` set to `false`:

```json
{"protocol":"openai_decisions","url":"https://api.openai.com/v1/decisions","model":"gpt-6-luna","apiKeyEnv":"OPENAI_API_KEY","dynamicEffort":true}
```

`run`, `batch`, and `discovery` accept the same object as `--decision-model JSON`. `protocol` is `openai_decisions`, `gemini_decisions`, or `jev`. Tool and skill suggestions and computer risk checks stay off in both cases. In `discovery`, Baka also uses the Decision Model to check its promises before it sleeps, so set one for both runs.

Dynamic effort needs the official OpenAI or Anthropic endpoint (no custom `baseUrl`), a model with at least two thinking levels besides `off`, and `thinkingLevel` not set to `off`. Without them, or when the Decision Model fails or takes over 1.5 seconds, that turn keeps the fixed level and reports no error. Bundles built before this setting ignore it. Reports don't show the effort of each step, and their token and cost totals leave out Decision Model calls.

## Reports

Cells and single runs record Harbor's phase durations when available, including `agentExecutionMs`. `summary.json` averages setup, execution, and verifier times across scored trials with those timings, aggregates known reasoning tokens and tool outcomes, and `paired.csv` appends the two subjects' phase durations.

Third-party token usage is priced against Maka's built-in catalog so normalized costs can be compared with Maka. The agent's original dollar figure is retained as `reportedCostUsd` when available. The batch total is present only when every scored trial reported a cost. Harbor cells record `trajectoryPath` when the agent produced a trajectory.

Harbor reports count provider-facing tools from the trajectory and its embedded subagents. An empty or missing trajectory leaves `toolScope` and `providerToolCalls` null. Maka single runs report the scope in `guest.toolScope`.

## Trial settlement

When the Host fails during startup or a session, check `maka/host.stderr.log` in the Harbor agent logs for the captured stderr tail. Early startup errors can appear in `maka/host-serve.stderr.log`.

For built-in Harbor agents, setup, API, and verifier failures and crashes with neither recorded steps nor model usage are `infra_failed` even when Harbor emits a reward. A recognized stop after execution starts can be scored with a valid reward. A completed agent such as Aider can score without a trajectory or token usage. Its trial has lower-bound metering and no complete cost.

`GuestRunResult` distinguishes harness/container/metering failures (`infraFailed`) from model/policy stops (`subjectStopped`) and clean finishes (`completed`). `infraFailed` still preserves any collected raw evidence while preventing Harbor verifier grading (`override_error_policy` for `MakaInfraError` and outer `AgentTimeoutError`). Unless `infraFailed` or `AgentTimeoutError` occurs, Harbor proceeds to Verifier grading (`ctrf.json` / `reward`). `completed` trials keep the Host and State Root alive through Verifier execution so background processes started by the agent remain testable until container teardown.
