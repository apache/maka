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

import { computed, platform, resource, Scroll, signal, Text, token, View } from 'nsh';
import { AlertDialog, Input, MenuButton, type MenuButtonItem } from 'nsh/base';
import {
  formatRoomLatency,
  guestMember,
  MAX_ROOM_INVITE_USES,
  parseRoomInviteMaxUses,
  roomMemberId,
  roomSeatId,
  roomOwnerLabel,
  type RoomLink,
} from '../../../../workbench/app/roomMessage';
import { formatCompactTime } from '../../../../../../plugins/shared/makaServer';
import { createTextCopy } from '../../copyText';
import { currentLocale, tr } from '../../locale';
import { formatMessageTime } from '../../../../workbench/app/messageTimeCore';
import type { createConversationController } from '../../state/chat';
import { activeHostInfo, showToast } from '../../state/hostPool';
import { archivableGuestAgent } from '../../state/roomInvite';
import { roomReply } from '../../state/roomDraft';
import {
  roomInviteCandidates,
  changeSessionArchive,
  refreshJoinedRooms,
  joinedRoomForMember,
  type JoinedRoom,
  spawnRoomMember,
  type ScopedSession,
  type RoomMember,
  type RoomMemberAttempt,
} from '../../state/sessions';

import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import { SettingSwitch } from '../settings/SettingsForm';
import {
  ActionButton,
  BannerNotice,
  GroupDivider,
  GroupRow,
  Icon,
  InsetGroup,
  SearchField,
} from '../../ui';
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
  invitesOnly?: boolean;
  onClose: () => void;
  onJump: (id: string) => void;
  onFiles: () => void;
  onOpenMember(id: string): void;
}) {
  const ctrl = props.ctrl;
  const { rootId, hostName } = props.item;
  const session = () => ctrl.observation()?.session ?? props.item.session;
  const generation = () => activeHostInfo(rootId)?.generation;
  const state = ctrl.roomState;
  const catalog = resource(
    () => !props.invitesOnly && generation(),
    async () => settingsRpc(rootId).query('agent', 'roles', { sessionId: session().id }),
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
  const activeMembers = () => members().filter((m) => !m.unavailable && !m.archived);
  const membersById = computed(
    () => new Map(members().map((member) => [roomMemberId(member), member])),
  );
  const invite = roomInviteCandidates(() => (props.invitesOnly ? undefined : rootId));
  const choices = computed((): MenuButtonItem[] => {
    const ids = new Set(members().map(roomMemberId));
    return [
      ...roles().map((role) => ({
        id: 'role:' + role.slug,
        label: [
          role.name,
          tr('New from role'),
          role.permissions === 'read_only'
            ? tr('Read-only')
            : role.permissions === 'workspace_write'
              ? tr('Workspace write')
              : tr('This agent will run with full access.'),
        ].join(' · '),
        icon: 'person.badge.plus',
      })),
      ...invite
        .agents()
        .filter((s) => !ids.has(s.id))
        .map((s) => ({
          id: 'session:' + s.id,
          label: [s.title, s.homeRoomTitle, tr('Shared context')].filter(Boolean).join(' · '),
          icon: 'bubble.left',
        })),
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
  const toggleMuted = async (checked: boolean) => {
    if (disabled()) return;
    issue.set('');
    try {
      await ctrl.changeRoom({ kind: 'set_muted', muted: checked });
    } catch (cause) {
      report(cause);
    }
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
    if (action !== 'remove' || connection === undefined || connection !== generation()) return;
    const result = await ctrl.changeRoom(
      member.rootId
        ? { kind: 'remove_remote_member', sessionId: member.sessionId, rootId: member.rootId }
        : { kind: 'remove_members', memberSessionIds: [member.sessionId] },
    );
    if (!result || result.kind !== 'members_removed') return;
    const { sessionId, title } = member;
    if (result.archived.includes(sessionId)) {
      props.onClose();
      showToast(tr('Archived “{title}”', { title }), () => {
        void settingsRpc(rootId, undefined, () => connection)
          .query('agent', 'observe', { sessionId })
          .then(({ session }) => {
            if (session.archived)
              return changeSessionArchive(
                { rootId, hostName, key: rootId + '::' + sessionId, session },
                connection,
              );
          })
          .catch((cause) => showToast(String(cause)));
      });
    } else if (result.promoted.includes(sessionId)) {
      props.onClose();
      showToast(tr('Moved “{title}” to Conversations', { title }));
    }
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
  if (props.invitesOnly)
    return (
      <ConversationSheet title={tr('Invite to Room')} onClose={props.onClose} busy={busy()}>
        <Scroll
          contentStyle={{ paddingBottom: 'env(safe-area-inset-bottom)' }}
          style={{ flex: 1 }}
          keyboardDismissMode="interactive"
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
          <RoomInvites
            rootId={rootId}
            sessionId={session().id}
            disabled={disabled()}
            work={invitations}
            standalone
          />
        </Scroll>
      </ConversationSheet>
    );

  return (
    <ConversationSheet title={tr('Room info')} onClose={props.onClose} busy={busy()}>
      <Scroll
        contentStyle={{ paddingBottom: 'env(safe-area-inset-bottom)' }}
        style={{ flex: 1 }}
        keyboardDismissMode="interactive"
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
              <InsetGroup variant="glass" elevated>
                <SettingSwitch
                  title={tr('Mute notifications')}
                  checked={room().muted === true}
                  disabled={disabled()}
                  change={(checked) => void toggleMuted(checked)}
                />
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
                      title={ownerDisplayName() || tr('You')}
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
                <Each of={activeMembers()} key={roomSeatId}>
                  {(member) => {
                    const label = () => memberName(member(), membersById());
                    const canRemove = () => removable(member());
                    const target = () => roomAvatarTargetForMember(member(), { guest: false });
                    const memberActions = (): MenuButtonItem[] => {
                      const items: MenuButtonItem[] = [
                        { id: 'rename', label: tr('Rename'), icon: 'pencil' },
                      ];
                      if (target()) {
                        items.push({ id: 'avatar', label: tr('Change avatar'), icon: 'camera' });
                        if (member().avatarId) {
                          items.push({
                            id: 'clear_avatar',
                            label: tr('Remove avatar'),
                            icon: 'trash',
                            destructive: true,
                          });
                        }
                      }
                      if (canRemove()) {
                        items.push({
                          id: 'remove',
                          label: tr('Remove'),
                          icon: 'minus.circle',
                          destructive: true,
                        });
                      }
                      return items;
                    };
                    return (
                      <GroupRow
                        variant="glass"
                        accessible={false}
                        leading={
                          <RoomAvatar
                            id={roomSeatId(member())}
                            name={label()}
                            rootId={rootId}
                            sessionId={session().id}
                            avatarId={member().avatarId}
                          />
                        }
                        title={label()}
                        onPress={
                          target()?.kind === 'member'
                            ? () => props.onOpenMember(member().sessionId)
                            : undefined
                        }
                        subtitle={[
                          activity(member()),
                          member().plan
                            ? tr('Last check {time}', {
                                time: formatMessageTime(member().plan!.checkedAt, Date.now(), {
                                  locale: currentLocale(),
                                }),
                              })
                            : null,
                          (member().sharedRooms?.length ?? 0) > 0
                            ? tr('{count, plural, one {Also in # room} other {Also in # rooms}}', {
                                count: member().sharedRooms!.length,
                              })
                            : null,
                          member().roleName,
                          member().backendLabel,
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                        divider
                        trailing={
                          canRemove() || target() !== null ? (
                            <MenuButton
                              title={label()}
                              accessibilityLabel={tr('More') + ' · ' + label()}
                              disabled={disabled()}
                              items={memberActions()}
                              onSelect={({ id }) => {
                                if (disabled()) return;
                                const t = target();
                                if (id === 'rename') void rename(member()).catch(report);
                                else if (id === 'avatar' && t) void uploadAvatar(t).catch(report);
                                else if (id === 'clear_avatar' && t)
                                  void clearAvatar(t).catch(report);
                                else if (id === 'remove' && canRemove())
                                  void remove(member()).catch(report);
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
                          ) : (
                            <ActionButton
                              title={tr('Rename')}
                              accessibilityLabel={tr('Rename') + ' · ' + label()}
                              compact
                              minHeight={44}
                              variant="glassQuiet"
                              disabled={disabled()}
                              onPress={() => void rename(member()).catch(report)}
                            />
                          )
                        }
                      />
                    );
                  }}
                </Each>
                <SearchField
                  placeholder={tr('Search chats')}
                  value={invite.query()}
                  onChange={invite.query.set}
                />
                <If when={invite.error()}>
                  <BannerNotice title={String(invite.error())} tone="destructive" />
                </If>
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
  standalone?: boolean;
}) {
  const { rootId, sessionId, work } = props;
  const expanded = signal(props.standalone ?? false);
  const mode = signal<'collaborate' | 'chat_only'>('collaborate');
  const usesPreset = signal<'1' | '10' | 'custom'>('1');
  const customUses = signal('');
  const rpc = settingsRpc(rootId, work.writeGeneration);
  const links = resource(
    () => expanded() && activeHostInfo(rootId)?.generation,
    () => rpc.query('agent', 'roomInvites', { sessionId }),
  );
  const copy = createTextCopy();
  const latest = signal<{ inviteId: string; uri: string } | undefined>(undefined);
  const parsedCustomUses = computed(() => parseRoomInviteMaxUses(customUses()));
  const resolvedMaxUses = () => {
    const preset = usesPreset();
    if (preset === '1') return 1;
    if (preset === '10') return 10;
    const parsed = parsedCustomUses();
    return parsed.ok ? parsed.value : null;
  };
  const customUsesError = () => {
    if (usesPreset() !== 'custom') return '';
    const parsed = parsedCustomUses();
    if (parsed.ok || parsed.reason === 'empty') return '';
    return parsed.reason === 'too_large'
      ? tr('Maximum is {max} uses.', { max: String(MAX_ROOM_INVITE_USES) })
      : tr('Enter a whole number between 1 and {max}.', { max: String(MAX_ROOM_INVITE_USES) });
  };
  const usesLabel = () => {
    const preset = usesPreset();
    if (preset === '1') return tr('Single use');
    if (preset === '10') return tr('Up to 10');
    const resolved = resolvedMaxUses();
    return resolved === null ? tr('Custom') : tr('{count} uses', { count: String(resolved) });
  };
  const modeItems = computed((): MenuButtonItem[] => [
    {
      id: 'collaborate',
      label: tr('Collaboration'),
      icon: mode() === 'collaborate' ? 'checkmark' : undefined,
    },
    {
      id: 'chat_only',
      label: tr('Chat only'),
      icon: mode() === 'chat_only' ? 'checkmark' : undefined,
    },
  ]);
  const usesItems = computed((): MenuButtonItem[] => [
    {
      id: '1',
      label: tr('Single use'),
      icon: usesPreset() === '1' ? 'checkmark' : undefined,
    },
    {
      id: '10',
      label: tr('Up to 10'),
      icon: usesPreset() === '10' ? 'checkmark' : undefined,
    },
    {
      id: 'custom',
      label: tr('Custom'),
      icon: usesPreset() === 'custom' ? 'checkmark' : undefined,
    },
  ]);
  const create = () => {
    const maxUses = resolvedMaxUses();
    if (maxUses === null) return;
    void work.run(async () => {
      const invite = await rpc.mutate('agent', 'createRoomInvite', {
        sessionId,
        mode: mode(),
        maxUses,
        expiresAtMs: Date.now() + 86_400_000,
      });
      if (!work.canWrite()) return;
      latest.set(invite);
      links.refetch();
      await copy(invite.uri, tr('Copied'));
    });
  };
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
      <If when={!props.standalone}>
        <GroupRow
          title={tr('Invite other computers')}
          variant="glass"
          chevron={!expanded()}
          disabled={props.disabled}
          onPress={() => expanded.update((open) => !open)}
        />
      </If>
      <If when={expanded()}>
        <If when={work.error()}>
          <BannerNotice tone="destructive" title={work.error()} />
        </If>
        <If when={links.error()}>
          <BannerNotice
            tone="destructive"
            title={String(links.error())}
            actionLabel={props.disabled || links.loading() ? undefined : tr('Retry')}
            onAction={() => links.refetch()}
          />
        </If>
        <MenuButton
          items={modeItems()}
          accessibilityLabel={tr('Permissions')}
          disabled={props.disabled}
          onSelect={({ id }) => {
            if (id === 'collaborate' || id === 'chat_only') mode.set(id);
          }}
        >
          <GroupRow
            variant="glass"
            title={tr('Permissions')}
            subtitle={mode() === 'chat_only' ? tr('Chat only') : tr('Collaboration')}
            chevron
            divider
          />
        </MenuButton>
        <MenuButton
          items={usesItems()}
          accessibilityLabel={tr('Uses')}
          disabled={props.disabled}
          onSelect={({ id }) => {
            if (id === '1' || id === '10' || id === 'custom') usesPreset.set(id);
          }}
        >
          <GroupRow variant="glass" title={tr('Uses')} subtitle={usesLabel()} chevron divider />
        </MenuButton>
        <If when={usesPreset() === 'custom'}>
          <View style={{ paddingHorizontal: 16, paddingVertical: 8, gap: 4 }}>
            <Input
              accessibilityLabel={tr('Custom uses')}
              placeholder={`1–${MAX_ROOM_INVITE_USES}`}
              keyboardType="number-pad"
              autoCorrect={platform.os === 'ios' ? false : undefined}
              value={customUses()}
              disabled={props.disabled}
              onChange={({ value }) => customUses.set(value)}
              style={{
                minHeight: spacing.rowMinHeight,
                ...type.body,
                fontVariant: platform.os === 'ios' ? ['tabular-nums'] : undefined,
                color: token('foreground'),
                placeholderColor: token('muted-foreground'),
                backgroundColor: 'transparent',
              }}
            />
            <If when={Boolean(customUsesError())}>
              <Text style={{ ...type.caption, color: token('destructive') }}>
                {customUsesError()}
              </Text>
            </If>
          </View>
          <GroupDivider inset={16} />
        </If>
        <GroupRow
          title={tr('Create and copy link')}
          subtitle={
            resolvedMaxUses() === 1
              ? tr('Single use · 24 hours')
              : tr('{uses} · 24 hours', { uses: usesLabel() })
          }
          tone="primary"
          disabled={props.disabled || links.loading() || resolvedMaxUses() === null}
          onPress={create}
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
  generation: () => number | undefined;
  avatarScope: string;
  link?: () => RoomLink | null;
  onClose(): void;
  onLeave(): void;
  onOpenMember(id: string): void;
}) {
  const { rootId, sessionId, membershipId, hostName, title } = props.room;
  const work = settingsWork(rootId, () => props.generation() !== undefined);
  const rpc = settingsRpc(rootId, work.writeGeneration, props.generation);
  const generation = props.generation;
  const state = resource(generation, () => rpc.query('agent', 'roomState', { sessionId }));
  const summary = computed(() => joinedRoomForMember(rootId, membershipId)?.room);
  const liveRoom = () => summary() ?? props.room;
  const exclusive = () => archivableGuestAgent(summary());
  const archiveAgent = signal<string>();
  const canManageAgent = () => liveRoom().mode === 'collaborate';
  const invite = roomInviteCandidates(() => (canManageAgent() ? rootId : undefined));
  const canMutate = () => !work.busy() && generation() !== undefined && !state.error();
  const baka = resource(
    () => (canManageAgent() ? generation() : undefined),
    async () => {
      const head = await rpc.query('agent', 'bakaOutbox', { limit: 0 });
      if (!head.sessionId) return null;
      let bakaTitle = tr('Local Baka');
      try {
        const meta = (await rpc.query('agent', 'sessionMetadata', { sessionIds: [head.sessionId] }))
          .sessions[0];
        if (meta?.title) bakaTitle = meta.title;
      } catch {
        // Keep fallback label.
      }
      return { id: head.sessionId, title: bakaTitle };
    },
  );
  const membersById = computed(
    () => new Map((state()?.members ?? []).map((member) => [roomMemberId(member), member])),
  );
  const activeMembers = computed(() =>
    (state()?.members ?? []).filter((member) => !member.unavailable && !member.archived),
  );
  const ownGuestAgent = computed(() =>
    (state()?.members ?? []).find((member) => {
      const guest = guestMember(member.sessionId);
      return guest?.[1] === 'guest_agent' && guest[2] === membershipId;
    }),
  );
  const agentChoices = computed((): MenuButtonItem[] => {
    const boundId = liveRoom().localSessionId;
    const localBaka = baka();
    const items: MenuButtonItem[] = [];
    if (localBaka) {
      items.push({
        id: localBaka.id,
        label: tr('Local Baka'),
        icon: boundId === localBaka.id ? 'checkmark' : 'sparkles',
      });
    }
    for (const candidate of invite.agents()) {
      if (
        candidate.archived ||
        candidate.incognito ||
        candidate.kind === 'room' ||
        candidate.id === localBaka?.id
      ) {
        continue;
      }
      items.push({
        id: candidate.id,
        label: [candidate.title || candidate.id, candidate.homeRoomTitle]
          .filter(Boolean)
          .join(' · '),
        icon: boundId === candidate.id ? 'checkmark' : 'bubble.left',
      });
    }
    return items;
  });
  const bindAgent = (targetSessionId: string) => {
    if (!canManageAgent() || !canMutate()) return;
    return work.run(async () => {
      const localBaka = baka();
      const sessionTitle =
        localBaka?.id === targetSessionId
          ? localBaka.title
          : invite.agents().find((s) => s.id === targetSessionId)?.title || targetSessionId;
      const currentAgentTitle = ownGuestAgent()?.title;
      const defaultName = currentAgentTitle || sessionTitle;
      const { action, value } = await AlertDialog.show({
        title: tr('Agent display name'),
        input: { defaultValue: defaultName, placeholder: sessionTitle },
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'save', label: tr('Save') },
        ],
      });
      if (action !== 'save' || !work.canWrite()) return;
      const customTitle = value?.trim() || '';
      await rpc.mutate('agent', 'roomManage', {
        sessionId,
        action: {
          kind: 'set_guest_agent',
          localSessionId: targetSessionId,
          ...(customTitle ? { agentTitle: customTitle } : {}),
        },
      });
      if (!work.canWrite()) return;
      state.refetch();
      void refreshJoinedRooms(rootId);
    });
  };
  const unbindAgent = () => {
    const current = ownGuestAgent();
    if (!canManageAgent() || !canMutate() || !current) return;
    return work.run(async () => {
      const { action } = await AlertDialog.show({
        title: tr('Unbind {name}?', { name: current.title }),
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'unbind', label: tr('Unbind Agent'), role: 'destructive' },
        ],
      });
      if (action !== 'unbind' || !work.canWrite()) return;
      await rpc.mutate('agent', 'roomManage', {
        sessionId,
        action: {
          kind: 'set_guest_agent',
          localSessionId: null,
        },
      });
      if (!work.canWrite()) return;
      state.refetch();
      void refreshJoinedRooms(rootId);
    });
  };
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
      if (!work.canWrite()) return;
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
      if (!work.canWrite()) return;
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
      if (!work.canWrite()) return;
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
      await rpc.mutate('agent', 'leaveRoom', {
        sessionId,
        ...(archiveAgent() && archiveAgent() === exclusive() && { archiveAgent: true }),
      });
      if (!work.canWrite()) return;
      void refreshJoinedRooms(rootId);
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
          {() => (
            <InsetGroup elevated header={tr('Room members')}>
              <Each of={activeMembers()} key={roomSeatId}>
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
                          id={roomSeatId(member())}
                          name={displayTitle()}
                          rootId={rootId}
                          sessionId={sessionId}
                          scope={props.avatarScope}
                          generation={props.generation}
                          avatarId={member().avatarId}
                        />
                      }
                      title={displayTitle()}
                      onPress={
                        member() === ownGuestAgent() && liveRoom().localSessionId
                          ? () => props.onOpenMember(liveRoom().localSessionId!)
                          : undefined
                      }
                      subtitle={
                        member() === ownGuestAgent() && summary()?.activity === 'waiting'
                          ? tr('Waiting for your response')
                          : (guestLabel(member().sessionId) ??
                            (member().sessionId === 'human' ? tr('Room owner') : tr('Agent')))
                      }
                      trailing={
                        !canEditOwn() ? undefined : (
                          <MenuButton
                            title={label()}
                            accessibilityLabel={tr('More') + ' · ' + label()}
                            disabled={!canMutate()}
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
                      divider={canManageAgent() || index() + 1 < activeMembers().length}
                    />
                  );
                }}
              </Each>
              <If when={canManageAgent()}>
                <SearchField
                  placeholder={tr('Search chats')}
                  value={invite.query()}
                  onChange={invite.query.set}
                />
                <If when={invite.error()}>
                  <BannerNotice title={String(invite.error())} tone="destructive" />
                </If>
                <If
                  when={ownGuestAgent()}
                  else={
                    <MenuButton
                      items={agentChoices()}
                      accessibilityLabel={tr('Add my Agent')}
                      disabled={!canMutate() || !agentChoices().length}
                      onSelect={({ id }) => void bindAgent(id)}
                    >
                      <GroupRow
                        title={
                          agentChoices().length ? tr('Add my Agent') : tr('No agents available')
                        }
                        chevron
                      />
                    </MenuButton>
                  }
                >
                  {(agent) => (
                    <>
                      <MenuButton
                        items={agentChoices()}
                        accessibilityLabel={tr('Change Agent')}
                        disabled={!canMutate() || !agentChoices().length}
                        onSelect={({ id }) => void bindAgent(id)}
                      >
                        <GroupRow
                          title={tr('Change Agent')}
                          subtitle={agent().title}
                          chevron
                          divider
                        />
                      </MenuButton>
                      <GroupRow
                        tone="destructive"
                        title={tr('Unbind Agent')}
                        disabled={!canMutate()}
                        onPress={() => void unbindAgent()}
                      />
                    </>
                  )}
                </If>
              </If>
            </InsetGroup>
          )}
        </If>
        <InsetGroup elevated>
          <If when={exclusive()}>
            {(id) => (
              <SettingSwitch
                title={tr('Also archive this agent')}
                checked={archiveAgent() === id()}
                disabled={work.busy()}
                change={(checked) => archiveAgent.set(checked ? id() : undefined)}
                divider
              />
            )}
          </If>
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
