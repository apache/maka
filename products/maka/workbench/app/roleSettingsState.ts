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

import { cleanup, effect, signal } from 'nsh';
import type { Host, Input, Output } from './host';
import type {
  AgentBackendPreference,
  AgentModelChoice,
  AgentWorkspace,
  RoleLocation,
  RolePermissions,
  RoleWorkspace,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { ConfigurationWorkspace } from './ConfigurationScope';
import type { SettingsOperations } from './settingsOperations';
import { createSettingsDiscard } from './settingsDiscard';
import { sameValue } from '../../../../plugins/shared/value';
import { withThinkingLevel } from './modelSelection';
import { UiError } from './text';

export type RoleSummary = Output<'agent', 'roles'>['roles'][number];
export type RoleDetail = NonNullable<Output<'agent', 'role'>>;
export type RoleBackend = NonNullable<Input<'agent', 'saveRole'>['backend']>;
export type RoleDraftValues = {
  slug: string;
  location: RoleLocation;
  name: string;
  description: string;
  instruction: string;
  backend: RoleBackend | null;
  permissions: RolePermissions;
  workspaceMode: RoleWorkspace;
  skillsText: string;
  enabled: boolean;
};

export type RoleEditor = {
  original: RoleDetail | null;
  values: RoleDraftValues;
  slugTouched: boolean;
  conflictDigest: string | null;
};

export type RoleSettingsSnapshot = {
  editor: RoleEditor | null;
  opened: RoleDraftValues | null;
};

export type RolePrefill = {
  backend?: AgentBackendPreference | null;
  permissions?: RolePermissions;
  workspaceMode?: RoleWorkspace;
  name?: string;
  description?: string;
  instruction?: string;
};

export type RoleNavigationIntent =
  | { kind: 'edit'; slug: string; location?: RoleLocation; workspace?: AgentWorkspace }
  | { kind: 'create'; prefill?: RolePrefill; workspace?: AgentWorkspace };

// Independent UI bundles (Conversations & Settings) share role navigation & recents via window global.
const ROLE_NAV_KEY = Symbol.for('maka.roleNavigation');
function createRecentRoleSignal() {
  return signal<string[]>([]);
}
type SharedRoleNavigation = {
  pendingIntent: RoleNavigationIntent | null;
  recentOrder: ReturnType<typeof createRecentRoleSignal>;
};
const sharedRoleNav = ((
  globalThis as { [ROLE_NAV_KEY]?: SharedRoleNavigation }
)[ROLE_NAV_KEY] ??= {
  pendingIntent: null,
  recentOrder: createRecentRoleSignal(),
});

export function stageRoleNavigation(intent: RoleNavigationIntent): void {
  sharedRoleNav.pendingIntent = intent;
}

export function takeRoleNavigation(): RoleNavigationIntent | null {
  const next = sharedRoleNav.pendingIntent;
  sharedRoleNav.pendingIntent = null;
  return next;
}

export function rememberUsedRole(slug: string): void {
  const next = [
    slug,
    ...sharedRoleNav.recentOrder().filter((item) => item !== slug),
  ].slice(0, 6);
  sharedRoleNav.recentOrder.set(next);
}

export function recentRoleSlugs(): readonly string[] {
  return sharedRoleNav.recentOrder();
}

export function slugFromRoleName(name: string): string {
  const ascii = name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 48);
  if (ascii && /^[a-z0-9]/.test(ascii)) return ascii;
  let hash = 0x811c9dc5;
  for (let i = 0; i < name.length; i++) {
    hash ^= name.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return `role-${hash.toString(16).padStart(8, '0')}`;
}

export function isValidRoleSlug(raw: string): boolean {
  const s = raw.trim();
  return s.length >= 1 && s.length <= 64 && /^[a-z0-9][a-z0-9_-]*$/.test(s);
}

export function backendPreferenceToRoleBackend(
  backend: AgentBackendPreference | null | undefined,
): RoleBackend | null {
  if (!backend) return null;
  if (backend.kind === 'model') {
    return {
      kind: 'model',
      connection: backend.connectionId,
      modelId: backend.modelId,
      ...(backend.serviceTier ? { serviceTier: backend.serviceTier } : {}),
      ...(backend.thinkingLevel ? { thinkingLevel: backend.thinkingLevel } : {}),
    };
  }
  return {
    kind: 'executor',
    selection: backend.selection,
  };
}

export function roleFailure(result: Output<'agent', 'saveRole'>): void {
  switch (result.kind) {
    case 'saved':
    case 'deleted':
      return;
    case 'conflict':
      throw new UiError('This role changed on disk. Reload it before saving again.');
    case 'notFound':
      throw new UiError('This role was deleted.');
    case 'slugConflict':
      throw new UiError('A role with this slug already exists in this location.');
    case 'locationUnavailable':
      throw new UiError('Choose a workspace or configure a home directory before saving this role.');
    case 'permissionDenied':
      throw new UiError('Permission denied for this role location.');
    case 'backendUnavailable':
      throw new UiError('The selected model or runtime is unavailable. Choose another one.');
    case 'thinkingLevelUnavailable':
      throw new UiError('The selected reasoning effort is unavailable for this model.');
    case 'invalidInput':
      throw new UiError('Invalid role field: {field}', { field: result.field });
  }
}

export function parseSkillsText(text: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of text.split(/[,\n]+/)) {
    const trimmed = part.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      out.push(trimmed);
    }
  }
  return out;
}

