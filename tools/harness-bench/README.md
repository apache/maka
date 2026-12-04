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

# Harness benchmark

Run coding agents against the same deterministic, loopback mock model and check the resulting workspace, session telemetry and, on the Shared MCP track, tool audit. Use Node.js 26 and a Unix environment with `ps` available.

## Build and run

```sh
cargo build --release -p maka-mock-ai --bin maka-mock-ai
node tools/harness-bench/run.mjs preflight
node tools/harness-bench/run.mjs preflight --harnesses ref-agent,codex-http --json
node tools/harness-bench/run.mjs run --scenario smoke-edit --harnesses ref-agent --lanes 4 --runs 2
node tools/harness-bench/run.mjs calibrate --lanes 16
node tools/harness-bench/run.mjs stress --suite deep-grind --harnesses ref-agent --turns 300 --output-bytes 65536
node tools/harness-bench/run.mjs stress --suite cliff-ramp --harnesses pi-durable-shared,opencode-serve-api
node tools/harness-bench/run.mjs matrix --harnesses ref-agent,codex-http --scenarios mcp-smoke-edit
node --test tools/harness-bench/bench.test.mjs tools/harness-bench/maka-ipc.test.mjs tools/harness-bench/shared-servers.test.mjs
```

The runner searches `target/release` and then `target/debug` for `maka-mock-ai`. Build with `--release` for performance comparisons. Use `--mock-bin /path/to/maka-mock-ai` for a binary under a custom Cargo target directory or to pin the exact build. Preflight reports binary paths, versions, tracks and install hints. `run`, `matrix` and `stress` fail fast before starting `maka-mock-ai` if any requested harness is unavailable; pass `--allow-unavailable` to record missing harnesses as failures instead. Version probes use temporary config and working directories and run once per executable per command. For SDKs, the version is read from the resolved package. Older mock binaries do not expose `--version`; their manifest records `mockVersion: null`.

`run` accepts a built-in scenario name or a JSON path. Each repeat runs the candidates in a rotated order with `--lanes` clients in parallel per candidate. Both `--lanes` and `--runs` default to one. Use the same scenario, lane count and profile when comparing candidates. `--latency-profile` accepts `instant` (default), `frontier` and `degraded`. `--provider-dialect` forwards the selected mock dialect, such as `standard-openai`, `deepseek-chat`, `kimi-chat`, `anthropic-messages` or `openai-responses`.

`--timeout-ms` sets a deadline per cold process segment (including a fresh budget on resume), per shared driver process, or once for all concurrent Codex app-server requests after daemon startup. A deadline stops the batch. For shared execution, the batch reports `batch_deadline_exceeded`; pending lanes are cancelled, not independent timeouts. A finished lane keeps its own result. It defaults to `120000`, with `chaos-storm` using `90000`. For driver-managed daemons the deadline covers server setup, all lanes and shutdown. `--sigkill-after-ms` kills the first client process group after the given delay. Add `--resume-after-kill` to launch a second client against the same workspace, isolated config and mock session. The reference agent checkpoints completed tool batches and compaction state in this mode. Other adapters relaunch their configured CLI with its existing state and may fail to recover. A kill during a tool write can leave incomplete work. A kill during a stream can produce an `abandoned_stream` watchdog violation and a nonzero exit even when the restarted client finishes the task. Lane-local SIGKILL requires a dedicated client process or driver per lane.

`calibrate` uses `ref-agent` with `instant`, one batch and 16 lanes by default. Compare median mock union time, median outside-mock time, verified lanes per second and the before/after `/admin/metrics` snapshots across lane counts. Union time measures the overlap-adjusted mock service intervals during a session. Outside-mock time is the measured lane wall minus mock union time. The raw registration-to-finalization span is saved separately as `mockSessionWallMs`, not compared to the lane wall. Daemons contribute to the concurrent batch RSS. The calibration measures the local benchmark workload at the chosen lane count.

`matrix` runs all six built-ins by default. Use `--scenarios a,b` to select scenarios. It writes `matrix-report.md` with links to each exercised scenario. Unsupported tracks, and adapters that cannot send a later message in the same session, show `N/A`. An adapter that supports the track but fails to launch or verify is a failed result.

## Built-in scenarios

