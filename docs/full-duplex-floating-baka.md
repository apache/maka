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

**Baka** is Maka's persistent personal coordinator Agent that tracks user goals, delegates work, and coordinates background tasks across conversations (see [Architecture](../ARCHITECTURE.md)). Floating Baka extends Baka outside the main Maka window into an always-available desktop presence: an independent translucent **floating capsule** docked along the screen edge that supports live voice, screen-aware assistance, and quick text or dictation input while sharing the exact same identity, memory, and conversation history as the main Baka conversation.

## 1. System Boundaries and Core Invariants

Maka splits desktop runtime responsibilities across two processes:

- **Desktop client** (native runtime and desktop UI): owns hardware I/O and windowing, including duplex microphone/speaker audio, screen capture, desktop window geometry, physical input interruption, global shortcuts, and the floating capsule window.
- **Maka Host** (persistent background backend): owns SQLite conversation persistence, saved model connections and credentials, tool authorization and safety gates, context assembly, and Agent orchestration. The main Baka conversation can run directly against a model API or attach an external Agent executor (such as an independent coding agent runtime).

```mermaid
flowchart LR
  subgraph Client["Desktop Client (Hardware I/O & Overlay)"]
    Audio["Unified Duplex Audio Engine"]
    Screen["Self-Excluding Screen Capture"]
    Guard["Physical Input Stop Guard"]
    Overlay["Floating Capsule & Shortcuts"]
  end

  subgraph Host["Maka Host (State, Policy & Orchestration)"]
    Driver["Realtime Call Driver"]
    Adapters["Four Protocol Adapters"]
    Conn["Connections & Network Policy"]
    Session["Main Baka Conversation & Tools"]
    Store["SQLite Event Log"]
  end

  Upstream["Realtime Model Endpoints"]

  Audio <-->|"Duplex audio & playout receipts"| Driver
  Screen -->|"Downsampled screen frames"| Driver
  Guard -->|"Physical Esc interrupt"| Driver
  Overlay <-->|"Overlay state, movement & quick input"| Session
  Driver <--> Adapters
  Adapters <--> Conn
  Conn <--> Upstream
  Driver <-->|"Context, utterances & tool routing"| Session
  Session <--> Store
```

Three architectural invariants govern the entire design:

1. **One Baka identity, one source of truth**: A live call executes as a long-lived run inside the existing Baka conversation rather than a separate assistant or history store. Hanging up never stops background work, closing the floating panel preserves conversation state, and switching realtime protocols keeps the same memory and history. Persistence enforces at most one active local live call per Baka conversation; finalized utterances and tool outcomes append directly to the main conversation stream, where each non-empty call folds into an inline summary card loaded on demand without disturbing unread state.
2. **Two clock loops**: Local audio capture, playout, barge-in interruption, and physical emergency stop operate at frame-level latency on the desktop client, decoupled from multi-second tool calls and long-running background orchestration on Host.
3. **Non-intrusive desktop coexistence**: The floating capsule avoids stealing keyboard focus, lets pointer events pass through inactive regions, excludes itself from live screen sharing, and always yields to user placement and physical input.

## 2. Four Realtime Protocols and Unified Connections

**Connections** is Maka's centralized registry for saved model endpoints and credentials. When opening a live call, all four peer realtime protocols (**OpenAI Live**, **OpenAI Realtime**, **Gemini Live**, and **MiniCPM-o**) read their transport target and authentication headers from saved Connections on Host together with Host's global network proxy settings, instead of duplicating endpoint or key configuration in Baka preferences. Connection and microphone diagnostics run only when explicitly triggered by the user, avoiding unsolicited background sockets or audio probes.

