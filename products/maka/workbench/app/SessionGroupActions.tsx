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

import { cleanup, signal, Text, View } from 'nsh';
import { MenuItem, MenuSeparator } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import {
  assertUniqueGroupName,
  assignSessionToGroup,
  createSessionGroup,
  deleteSessionGroup,
  renameSessionGroup,
  type SessionGroup,
} from './sessionGroups';
import { SettingsButton } from './SettingsPage';
import { modalInputStyle } from './SettingsField';
import { errorText, renderText, type UiText } from './text';
import {
  Button,
  FONT_WEIGHTS,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export function SessionGroupMenuItems(props: {
  name: string;
  canMarkRead?: boolean;
  markReadDisabled?: boolean;
  onMarkRead?(): void;
  renameDisabled?: boolean;
  deleteDisabled?: boolean;
  onRename(): void;
  onDelete(): void;
}) {
  const theme = () => useResolvedTheme();
  const hoverStyle = () => ({ backgroundColor: theme().surfaces.floating.states.hover });
  const floatingTone = (role: 'danger' | 'secondary' | 'text') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const raw = role === 'danger' ? t.colors.danger : t.surfaces.floating.foregrounds[role];
    return resolveReadableToneAcross(
      raw,
      [bg, resolveOpaqueLayer(t.surfaces.floating.states.hover, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const Item = (item: {
    label: string;
    text: string;
    icon: Parameters<typeof Icon>[0]['name'];
    disabled?: boolean;
    danger?: boolean;
    onSelect(): void;
  }) => (
    <MenuItem
      accessibilityLabel={item.label}
      disabled={item.disabled}
      onSelect={item.onSelect}
      style={{ ...resolveMenuRowStyle(theme()), minWidth: 200 }}
      hoverStyle={hoverStyle()}
      focusStyle={hoverStyle()}
      disabledStyle={resolveDisabledStyle(theme())}
    >
      <Icon
        name={item.icon}
        color={item.danger ? floatingTone('danger') : floatingTone('secondary')}
      />
      <Text
        accessibilityElementsHidden
        style={{
          ...resolveSecondaryTextStyle(theme()),
          color: item.danger ? floatingTone('danger') : floatingTone('text'),
        }}
      >
        {item.text}
      </Text>
    </MenuItem>
  );
  return (
    <>
      <If when={Boolean(props.canMarkRead && props.onMarkRead)}>
        <Item
          label={tr('Mark all conversations in {name} as read', { name: props.name })}
          text={tr('Mark all as read')}
          icon="doneAll"
          disabled={props.markReadDisabled}
          onSelect={() => props.onMarkRead?.()}
        />
      </If>
      <Item
        label={tr('Rename group {name}', { name: props.name })}
        text={tr('Rename…')}
        icon="edit"
        disabled={props.renameDisabled}
        onSelect={props.onRename}
      />
      <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
      <Item
        label={tr('Delete group {name}', { name: props.name })}
        text={tr('Delete group')}
        icon="trash"
        danger
        disabled={props.deleteDisabled}
        onSelect={props.onDelete}
      />
    </>
  );
}

export function SessionGroupCreateDialog(props: {
  existingGroups?(): readonly Pick<SessionGroup, 'id' | 'name'>[];
  onCreate?(name: string): Promise<SessionGroup>;
  blocked?(): boolean;
  close(): void;
  created?(group: SessionGroup): Promise<void> | void;
}) {
  const theme = () => useResolvedTheme();
  const host = useHost();
  const name = signal('');
  const saving = signal(false);
  const error = signal<UiText>('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const cancel = () => {
    if (!saving()) props.close();
  };

  const submit = async () => {
    if (!alive || saving() || props.blocked?.()) return;
    const trimmed = name().trim();
    if (!trimmed) {
      error.set('Enter a group name.');
      return;
    }
    saving.set(true);
    error.set('');
    try {
      if (props.existingGroups) assertUniqueGroupName(props.existingGroups(), trimmed);
      const group = props.onCreate
        ? await props.onCreate(trimmed)
        : await createSessionGroup(host, trimmed);
      await props.created?.(group);
      if (alive) props.close();
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not create the group.'));
    } finally {
      if (alive) saving.set(false);
    }
  };

  return (
    <ModalDialog size="form" accessibilityLabel={tr('New group')} onCancel={cancel}>
      <DialogHeader title={tr('New group')} />
      <Input
        ref={(node) => {
          node.focus();
        }}
        autoFocus
        accessibilityLabel={tr('Group name')}
        value={name()}
        readonly={saving()}
        onChange={({ value }) => {
          name.set(value);
          error.set('');
        }}
        onSubmit={() => void submit()}
        placeholder={tr('Group name')}
        style={modalInputStyle(saving())}
        focusStyle={{ borderColor: theme().colors.accent }}
      />
      <If when={renderText(error())}>
        <Text
          style={[
            {
              color: resolveReadableToneForeground(
                theme().colors.danger,
                theme().surfaces.sheet.background,
                theme(),
              ),
            },
            { userSelect: 'text' },
          ]}
        >
          {renderText(error())}
        </Text>
      </If>
      <DialogFooter>
        <SettingsButton label={tr('Cancel')} tone="quiet" disabled={saving()} onPress={cancel} />
        <SettingsButton
          label={saving() ? tr('Creating…') : tr('Create')}
          tone="primary"
          disabled={saving() || Boolean(props.blocked?.()) || !name().trim()}
          onPress={() => void submit()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}

export function SessionGroupRenameDialog(props: {
  group: Pick<SessionGroup, 'id' | 'name'>;
  existingGroups?(): readonly Pick<SessionGroup, 'id' | 'name'>[];
  onRename?(name: string): Promise<void>;
  blocked?(): boolean;
  close(): void;
  renamed?(group: SessionGroup): Promise<void> | void;
}) {
  const theme = () => useResolvedTheme();
  const host = useHost();
  const name = signal(props.group.name);
  const saving = signal(false);
  const error = signal<UiText>('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const cancel = () => {
    if (!saving()) props.close();
  };

  const submit = async () => {
    if (!alive || saving() || props.blocked?.()) return;
    const trimmed = name().trim();
    if (!trimmed) {
      error.set('Enter a group name.');
      return;
    }
    if (trimmed === props.group.name) {
      props.close();
      return;
    }
    saving.set(true);
    error.set('');
    try {
      if (props.onRename) {
        await props.onRename(trimmed);
      } else {
        if (props.existingGroups) {
          assertUniqueGroupName(props.existingGroups(), trimmed, props.group.id);
        }
        const updated = await renameSessionGroup(host, props.group.id, trimmed);
        await props.renamed?.(updated);
      }
      if (alive) props.close();
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not rename the group.'));
    } finally {
      if (alive) saving.set(false);
    }
  };

  return (
    <ModalDialog size="form" accessibilityLabel={tr('Rename group')} onCancel={cancel}>
      <DialogHeader title={tr('Rename group')} />
      <Input
        ref={(node) => {
          node.focus();
          node.setSelection(0, name().length);
        }}
        autoFocus
        accessibilityLabel={tr('Group name')}
        value={name()}
        readonly={saving()}
        onChange={({ value }) => {
          name.set(value);
          error.set('');
        }}
        onSubmit={() => void submit()}
        placeholder={tr('Group name')}
        style={modalInputStyle(saving())}
        focusStyle={{ borderColor: theme().colors.accent }}
      />
      <If when={renderText(error())}>
        <Text
          style={[
            {
              color: resolveReadableToneForeground(
                theme().colors.danger,
                theme().surfaces.sheet.background,
                theme(),
              ),
            },
            { userSelect: 'text' },
          ]}
        >
          {renderText(error())}
        </Text>
      </If>
      <DialogFooter>
        <SettingsButton label={tr('Cancel')} tone="quiet" disabled={saving()} onPress={cancel} />
        <SettingsButton
          label={saving() ? tr('Saving…') : tr('Save')}
          tone="primary"
          disabled={saving() || Boolean(props.blocked?.()) || !name().trim()}
          onPress={() => void submit()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}

export function SessionGroupDeleteDialog(props: {
  group: Pick<SessionGroup, 'id' | 'name'>;
  onDelete?(): Promise<void>;
  blocked?(): boolean;
  close(): void;
  deleted?(): Promise<void> | void;
}) {
  const theme = () => useResolvedTheme();
  const host = useHost();
  const deleting = signal(false);
  const error = signal<UiText>('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const cancel = () => {
    if (!deleting()) props.close();
  };

  const confirm = async () => {
    if (!alive || deleting() || props.blocked?.()) return;
    deleting.set(true);
    error.set('');
    try {
      if (props.onDelete) await props.onDelete();
      else await deleteSessionGroup(host, props.group.id);
      await props.deleted?.();
      if (alive) props.close();
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not delete the group.'));
    } finally {
      if (alive) deleting.set(false);
    }
  };

  return (
    <ModalDialog
      size="alert"
      accessibilityLabel={tr('Delete group {name}', { name: props.group.name })}
      onCancel={cancel}
    >
      <DialogHeader
        title={tr('Delete group {name}', { name: props.group.name })}
        detail={tr('Conversations in this group will move to Ungrouped.')}
      />
      <If when={renderText(error())}>
        <Text
          style={[
            {
              color: resolveReadableToneForeground(
                theme().colors.danger,
                theme().surfaces.sheet.background,
                theme(),
              ),
            },
            { userSelect: 'text' },
          ]}
        >
          {renderText(error())}
        </Text>
      </If>
      <DialogFooter>
        <SettingsButton label={tr('Cancel')} tone="quiet" disabled={deleting()} onPress={cancel} />
        <SettingsButton
          label={deleting() ? tr('Deleting…') : tr('Delete group')}
          tone="danger"
          disabled={deleting() || Boolean(props.blocked?.())}
          onPress={() => void confirm()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}

export function SessionMoveToGroupDialog(props: {
  sessionId: string;
  currentGroupId: string | null;
  groups(): readonly Pick<SessionGroup, 'id' | 'name'>[];
  existingTargetHostGroups?(): readonly Pick<SessionGroup, 'id' | 'name'>[];
  onAssign?(groupId: string | null): Promise<void>;
  onCreateAndAssign?(name: string): Promise<void>;
  groupsError?(): string;
  blocked?(): boolean;
  close(): void;
}) {
  const theme = () => useResolvedTheme();
  const host = useHost();
  const saving = signal(false);
  const newName = signal('');
  const error = signal<UiText>('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const cancel = () => {
    if (!saving()) props.close();
  };

  const assign = async (groupId: string | null) => {
    if (!alive || saving() || props.blocked?.()) return;
    if (groupId === props.currentGroupId) {
      props.close();
      return;
    }
    saving.set(true);
    error.set('');
    try {
      if (props.onAssign) await props.onAssign(groupId);
      else await assignSessionToGroup(host, props.sessionId, groupId);
      if (alive) props.close();
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not update the conversation group.'));
    } finally {
      if (alive) saving.set(false);
    }
  };

  const createAndAssign = async () => {
    if (!alive || saving() || props.blocked?.()) return;
    const trimmed = newName().trim();
    if (!trimmed) return;
    saving.set(true);
    error.set('');
    try {
      if (props.existingTargetHostGroups) {
        assertUniqueGroupName(props.existingTargetHostGroups(), trimmed);
      }
      if (props.onCreateAndAssign) {
        await props.onCreateAndAssign(trimmed);
      } else {
        const group = await createSessionGroup(host, trimmed);
        await assignSessionToGroup(host, props.sessionId, group.id);
      }
      if (alive) props.close();
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not update the conversation group.'));
    } finally {
      if (alive) saving.set(false);
    }
  };

  return (
    <ModalDialog
      size="form"
      dismissOnBackdrop={!newName()}
      accessibilityLabel={tr('Move to group')}
      onCancel={cancel}
    >
      <DialogHeader
        title={tr('Move to group')}
        trailing={<DialogClose disabled={saving()} onPress={cancel} />}
      />
      <View style={{ gap: 2 }}>
        <Each of={props.groups()} key={(group) => group.id}>
          {(group) => {
            const current = () => props.currentGroupId === group().id;
            const iconTone = () => {
              const t = theme();
              const bg = t.surfaces.sheet.background;
              const raw = current() ? t.colors.accentText : t.colors.secondary;
              return resolveReadableToneAcross(
                raw,
                [
                  bg,
                  resolveOpaqueLayer(t.states.hover, bg),
                  resolveOpaqueLayer(t.states.press, bg),
                  resolveOpaqueLayer(t.states.selected, bg),
                ],
                { dark: t.dark, highContrast: t.highContrast },
              );
            };
            return (
              <Button
                emphasis="subtle"
                accessibilityLabel={group().name}
                disabled={saving() || Boolean(props.blocked?.())}
                onPress={() => void assign(group().id)}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 8,
                  minHeight: 34,
                  paddingHorizontal: 10,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  backgroundColor: current() ? theme().states.selected : 'transparent',
                }}
                focusStyle={resolveFocusRingStyle(theme())}
                disabledStyle={resolveDisabledStyle(theme())}
              >
                <Icon name="folder" size={15} color={iconTone()} />
                <Text
                  style={[
                    {
                      ...resolveSecondaryTextStyle(theme()),
                      color: theme().colors.text,
                      fontWeight: current() ? FONT_WEIGHTS.medium : undefined,
                      flex: 1,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {group().name}
                </Text>
                <If when={current()}>
                  <Icon name="check" size={15} color={iconTone()} />
                </If>
              </Button>
            );
          }}
        </Each>
        <If when={props.currentGroupId !== null}>
          <Button
            emphasis="subtle"
            accessibilityLabel={tr('Remove from group')}
            disabled={saving() || Boolean(props.blocked?.())}
            onPress={() => void assign(null)}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'flex-start',
              gap: 8,
              minHeight: 34,
              paddingHorizontal: 10,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
            }}
            focusStyle={resolveFocusRingStyle(theme())}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Icon
              name="close"
              size={15}
              color={resolveReadableToneAcross(
                theme().colors.muted,
                [
                  theme().surfaces.sheet.background,
                  resolveOpaqueLayer(theme().states.hover, theme().surfaces.sheet.background),
                  resolveOpaqueLayer(theme().states.press, theme().surfaces.sheet.background),
                ],
                { dark: theme().dark, highContrast: theme().highContrast },
              )}
            />
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: resolveReadableToneAcross(
                  theme().colors.secondary,
                  [
                    theme().surfaces.sheet.background,
                    resolveOpaqueLayer(theme().states.hover, theme().surfaces.sheet.background),
                    resolveOpaqueLayer(theme().states.press, theme().surfaces.sheet.background),
                  ],
                  { dark: theme().dark, highContrast: theme().highContrast },
                ),
              }}
            >
              {tr('Remove from group')}
            </Text>
          </Button>
        </If>
      </View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Input
          autoFocus={props.groups().length === 0}
          accessibilityLabel={tr('New group')}
          value={newName()}
          readonly={saving()}
          onChange={({ value }) => {
            newName.set(value);
            error.set('');
          }}
          onSubmit={() => {
            if (newName().trim()) void createAndAssign();
          }}
          placeholder={tr('New group')}
          style={{
            flex: 1,
            ...modalInputStyle(saving()),
          }}
          focusStyle={{ borderColor: theme().colors.accent }}
        />
        <SettingsButton
          label={tr('Create')}
          disabled={saving() || Boolean(props.blocked?.()) || !newName().trim()}
          onPress={() => void createAndAssign()}
        />
      </View>
      <If when={renderText(error()) || (props.groupsError?.() ?? '')}>
        <Text
          style={[
            {
              color: resolveReadableToneForeground(
                theme().colors.danger,
                theme().surfaces.sheet.background,
                theme(),
              ),
            },
            { userSelect: 'text' },
          ]}
        >
          {renderText(error()) || (props.groupsError?.() ?? '')}
        </Text>
      </If>
    </ModalDialog>
  );
}
