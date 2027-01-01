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

import {
  cleanup,
  computed,
  effect,
  platform,
  reduceMotion,
  Scroll,
  type Signal,
  signal,
  Text,
  token,
  untracked,
  View,
} from 'nsh';
import { createNavStack, Dialog, NavPage, NavStack, Sheet } from 'nsh/base';
import type {
  AgentModelChoice,
  AgentWorkspace,
  RoleLocation,
  RolePermissions,
  RoleWorkspace,
  SkillLibraryEntry,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import { watchHost } from '../../bridge';
import { thinkingLevelLabel, tr } from '../../locale';
import { activeHostInfo } from '../../state/hostPool';
import { modelOption, type ModelChoice } from '../../state/modelMenu';
import {
  resolveModelSelection,
  roleBackendThinking,
  withRoleBackendThinking,
} from '../../state/modelSelection';
import { listHostModels } from '../../state/sessions';
import {
  loadModelCatalog,
  labelModelChoices,
  modelConnectionLabels,
} from '../../state/settings/models';
import {
  choiceBackendKey,
  deleteRole,
  roleBackendFromChoice,
  roleBackendKey,
  saveRole,
  slugifyRoleName,
  workspaceSelectionFromAgent,
  type RoleDetail,
  type RoleDraft,
  type RoleSummary,
} from '../../state/settings/roles';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import {
  partitionRolesByScope,
  type RoleScopePartition,
} from '../../../../workbench/app/roleSettingsCore';
import { hapticSelection } from '../../state/preferences';
import { readSkills } from '../../state/settings/skills';
import {
  BannerNotice,
  Button,
  CatalogSearch,
  GroupRow,
  Icon,
  InsetGroup,
  SearchField,
} from '../../ui';
import { DisclosureSymbol } from '../../ui/FeedbackSymbol';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';
import { spacing, type } from '../../theme/tokens';
import {
  confirmSettingAction,
  SettingChoice,
  SettingField,
  SettingStatus,
  SettingSwitch,
  SettingsForm,
  type SettingsPageProps,
} from './SettingsForm';
import { workspaceScope, WorkspaceScope } from './WorkspaceScope';

export type RoleTarget = {
  slug: string | null;
  location?: RoleLocation;
  workspace: AgentWorkspace | null;
};

function roleStatusBadge(role: RoleSummary): string | null {
  if (role.overridden) return tr('Overridden');
  switch (role.availability.kind) {
    case 'backendUnavailable':
      return tr('Model or runtime unavailable');
    case 'thinkingLevelUnavailable':
      return tr('Reasoning effort unavailable');
    case 'invalidFile':
      return tr('Invalid role file');
    default:
      return null;
  }
}

function roleBackendLabel(role: RoleSummary): string {
  if (!role.backendDisplay) return tr('Follow default');
  const thinking = role.backendDisplay.thinkingLevel
    ? thinkingLevelLabel(role.backendDisplay.thinkingLevel)
    : null;
  return [
    role.backendDisplay.label,
    role.backendDisplay.hostName,
    role.backendDisplay.sourceName,
    thinking,
  ]
    .filter(Boolean)
    .join(' · ');
}

function roleBoundaryLabel(role: RoleSummary): string {
  const parts: string[] = [];
  if (role.permissions === 'read_only') parts.push(tr('Read-only'));
  else if (role.permissions === 'workspace_write') parts.push(tr('Workspace write'));
  if (role.workspace === 'worktree') parts.push(tr('Worktree'));
  return parts.join(' · ');
}

function roleSubtitle(role: RoleSummary): string {
  const meta = [roleBackendLabel(role), roleBoundaryLabel(role)].filter(Boolean).join(' · ');
  return [role.description, meta].filter(Boolean).join('\n');
}

export function RolesSettingsScreen(
  props: SettingsPageProps & { open: (target: RoleTarget) => void },
) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const scope = workspaceScope(props.rootId, work.canWrite);
  const snapshot = signal<{
    generation: number;
    roles: RoleSummary[];
  } | null>(null);
  const generation = () => activeHostInfo(props.rootId)?.generation;
  const ready = () => snapshot() !== null && snapshot()?.generation === generation();

  const loadRoles = async () => {
    const started = generation();
    if (started === undefined) return;
    const current = work.fence();
    const response = await rpc.query('agent', 'roles', {
      workspace: workspaceSelectionFromAgent(scope.workspace()),
    });
    if (!current()) return;
    snapshot.set({ generation: started, roles: response.roles });
  };

  const reload = () =>
    void work.run(async () => {
      await scope.load();
      await loadRoles();
    });

  let requested: number | undefined;
  effect(() => {
    if (props.active?.() === false) {
      requested = undefined;
      return;
    }
    const connected = generation();
    if (connected === undefined || work.busy() || requested === connected) return;
    requested = connected;
    untracked(reload);
  });

  effect(() => {
    if (props.active?.() === false) return;
    const connected = generation();
    if (connected === undefined) return;
    const workspace = workspaceSelectionFromAgent(scope.workspace());
    const stop = watchHost(
      props.rootId,
      connected,
      crypto.randomUUID(),
      'watchRoles',
      { workspace },
      (view: ServiceMethods['agent']['watchRoles']['output']) => {
        if (generation() !== connected) return;
        snapshot.set({ generation: connected, roles: view.roles });
      },
      () => {},
    );
    cleanup(stop);
  });

  const partitioned = () => partitionRolesByScope(snapshot()?.roles ?? []);
  const projectDisabledOpen = signal(false);
  const personalDisabledOpen = signal(false);

  const renderRoleRow = (role: () => RoleSummary, index: () => number, total: () => number) => {
    const badge = () => roleStatusBadge(role());
    return (
      <GroupRow
        title={role().name}
        subtitle={roleSubtitle(role())}
        trailing={
          badge() ? (
            <SettingStatus
              label={badge()!}
              tone={role().availability.kind === 'invalidFile' ? 'destructive' : 'warning'}
            />
          ) : undefined
        }
        chevron
        divider={index() + 1 < total()}
        onPress={() =>
          props.open({
            slug: role().slug,
            location: role().location,
            workspace: scope.workspace(),
          })
        }
      />
    );
  };

  const renderScopeGroups = (
    scopeTitle: string,
    part: () => RoleScopePartition<RoleSummary>,
    disabledOpen: typeof projectDisabledOpen,
  ) => {
    const enabledHeader = () => `${scopeTitle} · ${tr('Enabled')} (${part().enabled.length})`;
    const disabledHeader = () => `${scopeTitle} · ${tr('Disabled')} (${part().disabled.length})`;
    return (
      <>
        <If when={part().enabled.length > 0}>
          <InsetGroup header={enabledHeader()}>
            <Each of={part().enabled} key={(role) => `${role.location}:${role.slug}`}>
              {(role, index) => renderRoleRow(role, index, () => part().enabled.length)}
            </Each>
          </InsetGroup>
        </If>
        <If when={part().disabled.length > 0}>
          <View style={{ marginBottom: spacing.sectionGap }}>
            <Button
              accessibilityLabel={disabledHeader()}
              accessibilityState={{ expanded: disabledOpen() }}
              onPress={() => {
                hapticSelection();
                disabledOpen.set(!disabledOpen());
              }}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                minHeight: 44,
                paddingHorizontal: spacing.pageX + 16,
                marginBottom: disabledOpen() ? 2 : 0,
              }}
            >
              <Text
                style={{
                  ...type.footnote,
                  flex: 1,
                  minWidth: 0,
                  fontWeight: '500',
                  color: token('muted-foreground'),
                }}
              >
                {disabledHeader()}
              </Text>
              <DisclosureSymbol expanded={disabledOpen()} />
            </Button>
            <If when={disabledOpen()}>
              <View
                style={{
                  marginHorizontal: spacing.pageX,
                  borderRadius: spacing.groupRadius,
                  borderCurve: 'continuous',
                  backgroundColor: token('surface'),
                  overflow: 'hidden',
                }}
              >
                <Each of={part().disabled} key={(role) => `${role.location}:${role.slug}`}>
                  {(role, index) => renderRoleRow(role, index, () => part().disabled.length)}
                </Each>
              </View>
            </If>
          </View>
        </If>
      </>
    );
  };

  return (
    <SettingsForm
      active={props.active}
      rootId={props.rootId}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('Roles')}
      work={work}
      ready={ready()}
      initialList={!snapshot()}
      reload={reload}
    >
      <InsetGroup>
        <WorkspaceScope
          scope={scope}
          disabled={work.busy()}
          change={(id) => {
            scope.selected.set(id);
            void work.run(loadRoles);
          }}
        />
      </InsetGroup>

      {renderScopeGroups(tr('Project roles'), () => partitioned().project, projectDisabledOpen)}
      {renderScopeGroups(tr('Personal roles'), () => partitioned().user, personalDisabledOpen)}

      <InsetGroup>
        <GroupRow
          title={tr('New role')}
          chevron
          onPress={() =>
            props.open({
              slug: null,
              workspace: scope.workspace(),
            })
          }
        />
      </InsetGroup>
    </SettingsForm>
  );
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

