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
  InteractionRequest,
  QuickToolsPlatform,
  QuickToolsPreferences,
  QuickToolsSettingsAnswer,
  QuickToolsShortcutFailure,
} from '../../../../packages/plugin-sdk/src/generated/runtime';

export type QuickToolsSettingsRequest = Extract<
  InteractionRequest,
  { kind: 'quick_tools_settings' }
>;

export type QuickToolsLocalField =
  | 'toolsEnabled'
  | 'launcherShortcut'
  | 'commands'
  | 'clipboardHistoryLimit'
  | 'quickQaSyncQuestions'
  | 'screenshot';

export type QuickToolsShortcutReconciler = (
  next: QuickToolsPreferences,
) => Promise<QuickToolsShortcutFailure[]>;

export interface QuickToolsAgentBridge {
  readonly clientId: string;
  readonly platform: QuickToolsPlatform;
  applyFromConfirmation(request: QuickToolsSettingsRequest): Promise<QuickToolsSettingsAnswer>;
}

type LocalChangeListener = (field: QuickToolsLocalField) => void;
type ExternalApplyListener = (settings: QuickToolsPreferences) => void;

interface QuickToolsBusState {
  localChangeListeners: Set<LocalChangeListener>;
  externalApplyListeners: Set<ExternalApplyListener>;
  shortcutReconciler: QuickToolsShortcutReconciler | null;
  agentBridge: QuickToolsAgentBridge | null;
  applyingExternal: number;
}

// Bundled UI plugins execute in the same JS runtime as the workbench but with separate
// module instances; share the bus via a global symbol (matching app/locale.ts).
const BUS_KEY = Symbol.for('maka.workbench.quickToolsSettingsBus');
const globals = globalThis as Record<symbol, QuickToolsBusState | undefined>;

function state(): QuickToolsBusState {
  return (
    globals[BUS_KEY] ??
    (globals[BUS_KEY] = {
      localChangeListeners: new Set(),
      externalApplyListeners: new Set(),
      shortcutReconciler: null,
      agentBridge: null,
      applyingExternal: 0,
    })
  );
}

/** Called by Settings UI owners whenever a user manually edits a whitelisted QuickTools field. */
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

/** Called after an Agent apply writes Storage so mounted UI signals update immediately. */
export function publishQuickToolsExternalApply(settings: QuickToolsPreferences): void {
  const bus = state();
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
  return () => {
    if (bus.agentBridge === bridge) {
      bus.agentBridge = null;
    }
  };
}

export function getQuickToolsAgentBridge(): QuickToolsAgentBridge | null {
  return state().agentBridge;
}
