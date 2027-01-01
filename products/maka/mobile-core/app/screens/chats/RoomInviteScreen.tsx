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

import {
  computed,
  effect,
  platform,
  resource,
  safeAreaInsets,
  Scroll,
  signal,
  token,
  View,
} from 'nsh';
import { Input, NavPage } from 'nsh/base';
import { hasAgentEndpoint } from '../../bridge';
import { tr } from '../../locale';
import { activeHostInfo, hostById, hostStatusText, savedHosts } from '../../state/hostPool';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupRow, Icon, InsetGroup, ScreenHeader } from '../../ui';
import { SettingChoice, SettingSwitch } from '../settings/SettingsForm';
import { workspaceOptions } from './NewChatSheet';
import { createHostSession, refreshJoinedRooms, type JoinedRoom } from '../../state/sessions';
import {
  defaultInviteComputer,
  roomComputer,
  roomInviteAction,
  type RoomComputer,
} from '../../state/roomInvite';
import { OfflineComputer } from '../settings/ComputerContext';

type Invitation = {
  uri: string;
  active(): boolean;
  open(room: JoinedRoom, computer: RoomComputer): void;
};

export function RoomInviteScreen(props: Invitation & { back(): void }) {
  const insets = safeAreaInsets();
  const implicit = defaultInviteComputer(savedHosts());
  const selected = signal(implicit);
  const busy = signal(false);
  const verified = computed(() => {
    const choice = selected();
    if (!choice) return;
    const host = hostById(choice.rootId);
    const connection = activeHostInfo(choice.rootId);
    if (host && choice.matches(host, connection?.generation)) return { host, connection };
  });
  const target = computed(() => {
    const current = verified();
    if (!current || !props.active() || (selected() === implicit && savedHosts().length !== 1))
      return [];
    const { host, connection } = current;
    if (connection && !hasAgentEndpoint(connection)) return [];
    return [
      {
        rootId: host.rootId,
        hostName: host.hostName,
        generation: connection?.generation,
        computer: selected()!,
      },
    ];
  });
  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Join Room')}
      headerBackVisible={!busy()}
      popOnBack={!busy()}
      hidesBottomBarWhenPushed
      header={<ScreenHeader title={tr('Join Room')} onBack={busy() ? undefined : props.back} />}
    >
      <Scroll
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        contentStyle={{ paddingTop: 16, paddingBottom: insets().bottom + 16 }}
        keyboardDismissMode="interactive"
        keyboardShouldPersistTaps="handled"
      >
        <InsetGroup
          header={tr('Join from')}
          footer={
            selected() && !verified() && savedHosts().length
              ? tr('The computer’s identity changed. Choose again to preview the invitation.')
              : undefined
          }
        >
          <If when={!savedHosts().length}>
            <GroupRow title={tr('Connect a computer to join a Room.')} />
          </If>
          <Each of={savedHosts()} key={(host) => host.rootId}>
            {(host, index) => {
              const rootId = host().rootId;
              const choice = computed(() => {
                const connection = activeHostInfo(rootId);
                if (connection && !hasAgentEndpoint(connection)) return;
                return roomComputer(host(), connection?.generation);
              });
              const checked = () => target()[0]?.rootId === rootId;
              return (
                <GroupRow
                  title={host().hostName}
                  subtitle={
                    rootId.slice(0, 8) +
                    ' · ' +
                    (choice() ? hostStatusText(rootId) : tr('Unavailable'))
                  }
                  selected={checked()}
                  trailing={
                    <If when={checked()}>
                      <Icon name="check" size={18} color={token('primary')} />
                    </If>
                  }
                  disabled={busy() || !choice()}
                  divider={index() + 1 < savedHosts().length}
                  onPress={() => selected.set(choice())}
                />
              );
            }}
          </Each>
        </InsetGroup>
        <Each
          of={target()}
          key={(host) => JSON.stringify([host.rootId, host.generation, host.computer.scope])}
        >
          {(host) => {
            const { rootId, generation, computer } = host();
            return (
              <If
                when={generation !== undefined}
                else={<OfflineComputer rootId={rootId} source={host().hostName} />}
              >
                <InvitationPreview
                  rootId={rootId}
                  computer={computer}
                  generation={generation!}
                  uri={props.uri}
                  active={() =>
                    target().some(
                      (current) =>
                        current.rootId === rootId &&
                        current.generation === generation &&
                        current.computer.scope === computer.scope,
                    )
                  }
                  open={props.open}
                  busy={busy.set}
                />
              </If>
            );
          }}
        </Each>
      </Scroll>
    </NavPage>
  );
}

