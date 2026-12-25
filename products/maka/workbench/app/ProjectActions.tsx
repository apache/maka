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

import { cleanup, signal, Text } from 'nsh';
import { MenuItem, MenuSeparator } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { AgentProject, AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog, useModalOpen } from './ModalDialog';
import {
  listActiveGroupSessions,
  removeSidebarProject,
  renameProject,
  type SidebarProjectRemoveTarget,
} from './projectRegistration';
import { sessionActionTarget, type SessionActionTarget } from './sessionLifecycle';
import { SettingsButton } from './SettingsPage';
import { modalInputStyle } from './SettingsField';
import { errorText, renderText, type UiText } from './text';
import {
  C,
  captionTextStyle,
  controlDisabledStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
} from './ui';

export function ProjectMenuItems(props: {
  name: string;
  canCreate: boolean;
  canMarkRead?: boolean;
  markReadDisabled?: boolean;
  canRename: boolean;
  canRemove: boolean;
  removeConfirms: boolean;
  onCreate(): void;
  onImport?(): void;
  onMarkRead?(): void;
  onRename(): void;
  onRemove(): void;
}) {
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
      style={{ ...menuRowStyle(), minWidth: 220 }}
      hoverStyle={menuRowHoverStyle()}
      focusStyle={menuRowHoverStyle()}
      disabledStyle={controlDisabledStyle}
    >
      <Icon name={item.icon} color={item.danger ? C.danger : C.secondary} />
      <Text
        accessibilityElementsHidden
        style={{ ...captionTextStyle, color: item.danger ? C.danger : C.text }}
      >
        {item.text}
      </Text>
    </MenuItem>
  );
  return (
    <>
      <If when={props.canCreate}>
        <Item
          label={tr('New conversation in {name}', { name: props.name })}
          text={tr('New conversation')}
          icon="squarePen"
          onSelect={props.onCreate}
        />
      </If>
      <If when={Boolean(props.onImport)}>
        <Item
          label={tr('Import conversation into {name}…', { name: props.name })}
          text={tr('Import conversation…')}
          icon="download"
          onSelect={() => props.onImport?.()}
        />
      </If>
      <If when={Boolean(props.canMarkRead && props.onMarkRead)}>
        <Item
          label={tr('Mark all conversations in {name} as read', { name: props.name })}
          text={tr('Mark all as read')}
          icon="doneAll"
          disabled={props.markReadDisabled}
          onSelect={() => props.onMarkRead?.()}
        />
      </If>
      <If when={props.canRename}>
        <Item
          label={tr('Rename project {name}', { name: props.name })}
          text={tr('Rename…')}
          icon="edit"
          onSelect={props.onRename}
        />
      </If>
      <If
        when={
          (props.canCreate ||
            Boolean(props.onImport) ||
            Boolean(props.canMarkRead && props.onMarkRead) ||
            props.canRename) &&
          props.canRemove
        }
      >
        <MenuSeparator style={menuSeparatorStyle()} />
      </If>
      <If when={props.canRemove}>
        <Item
          label={tr('Remove project {name}', { name: props.name })}
          text={props.removeConfirms ? tr('Remove project…') : tr('Remove project')}
          icon="trash"
          danger
          onSelect={props.onRemove}
        />
      </If>
    </>
  );
}

