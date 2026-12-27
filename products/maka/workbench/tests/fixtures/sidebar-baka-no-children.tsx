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

import { mount, signal, View } from 'nsh';
import type { Browsing, BrowserProject, BrowserScope, BrowserSession } from '../../app/browsing';
import { type Host, HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { WorkspaceBrowser } from '../../app/WorkspaceBrowser';

const workspacePath = '/work/maka';
const project: BrowserProject = {
  reference: { id: 'project-1', revision: 'rev-1' },
  name: 'Maka',
  archived: false,
  available: true,
  path: workspacePath,
};

function makeSession(
  id: string,
  title: string,
  updatedAt: number,
  overrides: Partial<BrowserSession> = {},
): BrowserSession {
  return {
    id,
    kind: 'agent',
    revision: 1,
    title,
    labels: [],
    updatedAt,
    archived: false,
    pinned: false,
    parentSessionId: null,
    activity: 'idle',
    hasActiveChildren: false,
    hasUnread: false,
    tailMessageId: 'msg-1',
    branch: null,
    permissions: { access: 'workspace_write', requestPermissions: true },
    boundaryRevision: 1,
    binding: { id: '47a24946-26e1-4451-9584-19e5120dfab8', permissionEpoch: 1 },
    dataSource: {
      stateDomain: '0'.repeat(64),
      deployment: '47a24946-26e1-4451-9584-19e5120dfab8',
      namespace: [],
    },
    workspace: { projectId: project.reference.id, path: workspacePath },
    ...overrides,
  };
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  const baseNow = Date.now();
  const selected = signal<string | null>('s-main');
  const sessions = signal<BrowserSession[]>([makeSession('s-main', 'Main task', baseNow - 60_000)]);
  const bakaWorkers: BrowserSession[] = [
    makeSession('bw-1', 'Review #8702', baseNow - 10_000, {
      parentSessionId: 'baka-root',
      activity: 'working',
    }),
    makeSession('bw-2', 'Approve #8703', baseNow - 20_000, {
      parentSessionId: 'baka-root',
      activity: 'waiting',
    }),
    makeSession('bw-3', 'Worker three', baseNow - 30_000, {
      parentSessionId: 'baka-root',
      activity: 'working',
    }),
    makeSession('bw-4', 'Worker four', baseNow - 40_000, {
      parentSessionId: 'baka-root',
      activity: 'working',
    }),
    makeSession('bw-5', 'Worker five', baseNow - 50_000, {
      parentSessionId: 'baka-root',
      activity: 'working',
    }),
    makeSession('bw-6', 'Worker six', baseNow - 60_000, {
      parentSessionId: 'baka-root',
      activity: 'working',
    }),
  ];
  const waitingChild = makeSession('s-main-child', 'Waiting subagent', baseNow - 15_000, {
    parentSessionId: 's-main',
    activity: 'waiting',
  });

  const scope: BrowserScope = { kind: 'all' };
  const browsing: Browsing = {
    scope: () => scope,
    filter: () => 'all',
    needsYouCount: () => 1,
    sessions,
    hasMore: () => false,
    loading: () => false,
    projects: () => [project],
    error: () => '',
    groupedSessions: () => [],
    sessionGroups: () => [],
    sessionGroupsLoaded: () => true,
    sessionGroupsError: () => '',
    acquireGroupedSessions: () => () => {},
    projectError: () => '',
    setScope() {},
    setFilter() {},
    async refresh() {},
    async loadMore() {
      return 'complete';
    },
  };

  const stubHost = {
    async query() {
      return {};
    },
    async control() {
      return {};
    },
  } as unknown as Host;

  return (
    <HostProvider value={stubHost}>
      <View style={{ flex: 1 }}>
        <WorkspaceBrowser
          browsing={browsing}
          docked={() => true}
          connectionLost={() => false}
          selected={selected}
          switching={() => false}
          focusRequest={() => false}
          focusHandled={() => {}}
          attach={() => {}}
          close={() => {}}
          collapse={() => {}}
          selectSession={async (id) => {
            selected.set(id);
            return true;
          }}
          create={async () => {}}
          newConversation={() => {}}
          openBaka={() => {
            selected.set('baka-root');
          }}
          bakaSession={() => 'baka-root'}
          bakaActiveWorkers={() => bakaWorkers}
          bakaOpenChoicesCount={() => 2}
          bubbledChildren={() => [waitingChild]}
          unread={() => ({
            sessions: [],
            baka: { sessionId: 'baka-root', through: 5 },
            count: 1,
          })}
          settings={() => {}}
          search={() => {}}
          changeSession={async () => {}}
        />
      </View>
    </HostProvider>
  );
}

mount(Fixture);
