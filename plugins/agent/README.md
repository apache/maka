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

# Agent Plugins

[简体中文](README.zh-CN.md)

`plugins/agent/` implements Maka's conversation engine, model protocols, collaboration Rooms, tool orchestration, and external agent integrations. Crates follow a strict one-way dependency order so persisted state, deterministic reconciliation, and live OS capabilities cannot tangle:

| Layer | Crates | Role |
| --- | --- | --- |
| Pure data & contracts | [`facts/`](facts/src/lib.rs), [`api/`](api/src/lib.rs), [`ports/`](ports/src/lib.rs) | Canonical persisted fact types, public RPC/tool schemas (`schemars`), and abstract execution traits |
| Storage & folding | [`state/`](state/src/lib.rs) | SQLite migrations on `RootStore`, atomic fact commits, history snapshots, FTS/Recall indexes, and deterministic state projections |
| Execution loop | [`engine/`](engine/src/lib.rs), [`tools/`](tools/src/lib.rs), [`tool-catalog/`](tool-catalog/src/lib.rs) | Durable obligation-frontier reconciler, context compaction, and V8/Python Code Mode cells |
| Model & MCP protocols | [`provider-protocol/`](provider-protocol/src/lib.rs), [`model/`](model/src/lib.rs), [`providers/`](providers/src/lib.rs), [`mcp/`](mcp/src/lib.rs) | Pure-Rust OpenAI Responses, Chat Completions, Anthropic Messages, OAuth/API-key providers, and `rmcp` stdio/Streamable-HTTP clients |
| Auxiliary features | [`assistant/`](assistant/src/lib.rs), [`goal/`](goal/src/lib.rs), [`scheduler/`](scheduler/engine/src/lib.rs), [`session-title/`](session-title/src/lib.rs), [`session-import/`](session-import/src/lib.rs), [`insights/`](insights/src/lib.rs), [`acp-executor/`](acp-executor/native/src/lib.rs) | System prompts & Recall tools, persistent Goals, cron/interval schedules, auto-titling, session imports, analytics, and ACP subprocess executors |
| Live Host owner | [`authority/`](authority/src/lib.rs), [`native/`](native/src/lib.rs) | Activation custody, workspace permission intersection, RPC handlers, `Session*` tools, and built-in external CLI drivers |

## Sessions, Rooms, and collaboration tools

Workbench clients consume granular RPC methods on [`maka-agent-api`](api/src/contract.rs) (`observe`, `history`, `watch`, `create`, `send`, `fork`, etc.), while agents interact with conversations and Rooms through seven human-symmetric tools plus `Read`:

- **`Read("maka://session/<id>")`** — Renders a clean Markdown digest of any readable Agent conversation or Room (pinned to a consistent `through` watermark across pages), linking full tool outputs at `maka://session/<id>/tool-results/<event-id>`.
- **`SessionList` / `SessionRead`** — Search conversations or inspect metadata, active/latest `RunId` status, blockers, pending questions, queued messages, and paged transcripts in one call.
- **`SessionCreate`** — Creates an Agent conversation or shared Room (`kind: "room"`), optionally branching via `forkFrom`, allocating a managed Git `worktree`, or applying an Agent Role via `role`.
- **`SessionSend`** — Posts to a Room (with atomic `@mentions` and `replyTo`) or sends/steers a message to an Agent session. Agent-to-worker sends default to `onComplete: "notify_caller"`, waking the caller with an inline `<worker_result>` summary when the worker finishes. For a single self-contained chat request, Baka may set `onComplete: "deliver_to_user"` on a queued send to a delegated worker. The Host posts the eligible final text once in the original thread, with its worker and Run, without waking Baka. Tasks requiring review, incomplete results, and approval requests retain the normal notification flow.
  - Automatic delivery supports one successful, text-only answer up to 64 KiB. Artifacts, mixed requests, incomplete output and missing final messages go to review. A remote Host that rejects the delivery capability check keeps its usual review flow. A takeover revokes pending grants.
  - On the next in-app user turn, `<delivered_worker_answers>` identifies what the user already saw. Pass `read` to `SessionRead` for the published text, following `next` for additional pages. Use `trace.tool` with `trace.input` for the original worker history. Local traces select a row with `SessionRead`. Remote traces use a root-qualified `Read` path pinned to that run.
- **`SessionRespond` / `SessionStop` / `SessionManage`** — Answer worker questions/approvals, stop active runs, edit queued messages, continue terminal runs, or update/archive/restore/remove sessions.

### Retrying a message submission

Use `agent.submitMessage` to queue a message without steering the active turn. A `queued` result means the Host accepted the message, not that the agent delivered or answered it. Omitting `idempotencyKey` or passing `null` makes each call independent.

To retry after a disconnect, reuse the key in the same session. If the original message is pending or has been delivered, the Host returns `duplicate` with its message ID and does not enqueue the retry. If the queued message was cancelled before delivery, retrying the key queues a new message with a fresh ID. `agent.lookupSubmission` requires a key and returns the pending or delivered message ID, or `null` if there is none.

