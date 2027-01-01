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

import { host as nshHost, mount, signal, Text, View } from 'nsh';
import { type Host, HostProvider } from '../../app/host';
import type { Browsing, BrowserProject, BrowserScope, BrowserSession } from '../../app/browsing';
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
  activity: BrowserSession['activity'] = 'idle',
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
    activity,
    hasActiveChildren: false,
    hasUnread: false,
    tailMessageId: null,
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
  };
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  const baseNow = Date.now();
  const visible = signal(true);
  nshHost.on('sidebar-visible', (value: unknown) => visible.set(value === true));
  const selected = signal<string | null>('s-selected');
  const beside = signal<string[]>([]);
  const sessions = signal<BrowserSession[]>([
    makeSession('s-selected', 'Selected conversation', baseNow - 60_000),
    makeSession('s-alpha', 'Alpha review', baseNow - 120_000),
    makeSession('s-beta', 'Beta review', baseNow - 180_000),
    makeSession('s-working', 'Working review', baseNow - 240_000, 'working'),
    { ...makeSession('s-unread', 'Unread review', baseNow - 300_000), hasUnread: true },
  ]);

  const projects = signal<BrowserProject[]>([project]);
  nshHost.on('long-projects', () => {
    const next: BrowserProject = {
      ...project,
      reference: { id: 'project-2', revision: 'rev-1' },
      name: 'Website',
      path: '/work/website',
    };
    projects.set([project, next]);
    sessions.set(
      [project, next].flatMap(({ reference, name, path }) =>
        Array.from({ length: 30 }, (_, index) => ({
          ...makeSession(`${reference.id}-${index}`, `${name} ${index}`, baseNow - index * 60_000),
          workspace: { projectId: reference.id, path: path ?? workspacePath },
        })),
      ),
    );
  });

  nshHost.on('catalog-tick', (value: unknown) => {
    const patch = value as {
      id: string;
      activity: BrowserSession['activity'];
      title?: string;
    };
    sessions.set(
      sessions().map((session) =>
        session.id === patch.id
          ? {
              ...session,
              activity: patch.activity,
              title: patch.title ?? session.title,
              revision: session.revision + 1,
            }
          : session,
      ),
    );
  });

  const scope: BrowserScope = { kind: 'all' };
  const browsing: Browsing = {
    scope: () => scope,
    filter: () => 'all',
    needsYouCount: () => 0,
    sessions,
    hasMore: () => false,
    loading: () => false,
    projects,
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
        <Text>{'selected:' + (selected() ?? '')}</Text>
        <Text>{'beside:' + beside().join(',')}</Text>
        <WorkspaceBrowser
          browsing={browsing}
          docked={() => true}
          visible={visible}
          connectionLost={() => false}
          selected={selected}
          canOpenBeside={() => true}
          beside={beside}
          openBeside={(id) => beside.set([...beside(), id])}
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
          settings={() => {}}
          search={() => {}}
          changeSession={async () => {}}
        />
      </View>
    </HostProvider>
  );
}

mount(Fixture);
