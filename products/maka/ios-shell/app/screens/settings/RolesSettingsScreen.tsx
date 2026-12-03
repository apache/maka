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

import { effect, signal, untracked } from 'nsh';
import type {
  AgentModelChoice,
  AgentWorkspace,
  RoleLocation,
  RolePermissions,
  RoleWorkspace,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { thinkingLevelLabel, tr } from '../../locale';
import { activeHostInfo } from '../../state/hostPool';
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
  roleBackendThinking,
  saveRole,
  slugifyRoleName,
  withRoleBackendThinking,
  workspaceSelectionFromAgent,
  type RoleDetail,
  type RoleDraft,
  type RoleSummary,
} from '../../state/settings/roles';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { GroupRow, InsetGroup } from '../../ui';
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
    case 'disabled':
      return tr('Disabled');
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
  return [role.backendDisplay.label, role.backendDisplay.sourceName, thinking]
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

  const projectRoles = () =>
    (snapshot()?.roles ?? []).filter((role) => role.scope === 'project');
  const personalRoles = () =>
    (snapshot()?.roles ?? []).filter((role) => role.scope === 'user');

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

      <If when={projectRoles().length > 0}>
        <InsetGroup header={tr('Project roles')}>
          <Each of={projectRoles()} key={(role) => `${role.location}:${role.slug}`}>
            {(role, index) => renderRoleRow(role, index, () => projectRoles().length)}
          </Each>
        </InsetGroup>
      </If>

      <If when={personalRoles().length > 0}>
        <InsetGroup header={tr('Personal roles')}>
          <Each of={personalRoles()} key={(role) => `${role.location}:${role.slug}`}>
            {(role, index) => renderRoleRow(role, index, () => personalRoles().length)}
          </Each>
        </InsetGroup>
      </If>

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

export function RoleEditor(props: SettingsPageProps & { target: RoleTarget }) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration);
  const original = signal<RoleDetail | null>(null);
  const choices = signal<AgentModelChoice[]>([]);
  const draft = signal<RoleDraft | null>(null);
  let slugTouched = false;
  let baseline = '';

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
        listHostModels(props.rootId, work.canWrite).catch(() => [] as AgentModelChoice[]),
        loadModelCatalog(rpc),
      ]);
      if (!work.canWrite()) return;
      const labels = modelConnectionLabels(catalog);
      const labeled = labelModelChoices(rawModels, labels);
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
            skillsText: (detail.summary.skills ?? []).join(', '),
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
            skillsText: '',
            enabled: true,
          };
      slugTouched = detail !== null;
      baseline = JSON.stringify(value);
      original.set(detail);
      choices.set(labeled);
      draft.set(value);
    });
  let loaded = false;
  effect(() => {
    if (!loaded && (props.active?.() ?? true)) {
      loaded = true;
      untracked(load);
    }
  });

  const edit = (changes: Partial<RoleDraft>) =>
    draft.update((value) => ({ ...value!, ...changes }));

  const currentChoice = () => {
    const backend = draft()?.backend;
    if (!backend) return undefined;
    const key = roleBackendKey(backend);
    const direct = choices().find((choice) => choiceBackendKey(choice) === key);
    if (direct) return direct;
    const resolved = original()?.summary.backendDisplay?.backend;
    if (backend.kind === 'model' && resolved?.kind === 'model' && resolved.modelId === backend.modelId) {
      const resolvedKey = `model:${resolved.connectionId}:${resolved.modelId}:${resolved.serviceTier ?? ''}`;
      return choices().find((choice) => choiceBackendKey(choice) === resolvedKey);
    }
    return undefined;
  };

  const fallbackBackendLabel = () => {
    const detail = original();
    if (detail?.summary.backendDisplay) {
      return [
        detail.summary.backendDisplay.label,
        detail.summary.backendDisplay.sourceName,
      ]
        .filter(Boolean)
        .join(' · ');
    }
    const backend = draft()?.backend;
    if (!backend) return tr('Follow default');
    if (backend.kind === 'model') return `${backend.modelId} (${backend.connection})`;
    return (
      backend.selection.settings.model ??
      backend.selection.settings.runtime ??
      backend.selection.executor
    );
  };

  const dirty = () => !!draft() && JSON.stringify(draft()) !== baseline;

  const save = () =>
    void work.run(async () => {
      const value = draft()!;
      if (!value.name.trim()) throw new Error(tr('Enter a role name.'));
      await saveRole(rpc, value, original(), props.target.workspace);
      if (work.canWrite()) props.onBack();
    });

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
      save={save}
    >
      <InsetGroup>
        <SettingField
          label={tr('Name')}
          value={draft()!.name}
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
          value={draft()!.description}
          edit={(description) => edit({ description })}
          disabled={work.busy()}
          divider
        />
        <SettingField
          label={tr('Instructions')}
          value={draft()!.instruction}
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
          value={roleBackendKey(draft()!.backend)}
          options={[
            { id: '', label: tr('Follow default') },
            ...(!currentChoice() && draft()!.backend
              ? [
                  {
                    id: roleBackendKey(draft()!.backend),
                    label: fallbackBackendLabel(),
                  },
                ]
              : []),
            ...choices().map((choice) => ({
              id: choiceBackendKey(choice),
              label: choice.label,
            })),
          ]}
          disabled={work.busy()}
          divider={Boolean(currentChoice()?.thinkingLevels.length)}
          change={(id) => {
            if (!id) {
              edit({ backend: null });
              return;
            }
            if (id === roleBackendKey(draft()!.backend)) return;
            const matched = choices().find((choice) => choiceBackendKey(choice) === id);
            if (matched) edit({ backend: roleBackendFromChoice(matched) });
          }}
        />
        <If when={Boolean(currentChoice()?.thinkingLevels.length)}>
          <SettingChoice
            title={tr('Reasoning effort')}
            value={roleBackendThinking(draft()!.backend) ?? ''}
            options={[
              { id: '', label: tr('Default') },
              ...currentChoice()!.thinkingLevels.map((id) => ({
                id,
                label: thinkingLevelLabel(id),
              })),
            ]}
            disabled={work.busy()}
            change={(level) => {
              const currentBackend = draft()!.backend;
              if (!currentBackend) return;
              edit({
                backend: withRoleBackendThinking(
                  currentBackend,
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
        <SettingField
          label={tr('Skills')}
          value={draft()!.skillsText}
          edit={(skillsText) => edit({ skillsText })}
          disabled={work.busy()}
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
    </SettingsForm>
  );
}