export function createRoleSettings(
  host: Host,
  operations: SettingsOperations,
  configurationWorkspace?: ConfigurationWorkspace,
  restored?: RoleSettingsSnapshot,
) {
  const rows = signal<RoleSummary[] | null>(null);
  const writableLocations = signal<RoleLocation[]>(['user:maka']);
  const editor = signal<RoleEditor | null>(restored?.editor ?? null);
  const deleting = signal<RoleDetail | null>(null);
  const models = signal<AgentModelChoice[]>([]);
  const loading = signal(false);
  const modelLoading = signal(false);
  const query = signal('');
  const modelPage = signal<Extract<Output<'agent', 'models'>, { kind: 'ready' }> | null>(null);
  const selectedModel = signal<AgentModelChoice | null>(null);
  let modelRead = 0;
  let selectedRead = 0;
  let opened = restored?.opened ?? null;
  let alive = true;
  let active = false;
  let generation = 0;
  let watchHandle: { close(): Promise<void> } | null = null;
  let watchGen = 0;

  const stopWatch = () => {
    ++watchGen;
    const handle = watchHandle;
    watchHandle = null;
    if (handle) void handle.close().catch(() => {});
  };

  cleanup(() => {
    alive = false;
    active = false;
    ++generation;
    stopWatch();
  });

  const busy = () =>
    operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;

  const workspaceInput = () => {
    const path = configurationWorkspace?.workspace()?.path;
    return path ? ({ kind: 'directory' as const, path }) : null;
  };

  const applyView = (view: Output<'agent', 'roles'>) => {
    rows.set(view.roles);
    writableLocations.set(view.writableLocations);
  };

  const close = () => {
    editor.set(null);
    deleting.set(null);
    ++modelRead;
    ++selectedRead;
    modelLoading.set(false);
    ++generation;
    loading.set(false);
  };

  const cancel = () => {
    close();
    void load();
  };

  const discarding = createSettingsDiscard(
    () => !!editor() && !sameValue(editor()!.values, opened),
    cancel,
  );

  const load = async () => {
    const read = ++generation;
    loading.set(true);
    try {
      const ws = workspaceInput();
      const view = await host.query('agent', 'roles', ws ? { workspace: ws } : {});
      if (alive && read === generation) applyView(view);
    } catch (error) {
      if (alive && read === generation) operations.report(error);
    } finally {
      if (alive && read === generation) loading.set(false);
    }
  };

  const startWatch = () => {
    stopWatch();
    if (!alive || !active) return;
    const gen = ++watchGen;
    const ws = workspaceInput();
    const input = ws ? { workspace: ws } : {};
    if (typeof host.subscribe !== 'function') {
      void load();
      return;
    }
    loading.set(rows() === null);
    void host
      .subscribe('agent', 'watchRoles', input)
      .then((sub) => {
        if (!alive || !active || gen !== watchGen) {
          void sub.close().catch(() => {});
          return;
        }
        watchHandle = sub;
        const pump = async () => {
          try {
            while (alive && active && gen === watchGen) {
              const next = await sub.next();
              if (next === null || !alive || !active || gen !== watchGen) break;
              applyView(next);
              loading.set(false);
            }
          } catch {
            if (alive && active && gen === watchGen) {
              loading.set(false);
              if (rows() === null) void load();
            }
          }
        };
        void pump();
      })
      .catch(() => {
        if (alive && active && gen === watchGen) void load();
      });
  };

  if (configurationWorkspace) {
    let lastPath: string | null | undefined;
    effect(() => {
      const current = configurationWorkspace.workspace()?.path ?? null;
      if (lastPath === undefined) {
        lastPath = current;
        return;
      }
      if (current === lastPath) return;
      lastPath = current;
      if (active && !editor()) startWatch();
    });
  }

  const loadModels = async (restart = true) => {
    const read = ++modelRead;
    const page = restart ? null : modelPage();
    modelLoading.set(true);
    try {
      const result: Output<'agent', 'models'> = await host.query(
        'agent',
        'models',
        page?.next
          ? { kind: 'continue', revision: page.revision, cursor: page.next }
          : { kind: 'start', query: query() },
      );
      if (!alive || read !== modelRead) return;
      if (result.kind === 'changed') {
        void loadModels(true);
        return;
      }
      modelPage.set(result);
      models.set([...(restart ? [] : models()), ...result.choices]);
    } catch (error) {
      if (alive && read === modelRead) operations.report(error);
    } finally {
      if (alive && read === modelRead) modelLoading.set(false);
    }
  };

  const readSelectedModel = async () => {
    const read = ++selectedRead;
    const draft = editor();
    if (!draft) return;
    const backend = draft.values.backend;
    if (!backend) {
      selectedModel.set(null);
      return;
    }
    const resolvedPref: AgentBackendPreference | null =
      draft.original?.summary.backendDisplay?.backend &&
      sameValue(draft.original.summary.backend, backend)
        ? draft.original.summary.backendDisplay.backend
        : backend.kind === 'model'
          ? {
              kind: 'model',
              connectionId: backend.connection,
              modelId: backend.modelId,
              ...(backend.serviceTier ? { serviceTier: backend.serviceTier } : {}),
              ...(backend.thinkingLevel ? { thinkingLevel: backend.thinkingLevel } : {}),
            }
          : { kind: 'executor', selection: backend.selection };
    if (!resolvedPref) {
      selectedModel.set(null);
      return;
    }
    try {
      const result = await host.query('agent', 'model', { backend: resolvedPref });
      if (alive && read === selectedRead && sameValue(editor()?.values.backend, backend))
        selectedModel.set(result.kind === 'ready' ? result.choice : null);
    } catch {
      if (alive && read === selectedRead) selectedModel.set(null);
    }
  };

  const open = async (
    target: { slug: string; location?: RoleLocation } | null,
    prefill?: RolePrefill,
  ) => {
    if (busy() || loading()) return;
    const read = ++generation;
    loading.set(true);
    operations.error.set('');
    try {
      const ws = workspaceInput();
      const detail = target
        ? await host.query('agent', 'role', {
            slug: target.slug,
            ...(target.location ? { location: target.location } : {}),
            ...(ws ? { workspace: ws } : {}),
          })
        : null;
      if (!alive || read !== generation) return;
      if (target && !detail) throw new UiError('This role was deleted.');
      const defaultLocation: RoleLocation =
        ws && writableLocations().includes('project:maka') ? 'project:maka' : 'user:maka';
      const values: RoleDraftValues = detail
        ? {
            slug: detail.summary.slug,
            location: detail.summary.location,
            name: detail.summary.name,
            description: detail.summary.description,
            instruction: detail.instruction,
            backend: detail.summary.backend ?? null,
            permissions: detail.summary.permissions,
            workspaceMode: detail.summary.workspace,
            skillsText: (detail.summary.skills ?? []).join(', '),
            enabled: detail.summary.enabled,
          }
        : {
            slug: prefill?.name ? slugFromRoleName(prefill.name) : '',
            location: defaultLocation,
            name: prefill?.name ?? '',
            description: prefill?.description ?? '',
            instruction: prefill?.instruction ?? '',
            backend: backendPreferenceToRoleBackend(prefill?.backend),
            permissions: prefill?.permissions ?? 'inherit',
            workspaceMode: prefill?.workspaceMode ?? 'same',
            skillsText: '',
            enabled: true,
          };
      opened = values;
      editor.set({
        original: detail,
        values,
        slugTouched: Boolean(detail),
        conflictDigest: null,
      });
      selectedModel.set(null);
      query.set('');
      await Promise.all([loadModels(true), readSelectedModel()]);
    } catch (error) {
      if (alive && read === generation) operations.report(error);
    } finally {
      if (alive && read === generation) loading.set(false);
    }
  };

  const change = <K extends keyof RoleDraftValues>(key: K, value: RoleDraftValues[K]) => {
    const draft = editor();
    if (!draft || busy()) return;
    const nextValues = { ...draft.values, [key]: value };
    let slugTouched = draft.slugTouched;
    if (key === 'slug') slugTouched = true;
    if (key === 'name' && !draft.original && !slugTouched) {
      nextValues.slug = typeof value === 'string' && value.trim() ? slugFromRoleName(value) : '';
    }
    editor.set({ ...draft, values: nextValues, slugTouched });
  };

  const toggleEnabled = (row: RoleSummary) => {
    if (busy() || loading()) return Promise.resolve();
    return operations.run(async () => {
      const ws = workspaceInput();
      const detail = await host.query('agent', 'role', {
        slug: row.slug,
        location: row.location,
        ...(ws ? { workspace: ws } : {}),
      });
      if (!detail) throw new UiError('This role was deleted.');
      const result = await operations.mutate('agent', 'saveRole', {
        slug: detail.summary.slug,
        location: detail.summary.location,
        ...(ws ? { workspace: ws } : {}),
        expectedDigest: detail.digest,
        name: detail.summary.name,
        description: detail.summary.description,
        instruction: detail.instruction,
        backend: detail.summary.backend ?? null,
        permissions: detail.summary.permissions,
        workspaceMode: detail.summary.workspace,
        skills: detail.summary.skills,
        enabled: !detail.summary.enabled,
      });
      roleFailure(result);
      await load();
    });
  };

  const recovered = async (value: unknown) => {
    const result = value as Output<'agent', 'saveRole'>;
    if (result.kind === 'conflict') {
      const draft = editor();
      if (draft) editor.set({ ...draft, conflictDigest: result.actualDigest });
    }
    roleFailure(result);
    if (!alive) return;
    close();
    await load();
  };

  const reloadCurrent = async () => {
    const draft = editor();
    if (!draft?.original) return;
    await open({ slug: draft.original.summary.slug, location: draft.original.summary.location });
  };

  const save = () => {
    const draft = editor();
    if (!draft) return Promise.resolve();
    return operations.run(async () => {
      const { original, values } = draft;
      const slug = values.slug.trim() || slugFromRoleName(values.name);
      const ws = workspaceInput();
      const result = await operations.mutate('agent', 'saveRole', {
        slug,
        location: values.location,
        ...(ws ? { workspace: ws } : {}),
        ...(original ? { expectedDigest: original.digest } : {}),
        ...(original && original.summary.slug !== slug ? { renameFrom: original.summary.slug } : {}),
        name: values.name.trim(),
        description: values.description.trim(),
        instruction: values.instruction,
        backend: values.backend,
        permissions: values.permissions,
        workspaceMode: values.workspaceMode,
        skills: parseSkillsText(values.skillsText),
        enabled: values.enabled,
      });
      await recovered(result);
    });
  };

  const confirmDelete = (role: RoleDetail) => {
    operations.error.set('');
    deleting.set(role);
  };

  const cancelDelete = () => {
    deleting.set(null);
    operations.error.set('');
  };

  const back = () => {
    if (busy()) return false;
    if (deleting()) {
      cancelDelete();
      return false;
    }
    if (discarding.back()) return false;
    if (editor()) {
      cancel();
      return false;
    }
    return true;
  };

  return {
    rows,
    writableLocations,
    workspace: configurationWorkspace,
    editor,
    deleting,
    confirmDelete,
    cancelDelete,
    models,
    loading,
    modelLoading,
    query,
    busy,
    discarding,
    error: operations.error,
    change,
    open,
    reloadCurrent,
    toggleEnabled,
    save,
    back,
    selectedModel,
    moreModels: () => {
      void loadModels(false);
    },
    hasMoreModels: () => !!modelPage()?.next,
    searchModels: (value: string) => {
      query.set(value);
      void loadModels(true);
    },
    cancel,
    leave: discarding.leave,
    clearBackend: () => {
      ++selectedRead;
      change('backend', null);
      selectedModel.set(null);
    },
    chooseModel: (choice: AgentModelChoice) => {
      ++selectedRead;
      change('backend', backendPreferenceToRoleBackend(choice.selection));
      selectedModel.set(choice);
    },
    effort: (level: string) => {
      const draft = editor();
      if (!draft || !draft.values.backend) return;
      const current = draft.values.backend;
      if (current.kind === 'model') {
        const updated = withThinkingLevel(
          {
            kind: 'model',
            connectionId: current.connection,
            modelId: current.modelId,
            ...(current.serviceTier ? { serviceTier: current.serviceTier } : {}),
            ...(current.thinkingLevel ? { thinkingLevel: current.thinkingLevel } : {}),
          },
          level || null,
        );
        if (updated.kind === 'model') {
          change('backend', {
            kind: 'model',
            connection: current.connection,
            modelId: current.modelId,
            ...(current.serviceTier ? { serviceTier: current.serviceTier } : {}),
            ...(updated.thinkingLevel ? { thinkingLevel: updated.thinkingLevel } : {}),
          });
        }
      } else {
        const updated = withThinkingLevel({ kind: 'executor', selection: current.selection }, level || null);
        if (updated.kind === 'executor') {
          change('backend', { kind: 'executor', selection: updated.selection });
        }
      }
    },
    refresh: () => {
      if (!editor() && !deleting() && !busy()) {
        operations.error.set('');
        void load();
      }
    },
    activate: () => {
      active = true;
      const intent = takeRoleNavigation();
      if (intent) {
        if (intent.workspace && configurationWorkspace) {
          configurationWorkspace.workspace.set(intent.workspace);
        }
        if (intent.kind === 'edit') {
          void open({ slug: intent.slug, location: intent.location });
        } else {
          void open(null, intent.prefill);
        }
        return;
      }
      if (!editor()) startWatch();
      else void Promise.all([loadModels(true), readSelectedModel()]);
    },
    deactivate: () => {
      active = false;
      stopWatch();
      ++generation;
      ++modelRead;
      ++selectedRead;
      loading.set(false);
      modelLoading.set(false);
      discarding.clear();
    },
    navigation: () =>
      `${editor()?.original?.summary.location ?? 'new'}:${editor()?.original?.summary.slug ?? 'new'}:${!!editor()}:${!!deleting()}`,
    snapshot: (): RoleSettingsSnapshot => ({ editor: editor(), opened }),
    recovered,
    remove: () => {
      const role = deleting();
      if (!role) return Promise.resolve();
      const ws = workspaceInput();
      return operations.run(async () =>
        recovered(
          await operations.mutate('agent', 'deleteRole', {
            slug: role.summary.slug,
            location: role.summary.location,
            ...(ws ? { workspace: ws } : {}),
            expectedDigest: role.digest,
          }),
        ),
      );
    },
  };
}

export type RoleSettingsOwner = ReturnType<typeof createRoleSettings>;
