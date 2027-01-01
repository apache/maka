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

import { Text, View } from 'nsh';
import { MenuItem, MenuSeparator } from 'nsh/base';
import {
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveMenuDetailTextStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSecondaryTextStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Icon } from './Icon';
import { tr } from './locale';
import type { SessionActionTarget } from './sessionLifecycle';

export type SessionMenuAction =
  | 'children'
  | 'open_beside'
  | 'role'
  | 'rename'
  | 'fork'
  | 'remove'
  | 'compaction_prompt'
  | 'system_prompt'
  | 'pin'
  | 'unpin'
  | 'move_to_conversations'
  | 'archive'
  | 'restore';

export const isDirectSessionAction = (action: SessionMenuAction) =>
  action === 'pin' ||
  action === 'unpin' ||
  action === 'move_to_conversations' ||
  action === 'archive' ||
  action === 'restore';

export function SessionMenuItems(props: {
  session: SessionActionTarget | undefined;
  childrenAvailable?: boolean;
  besideAvailable?: boolean;
  handoff?: { label: string; select(): void } | undefined;
  onMarkRead?: (() => void) | undefined;
  markReadDisabled?: boolean;
  onMoveToGroup?: (() => void) | undefined;
  onRemoveFromGroup?: (() => void) | undefined;
  groupActionDisabled?: boolean;
  select(action: SessionMenuAction): void;
}) {
  const theme = () => useResolvedTheme();
  const archived = () => Boolean(props.session?.archived);
  const pinned = () => Boolean(props.session?.pinned);
  const appliedRole = () => Boolean(props.session?.appliedRole);
  const hasSystemPrompt = () => Boolean(props.session?.hasSystemPrompt);
  const floatingTone = (role: 'danger' | 'secondary' | 'muted' | 'text') => {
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
    action: SessionMenuAction | (() => void);
    label: string;
    text: string;
    detail?: string;
    icon: Parameters<typeof Icon>[0]['name'];
    disabled?: boolean;
    danger?: boolean;
  }) => (
    <MenuItem
      accessibilityLabel={item.label}
      disabled={item.disabled}
      onSelect={() => {
        const action = item.action;
        if (typeof action === 'function') action();
        else props.select(action);
      }}
      style={{ ...resolveMenuRowStyle(theme()), minWidth: 220 }}
      hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
      focusStyle={resolveFocusRingStyle(theme())}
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
      <If when={!!item.detail}>
        <View style={{ flex: 1 }} />
        <Text
          accessibilityElementsHidden
          style={{ ...resolveMenuDetailTextStyle(theme()), color: floatingTone('muted') }}
        >
          {item.detail}
        </Text>
      </If>
    </MenuItem>
  );
  return (
    <>
      <If when={props.besideAvailable}>
        <Item
          action="open_beside"
          label={tr('Open to the side')}
          text={tr('Open beside')}
          icon="split"
        />
      </If>
      <If when={Boolean(props.handoff)}>
        <Item
          action={props.handoff!.select}
          label={props.handoff!.label}
          text={props.handoff!.label}
          icon="baka"
        />
      </If>
      <If when={props.besideAvailable || Boolean(props.handoff)}>
        <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
      </If>
      <Item
        action={pinned() ? 'unpin' : 'pin'}
        label={pinned() ? tr('Unpin conversation') : tr('Pin conversation')}
        text={pinned() ? tr('Unpin') : tr('Pin')}
        icon="pin"
        disabled={archived()}
      />
      <If when={props.session?.homeRoom && !archived()}>
        <Item
          action="move_to_conversations"
          label={tr('Move to Conversations')}
          text={tr('Move to Conversations')}
          icon="conversation"
        />
      </If>
      <Item
        action="rename"
        label={tr('Rename conversation')}
        text={tr('Rename…')}
        icon="edit"
        disabled={archived()}
      />
      <If when={Boolean(props.onMarkRead)}>
        <Item
          action={props.onMarkRead!}
          label={tr('Mark conversation as read')}
          text={tr('Mark as read')}
          icon="check"
          disabled={archived() || Boolean(props.markReadDisabled)}
        />
      </If>
      <If when={Boolean(props.onMoveToGroup) && !archived()}>
        <Item
          action={props.onMoveToGroup!}
          label={tr('Move to group')}
          text={tr('Move to group…')}
          icon="folder"
          disabled={props.groupActionDisabled}
        />
      </If>
      <If when={Boolean(props.onRemoveFromGroup) && !archived()}>
        <Item
          action={props.onRemoveFromGroup!}
          label={tr('Remove from group')}
          text={tr('Remove from group')}
          icon="close"
          disabled={props.groupActionDisabled}
        />
      </If>
      <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
      <If when={props.childrenAvailable}>
        <Item
          action="children"
          label={tr('Child conversations')}
          text={tr('Child conversations')}
          icon="children"
        />
      </If>
      <If when={appliedRole()}>
        <Item action="role" label={tr('Applied role')} text={tr('Applied role')} icon="bot" />
      </If>
      <Item action="fork" label={tr('Fork conversation')} text={tr('Fork…')} icon="fork" />
      <Item
        action="system_prompt"
        label={hasSystemPrompt() ? tr('Edit session prompt (custom)') : tr('Edit session prompt')}
        text={tr('Session prompt…')}
        detail={hasSystemPrompt() ? tr('Custom') : undefined}
        icon="note"
        disabled={archived()}
      />
      <Item
        action="compaction_prompt"
        label={tr('Edit conversation compaction prompt')}
        text={tr('Compaction prompt…')}
        icon="compaction"
        disabled={archived()}
      />
      <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
      <Item
        action={archived() ? 'restore' : 'archive'}
        label={archived() ? tr('Restore conversation') : tr('Archive conversation')}
        text={archived() ? tr('Restore') : tr('Archive')}
        icon={archived() ? 'latest' : 'archive'}
      />
      <Item
        action="remove"
        label={tr('Delete conversation')}
        text={tr('Delete…')}
        icon="trash"
        danger
      />
    </>
  );
}
