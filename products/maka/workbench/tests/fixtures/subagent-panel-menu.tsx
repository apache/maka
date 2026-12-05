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

import { mount, signal, Text, View, windowSize } from 'nsh';
import type {
  AgentSession,
  AgentSessionActivity,
} from '../../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { SessionActions } from '../../app/SessionActions';
import { SessionFamilyBreadcrumb, SessionFamilyTrigger } from '../../app/SessionFamily';
import type { SessionMenuAction } from '../../app/SessionMenu';
import type { SessionAction, SessionActionTarget } from '../../app/sessionLifecycle';
import { Button } from '../../app/ui';

const makeChild = (
  id: string,
  title: string,
  createdAt: number,
  options?: { activity?: AgentSessionActivity; updatedAt?: number },
): AgentSession =>
  ({
    id,
    revision: 1,
    kind: 'agent',
    title,
    labels: [],
    archived: false,
    pinned: false,
    activity: options?.activity ?? 'idle',
    createdAt,
    updatedAt: options?.updatedAt ?? createdAt,
    parentSessionId: 's-parent',
    workspace: { path: '/work/app', projectId: 'p-1' },
  }) as unknown as AgentSession;

function Fixture() {
  const children = signal<AgentSession[]>([
    makeChild('s-1', 'Researcher', 1),
    makeChild('s-2', 'Reviewer', 2),
    makeChild('s-3', 'Cleaner', 3),
  ]);
  const beside = signal<string[]>([]);
  const openedHere = signal<string[]>([]);
  const archived = signal<string[]>([]);
  const removed = signal<string[]>([]);
  const visible = () => windowSize().width >= 600;
  const activeAction = signal<{ session: SessionActionTarget; action: SessionMenuAction } | null>(
    null,
  );

  const host = {
    query: async () => ({ revision: 'rev-1', sessions: [], after: null }),
  } as unknown as Host;

  const applyAction = async (action: SessionAction) => {
    if (action.kind === 'archive') {
      archived.set([...archived(), action.session.id]);
      children.set(children().filter((item) => item.id !== action.session.id));
      return;
    }
    if (action.kind === 'remove') {
      removed.set([...removed(), action.session.id]);
      children.set(children().filter((item) => item.id !== action.session.id));
      return;
    }
    if (action.kind === 'rename') {
      children.set(
        children().map((item) =>
          item.id === action.session.id ? { ...item, title: action.title } : item,
        ),
      );
    }
  };

  const canOpenBeside = (target: Pick<AgentSession, 'id'>) => !beside().includes(target.id);

  const handleSessionAction = (target: SessionActionTarget, action: SessionMenuAction) => {
    if (action === 'open_beside') {
      if (canOpenBeside(target)) beside.set([...beside(), target.id]);
      return;
    }
    if (action === 'pin' || action === 'unpin' || action === 'archive' || action === 'restore') {
      void applyAction({ kind: action, session: target });
      return;
    }
    activeAction.set({ session: target, action });
  };

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, padding: 16, gap: 12 }}>
        <View
          style={{ flexDirection: 'row', justifyContent: 'space-between', alignItems: 'center' }}
        >
          <Text>
            {`beside:${beside().join(',')} archived:${archived().join(',')} removed:${removed().join(',')} opened:${openedHere().join(',')}`}
          </Text>
          <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center' }}>
            <Button
              accessibilityLabel="Load mixed statuses"
              onPress={() => {
                children.set([
                  makeChild('m-idle-old', 'Idle Old', 20, { activity: 'idle', updatedAt: 10 }),
                  makeChild('m-idle-new', 'Idle New', 2, { activity: 'idle', updatedAt: 50 }),
                  makeChild('m-work-old', 'Work Old', 10, { activity: 'working', updatedAt: 90 }),
                  makeChild('m-work-new', 'Work New', 20, { activity: 'working', updatedAt: 25 }),
                  makeChild('m-wait-old', 'Wait Old', 25, { activity: 'waiting', updatedAt: 30 }),
                  makeChild('m-wait-new', 'Wait New', 5, { activity: 'waiting', updatedAt: 60 }),
                ]);
              }}
            >
              <Text>Mix</Text>
            </Button>
            <Text>{visible() ? 'visible' : 'hidden'}</Text>
            <SessionFamilyBreadcrumb
              sessionId="s-1"
              title={() => 'Side Researcher'}
              parent={() => ({
                id: 's-parent',
                title: 'Parent',
                workspacePath: '/work/app',
                hasGrandparent: false,
              })}
              siblings={children}
              openSession={(id) => openedHere.set([...openedHere(), id])}
              onSessionAction={handleSessionAction}
              canOpenBeside={() => false}
              visible={visible}
            />
            <SessionFamilyTrigger
              children={children}
              workspacePath={() => '/work/app'}
              openSession={(id) => openedHere.set([...openedHere(), id])}
              onSessionAction={handleSessionAction}
              canOpenBeside={canOpenBeside}
              visible={visible}
            />
          </View>
        </View>
        <Each of={activeAction() ? [activeAction()!] : []} key={(item) => item}>
          {(item) => {
            const current = item();
            return (
              <SessionActions
                session={current.session}
                action={current.action}
                current={() => activeAction() === current && visible()}
                close={() => {
                  if (activeAction() === current) activeAction.set(null);
                }}
                notice={() => {}}
                change={applyAction}
                openSession={(id) => openedHere.set([...openedHere(), id])}
                openBeside={
                  canOpenBeside(current.session)
                    ? () => beside.set([...beside(), current.session.id])
                    : undefined
                }
              />
            );
          }}
        </Each>
      </View>
    </HostProvider>
  );
}

installWorkbenchLocaleCatalog();
mount(Fixture);
