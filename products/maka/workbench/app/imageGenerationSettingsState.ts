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

import type { SettingsOperations } from './settingsOperations';
import { UiError } from './text';

const TARGET_PREFIX = 'target:';

export function imageGenerationChoiceKey(choice: {
  connectionId: string;
  modelId: string;
}): string {
  return `${TARGET_PREFIX}${choice.connectionId}\0${choice.modelId}`;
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
    const sep = rest.indexOf('\0');
    if (sep > 0 && sep + 1 < rest.length) {
      return {
        mode: 'target',
        connectionId: rest.slice(0, sep),
        modelId: rest.slice(sep + 1),
      };
    }
  }
  return { mode: 'auto' };
}

export function createImageGenerationSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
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

  const load = async () => {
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
      if (generation === req) operations.report(reason);
    } finally {
      if (generation === req) loading.set(false);
    }
  };

  const disabled = () =>
    loading() || operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;

  const select = async (encoded: string) => {
    const rev = revision();
    if (rev === null || disabled()) return;
    const next = parseImageGenerationPolicy(encoded);
    if (imageGenerationPolicyValue(policy()) === imageGenerationPolicyValue(next)) return;
    try {
      const result = (await operations.mutate('settings', 'updateAssistantPreferences', {
        expectedRevision: rev,
        mutation: { kind: 'image_generation', value: next },
      })) as SettingsPreferencesUpdated;
      if (result.kind === 'committed') {
        await load();
      } else if (result.kind === 'revision_conflict') {
        await load();
        throw new UiError(
          'Preferences changed elsewhere. Cancel this edit and refresh before saving again.',
        );
      } else {
        throw new UiError('The Host rejected these preferences. Check the values before saving.');
      }
    } catch (reason) {
      operations.report(reason);
    }
  };

  return {
    loaded: () => revision() !== null,
    policy,
    choices,
    resolved,
    disabled,
    select,
    load,
    activate: () => void load(),
    deactivate: () => {
      generation += 1;
    },
    refresh: () => void load(),
  };
}

export type ImageGenerationSettingsOwner = ReturnType<typeof createImageGenerationSettings>;
