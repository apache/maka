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

import { cleanup, host as shell, mount, signal, Text, View } from 'nsh';
import type { UiHost } from '../../../../../packages/plugin-sdk/src/workbench';
import { createHost, HostProvider, type Host } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { openRoomJoin } from '../../app/roomInviteNavigation';
import { RoomJoin } from '../../app/RoomJoin';
import type { RootInfo } from '../../app/scopedRoots';

const BASE_ROOTS: readonly RootInfo[] = [
  {
    rootId: 'r_local',
    name: 'Mac Studio',
    kind: 'local',
    connected: true,
    state: 'local',
    hostFs: true,
    wslDistro: null,
  },
  {
    rootId: 'r_win',
    name: 'Windows Workstation',
    kind: 'remote',
    connected: true,
    state: 'direct',
    hostFs: false,
    wslDistro: null,
  },
  {
    rootId: 'r_linux',
    name: 'Linux Server',
    kind: 'remote',
    connected: false,
    state: 'offline',
    hostFs: false,
    wslDistro: null,
  },
  {
    rootId: 'r_reconn',
    name: 'Ubuntu Dev',
    kind: 'remote',
    connected: false,
    state: 'reconnecting',
    hostFs: false,
    wslDistro: null,
  },
];

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const roots = signal<readonly RootInfo[]>(BASE_ROOTS);
  const activeRootId = signal('r_local');
  const localRootId = signal('r_local');
  const status = signal('idle');
  let slowPreviewResolve: (() => void) | null = null;

  const makeHost = (rootId: string): Host =>
    createHost({
      rootId,
      async query(endpoint: string, method: string, input?: Record<string, unknown>) {
        if (endpoint === 'agent' && method === 'previewRoomInvite') {
          const uri = String(input?.uri ?? '');
          if (uri === 'maka://room-invite/already-joined-refresh') {
            return {
              title: 'Switched Relay Room',
              hostName: 'Alice Host',
              mode: 'collaborate',
              sessionId: 'maka://root/home/session/room_switched',
              membershipId: 'mem_switched',
              needsRouteRefresh: true,
            };
          }
          if (uri === 'maka://room-invite/already-joined-fresh') {
            return {
              title: 'Healthy Room',
              hostName: 'Alice Host',
              mode: 'collaborate',
              sessionId: 'maka://root/home/session/room_healthy',
              membershipId: 'mem_healthy',
              needsRouteRefresh: false,
            };
          }
          if (rootId === 'r_local') {
            await new Promise<void>((resolve) => {
              slowPreviewResolve = resolve;
            });
          }
          return {
            title: `Design Review (${rootId})`,
            hostName: 'Alice Host',
            mode: 'collaborate',
            sessionId: null,
            membershipId: null,
          };
        }
        if (endpoint === 'agent' && method === 'botOutbox') {
          return { sessionId: 'bot_1', items: [] };
        }
        if (endpoint === 'agent' && method === 'listRoles') {
          return { roles: [] };
        }
        if (endpoint === 'agent' && method === 'directories') {
          return {
            current: { name: 'work', path: 'C:/work' },
            directories: [],
            next: null,
          };
        }
        return {};
      },
      async control(method: string, input?: Record<string, unknown>) {
        if (method === 'joinRoom') {
          const uri = String(input?.uri ?? '');
          const refreshed = uri === 'maka://room-invite/already-joined-refresh';
          const sessionId = refreshed
            ? 'maka://root/home/session/room_switched'
            : 'maka://root/home/session/room_1';
          status.set(`joined:${rootId}:${String(input?.sessionId ?? 'none')}`);
          return {
            operationId: 'op_join_1',
            reply: {
              receipt: {
                kind: 'recorded',
                outcome: {
                  kind: 'returned',
                  result: {
                    kind: 'success',
                    value: {
                      sessionId,
                      membershipId: refreshed ? 'mem_switched' : 'mem_1',
                    },
                  },
                },
              },
            },
          };
        }
        return { reply: { ok: true } };
      },
      subscribe() {
        return () => {};
      },
    } as unknown as UiHost);

  const off = shell.on('fixture-cmd', (cmd: unknown) => {
    switch (String(cmd)) {
      case 'open-multi':
        localRootId.set('r_local');
        activeRootId.set('r_local');
        roots.set(BASE_ROOTS);
        openRoomJoin('');
        break;
      case 'drop-win':
        roots.set(
          roots().map((r) =>
            r.rootId === 'r_win' ? { ...r, connected: false, state: 'reconnecting' } : r,
          ),
        );
        break;
      case 'bring-win':
        roots.set(
          roots().map((r) =>
            r.rootId === 'r_win' ? { ...r, connected: true, state: 'direct' } : r,
          ),
        );
        break;
      case 'shrink-local':
        roots.set([BASE_ROOTS[0]!]);
        break;
      case 'release-slow':
        slowPreviewResolve?.();
        slowPreviewResolve = null;
        break;
      case 'open-web-empty':
        localRootId.set('');
        activeRootId.set('');
        roots.set([]);
        openRoomJoin('');
        break;
      case 'web-roots-arrive':
        roots.set([BASE_ROOTS[2]!, BASE_ROOTS[1]!]);
        break;
      case 'open-refresh-invite':
        localRootId.set('r_local');
        activeRootId.set('r_win');
        roots.set(BASE_ROOTS);
        openRoomJoin('maka://room-invite/already-joined-refresh');
        break;
      case 'open-fresh-invite':
        localRootId.set('r_local');
        activeRootId.set('r_win');
        roots.set(BASE_ROOTS);
        openRoomJoin('maka://room-invite/already-joined-fresh');
        break;
    }
  });
  cleanup(() => off());

  const localHost = makeHost('r_local');

  return (
    <HostProvider value={localHost}>
      <View style={{ flex: 1, padding: 12, gap: 8 }}>
        <Text testID="status">{status()}</Text>
        <RoomJoin
          roots={roots}
          activeRootId={activeRootId}
          localRootId={localRootId()}
          initialWorkspace={(id) => (id === 'r_win' ? 'C:/work' : '/Users/dev/work')}
          resolveHost={async (id) => {
            status.set(`resolved:${id}`);
            return makeHost(id);
          }}
          open={async (id, sessionId) => {
            const prev = status();
            status.set(`${prev}|opened:${id}:${sessionId}`);
            return true;
          }}
        />
      </View>
    </HostProvider>
  );
}

mount(Fixture);
