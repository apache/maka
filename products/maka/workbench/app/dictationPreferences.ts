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

import { host } from 'maka/host';
import { platform, signal, Storage } from 'nsh';
import type {
  ConnectionVersionBasis,
  DictationPolicy,
  DictationProtocol,
  SettingsAssistantPreferences,
  SettingsDictationChoice,
  SettingsDictationResolved,
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  buildDictationPolicyForConnection,
  canonicalDictationPolicy,
  dictationSummaryParts,
  LEGACY_DICTATION_CONNECTION_ID,
  resolveEffectiveDictationSelection,
} from './dictationSettingsCore';
import { tr } from './locale';
import { settingsValue } from './settingsOperations';

export const supportsDictation = () =>
  (platform.os === 'macos' || platform.os === 'windows') && platform.idiom !== 'terminal';

type LocalPreference = 'enabled' | 'connection' | 'listenOnOpen' | 'microphone';
type LegacyConnection = { name: string; basis: ConnectionVersionBasis };
type RevisionListener = (revision: number) => void;

const symbol = Symbol.for('maka.dictation.preferences');

function toChoiceFromLegacyConnection(item: LegacyConnection): SettingsDictationChoice {
  return {
    name: item.name,
    providerName: 'deepseek',
    basis: item.basis,
    supportedProtocols: ['deepseek_tools_asr'],
    defaultProtocol: 'deepseek_tools_asr',
    defaultModel: null,
    backendKind: 'connection',
    executionSite: 'settings_host',
    audioDestination: 'remote_endpoint',
    recognitionMode: 'batch',
    isLoopback: false,
    endpointHost: 'api.deepseek.com',
    hasCredential: true,
    apiKeyRequired: true,
    ready: true,
    blockedReason: null,
  };
}