| Scenario | Track | Workload |
| --- | --- | --- |
| `smoke-edit` | Native | Read and edit a source file, then verify the change with a parallel read and grep. |
| `concurrency-fanout` | Native | Create an artifact and verify successive state transitions, with a parallel read and shell check. Increase `--lanes` to exercise fanout. |
| `long-compaction` | Native | Generate 128 KiB of tool output, hit a context limit and adopt a checkpoint before completing the edit. |
| `chaos-recovery` | Native | Recover from HTTP 429, HTTP 503 and a mid-stream disconnect, and report errors for malformed and unknown calls. |
| `mcp-smoke-edit` | Shared MCP | Perform the smoke edit over the benchmark stdio MCP tools and reconcile their audit with the workspace and mock receipts. |
| `multi-message` | Native | Send three user messages in one session: read a file, then edit and verify it, then record the change. |

A `finalAnswer` with `thenUserMessage` ends one user message. The client then sends that text as the next user message in the same session, and the scenario continues with the next step. The mock advances only when the request still carries the session's earlier tool results or response chain, so a client that starts a new conversation does not pass. Every message needs a tool step, each final answer needs markers that no other final answer contains, and such a scenario cannot trigger compaction. Only `ref-agent` and the Maka adapters send later messages; `run` and `stress` reject other adapters and `--sigkill-after-ms` for these scenarios.

## Stress suites

Generated scenarios are deterministic. The exact input is written as `<suite>/scenario.json`. Use `--suite all` to run all five suites. `--lanes`, `--turns` and `--output-bytes` override suite defaults where applicable. Stress accepts `--latency-profile instant|frontier` and uses `instant` by default.

| Suite | Default | Workload and controls |
| --- | --- | --- |
| `deep-grind` | 1000 turns, 4 lanes, 240 s | Read, write, edit and verify a file, then emit 512 KiB of real shell output every fifth round. The 200 large outputs total 100 MiB per lane (400 MiB across 4 concurrent lanes). `--messages N` splits the turns evenly across N user messages in one session. |
| `burst-flood` | 20 turns, 32 lanes, 240 s | 64 independent calls per turn for 1,280 calls and 80 MiB of stdout per lane (40,960 calls / 2.5 GiB across 32 lanes). Each round mixes reads, writes, fast shell probes, and four 1 MiB UTF-8 shell outputs without artificial sleep floors. |
| `cliff-ramp` | 24 turns per lane (128 KiB every 6th turn), 120 s, 16 GiB RSS cap | Run each harness at `--steps 4,8,16,32,64,128,256,512,1024,2048,4096`. Each harness advances independently after a fully verified stage. Its first failed stage and highest passing stage are in `leaderboard.md` and `leaderboard.json`. A failed stage yields a nonzero exit after the leaderboard is written. |
| `chaos-storm` | 48 turns, 128 lanes, 240 s | Six waves per lane (every 8 turns). Each emits a 429, a 503 and a disconnect after the first complete tool call, interleaved with 512 KiB outputs, invalid arguments, and undeclared tools. Native wire poisoning is enabled. HTTP clients receive `Retry-After-Ms: 80` through a loopback proxy; WebSocket clients receive protocol-native 429. |
| `firehose` | 80 turns, 128 lanes, 240 s | Write ~6 KiB multibyte UTF-8 payloads per turn from streamed tool arguments (`--chunk-chars 4` by default, ~12M streaming frames across 128 lanes) and reassemble a multibyte final answer. Always uses instant pacing. |

Use a freshly built mock with `--chunk-chars` and `--wire-poison` support. Wire poisoning applies the mock's native SSE or WebSocket framing perturbations. An instant profile still includes codec, transport and scheduling time. Chaos-storm checks every scheduled injection and successful retry, and reports these separately from the two tool-error recoveries. Older mock versions are verified against attempt and receipt evidence instead of the dedicated counters. Deep-grind reports mock-confirmed large-output rounds over planned tool rounds (e.g. 20/100), plus wire/effective bytes of the last main request. A round need not retain its full output in model history.

## Adapters

