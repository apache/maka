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

import { tr } from '../../locale';
import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import type {
  AgentBackendPreference,
  AgentModelChoice,
  AgentWorkspace,
  AgentWorkspaceSelection,
  RoleLocation,
  RolePermissions,
  RoleWorkspace,
  ThinkingLevel,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import type { SettingsRpc } from './rpc';

export type { RoleLocation, RolePermissions, RoleWorkspace };
export type RoleSummary = ServiceMethods['agent']['roles']['output']['roles'][number];
export type RoleDetail = NonNullable<ServiceMethods['agent']['role']['output']>;
export type RoleBackend = NonNullable<ServiceMethods['agent']['saveRole']['input']['backend']>;

export type RoleDraft = {
  slug: string;
  location: RoleLocation;
  name: string;
  description: string;
  instruction: string;
  backend: RoleBackend | null;
  permissions: RolePermissions;
  workspaceMode: RoleWorkspace;
  skills: string[];
  enabled: boolean;
};

export function workspaceSelectionFromAgent(
  workspace: AgentWorkspace | null,
): AgentWorkspaceSelection | null {
  if (!workspace) return null;
  if (workspace.projectId) {
    return { kind: 'project', projectId: workspace.projectId, path: workspace.path };
  }
  return { kind: 'directory', path: workspace.path };
}

export function slugifyRoleName(name: string): string {
  return name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64);
}

function normalizedHostKey(
  hostRootId: string | null | undefined,
  localRootId?: string | null,
): string {
  if (!hostRootId) return '';
  if (localRootId && hostRootId === localRootId) return '';
  return hostRootId;
}

export function roleBackendKey(backend: RoleBackend | null, localRootId?: string | null): string {
  if (!backend) return '';
  if (backend.kind === 'model') {
    return `model:${normalizedHostKey(backend.hostRootId, localRootId)}:${backend.connection}:${backend.modelId}:${backend.serviceTier ?? ''}`;
  }
  return `executor:${normalizedHostKey(backend.selection.hostRootId, localRootId)}:${backend.selection.executor}:${backend.selection.settings.model ?? ''}:${backend.selection.settings.runtime ?? ''}`;
}

export function choiceBackendKey(choice: AgentModelChoice, localRootId?: string | null): string {
  const sel = choice.selection;
  if (sel.kind === 'model') {
    return `model:${normalizedHostKey(sel.hostRootId ?? choice.hostRootId, localRootId)}:${sel.connectionId}:${sel.modelId}:${sel.serviceTier ?? ''}`;
  }
  return `executor:${normalizedHostKey(sel.selection.hostRootId ?? choice.hostRootId, localRootId)}:${sel.selection.executor}:${sel.selection.settings.model ?? ''}:${sel.selection.settings.runtime ?? ''}`;
}

export function roleBackendFromChoice(choice: AgentModelChoice): RoleBackend {
  const sel = choice.selection;
  if (sel.kind === 'model') {
    const hostRootId = sel.hostRootId ?? choice.hostRootId ?? null;
    return {
      kind: 'model',
      ...(hostRootId ? { hostRootId } : {}),
      connection: sel.connectionId,
      modelId: sel.modelId,
      serviceTier: sel.serviceTier ?? null,
      thinkingLevel: null,
    };
  }
  const hostRootId = sel.selection.hostRootId ?? choice.hostRootId ?? null;
  return {
    kind: 'executor',
    selection: {
      ...(hostRootId ? { hostRootId } : {}),
      executor: sel.selection.executor,
      settings: {
        ...sel.selection.settings,
        thinkingLevel: null,
      },
    },
  };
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

export function backendPreferenceMatchesRole(
  pref: AgentBackendPreference | null | undefined,
  role: RoleSummary,
): boolean {
  const target = role.backendDisplay?.backend;
  if (!pref || !target) return false;
  if (pref.kind !== target.kind) return false;
  if (pref.kind === 'model' && target.kind === 'model') {
    return (
      (pref.hostRootId ?? null) === (target.hostRootId ?? null) &&
      pref.connectionId === target.connectionId &&
      pref.modelId === target.modelId &&
      (pref.serviceTier ?? null) === (target.serviceTier ?? null)
    );
  }
  if (pref.kind === 'executor' && target.kind === 'executor') {
    return (
      (pref.selection.hostRootId ?? null) === (target.selection.hostRootId ?? null) &&
      pref.selection.executor === target.selection.executor &&
      (pref.selection.settings.model ?? null) === (target.selection.settings.model ?? null) &&
      (pref.selection.settings.runtime ?? null) === (target.selection.settings.runtime ?? null)
    );
  }
  return false;
}

function roleResultError(result: ServiceMethods['agent']['saveRole']['output']): Error {
  switch (result.kind) {
    case 'invalidInput':
      return new Error(tr('Invalid value for {field}.', { field: result.field }));
    case 'conflict':
      return new Error(tr('This role changed on disk. Reload and try again.'));
    case 'locationUnavailable':
      return new Error(tr('Select a workspace to save a project role.'));
    case 'permissionDenied':
      return new Error(tr('Permission denied for this role location.'));
    case 'slugConflict':
      return new Error(tr('A role with that slug already exists.'));
    case 'notFound':
      return new Error(tr('Role not found.'));
    case 'backendUnavailable':
      return new Error(tr('Model or runtime unavailable'));
    case 'thinkingLevelUnavailable':
      return new Error(tr('Reasoning effort unavailable'));
    default:
      return new Error(tr('Could not read or update settings.'), { cause: result.kind });
  }
}

export async function saveRole(
  rpc: SettingsRpc,
  draft: RoleDraft,
  original: RoleDetail | null,
  workspace: AgentWorkspace | null,
) {
  const slug = original ? original.summary.slug : draft.slug.trim() || slugifyRoleName(draft.name);
  if (!slug) {
    throw new Error(tr('Enter a valid role slug (lowercase letters, numbers, hyphens).'));
  }
  const result = await rpc.mutate('agent', 'saveRole', {
    slug,
    location: original ? original.summary.location : draft.location,
    workspace: workspaceSelectionFromAgent(workspace),
    expectedDigest: original?.digest ?? null,
    name: draft.name.trim(),
    description: draft.description.trim(),
    enabled: draft.enabled,
    backend: draft.backend,
    permissions: draft.permissions,
    workspaceMode: draft.workspaceMode,
    skills: draft.skills,
    instruction: draft.instruction,
  });
  if (result.kind !== 'saved') throw roleResultError(result);
  return result.role;
}

export async function deleteRole(
  rpc: SettingsRpc,
  original: RoleDetail,
  workspace: AgentWorkspace | null,
) {
  const result = await rpc.mutate('agent', 'deleteRole', {
    slug: original.summary.slug,
    location: original.summary.location,
    workspace: workspaceSelectionFromAgent(workspace),
    expectedDigest: original.digest,
  });
  if (result.kind !== 'deleted') throw roleResultError(result);
}
