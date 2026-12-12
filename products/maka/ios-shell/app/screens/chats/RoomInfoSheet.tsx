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

import { computed, resource, Scroll, signal, Text, token, View } from 'nsh';
import { AlertDialog, MenuButton, type MenuButtonItem } from 'nsh/base';
import { roomMemberId } from '../../../../workbench/app/roomMessage';
import { tr } from '../../locale';
import type { createConversationController } from '../../state/chat';
import { activeHostInfo } from '../../state/hostPool';
import { roomReply } from '../../state/roomDraft';
import {
  hostSessions,
  spawnRoomMember,
  type ScopedSession,
  type RoomMember,
} from '../../state/sessions';

import { settingsRpc } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupRow, InsetGroup } from '../../ui';
import { memberName, RoomAvatar } from './RoomMessage';
import { ConversationSheet } from './ChatSheet';

function activity(member: RoomMember) {
  if (member.unavailable) return tr('Unavailable');
  if (member.archived) return tr('Archived');
  if (member.activity === 'waiting' || member.pendingInteractions)
    return tr('Waiting for your response');
  return member.activity === 'working' ? tr('Working…') : tr('Idle');
}

export function RoomInfoSheet(props: {
  item: ScopedSession;
  ctrl: ReturnType<typeof createConversationController>;
  onClose: () => void;
  onJump: (id: string) => void;
  onFiles: () => void;
}) {
  const ctrl = props.ctrl;
  const { rootId, session } = props.item;
  const generation = () => activeHostInfo(rootId)?.generation;
  const state = ctrl.roomState;
  const catalog = resource(generation, async () =>
    settingsRpc(rootId).query('agent', 'roles', { sessionId: session.id }),
  );
  const roles = () =>
    catalog.state() === 'ready'
      ? (catalog()?.roles.filter(
          (role) => !role.overridden && role.availability.kind === 'available',
        ) ?? [])
      : [];
  const creating = signal(false);
  const issue = signal('');
  const busy = () => creating() || ctrl.roomBusy();
  const disabled = () => busy() || generation() == null || props.item.session.archived;
  const members = () => state()?.members ?? [];
  const choices = computed((): MenuButtonItem[] => {
    const ids = new Set(members().map(roomMemberId));
    return [
      ...roles().map((role) => ({
        id: 'role:' + role.slug,
        label: role.name + ' · ' + tr('Role'),
        icon: 'person.badge.plus',
      })),
      ...hostSessions(rootId)
        .filter(({ session: s }) => s.kind === 'agent' && !s.archived && !ids.has(s.id))
        .map(({ session: s }) => ({ id: 'session:' + s.id, label: s.title, icon: 'bubble.left' })),
    ];
  });
  const report = (cause: unknown) =>
    issue.set(cause instanceof Error ? cause.message : String(cause));
  const editTopic = async () => {
    const initial = state()?.topic;
    const connection = generation();
    if (initial === undefined || disabled()) return;
    const { action, value } = await AlertDialog.show({
      title: tr('Room topic'),
      input: { defaultValue: initial, placeholder: tr('Room topic') },
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'save', label: tr('Save') },
      ],
    });
    if (
      action === 'save' &&
      connection === generation() &&
      value != null &&
      value.trim() !== initial
    )
      await ctrl.changeRoom({ kind: 'set_topic', topic: value.trim() });
  };
  const remove = async (member: RoomMember) => {
    const connection = generation();
    const { action } = await AlertDialog.show({
      title: tr('Remove {name}?', { name: memberName(member) }),
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'remove', label: tr('Remove'), role: 'destructive' },
      ],
    });
    if (action === 'remove' && connection === generation())
      await ctrl.changeRoom(
        member.rootId
          ? { kind: 'remove_remote_member', sessionId: member.sessionId, rootId: member.rootId }
          : { kind: 'remove_members', memberSessionIds: [member.sessionId] },
      );
  };
  type Attempt = { operationId: string; sessionId?: string };
  const pending = new Map<string, Attempt>();
  const add = async (id: string) => {
    const connection = generation();
    if (connection === undefined || disabled()) return;
    creating.set(true);
    issue.set('');
    try {
      let sessionId = id.slice(8);
      if (id.startsWith('role:')) {
        const role = roles().find((role) => role.slug === id.slice(5))!;
        const attempt: Attempt = pending.get(id) ?? {
          operationId: crypto.randomUUID(),
        };
        pending.set(id, attempt);
        attempt.sessionId ??= await spawnRoomMember(
          props.item,
          connection,
          role,
          attempt.operationId,
        );
        sessionId = attempt.sessionId;
      }
      if (
        generation() === connection &&
        (await ctrl.changeRoom({ kind: 'add_members', memberSessionIds: [sessionId] }))
      )
        pending.delete(id);
    } catch (cause) {
      report(cause);
    } finally {
      creating.set(false);
    }
  };
  return (
    <ConversationSheet title={tr('Room info')} onClose={props.onClose} busy={busy()}>
      <Scroll style={{ flex: 1 }} keyboardShouldPersistTaps="handled">
        <Text
          style={{
            ...type.title2,
            color: token('foreground'),
            marginHorizontal: spacing.pageX,
            marginBottom: 16,
          }}
        >
          {props.item.session.title}
        </Text>
        <InsetGroup elevated>
          <GroupRow
            variant="glass"
            title={tr('Files & Changes')}
            subtitle={session.workspace?.path}
            chevron
            onPress={props.onFiles}
          />
        </InsetGroup>
        <If when={ctrl.roomError() || issue() || (catalog.error() ? String(catalog.error()) : '')}>
          {(message) => (
            <BannerNotice
              title={message()}
              tone="destructive"
              actionLabel={tr('Refresh')}
              onAction={() => {
                issue.set('');
                catalog.refetch();
                void ctrl.refreshAll();
              }}
            />
          )}
        </If>
        <If
          when={state()}
          else={
            <If when={ctrl.loading()}>
              <Text style={{ ...type.body, color: token('glass-muted'), marginHorizontal: 16 }}>
                {tr('Loading…')}
              </Text>
            </If>
          }
        >
          {(room) => (
            <View>
              <InsetGroup
                variant="glass"
                elevated
                header={tr('Room topic')}
                headerTrailing={
                  <ActionButton
                    title={tr('Edit')}
                    compact
                    minHeight={44}
                    variant="glassQuiet"
                    disabled={disabled()}
                    onPress={() => void editTopic().catch(report)}
                  />
                }
              >
                <Text style={{ ...type.body, color: token('foreground'), padding: 16 }}>
                  {room().topic || tr('None')}
                </Text>
              </InsetGroup>
              <If when={room().pinned.length}>
                <InsetGroup variant="glass" elevated header={tr('Pinned messages')}>
                  <Each of={room().pinned} key={(item) => item.id}>
                    {(item, i) => (
                      <GroupRow
                        variant="glass"
                        title={roomReply(item()).preview || tr('Original message')}
                        chevron
                        divider={i() + 1 < room().pinned.length}
                        onPress={() => props.onJump(item().id)}
                      />
                    )}
                  </Each>
                </InsetGroup>
              </If>
              <InsetGroup elevated variant="glass" header={tr('Room members')}>
                <Each of={members()} key={roomMemberId}>
                  {(member) => (
                    <GroupRow
                      variant="glass"
                      accessible={false}
                      leading={
                        <RoomAvatar id={roomMemberId(member())} name={memberName(member())} />
                      }
                      title={memberName(member())}
                      subtitle={[activity(member()), member().roleName].filter(Boolean).join(' · ')}
                      divider
                      trailing={
                        <ActionButton
                          title={tr('Remove')}
                          accessibilityLabel={tr('Remove {name}', { name: memberName(member()) })}
                          compact
                          minHeight={44}
                          variant="glassDestructive"
                          disabled={disabled()}
                          onPress={() => void remove(member()).catch(report)}
                        />
                      }
                    />
                  )}
                </Each>
                <MenuButton
                  items={choices()}
                  accessibilityLabel={tr('Add member')}
                  disabled={disabled() || !choices().length}
                  onSelect={({ id }) => void add(id)}
                >
                  <GroupRow
                    variant="glass"
                    title={
                      creating()
                        ? tr('Creating…')
                        : catalog.state() === 'pending'
                          ? tr('Loading…')
                          : choices().length
                            ? tr('Add member')
                            : tr('No agents available')
                    }
                    chevron
                  />
                </MenuButton>
              </InsetGroup>
            </View>
          )}
        </If>
      </Scroll>
    </ConversationSheet>
  );
}
