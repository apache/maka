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

import { SettingsAnchor } from './SettingsAnchor';
import { ModelSourceIcon } from './BrandIcon';
import { Scroll, signal, Text, View, windowSize } from 'nsh';
import { Button, Popover } from 'nsh/base';
import { Icon } from './Icon';
import { ChoiceIndicator } from './ChoiceIndicator';
import { ConfigurationScope } from './ConfigurationScope';
import {
  C,
  captionTextStyle,
  controlStyle,
  controlDisabledStyle,
  floatingStyle,
  quietFocusStyle,
  stateLayer,
} from './ui';
import {
  isValidRoleSlug,
  slugFromRoleName,
  type RoleSettingsOwner,
  type RoleSummary,
} from './roleSettingsState';
import { LoadingIndicator, SettingsSkeleton } from './Loading';
import { tr } from './locale';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsRow,
  SettingsProblem,
  SettingsSection,
  SettingsSearch,
  SettingsSegmented,
  SettingsSwitch,
  SettingsTextArea,
} from './SettingsPage';

function permissionLabel(value: RoleSummary['permissions']): string | null {
  switch (value) {
    case 'read_only':
      return tr('Read-only');
    case 'workspace_write':
      return tr('Workspace write');
    default:
      return null;
  }
}

export function formatRoleMeta(row: RoleSummary): string {
  const parts: string[] = [];
  if (row.description) parts.push(row.description);
  if (row.backendDisplay) {
    const label = [
      row.backendDisplay.label,
      row.backendDisplay.sourceName,
      row.backendDisplay.thinkingLevel,
    ]
      .filter(Boolean)
      .join(' · ');
    parts.push(label);
  } else {
    parts.push(tr('Follow default'));
  }
  const perm = permissionLabel(row.permissions);
  if (perm) parts.push(perm);
  if (row.workspace === 'worktree') parts.push(tr('Worktree'));
  if ((row.skills?.length ?? 0) > 0) parts.push((row.skills ?? []).join(', '));
  if (row.overridden) parts.push(tr('Overridden by project role'));
  return parts.join(' · ');
}

function roleStatusWarning(row: RoleSummary): string | undefined {
  switch (row.availability.kind) {
    case 'backendUnavailable':
      return tr('Model or runtime unavailable');
    case 'thinkingLevelUnavailable':
      return tr('Reasoning effort unavailable');
    case 'invalidFile':
      return row.availability.message;
    default:
      return undefined;
  }
}

function currentThinkingLevel(owner: RoleSettingsOwner): string {
  const backend = owner.editor()?.values.backend;
  if (!backend) return '';
  return backend.kind === 'model'
    ? (backend.thinkingLevel ?? '')
    : (backend.selection.settings.thinkingLevel ?? '');
}