| Protocol | Audio cadence | Vision input | Tool and context model | Interruption and finalization |
| :--- | :--- | :--- | :--- | :--- |
| **OpenAI Live** | Continuous audio stream | Voice only | Client delegation (model emits structured intent, Host executes and returns context) | Continuous input clock with local endpointing; mid-speech interrupt persists only the provably played prefix |
| **OpenAI Realtime** | Continuous audio stream | Voice only | Native tool calling; dynamic context enters through tool results | Server turn detection (local endpoint fallback if disabled); interrupted assistant speech is discarded |
| **Gemini Live** | Continuous audio stream with idle silence keep-alive | Optional screen frames | Native tool calling; dynamic context enters through tool results | Stream-level playout confirmation; interrupted assistant speech is discarded |
| **MiniCPM-o** | Fixed 1-second audio units | Audio only or omni mode (one frame per audio unit) | Native tool calling plus standalone context events | Unit-level playout confirmation; mid-speech interrupt persists only the provably played prefix |

Host isolates wire differences behind a thin protocol adapter contract. The shared call driver handles session lifecycle, context injection, playout accounting, and tool dispatch, while each adapter declares its actual capabilities (audio framing, vision mode, tool versus delegation support, and silence keep-alive) rather than faking uniform protocol semantics.

## 3. Shared Context, Playout-Backed History, and Tool Routing

### Playout-Backed Transcript Finalization

Interim recognition captions remain in memory for live subtitles and are never persisted. User transcription and finalization follow each protocol's capabilities: MiniCPM-o does not emit user transcripts, Gemini Live and OpenAI Realtime rely on server transcript events, and OpenAI Live pairs a client-maintained continuous audio clock with local endpointing to handle late or reordered transcripts. Baka's spoken replies commit strictly against real hardware playout receipts reported by the desktop audio engine, ensuring stored history reflects what the user actually heard rather than unplayed buffered audio.

### Three-Tier Context Projection

Opening a live call projects the main Baka conversation into a bounded bootstrap context across three priority tiers: pinned memory, open decisions, and active work items first; a deterministic history summary second (when history grows long, Host refreshes a summary in the background without starting duplicate summary jobs for the same conversation, or falls back directly to rule-based trimming when an external Agent executor is active so no extra summary model is required); and recent raw exchanges third. Call setup never waits for background summarization, and stable system instructions plus fixed tool declarations preserve prompt prefix caching on both the main conversation and realtime backends.

### Tiered Tool Routing and Voice Confirmation

Low-latency operations (controlling the floating capsule, lightweight reads, and authorized desktop actions) run directly inside the live call, while complex orchestration and background worker control delegate asynchronously to the same main Baka conversation so voice stays responsive. Local voice barge-in cuts off audio playback, whereas physical `Esc` sends an independent Host interrupt signal to stop active and queued desktop actions. Voice resolution of open decision cards is offered only on protocols that produce user transcripts, and Host requires the confirmation to bind to the latest committed user utterance from the active call arriving after the card was issued.

## 4. Client Audio, Screen Sharing, and Desktop Control Safety

### Unified Duplex Audio Engine

Live calls, hold-to-talk dictation, and multi-participant audio rooms share one native audio layer. It uses platform-native voice processing and acoustic echo cancellation (AEC) on macOS and Windows to support speakerphone use without headphones. Frame-level playout cuts off immediately on local barge-in without waiting for a network round trip and reports exact playback completion or interruption back to Host.

### Self-Excluding, Cursor-Aware Screen Sharing

Screen capture activates only with explicit user permission, downsampling, deduplicating, and rate-limiting frames on the client before streaming to Host. At the OS capture layer, Baka's own floating window is excluded by default to prevent visual feedback loops where a vision model reacts to its own UI. Live screen sharing composites the mouse cursor into the stream and includes cursor movement in frame deduplication so pointing at static content still triggers an update; interactive region screenshots keep the cursor hidden for clean captures.

### Gated Desktop Control and Physical Emergency Stop

