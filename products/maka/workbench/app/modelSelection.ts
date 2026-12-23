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

import { tr } from './locale';
import type { UiText } from './text';
import type {
  AgentBackendPreference,
  AgentModelChoice,
  ModelSelection,
  ThinkingLevel,
} from '../../../../packages/plugin-sdk/src/generated/runtime';

export type ModelBackend = AgentBackendPreference;
export type BackendIdentity = ModelBackend | null;
export type ModelChoice = AgentModelChoice;
export type ModelDetails =
  | { kind: 'loading'; label?: string | null }
  | { kind: 'unavailable'; message: UiText }
  | { kind: 'ready'; choice: ModelChoice };

export const routeKey = (backend: ModelBackend): string =>
  backend.kind === 'model'
    ? JSON.stringify(['model', backend.hostRootId ?? null, backend.connectionId, backend.modelId])
    : JSON.stringify([
        'executor',
        backend.selection.hostRootId ?? null,
        backend.selection.executor,
        backend.selection.settings.runtime ?? null,
        backend.selection.settings.model ?? null,
      ]);

export const sameRoute = (left: BackendIdentity, right: BackendIdentity): boolean =>
  left === null || right === null ? left === right : routeKey(left) === routeKey(right);

export type ModelSourceGroup = {
  readonly key: string;
  readonly title: string;
  readonly shortTitle: string;
  readonly hostName: string | null;
  readonly sample: ModelChoice;
  readonly choices: ModelChoice[];
};

export const sourceGroupKey = (choice: ModelChoice): string =>
  choice.selection.kind === 'model'
    ? `model:${choice.hostRootId ?? ''}:${choice.selection.connectionId}`
    : `executor:${choice.hostRootId ?? ''}:${(choice.selection.selection.settings.runtime ?? choice.selection.selection.executor).toLowerCase()}`;

function preferDisplayName(current: string, candidate: string): string {
  // Prefer the variant with intentional casing (e.g. "Native CLI · Codex" over "Native CLI · codex").
  if (current.toLowerCase() !== candidate.toLowerCase()) return current;
  const upperCount = (value: string) => {
    let count = 0;
    for (const ch of value) if (ch >= 'A' && ch <= 'Z') count += 1;
    return count;
  };
  return upperCount(candidate) > upperCount(current) ? candidate : current;
}

export function groupModelChoices(choices: readonly ModelChoice[]): ModelSourceGroup[] {
  const byKey = new Map<
    string,
    {
      key: string;
      sourceName: string;
      hostName: string | null;
      sample: ModelChoice;
      choices: ModelChoice[];
    }
  >();
  for (const choice of choices) {
    const key = sourceGroupKey(choice);
    const existing = byKey.get(key);
    if (existing) {
      existing.sourceName = preferDisplayName(existing.sourceName, choice.sourceName);
      existing.choices.push(choice);
    } else {
      byKey.set(key, {
        key,
        sourceName: choice.sourceName,
        hostName: choice.hostName ?? null,
        sample: choice,
        choices: [choice],
      });
    }
  }
  return [...byKey.values()].map((group) => ({
    key: group.key,
    title: group.hostName ? `${group.hostName} · ${group.sourceName}` : group.sourceName,
    shortTitle: group.sourceName,
    hostName: group.hostName,
    sample: group.sample,
    choices: group.choices,
  }));
}

export const availableSpeeds = (choice: ModelChoice | null) =>
  choice?.serviceTiers?.filter((tier) => tier.id !== 'default') ?? [];

export function selectionForChoice(
  backend: BackendIdentity,
  choice: ModelChoice,
): ModelBackend | null {
  if (!backend) return null;
  if (backend.kind === 'model' && sameRoute(backend, choice.selection)) {
    return backend.serviceTier &&
      !availableSpeeds(choice).some((tier) => tier.id === backend.serviceTier)
      ? { ...backend, serviceTier: null }
      : backend;
  }
  const matched = [choice.selection, ...(choice.aliases ?? [])].find((selection) =>
    sameRoute(backend, selection),
  );
  return matched
    ? withThinkingLevel(choice.selection, thinkingLevel(backend) ?? thinkingLevel(matched))
    : null;
}

export const thinkingLevel = (backend: BackendIdentity): string | null =>
  (backend?.kind === 'model' ? backend.thinkingLevel : backend?.selection.settings.thinkingLevel) ??
  null;

export function nativeModelSelection(
  backend: Extract<ModelBackend, { kind: 'model' }>,
): ModelSelection {
  const { hostRootId, connectionId, modelId, serviceTier } = backend;
  return {
    ...(hostRootId ? { hostRootId } : {}),
    connectionId,
    modelId,
    ...(serviceTier ? { serviceTier } : {}),
  };
}

export const serviceTier = (backend: BackendIdentity): string | null =>
  backend?.kind === 'model' ? (backend.serviceTier ?? null) : null;

