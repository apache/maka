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

import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import type { Host, Output } from './host';
import { roomResult } from './roomMessage.ts';
import { performSessionAction } from './sessionLifecycleErrors.ts';

export type RoomMemberChange =
  | { kind: 'add'; session: AgentSession; rootId?: string }
  | { kind: 'remove'; sessionId: string; rootId?: string | null };

export async function changeRoomMember(
  host: Pick<Host, 'control'>,
  roomSessionId: string,
  change: RoomMemberChange,
  resolveHost: (rootId: string) => Promise<Pick<Host, 'control'>>,
) {
  const { kind, rootId } = change;
  const sessionId = kind === 'add' ? change.session.id : change.sessionId;
  if (rootId && kind === 'add' && change.session.homeRoom) {
    const source = await resolveHost(rootId);
    await performSessionAction(
      async (method, input) => roomResult((await source.control(method, input)).reply),
      { kind: 'move_to_conversations', session: change.session },
    );
  }
  const { reply } = await host.control('roomManage', {
    sessionId: roomSessionId,
    action: rootId
      ? {
          kind: kind === 'add' ? 'add_remote_member' : 'remove_remote_member',
          rootId,
          sessionId,
        }
      : {
          kind: kind === 'add' ? 'add_members' : 'remove_members',
          memberSessionIds: [sessionId],
        },
  });
  return roomResult<Output<'agent', 'roomManage'>>(reply);
}
