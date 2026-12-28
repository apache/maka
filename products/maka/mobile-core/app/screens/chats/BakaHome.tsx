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

import { cleanup, computed, effect, Scroll, signal, token, untracked } from 'nsh';
import { NavPage } from 'nsh/base';
import { hasAgentEndpoint } from '../../bridge';
import { tr } from '../../locale';
import {
  activeHostInfo,
  connectSavedHost,
  hostById,
  hostConnectionState,
  hostStatusKind,
  hostStatusText,
  manualHostConnection,
  openAddComputerFlow,
  retryDisconnectedHosts,
  savedHosts,
} from '../../state/hostPool';
import { openHostBaka, type ScopedSession } from '../../state/sessions';
import { EmptyState, GroupRow, InsetGroup, StatusDot } from '../../ui';

export function BakaHome(props: {
  rootId?: string;
  active: () => boolean;
  choose: (rootId: string) => void;
  open: (item: ScopedSession) => void;
  pending: () => void;
}) {
  const root = computed(() => {
    if (props.rootId && hostById(props.rootId)) return props.rootId;
    const hosts = savedHosts();
    return hosts.length === 1 ? hosts[0]!.rootId : undefined;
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
  const select = (id: string) => {
    const state = hostConnectionState(id);
    if (state.status === 'offline' || state.status === 'error') {
      if (hostById(id)?.mirrored && !manualHostConnection(id)) retryDisconnectedHosts(id);
      else void connectSavedHost(id);
    }
    if (id !== root()) props.choose(id);
    else retry.update((n) => n + 1);
  };
  return (
    <NavPage
      title="Baka"
      headerLargeTitle
      headerTransparent
      headerBackgroundOnScroll
      ios={{
        headerRightItems: [
          { key: 'pending', symbol: 'tray', label: tr('Pending'), onPress: props.pending },
        ],
      }}
      style={{ flex: 1, backgroundColor: token('grouped-bg') }}
    >
      <Scroll style={{ flex: 1 }} contentStyle={{ paddingVertical: 16 }}>
        <If
          when={savedHosts().length > 0}
          else={
            <EmptyState
              icon="baka"
              title="Baka"
              actionTitle={tr('Add Computer')}
              onAction={openAddComputerFlow}
            />
          }
        >
          <InsetGroup header={tr('Computer')}>
            <Each of={savedHosts()} key={(host) => host.rootId}>
              {(host, index) => {
                const id = host().rootId;
                const unavailable = () => {
                  const info = activeHostInfo(id);
                  return !!info && !hasAgentEndpoint(info);
                };
                const opening = () => root() === id && generation() !== undefined && !failed();
                return (
                  <GroupRow
                    title={host().hostName}
                    leading={<StatusDot kind={hostStatusKind(id)} />}
                    subtitle={
                      unavailable()
                        ? tr(
                            'This computer is connected, and Agent conversations are not enabled on it.',
                          )
                        : opening()
                          ? tr('Loading…')
                          : root() === id && failed() && activeHostInfo(id)
                            ? tr('Could not open the conversation.')
                            : hostStatusText(id)
                    }
                    disabled={
                      unavailable() || opening() || hostConnectionState(id).status === 'connecting'
                    }
                    divider={index() < savedHosts().length - 1}
                    chevron
                    onPress={() => select(id)}
                  />
                );
              }}
            </Each>
          </InsetGroup>
        </If>
      </Scroll>
    </NavPage>
  );
}