Direct desktop automation (OS-level mouse and keyboard input) during a live call is double-gated: the user must turn on both screen access and desktop control in settings, and the Baka conversation's own permission policy must allow it (for instance, read-only mode disables desktop control, and Host approval prompts still guard sensitive operations). A cross-platform physical input guard monitors real user hardware input while ignoring Maka's own synthetic automation events and supports repeated stops across a long call. Pressing `Esc` immediately interrupts both the active desktop action and any queued actions, and hanging up cancels all in-flight Host desktop actions immediately while audio drains.

## 5. Floating Baka Capsule and Desktop Interaction

### Single-Window Capsule and Presentation Control

Users can run in `Desktop overlay only` mode for quick text, voice input, and pushed panels, or enable `Live interaction` for live voice and screen-aware calls. Floating Baka runs as one non-activating translucent window: at rest it stays a compact capsule, expanding into a content panel only when Baka pushes an item requiring attention (a message, decision card, task handoff, interactive view, or live conversation) or when the user opens it manually. Baka can also hide the overlay without affecting conversation history. Inactive areas pass clicks through to underlying windows, and keyboard focus is taken only while editing text without interrupting active IME composition.

### Auto-Avoidance, User Pinning, and Agent Movement

By default, the capsule reads desktop window geometry to dock along screen edges while avoiding foreground windows and display cutouts. Dragging the capsule pins it unconditionally to the user's chosen position; right-clicking offers `Auto-position` to clear the pin and resume automatic avoidance. Baka can also move the capsule independently of opening or changing panel content: jumping to the cursor, a 9-grid screen anchor, normalized coordinates on the active display, or returning to automatic avoidance, reusing the same pin mechanism so manual drags and Agent moves stay predictable.

### Temporary Hide, Tray Restore, and Customizable Shortcuts

In standby mode (with live interaction enabled but no active call, dictation, or pushed panel), users can temporarily hide the capsule from its secondary hide control or right-click menu and restore it from the system tray without turning off live interaction. Starting a live call, holding to dictate, or receiving a new desktop display or move command clears temporary hide automatically. Shortcuts for quick typing, hold-to-talk dictation, and live-call toggle are all customizable, share unified cross-hotkey conflict detection across desktop commands, and take effect immediately without restart.

### Isolated Draft, Dictation, and Panel Voice Input

Floating text input and panel voice input use an isolated draft slot that never overwrites the main window's unsent draft or switches its active conversation. Two voice-to-text paths serve distinct roles: hold-to-talk dictation inserts raw transcribed text directly into the focused input field on release, while the floating panel's microphone input previews raw speech alongside a cleaned draft. In panel voice input, clear, low-risk requests can auto-send after a brief cancellable countdown, while ambiguous or higher-risk requests wait for explicit confirmation; after sending, users can withdraw queued messages or stop an active run, and spoken follow-ups attach as in-flight steering input.

## 6. Key Engineering Tradeoffs

- **Hardware I/O on the client, state and authority on Host**: Platform-native AEC, instantaneous barge-in cutoffs, OS-level capture exclusion, and physical `Esc` interception require native desktop execution and millisecond responsiveness. Keeping credentials, network policy, SQLite history, and permission checks on Host maintains one unified security and persistence authority across desktop, terminal, and remote clients.
- **Explicit protocol capabilities over leaky uniformity**: The four realtime protocols differ structurally in audio framing, vision delivery, server clock progression, and tool versus delegation flows. Exposing those differences through structured capability declarations keeps the shared call driver small and honest instead of hiding incompatibilities behind fragile emulation.
- **Decoupled live voice loop with shared conversation memory**: Restricting the realtime loop to low-latency voice, vision, and direct actions while delegating multi-step work back to the same Baka conversation preserves conversational responsiveness without splitting memory, approvals, or prompt prefix caches.
- **Live-only cursor visibility and motion deduplication**: Showing the cursor only in live screen sharing and treating cursor movement as a frame change lets users point at static screens naturally during a call, while keeping region screenshots cursor-free avoids cluttering captured images.
