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

# Full-Duplex Floating Baka Architecture

[简体中文](full-duplex-floating-baka.zh-CN.md)

Full-Duplex Floating Baka extends **Baka** (Maka's persistent personal coordinator Agent; see [Architecture](../ARCHITECTURE.md)) beyond the main Maka window into an always-available desktop presence. At rest it docks along the screen edge as a nonactivating capsule; starting a voice call makes the floating capsule visible on the desktop, while expanding the content panel requires an active overlay request (triggered by `attention === 'expand'` or user action), revealing decision cards, generative views, or a live Agent conversation in translucent glass without stealing focus from foreground apps or blocking underlying content.

## 1. Design Goals and Core Invariants

The architecture enforces three non-negotiable invariants:

1. **One Baka identity across all surfaces and backends**: Ending a voice call never stops background workers, closing the floating panel preserves conversation state, and switching the realtime backend between local MiniCPM-o 5.5, OpenAI Realtime, and Gemini Live keeps the exact same Baka persona, memory, work items, and durable history.
2. **Two clock loops, one source of truth**: The real-time media loop runs separately from the durable, idempotent orchestration loop (seconds to hours). Local audio capture/playout and barge-in interruption respond at 20 ms frame granularity, while upstream media follows each backend's cadence (1 s audio units on MiniCPM-o 5.5, 500 ms underlying screen capture throttled to 1 s realtime JPEG encoding). All durable state, tool authorization, approval records, and conversation history remain owned exclusively by the existing Baka Session in `plugins/agent`.
3. **Zero intrusion and zero extra model configuration**: The floating overlay does not steal keyboard focus by default, lets pointer events pass through inactive regions, excludes itself from continuous screen capture to prevent visual self-excitation feedback loops (where a vision model captures and reacts to Baka's own overlay UI), respects user-dragged coordinates unconditionally, and requires no separate summary model configuration.

```mermaid
flowchart LR
    subgraph Desktop["Desktop Client (macOS / Windows)"]
        Audio["platform/audio-duplex\n(VoiceProcessingIO / Windows Audio Session API (WASAPI) AEC)"]
        Screen["desktop-shell/screen_capture\n(ScreenCaptureKit / Windows Graphics Capture, self-excluded)"]
        Stop["computer-use/physical_stop\n(PhysicalStopMonitor)"]
        Runner["desktop-shell/realtime\n(Voice Activity Detection, playout cursor, frame pump)"]
        UI["workbench/app/floating\n(Fused glass baka-capsule + voice_relay bar)"]
        Audio --> Runner
        Screen --> Runner
        Stop --> Runner
        Runner <--> UI
    end

    subgraph Host["Maka Host (plugins/agent)"]
        RPC["Agent RPC\nrealtimeCall / realtimePush\nwatchDesktopOverlay / bakaOutbox"]
        Driver["owner/realtime/{stream,driver,connection}\n(Call Run + Three-Tier Context Projection)"]
        Adapters["model/duplex/RealtimeModelAdapter\n(MiniCPM-o 5.5 Function Calling / OpenAI / Gemini)"]
        Baka["Baka Session & SQLite RootStore\n(0127_realtime_calls.sql, BakaOutbox,\nDesktopOverlayState, DelegateToMainModel)"]
        RPC <--> Driver
        Driver <--> Adapters
        Driver <--> Baka
    end

    Runner <-->|"Subscription + Push"| RPC
    UI <-->|"Overlay / Outbox / Message Submission"| RPC
```

## 2. Three Core Primitives and Ownership

The architecture composes three explicit primitives:

| Primitive | Layer & Primary Modules | Ownership and Responsibility |
| :--- | :--- | :--- |
| **1. Baka Session & Realtime Call Run** | Maka Host (`plugins/agent/facts`, `state`, `native/src/owner/realtime*`) | **Single source of truth.** Each full-duplex call is a long-lived `BackendSpec::Realtime { provider, model }` Run with `Trigger::Realtime` inside the existing Baka Session (persisted in the State Root's SQLite `RootStore`). It inherits `ExecutionIdentity`, workspace permission sandboxing, operation idempotency, `ToolSettlement`, `BakaOutbox` (Baka's durable user-facing message stream carrying text, decision choice cards, and handoff cards), and background worker coordination. |
| **2. Duplex Sensory Runtime & Protocol Adapters** | Desktop client (`platform/audio-duplex`, `desktop-shell/src/realtime*`, `desktop-shell/src/screen_capture*`, `computer-use/src/desktop/physical_stop.rs`) + Host model layer (`plugins/agent/model/src/duplex/`) | **Pluggable sensory and protocol boundary.** The client owns hardware Acoustic Echo Cancellation (AEC) microphone capture, interruptible speaker playout with real playback cursors, local Voice Activity Detection (VAD), filtered screen capture, and physical stop hooks. The Host drives `RealtimeModelAdapter` over scoped model sockets so provider protocol details remain isolated from core session logic. |
| **3. Fused Glass Desktop Overlay** | Host transient state (`plugins/agent/native/src/owner/baka.rs`) + NSH Workbench UI (`products/maka/workbench/app/floating/`) | **Zero-copy declarative projection.** The Host keeps only an in-memory `DesktopOverlayState` pointer (`Hidden` or `Shown { target, attention, placement }`) and never copies message or conversation payloads. Built on NSH (Maka's native cross-platform UI runtime), the client renders a single fused glass window (`baka-capsule`) reusing `BakaChoiceCard`, `BakaHandoffCard`, `SpecView`, and floating `SessionSurface`. |

### Persistence and Single-Active-Call Constraint

Migration `plugins/agent/state/migrations/0127_realtime_calls.sql` extends `agent_runs` with `realtime` and `utterance_count` columns and adds a partial unique index:

```sql
CREATE UNIQUE INDEX agent_active_call ON agent_runs(owner,session)
    WHERE realtime=1 AND local=1 AND terminal IS NULL;
```

This enforces at most one active local realtime call per Baka Session at the database level. Durable call records live alongside regular turn facts as `Fact::CallUtterance(CallUtterance)`, `Fact::CallToolAdmitted`, and `Fact::CallToolSettled` in `plugins/agent/facts/src/durable.rs`.

### Host Wire Surface

Four Host contract methods in `plugins/agent/api/src/contract.rs` and `contract/baka.rs` connect the desktop client to the Baka Session:

- `realtimeCall` (Subscription, `RealtimeStart` -> `RealtimeUpdate`): Opens a realtime call (or a lightweight connection/microphone probe when `test: true`) and streams `Ready`, `Audio`, `StopAudio`, `AwaitPlayout`, `Caption`, and `Closed`.
- `realtimePush` (Query, `RealtimePush { id, command: RealtimeCommand }`): Pushes client media frames (`Media { audio, jpeg, force_listen }`), speaker playout confirmations (`Playout`), local VAD turn boundaries (`UserEndpoint { through_ms }`), foreground `Interrupt`, and `Hangup`.
- `watchDesktopOverlay` (Subscription, `DesktopOverlayRead` -> `DesktopOverlayState`): Streams transient overlay pointer updates driven by `ShowOnDesktop` and `HideFromDesktop`.
- `bakaOutbox` (Query, camelCase wire schema with optional `callId` / Rust `call_id`): Serves durable outbox items and lazy-loaded `CallUtterance` lines for inline `VoiceCallCard` rendering (called by the frontend as `bakaOutbox({ sessionId, callId, after, limit: 32 })`).

## 3. Unified Duplex Audio Foundation

`platform/audio-duplex/` (`lib.rs`, `playout.rs`, `macos.rs`, `voice.m`, `wasapi.rs`) provides a single Acoustic Echo Cancellation (AEC) capture and interruptible playout layer shared by full-duplex Baka calls, Rooms (`platform/room-media`), and dictation (`products/maka/workbench/src/bindings/dictation.rs`):

- **Hardware AEC with graceful fallback**: Uses Apple `VoiceProcessingIO` AudioUnit on macOS; on Windows, `wasapi.rs` uses the Windows Audio Session API (WASAPI) to enable the endpoint's `AUDIO_EFFECT_TYPE_ACOUSTIC_ECHO_CANCELLATION` effect and bind the render endpoint via `IAcousticEchoCancellationControl` when available, falling back to WASAPI communications processing when an endpoint lacks a hardware AEC effect or the control is unavailable. This substantially suppresses loudspeaker-to-microphone feedback without headphones, though acoustic isolation still depends on the underlying OS audio driver.
- **Lock-free ring buffers and framing**: Runs devices at 48 kHz internally and decimates to 16 kHz mono PCM16 frames (`SAMPLE_RATE = 16_000`, `FRAME_SAMPLES = 320`, 20 ms per frame) for capture consumers.
- **Exact speaker playout accounting**: Each submitted playout stream carries an `OutputStreamId`. The speaker ring tracks real hardware consumption and emits `PlayoutResult { range: PlayedAudioRange, completion: PlayoutCompletion }` where completion is `Drained`, `Interrupted`, or `DeviceFailed`. Stopping playback immediately truncates unplayed buffers without waiting for network round trips.

## 4. Realtime Protocol Abstraction and Backend Mapping

All realtime backends implement `RealtimeModelAdapter` in `plugins/agent/model/src/duplex/mod.rs`, driven asynchronously over scoped model sockets by `plugins/agent/native/src/owner/realtime/{connection,driver,stream}.rs`. Only backends with native Function Calling (FC) or client delegation are supported.

### Adapter Contract

- **Inputs (`Input`)**: `open(Setup)` (model, system prompt, fixed tool definitions, and `Bootstrap { pinned, digest, recent }`), `push_media(Media)`, `append_context(Context)` (`Background`, `UserEndpoint`, `RollWindow`, `ToolResult`, `Thinking`, `Commentary`), `report_playout(Playout)`, and `close()`.
- **Outputs (`Event`)**: `BakaAudio { bytes, output }`, `StopAudio`, `Transcript(TranscriptEvent::Updated | Finalized)`, `Action(ActionRequest::ToolCall | Delegation)`, `ActivityHint(Ready | Status | Rejected | AwaitPlayout | UnitStarted)`, and `Closed(String)`.
- **Structured capabilities (`RealtimeCapabilities`)**: Declares `input_hz`, `output_hz`, `encoding` (`Audio::Float32 | Pcm16`), `unit_samples`, `vision` (`RequiredJpegPerUnit | OptionalJpeg | None`), `context` (`StandaloneEvent | Delegation | ToolResultOnly`), and `silence_interval`.

### Three Backend Adapters

| Dimension | Local MiniCPM-o 5.5 Function Calling (`mini` / `MiniCPM-o5.5`) | OpenAI Realtime (`openai` / `gpt-live-1.2`) | Gemini Live (`gemini` / `gemini-live-duplex-1`) |
| :--- | :--- | :--- | :--- |
| **Adapter file** | `plugins/agent/model/src/duplex/minicpm_omni_fc.rs` | `plugins/agent/model/src/duplex/openai_live.rs` | `plugins/agent/model/src/duplex/gemini_live.rs` |
| **Endpoint** | Loopback-only WebSocket (default `ws://127.0.0.1:19095/backend`, credentials/fragments rejected) | `wss://api.openai.com/v1/live/sessions` (reuses OpenAI credentials) | `wss://generativelanguage.googleapis.com/v1beta/interactions/live` (reuses Gemini credentials) |
| **Audio I/O** | 16 kHz Float32 in (1 s / 16,000-sample units), 24 kHz out | 24 kHz PCM16 in/out | 16 kHz PCM16 in, 24 kHz PCM16 out |
| **Vision** | `RequiredJpegPerUnit` (omni mode) or `None` (audio mode) | `None` | `OptionalJpeg` |
| **Context & action mode** | `ContextSupport::StandaloneEvent`, native `ToolCall` | `ContextSupport::Delegation`, time-anchored `Delegation` + `Thinking`/`Commentary` | `ContextSupport::ToolResultOnly`, native `ToolCall` |
| **Playout & finalization** | Unit-level playout confirmation (`Output::Fc { generation, unit }`); defers side-effecting calls until unit commit | Stream-level confirmation (`Output::Stream`); multi-turn `UserEndpoint` finalization on continuous input clock | Stream-level confirmation + `100 ms` `silence_interval` keep-clock; no fake user turns when no tool is pending |

### Multi-Turn `UserEndpoint` Finalization on OpenAI Live

In `products/maka/desktop-shell/src/realtime.rs`, `Capture::measure` maintains a continuous input clock (`through_ms`) and root-mean-square (RMS) energy-based local VAD (attack threshold `rms >= 0.018` for 2 frames, 8-frame hold). When speech ends on a `ContextSupport::Delegation` backend, the client sends `Context::UserEndpoint { through_ms }`. Because server transcript deltas can arrive slightly after the desktop VAD boundary, `OpenAiLive` preserves `user_through_ms` and finalizes any late-arriving prefix deltas against the boundary before starting the next user utterance, keeping multi-turn transcript ordering and delegation text aligned.

### External Local MiniCPM-o 5.5 Server Expectations

The following three server-side capabilities are integration requirements for the external local MiniCPM-o 5.5 server (default `127.0.0.1:19095`) and are not implemented inside the Maka repository:

1. **Static prefix state snapshot**: Caches the hybrid attention + recurrent state keyed by `(model, system, tools)` so reconnects and context window rolls restore in milliseconds.
2. **In-memory media prefill and output**: Avoids per-unit temporary WAV/JPEG disk writes during long calls.
3. **Function-Calling mode barge-in**: Supports `force_listen` interruption inside FC mode and near-end interruption checks on the omni video branch.

## 5. Transcript Finalization, Prefix Cache Preservation, and Context Projection

### Physical Finalization Boundaries (Preventing Partial Transcripts)

Interim recognition captions (`TranscriptEvent::Updated`) stay transient in memory (forwarded through the Host to the client for live subtitles) and are never written to SQLite. Only finalized utterances cross into Host persistence as `CallUtterance { call_id, sequence, occurred_at, speaker, text, interrupted, outbox_ref }`:

- **User side**: Finalized at turn endpoints (`UserEndpoint` or provider finalization).
- **Baka side**: Finalized strictly against real loudspeaker playout (`Played::Complete` or `Played::Interrupted { aligned_prefix }`). On MiniCPM-o 5.5 and OpenAI Live, mid-utterance interruption persists only the provably played prefix with `interrupted = true`, avoiding speculative character slicing from raw sample counts. On Gemini Live, an interrupted Baka utterance is discarded rather than persisted as `interrupted = true`.
- **Occurrence vs commit ordering**: When a backend provides `start_ms` (OpenAI Live), `occurred_at` is anchored to call start plus `start_ms`; for MiniCPM-o 5.5 and Gemini Live (`start_ms` is `None`), `occurred_at` uses the Host finalization timestamp. In all cases, `sequence` records Host commit order, preventing out-of-order corruption when a fast tool settles before a final transcript arrives.

### Dual-Side Prefix Cache Preservation

- **Baka main session (Model and external Executor)**: System prompt and tool definitions stay stable across turns, while memory snapshots refresh at context compaction boundaries as well as on backend switches, memory expiration, or policy changes. Finalized `CallUtterance` facts and tool settlements append monotonically to the active Run. `DelegateToMainModel` queues work serially inside the **same** Baka Session (never spawning a detached temporary conversation), keeping the main model or external executor prefix cache warm. In the main conversation stream (`plugins/agent/conversations/ui/Conversation.tsx`), each non-empty call (`utterance_count > 0`) collapses into a single inline `VoiceCallCard` (`products/maka/workbench/app/VoiceCallCard.tsx`) without advancing the unread `readThrough` watermark.
- **Local MiniCPM-o 5.5**: `session.init` carries only the stable system prompt and fixed-order `system.tools`; dynamic context and background worker updates append after `session.created` via `standalone_event`.

### Three-Tier Context Projection (L0 / L1 / L2) and `LiveDigestCache`

Realtime models have smaller context windows and higher media token burn than main text models. `plugins/agent/native/src/owner/realtime/context.rs` projects durable session state into a three-tier budgeted bootstrap payload (`Bootstrap { pinned, digest, recent }`, named L0, L1, and L2 below, consuming up to 3/4 of the realtime window):

1. **L0 Pinned Anchors (`pinned`, truncated to at most 2,700 bytes)**: Non-expired pinned personal memories, a call-context label (fixed to `"voice call"` from `driver::open`), open `BakaOpenChoice` records (containing `BakaChoicePrompt`), and active (non-`Done`) work items. Allocated first before L1/L2, subject to the 2,700-byte truncation ceiling.
2. **L1 Structured History (`digest`, capped at 7,200 bytes)**:
   - **Zero idle overhead**: Assembled deterministically in Rust from the latest context compaction summary (or cached `LiveDigestCache`), subsequent `BakaOutbox` messages, and non-outbox `CallUtterance` records ordered by `occurred_at`. If within budget, zero LLM calls occur.
   - **Single-pass bounded on-demand folding**: Only when assembled history exceeds 7,200 bytes **and** `PinCapture::Realtime` resolved a native `BackendPreference::Model` (see `plugins/agent/native/src/owner/send.rs`), a single-flight background task (at most one active fold per session) condenses the bounded material into a structured summary (max 800 output tokens, preserving decisions, open choices, and worker IDs) and persists `LiveDigestCache { up_to_sequence, digest_text, outbox_through, session }`.
   - **Zero-wait connect, `RollWindow` boundary, and safe degradation**: Opening a call never blocks on folding; the deterministic projection connects immediately while the background fold updates `LiveDigestCache` for future calls or context window rolls. Note that `Context::RollWindow` is implemented at the `RealtimeModelAdapter` layer, while production calls currently wire the `Boundary::Open` projection at call start (`driver::open`). When Baka runs on an external `BackendSpec::Executor` or has no usable native model, `basis.model` is `None`: folding is skipped cleanly without hijacking the executor or requiring a separate summary model.
3. **L2 Recent Verbatim Lines (`recent`)**: Fills the remaining budget in reverse chronological order with the newest verbatim turns, with older overflow lines trimmed into short tail snippets inside L1.

## 6. Tools, Anti-Self-Approval Boundary, and Stop Semantics

### Realtime Tool Surface and Anti-Self-Approval

During a live call, the realtime tool catalog (`plugins/agent/native/src/owner/realtime.rs`) takes the intersection of `owner.baka.tools()` (excluding `sleep`) and the session's frozen tool catalog (such as `ShowOnDesktop`, `HideFromDesktop`, `SendUser`, `DismissChoice`, `GroupWork`, and `GetRuntimeSnapshot`), then appends `voice_actions(&provider)`. Single-step desktop manipulation tools and `SessionStop` are **not** exposed directly to the realtime model; those operations go through `DelegateToMainModel` to the main Baka Session. Likewise, `OpenAiLive` uses native client delegation (`delegation: { type: "client" }`) and does not pass `setup.tools` on `session.start`.

The two voice actions in `voice_actions(&provider)` are:

- `DelegateToMainModel`: Queues complex orchestration, desktop manipulation, or targeted worker control in the same Baka Session so the realtime voice loop stays non-blocking.
- `RespondBakaChoice`: Resolves an open choice card directly by voice, **subject to a strict anti-self-approval invariant**:
  1. It is offered only to backends with reliable user transcripts (explicitly omitted for `mini`).
  2. `VoiceChoice.utterance_id` is hidden from the model JSON schema (`#[schemars(skip)]`).
  3. In `plugins/agent/native/src/owner/realtime/driver.rs`, any model-supplied `utteranceId` field is rejected with `unexpected_utterance_id`. Instead, the Host driver injects the `FactId` of the latest committed `CallSpeaker::User` utterance, and `plugins/agent/native/src/owner/baka/choices.rs` validates that evidence before committing the choice.
- Direct Baka tools in the realtime catalog execute through the call's cancellation token, so a foreground `Interrupt` cancels only the in-flight foreground tool.

### Five Non-Interfering Stop Semantics

| User Action | Immediately Stopped | Authority | Untouched |
| :--- | :--- | :--- | :--- |
| **Voice barge-in** | Speaker playout stops (MiniCPM-o 5.5 and OpenAI Live finalize the played prefix with `interrupted = true`; Gemini Live discards the interrupted Baka transcript) | Adapter turn handling + local audio detection | Foreground tools, background workers |
| **Verbal stop ("stop / hold on")** | Model halts issuing the next foreground step | Realtime model | Background workers |
| **Physical interrupt (`Esc`)** | Speaker playout + in-flight foreground tool cancelled via `RealtimeCommand::Interrupt` | Client `PhysicalStopMonitor::escapes` (ordinary mouse/keyboard activity does not interrupt calls) | Background workers |
| **Named worker stop** | Only the named worker | Realtime model delegates via `DelegateToMainModel` so the main Baka Session invokes targeted `SessionStop` | Other workers, active call |
| **Hang up (capsule call button / shortcut)** | Active `BackendSpec::Realtime` Run closes (does not actively cancel an already running foreground tool; only `Interrupt` triggers foreground tool cancellation) | User action via `live.toggle` (`RealtimeCommand::Hangup` -> `Input::Close`) | Background workers continue and deliver to `BakaOutbox` |

### Cross-Platform Physical Stop (`PhysicalStopMonitor`)

`platform/computer-use/src/desktop/physical_stop.rs` provides physical stop listeners across macOS and Windows. During live calls, `desktop-shell/src/realtime.rs` installs `PhysicalStopMonitor::escapes` so pressing `Esc` triggers `RealtimeCommand::Interrupt` without letting normal mouse movement or typing interrupt an active call:

- **macOS**: Installs a `CGEventTap` that distinguishes genuine human input from Maka's own synthetic Computer Use Agent (CUA, desktop input automation) events by checking the private `CUA_TAG` (`maka-cua`) event stamp.
- **Windows**: `WindowsEscapes` wraps the underlying CUA escape hook and automatically re-arms a fresh listener after each `Esc` press (because the single-shot CUA hook stops after one `Esc` and cannot join its own hook thread), enabling repeated `Esc` interrupts throughout a long live call.

## 7. Anti-Self-Excitation Continuous Screen Capture

When the user enables screen access during live calls, `products/maka/desktop-shell/src/screen_capture.rs` (`macos.rs`, `windows.rs`) and `desktop-shell/src/realtime/screen.rs` pump frames safely while excluding Baka's own floating overlay to prevent visual self-excitation feedback loops:

- **Frame pump, encoding cadence, and change filtering**: Underlying screen capture samples at a 500 ms interval (`INTERVAL` in `screen_capture.rs`), scales frames to `max_edge = 1280`, applies `Changes` frame-difference filtering to skip redundant static frames, and throttles realtime JPEG encoding to 1 s (`Duration::from_secs(1)` in `desktop-shell/src/realtime/screen.rs`).
- **macOS (ScreenCaptureKit `SCStream` + `SCContentFilter`)**: `screen_capture/macos.rs` uses `window_list::shareable` together with ScreenCaptureKit `SCStream` and `SCContentFilter` so non-shareable overlay panels (`capture={false}`) and new windows of the app are excluded automatically.
- **Windows (Windows Graphics Capture, WGC)**: `panels()` (compiled on Windows only in `realtime/screen.rs`) gathers overlay window handles into `exclude_windows`, and `screen_capture/windows.rs` verifies `WDA_EXCLUDEFROMCAPTURE` (`capture={false}`) before WGC Direct3D11 readback, avoiding legacy `BitBlt` self-capture issues.
- **Window geometry query**: `products/maka/desktop-shell/src/window_list.rs` exposes read-only visible window bounds for deterministic overlay placement.

## 8. Fused Glass Overlay, On-Demand Typing, and `voice_relay`

### Single-Window Fused Glass Presence

The desktop overlay runs as a **single fused NSH panel window** (`capsuleWindowId = "baka-capsule"`) that houses both the docked capsule header and the expandable content panel, keeping bounds and animation synchronized without cross-window coordination. It is implemented in `products/maka/workbench/app/floating/BakaCapsuleWindow.tsx`, `BakaFloatingPanel.tsx`, `FloatingOverlayController.ts`, and `FloatingOutbox.tsx`:

- **Non-intrusive window attributes**: `kind="panel"`, `frame="none"`, `level="aboveDock"`, `workspaces="all"`, `activate={false}`, `capture={false}`, `pointerEvents="box-none"`, and `closeOnEscape={false}`.
- **Concentric glass geometry and adaptive tint**: Uses `headerHeight = 56`, `glassRadius = 24`, `glassInset = 12`, and `controlRadius = 12` (`glassRadius - glassInset`). `desktopGlass(active)` in `BakaCapsule.tsx` adapts to light and dark themes, stays translucent at rest for readability without blocking underlying windows, and deepens backdrop contrast when engaged so scrolling and clicks hit controls immediately.
- **Deterministic placement with user-pin priority**: `solveOverlay` places the capsule on the active display, respects display cutouts, applies a 1,600 ms move cooldown to prevent jitter, and animates frame transitions smoothly (308 ms expand, 232 ms collapse, skipped under reduced motion). Once dragged by the user, coordinates persist under `maka.baka.desktop.pin` and always override automatic placement.
- **Unified capsule and five live states**: When the desktop overlay is visible with an active overlay request (`shown() && request() !== null`), duplicate in-window capsules are suppressed, and hold-to-talk dictation (`holdDictation.tsx`) renders inside the same capsule. During calls, `CallStatus` in `BakaCapsule.tsx` clearly distinguishes five states: `connecting`, `listening` (5-bar live audio level waveform), `thinking`, `speaking`, and `muted`.

### On-Demand Focusable Quick Typing

When an overlay request is active (`request() !== null`) and dictation is not running, users who prefer typing (or who mute their microphone mid-call) can reply directly in the overlay without switching to the main window:

- The panel keeps `focusable={false}` at rest so foreground apps keep keyboard focus and Input Method Editor (IME) composition state intact.
- Clicking the floating input bar, pressing the quick-typing shortcut (`mod+alt+shift+b`, i.e., `⌘⌥⇧B` on macOS), or choosing "add note" on a choice card flips `focusable={true}` and focuses `baka-capsule`.
- Submitting (`Enter`) or cancelling (`Esc`) calls `release()`, toggling focusability off and ordering the nonactivating panel cleanly back behind keyboard focus so the foreground app regains typing immediately.

### `voice_relay` Dual-Slot Draft Isolation and Two-Layer Preview Bar

`voice_relay` is a dedicated draft slot for the floating panel so speaking or dictating into a floating conversation (`DesktopTarget::Session`) stays completely isolated from the main window's active conversation and composer draft:

- **Dual-slot draft isolation**: `products/maka/workbench/src/bindings.rs` isolates drafts by an explicit `draft_slot` parameter. The main window uses `"composer"`, while `RelayBar.tsx` binds `host.session(sessionId, 'voice_relay')` backed by `products/maka/client/src/journal.rs`. Floating submissions preserve real user authorship via the standard send transaction without overwriting any draft typed in the main window, and floating viewports do not hijack the main window's selected conversation.
- **Two-layer preview bar and guarded auto-send** (`products/maka/workbench/app/floating/voiceRelay.ts`, `RelayBar.tsx`, `relayJournal.ts`):
  - Displays both the raw captured input (`raw`) and the refined draft (`text`).
  - Complete, unambiguous read-only commands matching `canAutoSend` enter a **1,500 ms** countdown before atomic submission, followed by a **2,000 ms** post-send stop/undo window (`stopRelay`), with follow-up refinements delivered via `steerSelection` (`delivery: "steer"`).
  - Ambiguous, incomplete, or side-effecting instructions set `deadline: null` and pause for explicit confirmation.

## 9. Settings Page and Main-Window Call History

### Baka Realtime Settings (`BakaRealtimeSettings.tsx`)

`products/maka/workbench/app/BakaRealtimeSettings.tsx` and `bakaRealtime.ts` consolidate all configuration into a single settings section (`Baka realtime`), persisted locally under `maka.baka.realtime`:

- **Mode switch**: `Desktop overlay only` (typing and hold-to-talk dictation) vs `Full duplex`.
- **Backend presets**:
  - `Local MiniCPM-o 5.5`: Default `http://127.0.0.1:19095`, probes live status (`Online`, `Warmed up`, `omni` or `audio` mode).
  - `OpenAI Realtime`: Reuses configured OpenAI credentials.
  - `Gemini Live`: Reuses configured Gemini credentials.
  - Each preset displays factual capability badges (`Voice`, `See screen`, `Use tools`) from `host.realtimeCapabilities()` and offers one-click `Test connection and microphone` (runs a real `RealtimeStart { test: true }` handshake plus live microphone level readout).
- **Screen permission & shortcuts**: Explicit `Allow screen access during live calls` toggle (noting automatic Baka overlay exclusion), read-only display of the fixed `Quick typing` shortcut (`mod+alt+shift+b` / `⌘⌥⇧B`), and custom shortcut recorders with conflict detection for `Hold to talk` and `Toggle live call`.

### Main-Window `VoiceCallCard`

`products/maka/workbench/app/VoiceCallCard.tsx` renders inline inside the Baka conversation stream (`plugins/agent/conversations/ui/Conversation.tsx`). Calls with zero utterances (`utterance_count == 0`) do not produce a card. Each non-empty call folds into a single card showing utterance count and (once the call finishes, `endedAt != null`) monospace duration, lazily paging finalized `CallUtterance` entries on expand via `bakaOutbox({ sessionId, callId, after, limit: 32 })`.

## 10. Module Map

| Area | Key Files |
| :--- | :--- |
| **Duplex audio (AEC & playout)** | `platform/audio-duplex/src/{lib,playout,macos,wasapi}.rs`, `platform/audio-duplex/src/voice.m` |
| **Physical stop** | `platform/computer-use/src/desktop/physical_stop.rs` |
| **Screen capture & window bounds** | `products/maka/desktop-shell/src/screen_capture.rs`, `screen_capture/{macos,windows}.rs`, `window_list.rs` |
| **Desktop realtime device runner** | `products/maka/desktop-shell/src/realtime.rs`, `realtime/{playback,screen}.rs`, `products/maka/workbench/src/bindings/realtime.rs` |
| **Host contracts & durable facts** | `plugins/agent/api/src/contract.rs`, `contract/baka.rs`, `plugins/agent/facts/src/{duplex,durable}.rs`, `plugins/agent/state/migrations/0127_realtime_calls.sql` |
| **Host realtime orchestration & context** | `plugins/agent/native/src/owner/realtime.rs`, `realtime/{connection,context,driver,stream}.rs`, `owner/baka.rs`, `owner/baka/choices.rs`, `owner/send.rs` |
| **Protocol adapters** | `plugins/agent/model/src/duplex/{mod,minicpm_omni_fc,openai_live,gemini_live}.rs` |
| **Fused glass overlay & `voice_relay`** | `products/maka/workbench/app/floating/{BakaCapsuleWindow,BakaFloatingPanel,FloatingOutbox,RelayBar}.tsx`, `floating/{FloatingOverlayController,voiceRelay,relayJournal,watchFloating,windowBounds}.ts` |
| **Capsule, settings & call card** | `products/maka/workbench/app/{BakaCapsule,BakaRealtimeSettings,VoiceCallCard}.tsx`, `app/bakaRealtime.ts`, `plugins/agent/conversations/ui/{Conversation,SessionSurface}.tsx` |
