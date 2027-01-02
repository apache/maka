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
  SkillLibraryCursor,
  SkillLibraryEntry,
} from '../../../packages/plugin-sdk/src/index.js';
import type { ConfigurationWorkspace } from '../../../products/maka/workbench/app/ConfigurationScope';
import type { SettingsOperations } from './settingsOperations';
import { createSettingsDiscard } from './settingsDiscard';
import { sameValue } from '../value';
import { withThinkingLevel } from './modelSelection';
import { UiError } from './text';
import { tr } from './locale';

export type RoleSummary = Output<'agent', 'roles'>['roles'][number];
export type RoleDetail = NonNullable<Output<'agent', 'role'>>;
export type RoleBackend = NonNullable<Input<'agent', 'saveRole'>['backend']>;
export type RoleSkillStatus = 'active' | 'disabled' | 'invalid' | 'missing';
export type RoleDraftValues = {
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

export type RoleEditor = {
  original: RoleDetail | null;
  values: RoleDraftValues;
  slugTouched: boolean;
  conflictDigest: string | null;
};

export type RoleSettingsSnapshot = {
  editor: RoleEditor | null;
  opened: RoleDraftValues | null;
  workspace?: AgentWorkspace | null;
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
const DEFAULT_ROLE_ROOT = '__default__';
function createRecentRoleSignal() {
  return signal<string[]>([]);
}
type SharedRoleNavigation = {
  pendingIntent: RoleNavigationIntent | null;
  recentOrder: ReturnType<typeof createRecentRoleSignal>;
};
const sharedRoleNavs = ((globalThis as { [ROLE_NAV_KEY]?: Map<string, SharedRoleNavigation> })[
  ROLE_NAV_KEY
] ??= new Map<string, SharedRoleNavigation>());

function roleNavFor(rootId?: string | null): SharedRoleNavigation {
  const key = typeof rootId === 'string' && rootId.length > 0 ? rootId : DEFAULT_ROLE_ROOT;
  let entry = sharedRoleNavs.get(key);
  if (!entry) {
    entry = {
      pendingIntent: null,
      recentOrder: createRecentRoleSignal(),
    };
    sharedRoleNavs.set(key, entry);
  }
  return entry;
}

export function stageRoleNavigation(intent: RoleNavigationIntent, rootId?: string | null): void {
  roleNavFor(rootId).pendingIntent = intent;
}

export function takeRoleNavigation(rootId?: string | null): RoleNavigationIntent | null {
  const nav = roleNavFor(rootId);
  const next = nav.pendingIntent;
  nav.pendingIntent = null;
  return next;
}

export function rememberUsedRole(slug: string, rootId?: string | null): void {
  const nav = roleNavFor(rootId);
  const next = [slug, ...nav.recentOrder().filter((item) => item !== slug)].slice(0, 6);
  nav.recentOrder.set(next);
}

export function recentRoleSlugs(rootId?: string | null): readonly string[] {
  return roleNavFor(rootId).recentOrder();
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

export function effectiveHostRootId(
  hostRootId: string | null | undefined,
  localRootId?: string | null,
): string | null {
  if (!hostRootId) return null;
  if (localRootId && hostRootId === localRootId) return null;
  return hostRootId;
}

export function backendPreferenceToRoleBackend(
  backend: AgentBackendPreference | null | undefined,
): RoleBackend | null {
  if (!backend) return null;
  if (backend.kind === 'model') {
    return {
      kind: 'model',
      ...(backend.hostRootId ? { hostRootId: backend.hostRootId } : {}),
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
      throw new UiError(
        'Choose a workspace or configure a home directory before saving this role.',
      );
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

function normalizeSkillName(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || /[\u0000-\u001f\u007f]/.test(trimmed)) return null;
  return trimmed;
}

function skillScopeRank(entry: SkillLibraryEntry): number {
  if (entry.bundled) return 2;
  if (entry.location?.startsWith('project:')) return 0;
  return 1;
}

function restoreDraftValues(raw: RoleDraftValues & { skillsText?: unknown }): RoleDraftValues {
  const { skillsText, ...rest } = raw;
  let skills: string[];
  if (Array.isArray(raw.skills)) {
    skills = [...raw.skills];
  } else if (typeof skillsText === 'string') {
    const seen = new Set<string>();
    skills = [];
    for (const part of skillsText.split(/[,\n]+/)) {
      const trimmed = part.trim();
      if (trimmed && !seen.has(trimmed)) {
        seen.add(trimmed);
        skills.push(trimmed);
      }
    }
  } else {
    skills = [];
  }
  return { ...rest, skills };
}

function workspaceSelectionFor(ws: AgentWorkspace | null) {
  if (!ws) return null;
  return ws.projectId
    ? { kind: 'project' as const, projectId: ws.projectId, path: ws.path }
    : { kind: 'directory' as const, path: ws.path };
}

export function createRoleSettings(
  host: Host,
  operations: SettingsOperations,
  configurationWorkspace?: ConfigurationWorkspace,
  restored?: RoleSettingsSnapshot,
) {
  const initialEditor = restored?.editor
    ? { ...restored.editor, values: restoreDraftValues(restored.editor.values) }
    : null;
  if (restored?.workspace && configurationWorkspace && !configurationWorkspace.workspace()) {
    configurationWorkspace.workspace.set(restored.workspace);
  }
  const rows = signal<RoleSummary[] | null>(null);
  const writableLocations = signal<RoleLocation[]>(['user:maka']);
  const editor = signal<RoleEditor | null>(initialEditor);
  const deleting = signal<RoleDetail | null>(null);
  const models = signal<AgentModelChoice[]>([]);
  const loading = signal(false);
  const modelLoading = signal(false);
  const query = signal('');
  const modelPage = signal<Extract<Output<'agent', 'models'>, { kind: 'ready' }> | null>(null);
  const selectedModel = signal<AgentModelChoice | null>(null);
  const skillCatalog = signal<SkillLibraryEntry[]>([]);
  const skillsLoading = signal(false);
  const skillsLoaded = signal(false);
  const skillsError = signal('');
  const skillQuery = signal('');
  let modelRead = 0;
  let selectedRead = 0;
  let skillRead = 0;
  let opened = restored?.opened ? restoreDraftValues(restored.opened) : null;
  let editorWorkspace: AgentWorkspace | null =
    restored?.workspace ?? (initialEditor ? (configurationWorkspace?.workspace() ?? null) : null);
  let alive = true;
  let active = false;
  let generation = 0;
  let watchHandle: { close(): Promise<void> } | null = null;
  let watchGen = 0;
  let modelWatchHandle: { close(): Promise<void> } | null = null;
  let modelWatchGen = 0;

  const stopWatch = () => {
    ++watchGen;
    const handle = watchHandle;
    watchHandle = null;
    if (handle) void handle.close().catch(() => {});
  };

  const stopModelWatch = () => {
    ++modelWatchGen;
    const handle = modelWatchHandle;
    modelWatchHandle = null;
    if (handle) void handle.close().catch(() => {});
  };

  cleanup(() => {
    alive = false;
    active = false;
    ++generation;
    ++modelRead;
    ++selectedRead;
    ++skillRead;
    stopWatch();
    stopModelWatch();
  });

  const busy = () =>
    operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;

  const workspaceInput = () => workspaceSelectionFor(configurationWorkspace?.workspace() ?? null);

  const editorWorkspaceTarget = () =>
    editorWorkspace ?? configurationWorkspace?.workspace() ?? null;

  const editorWorkspaceInput = () => workspaceSelectionFor(editorWorkspaceTarget());

  const skillWorkspaceFor = (location: RoleLocation): AgentWorkspace | null =>
    location.startsWith('project:') ? editorWorkspaceTarget() : null;

  const applyView = (view: Output<'agent', 'roles'>) => {
    rows.set(view.roles);
    writableLocations.set(view.writableLocations);
  };

  const close = () => {
    stopModelWatch();
    editor.set(null);
    editorWorkspace = null;
    deleting.set(null);
    ++modelRead;
    ++selectedRead;
    ++skillRead;
    modelLoading.set(false);
    skillsLoading.set(false);
    skillsLoaded.set(false);
    skillsError.set('');
    skillCatalog.set([]);
    skillQuery.set('');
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
    if (restart) stopModelWatch();
    const read = ++modelRead;
    const page = restart ? null : modelPage();
    const currentQuery = query();
    modelLoading.set(true);
    try {
      const result: Output<'agent', 'models'> = await host.query(
        'agent',
        'models',
        page?.next
          ? { kind: 'continue', revision: page.revision, cursor: page.next }
          : { kind: 'start', query: currentQuery },
      );
      if (!alive || read !== modelRead) return;
      if (result.kind === 'changed') {
        void loadModels(true);
        return;
      }
      if (!restart && page?.next && modelPage()?.revision !== result.revision) return;
      modelPage.set(result);
      models.set([...(restart ? [] : models()), ...result.choices]);
      if (restart && result.refreshing && typeof host.subscribe === 'function') {
        const watchId = ++modelWatchGen;
        void host
          .subscribe('agent', 'watchModels', { query: currentQuery })
          .then((sub) => {
            if (!alive || !active || watchId !== modelWatchGen) {
              void sub.close().catch(() => {});
              return;
            }
            modelWatchHandle = sub;
            const pump = async () => {
              try {
                while (alive && active && watchId === modelWatchGen) {
                  const update = await sub.next();
                  if (update === null || !alive || !active || watchId !== modelWatchGen) break;
                  if (update.kind !== 'ready') continue;
                  if (update.revision !== modelPage()?.revision) {
                    modelPage.set(update);
                    models.set(update.choices);
                  }
                  if (!update.refreshing) break;
                }
              } catch {
                // Ignore transient watch closures; explicit reloads remain available.
              } finally {
                if (modelWatchHandle === sub) modelWatchHandle = null;
                void sub.close().catch(() => {});
              }
            };
            void pump();
          })
          .catch(() => {});
      }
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
    const effectiveHost = effectiveHostRootId(
      backend.kind === 'model' ? backend.hostRootId : backend.selection.hostRootId,
      host.rootId,
    );
    const resolvedPref: AgentBackendPreference | null =
      draft.original?.summary.backendDisplay?.backend &&
      sameValue(draft.original.summary.backend, backend)
        ? draft.original.summary.backendDisplay.backend
        : backend.kind === 'model'
          ? {
              kind: 'model',
              ...(effectiveHost ? { hostRootId: effectiveHost } : {}),
              connectionId: backend.connection,
              modelId: backend.modelId,
              ...(backend.serviceTier ? { serviceTier: backend.serviceTier } : {}),
              ...(backend.thinkingLevel ? { thinkingLevel: backend.thinkingLevel } : {}),
            }
          : {
              kind: 'executor',
              selection: {
                ...backend.selection,
                ...(effectiveHost ? { hostRootId: effectiveHost } : { hostRootId: null }),
              },
            };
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

  const loadSkills = async (location: RoleLocation) => {
    const read = ++skillRead;
    const workspace = skillWorkspaceFor(location);
    skillCatalog.set([]);
    skillsLoading.set(true);
    skillsLoaded.set(false);
    skillsError.set('');
    try {
      for (let attempt = 0; attempt < 3; attempt += 1) {
        const entries: SkillLibraryEntry[] = [];
        let cursor: SkillLibraryCursor | null = null;
        let changed = false;
        while (true) {
          const page: Output<'skills', 'list'> = await host.query('skills', 'list', {
            workspace,
            query: '',
            cursor,
          });
          if (!alive || read !== skillRead) return;
          if (page.kind === 'changed') {
            changed = true;
            break;
          }
          entries.push(...page.entries);
          cursor = page.after ?? null;
          if (!cursor) break;
        }
        if (!changed) {
          skillCatalog.set(entries.filter((entry) => !entry.shadowedBy));
          skillsLoaded.set(true);
          return;
        }
      }
      throw new Error('skills_changed');
    } catch {
      if (alive && read === skillRead) {
        skillCatalog.set([]);
        skillsLoaded.set(false);
        skillsError.set(tr('Could not load skills.'));
      }
    } finally {
      if (alive && read === skillRead) skillsLoading.set(false);
    }
  };

  const open = async (
    target: { slug: string; location?: RoleLocation } | null,
    prefill?: RolePrefill,
    workspaceOverride?: AgentWorkspace | null,
  ) => {
    if (busy() || loading()) return;
    const read = ++generation;
    loading.set(true);
    operations.error.set('');
    try {
      const targetWorkspace =
        workspaceOverride !== undefined
          ? workspaceOverride
          : (configurationWorkspace?.workspace() ?? null);
      const ws = workspaceSelectionFor(targetWorkspace);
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
            skills: [...(detail.summary.skills ?? [])],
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
            skills: [],
            enabled: true,
          };
      opened = values;
      editorWorkspace = targetWorkspace;
      editor.set({
        original: detail,
        values,
        slugTouched: Boolean(detail),
        conflictDigest: null,
      });
      selectedModel.set(null);
      query.set('');
      skillQuery.set('');
      void loadSkills(values.location);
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
    const prevScope = skillWorkspaceFor(draft.values.location)?.path ?? null;
    const nextValues = { ...draft.values, [key]: value };
    let slugTouched = draft.slugTouched;
    if (key === 'slug') slugTouched = true;
    if (key === 'name' && !draft.original && !slugTouched) {
      nextValues.slug = typeof value === 'string' && value.trim() ? slugFromRoleName(value) : '';
    }
    editor.set({ ...draft, values: nextValues, slugTouched });
    if (key === 'location') {
      const nextScope = skillWorkspaceFor(nextValues.location)?.path ?? null;
      if (nextScope !== prevScope || (!skillsLoaded() && !skillsLoading())) {
        void loadSkills(nextValues.location);
      }
    }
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
    await open(
      { slug: draft.original.summary.slug, location: draft.original.summary.location },
      undefined,
      editorWorkspaceTarget(),
    );
  };

  const save = () => {
    const draft = editor();
    if (!draft) return Promise.resolve();
    return operations.run(async () => {
      const { original, values } = draft;
      const slug = values.slug.trim() || slugFromRoleName(values.name);
      const ws = editorWorkspaceInput();
      const result = await operations.mutate('agent', 'saveRole', {
        slug,
        location: values.location,
        ...(ws ? { workspace: ws } : {}),
        ...(original ? { expectedDigest: original.digest } : {}),
        ...(original && original.summary.slug !== slug
          ? { renameFrom: original.summary.slug }
          : {}),
        name: values.name.trim(),
        description: values.description.trim(),
        instruction: values.instruction,
        backend: values.backend,
        permissions: values.permissions,
        workspaceMode: values.workspaceMode,
        skills: values.skills,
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
    localRootId: host.rootId ?? null,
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
    skillCatalog,
    skillsLoading,
    skillsLoaded,
    skillsError,
    skillQuery,
    ensureSkillsLoaded: () => {
      const draft = editor();
      if (draft && !skillsLoaded() && !skillsLoading()) void loadSkills(draft.values.location);
    },
    availableSkills: () => {
      const terms = skillQuery().trim().toLowerCase().split(/\s+/).filter(Boolean);
      return skillCatalog()
        .filter((entry) => {
          if (!entry.valid) return false;
          if (terms.length === 0) return true;
          const hay =
            `${entry.reference} ${entry.source} ${entry.name} ${entry.description}`.toLowerCase();
          return terms.every((term) => hay.includes(term));
        })
        .sort((a, b) => skillScopeRank(a) - skillScopeRank(b));
    },
    isSkillSelected: (target: string | SkillLibraryEntry) => {
      const selected = editor()?.values.skills ?? [];
      if (typeof target === 'string') {
        const key = target.trim().toLowerCase();
        return selected.some((item) => item.toLowerCase() === key);
      }
      const nameKey = target.name.toLowerCase();
      const refKey = target.reference.toLowerCase();
      return selected.some((item) => {
        const key = item.toLowerCase();
        return key === nameKey || key === refKey;
      });
    },
    skillStatus: (name: string): RoleSkillStatus | null => {
      if (!skillsLoaded()) return null;
      const key = name.trim().toLowerCase();
      const entry = skillCatalog().find(
        (item) => item.name.toLowerCase() === key || item.reference.toLowerCase() === key,
      );
      if (!entry) return 'missing';
      if (!entry.valid) return 'invalid';
      if (!entry.preference.enabled) return 'disabled';
      return 'active';
    },
    toggleSkill: (entry: SkillLibraryEntry) => {
      const draft = editor();
      if (!draft || busy()) return;
      const nameKey = entry.name.toLowerCase();
      const refKey = entry.reference.toLowerCase();
      const exists = draft.values.skills.some((item) => {
        const key = item.toLowerCase();
        return key === nameKey || key === refKey;
      });
      const next = exists
        ? draft.values.skills.filter((item) => {
            const key = item.toLowerCase();
            return key !== nameKey && key !== refKey;
          })
        : [...draft.values.skills, entry.name];
      change('skills', next);
    },
    removeSkill: (name: string) => {
      const draft = editor();
      if (!draft || busy()) return;
      change(
        'skills',
        draft.values.skills.filter((item) => item !== name),
      );
    },
    canAddCustomSkill: (): string | null => {
      const trimmed = normalizeSkillName(skillQuery());
      if (!trimmed) return null;
      const key = trimmed.toLowerCase();
      if (
        skillCatalog().some(
          (item) => item.name.toLowerCase() === key || item.reference.toLowerCase() === key,
        )
      ) {
        return null;
      }
      const selected = editor()?.values.skills ?? [];
      if (selected.some((item) => item.toLowerCase() === key)) return null;
      return trimmed;
    },
    addCustomSkill: (raw: string) => {
      const draft = editor();
      if (!draft || busy()) return;
      const trimmed = normalizeSkillName(raw);
      if (!trimmed) return;
      const key = trimmed.toLowerCase();
      const existing = skillCatalog().find(
        (item) => item.name.toLowerCase() === key || item.reference.toLowerCase() === key,
      );
      if (existing && !existing.valid) return;
      const canonical = existing ? existing.name : trimmed;
      const already = draft.values.skills.some((item) => {
        const itemKey = item.toLowerCase();
        return (
          itemKey === canonical.toLowerCase() ||
          (existing ? itemKey === existing.reference.toLowerCase() : false)
        );
      });
      if (!already) change('skills', [...draft.values.skills, canonical]);
      skillQuery.set('');
    },
    submitSkillQuery: () => {
      const draft = editor();
      if (!draft || busy()) return;
      const trimmed = normalizeSkillName(skillQuery());
      if (!trimmed) return;
      const key = trimmed.toLowerCase();
      const existing = skillCatalog().find(
        (item) => item.name.toLowerCase() === key || item.reference.toLowerCase() === key,
      );
      if (existing) {
        if (!existing.valid) return;
        const nameKey = existing.name.toLowerCase();
        const refKey = existing.reference.toLowerCase();
        const exists = draft.values.skills.some((item) => {
          const itemKey = item.toLowerCase();
          return itemKey === nameKey || itemKey === refKey;
        });
        const next = exists
          ? draft.values.skills.filter((item) => {
              const itemKey = item.toLowerCase();
              return itemKey !== nameKey && itemKey !== refKey;
            })
          : [...draft.values.skills, existing.name];
        change('skills', next);
        skillQuery.set('');
        return;
      }
      const already = draft.values.skills.some((item) => item.toLowerCase() === key);
      if (!already) change('skills', [...draft.values.skills, trimmed]);
      skillQuery.set('');
    },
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
    reloadModels: () => {
      if (!modelLoading()) void loadModels(true);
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
            ...(current.hostRootId ? { hostRootId: current.hostRootId } : {}),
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
            ...(current.hostRootId ? { hostRootId: current.hostRootId } : {}),
            connection: current.connection,
            modelId: current.modelId,
            ...(current.serviceTier ? { serviceTier: current.serviceTier } : {}),
            ...(updated.thinkingLevel ? { thinkingLevel: updated.thinkingLevel } : {}),
          });
        }
      } else {
        const updated = withThinkingLevel(
          { kind: 'executor', selection: current.selection },
          level || null,
        );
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
      const intent = takeRoleNavigation(host.rootId);
      if (intent) {
        if (intent.workspace && configurationWorkspace) {
          configurationWorkspace.workspace.set(intent.workspace);
        }
        if (intent.kind === 'edit') {
          void open({ slug: intent.slug, location: intent.location }, undefined, intent.workspace);
        } else {
          void open(null, intent.prefill, intent.workspace);
        }
        return;
      }
      if (!editor()) startWatch();
      else {
        const current = editor()!;
        void loadSkills(current.values.location);
        if (!current.original) {
          const read = ++generation;
          const ws = editorWorkspaceInput();
          void host
            .query('agent', 'roles', ws ? { workspace: ws } : {})
            .then((view) => {
              if (alive && read === generation) applyView(view);
            })
            .catch(() => {});
        }
        void Promise.all([loadModels(true), readSelectedModel()]);
      }
    },
    deactivate: () => {
      active = false;
      stopWatch();
      stopModelWatch();
      ++generation;
      ++modelRead;
      ++selectedRead;
      ++skillRead;
      loading.set(false);
      modelLoading.set(false);
      skillsLoading.set(false);
      discarding.clear();
    },
    navigation: () =>
      `${editor()?.original?.summary.location ?? 'new'}:${editor()?.original?.summary.slug ?? 'new'}:${!!editor()}:${!!deleting()}`,
    snapshot: (): RoleSettingsSnapshot => ({
      editor: editor(),
      opened,
      workspace: editorWorkspace,
    }),
    recovered,
    remove: () => {
      const role = deleting();
      if (!role) return Promise.resolve();
      const ws = editor() ? editorWorkspaceInput() : workspaceInput();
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