function skillScopeLabel(entry: SkillLibraryEntry): string {
  if (entry.bundled) return tr('Built-in');
  if (entry.location?.startsWith('project:')) return tr('Project');
  return tr('Personal');
}

function skillRowMeta(entry: SkillLibraryEntry): string {
  const parts = [skillScopeLabel(entry)];
  if (!entry.preference.enabled) parts.push(tr('Disabled'));
  return parts.join(' · ');
}

export function RoleEditor(props: SettingsPageProps & { target: RoleTarget }) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const original = signal<RoleDetail | null>(null);
  const choices = signal<ModelChoice[]>([]);
  const draft = signal<RoleDraft | null>(null);
  const nameComposing = signal(false);
  const slugComposing = signal(false);
  const descriptionComposing = signal(false);
  const instructionComposing = signal(false);
  const composing = () =>
    nameComposing() || slugComposing() || descriptionComposing() || instructionComposing();
  const skillCatalog = signal<SkillLibraryEntry[]>([]);
  const skillsLoading = signal(false);
  const skillsLoaded = signal(false);
  const skillsError = signal('');
  const skillsSheetOpen = signal(false);
  const emptyQuery = { value: '', composing: false };
  const skillQuery = signal(emptyQuery);
  let slugTouched = false;
  let baseline = '';
  let skillRead = 0;
  let alive = true;

  cleanup(() => {
    alive = false;
    ++skillRead;
  });

  const skillWorkspaceFor = (location: RoleLocation): AgentWorkspace | null =>
    location.startsWith('project:') ? props.target.workspace : null;

  const loadSkills = async (location: RoleLocation) => {
    const read = ++skillRead;
    const current = work.fence();
    skillCatalog.set([]);
    skillsLoading.set(true);
    skillsLoaded.set(false);
    skillsError.set('');
    try {
      const page = await readSkills(
        rpc,
        skillWorkspaceFor(location),
        '',
        () => current() && read === skillRead,
      );
      if (!page || !current() || read !== skillRead) return;
      skillCatalog.set(page.entries.filter((entry) => !entry.shadowedBy));
      skillsLoaded.set(true);
    } catch {
      if (current() && read === skillRead) {
        skillCatalog.set([]);
        skillsLoaded.set(false);
        skillsError.set(tr('Could not load skills.'));
      }
    } finally {
      if (alive && read === skillRead) skillsLoading.set(false);
    }
  };

  let connectionLabels: ReadonlyMap<string, string> = new Map();
  let latestRawModels: AgentModelChoice[] | null = null;
  let modelRefreshSeq = 0;

  const applyModels = (rawModels: AgentModelChoice[]) => {
    latestRawModels = rawModels;
    choices.set(labelModelChoices(rawModels, connectionLabels));
  };

  const refreshModels = async () => {
    const seq = ++modelRefreshSeq;
    const current = () => alive && seq === modelRefreshSeq;
    try {
      const rawModels = await listHostModels(props.rootId, current);
      if (!current()) return;
      applyModels(rawModels);
    } catch {
      // Retain existing model choices when a background refresh fails transiently.
    }
  };

  const load = () =>
    void work.run(async () => {
      const ws = workspaceSelectionFromAgent(props.target.workspace);
      const [detail, rawModels, catalog] = await Promise.all([
        props.target.slug
          ? rpc.query('agent', 'role', {
              slug: props.target.slug,
              location: props.target.location ?? null,
              workspace: ws,
            })
          : Promise.resolve(null),
        listHostModels(props.rootId, work.canWrite).catch(() => null),
        loadModelCatalog(rpc),
      ]);
      if (!work.canWrite()) return;
      connectionLabels = modelConnectionLabels(catalog);
      const effectiveRaw = latestRawModels ?? rawModels;
      if (effectiveRaw) latestRawModels = effectiveRaw;
      const labeled = effectiveRaw ? labelModelChoices(effectiveRaw, connectionLabels) : choices();
      if (props.target.slug && !detail) throw new Error(tr('Role not found.'));
      const value: RoleDraft = detail
        ? {
            slug: detail.summary.slug,
            location: detail.summary.location,
            name: detail.summary.name,
            description: detail.summary.description ?? '',
            instruction: detail.instruction,
            backend: detail.summary.backend ?? null,
            permissions: detail.summary.permissions,
            workspaceMode: detail.summary.workspace,
            skills: [...(detail.summary.skills ?? [])],
            enabled: detail.summary.enabled,
          }
        : {
            slug: '',
            location: props.target.workspace ? 'project:maka' : 'user:maka',
            name: '',
            description: '',
            instruction: '',
            backend: null,
            permissions: 'inherit',
            workspaceMode: 'same',
            skills: [],
            enabled: true,
          };
      slugTouched = detail !== null;
      baseline = JSON.stringify(value);
      original.set(detail);
      choices.set(labeled);
      draft.set(value);
      void loadSkills(value.location);
    });
  let loaded = false;
  effect(() => {
    if (!loaded && (props.active?.() ?? true)) {
      loaded = true;
      untracked(load);
    }
  });

  effect(() => {
    if (props.active?.() === false) return;
    const connected = activeHostInfo(props.rootId)?.generation;
    if (connected === undefined) return;
    let lastRevision: string | null = null;
    const stop = watchHost(
      props.rootId,
      connected,
      crypto.randomUUID(),
      'watchModels',
      { query: '' },
      (page: ServiceMethods['agent']['watchModels']['output']) => {
        if (!alive || page.kind !== 'ready') return;
        if (lastRevision === page.revision) return;
        lastRevision = page.revision;
        if (page.complete) {
          applyModels(page.choices);
        } else {
          void refreshModels();
        }
      },
      () => {},
    );
    cleanup(stop);
  });

  const edit = (changes: Partial<RoleDraft>) => {
    const prev = draft();
    const prevScope = prev ? (skillWorkspaceFor(prev.location)?.path ?? null) : null;
    draft.update((value) => ({ ...value!, ...changes }));
    if (changes.location) {
      const nextScope = skillWorkspaceFor(changes.location)?.path ?? null;
      if (nextScope !== prevScope || (!skillsLoaded() && !skillsLoading())) {
        void loadSkills(changes.location);
      }
    }
  };

  const findCatalogSkill = (name: string) => {
    const key = name.trim().toLowerCase();
    return skillCatalog().find(
      (item) => item.name.toLowerCase() === key || item.reference.toLowerCase() === key,
    );
  };

  const isSkillSelected = (target: string | SkillLibraryEntry) => {
    const selected = draft()?.skills ?? [];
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
  };

  const toggleSkill = (entry: SkillLibraryEntry) => {
    const current = draft();
    if (!current || work.busy()) return;
    const nameKey = entry.name.toLowerCase();
    const refKey = entry.reference.toLowerCase();
    const exists = current.skills.some((item) => {
      const key = item.toLowerCase();
      return key === nameKey || key === refKey;
    });
    const next = exists
      ? current.skills.filter((item) => {
          const key = item.toLowerCase();
          return key !== nameKey && key !== refKey;
        })
      : [...current.skills, entry.name];
    edit({ skills: next });
  };

  const removeSkill = (name: string) => {
    const current = draft();
    if (!current || work.busy()) return;
    edit({ skills: current.skills.filter((item) => item !== name) });
  };

  const availableSkills = () => {
    const terms = skillQuery().value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return skillCatalog()
      .filter((entry) => {
        if (!entry.valid) return false;
        if (terms.length === 0) return true;
        const hay = (
          entry.reference +
          ' ' +
          entry.source +
          ' ' +
          entry.name +
          ' ' +
          entry.description
        ).toLowerCase();
        return terms.every((term) => hay.includes(term));
      })
      .sort((a, b) => skillScopeRank(a) - skillScopeRank(b));
  };

  const unavailableSelected = () => {
    const terms = skillQuery().value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const result: Array<{ name: string; status?: string }> = [];
    for (const name of draft()?.skills ?? []) {
      const entry = findCatalogSkill(name);
      if (entry && entry.valid) continue;
      if (terms.length > 0 && !terms.every((term) => name.toLowerCase().includes(term))) continue;
      result.push({
        name,
        status: skillsLoaded() ? (entry ? tr('Invalid skill') : tr('Unavailable')) : undefined,
      });
    }
    return result;
  };

  const canAddCustomSkill = (): string | null => {
    const { value, composing } = skillQuery();
    if (composing) return null;
    const trimmed = normalizeSkillName(value);
    if (!trimmed) return null;
    if (findCatalogSkill(trimmed)) return null;
    if (isSkillSelected(trimmed)) return null;
    return trimmed;
  };

  const addCustomSkill = () => {
    const current = draft();
    const name = canAddCustomSkill();
    if (!current || work.busy() || !name) return;
    edit({ skills: [...current.skills, name] });
    skillQuery.set(emptyQuery);
  };

  const skillsSummaryValue = () => {
    const selected = draft()?.skills ?? [];
    if (selected.length === 0) return tr('None');
    if (selected.length === 1) return selected[0];
    return tr('{count} selected', { count: String(selected.length) });
  };

  const skillsSummarySubtitle = () => {
    const selected = draft()?.skills ?? [];
    if (selected.length === 0) return undefined;
    if (selected.length === 1) {
      if (!skillsLoaded()) return undefined;
      const entry = findCatalogSkill(selected[0]);
      if (!entry) return tr('Unavailable');
      if (!entry.valid) return tr('Invalid skill');
      if (!entry.preference.enabled) return tr('Disabled');
      return undefined;
    }
    return selected.join(', ');
  };

  const executor = computed(() => {
    const backend = draft()?.backend;
    if (backend?.kind === 'executor')
      return resolveModelSelection(backend, choices(), props.rootId);
  });
  const currentBackend = () => {
    const resolved = executor()?.backend;
    return resolved?.kind === 'executor' ? resolved : draft()!.backend;
  };
  const currentChoice = computed(() => {
    const backend = draft()?.backend;
    if (!backend) return undefined;
    if (backend.kind === 'executor') return executor()?.choice;
    const key = roleBackendKey(backend, props.rootId);
    const direct = choices().find((choice) => choiceBackendKey(choice, props.rootId) === key);
    if (direct) return direct;
    const originalBackend = original()?.summary.backend;
    const resolved = original()?.summary.backendDisplay?.backend;
    const backendHost = backend.hostRootId !== props.rootId ? (backend.hostRootId ?? '') : '';
    const originalHost =
      originalBackend?.kind === 'model' && originalBackend.hostRootId !== props.rootId
        ? (originalBackend.hostRootId ?? '')
        : '';
    const resolvedHost =
      resolved?.kind === 'model' && resolved.hostRootId !== props.rootId
        ? (resolved.hostRootId ?? '')
        : '';
    if (
      originalBackend?.kind === 'model' &&
      originalHost === backendHost &&
      originalBackend.connection === backend.connection &&
      resolved?.kind === 'model' &&
      resolvedHost === backendHost &&
      resolved.modelId === backend.modelId
    ) {
      const resolvedKey = `model:${resolvedHost}:${resolved.connectionId}:${resolved.modelId}:${resolved.serviceTier ?? ''}`;
      return choices().find((choice) => choiceBackendKey(choice, props.rootId) === resolvedKey);
    }
    return undefined;
  });
  const currentChoiceId = () => {
    const choice = currentChoice();
    return choice
      ? choiceBackendKey(choice, props.rootId)
      : roleBackendKey(draft()!.backend, props.rootId);
  };

  const fallbackBackendLabel = () => {
    const backend = draft()?.backend;
    const detail = original();
    if (
      detail?.summary.backendDisplay &&
      roleBackendKey(detail.summary.backend ?? null, props.rootId) ===
        roleBackendKey(backend ?? null, props.rootId)
    ) {
      return [
        detail.summary.backendDisplay.label,
        detail.summary.backendDisplay.hostName,
        detail.summary.backendDisplay.sourceName,
      ]
        .filter(Boolean)
        .join(' · ');
    }
    if (!backend) return tr('Follow default');
    if (backend.kind === 'model') return `${backend.modelId} (${backend.connection})`;
    return (
      backend.selection.settings.model ??
      backend.selection.settings.runtime ??
      backend.selection.executor
    );
  };

  const dirty = () => !!draft() && JSON.stringify(draft()) !== baseline;

  const save = () => {
    if (composing()) return;
    void work.run(async () => {
      const value = draft()!;
      if (!value.name.trim()) throw new Error(tr('Enter a role name.'));
      await saveRole(
        rpc,
        { ...value, backend: currentBackend() },
        original(),
        props.target.workspace,
      );
      if (work.canWrite()) props.onBack();
    });
  };

  const remove = async () => {
    const role = original()!;
    const current = work.fence();
    if (
      !(await confirmSettingAction(
        tr('Delete {name}?', { name: role.summary.name }),
        tr('Delete'),
      )) ||
      !current()
    )
      return;
    await work.run(async () => {
      await deleteRole(rpc, role, props.target.workspace);
      if (work.canWrite()) props.onBack();
    });
  };

  const locationOptions = () => {
    const opts: Array<{ id: RoleLocation; label: string }> = [];
    if (props.target.workspace) {
      opts.push(
        { id: 'project:maka', label: tr('Project (.maka/agents)') },
        { id: 'project:agents', label: tr('Project (.agents/agents)') },
      );
    }
    opts.push(
      { id: 'user:maka', label: tr('Personal (~/.maka/agents)') },
      { id: 'user:agents', label: tr('Personal (~/.agents/agents)') },
    );
    return opts;
  };

  return (
    <SettingsForm
      active={props.active}
      rootId={props.rootId}
      title={original()?.summary.name ?? tr('New role')}
      onBack={props.onBack}
      backLabel={tr('Roles')}
      work={work}
      ready={!!draft()}
      reload={load}
      dirty={dirty()}
      saveDisabled={composing()}
      save={save}
    >
      <InsetGroup>
        <SettingField
          label={tr('Name')}
          inline
          prose
          value={draft()!.name}
          composing={nameComposing}
          edit={(name) => {
            const changes: Partial<RoleDraft> = { name };
            if (!original() && !slugTouched) changes.slug = slugifyRoleName(name);
            edit(changes);
          }}
          disabled={work.busy()}
          divider
        />
        <If when={!original()}>
          <SettingField
            label={tr('Slug')}
            value={draft()!.slug}
            composing={slugComposing}
            edit={(slug) => {
              slugTouched = true;
              edit({ slug });
            }}
            disabled={work.busy()}
            divider
          />
          <SettingChoice
            title={tr('Location')}
            value={draft()!.location}
            options={locationOptions()}
            disabled={work.busy()}
            divider
            change={(location) => edit({ location: location as RoleLocation })}
          />
        </If>
        <SettingField
          label={tr('Description')}
          prose
          value={draft()!.description}
          composing={descriptionComposing}
          edit={(description) => edit({ description })}
          disabled={work.busy()}
          divider
        />
        <SettingField
          label={tr('Instructions')}
          prose
          value={draft()!.instruction}
          composing={instructionComposing}
          edit={(instruction) => edit({ instruction })}
          multiline
          disabled={work.busy()}
          divider
        />
        <SettingSwitch
          title={tr('Enabled')}
          checked={draft()!.enabled}
          disabled={work.busy()}
          change={(enabled) => edit({ enabled })}
        />
      </InsetGroup>

      <InsetGroup>
        <SettingChoice
          title={tr('Model')}
          multiline
          value={currentChoiceId()}
          options={[
            { id: '', label: tr('Follow default') },
            ...(!currentChoice() && draft()!.backend
              ? [
                  {
                    id: roleBackendKey(draft()!.backend, props.rootId),
                    label: fallbackBackendLabel(),
                  },
                ]
              : []),
            ...choices().map((choice) =>
              modelOption(choice, choiceBackendKey(choice, props.rootId)),
            ),
          ]}
          disabled={work.busy()}
          divider={Boolean(currentChoice()?.thinkingLevels.length)}
          change={(id) => {
            if (!id) {
              edit({ backend: null });
              return;
            }
            if (id === currentChoiceId()) return;
            const matched = choices().find(
              (choice) => choiceBackendKey(choice, props.rootId) === id,
            );
            if (matched) edit({ backend: roleBackendFromChoice(matched) });
          }}
        />
        <If when={Boolean(currentChoice()?.thinkingLevels.length)}>
          <SettingChoice
            title={tr('Reasoning effort')}
            value={roleBackendThinking(currentBackend()) ?? ''}
            options={[
              { id: '', label: tr('Default') },
              ...currentChoice()!.thinkingLevels.map((id) => ({
                id,
                label: thinkingLevelLabel(id),
              })),
            ]}
            disabled={work.busy()}
            change={(level) => {
              const backend = currentBackend();
              if (!backend) return;
              edit({
                backend: withRoleBackendThinking(
                  backend,
                  level ? (level as NonNullable<ReturnType<typeof roleBackendThinking>>) : null,
                ),
              });
            }}
          />
        </If>
      </InsetGroup>

      <InsetGroup>
        <SettingChoice
          title={tr('Permissions')}
          value={draft()!.permissions}
          options={[
            { id: 'inherit', label: tr('Inherit') },
            { id: 'read_only', label: tr('Read-only') },
            { id: 'workspace_write', label: tr('Workspace write') },
          ]}
          disabled={work.busy()}
          divider
          change={(permissions) => edit({ permissions: permissions as RolePermissions })}
        />
        <SettingChoice
          title={tr('Workspace')}
          value={draft()!.workspaceMode}
          options={[
            { id: 'same', label: tr('Same workspace') },
            { id: 'worktree', label: tr('Isolated worktree') },
          ]}
          disabled={work.busy()}
          divider
          change={(workspaceMode) => edit({ workspaceMode: workspaceMode as RoleWorkspace })}
        />
        <GroupRow
          title={tr('Skills')}
          subtitle={skillsSummarySubtitle()}
          value={skillsSummaryValue()}
          chevron
          disabled={work.busy()}
          onPress={() => {
            skillQuery.set(emptyQuery);
            skillsSheetOpen.set(true);
            if (!skillsLoaded() && !skillsLoading() && draft()) {
              void loadSkills(draft()!.location);
            }
          }}
        />
      </InsetGroup>

      <If when={original()}>
        <InsetGroup>
          <GroupRow
            title={tr('Delete')}
            tone="destructive"
            disabled={work.busy()}
            onPress={() => void remove()}
          />
        </InsetGroup>
      </If>

      <If when={skillsSheetOpen() && draft()}>
        <RoleSkillsSheet
          query={skillQuery}
          loading={skillsLoading}
          loaded={skillsLoaded}
          error={skillsError}
          available={availableSkills}
          unavailableSelected={unavailableSelected}
          customSkill={canAddCustomSkill}
          isSelected={isSkillSelected}
          onToggle={toggleSkill}
          onRemove={removeSkill}
          onAddCustom={addCustomSkill}
          onClose={() => {
            skillsSheetOpen.set(false);
            skillQuery.set(emptyQuery);
          }}
        />
      </If>
    </SettingsForm>
  );
}

