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

import type { ThinkingLevel } from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { routeKey, selectionForChoice } from '../../../workbench/app/modelSelectionCore.ts';
import type { AgentBackendPreference } from '../bridge';
import type { ModelChoice } from './modelMenu';
import type { RoleBackend } from './settings/roles';

export function resolveModelSelection(
  backend: AgentBackendPreference | null,
  choices: readonly ModelChoice[],
  localRootId?: string,
) {
  if (!backend) return;
  // A role can name the local root explicitly; the catalog leaves it unset.
  const pinnedHere =
    backend.kind === 'executor' && localRootId && backend.selection.hostRootId === localRootId;
  const target = pinnedHere
    ? { ...backend, selection: { ...backend.selection, hostRootId: null } }
    : backend;
  const key = routeKey(target);
  const direct = choices.find((choice) => routeKey(choice.selection) === key);
  if (direct) return { choice: direct, backend };
  for (const choice of choices) {
    if (!choice.aliases?.length) continue;
    const canonical = selectionForChoice(target, choice);
    if (!canonical) continue;
    if (pinnedHere && canonical.kind === 'executor') {
      return {
        choice,
        backend: { ...canonical, selection: { ...canonical.selection, hostRootId: localRootId } },
      };
    }
    return { choice, backend: canonical };
  }
}

export function roleBackendThinking(backend: RoleBackend | null): ThinkingLevel | null {
  if (!backend) return null;
  if (backend.kind === 'model') return backend.thinkingLevel ?? null;
  return (backend.selection.settings.thinkingLevel as ThinkingLevel | null | undefined) ?? null;
}

export function withRoleBackendThinking(
  backend: RoleBackend,
  level: ThinkingLevel | null,
): RoleBackend {
  if (backend.kind === 'model') {
    return { ...backend, thinkingLevel: level };
  }
  return {
    kind: 'executor',
    selection: {
      ...backend.selection,
      settings: {
        ...backend.selection.settings,
        thinkingLevel: level,
      },
    },
  };
}

export type ModelSelectionResult = 'changed' | 'unchanged' | 'failed';

// Waiters need readiness, while the initiating control needs to know whether to tick.
export function pendingModelSelection(generation: number, result: Promise<ModelSelectionResult>) {
  return { generation, done: result.then((outcome) => outcome !== 'failed') };
}