export function speedCaption(backend: BackendIdentity, details: ModelDetails): string {
  const tier = serviceTier(backend);
  if (!tier || details.kind !== 'ready' || !sameRoute(backend, details.choice.selection)) return '';
  return availableSpeeds(details.choice).find((item) => item.id === tier)?.name ?? '';
}

export const sameBackend = (left: BackendIdentity, right: BackendIdentity): boolean =>
  sameRoute(left, right) &&
  thinkingLevel(left) === thinkingLevel(right) &&
  serviceTier(left) === serviceTier(right);

export const backendName = (backend: ModelBackend): string =>
  backend.kind === 'model'
    ? backend.modelId
    : (backend.selection.settings.model ?? backend.selection.executor);

function nativeThinkingLevel(level: string | null): ThinkingLevel | null {
  switch (level) {
    case null:
    case 'off':
    case 'minimal':
    case 'low':
    case 'medium':
    case 'high':
    case 'xhigh':
    case 'max':
    case 'ultra':
      return level;
    default:
      throw new Error(`Unsupported native thinking level: ${level}`);
  }
}

export function withThinkingLevel(backend: ModelBackend, level: string | null): ModelBackend {
  return backend.kind === 'model'
    ? { ...backend, thinkingLevel: nativeThinkingLevel(level) }
    : {
        ...backend,
        selection: {
          ...backend.selection,
          settings: { ...backend.selection.settings, thinkingLevel: level },
        },
      };
}

export function modelCaption(backend: BackendIdentity, details: ModelDetails): string {
  if (backend === null) return tr('Choose a model');
  if (details.kind === 'ready' && selectionForChoice(backend, details.choice))
    return details.choice.hostName
      ? `${details.choice.label} · ${details.choice.hostName} · ${details.choice.sourceName}`
      : `${details.choice.label} · ${details.choice.sourceName}`;
  if (details.kind === 'loading' && details.label) return details.label;
  return details.kind === 'unavailable'
    ? tr('{model} · Unavailable', { model: backendName(backend) })
    : backendName(backend);
}

export function unsupportedThinkingLevel(
  backend: BackendIdentity,
  choice: ModelChoice,
): string | null {
  const matched = selectionForChoice(backend, choice);
  if (!matched) return null;
  const level = thinkingLevel(matched);
  return level !== null && !choice.thinkingLevels.includes(level) ? level : null;
}

export function effortLabel(level: string): string {
  switch (level) {
    case 'off':
      return tr('Off');
    case 'minimal':
      return tr('Minimal');
    case 'low':
      return tr('Low');
    case 'medium':
      return tr('Medium');
    case 'high':
      return tr('High');
    case 'xhigh':
      return tr('Extra high');
    case 'max':
      return tr('Max');
    case 'ultra':
      return tr('Ultra');
    default:
      return level;
  }
}

export function effortCaption(backend: BackendIdentity, details: ModelDetails): string {
  const choice =
    details.kind === 'ready' && selectionForChoice(backend, details.choice) ? details.choice : null;
  const level = thinkingLevel(choice ? selectionForChoice(backend, choice) : backend);
  if (level === null)
    return choice?.defaultThinkingLevel ? effortLabel(choice.defaultThinkingLevel) : '';
  const label = effortLabel(level);
  return choice && !choice.thinkingLevels.includes(level)
    ? tr('{level} · Unavailable', { level: label })
    : label;
}

export const effectiveThinkingLevel = (
  backend: BackendIdentity,
  choice: ModelChoice,
): string | null =>
  thinkingLevel(selectionForChoice(backend, choice)) ?? choice.defaultThinkingLevel ?? null;

export async function resolveScopedCreateBackend(options: {
  hasSettings: boolean;
  recentModel(): Promise<{ backend: ModelBackend; label?: string } | null>;
  checkModel(
    backend: ModelBackend,
  ): Promise<{ kind: 'ready'; choice: ModelChoice } | { kind: string }>;
  defaultTarget(): Promise<{ connectionId: string; modelId: string } | null>;
}): Promise<ModelBackend | undefined> {
  try {
    const saved = await options.recentModel();
    if (saved?.backend) {
      const checked = await options.checkModel(saved.backend);
      if (checked.kind === 'ready' && 'choice' in checked) {
        const normalized = selectionForChoice(saved.backend, checked.choice) ?? saved.backend;
        return unsupportedThinkingLevel(normalized, checked.choice) !== null
          ? withThinkingLevel(normalized, null)
          : normalized;
      }
    }
  } catch {
    // Let the session open even if recent model lookup is unavailable.
  }
  if (!options.hasSettings) return undefined;
  try {
    const target = await options.defaultTarget();
    if (target) return { kind: 'model', ...target, thinkingLevel: null };
  } catch {
    // Let the session open even if default model discovery is unavailable.
  }
  return undefined;
}
