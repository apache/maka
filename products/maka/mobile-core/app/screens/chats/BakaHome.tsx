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

import { cleanup, computed, effect, Text, View, signal, token, untracked } from 'nsh';
import { NavPage, MenuButton } from 'nsh/base';
import { hasAgentEndpoint } from '../../bridge';
import { tr } from '../../locale';
import {
  activeHostInfo,
  connectSavedHost,
  hostById,
  hostConnectionState,
  hostStatusText,
  manualHostConnection,
  openAddComputerFlow,
  retryDisconnectedHosts,
  savedHosts,
} from '../../state/hostPool';
import { openHostBaka, type ScopedSession } from '../../state/sessions';
import { totalPendingCount } from '../../state/inbox';
import { type } from '../../theme/tokens';
import { EmptyState, Icon } from '../../ui';

export function chatsButton(onPress: () => void) {
  return { key: 'chats', symbol: 'bubble.left.and.bubble.right', label: tr('Chats'), onPress };
}

export function pendingButton(onPress: () => void) {
  const count = totalPendingCount();
  return {
    key: 'pending',
    symbol: count ? 'tray.full.fill' : 'tray',
    label: count ? tr('Pending') + ' (' + count + ')' : tr('Pending'),
    onPress,
  };
}

export function BakaTitle(props: {
  rootId: string;
  status?: string | null;
  choose: (id: string) => void;
}) {
  const name = () => hostById(props.rootId)?.hostName ?? 'Baka';
  return (
    <MenuButton
      title={tr('Computer')}
      accessibilityLabel={tr('Computer: {name}', { name: name() })}
      items={[
        ...savedHosts().map((host) => ({
          id: host.rootId,
          label: host.hostName,
          subtitle: hostStatusText(host.rootId),
          checked: props.rootId === host.rootId,
          singleSelection: true,
        })),
        { id: 'add', label: tr('Add Computer'), icon: 'plus' },
      ]}
      onSelect={({ id }) => {
        if (id === 'add') openAddComputerFlow();
        else if (id !== props.rootId && hostById(id)) props.choose(id);
      }}
    >
      <View style={{ minHeight: 44, justifyContent: 'center', alignItems: 'center' }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
          <Icon name="baka" size={21} color={token('glass-foreground')} />
          <Text
            style={{
              ...type.headline,
              color: token('glass-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
              flexShrink: 1,
            }}
          >
            {name()}
          </Text>
          <Icon name="chevronDown" size={14} color={token('glass-muted')} />
        </View>
        <If when={props.status}>
          <Text style={{ ...type.caption, color: token('glass-muted'), numberOfLines: 1 }}>
            {props.status}
          </Text>
        </If>
      </View>
    </MenuButton>
  );
}

export function BakaHome(props: {
  rootId?: string;
  active: () => boolean;
  choose: (rootId: string) => void;
  open: (item: ScopedSession) => void;
  pending: () => void;
  chats: () => void;
}) {
  const root = computed(() => {
    if (props.rootId && hostById(props.rootId)) return props.rootId;
    const hosts = savedHosts();
    return (hosts.find((h) => hasAgentEndpoint(activeHostInfo(h.rootId))) ?? hosts[0])?.rootId;
  });
  const generation = computed(() => {
    const id = root();
    const info = id && activeHostInfo(id);
    return info && hasAgentEndpoint(info) ? info.generation : undefined;
  });
  const failed = signal(false);
  const retry = signal(0);
  const active = computed(props.active);
  effect(() => {
    const id = root();
    const epoch = generation();
    retry();
    if (!active() || !id || epoch === undefined) return;
    let current = true;
    cleanup(() => {
      current = false;
    });
    failed.set(false);
    const request = untracked(() => openHostBaka(id, hostById(id)!.hostName, epoch));
    request.then(
      (item) => {
        if (current && props.active() && generation() === epoch && root() === id) props.open(item);
      },
      (cause) => {
        if (!current) return;
        console.warn('Could not open Baka', cause);
        failed.set(true);
      },
    );
  });
  const retryOpening = () => {
    const id = root();
    if (!id) return openAddComputerFlow();
    if (generation() !== undefined) retry.update((n) => n + 1);
    else if (hostById(id)?.mirrored && !manualHostConnection(id)) retryDisconnectedHosts(id);
    else void connectSavedHost(id);
  };
  const unavailable = () => !!activeHostInfo(root() ?? '') && generation() === undefined;
  const opening = () => !failed() && generation() !== undefined;
  return (
    <NavPage
      title="Baka"
      animation="none"
      headerTitle={
        savedHosts().length > 1 && root() ? (
          <BakaTitle rootId={root()!} choose={props.choose} />
        ) : undefined
      }
      ios={{
        headerLeftItems: [chatsButton(props.chats)],
        headerRightItems: [pendingButton(props.pending)],
      }}
      style={{ flex: 1, backgroundColor: token('canvas') }}
    >
      <View style={{ flex: 1, justifyContent: 'center' }}>
        <EmptyState
          icon="baka"
          title={root() ? hostById(root()!)!.hostName : 'Baka'}
          subtitle={
            !root()
              ? undefined
              : unavailable()
                ? tr('This computer is connected, and Agent conversations are not enabled on it.')
                : opening()
                  ? tr('Loading…')
                  : failed() && generation() !== undefined
                    ? tr('Could not open the conversation.')
                    : hostStatusText(root()!)
          }
          actionTitle={
            !root()
              ? tr('Add Computer')
              : unavailable() || opening() || hostConnectionState(root()!).status === 'connecting'
                ? undefined
                : failed()
                  ? tr('Retry')
                  : tr('Reconnect')
          }
          onAction={retryOpening}
        />
      </View>
    </NavPage>
  );
}