function preferences() {
  const enabled = signal(false);
  const listenOnOpen = signal(true);
  const microphone = signal('');
  const selectedLegacy = signal('');
  const policyRevision = signal<number | null>(null);
  const policy = signal<DictationPolicy>({});
  const choices = signal<SettingsDictationChoice[]>([]);
  const resolved = signal<SettingsDictationResolved | null>(null);
  const legacy = signal(false);
  const busy = signal(false);
  const error = signal('');
  const revisionListeners = new Set<RevisionListener>();
  let initialization: Promise<void> | undefined;
  let generation = 0;

  const prefix = () => host.dictationStoragePrefix();
  const initialize = () =>
    (initialization ??= Promise.all([
      Storage.getItem(prefix() + 'listenOnOpen').then((v) => listenOnOpen.set(v !== 'false')),
      Storage.getItem(prefix() + 'enabled').then((v) => enabled.set(v === 'true')),
      Storage.getItem(prefix() + 'microphone').then((v) => microphone.set(v ?? '')),
      Storage.getItem(prefix() + 'connection').then((v) => selectedLegacy.set(v ?? '')),
    ])
      .then(() => {})
      .catch((e) => error.set(String(e))));

  const applyPreferences = (prefs: SettingsAssistantPreferences) => {
    policyRevision.set(prefs.revision);
    policy.set(prefs.dictation ?? {});
    choices.set(prefs.dictationChoices ?? []);
    resolved.set(prefs.dictationResolved ?? null);
  };

  const refresh = async () => {
    await initialize();
    const run = ++generation;
    const prefs = (await host.query(
      'settings',
      'assistantPreferences',
      {},
    )) as Partial<SettingsAssistantPreferences> | null;
    if (run !== generation) return;
    if (prefs && typeof prefs.revision === 'number' && Array.isArray(prefs.dictationChoices)) {
      applyPreferences(prefs as SettingsAssistantPreferences);
    } else {
      const items = (await host.query('settings', 'dictationConnections', {})) as
        | LegacyConnection[]
        | null;
      if (run !== generation) return;
      choices.set((items ?? []).map(toChoiceFromLegacyConnection));
      resolved.set(null);
    }
    legacy.set(enabled() && host.legacyDictationKey());
    error.set('');
  };

  const selection = () =>
    resolveEffectiveDictationSelection({
      policy: policy(),
      choices: choices(),
      resolved: resolved(),
      legacyStorageSelection: selectedLegacy(),
      hasLegacyKey: legacy(),
    });

  const useLegacy = () => selection().kind === 'legacy';

  const current = () => {
    const active = selection();
    return active.kind === 'choice' ? active.choice : undefined;
  };

  const commitPolicy = async (nextPolicy: DictationPolicy) => {
    const canonical = canonicalDictationPolicy(nextPolicy);
    if (policyRevision() === null) await refresh();
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const rev = policyRevision();
      if (rev === null) throw new Error(tr('Could not save dictation settings.'));
      const { reply } = (await host.settingsMutation('settings', 'updateAssistantPreferences', {
        expectedRevision: rev,
        mutation: { kind: 'dictation', value: canonical },
      })) as { reply: unknown };
      const result = settingsValue(reply) as SettingsPreferencesUpdated;
      if (result.kind === 'committed') {
        policyRevision.set(result.revision);
        policy.set(canonical);
        for (const listener of revisionListeners) listener(result.revision);
        await refresh();
        return;
      }
      if (result.kind === 'revision_conflict') {
        await refresh();
        continue;
      }
      throw new Error(tr('Could not save dictation settings.'));
    }
    throw new Error(tr('These settings changed elsewhere. Reload before saving again.'));
  };

  const updateLocal = async (field: LocalPreference, value: string, enable = false) => {
    if (busy()) throw new Error(tr('Dictation settings are being saved.'));
    busy.set(true);
    try {
      await initialize();
      await Storage.setItem(prefix() + field, value);
      if (field === 'enabled') enabled.set(value === 'true');
      else if (field === 'listenOnOpen') listenOnOpen.set(value === 'true');
      else if (field === 'microphone') microphone.set(value);
      else selectedLegacy.set(value);
      if (enable && !enabled()) {
        await Storage.setItem(prefix() + 'enabled', 'true');
        enabled.set(true);
      }
      if (field === 'microphone') error.set('');
      else if (enabled()) await refresh();
    } finally {
      busy.set(false);
    }
  };

  const updatePolicy = async (
    mutator: (currentPolicy: DictationPolicy) => DictationPolicy,
    options?: { enable?: boolean; clearLegacySelection?: boolean },
  ) => {
    if (busy()) throw new Error(tr('Dictation settings are being saved.'));
    busy.set(true);
    try {
      await initialize();
      if (policyRevision() === null) await refresh();
      if (options?.clearLegacySelection && selectedLegacy()) {
        await Storage.setItem(prefix() + 'connection', '');
        selectedLegacy.set('');
      }
      if (options?.enable && !enabled()) {
        await Storage.setItem(prefix() + 'enabled', 'true');
        enabled.set(true);
      }
      await commitPolicy(mutator(policy()));
      error.set('');
    } finally {
      busy.set(false);
    }
  };

  const selectConnection = async (connectionId: string, enable = false) => {
    if (connectionId === LEGACY_DICTATION_CONNECTION_ID) {
      await updatePolicy((currentPolicy) => ({ ...currentPolicy, target: undefined }), { enable });
      await Storage.setItem(prefix() + 'connection', LEGACY_DICTATION_CONNECTION_ID);
      selectedLegacy.set(LEGACY_DICTATION_CONNECTION_ID);
      return;
    }
    if (
      policyRevision() === null ||
      !choices().some((c) => c.basis.connectionId === connectionId)
    ) {
      await refresh();
    }
    const choice = choices().find((c) => c.basis.connectionId === connectionId);
    if (!choice) {
      await updateLocal('connection', connectionId, enable);
      return;
    }
    await updatePolicy(
      (currentPolicy) => buildDictationPolicyForConnection(currentPolicy, choice),
      { enable, clearLegacySelection: true },
    );
  };

  return {
    enabled,
    listenOnOpen,
    microphone,
    selected: selectedLegacy,
    policyRevision,
    policy,
    choices,
    connections: choices,
    resolved,
    legacy,
    busy,
    error,
    initialize,
    refresh,
    selection,
    current,
    useLegacy,
    syncPreferences: (prefs: SettingsAssistantPreferences) => {
      applyPreferences(prefs);
      legacy.set(enabled() && host.legacyDictationKey());
    },
    syncRevision: (rev: number) => {
      if (policyRevision() !== null) policyRevision.set(rev);
    },
    onRevisionCommitted: (listener: RevisionListener) => {
      revisionListeners.add(listener);
      return () => {
        revisionListeners.delete(listener);
      };
    },
    save: (field: LocalPreference, value: string) =>
      updateLocal(field, value).catch((e) => error.set(e instanceof Error ? e.message : String(e))),
    selectConnection: (connectionId: string) =>
      selectConnection(connectionId, false).catch((e) =>
        error.set(e instanceof Error ? e.message : String(e)),
      ),
    selectProtocol: (protocol: DictationProtocol) => {
      const choice = current();
      if (!choice) return Promise.resolve();
      return updatePolicy((currentPolicy) =>
        buildDictationPolicyForConnection(currentPolicy, choice, protocol),
      ).catch((e) => error.set(e instanceof Error ? e.message : String(e)));
    },
    setAllowLoopback: (allowLoopback: boolean) =>
      updatePolicy((currentPolicy) => ({ ...currentPolicy, allowLoopback })).catch((e) =>
        error.set(e instanceof Error ? e.message : String(e)),
      ),
    saveParameters: (params: { model?: string; language?: string; prompt?: string }) => {
      const active = selection();
      if (active.kind !== 'choice') return Promise.resolve();
      return updatePolicy((currentPolicy) => {
        const withTarget = buildDictationPolicyForConnection(
          currentPolicy,
          active.choice,
          active.protocol,
          params.model,
        );
        return {
          ...withTarget,
          language: params.language,
          prompt: params.prompt,
        };
      }).catch((e) => error.set(e instanceof Error ? e.message : String(e)));
    },
    enableForConnection: (id: string) => selectConnection(id, true),
    description: () => {
      const parts = dictationSummaryParts(enabled(), selection());
      if (parts.kind === 'off') return tr('Off');
      if (parts.kind === 'legacy') return tr('Saved dictation key');
      if (parts.kind === 'unconfigured') return tr('Choose a model connection');
      return parts.detail ? `${parts.name} · ${parts.detail}` : parts.name;
    },
    async recordingConnection() {
      await initialize();
      if (!enabled()) throw new Error(tr('Dictation is off'));
      await refresh();
      if (!enabled()) throw new Error(tr('Dictation is off'));
      const active = selection();
      if (active.kind === 'choice') {
        if (active.blockedReason === 'loopback_not_authorized') {
          throw new Error(
            tr('Allow local loopback endpoints in Dictation settings to use this connection.'),
          );
        }
        if (active.blockedReason === 'missing_credential') {
          throw new Error(tr('Configure an API key for this connection in Models settings first.'));
        }
        if (active.blockedReason === 'missing_model') {
          throw new Error(tr('Enter a transcription model name in Dictation settings first.'));
        }
        if (active.blockedReason) {
          throw new Error(tr('Choose a transcription connection in Dictation settings.'));
        }
        return active.choice.basis;
      }
      if (active.kind === 'legacy') return undefined;
      throw new Error(tr('Choose a transcription connection in Dictation settings.'));
    },
  };
}

const globals = globalThis as { [symbol]?: ReturnType<typeof preferences> };
export const dictationPreferences = (globals[symbol] ??= preferences());
