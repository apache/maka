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
import { platform, Scroll, signal, Text, View, windowSize } from 'nsh';
import { Popover } from 'nsh/base';
import type { SkillLibraryEntry } from '../../../../packages/plugin-sdk/src/index.js';
import { Icon } from './Icon';
import { ChoiceIndicator } from './ChoiceIndicator';
import { ConfigurationScope } from './ConfigurationScope';
import {
  Button,
  dropdownMotionConfig,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  PILL,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

const roleCaptionStyle = () => {
  const theme = useResolvedTheme();
  return { fontSize: theme.typography.fontSizes.secondary, lineHeight: theme.terminal ? 16 : 20 };
};
const roleDetailStyle = () => {
  const theme = useResolvedTheme();
  return { fontSize: theme.typography.fontSizes.small, lineHeight: theme.terminal ? 16 : 18 };
};
const roleFocusStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { backgroundColor: theme.colors.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: -2,
      };
};
const roleDisabledStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal ? { backgroundColor: theme.colors.background } : { opacity: 0.5 };
};
const roleFloatingStyle = () => {
  const theme = useResolvedTheme();
  return {
    padding: 4,
    minHeight: 0,
    maxWidth:
      platform.idiom === 'desktop' && platform.os !== 'web'
        ? ('100%' as const)
        : Math.max(0, windowSize().width - 16),
    backgroundColor: theme.surfaces.floating.background,
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
    borderRadius: lookRadius(theme.look, 12),
    ...(theme.terminal || !theme.surfaces.floating.boxShadow
      ? {}
      : { boxShadow: theme.surfaces.floating.boxShadow }),
  };
};
const roleMenuRowStyle = () => {
  const theme = useResolvedTheme();
  return {
    minHeight: 32,
    paddingHorizontal: 8,
    paddingVertical: theme.terminal ? 8 : 6,
    borderRadius: lookRadius(theme.look, 8),
    flexDirection: 'row' as const,
    alignItems: 'center' as const,
    justifyContent: 'flex-start' as const,
    gap: 8,
  };
};
import { partitionRolesByScope, type RoleScopePartition } from './roleSettingsCore';
import {
  effectiveHostRootId,
  isValidRoleSlug,
  slugFromRoleName,
  type RoleSettingsOwner,
  type RoleSkillStatus,
  type RoleSummary,
} from './roleSettingsState';
import { LoadingIndicator, SettingsSkeleton } from './Loading';
import { tr } from './locale';
import { effortLabel } from './modelSelection';
import {
  settingsControlActiveStyle,
  settingsControlHoverStyle,
  settingsControlSurfaceStyle,
  settingsHeaderInset,
  settingsInset,
  settingsSectionCardStyle,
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
  SettingsSelect,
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
      row.backendDisplay.hostName,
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
  const terminal = platform.idiom === 'terminal';
  const draft = () => owner.editor()!.values;
  const disabled = () => owner.busy() || owner.loading();
  const choice = owner.selectedModel;
  const partitioned = () => partitionRolesByScope(owner.rows() ?? []);
  const projectDisabledOpen = signal(false);
  const userDisabledOpen = signal(false);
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

  const renderScopeSections = (
    scopeTitle: string,
    anchorPrefix: string,
    part: () => RoleScopePartition<RoleSummary>,
    disabledOpen: typeof projectDisabledOpen,
  ) => {
    const enabledTitle = () => `${scopeTitle} · ${tr('Enabled')}`;
    const disabledTitle = () => `${scopeTitle} · ${tr('Disabled')}`;
    return (
      <>
        <If when={part().enabled.length > 0}>
          <SettingsSection title={enabledTitle()} titleTag={String(part().enabled.length)}>
            {renderRoleList(part().enabled)}
          </SettingsSection>
        </If>
        <If when={part().disabled.length > 0}>
          <SettingsAnchor
            id={`roles-${anchorPrefix}-disabled`}
            includes={part().disabled.map((row) => `role/${row.location}/${row.slug}`)}
            onReveal={() => disabledOpen.set(true)}
          >
            <View style={{ gap: terminal ? 0 : 6 }}>
              <Button
                emphasis="quiet"
                surface="panel"
                accessibilityLabel={`${disabledTitle()} (${part().disabled.length})`}
                accessibilityState={{ expanded: disabledOpen() }}
                onPress={() => disabledOpen.set(!disabledOpen())}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 6,
                  minHeight: terminal ? 16 : 26,
                  paddingHorizontal: settingsHeaderInset,
                  paddingVertical: terminal ? 0 : 2,
                  borderRadius: lookRadius(useResolvedTheme().look, 6),
                }}
                focusVisibleStyle={roleFocusStyle()}
              >
                <Icon
                  name={disabledOpen() ? 'down' : 'right'}
                  size={12}
                  color={useResolvedTheme().surfaces.panel.foregrounds.muted}
                />
                <Text
                  style={{
                    fontSize: FONT_SIZES.small,
                    lineHeight: terminal ? 16 : 20,
                    fontWeight: FONT_WEIGHTS.medium,
                    color: useResolvedTheme().surfaces.panel.foregrounds.muted,
                  }}
                >
                  {disabledTitle()}
                </Text>
                <View
                  style={{
                    backgroundColor: useResolvedTheme().colors.raised,
                    borderRadius: lookRadius(useResolvedTheme().look, 4),
                    paddingHorizontal: 6,
                    flexShrink: 1,
                  }}
                >
                  <Text
                    style={[
                      {
                        ...roleCaptionStyle(),
                        color: useResolvedTheme().surfaces.inline.foregrounds.secondary,
                      },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {String(part().disabled.length)}
                  </Text>
                </View>
              </Button>
              <If when={disabledOpen()}>
                <View
                  style={{
                    ...settingsSectionCardStyle(),
                    overflow: 'hidden',
                  }}
                >
                  <View>{renderRoleList(part().disabled)}</View>
                </View>
              </If>
            </View>
          </SettingsAnchor>
        </If>
      </>
    );
  };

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
              {renderScopeSections(
                tr('Project roles'),
                'project',
                () => partitioned().project,
                projectDisabledOpen,
              )}
              {renderScopeSections(
                tr('Personal roles'),
                'user',
                () => partitioned().user,
                userDisabledOpen,
              )}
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
              <If
                when={thinkingOptions().length > 3}
                else={
                  <SettingsSegmented
                    label={tr('Reasoning effort')}
                    value={currentThinkingLevel(owner)}
                    choices={[
                      { value: '', title: tr('Default') },
                      ...thinkingOptions().map((level) => ({
                        value: level,
                        title: effortLabel(level),
                      })),
                    ]}
                    disabled={disabled()}
                    change={(level) => owner.effort(level)}
                  />
                }
              >
                <SettingsSelect
                  label={tr('Reasoning effort')}
                  value={currentThinkingLevel(owner)}
                  choices={[
                    { value: '', title: tr('Default') },
                    ...thinkingOptions().map((level) => ({
                      value: level,
                      title: effortLabel(level),
                    })),
                  ]}
                  disabled={disabled()}
                  change={(level) => owner.effort(level)}
                />
              </If>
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
            <RoleSkillsSelect owner={owner} disabled={disabled()} />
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
    const chosen = selected();
    if (chosen) {
      return [chosen.label, chosen.hostName, chosen.sourceName].filter(Boolean).join(' · ');
    }
    const original = owner.editor()?.original?.summary;
    const display =
      original?.backendDisplay &&
      JSON.stringify(original.backend ?? null) === JSON.stringify(backend)
        ? original.backendDisplay
        : null;
    if (display) {
      return [display.label, display.hostName, display.sourceName].filter(Boolean).join(' · ');
    }
    return backend.kind === 'model'
      ? `${backend.modelId} · ${backend.connection}`
      : (backend.selection.settings.model ??
          backend.selection.settings.runtime ??
          backend.selection.executor);
  };

  const isChoiceSelected = (choice: {
    hostRootId?: string | null;
    selection: {
      kind: string;
      hostRootId?: string | null;
      connectionId?: string;
      modelId?: string;
      selection?: {
        hostRootId?: string | null;
        executor: string;
        settings?: { runtime?: string | null; model?: string | null };
      };
    };
  }) => {
    const backend = owner.editor()?.values.backend;
    if (!backend) return false;
    const sel = choice.selection;
    if (backend.kind === 'model' && sel.kind === 'model') {
      const expectedHost = effectiveHostRootId(backend.hostRootId, owner.localRootId);
      const choiceHost = effectiveHostRootId(
        sel.hostRootId ?? choice.hostRootId,
        owner.localRootId,
      );
      if (choiceHost !== expectedHost) return false;
      const originalBackend = owner.editor()?.original?.summary.backend;
      const resolvedConn = owner.editor()?.original?.summary.backendDisplay?.backend;
      const expectedConn =
        originalBackend?.kind === 'model' &&
        effectiveHostRootId(originalBackend.hostRootId, owner.localRootId) === expectedHost &&
        originalBackend.connection === backend.connection &&
        resolvedConn?.kind === 'model' &&
        effectiveHostRootId(resolvedConn.hostRootId, owner.localRootId) === expectedHost
          ? resolvedConn.connectionId
          : backend.connection;
      return sel.connectionId === expectedConn && sel.modelId === backend.modelId;
    }
    if (backend.kind === 'executor' && sel.kind === 'executor' && sel.selection) {
      return (
        effectiveHostRootId(sel.selection.hostRootId ?? choice.hostRootId, owner.localRootId) ===
          effectiveHostRootId(backend.selection.hostRootId, owner.localRootId) &&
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
        if (props.disabled) return;
        open.set(next);
        if (next) owner.reloadModels();
      }}
      placement="bottom"
      align="start"
      offset={4}
      margin={8}
      {...dropdownMotionConfig(useResolvedTheme(), 'bottom', 'start')}
      popupStyle={{
        ...roleFloatingStyle(),
        width: Math.min(420, Math.max(0, windowSize().width - 16)),
        maxHeight: Math.min(420, Math.max(0, windowSize().height - 16)),
      }}
      trigger={
        <Button
          emphasis="quiet"
          surface="group"
          fullWidth
          accessibilityLabel={tr('Choose model')}
          disabled={props.disabled}
          style={{
            minHeight: useUiShared().isTouchIdiom() ? 36 : 32,
            paddingHorizontal: 10,
            paddingVertical: useResolvedTheme().terminal ? 8 : 6,
            borderRadius: useResolvedTheme().terminal
              ? lookRadius(useResolvedTheme().look, 8)
              : lookRadius(useResolvedTheme().look, PILL),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'center',
            gap: 8,
          }}
          focusStyle={roleFocusStyle()}
          disabledStyle={roleDisabledStyle()}
        >
          <Text
            style={[
              {
                ...roleCaptionStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.text,
                flex: 1,
                minWidth: 0,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {caption()}
          </Text>
          <Icon name="down" color={useResolvedTheme().surfaces.group.foregrounds.muted} />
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
                description={
                  row().hostName ? `${row().hostName} · ${row().sourceName}` : row().sourceName
                }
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

function skillStatusLabel(status: RoleSkillStatus | null): string | null {
  switch (status) {
    case 'disabled':
      return tr('Disabled');
    case 'invalid':
      return tr('Invalid skill');
    case 'missing':
      return tr('Unavailable');
    default:
      return null;
  }
}

function RoleSkillsSelect(props: { owner: RoleSettingsOwner; disabled: boolean }) {
  const owner = props.owner;
  const open = signal(false);
  const terminal = platform.idiom === 'terminal';
  const selectedSkills = () => owner.editor()?.values.skills ?? [];

  const triggerCaption = () => {
    const count = selectedSkills().length;
    return count > 0 ? tr('{count} selected', { count: String(count) }) : tr('Choose skills');
  };

  return (
    <View>
      <SettingsRow
        label={tr('Associated skills')}
        trailing={
          <Popover
            open={open() && !props.disabled}
            onOpenChange={({ open: next }) => {
              if (props.disabled) return;
              open.set(next);
              if (next) owner.ensureSkillsLoaded();
              else owner.skillQuery.set('');
            }}
            placement="bottom"
            align="end"
            offset={4}
            margin={8}
            {...dropdownMotionConfig(useResolvedTheme(), 'bottom', 'end')}
            popupStyle={{
              ...roleFloatingStyle(),
              width: Math.min(420, Math.max(0, windowSize().width - 16)),
              maxHeight: Math.min(420, Math.max(0, windowSize().height - 16)),
            }}
            trigger={
              <Button
                emphasis="default"
                surface="group"
                accessibilityLabel={tr('Choose skills')}
                disabled={props.disabled}
                style={{
                  ...settingsControlSurfaceStyle(),
                  minHeight: terminal ? 16 : 28,
                  ...(terminal ? {} : { height: 28 }),
                  paddingLeft: terminal ? 0 : 10,
                  paddingRight: terminal ? 0 : 8,
                  paddingVertical: 0,
                  borderRadius: terminal
                    ? lookRadius(useResolvedTheme().look, 8)
                    : lookRadius(useResolvedTheme().look, PILL),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                }}
                hoverStyle={settingsControlHoverStyle()}
                activeStyle={settingsControlActiveStyle()}
                focusStyle={roleFocusStyle()}
                disabledStyle={roleDisabledStyle()}
              >
                <Text
                  style={[
                    {
                      ...roleCaptionStyle(),
                      color: useResolvedTheme().surfaces.inline.foregrounds.text,
                    },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {triggerCaption()}
                </Text>
                <Icon
                  name="down"
                  color={useResolvedTheme().surfaces.inline.foregrounds.muted}
                  size={14}
                />
              </Button>
            }
          >
            <SettingsSearch
              label={tr('Search skills')}
              value={owner.skillQuery()}
              change={(value) => owner.skillQuery.set(value)}
              onSubmit={owner.submitSkillQuery}
            />
            <Scroll style={{ minHeight: 0, flexShrink: 1, marginTop: terminal ? 0 : 4 }}>
              <View style={{ gap: terminal ? 0 : 2 }}>
                <If when={owner.skillsError()}>
                  <SettingsRow label={owner.skillsError()} tone="muted" />
                </If>
                <If when={owner.skillsLoading() && !owner.skillsLoaded()}>
                  <LoadingIndicator />
                </If>
                <Each of={owner.availableSkills()} key={(entry) => entry.reference}>
                  {(entry) => {
                    const selected = () => owner.isSkillSelected(entry());
                    return (
                      <Button
                        emphasis="quiet"
                        surface="panel"
                        fullWidth
                        accessibilityLabel={entry().name}
                        selected={selected()}
                        style={{
                          ...roleMenuRowStyle(),
                          alignItems: 'flex-start',
                          backgroundColor: selected()
                            ? useResolvedTheme().states.selected
                            : undefined,
                        }}
                        focusStyle={roleFocusStyle()}
                        onPress={() => owner.toggleSkill(entry())}
                      >
                        <View style={{ paddingTop: terminal ? 0 : 2 }}>
                          <ChoiceIndicator kind="checkbox" checked={selected()} />
                        </View>
                        <View style={{ flex: 1, minWidth: 0, gap: terminal ? 0 : 2 }}>
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                            <Text
                              style={[
                                {
                                  ...roleCaptionStyle(),
                                  color: entry().preference.enabled
                                    ? useResolvedTheme().surfaces.floating.foregrounds.text
                                    : useResolvedTheme().surfaces.floating.foregrounds.muted,
                                  flex: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {entry().name}
                            </Text>
                            <Text
                              style={{
                                ...roleDetailStyle(),
                                color: useResolvedTheme().surfaces.floating.foregrounds.muted,
                                flexShrink: 0,
                              }}
                            >
                              {skillRowMeta(entry())}
                            </Text>
                          </View>
                          <If when={entry().description}>
                            <Text
                              style={[
                                {
                                  ...roleDetailStyle(),
                                  color: useResolvedTheme().surfaces.floating.foregrounds.muted,
                                },
                                { numberOfLines: 2, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {entry().description}
                            </Text>
                          </If>
                        </View>
                      </Button>
                    );
                  }}
                </Each>
                <If when={owner.canAddCustomSkill()}>
                  <SettingsRow
                    leading={
                      <Icon
                        name="plus"
                        color={useResolvedTheme().surfaces.floating.foregrounds.accentText}
                        size={14}
                      />
                    }
                    label={tr('Add "{name}"', { name: owner.canAddCustomSkill()! })}
                    onPress={() => owner.addCustomSkill(owner.canAddCustomSkill()!)}
                  />
                </If>
                <If
                  when={
                    !owner.skillsLoading() &&
                    !owner.skillsError() &&
                    owner.availableSkills().length === 0 &&
                    !owner.canAddCustomSkill()
                  }
                >
                  <SettingsRow
                    label={
                      owner.skillQuery().trim()
                        ? tr('No skills match this search.')
                        : tr('No skills found.')
                    }
                    tone="muted"
                  />
                </If>
              </View>
            </Scroll>
          </Popover>
        }
      />
      <If when={selectedSkills().length > 0}>
        <View
          style={{
            paddingHorizontal: settingsInset,
            paddingBottom: terminal ? 0 : 10,
            flexDirection: 'row',
            flexWrap: 'wrap',
            gap: 6,
          }}
        >
          <Each of={selectedSkills()} key={(name) => name}>
            {(name) => {
              const status = () => owner.skillStatus(name());
              const statusText = () => skillStatusLabel(status());
              const warns = () => status() === 'missing' || status() === 'invalid';
              return (
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                    paddingLeft: terminal ? 4 : 8,
                    paddingRight: terminal ? 2 : 4,
                    minHeight: terminal ? 16 : 24,
                    borderRadius: terminal
                      ? lookRadius(useResolvedTheme().look, 6)
                      : lookRadius(useResolvedTheme().look, PILL),
                    backgroundColor: terminal
                      ? undefined
                      : useResolvedTheme().surfaces.inline.background,
                    borderWidth: terminal ? 0 : useResolvedTheme().geometry.lineWidth,
                    borderColor: warns()
                      ? useResolvedTheme().colors.warning
                      : useResolvedTheme().colors.lineSoft,
                  }}
                >
                  <Text
                    style={{
                      ...roleCaptionStyle(),
                      color:
                        status() === 'active' || status() === null
                          ? useResolvedTheme().surfaces.inline.foregrounds.text
                          : useResolvedTheme().surfaces.inline.foregrounds.muted,
                    }}
                  >
                    {name()}
                  </Text>
                  <If when={statusText()}>
                    <Text
                      style={{
                        ...roleCaptionStyle(),
                        color: warns()
                          ? resolveSurfaceStatusForeground(useResolvedTheme(), 'inline', 'warning')
                          : useResolvedTheme().surfaces.inline.foregrounds.muted,
                      }}
                    >
                      {'· ' + statusText()}
                    </Text>
                  </If>
                  <Button
                    emphasis="quiet"
                    surface="group"
                    pressScale="icon"
                    accessibilityLabel={tr('Remove skill {name}', { name: name() })}
                    disabled={props.disabled}
                    onPress={() => owner.removeSkill(name())}
                    style={{
                      width: terminal ? 16 : 18,
                      minHeight: terminal ? 16 : 18,
                      height: terminal ? 16 : 18,
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      borderRadius: lookRadius(useResolvedTheme().look, PILL),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                    focusStyle={roleFocusStyle()}
                    disabledStyle={roleDisabledStyle()}
                  >
                    <Icon
                      name="close"
                      color={useResolvedTheme().surfaces.inline.foregrounds.muted}
                      size={12}
                    />
                  </Button>
                </View>
              );
            }}
          </Each>
        </View>
      </If>
    </View>
  );
}
