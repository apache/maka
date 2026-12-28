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

import { host, mount, signal, Text } from 'nsh';
import type { AgentSession } from '../../app/bridge';
import { ChatFamily } from '../../app/screens/chats/ChatFamily';
import { activeTaskRows } from '../../app/screens/chats/familyRows';
import { installTheme } from '../../app/theme/tokens';

function session(id: string): AgentSession {
  return {
    id,
    title: 'Conversation ' + id,
    kind: 'agent',
    activity: 'idle',
    parentSessionId: id === 'root' ? null : 'root',
    branch: null,
    labels: [],
    dataSource: { stateDomain: 'test', deployment: 'test', namespace: [] },
    permissions: { access: 'read_only', requestPermissions: false },
    boundaryRevision: 1,
    binding: { id, permissionEpoch: 1 },
    workspace: { path: 'test' },
    revision: 1,
    updatedAt: 1,
    archived: false,
    pinned: false,
    hasUnread: false,
    tailMessageId: null,
  };
}

installTheme();
mount(() => {
  const tasks = host.params.tasks === true;
  const open = signal(true);
  const selection = signal('');
  const children = Array.from({ length: 36 }, (_, i) => session(String(i)));
  children[0].activity = 'waiting';
  if (tasks) {
    children[1].title = 'Review';
    children[2].title = 'Review';
    children[2].activity = 'waiting';
  }
  const childrenCatalog = {
    sessions: signal<AgentSession[] | null>(children),
    error: signal<string | null>(null),
  };
  const sides = {
    sessions: signal<AgentSession[] | null>([session('last')]),
    error: signal<string | null>(null),
  };
  return (
    <If when={open()} else={<Text>{selection()}</Text>}>
      <ChatFamily
        rootId="test"
        session={session('root')}
        childrenCatalog={childrenCatalog}
        sides={tasks ? undefined : sides}
        tasks={
          tasks
            ? {
                group: activeTaskRows(children, 'root'),
                reference: (child) => selection.set('reference:' + child.id),
              }
            : undefined
        }
        onOpen={(target) => selection.set(target.kind)}
        onOpenSide={(side) => selection.set('side:' + side.id)}
        onClose={() => open.set(false)}
      />
    </If>
  );
});
