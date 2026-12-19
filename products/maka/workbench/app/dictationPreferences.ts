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
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  applyDictationPolicyPatch,
  buildConnectionTarget,
  emptyDictationPolicy,
  normalizeDictationPolicy,
  normalizeOptionalText,
  resolveRecordingTarget,
  type DictationChoice,
  type DictationPolicyPatch,
  type DictationResolved,
  type DictationStatus,
} from './dictationSettingsCore';
import { tr } from './locale';
import { settingsValue } from './settingsOperations';

export const supportsDictation = () =>
  (platform.os === 'macos' || platform.os === 'windows') && platform.idiom !== 'terminal';

type LocalPreference = 'enabled' | 'listenOnOpen' | 'microphone';
export type TextSaveOutcome = { kind: 'committed' } | { kind: 'conflict' } | { kind: 'rejected' };

export type DiscreteCommitOutcome = {
  previousRevision: number;
  committedRevision: number;
  hadConflict: boolean;
  status: DictationStatus;
};

const symbol = Symbol.for('maka.dictation.preferences');

function preferences() {
  const enabled = signal(false);
  const listenOnOpen = signal(true);
  const microphone = signal('');
  const status = signal<DictationStatus | null>(null);
  const loading = signal(false);
  const busy = signal(false);
  const error = signal('');
  let initialization: Promise<void> | undefined;
  let generation = 0;

  const prefix = () => host.dictationStoragePrefix();
  const initialize = () =>
    (initialization ??= Promise.all([
      Storage.getItem(prefix() + 'listenOnOpen').then((v) => listenOnOpen.set(v !== 'false')),
      Storage.getItem(prefix() + 'enabled').then((v) => enabled.set(v === 'true')),
      Storage.getItem(prefix() + 'microphone').then((v) => microphone.set(v ?? '')),
    ])
      .then(() => {})
      .catch((e) => error.set(String(e))));

  const fetchStatus = async (): Promise<DictationStatus> =>
    (await host.query('settings', 'dictationStatus', {})) as DictationStatus;

  const refresh = async (): Promise<DictationStatus | null> => {
    await initialize();
    const run = ++generation;
    loading.set(true);
    try {
      const next = await fetchStatus();
      if (run === generation) {
        status.set(next);
        error.set('');
      }
      return next;
    } catch (reason) {
      if (run === generation) error.set(String(reason));
      throw reason;
    } finally {
      if (run === generation) loading.set(false);
    }
  };

  const commitPolicy = async (
    expectedRevision: number,
    value: DictationPolicy,
  ): Promise<SettingsPreferencesUpdated> => {
    const { reply } = (await host.settingsMutation('settings', 'updateAssistantPreferences', {
      expectedRevision,
      mutation: { kind: 'dictation', value },
    })) as { reply: unknown };
    const response = settingsValue(reply) as SettingsPreferencesUpdated;
    if (response.kind === 'committed') {
      // Clear legacy per-device connection key only AFTER host policy commit succeeds.
      void Storage.removeItem(prefix() + 'connection').catch(() => {});
    }
    return response;
  };

  const saveLocal = async (field: LocalPreference, value: string) => {
    if (busy()) throw new Error(tr('Dictation settings are being saved.'));
    busy.set(true);
    try {
      await initialize();
      await Storage.setItem(prefix() + field, value);
      if (field === 'enabled') enabled.set(value === 'true');
      else if (field === 'listenOnOpen') listenOnOpen.set(value === 'true');
      else microphone.set(value);
      error.set('');
      if (field === 'enabled' && value === 'true') {
        await refresh();
      }
    } finally {
      busy.set(false);
    }
  };

  /**
   * Field-level commit for discrete switches and pickers. On revision_conflict,
   * refreshes the latest server snapshot and reapplies ONLY the changed field so
   * concurrent edits to other fields are never overwritten.
   */
  const patchDiscreteField = async (
    computePatch: (latest: DictationStatus) => DictationPolicyPatch | null,
  ): Promise<DiscreteCommitOutcome | null> => {
    if (busy()) throw new Error(tr('Dictation settings are being saved.'));
    busy.set(true);
    try {
      await initialize();
      let latest = status() ?? (await fetchStatus());
      let hadConflict = false;
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const patch = computePatch(latest);
        if (!patch) {
          status.set(latest);
          error.set('');
          return null;
        }
        const previousRevision = latest.revision;
        const nextPolicy = applyDictationPolicyPatch(latest.policy, patch);
        const result = await commitPolicy(previousRevision, nextPolicy);
        if (result.kind === 'committed') {
          const refreshed = await fetchStatus();
          status.set(refreshed);
          error.set('');
          return {
            previousRevision,
            committedRevision: result.revision,
            hadConflict: hadConflict || refreshed.revision !== result.revision,
            status: refreshed,
          };
        }
        if (result.kind === 'revision_conflict') {
          hadConflict = true;
          latest = await fetchStatus();
          status.set(latest);
          continue;
        }
        error.set(tr('Could not save dictation settings.'));
        return null;
      }
      error.set(tr('Dictation settings were updated elsewhere. Try again.'));
      return null;
    } catch (reason) {
      error.set(String(reason));
      throw reason;
    } finally {
      busy.set(false);
    }
  };

  const selectConnection = (connectionId: string) =>
    patchDiscreteField((latest) => {
      const choice = latest.choices.find((item) => item.basis.connectionId === connectionId);
      if (!choice) return null;
      return { target: buildConnectionTarget(choice, latest.policy.target) };
    });

  const setAllowLoopback = (allowLoopback: boolean) =>
    patchDiscreteField(() => ({ allowLoopback }));

  /**
   * Multi-field text save (model, language, prompt) against the revision the user
   * edited from. Never blindly replays on revision_conflict: refreshes the latest
   * snapshot and returns { kind: 'conflict' } so the caller keeps the user's draft
   * and surfaces an explicit conflict notice.
   */
  const saveTextFields = async (
    fields: {
      model?: string | null;
      language: string | null;
      prompt: string | null;
    },
    expectedRevision: number,
  ): Promise<TextSaveOutcome> => {
    if (busy()) throw new Error(tr('Dictation settings are being saved.'));
    busy.set(true);
    try {
      await initialize();
      const currentStatus = status() ?? (await fetchStatus());
      const basePolicy = normalizeDictationPolicy(currentStatus.policy);
      let nextTarget = basePolicy.target;
      if (fields.model !== undefined) {
        if (nextTarget && nextTarget.protocol === 'openai_audio_transcriptions') {
          nextTarget = {
            ...nextTarget,
            model: normalizeOptionalText(fields.model),
          };
        } else if (
          !nextTarget &&
          currentStatus.resolved?.protocol === 'openai_audio_transcriptions'
        ) {
          nextTarget = {
            kind: 'connection',
            connectionId: currentStatus.resolved.connectionId,
            protocol: 'openai_audio_transcriptions',
            model: normalizeOptionalText(fields.model),
          };
        }
      }
      const nextPolicy = applyDictationPolicyPatch(basePolicy, {
        target: nextTarget,
        language: fields.language,
        prompt: fields.prompt,
      });
      const result = await commitPolicy(expectedRevision, nextPolicy);
      const refreshed = await fetchStatus();
      status.set(refreshed);
      if (result.kind === 'committed') {
        error.set('');
        return { kind: 'committed' };
      }
      if (result.kind === 'revision_conflict') {
        error.set(
          tr('Dictation settings were updated elsewhere. Review your changes and save again.'),
        );
        return { kind: 'conflict' };
      }
      error.set(tr('Could not save dictation settings.'));
      return { kind: 'rejected' };
    } catch (reason) {
      error.set(String(reason));
      throw reason;
    } finally {
      busy.set(false);
    }
  };

  const enableForConnection = async (connectionId: string) => {
    await initialize();
    if (!enabled()) {
      await Storage.setItem(prefix() + 'enabled', 'true');
      enabled.set(true);
    }
    await refresh();
    await selectConnection(connectionId);
  };

  const policy = (): DictationPolicy => status()?.policy ?? emptyDictationPolicy();
  const choices = (): DictationChoice[] => status()?.choices ?? [];
  const resolved = (): DictationResolved | null => status()?.resolved ?? null;

  return {
    enabled,
    listenOnOpen,
    microphone,
    status,
    policy,
    choices,
    resolved,
    loading,
    busy,
    error,
    initialize,
    refresh,
    saveLocal: (field: LocalPreference, value: string) =>
      saveLocal(field, value).catch((e) => error.set(String(e))),
    selectConnection: (connectionId: string): Promise<DiscreteCommitOutcome | null> =>
      selectConnection(connectionId).catch((e) => {
        error.set(String(e));
        return null;
      }),
    setAllowLoopback: (allowed: boolean): Promise<DiscreteCommitOutcome | null> =>
      setAllowLoopback(allowed).catch((e) => {
        error.set(String(e));
        return null;
      }),
    saveTextFields,
    enableForConnection,
    async recordingConnection(): Promise<ConnectionVersionBasis | undefined> {
      await initialize();
      if (!enabled()) throw new Error(tr('Dictation is off'));
      const latest = await refresh();
      if (!enabled()) throw new Error(tr('Dictation is off'));
      if (!latest) throw new Error(tr('Choose a transcription connection in Dictation settings.'));
      const outcome = resolveRecordingTarget(latest, Boolean(host.legacyDictationKey()));
      switch (outcome.kind) {
        case 'ready':
          return outcome.basis;
        case 'legacy':
          return undefined;
        case 'blocked':
          throw new Error(tr(outcome.messageKey));
        case 'unconfigured':
          throw new Error(tr('Choose a transcription connection in Dictation settings.'));
      }
    },
  };
}

const globals = globalThis as Record<symbol, ReturnType<typeof preferences> | undefined>;
export const dictationPreferences = (globals[symbol] ??= preferences());