| Adapter | Model protocol | Tracks | Process model | Session persistence |
| --- | --- | --- | --- | --- |
| `ref-agent` | Chat Completions | Native, Shared MCP | Cold Node process per lane | None; file checkpoint with resume injection |
| `maka-direct` (`maka-host-direct` alias) | Chat Completions | Native, Shared MCP | Shared Host via local IPC for Native, ACP for Shared MCP or on Windows | Host store |
| `maka-codemode` (`maka-host-codemode` alias, JS/V8) | Chat Completions | Native | Shared Host via local IPC, ACP on Windows | Host store |
| `maka-codemode-python` (`maka-host-codemode-python` alias, Python/Monty) | Chat Completions | Native | Shared Host via local IPC, ACP on Windows | Host store |
| `maka-acp-direct`, `maka-acp-codemode`, `maka-acp-codemode-python` | Chat Completions | Native, Shared MCP (direct only) | Shared Host + ACP | Host store |
| `claude` | Anthropic Messages | Native, Shared MCP | Cold CLI | Disabled |
| `codex-ws` | Responses WebSocket | Native, Shared MCP | Cold `codex exec` | Session files |
| `codex-http` | Responses HTTP | Native, Shared MCP | Cold `codex exec` | Session files |
| `codex-app-server-ws`, `codex-app-server-http` | Responses WS / HTTP | Native | Shared stdio app-server, one ephemeral thread per lane | None |
| `codex-app-server-codemode-ws`, `codex-app-server-codemode-http` | Responses WS / HTTP | Native | Shared app-server, nested native tools in one JS exec per batch | None |
| `opencode-cold` | Chat Completions | Native, Shared MCP | Cold standalone CLI | Session store |
| `opencode-attach` | Chat Completions | Native, Shared MCP | Native: shared daemon; MCP: cold client + daemon per lane | Session store |
| `opencode-serve` | Chat Completions | Native | Shared daemon | Session store |
| `opencode-serve-api` | Chat Completions | Native | Shared HTTP/SSE server | Host store |
| `pi` | Chat Completions | Native | Cold CLI | Disabled |
| `pi-durable` (`pi-durable-shared` alias) | Chat Completions | Native | Shared Node SDK | SQLite |
| `dim` | Chat Completions | Native, Shared MCP | Cold CLI | SQLite |
| `dim-acp` | Chat Completions | Native | Shared ACP server | Host store |
| `dsh` | Chat Completions | Native, Shared MCP | Cold headless CLI | Session store |
| `dsh-acp` | Chat Completions | Native | Shared ACP server | Host store |
| `zcode` | Chat Completions | Native, Shared MCP | Cold CLI | SQLite |
| `zcode-app-server` | Chat Completions | Native | Shared stdio app-server | Host store |
| `kimi-acp` | Chat Completions | Native | Shared ACP server | Host store |
| `kimi-openai` | Chat Completions | Native, Shared MCP | Cold CLI | Session files |
| `kimi-responses` | Responses HTTP | Native, Shared MCP | Cold CLI | Session files |
| `kimi-anthropic` | Anthropic Messages | Native, Shared MCP | Cold CLI | Session files |

Use `preflight` for installation hints and environment requirements. For the Maka adapters, use a disposable OS account or container and point `HARNESS_BENCH_MAKA_ACCOUNT_HOME` at that account's home. `MAKA_BENCH_BINARY` can select the Maka binary.
For Pi Durable, point `HARNESS_BENCH_PI_DURABLE_DIR` at the directory containing the installed SDK dependencies `@earendil-works/pi-durable`, `@earendil-works/pi-ai` and `@earendil-works/chord`.

## Isolation and artifacts

Each run starts a strict scenario server on `127.0.0.1:0`. Each lane has a unique scoped model endpoint, test credential and fixture workspace. Cold clients have private HOME, XDG, config, cache and temp directories. Shared servers use a batch-private process environment. Native tools operate with the OS permissions of the benchmark account. Use a disposable account or container when you need OS-level file or network isolation. The Shared MCP server restricts benchmark tools to each lane's workspace and structured commands.

The Maka adapters use one explicitly rooted Host and one driver per batch. Native `maka-host-*` uses direct local IPC on Unix. ACP lanes choose their provider with `session/set_config_option` and configure workspace and stdio MCP via `session/new`. Shared MCP runs issue a `tool_search` discovery call through the loopback adapter before the mock's canonical calls. Maka runs with `--sigkill-after-ms` use a separate driver for each lane.

`codex-app-server-ws` uses one monitored stdio app-server with one scoped Responses provider and one ephemeral thread per lane. `thread/start` pins the workspace and provider; strict mock routing also binds the lane's test credential. WebSocket is the model transport, not the JSON-RPC transport.

`opencode-serve` and native `opencode-attach` use one OpenCode v2 server, with `lane-N/gpt-4.1` providers and one `run --server` client per lane. Shared MCP `opencode-attach` retains a server per lane to keep the server-owned MCP workspace and audit distinct. `pi-durable` now opens one Node process, Harness and SQLite database per batch and runs ownerless conversations concurrently. Each conversation has its own pinned provider and workspace. The old per-lane SDK mode is not used; `pi-durable-shared` names the same SQLite-backed workload.

`opencode-serve-api`, `dim-acp`, `dsh-acp`, `kimi-acp` and `zcode-app-server` start one server inside a monitored driver, including for single-lane batches. Each lane opens its own session or thread with a scoped provider and workspace. Dim registers providers serially through its CLI within the shared driver deadline. Kimi disables auto-update and telemetry. ZCode uses `setting.json` with default plugins and MCP disabled. The cold ZCode adapter enables MCP on the Shared MCP track with its explicitly configured `bench` server.

