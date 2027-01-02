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

import type { AgentSession, RoomAgentPicker } from '../../../../packages/plugin-sdk/src/index.js';
import { rejectsExcludeScheduled } from './catalogStatus.ts';
import type { Host, Input, Output } from './host';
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

/** Conversations a person can bring into a Room: the checks of a plan are not offered. */
export async function searchRoomAgents(
  list: (input: Input<'agent', 'list'>) => Promise<Output<'agent', 'list'>>,
  query: string,
  picker?: RoomAgentPicker,
) {
  const input = {
    kind: 'agent',
    filter: 'all',
    scope: { kind: 'all' },
    position: { kind: 'start' },
    titleQuery: query,
  } satisfies Input<'agent', 'list'>;
  let excludeScheduled = true;
  let page: Output<'agent', 'list'>;
  try {
    page = await list({ ...input, excludeScheduled });
  } catch (reason) {
    if (!rejectsExcludeScheduled(reason)) throw reason;
    if (picker && !picker.current()) return [];
    excludeScheduled = false;
    page = await list(input);
  }
  if (!picker) return page.sessions;

  const sessions: AgentSession[] = [];
  // The Host returns up to 32 agents per page. Allow for the roster plus four
  // pages of potentially private results, without scanning an entire catalog per keystroke.
  const maxPages = Math.ceil(picker.excluded.size / 32) + 4;
  const cursors = new Set<string>();
  while (picker.current()) {
    for (const session of page.sessions) {
      if (!session.archived && !session.incognito && !picker.excluded.has(session.id)) {
        sessions.push(session);
        if (sessions.length === picker.limit) return sessions;
      }
    }
    if (
      !page.after ||
      !page.sessions.length ||
      cursors.has(page.after) ||
      cursors.size + 1 >= maxPages
    )
      break;
    cursors.add(page.after);
    page = await list({
      ...input,
      ...(excludeScheduled && { excludeScheduled }),
      position: { kind: 'after', cursor: page.after, revision: page.revision },
    });
  }
  return sessions;
}