function InvitationPreview(
  props: Invitation & {
    rootId: string;
    computer: RoomComputer;
    generation: number;
    busy(value: boolean): void;
  },
) {
  const { uri, rootId, computer } = props;
  const name = signal('');
  const work = settingsWork(rootId, props.active);
  const rpc = settingsRpc(rootId, work.writeGeneration, () =>
    props.active() ? props.generation : undefined,
  );
  const preview = resource(() => rpc.query('agent', 'previewRoomInvite', { uri }));
  const action = () => roomInviteAction(preview(), name());
  const withAgent = signal(false);
  const workspaceId = signal('');
  const workspaces = resource(
    () => withAgent() && props.active(),
    () => workspaceOptions(rootId, props.active),
  );
  const workspace = () => workspaces()?.find((item) => item.id === workspaceId());
  const created = signal<string>();
  const canConfirm = () =>
    action() === 'refresh' || (action() === 'confirm' && (!withAgent() || !!workspace()));
  effect(() => {
    const room = preview();
    if (!room?.sessionId || !room.membershipId || !props.active() || action() !== 'open') return;
    props.open(
      {
        rootId,
        title: room.title,
        hostName: room.hostName,
        mode: room.mode,
        sessionId: room.sessionId,
        membershipId: room.membershipId,
      },
      computer,
    );
  });
  const join = async () => {
    const room = preview();
    if (!room || !canConfirm() || work.busy()) return;
    props.busy(true);
    try {
      await work.run(async () => {
        if (withAgent() && !created()) {
          const agent = await createHostSession({
            rootId,
            generation: props.generation,
            kind: 'agent',
            title: room.title,
            automaticTitle: false,
            workspace: workspace()!.selection,
            guestAgent: true,
          });
          if (!work.canWrite()) return;
          created.set(agent.session.id);
        }
        const joined = await rpc.mutate('agent', 'joinRoom', {
          uri,
          ...(created() && { sessionId: created(), newAgent: true }),
          name: name().trim() || room.hostName || 'iOS',
        });
        if (computer.matches(hostById(rootId), activeHostInfo(rootId)?.generation))
          void refreshJoinedRooms(rootId);
        if (work.canWrite()) {
          props.open(
            {
              rootId,
              title: room.title,
              hostName: room.hostName,
              mode: room.mode,
              ...joined,
            },
            computer,
          );
        }
      });
    } finally {
      props.busy(false);
    }
  };
  return (
    <View>
      <If when={preview.state() === 'pending'}>
        <InsetGroup>
          <GroupRow title={tr('Loading…')} />
        </InsetGroup>
      </If>
      <If when={preview.error()}>
        <BannerNotice
          tone="destructive"
          title={String(preview.error())}
          actionLabel={tr('Retry')}
          onAction={preview.refetch}
        />
      </If>
      <If when={preview.state() === 'ready' ? preview() : undefined}>
        {(room) => (
          <View>
            <InsetGroup header={tr('Room')} footer={tr('Only this Room is shared.')}>
              <GroupRow
                title={room().title}
                subtitle={[
                  room().hostName,
                  room().mode === 'chat_only' ? tr('Chat only') : tr('Collaboration'),
                  room().directOnly && tr('Private network only'),
                ]
                  .filter(Boolean)
                  .join(' · ')}
              />
            </InsetGroup>
            <If when={!room().sessionId}>
              <InsetGroup header={tr('Name')}>
                <View
                  style={{ paddingHorizontal: 16, paddingVertical: platform.os === 'ios' ? 0 : 10 }}
                >
                  <Input
                    accessibilityLabel={tr('Name')}
                    value={name()}
                    returnKeyType={platform.os === 'ios' ? 'done' : undefined}
                    style={
                      platform.os === 'ios'
                        ? {
                            ...type.body,
                            minHeight: spacing.rowMinHeight,
                            color: token('foreground'),
                          }
                        : undefined
                    }
                    disabled={work.busy()}
                    onChange={({ value }) => name.set(value)}
                  />
                </View>
              </InsetGroup>
            </If>
            <If when={!room().sessionId && room().mode === 'collaborate'}>
              <InsetGroup
                footer={withAgent() ? tr('This agent will run with full access.') : undefined}
              >
                <SettingSwitch
                  title={tr('Create a new agent')}
                  checked={withAgent()}
                  change={withAgent.set}
                  disabled={work.busy() || !!created()}
                  divider={withAgent()}
                />
                <If when={withAgent()}>
                  <If when={workspaces.error()}>
                    <BannerNotice tone="destructive" title={String(workspaces.error())} />
                  </If>
                  <SettingChoice
                    title={tr('Workspace')}
                    value={workspaceId()}
                    options={(workspaces() ?? []).map(({ id, label, subtitle }) => ({
                      id,
                      label: label + ' · ' + subtitle,
                    }))}
                    multiline
                    disabled={work.busy() || !!created() || !workspaces()?.length}
                    change={workspaceId.set}
                  />
                  <If when={workspaces.state() === 'ready' && !workspaces()?.length}>
                    <GroupRow title={tr('Workspace required')} />
                  </If>
                </If>
              </InsetGroup>
            </If>
            <If when={work.error()}>
              <BannerNotice tone="destructive" title={work.error()} />
            </If>
            <View style={{ paddingHorizontal: spacing.pageX }}>
              <ActionButton
                title={action() === 'refresh' ? tr('Reconnect') : tr('Join Room')}
                disabled={!canConfirm() || work.busy()}
                onPress={() => void join()}
              />
            </View>
          </View>
        )}
      </If>
    </View>
  );
}