`burst-flood` requires a successful receipt for every call. Its large-output calls accept archived or truncated stdout. File reads require their fixture markers, and the runner verifies the final workspace file hashes. When twice the planned stdout exceeds the watchdog's default 8 MiB prompt ceiling, the runner uses that larger budget to account for encoding, messages and tool schemas. The override is recorded as `maxSessionPromptBytes` in the manifest. The default burst uses a 16 MiB ceiling.

A single process snapshot per batch samples RSS, ps %CPU and process count every 100 ms. It includes client and driver process groups, runner-managed daemons and their live descendants. Shared processes count once in the batch total. `--max-cluster-rss-gib` defaults to 16 GiB for `cliff-ramp` and 32 GiB elsewhere. The sampler aborts the batch with `cluster_rss_limit_exceeded` when it observes a sample above the threshold. Timeouts and SIGINT/SIGTERM also stop the process groups and tracked descendants. Short-lived spikes between samples can exceed the cap. The runner and mock model run outside the candidate's RSS accounting.

Use `--output` with a new or empty directory. With no flag, the runner creates a temp directory and prints its path. The output retains the fixtures and final files, per-segment process samples and log tails, mock session exports, and MCP audit logs where applicable. `manifest.json` records Git HEAD, mock path/version, candidate order, observed executable/SDK versions, launch and persistence modes, context-window overrides (or `default`), and resolved stress parameters. `results.json` contains lane outcomes and mock metrics. `retriesTotal` sums mock-observed retry reasons from exported sealed attempts; zero does not exclude client connect failures or retries that never reached the mock. `report.md` summarizes comparisons and failures. Timing and RSS/CPU samples cover each CLI and its live descendants. The monitor keeps up to 256 KiB each of stdout and stderr per segment and records truncation in `lane.json`.

A successful lane has a clean client result, independent workspace proof and a finalized mock session with a verified final response. The runner seals each session when its lane finishes, before collecting artifacts. It then exports telemetry, attaches completion proof without moving the finalize timestamp, acknowledges the final cursor and deletes the session. If finalize still reports in-flight attempts after the drain window, `mock-session.partial.json` captures one live GET page (up to 500 retained attempts). It is unsealed diagnostic evidence only: no proof, scoring, or deletion. A failed lane or run error makes the command exit nonzero after writing diagnostics.


`results.json` stores the deduplicated `clusterSamples` (monotonic `atNs`, `rssKib`, `cpuPercent`, `processCount`) and `peakClusterCpuPercent` for each batch. CPU is the sum in the **same** snapshot and may exceed 100%; it is not normalized to machine capacity. `sharedProcess` is the shared driver or SDK process tree, **not** the cluster. A separately spawned shared server has its own `daemonProcess` tree: outside the driver for runner-managed servers (Maka, Codex app-server), inside for driver-managed servers (OpenCode serve API). Do not add their peaks. Pi durable's shared SDK has no separate daemon. Lane-local servers are recorded on the lane, and ordinary CLI segments in `lane.json`. A missing tree is not a zero-cost server.

Comparison tables rank within scenario and track by success rate, then verified-work rate, then shorter median lane wall time (batch tables use batch makespan). Cliff ranks by highest fully passed concurrency, then shorter makespan **at that passing stage**, not time to fail the next one. Execution order and raw lane/batch records are unchanged.

Each batch records `batchMakespanMs`, `medianLaneWallMs`, `p95LaneWallMs`, and `effectiveTurnsPerSec` (confirmed tool rounds / batch makespan, including startup; not steady-state throughput). Makespan starts after fixture setup and lane registration. It includes startup and all lane work, and extends through shared driver exit when applicable. This includes a driver-managed server's shutdown. Runner-managed daemon shutdown and evidence I/O occur after the timed work. For `shared-daemon` adapters, the manifest's `daemonOwner` is `driver` or `runner`. Only runner-managed daemons have a separate `daemonStartupMs` breakdown within makespan. The driver reports each lane's `laneWallMs` separately after shared server initialization. Lane RSS is available where a lane has its own measured process tree.

Each lane's `turnLatencyCurve` measures time between successive canonical main requests from `mock-session.json`. It includes streaming, tools, persistence and retry delay. The ratio compares the last five intervals with the first five and is available after ten intervals. In a scenario with several user messages, `byMessage` splits the intervals by message and adds `openingMs`: the time from the end of the previous answer to the first main request of the message, on the mock's clock. It includes the runner sending the message, so it covers work a harness does once per message, such as loading history, which the turn intervals leave out. `report.md` shows their medians under Latency by user message.
