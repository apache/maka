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

# Keyboard controls for macOS plugin views

Use NSH’s `nativeComponent` in the workbench view. The shell registers these controls on macOS. Mount the mapping control in the settings view for the lifetime of the activation.

| Native name | Props | Events | Ref commands |
| --- | --- | --- | --- |
| `maka.keyRecorder` | — | `key`, `focus`, `blur` | — |
| `maka.keyEvents` | — | `key`, `focus`, `blur` | — |
| `maka.keyMapping` | `rules` | `status` | `status`, `deactivate` |

The user clicks a capture button to arm it. Both controls emit `onFocus({})` when armed and `onBlur({})` when disarmed. Losing first responder or key-window status disarms them. The recorder emits the first key down, including Escape, then disarms. The inspector emits focused key downs, ups, and modifier changes. Plain Escape ends inspection. Each `onKey` receives `{phase: "down" | "up" | "modifiers", keyCode: number, modifiers: number, repeat: boolean}`. Key codes identify physical Carbon keys. Modifier bits are Shift 1, Control 2, Option 4 and Command 8. Each event contains only those four modifier bits.

Pass 1–64 objects with integer fields `fromKey`, `toKey`, `fromModifiers` and `toModifiers`. For example, `[{fromKey: 0, fromModifiers: 2, toKey: 11, toModifiers: 8}]` maps Control+A to Command+B on a US physical keyboard. Source chords must be unique. Supported physical positions cover A–Z, 0–9, Space, Return, Escape, Tab, backward Delete and the arrows.

The native button opens a sheet listing the exact mappings and their system-wide scope. Confirmation enables that snapshot. The activating control exclusively owns it for the process. Changing or removing rules, clicking Disable, sending `deactivate`, or unmounting the control revokes it and cancels pending confirmation. Unmount the control when the plugin is disabled. Store draft rules in plugin storage. Every activation requires fresh confirmation, including after restart.

After mount, call `ref.command("status", {})` and wait for `onStatus({status})` to detect support. The reported values are `inactive`, `active`, `permissionRequired`, `secureInput`, `invalidRules`, `unavailable`, `busy` and `cancelled`. Query again when displaying status after returning to the view. macOS can revoke access while the view is idle.
