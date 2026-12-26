/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import type {
  AgentQuickToolsApplyResultInput_ClipboardHistoryLimit as ClipboardHistoryLimit,
  AgentQuickToolsApplyResultInput_QuickCommandChoice as QuickCommandChoice,
  AgentQuickToolsApplyResultInput_QuickToolsInputSourceMode as QuickToolsInputSourceMode,
  AgentQuickToolsApplyResultInput_QuickToolsPreferenceChange as QuickToolsPreferenceChange,
  AgentQuickToolsApplyResultInput_QuickToolsPreferences as QuickToolsPreferences,
  AgentQuickToolsApplyResultInput_QuickToolsScreenshotPreferences as QuickToolsScreenshotPreferences,
  AgentQuickToolsApplyResultInput_QuickToolsSettingsAnswer as QuickToolsSettingsAnswer,
  AgentQuickToolsApplyResultInput_QuickToolsShortcutFailure as QuickToolsShortcutFailure,
  AgentQuickToolsApplyResultInput_ScreenshotInkColor as ScreenshotInkColor,
  AgentQuickToolsApplyResultInput_ScreenshotInkSize as ScreenshotInkSize,
  AgentQuickToolsConnectInput_QuickToolCommandInfo as QuickToolCommandInfo,
  AgentQuickToolsConnectInput_QuickToolsPlatform as QuickToolsPlatform,
} from '../../../../packages/plugin-sdk/src/generated/methods';

export type {
  ClipboardHistoryLimit,
  QuickCommandChoice,
  QuickToolCommandInfo,
  QuickToolsInputSourceMode,
  QuickToolsPlatform,
  QuickToolsPreferenceChange,
  QuickToolsPreferences,
  QuickToolsScreenshotPreferences,
  QuickToolsSettingsAnswer,
  QuickToolsShortcutFailure,
  ScreenshotInkColor,
  ScreenshotInkSize,
};

export type QuickToolsLocalField =
  | 'toolsEnabled'
  | 'launcherShortcut'
  | 'defaultInputSource'
  | 'commands'
  | 'clipboardHistoryLimit'
  | 'quickQaSyncQuestions'
  | 'screenshot';

export type QuickToolsShortcutReconciler = (
  next: QuickToolsPreferences,
  changedFields?: ReadonlySet<string>,
) => Promise<QuickToolsShortcutFailure[]>;

export interface QuickToolsAgentBridge {
  readonly clientId: string;
  readonly platform: QuickToolsPlatform;
  readonly connected: boolean;
  resolveCommandTitle(entryKey: string): string | undefined;
}

type LocalChangeListener = (field: QuickToolsLocalField) => void;
type ExternalApplyListener = (settings: QuickToolsPreferences) => void;
type AgentBridgeListener = (bridge: QuickToolsAgentBridge | null) => void;

interface QuickToolsBusState {
  localChangeListeners: Set<LocalChangeListener>;
  externalApplyListeners: Set<ExternalApplyListener>;
  agentBridgeListeners: Set<AgentBridgeListener>;
  shortcutReconciler: QuickToolsShortcutReconciler | null;
  agentBridge: QuickToolsAgentBridge | null;
  applyingExternal: number;
}

// Bundled UI plugins execute in the same JS runtime as the workbench with separate
// module instances; share the bus via a global symbol (matching app/locale.ts).
const BUS_KEY = Symbol.for('maka.workbench.quickToolsSettingsBus');
const globals = globalThis as Record<symbol, QuickToolsBusState | undefined>;

function state(): QuickToolsBusState {
  return (
    globals[BUS_KEY] ??
    (globals[BUS_KEY] = {
      localChangeListeners: new Set(),
      externalApplyListeners: new Set(),
      agentBridgeListeners: new Set(),
      shortcutReconciler: null,
      agentBridge: null,
      applyingExternal: 0,
    })
  );
}

function emitAgentBridge(bus: QuickToolsBusState): void {
  for (const listener of [...bus.agentBridgeListeners]) {
    try {
      listener(bus.agentBridge);
    } catch {
      // Isolate individual listener failures from bridge transitions.
    }
  }
}

export function notifyQuickToolsLocalChange(field: QuickToolsLocalField): void {
  const bus = state();
  if (bus.applyingExternal > 0) return;
  for (const listener of [...bus.localChangeListeners]) {
    try {
      listener(field);
    } catch {
      // Isolate individual listener failures from user edits.
    }
  }
}

export function subscribeQuickToolsLocalChange(listener: LocalChangeListener): () => void {
  const bus = state();
  bus.localChangeListeners.add(listener);
  return () => {
    bus.localChangeListeners.delete(listener);
  };
}

export function publishQuickToolsExternalApply(settings: QuickToolsPreferences): void {
  const bus = state();
  // Guard against echoing agent-applied writes back as local user edits.
  bus.applyingExternal += 1;
  try {
    for (const listener of [...bus.externalApplyListeners]) {
      try {
        listener(settings);
      } catch {
        // Isolate individual listener failures from apply settlement.
      }
    }
  } finally {
    bus.applyingExternal -= 1;
  }
}

export function subscribeQuickToolsExternalApply(listener: ExternalApplyListener): () => void {
  const bus = state();
  bus.externalApplyListeners.add(listener);
  return () => {
    bus.externalApplyListeners.delete(listener);
  };
}

export function registerQuickToolsShortcutReconciler(
  reconciler: QuickToolsShortcutReconciler,
): () => void {
  const bus = state();
  bus.shortcutReconciler = reconciler;
  return () => {
    if (bus.shortcutReconciler === reconciler) {
      bus.shortcutReconciler = null;
    }
  };
}

export function getQuickToolsShortcutReconciler(): QuickToolsShortcutReconciler | null {
  return state().shortcutReconciler;
}

export function registerQuickToolsAgentBridge(bridge: QuickToolsAgentBridge): () => void {
  const bus = state();
  bus.agentBridge = bridge;
  emitAgentBridge(bus);
  return () => {
    if (bus.agentBridge?.clientId === bridge.clientId) {
      bus.agentBridge = null;
      emitAgentBridge(bus);
    }
  };
}

export function updateQuickToolsAgentBridge(bridge: QuickToolsAgentBridge): void {
  const bus = state();
  if (bus.agentBridge?.clientId !== bridge.clientId) return;
  bus.agentBridge = bridge;
  emitAgentBridge(bus);
}

export function getQuickToolsAgentBridge(): QuickToolsAgentBridge | null {
  return state().agentBridge;
}

export function subscribeQuickToolsAgentBridge(listener: AgentBridgeListener): () => void {
  const bus = state();
  bus.agentBridgeListeners.add(listener);
  return () => {
    bus.agentBridgeListeners.delete(listener);
  };
}