export function RoleSettings(props: { owner: RoleSettingsOwner }) {
  const owner = props.owner;
  const draft = () => owner.editor()!.values;
  const disabled = () => owner.busy() || owner.loading();
  const choice = owner.selectedModel;
  const projectRoles = () => (owner.rows() ?? []).filter((row) => row.scope === 'project');
  const userRoles = () => (owner.rows() ?? []).filter((row) => row.scope === 'user');
  const effectiveSlug = () => draft().slug.trim() || slugFromRoleName(draft().name);
  const canSave = () => !disabled() && !!draft().name.trim() && isValidRoleSlug(effectiveSlug());
  const thinkingOptions = () => choice()?.thinkingLevels ?? [];

  const renderRoleList = (list: RoleSummary[]) => (
    <Each of={list} key={(row) => `${row.location}:${row.slug}`}>
      {(row) => (
        <SettingsAnchor id={`role/${row().location}/${row().slug}`}>
          <SettingsRow
            label={row().name}
            description={formatRoleMeta(row())}
            status={roleStatusWarning(row())}
            opens
            disabled={disabled()}
            trailing={
              <If when={row().availability.kind !== 'invalidFile'}>
                <SettingsButton
                  label={row().enabled ? tr('Enabled') : tr('Disabled')}
                  tone="quiet"
                  selected={row().enabled}
                  disabled={disabled()}
                  onPress={() => void owner.toggleEnabled(row())}
                />
              </If>
            }
            onPress={() => void owner.open({ slug: row().slug, location: row().location })}
          />
        </SettingsAnchor>
      )}
    </Each>
  );

  return (
    <>
      <If
        when={owner.editor()}
        else={
          <SettingsBody>
            <If when={owner.workspace}>
              <SettingsSection>
                <ConfigurationScope owner={owner.workspace!} />
              </SettingsSection>
            </If>
            <If when={owner.loading() && owner.rows() === null}>
              <SettingsSkeleton padded={false} rows={3} />
            </If>
            <If when={!owner.loading() && owner.rows() === null}>
              <SettingsProblem retry={owner.refresh} />
            </If>
            <If when={owner.rows() !== null}>
              <If when={owner.rows()!.length === 0}>
                <SettingsSection title={tr('Roles')}>
                  <SettingsRow label={tr('No roles yet.')} tone="muted" />
                </SettingsSection>
              </If>
              <If when={projectRoles().length > 0}>
                <SettingsSection title={tr('Project roles')}>
                  {renderRoleList(projectRoles())}
                </SettingsSection>
              </If>
              <If when={userRoles().length > 0}>
                <SettingsSection title={tr('Personal roles')}>
                  {renderRoleList(userRoles())}
                </SettingsSection>
              </If>
            </If>
          </SettingsBody>
        }
      >
        <SettingsBody
          footer={
            <SettingsFormFooter
              saveLabel={tr('Save role')}
              canSave={canSave()}
              busy={owner.busy()}
              save={owner.save}
              cancel={owner.cancel}
            />
          }
        >
          <If when={owner.editor()?.conflictDigest}>
            <SettingsSection>
              <SettingsRow
                label={tr('This role changed on disk.')}
                trailing={
                  <SettingsButton
                    label={tr('Reload latest')}
                    disabled={disabled()}
                    onPress={() => void owner.reloadCurrent()}
                  />
                }
              />
            </SettingsSection>
          </If>

          <SettingsSection title={tr('Identity')}>
            <SettingsInput
              label={tr('Role name')}
              placeholder={tr('e.g. Code Reviewer')}
              value={draft().name}
              change={(value) => owner.change('name', value)}
              disabled={disabled()}
              autoFocus
              stacked
            />
            <SettingsInput
              label={tr('Slug')}
              placeholder={tr('e.g. code-reviewer')}
              value={draft().slug}
              change={(value) => owner.change('slug', value)}
              disabled={disabled()}
              stacked
            />
            <If when={!owner.editor()?.original && owner.writableLocations().length > 1}>
              <SettingsSegmented
                label={tr('Location')}
                value={draft().location}
                choices={[
                  { value: 'project:maka', title: tr('Project (.maka/agents)') },
                  { value: 'user:maka', title: tr('Personal (~/.maka/agents)') },
                ]}
                disabled={disabled()}
                change={(value) => owner.change('location', value as RoleSummary['location'])}
              />
            </If>
            <SettingsSwitch
              label={tr('Enabled')}
              checked={draft().enabled}
              onPress={() => owner.change('enabled', !draft().enabled)}
              disabled={disabled()}
            />
          </SettingsSection>

          <SettingsSection title={tr('Description')}>
            <SettingsTextArea
              label={tr('Description')}
              placeholder={tr('Role description placeholder')}
              value={draft().description}
              change={(value) => owner.change('description', value)}
              disabled={disabled()}
              lines={2}
            />
          </SettingsSection>

          <SettingsSection title={tr('Role instruction')}>
            <SettingsTextArea
              label={tr('Role instruction')}
              placeholder={tr('Role instruction placeholder')}
              value={draft().instruction}
              change={(value) => owner.change('instruction', value)}
              disabled={disabled()}
              lines={10}
              monospace
            />
          </SettingsSection>

          <SettingsSection title={tr('Model & runtime')}>
            <RoleBackendSelect owner={owner} disabled={disabled()} />
            <If when={draft().backend && !choice()}>
              <SettingsRow
                label={tr('The selected model or runtime is unavailable. Choose another one.')}
                tone="muted"
              />
            </If>
            <If when={draft().backend && thinkingOptions().length > 0}>
              <SettingsSegmented
                label={tr('Reasoning effort')}
                value={currentThinkingLevel(owner)}
                choices={[
                  { value: '', title: tr('Default') },
                  ...thinkingOptions().map((level) => ({ value: level, title: level })),
                ]}
                disabled={disabled()}
                change={(level) => owner.effort(level)}
              />
            </If>
          </SettingsSection>

          <SettingsSection title={tr('Boundaries & skills')}>
            <SettingsSegmented
              label={tr('Permissions')}
              value={draft().permissions}
              choices={[
                { value: 'inherit', title: tr('Inherit') },
                { value: 'read_only', title: tr('Read-only') },
                { value: 'workspace_write', title: tr('Workspace write') },
              ]}
              disabled={disabled()}
              change={(value) => owner.change('permissions', value as RoleSummary['permissions'])}
            />
            <SettingsSegmented
              label={tr('Workspace')}
              value={draft().workspaceMode}
              choices={[
                { value: 'same', title: tr('Same directory') },
                { value: 'worktree', title: tr('Worktree') },
              ]}
              disabled={disabled()}
              change={(value) => owner.change('workspaceMode', value as RoleSummary['workspace'])}
            />
            <SettingsInput
              label={tr('Associated skills')}
              placeholder={tr('e.g. deep-code-review, simplify-audit')}
              value={draft().skillsText}
              change={(value) => owner.change('skillsText', value)}
              disabled={disabled()}
              stacked
            />
          </SettingsSection>

          <If when={owner.editor()?.original}>
            <SettingsButton
              label={tr('Delete role')}
              tone="danger"
              disabled={disabled()}
              onPress={() => owner.confirmDelete(owner.editor()!.original!)}
            />
          </If>
        </SettingsBody>
      </If>

      <If when={owner.deleting() && !owner.discarding.asking()}>
        <SettingsConfirm
          title={tr('Delete role {name}?', { name: owner.deleting()!.summary.name })}
          error={owner.error()}
          confirm={tr('Delete')}
          destructive
          disabled={disabled()}
          onConfirm={owner.remove}
          onCancel={owner.cancelDelete}
        />
      </If>
      <If when={owner.discarding.asking()}>
        <SettingsDiscard
          name={owner.editor()?.values.name}
          onDiscard={owner.discarding.discard}
          onKeep={owner.discarding.keep}
        />
      </If>
    </>
  );
}

