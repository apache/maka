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
import {
  formatRoomLatency,
  guestMember,
  roomMemberId,
  type RoomLink,
} from '../../../../workbench/app/roomMessage';
import { formatCompactTime } from '../../../../../../plugins/shared/makaServer';
import { createTextCopy } from '../../copyText';
import { tr } from '../../locale';
import { type createConversationController, setDraft } from '../../state/chat';
import { activeHostInfo } from '../../state/hostPool';
import { roomReply } from '../../state/roomDraft';
import {
  hostSessions,
  refreshJoinedRooms,
  type JoinedRoom,
  spawnRoomMember,
  type ScopedSession,
  type RoomMember,
  type RoomMemberAttempt,
} from '../../state/sessions';

import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupRow, InsetGroup } from '../../ui';
import { guestLabel, memberName, RoomAvatar } from './RoomMessage';
import { ConversationSheet } from './ChatSheet';

function removable(member: RoomMember) {
  return guestMember(member.sessionId)?.[1] !== 'guest_agent';
}

function activity(member: RoomMember) {
  const guest = guestLabel(member.sessionId);
  if (guest) return guest;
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
  const { rootId } = props.item;
  const session = () => ctrl.observation()?.session ?? props.item.session;
  const generation = () => activeHostInfo(rootId)?.generation;
  const state = ctrl.roomState;
  const catalog = resource(generation, async () =>
    settingsRpc(rootId).query('agent', 'roles', { sessionId: session().id }),
  );
  const roles = () =>
    catalog.state() === 'ready'
      ? (catalog()?.roles.filter(
          (role) => !role.overridden && role.availability.kind === 'available',
        ) ?? [])
      : [];
  const creating = signal(false);
  const issue = signal('');
  const invitations = settingsWork(rootId);
  const busy = () => creating() || ctrl.roomBusy() || invitations.busy();
  const disabled = () => busy() || generation() == null || session().archived;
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
  const pending = new Map<string, RoomMemberAttempt>();
  const add = async (id: string) => {
    const connection = generation();
    if (connection === undefined || disabled()) return;
    creating.set(true);
    issue.set('');
    try {
      let sessionId = id.slice(8);
      if (id.startsWith('role:')) {
        const attempt = pending.get(id) ?? {
          role: roles().find((role) => role.slug === id.slice(5))!,
          operationId: crypto.randomUUID(),
        };
        pending.set(id, attempt);
        sessionId = await spawnRoomMember(props.item, connection, attempt);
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
      <Scroll
        contentStyle={{ paddingBottom: 'env(safe-area-inset-bottom)' }}
        style={{ flex: 1 }}
        keyboardShouldPersistTaps="handled"
      >
        <Text
          style={{
            ...type.title2,
            color: token('foreground'),
            marginHorizontal: spacing.pageX,
            marginBottom: 16,
          }}
        >
          {session().title}
        </Text>
        <InsetGroup elevated>
          <GroupRow
            variant="glass"
            title={tr('Files & Changes')}
            subtitle={session().workspace?.path}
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
              <RoomInvites
                rootId={rootId}
                sessionId={session().id}
                disabled={disabled()}
                work={invitations}
              />
              <InsetGroup elevated variant="glass" header={tr('Room members')}>
                <Each of={members()} key={roomMemberId}>
                  {(member) => (
                    <GroupRow
                      variant="glass"
                      accessible={!removable(member())}
                      leading={
                        <RoomAvatar id={roomMemberId(member())} name={memberName(member())} />
                      }
                      title={memberName(member())}
                      subtitle={[activity(member()), member().roleName].filter(Boolean).join(' · ')}
                      divider
                      trailing={
                        !removable(member()) ? undefined : (
                          <ActionButton
                            title={tr('Remove')}
                            accessibilityLabel={tr('Remove {name}', { name: memberName(member()) })}
                            compact
                            minHeight={44}
                            variant="glassDestructive"
                            disabled={disabled()}
                            onPress={() => void remove(member()).catch(report)}
                          />
                        )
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

function RoomInvites(props: {
  rootId: string;
  sessionId: string;
  disabled: boolean;
  work: ReturnType<typeof settingsWork>;
}) {
  const { rootId, sessionId, work } = props;
  const expanded = signal(false);
  const rpc = settingsRpc(rootId, work.writeGeneration);
  const links = resource(
    () => expanded() && activeHostInfo(rootId)?.generation,
    () => rpc.query('agent', 'roomInvites', { sessionId }),
  );
  const copy = createTextCopy();
  const latest = signal<{ inviteId: string; uri: string } | undefined>(undefined);
  const create = () =>
    work.run(async () => {
      const { action: mode } = await AlertDialog.show({
        presentation: 'actionSheet',
        title: tr('Create and copy link'),
        actions: [
          { id: 'collaborate', label: tr('Collaboration') },
          { id: 'chat_only', label: tr('Chat only') },
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        ],
      });
      if ((mode !== 'collaborate' && mode !== 'chat_only') || !work.canWrite()) return;
      const invite = await rpc.mutate('agent', 'createRoomInvite', {
        sessionId,
        mode,
        maxUses: 1,
        expiresAtMs: Date.now() + 86_400_000,
      });
      if (!work.canWrite()) return;
      latest.set(invite);
      links.refetch();
      await copy(invite.uri, tr('Copied'));
    });
  const revoke = (inviteId: string) =>
    work.run(async () => {
      await rpc.mutate('agent', 'revokeRoomInvite', { sessionId, inviteId });
      if (latest()?.inviteId === inviteId) latest.set(undefined);
      links.refetch();
    });
  return (
    <InsetGroup
      elevated
      variant="glass"
      footer={expanded() && links()?.directOnly ? tr('Private network only') : undefined}
    >
      <GroupRow
        title={tr('Invite other computers')}
        variant="glass"
        chevron={!expanded()}
        disabled={props.disabled}
        onPress={() => expanded.update((open) => !open)}
      />
      <If when={expanded()}>
        <If when={work.error() || links.error()}>
          <BannerNotice tone="destructive" title={work.error() || String(links.error())} />
        </If>
        <GroupRow
          title={tr('Create and copy link')}
          subtitle={tr('Single use · 24 hours')}
          tone="primary"
          disabled={props.disabled || links.loading()}
          onPress={() => void create()}
        />
        <Each of={links()?.invites ?? []} key={(link) => link.inviteId}>
          {(link) => (
            <GroupRow
              variant="glass"
              accessible={false}
              title={link().mode === 'chat_only' ? tr('Chat only') : tr('Collaboration')}
              subtitle={
                link().uses + '/' + link().maxUses + ' · ' + formatCompactTime(link().expiresAtMs)
              }
              trailing={
                <View style={{ flexDirection: 'row' }}>
                  <If when={latest()?.inviteId === link().inviteId}>
                    <ActionButton
                      compact
                      minHeight={44}
                      title={tr('Copy')}
                      variant="glassQuiet"
                      onPress={() => void copy(latest()!.uri, tr('Copied'))}
                    />
                  </If>
                  <ActionButton
                    compact
                    minHeight={44}
                    title={tr('Disable link')}
                    variant="glassDestructive"
                    disabled={props.disabled}
                    onPress={() => void revoke(link().inviteId)}
                  />
                </View>
              }
            />
          )}
        </Each>
      </If>
    </InsetGroup>
  );
}

export function JoinedRoomInfoSheet(props: {
  room: JoinedRoom;
  link?: () => RoomLink | null;
  onClose(): void;
  onLeave(): void;
}) {
  const { rootId, sessionId, hostName, title } = props.room;
  const work = settingsWork(rootId);
  const rpc = settingsRpc(rootId, work.writeGeneration);
  const generation = () => activeHostInfo(rootId)?.generation;
  const state = resource(generation, () => rpc.query('agent', 'roomState', { sessionId }));
  const leave = () =>
    work.run(async () => {
      const { action } = await AlertDialog.show({
        title: tr('Leave {name}?', { name: title }),
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'leave', label: tr('Leave Room'), role: 'destructive' },
        ],
      });
      if (action !== 'leave' || !work.canWrite()) return;
      await rpc.mutate('agent', 'leaveRoom', { sessionId });
      void refreshJoinedRooms(rootId);
      if (!work.canWrite()) return;
      setDraft(rootId, sessionId, '');
      props.onLeave();
    });
  return (
    <ConversationSheet title={tr('Room info')} busy={work.busy()} onClose={props.onClose}>
      <Scroll style={{ flex: 1 }}>
        <InsetGroup elevated>
          <GroupRow
            title={title}
            subtitle={hostName}
            divider={Boolean(props.link?.() || state()?.topic)}
          />
          <If when={props.link?.()}>
            {(current) => (
              <GroupRow
                title={tr('Connection')}
                subtitle={`${current().kind === 'direct' ? tr('Direct') : tr('Relay')} · ${formatRoomLatency(current().rttMs)}`}
                divider={Boolean(state()?.topic)}
              />
            )}
          </If>
          <If when={state()?.topic}>
            <GroupRow title={tr('Room topic')} subtitle={state()!.topic} />
          </If>
        </InsetGroup>
        <If when={state.error() || work.error()}>
          <BannerNotice tone="destructive" title={work.error() || String(state.error())} />
        </If>
        <If when={state()}>
          {(room) => (
            <InsetGroup elevated header={tr('Room members')}>
              <Each of={room().members} key={roomMemberId}>
                {(member, index) => (
                  <GroupRow
                    leading={<RoomAvatar id={roomMemberId(member())} name={memberName(member())} />}
                    title={member().sessionId === 'human' ? hostName : memberName(member())}
                    subtitle={
                      guestLabel(member().sessionId) ??
                      (member().sessionId === 'human' ? tr('Room owner') : tr('Agent'))
                    }
                    divider={index() + 1 < room().members.length}
                  />
                )}
              </Each>
            </InsetGroup>
          )}
        </If>
        <InsetGroup elevated>
          <GroupRow
            tone="destructive"
            title={tr('Leave Room')}
            disabled={work.busy() || generation() === undefined}
            onPress={() => void leave()}
          />
        </InsetGroup>
      </Scroll>
    </ConversationSheet>
  );
}