export function ProjectRenameDialog(props: {
  project: AgentProject;
  blocked?(): boolean;
  close(): void;
  renamed(project: AgentProject): Promise<void> | void;
  onSettled?(): void;
}) {
  const host = useHost();
  const name = signal(props.project.name);
  const saving = signal(false);
  const error = signal<UiText>('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const modal = useModalOpen(props.close);
  const cancel = () => {
    if (!saving()) modal.dismiss();
  };

  const submit = async () => {
    if (!alive || !modal.open() || saving() || props.blocked?.() || !name().trim()) return;
    saving.set(true);
    error.set('');
    try {
      const updated = await renameProject(host, props.project, name());
      if (!alive) return;
      await props.renamed(updated);
      if (alive) modal.dismiss();
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not rename the project.'));
    } finally {
      if (alive) saving.set(false);
      props.onSettled?.();
    }
  };

  return (
    <ModalDialog open={modal.open()} size="form" onCancel={cancel} onClose={modal.onClose}>
      <DialogHeader title={tr('Rename project')} />
      <Input
        ref={(node) => {
          node.focus();
          node.setSelection(0, name().length);
        }}
        autoFocus
        accessibilityLabel={tr('Project name')}
        value={name()}
        readonly={saving()}
        onChange={({ value }) => name.set(value)}
        onSubmit={() => void submit()}
        placeholder={tr('Project name')}
        style={modalInputStyle(saving())}
        focusStyle={{ borderColor: C.accent }}
      />
      <If when={renderText(error())}>
        <Text style={[{ color: C.danger }, { userSelect: 'text' }]}>{renderText(error())}</Text>
      </If>
      <If when={saving()}>
        <Text style={{ color: C.muted }}>{tr('Saving project…')}</Text>
      </If>
      <DialogFooter>
        <SettingsButton label={tr('Cancel')} tone="quiet" disabled={saving()} onPress={cancel} />
        <SettingsButton
          label={tr('Save')}
          accessibilityLabel={tr('Save project name')}
          tone="primary"
          disabled={saving() || !name().trim() || Boolean(props.blocked?.())}
          onPress={() => void submit()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}

export function ProjectRemoveDialog(props: {
  target: SidebarProjectRemoveTarget;
  initialSessions?: readonly AgentSession[];
  blocked?(): boolean;
  archiveSession(session: SessionActionTarget): Promise<void>;
  close(): void;
  removed(result: {
    archivedSessions: string[];
    archivedProject: AgentProject | null;
  }): Promise<void> | void;
  onSettled?(): void;
}) {
  const host = useHost();
  const sessions = signal<readonly AgentSession[] | null>(props.initialSessions ?? null);
  const loading = signal(props.initialSessions === undefined);
  const removing = signal(false);
  const error = signal<UiText>('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  if (props.initialSessions === undefined) {
    void (async () => {
      try {
        const listed = await listActiveGroupSessions(host, props.target);
        if (alive) sessions.set(listed);
      } catch (reason) {
        if (alive) error.set(errorText(reason, 'Could not load project conversations.'));
      } finally {
        if (alive) loading.set(false);
      }
    })();
  }

  const modal = useModalOpen(props.close);
  const cancel = () => {
    if (!removing()) modal.dismiss();
  };

  const confirm = async () => {
    const active = sessions();
    if (!alive || !modal.open() || removing() || loading() || active === null || props.blocked?.())
      return;
    removing.set(true);
    error.set('');
    const archivedSessions: string[] = [];
    try {
      const result = await removeSidebarProject({
        host,
        target: props.target,
        sessions: active.map(sessionActionTarget),
        archiveSession: async (session) => {
          await props.archiveSession(session);
          archivedSessions.push(session.id);
        },
      });
      if (!alive) return;
      await props.removed(result);
      if (alive) modal.dismiss();
    } catch (reason) {
      if (archivedSessions.length > 0 && alive) {
        // Drop confirmed archives before refreshing so retrying never replays stale revisions,
        // even if refreshing the open conversation fails.
        const done = new Set(archivedSessions);
        sessions.set(active.filter((item) => !done.has(item.id)));
        try {
          await props.removed({ archivedSessions, archivedProject: null });
        } catch {
          // Keep the original removal error visible.
        }
      }
      if (alive) error.set(errorText(reason, 'Could not remove the project.'));
    } finally {
      if (alive) removing.set(false);
      props.onSettled?.();
    }
  };

  const title = () => tr('Remove “{name}” from sidebar?', { name: props.target.name });

  const detail = () => {
    const active = sessions();
    if (active === null) {
      return loading() ? tr('Checking active conversations in this project…') : undefined;
    }
    const count = active.length;
    if (props.target.kind === 'project' && !props.target.project.archived) {
      if (count === 0) {
        return tr(
          'This hides the project from the sidebar without deleting files on disk. You can restore it later by adding the folder again.',
        );
      }
      return tr('project.remove_with_conversations', { count });
    }
    if (count === 0) {
      return tr('No active conversations remain in this folder.');
    }
    return tr('project.remove_folder_with_conversations', { count });
  };

  return (
    <ModalDialog
      open={modal.open()}
      size="alert"
      role="alertdialog"
      accessibilityLabel={title()}
      accessibilityDescription={detail()}
      onCancel={cancel}
      onClose={modal.onClose}
    >
      <DialogHeader title={title()} detail={detail()} />
      <If when={renderText(error())}>
        <Text style={[{ color: C.danger }, { userSelect: 'text' }]}>{renderText(error())}</Text>
      </If>
      <If when={removing()}>
        <Text style={{ color: C.muted }}>{tr('Removing project…')}</Text>
      </If>
      <DialogFooter>
        <SettingsButton
          label={tr('Cancel')}
          tone="quiet"
          autoFocus
          disabled={removing()}
          onPress={cancel}
        />
        <SettingsButton
          label={tr('Remove')}
          accessibilityLabel={tr('Confirm remove project')}
          tone="danger"
          disabled={removing() || loading() || sessions() === null || Boolean(props.blocked?.())}
          onPress={() => void confirm()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
