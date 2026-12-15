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

import { Text, View, type JSX } from 'nsh';
import {
  roomWorkspaceView,
  type RoomWorkspaceInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { createRoomWorkspace } from '../../app/RoomWorkspace';
import type { Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

const sessions = ['a', 'b'].map((id) => ({
  id: `room-${id}`,
  kind: 'room',
  title: `Room ${id.toUpperCase()}`,
  revision: 1,
  workspace: { path: '/workspace' },
  members: [],
}));
const host = {
  async query(_endpoint: string, method: string, input: { sessionId?: string }) {
    if (method === 'observe') return { session: sessions.find(({ id }) => id === input.sessionId) };
    if (method === 'projects') return { kind: 'projects', revision: '1', projects: [], next: null };
    throw new Error(`Unexpected query ${method}`);
  },
  async subscribe(_endpoint: string, method: string) {
    if (method !== 'catalog') throw new Error(`Unexpected subscription ${method}`);
    let first = true;
    return {
      next: () => {
        if (!first) return new Promise(() => {});
        first = false;
        return Promise.resolve({
          revision: '1',
          sessions,
          before: null,
          after: null,
          needsYouCount: 0,
        });
      },
      async close() {},
    };
  },
} as unknown as Host;

export function activate() {
  installWorkbenchLocaleCatalog();
  return {
    exports: {
      rooms: {
        kind: 'view',
        contract: roomWorkspaceView.id,
        render({ input }: { input: RoomWorkspaceInput<JSX.Element> }) {
          const rooms = createRoomWorkspace({
            host,
            selected: input.sessionId,
            selectRoom: input.selectRoom,
            agentSession: input.agentSessionId,
            active: input.active,
            visible: input.visible,
            foreground: () => true,
            browser: () => ({
              navigationDocked: true,
              previewDocked: false,
              expanded: true,
              hidden: false,
              toggle() {},
            }),
            closeNavigation() {},
            openAgent: input.openSession,
            openSettings: input.openSettings,
            async openLink() {},
          });
          input.attach({ title: rooms.title, open: rooms.open, flush: rooms.flush });
          return (
            <View style={{ flex: 1 }}>
              <Text>{`Live Room: ${input.sessionId()}`}</Text>
              {rooms.navigation(input.modeSwitch())}
            </View>
          );
        },
      },
    },
  };
}
