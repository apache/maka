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

import { cleanup, signal } from 'nsh';
import type {
  ImageGenerationPolicy,
  SettingsAssistantPreferences,
  SettingsImageGenerationChoice,
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { Host } from './host';
import { settingsRejection, type SettingsOperations } from './settingsOperations';

const TARGET_PREFIX = 'target:';

export function imageGenerationChoiceKey(choice: {
  connectionId: string;
  modelId: string;
}): string {
  return `${TARGET_PREFIX}${encodeURIComponent(choice.connectionId)}/${encodeURIComponent(choice.modelId)}`;
}

export function imageGenerationPolicyValue(policy: ImageGenerationPolicy): string {
  if (policy.mode === 'disabled') return 'disabled';
  if (policy.mode === 'target') return imageGenerationChoiceKey(policy);
  return 'auto';
}

export function parseImageGenerationPolicy(value: string): ImageGenerationPolicy {
  if (value === 'disabled') return { mode: 'disabled' };
  if (value.startsWith(TARGET_PREFIX)) {
    const rest = value.slice(TARGET_PREFIX.length);
    const sep = rest.indexOf('/');
    if (sep > 0 && sep + 1 < rest.length) {
      try {
        return {
          mode: 'target',
          connectionId: decodeURIComponent(rest.slice(0, sep)),
          modelId: decodeURIComponent(rest.slice(sep + 1)),
        };
      } catch {
        return { mode: 'auto' };
      }
    }
  }
  return { mode: 'auto' };
}

export function createImageGenerationSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  onPreferencesCommitted?: (revision: number) => void,
) {
  const revision = signal<number | null>(null);
  const policy = signal<ImageGenerationPolicy>({ mode: 'auto' });
  const choices = signal<SettingsImageGenerationChoice[]>([]);
  const resolved = signal<SettingsImageGenerationChoice | null>(null);
  const loading = signal(false);
  let generation = 0;

  cleanup(() => {
    generation += 1;
  });

  const accept = (prefs: SettingsAssistantPreferences) => {
    revision.set(prefs.revision);
    policy.set(prefs.imageGeneration);
    choices.set(prefs.imageGenerationChoices);
    resolved.set(prefs.imageGenerationResolved ?? null);
  };

  const load = async (throwOnError = false) => {
    if (!active()) return;
    const req = ++generation;
    loading.set(true);
    try {
      const prefs = (await host.query(
        'settings',
        'assistantPreferences',
        {},
      )) as SettingsAssistantPreferences;
      if (generation === req) accept(prefs);
    } catch (reason) {
      if (throwOnError) throw reason;
      if (generation === req) operations.report(reason);
    } finally {
      if (generation === req) loading.set(false);
    }
  };

  const disabled = () =>
    loading() || operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;

  const select = (encoded: string) =>
    operations.run(async () => {
      if (revision() === null) await load(true);
      const rev = revision();
      if (rev === null) return;
      const next = parseImageGenerationPolicy(encoded);
      if (imageGenerationPolicyValue(policy()) === imageGenerationPolicyValue(next)) return;
      const result = (await operations.mutate('settings', 'updateAssistantPreferences', {
        expectedRevision: rev,
        mutation: { kind: 'image_generation', value: next },
      })) as SettingsPreferencesUpdated;
      if (result.kind === 'committed') {
        revision.set(result.revision);
        onPreferencesCommitted?.(result.revision);
        await load(true);
        return;
      }
      if (result.kind === 'revision_conflict') {
        revision.set(null);
        await load();
      }
      throw settingsRejection(result);
    });

  return {
    loaded: () => revision() !== null,
    policy,
    choices,
    resolved,
    disabled,
    select,
    load,
    syncRevision: (nextRevision: number) => {
      if (revision() !== null) revision.set(nextRevision);
    },
    activate: () => void load(),
    deactivate: () => {
      generation += 1;
    },
    refresh: () => void load(),
  };
}

export type ImageGenerationSettingsOwner = ReturnType<typeof createImageGenerationSettings>;
