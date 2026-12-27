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

import { cleanup, openUrl, signal } from 'nsh';
import type {
  DecisionPolicy,
  DecisionsApiUpdate,
  DecisionsProtocol,
  DecisionsSettings,
  DecisionsSnapshot,
  SettingsAssistantPreferences,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import { sameValue } from '../../../../plugins/shared/value';
import type { Host } from './host';
import { tr } from './locale';
import { createSettingsDiscard } from './settingsDiscard';
import { settingsRejection, type SettingsOperations } from './settingsOperations';
import { UiError } from './text';

export interface DecisionProtocolPreset {
  protocol: DecisionsProtocol;
  label: string;
  defaultUrl: string;
  defaultModel: string;
  apiKeyUrl: string;
}

export const DECISION_PROTOCOL_PRESETS: readonly DecisionProtocolPreset[] = [
  {
    protocol: 'jev',
    label: 'JEV',
    defaultUrl: 'https://api.typesafe.ai/v1/systemone',
    defaultModel: 'jev-latest',
    apiKeyUrl: 'https://typesafe.ai',
  },
  {
    protocol: 'openai_decisions',
    label: 'OpenAI Decisions',
    defaultUrl: 'https://api.openai.com/v1/decisions',
    defaultModel: 'gpt-6-luna',
    apiKeyUrl: 'https://platform.openai.com/api-keys',
  },
  {
    protocol: 'gemini_decisions',
    label: 'Gemini Decisions',
    defaultUrl: 'https://generativelanguage.googleapis.com/v1beta/decisions',
    defaultModel: 'gemini-decision-2',
    apiKeyUrl: 'https://aistudio.google.com/apikey',
  },
];

export function decisionProtocolPreset(protocol: DecisionsProtocol): DecisionProtocolPreset {
  return (
    DECISION_PROTOCOL_PRESETS.find((item) => item.protocol === protocol) ??
    DECISION_PROTOCOL_PRESETS[0]!
  );
}

const DEFAULT_DECISION_POLICY: DecisionPolicy = {
  recommendTools: true,
  recommendSkills: true,
  computerRisk: false,
  dynamicEffort: false,
};

export function createDecisionModelSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  onPreferencesCommitted?: (revision: number) => void,
) {
  const snapshot = signal<DecisionsSnapshot | null>(null);
  const draft = signal<DecisionsSettings | null>(null);
  const timeoutText = signal('8000');
  const apiKey = signal('');
  const editing = signal(false);
  const loading = signal(false);
  const supported = signal(true);
  const preferencesRevision = signal<number | null>(null);
  const policy = signal<DecisionPolicy>(DEFAULT_DECISION_POLICY);
  let generation = 0;
  let prefGeneration = 0;

  cleanup(() => {
    generation += 1;
    prefGeneration += 1;
    apiKey.set('');
  });

  const applySnapshot = (value: DecisionsSnapshot) => {
    const previousUrl = snapshot()?.settings.url;
    if (previousUrl !== undefined && previousUrl !== value.settings.url) {
      apiKey.set('');
    }
    snapshot.set(value);
    draft.set({ ...value.settings });
    timeoutText.set(String(value.settings.timeoutMs));
  };

  const observePreferences = (value: SettingsAssistantPreferences) => {
    const currentRevision = preferencesRevision();
    if (currentRevision !== null && value.revision < currentRevision) return;
    preferencesRevision.set(value.revision);
    policy.set(value.decisions ?? DEFAULT_DECISION_POLICY);
  };

  const loadPreferences = async (throwOnError = false) => {
    if (!active()) return;
    const request = ++prefGeneration;
    try {
      const value: SettingsAssistantPreferences = await host.query(
        'settings',
        'assistantPreferences',
        {},
      );
      if (prefGeneration !== request) return;
      observePreferences(value);
    } catch (error) {
      if (throwOnError) throw error;
    }
  };

  const load = async () => {
    if (!active()) return;
    const request = ++generation;
    loading.set(true);
    try {
      const available = await host.hasService('decisions_api');
      if (generation !== request) return;
      supported.set(available);
      if (!available) return;
      const value = (await host.query('decisions_api', 'snapshot', {})) as DecisionsSnapshot;
      if (generation === request) applySnapshot(value);
    } catch (reason) {
      if (generation === request) operations.report(reason);
    } finally {
      if (generation === request) loading.set(false);
    }
  };

  const parsedTimeout = () => {
    const trimmed = timeoutText().trim();
    if (!/^\d+$/.test(trimmed)) return null;
    const value = Number(trimmed);
    return Number.isSafeInteger(value) && value > 0 ? value : null;
  };

  const settingsDirty = () => {
    const saved = snapshot()?.settings;
    const value = draft();
    if (!saved || !value) return false;
    const timeout = parsedTimeout();
    return (
      !sameValue(saved, { ...value, timeoutMs: timeout ?? value.timeoutMs }) ||
      String(saved.timeoutMs) !== timeoutText().trim()
    );
  };

  const dirty = () => settingsDirty() || apiKey().trim().length > 0;

  const disabled = () =>
    loading() || operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;

  const ready = () => {
    const saved = snapshot();
    return !!saved && saved.settings.enabled && saved.configured;
  };

  const resetDraft = () => {
    const saved = snapshot();
    if (saved) applySnapshot(saved);
    apiKey.set('');
  };

  const discarding = createSettingsDiscard(dirty, resetDraft);

  const edit = <K extends keyof DecisionsSettings>(field: K, value: DecisionsSettings[K]) => {
    const current = draft();
    if (!current || disabled()) return;
    draft.set({ ...current, [field]: value });
  };

  const selectProtocol = (protocol: DecisionsProtocol) => {
    const current = draft();
    if (!current || disabled() || current.protocol === protocol) return;
    const nextPreset = decisionProtocolPreset(protocol);
    const isPresetUrl = DECISION_PROTOCOL_PRESETS.some(
      (preset) => preset.defaultUrl === current.url.trim(),
    );
    const isPresetModel = DECISION_PROTOCOL_PRESETS.some(
      (preset) => preset.defaultModel === current.model.trim(),
    );
    draft.set({
      ...current,
      protocol,
      url: !current.url.trim() || isPresetUrl ? nextPreset.defaultUrl : current.url,
      model: !current.model.trim() || isPresetModel ? nextPreset.defaultModel : current.model,
    });
  };

  const handleUpdate = (result: DecisionsApiUpdate): DecisionsSnapshot => {
    switch (result.kind) {
      case 'updated':
        applySnapshot(result.snapshot);
        return result.snapshot;
      case 'changed':
        throw new UiError('Decision model settings changed. Reload and try again.');
      case 'invalid':
        throw new UiError('Enter a valid endpoint URL, model, timeout and API key.');
    }
  };

  const save = () =>
    operations.run(async () => {
      let current = snapshot();
      const value = draft();
      if (!current || !value || !dirty()) return;
      const timeoutMs = parsedTimeout();
      if (timeoutMs === null) {
        throw new UiError('Timeout must be a positive number of milliseconds.');
      }
      const nextSettings: DecisionsSettings = {
        ...value,
        url: value.url.trim(),
        model: value.model.trim(),
        timeoutMs,
      };
      const targetUrl = settingsDirty() ? nextSettings.url : current.settings.url;
      const pendingKey = apiKey().trim();
      if (settingsDirty()) {
        const res = (await operations.mutate('decisions_api', 'save', {
          revision: current.revision ?? null,
          settings: nextSettings,
        })) as DecisionsApiUpdate;
        if (res.kind === 'updated' && pendingKey && res.snapshot.settings.url !== targetUrl) {
          applySnapshot(res.snapshot);
          apiKey.set('');
          throw new UiError('Decision model settings changed. Reload and try again.');
        }
        current = handleUpdate(res);
      }
      if (pendingKey) {
        if (current.settings.url !== targetUrl) {
          apiKey.set('');
          throw new UiError('Decision model settings changed. Reload and try again.');
        }
        const res = (await operations.mutate(
          'decisions_api',
          'credential',
          {
            url: targetUrl,
            revision: current.credentialRevision ?? null,
            target: { kind: 'api_key' },
            change: 'replace',
          },
          pendingKey,
        )) as DecisionsApiUpdate;
        handleUpdate(res);
        apiKey.set('');
      }
      operations.notice.set(tr('Decision model settings saved.'));
    });

  const removeApiKey = () =>
    operations.run(async () => {
      const current = snapshot();
      if (!current || !current.apiKeyConfigured) return;
      const res = (await operations.mutate('decisions_api', 'credential', {
        url: current.settings.url,
        revision: current.credentialRevision ?? null,
        target: { kind: 'api_key' },
        change: 'remove',
      })) as DecisionsApiUpdate;
      handleUpdate(res);
      apiKey.set('');
      operations.notice.set(tr('Decision model API key removed.'));
    });

  const discard = () => {
    if (!active() || disabled() || discarding.asking() || !dirty()) return;
    resetDraft();
    operations.error.set('');
    operations.notice.set('');
    return load();
  };

  const openApiKeyPage = () => {
    const protocol = draft()?.protocol ?? snapshot()?.settings.protocol ?? 'jev';
    const url = decisionProtocolPreset(protocol).apiKeyUrl;
    void openUrl(url).catch(operations.report);
  };

  const toggleFeature = (field: keyof DecisionPolicy) =>
    operations.run(async () => {
      if (preferencesRevision() === null) await loadPreferences(true);
      const expectedRevision = preferencesRevision();
      if (expectedRevision === null) return;
      const next: DecisionPolicy = { ...policy(), [field]: !policy()[field] };
      const reply = (await operations.mutate('settings', 'updateAssistantPreferences', {
        expectedRevision,
        mutation: { kind: 'decisions', value: next },
      })) as { kind: string; revision?: number };
      if (reply.kind === 'committed' && typeof reply.revision === 'number') {
        preferencesRevision.set(reply.revision);
        policy.set(next);
        onPreferencesCommitted?.(reply.revision);
        return;
      }
      if (reply.kind === 'revision_conflict') {
        preferencesRevision.set(null);
        await loadPreferences();
      }
      throw settingsRejection(reply);
    });

  const open = () => {
    if (disabled()) return;
    editing.set(true);
    if (!snapshot() && !loading()) void load();
  };

  const close = () => {
    editing.set(false);
    resetDraft();
  };

  const leave = (next: () => void) => {
    if (!editing()) {
      next();
      return;
    }
    discarding.leave(() => {
      editing.set(false);
      next();
    });
  };

  const back = () => {
    if (discarding.asking()) {
      discarding.keep();
      return false;
    }
    if (!editing()) return true;
    discarding.leave(() => editing.set(false));
    return false;
  };

  return {
    snapshot,
    draft,
    timeoutText,
    apiKey,
    editing,
    loading,
    supported,
    policy,
    ready,
    dirty,
    disabled,
    discarding,
    load,
    loadPreferences,
    observePreferences,
    syncPreferencesRevision: (nextRevision: number) => {
      if (preferencesRevision() !== null) preferencesRevision.set(nextRevision);
    },
    edit,
    selectProtocol,
    save,
    removeApiKey,
    discard,
    openApiKeyPage,
    toggleFeature,
    open,
    close,
    leave,
    back,
    navigation: () => JSON.stringify([editing(), discarding.asking()]),
    activate() {
      void load();
      void loadPreferences();
    },
    deactivate() {
      generation += 1;
      prefGeneration += 1;
      discarding.clear();
      editing.set(false);
      apiKey.set('');
    },
    refresh() {
      if (!dirty()) {
        void load();
        void loadPreferences();
      }
    },
  };
}

export type DecisionModelSettingsOwner = ReturnType<typeof createDecisionModelSettings>;
