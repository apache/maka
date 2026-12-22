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

import { computed, effect, resource, safeAreaInsets, Scroll, signal, token, View } from 'nsh';
import { Input, NavPage } from 'nsh/base';
import { hasAgentEndpoint } from '../../bridge';
import { tr } from '../../locale';
import { activeHostInfo, hostStatusText, savedHosts } from '../../state/hostPool';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import { spacing } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupRow, Icon, InsetGroup, ScreenHeader } from '../../ui';
import { refreshJoinedRooms, type JoinedRoom } from '../../state/sessions';

type Invitation = {
  uri: string;
  active(): boolean;
  open(room: JoinedRoom): void;
};

export function RoomInviteScreen(props: Invitation & { back(): void }) {
  const insets = safeAreaInsets();
  const selected = signal(savedHosts().length === 1 ? savedHosts()[0].rootId : undefined);
  const busy = signal(false);
  const target = computed(() => {
    const rootId = selected();
    const host = rootId && activeHostInfo(rootId);
    return host && hasAgentEndpoint(host) && props.active() ? [host] : [];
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
        <InsetGroup header={tr('Join from')}>
          <If when={!savedHosts().length}>
            <GroupRow title={tr('Connect a computer to join a Room.')} />
          </If>
          <Each of={savedHosts()} key={(host) => host.rootId}>
            {(host, index) => (
              <GroupRow
                title={host().hostName}
                subtitle={host().rootId.slice(0, 8) + ' · ' + hostStatusText(host().rootId)}
                selected={selected() === host().rootId}
                trailing={
                  <If when={selected() === host().rootId}>
                    <Icon name="check" size={18} color={token('primary')} />
                  </If>
                }
                disabled={busy() || !hasAgentEndpoint(activeHostInfo(host().rootId))}
                divider={index() + 1 < savedHosts().length}
                onPress={() => selected.set(host().rootId)}
              />
            )}
          </Each>
        </InsetGroup>
        <Each of={target()} key={(host) => host.rootId + ':' + host.generation}>
          {(host) => (
            <InvitationPreview
              rootId={host().rootId}
              uri={props.uri}
              active={props.active}
              open={props.open}
              busy={busy.set}
            />
          )}
        </Each>
      </Scroll>
    </NavPage>
  );
}

function InvitationPreview(props: Invitation & { rootId: string; busy(value: boolean): void }) {
  const { uri, rootId } = props;
  const name = signal('');
  const work = settingsWork(rootId, props.active);
  const rpc = settingsRpc(rootId, work.writeGeneration);
  const preview = resource(() => rpc.query('agent', 'previewRoomInvite', { uri }));
  let routeRefreshStarted = false;
  effect(() => {
    const room = preview();
    if (!room?.sessionId || !room.membershipId || !props.active()) return;
    if (room.needsRouteRefresh) {
      if (routeRefreshStarted) return;
      routeRefreshStarted = true;
      props.busy(true);
      void work
        .run(async () => {
          const joined = await rpc.mutate('agent', 'joinRoom', {
            uri,
            name: name().trim() || room.hostName || 'iOS',
          });
          void refreshJoinedRooms(rootId);
          if (work.canWrite())
            props.open({
              rootId,
              title: room.title,
              hostName: room.hostName,
              mode: room.mode,
              ...joined,
            });
        })
        .finally(() => {
          props.busy(false);
        });
      return;
    }
    props.open({
      rootId,
      title: room.title,
      hostName: room.hostName,
      mode: room.mode,
      sessionId: room.sessionId,
      membershipId: room.membershipId,
    });
  });
  const join = async () => {
    const room = preview();
    if (!room || !name().trim()) return;
    props.busy(true);
    await work.run(async () => {
      const joined = await rpc.mutate('agent', 'joinRoom', { uri, name: name().trim() });
      void refreshJoinedRooms(rootId);
      if (work.canWrite())
        props.open({
          rootId,
          title: room.title,
          hostName: room.hostName,
          mode: room.mode,
          ...joined,
        });
    });
    props.busy(false);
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
            <InsetGroup header={tr('Name')}>
              <View style={{ paddingHorizontal: 16, paddingVertical: 10 }}>
                <Input
                  accessibilityLabel={tr('Name')}
                  value={name()}
                  disabled={work.busy()}
                  onChange={({ value }) => name.set(value)}
                />
              </View>
            </InsetGroup>
            <If when={work.error()}>
              <BannerNotice tone="destructive" title={work.error()} />
            </If>
            <View style={{ paddingHorizontal: spacing.pageX }}>
              <ActionButton
                title={tr('Join Room')}
                disabled={!name().trim() || work.busy() || !!room().sessionId}
                onPress={() => void join()}
              />
            </View>
          </View>
        )}
      </If>
    </View>
  );
}