function RoleSkillsSheet(props: {
  query: Signal<{ value: string; composing: boolean }>;
  loading: () => boolean;
  loaded: () => boolean;
  error: () => string;
  available: () => SkillLibraryEntry[];
  unavailableSelected: () => Array<{ name: string; status?: string }>;
  customSkill: () => string | null;
  isSelected: (entry: SkillLibraryEntry) => boolean;
  onToggle: (entry: SkillLibraryEntry) => void;
  onRemove: (name: string) => void;
  onAddCustom: () => void;
  onClose: () => void;
}) {
  const list = () => (
    <Scroll
      style={{ flex: 1 }}
      keyboardDismissMode="interactive"
      keyboardShouldPersistTaps="handled"
      contentStyle={{
        paddingTop: platform.os === 'ios' ? 16 : 0,
        paddingBottom: 'calc(env(safe-area-inset-bottom) + 16px)',
      }}
    >
      <If when={props.error()}>
        <BannerNotice title={props.error()} tone="destructive" />
      </If>
      <If when={props.loading() && !props.loaded()}>
        <View style={{ paddingHorizontal: 16, paddingBottom: 12 }}>
          <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
            {tr('Loading…')}
          </Text>
        </View>
      </If>
      <If when={props.unavailableSelected().length > 0}>
        <InsetGroup header={tr('Selected')}>
          <Each of={props.unavailableSelected()} key={(item) => item.name}>
            {(item, index) => (
              <GroupRow
                title={item().name}
                value={item().status}
                selected
                trailing={<Icon name="check" color={token('primary')} size={18} />}
                divider={index() < props.unavailableSelected().length - 1}
                onPress={() => props.onRemove(item().name)}
              />
            )}
          </Each>
        </InsetGroup>
      </If>
      <If when={props.available().length > 0 || Boolean(props.customSkill())}>
        <InsetGroup>
          <Each of={props.available()} key={(entry) => entry.reference}>
            {(entry, index) => (
              <GroupRow
                title={entry().name}
                subtitle={entry().description || undefined}
                value={skillRowMeta(entry())}
                selected={props.isSelected(entry())}
                trailing={
                  <If when={props.isSelected(entry())}>
                    <Icon name="check" color={token('primary')} size={18} />
                  </If>
                }
                divider={index() < props.available().length - 1 || Boolean(props.customSkill())}
                onPress={() => props.onToggle(entry())}
              />
            )}
          </Each>
          <If when={props.customSkill()}>
            <GroupRow
              leading={<Icon name="plus" color={token('primary')} size={18} />}
              title={tr('Add "{name}"', { name: props.customSkill()! })}
              onPress={props.onAddCustom}
            />
          </If>
        </InsetGroup>
      </If>
      <If
        when={
          !props.loading() &&
          !props.error() &&
          props.available().length === 0 &&
          props.unavailableSelected().length === 0 &&
          !props.customSkill()
        }
      >
        <InsetGroup>
          <GroupRow
            title={
              props.query().value.trim() ? tr('No skills match this search.') : tr('No skills')
            }
          />
        </InsetGroup>
      </If>
    </Scroll>
  );
  if (platform.os === 'ios') {
    const nav = createNavStack(['skills']);
    return (
      <Dialog
        open
        presentation="pageSheet"
        detents={['large']}
        animation={reduceMotion() ? 'none' : 'slide'}
        accessibilityLabel={tr('Skills')}
        onOpenChange={({ open }) => {
          if (!open) props.onClose();
        }}
        style={{ flex: 1 }}
      >
        <NavStack state={nav} style={{ flex: 1 }}>
          {() => (
            <NavPage
              title={tr('Skills')}
              ios={{
                headerRightItems: [
                  { key: 'done', systemItem: 'done', label: tr('Done'), onPress: props.onClose },
                ],
              }}
              style={{
                flex: 1,
                backgroundColor: token('grouped-bg'),
                paddingBottom: 'env(keyboard-inset-height)',
              }}
            >
              <CatalogSearch
                style={{ position: 'absolute', width: 0, height: 0 }}
                initialQuery={props.query().value || props.query().composing ? undefined : ''}
                placeholder={tr('Search skills')}
                onQuery={(query) => props.query.set(query)}
              />
              {list()}
            </NavPage>
          )}
        </NavStack>
      </Dialog>
    );
  }
  const sheet = sheetInsets();
  return (
    <Sheet
      open
      accessibilityLabel={tr('Skills')}
      detents={['large']}
      closeOnSwipe
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{
        backgroundColor: token('grouped-bg'),
        paddingTop: 10,
        ...sheet.extraGutters(),
        ...sheet.keyboardBounds(),
      }}
    >
      <SheetHeader title={tr('Skills')} action={tr('Done')} onPress={props.onClose} />
      <SearchField
        value={props.query().value}
        placeholder={tr('Search skills')}
        onChange={(value) => props.query.set({ value, composing: false })}
      />
      {list()}
    </Sheet>
  );
}