To withdraw a queued message, call `agent.withdrawSubmission` with its `sessionId` and `messageId`. A `cancelled` result means the message was cancelled before delivery. A `delivered` result means it was already delivered and cannot be recalled. An unknown message ID in that session is an error, not a successful cancellation.

These are public Agent service methods, not an ACP-only privilege. The key is shared within the target session; it is not a secret or proof of caller identity. The Host checks method grants and session control and execution authority independently of the key. Custom Host publications with explicit method lists must grant each method they need.

## Memory records

Baka-exclusive memory endpoints (`memories`, `memory`, `changeMemory`, `manageMemory`, and `loadedMemories` in [`api/src/contract/memory.rs`](api/src/contract/memory.rs)) manage persistent personal memories stored in `baka_memories` with cache-invalidation metadata (`baka_memory_meta`) and a derived CJK+identifier FTS5 index (`baka_memory_terms`). Ordinary conversations, Baka worker sub-sessions, Rooms, and non-DM group chats are hard-isolated from Baka memories. In Baka runs (both built-in models and external executors), a frozen hot-tier snapshot (up to 20 pinned / 1,000 tokens + up to 40 active / 1,500 tokens, with at most 15 temporary entries) is reused across warm turns to protect Prompt Cache and refreshed on explicit mutations, expiry, compaction, handoff, or 60-minute idle staleness; cold memories are queried on demand via `ManageMemory(list)` or `Recall`. Model reads require both `memory.enabled` and `memory.agentReadEnabled` in settings preferences (disabling model reads leaves user management available).

## Proactive discovery

The Baka can propose a discovery plan when Baka and scheduling are enabled. New plans default to read-only. The user approves the workspace, model and tool selection. The Host derives each tool's category from its bound service or built-in role. A fresh worker receives the approved names within its current tool ceiling. A one-time follow-up inherits that selection. Widening it requires user approval.

One investigation occupies the shared slot through cleanup and report handoff. The worker calls `DiscoveryComplete` to settle quietly or hand findings to the Baka. The Baka decides whether to notify the user. The scheduler keeps plans, receipts, and shared investigation memory in its existing store. Recovery follows the original Run and receipt. Quoted user feedback can refer directly to the investigation record.

A discovery plan can also use the scheduler's stateful Script schedule as an event trigger. Each check keeps the plan's persisted cursor, dedupe key, backoff and restart recovery, runs with the plan's approved discovery tool grant, and passes its trigger summary and data into the investigation input. Read-only plans keep their checks read-only, and a new script plan still waits for user approval.

See the [product guide](../../products/maka/README.md#proactive-discovery), [schedule contract](api/src/contract/scheduler.rs), and [Host tests](native/src/owner/driver/tests/model_recovery/discovery.rs).

## Agent Roles

File-driven, reusable Agent Roles (`roles`, `watchRoles`, `role`, `saveRole`, `deleteRole` in [`api/src/role.rs`](api/src/role.rs), exposed via the lean `AgentRole` tool for Baka and direct Markdown editing in ordinary sessions) live as Markdown files with YAML frontmatter in 4-tier precedence order: `<workspace>/.maka/agents/<slug>.md`, `<workspace>/.agents/agents/<slug>.md`, `~/.maka/agents/<slug>.md`, and `~/.agents/agents/<slug>.md`. A Role optionally declares a native model or external executor backend (omitted inherits the caller/global default), ceiling-clipped `permissions` (`inherit` | `read_only` | `workspace_write`), `workspace` mode (`same` | `worktree`), associated `skills`, and a role instruction body. Creating a Direct Chat, Room participant, or delegated subagent freezes an immutable `AppliedRole` snapshot preserved across fork and checkpoint handoff.

## MCP servers

`maka-agent-mcp` connects to stdio and Streamable HTTP MCP servers via `rmcp`, surfacing their tools across direct calls, `tool_search`, and JavaScript/Python Code Mode under the same approval and receipt pipeline. Configure global or per-project servers in **Settings → MCP servers** (or `.maka/mcp.json` / `.agents/mcp.json` in the project or home directory); ACP clients can also attach ephemeral session-scoped MCP servers on session load.

Configured MCP servers are trusted extensions: stdio servers execute as the Host OS user outside workspace file sandboxes, receiving a minimal environment plus explicitly configured secrets.

## External CLI executors

Enabling `claude`, `codex`, or `antigravity` under `agent.external.runtimes` lets sessions run installed native CLIs directly in the project workspace (Claude Code over an interactive PTY, Codex via its managed `app-server`, and Antigravity over ACP) while keeping Maka's durable session history, Host MCP bridge, editable message queue, and live steering:

- **Native prompts & instruction sync** — External CLIs keep their own native system prompts. Maka delivers `<maka_system_instructions>` once per digest change without overriding native prompts or re-injecting unchanged instructions across background wake-up turns.
- **Honest settlement** — Each task runs under `TaskOwner` custody. Process exit, silence, or EOF alone never marks a turn successful without protocol-level completion evidence, and unconfirmed interruptions never trigger blind prompt replay.
