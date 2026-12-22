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
  roomOwnerLabel,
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
import { ActionButton, BannerNotice, GroupRow, Icon, InsetGroup } from '../../ui';
import {
  pickRoomAvatarBase64,
  roomAvatarTargetForMember,
  type RoomAvatarTarget,
} from '../../state/roomAvatar';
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
  const renaming = signal(false);
  const updatingAvatar = signal(false);
  const issue = signal('');
  const invitations = settingsWork(rootId);
  const busy = () =>
    creating() || renaming() || updatingAvatar() || ctrl.roomBusy() || invitations.busy();
  const disabled = () => busy() || generation() == null || session().archived;
  const ownerDisplayName = () => state()?.ownerDisplayName?.trim() || undefined;
  const members = () => state()?.members ?? [];
  const membersById = computed(
    () => new Map(members().map((member) => [roomMemberId(member), member])),
  );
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
  const uploadAvatar = async (target: RoomAvatarTarget) => {
    const connection = generation();
    if (disabled()) return;
    issue.set('');
    const dataBase64 = await pickRoomAvatarBase64();
    if (!dataBase64 || connection !== generation()) return;
    updatingAvatar.set(true);
    try {
      await ctrl.changeRoom({ kind: 'set_member_avatar', target, dataBase64 });
    } finally {
      updatingAvatar.set(false);
    }
  };
  const clearAvatar = async (target: RoomAvatarTarget) => {
    const connection = generation();
    if (disabled()) return;
    issue.set('');
    updatingAvatar.set(true);
    try {
      if (connection !== generation()) return;
      await ctrl.changeRoom({ kind: 'clear_member_avatar', target });
    } finally {
      updatingAvatar.set(false);
    }
  };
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
  const renameOwner = async () => {
    const connection = generation();
    if (disabled()) return;
    renaming.set(true);
    try {
      const current = ownerDisplayName() ?? '';
      const { action, value } = await AlertDialog.show({
        title: tr('Rename'),
        input: { defaultValue: current, placeholder: tr('You') },
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'save', label: tr('Save') },
        ],
      });
      if (action !== 'save' || connection !== generation() || value == null) return;
      const next = value.trim();
      if (next === current) return;
      await ctrl.changeRoom({ kind: 'rename_member', sessionId: 'human', displayName: next });
    } finally {
      renaming.set(false);
    }
  };
  const rename = async (member: RoomMember) => {
    const guest = guestMember(member.sessionId);
    const connection = generation();
    if (member.unavailable || disabled()) return;
    renaming.set(true);
    try {
      const { action, value } = await AlertDialog.show({
        title: tr('Rename'),
        input: { defaultValue: member.title, placeholder: member.title },
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'save', label: tr('Save') },
        ],
      });
      if (action !== 'save' || connection !== generation() || value == null) return;
      const next = value.trim();
      if (guest) {
        if (!next || next === member.title) return;
        const [, kind, membershipId] = guest;
        await ctrl.changeRoom(
          kind === 'guest_agent'
            ? { kind: 'rename_guest_member', membershipId: membershipId!, agentTitle: next }
            : { kind: 'rename_guest_member', membershipId: membershipId!, humanDisplayName: next },
        );
        return;
      }
      if (next === member.title) return;
      await ctrl.changeRoom({
        kind: 'rename_member',
        ...(member.rootId ? { rootId: member.rootId } : {}),
        sessionId: member.sessionId,
        displayName: next,
      });
    } finally {
      renaming.set(false);
    }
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
                <GroupRow
                  variant="glass"
                  accessible={false}
                  leading={
                    <RoomAvatar
                      id="human"
                      name={ownerDisplayName() || tr('You')}
                      rootId={rootId}
                      sessionId={session().id}
                      avatarId={room().ownerAvatarId}
                    />
                  }
                  title={ownerDisplayName() || tr('You')}
                  subtitle={ownerDisplayName() ? tr('You') : tr('Room owner')}
                  divider
                  trailing={
                    <MenuButton
                      accessibilityLabel={tr('More') + ' · ' + (ownerDisplayName() || tr('You'))}
                      disabled={disabled()}
                      items={[
                        { id: 'rename', label: tr('Rename'), icon: 'pencil' },
                        { id: 'avatar', label: tr('Change avatar'), icon: 'camera' },
                        ...(room().ownerAvatarId
                          ? [
                              {
                                id: 'clear_avatar',
                                label: tr('Remove avatar'),
                                icon: 'trash',
                                destructive: true,
                              },
                            ]
                          : []),
                      ]}
                      onSelect={({ id }) => {
                        if (id === 'rename') void renameOwner().catch(report);
                        else if (id === 'avatar')
                          void uploadAvatar({ kind: 'owner' }).catch(report);
                        else if (id === 'clear_avatar')
                          void clearAvatar({ kind: 'owner' }).catch(report);
                      }}
                    >
                      <View
                        style={{
                          minWidth: 44,
                          minHeight: 44,
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon name="more" size={18} color={token('glass-muted')} />
                      </View>
                    </MenuButton>
                  }
                />
                <Each of={members()} key={roomMemberId}>
                  {(member) => {
                    const label = () => memberName(member(), membersById());
                    const canRename = () => !member().unavailable;
                    const canRemove = () => removable(member());
                    const target = () => roomAvatarTargetForMember(member(), { guest: false });
                    const agentActions = () => [
                      ...(canRename()
                        ? [{ id: 'rename', label: tr('Rename'), icon: 'pencil' }]
                        : []),
                      { id: 'avatar', label: tr('Change avatar'), icon: 'camera' },
                      ...(member().avatarId
                        ? [
                            {
                              id: 'clear_avatar',
                              label: tr('Remove avatar'),
                              icon: 'trash',
                              destructive: true,
                            },
                          ]
                        : []),
                      ...(canRemove()
                        ? [
                            {
                              id: 'remove',
                              label: tr('Remove'),
                              icon: 'minus.circle',
                              destructive: true,
                            },
                          ]
                        : []),
                    ];
                    return (
                      <GroupRow
                        variant="glass"
                        accessible={!canRemove() && !canRename() && target() === null}
                        leading={
                          <RoomAvatar
                            id={roomMemberId(member())}
                            name={label()}
                            rootId={rootId}
                            sessionId={session().id}
                            avatarId={member().avatarId}
                          />
                        }
                        title={label()}
                        subtitle={[activity(member()), member().roleName]
                          .filter(Boolean)
                          .join(' · ')}
                        divider
                        trailing={
                          target() !== null ? (
                            <MenuButton
                              accessibilityLabel={tr('More') + ' · ' + label()}
                              disabled={disabled()}
                              items={agentActions()}
                              onSelect={({ id }) => {
                                const t = target();
                                if (id === 'rename') void rename(member()).catch(report);
                                else if (id === 'avatar' && t) void uploadAvatar(t).catch(report);
                                else if (id === 'clear_avatar' && t)
                                  void clearAvatar(t).catch(report);
                                else if (id === 'remove') void remove(member()).catch(report);
                              }}
                            >
                              <View
                                style={{
                                  minWidth: 44,
                                  minHeight: 44,
                                  alignItems: 'center',
                                  justifyContent: 'center',
                                }}
                              >
                                <Icon name="more" size={18} color={token('glass-muted')} />
                              </View>
                            </MenuButton>
                          ) : !canRemove() && !canRename() ? undefined : (
                            <View style={{ flexDirection: 'row' }}>
                              <If when={canRename()}>
                                <ActionButton
                                  title={tr('Rename')}
                                  accessibilityLabel={tr('Rename') + ' · ' + label()}
                                  compact
                                  minHeight={44}
                                  variant="glassQuiet"
                                  disabled={disabled()}
                                  onPress={() => void rename(member()).catch(report)}
                                />
                              </If>
                              <If when={canRemove()}>
                                <ActionButton
                                  title={tr('Remove')}
                                  accessibilityLabel={tr('Remove {name}', { name: label() })}
                                  compact
                                  minHeight={44}
                                  variant="glassDestructive"
                                  disabled={disabled()}
                                  onPress={() => void remove(member()).catch(report)}
                                />
                              </If>
                            </View>
                          )
                        }
                      />
                    );
                  }}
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
  const { rootId, sessionId, membershipId, hostName, title } = props.room;
  const work = settingsWork(rootId);
  const rpc = settingsRpc(rootId, work.writeGeneration);
  const generation = () => activeHostInfo(rootId)?.generation;
  const state = resource(generation, () => rpc.query('agent', 'roomState', { sessionId }));
  const membersById = computed(
    () => new Map((state()?.members ?? []).map((member) => [roomMemberId(member), member])),
  );
  const rename = (member: RoomMember) =>
    work.run(async () => {
      const guest = guestMember(member.sessionId);
      if (!guest || guest[2] !== membershipId) return;
      const { action, value } = await AlertDialog.show({
        title: tr('Rename'),
        input: { defaultValue: member.title, placeholder: member.title },
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'save', label: tr('Save') },
        ],
      });
      if (action !== 'save' || !work.canWrite() || value == null) return;
      const next = value.trim();
      if (!next || next === member.title) return;
      await rpc.mutate('agent', 'roomManage', {
        sessionId,
        action:
          guest[1] === 'guest_agent'
            ? { kind: 'rename_guest_member', membershipId, agentTitle: next }
            : { kind: 'rename_guest_member', membershipId, humanDisplayName: next },
      });
      state.refetch();
      void refreshJoinedRooms(rootId);
    });
  const uploadAvatar = (member: RoomMember) =>
    work.run(async () => {
      const target = roomAvatarTargetForMember(member, { guest: true, membershipId });
      if (!target) return;
      const dataBase64 = await pickRoomAvatarBase64();
      if (!dataBase64 || !work.canWrite()) return;
      await rpc.mutate('agent', 'roomManage', {
        sessionId,
        action: { kind: 'set_member_avatar', target, dataBase64 },
      });
      state.refetch();
    });
  const clearAvatar = (member: RoomMember) =>
    work.run(async () => {
      const target = roomAvatarTargetForMember(member, { guest: true, membershipId });
      if (!target || !work.canWrite()) return;
      await rpc.mutate('agent', 'roomManage', {
        sessionId,
        action: { kind: 'clear_member_avatar', target },
      });
      state.refetch();
    });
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
                {(member, index) => {
                  const label = () => memberName(member(), membersById());
                  const displayTitle = () =>
                    member().sessionId === 'human'
                      ? roomOwnerLabel(member().title, hostName)
                      : label();
                  const canEditOwn = () =>
                    roomAvatarTargetForMember(member(), { guest: true, membershipId }) !== null;
                  const ownActions = () => [
                    { id: 'rename', label: tr('Rename'), icon: 'pencil' },
                    { id: 'avatar', label: tr('Change avatar'), icon: 'camera' },
                    ...(member().avatarId
                      ? [
                          {
                            id: 'clear_avatar',
                            label: tr('Remove avatar'),
                            icon: 'trash',
                            destructive: true,
                          },
                        ]
                      : []),
                  ];
                  return (
                    <GroupRow
                      accessible={!canEditOwn()}
                      leading={
                        <RoomAvatar
                          id={roomMemberId(member())}
                          name={displayTitle()}
                          rootId={rootId}
                          sessionId={sessionId}
                          avatarId={member().avatarId}
                        />
                      }
                      title={displayTitle()}
                      subtitle={
                        guestLabel(member().sessionId) ??
                        (member().sessionId === 'human' ? tr('Room owner') : tr('Agent'))
                      }
                      trailing={
                        !canEditOwn() ? undefined : (
                          <MenuButton
                            accessibilityLabel={tr('More') + ' · ' + label()}
                            disabled={work.busy() || generation() === undefined}
                            items={ownActions()}
                            onSelect={({ id }) => {
                              if (id === 'rename') void rename(member());
                              else if (id === 'avatar') void uploadAvatar(member());
                              else if (id === 'clear_avatar') void clearAvatar(member());
                            }}
                          >
                            <View
                              style={{
                                minWidth: 44,
                                minHeight: 44,
                                alignItems: 'center',
                                justifyContent: 'center',
                              }}
                            >
                              <Icon name="more" size={18} color={token('glass-muted')} />
                            </View>
                          </MenuButton>
                        )
                      }
                      divider={index() + 1 < room().members.length}
                    />
                  );
                }}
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