function RoleBackendSelect(props: { owner: RoleSettingsOwner; disabled: boolean }) {
  const owner = props.owner;
  const open = signal(false);
  const selected = owner.selectedModel;

  const caption = () => {
    const backend = owner.editor()!.values.backend;
    if (!backend) return tr('Follow default');
    if (selected()) return `${selected()!.label} · ${selected()!.sourceName}`;
    const display = owner.editor()?.original?.summary.backendDisplay;
    if (display) return `${display.label} · ${display.sourceName}`;
    return backend.kind === 'model'
      ? `${backend.modelId} · ${backend.connection}`
      : (backend.selection.settings.model ??
          backend.selection.settings.runtime ??
          backend.selection.executor);
  };

  const isChoiceSelected = (choice: {
    selection: {
      kind: string;
      connectionId?: string;
      modelId?: string;
      selection?: {
        executor: string;
        settings?: { runtime?: string | null; model?: string | null };
      };
    };
  }) => {
    const backend = owner.editor()?.values.backend;
    if (!backend) return false;
    const sel = choice.selection;
    if (backend.kind === 'model' && sel.kind === 'model') {
      const resolvedConn = owner.editor()?.original?.summary.backendDisplay?.backend;
      const expectedConn =
        resolvedConn?.kind === 'model' ? resolvedConn.connectionId : backend.connection;
      return sel.connectionId === expectedConn && sel.modelId === backend.modelId;
    }
    if (backend.kind === 'executor' && sel.kind === 'executor' && sel.selection) {
      return (
        sel.selection.executor === backend.selection.executor &&
        (sel.selection.settings?.runtime ?? null) ===
          (backend.selection.settings.runtime ?? null) &&
        (sel.selection.settings?.model ?? null) === (backend.selection.settings.model ?? null)
      );
    }
    return false;
  };

  return (
    <Popover
      open={open() && !props.disabled}
      onOpenChange={({ open: next }) => {
        if (!props.disabled) open.set(next);
      }}
      placement="bottom"
      align="start"
      offset={4}
      margin={8}
      popupStyle={{
        ...floatingStyle(),
        width: Math.min(420, Math.max(0, windowSize().width - 16)),
        maxHeight: Math.min(420, Math.max(0, windowSize().height - 16)),
      }}
      trigger={
        <Button
          accessibilityLabel={tr('Choose model')}
          disabled={props.disabled}
          style={{ ...controlStyle(), flexDirection: 'row', alignItems: 'center', gap: 8 }}
          hoverStyle={{ backgroundColor: stateLayer('hover') }}
          focusStyle={quietFocusStyle()}
          disabledStyle={controlDisabledStyle}
        >
          <Text
            style={[
              { ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {caption()}
          </Text>
          <Icon name="down" color={C.muted} />
        </Button>
      }
    >
      <SettingsSearch
        label={tr('Search models and sources')}
        value={owner.query()}
        change={owner.searchModels}
      />
      <Scroll style={{ minHeight: 0, flexShrink: 1 }}>
        <View>
          <SettingsRow
            label={tr('Follow default')}
            description={tr('Inherit the current or parent session model')}
            selected={!owner.editor()?.values.backend}
            trailing={<ChoiceIndicator kind="radio" checked={!owner.editor()?.values.backend} />}
            onPress={() => {
              owner.clearBackend();
              open.set(false);
            }}
          />
          <Each of={owner.models()} key={(row) => JSON.stringify(row.selection)}>
            {(row) => (
              <SettingsRow
                label={row().label}
                description={row().sourceName}
                leading={<ModelSourceIcon choice={row()} />}
                selected={isChoiceSelected(row())}
                trailing={<ChoiceIndicator kind="radio" checked={isChoiceSelected(row())} />}
                onPress={() => {
                  owner.chooseModel(row());
                  open.set(false);
                }}
              />
            )}
          </Each>
          <If when={!owner.modelLoading() && owner.models().length === 0}>
            <SettingsRow label={tr('No models match this search.')} tone="muted" />
          </If>
          <If when={owner.modelLoading()}>
            <LoadingIndicator />
          </If>
          <If when={owner.hasMoreModels()}>
            <SettingsButton
              label={tr('Load more models')}
              onPress={owner.moreModels}
              disabled={owner.modelLoading()}
            />
          </If>
        </View>
      </Scroll>
    </Popover>
  );
}
