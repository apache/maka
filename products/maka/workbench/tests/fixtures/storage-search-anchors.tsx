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

import { host as shell, mount, signal, Text, View } from 'nsh';
import { Window } from 'nsh/desktop';
import type { UiHost } from '../../../../../packages/plugin-sdk/src/index.js';
import type { AnchorRequest } from '../../app/SettingsAnchor';
import { SettingsAnchorHighlightProvider, SettingsAnchorProvider } from '../../app/SettingsAnchor';
import { createHost } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { currentLocale } from '../../app/locale';
import { settingsItems } from '../../app/settingsSearchCatalog';
import { createSettingsOperations } from '../../app/settingsOperations';
import { StorageSettings } from '../../app/StorageSettings';
import { createStorageSettings } from '../../app/storageSettingsState';

const CATEGORIES = [
  {
    id: 'conversations',
    bytes: 100,
    reclaimableBytes: 10,
    itemCount: 3,
    secondaryCount: 0,
    warning: false,
  },
  {
    id: 'worktrees',
    bytes: 60,
    reclaimableBytes: 5,
    itemCount: 2,
    secondaryCount: 0,
    warning: false,
  },
  {
    id: 'checkpoints',
    bytes: 120,
    reclaimableBytes: 20,
    itemCount: 4,
    secondaryCount: 1,
    warning: false,
  },
  {
    id: 'search_memory',
    bytes: 80,
    reclaimableBytes: 0,
    itemCount: 5,
    secondaryCount: 0,
    warning: false,
  },
  {
    id: 'plugins',
    bytes: 40,
    reclaimableBytes: 0,
    itemCount: 2,
    secondaryCount: 0,
    warning: false,
  },
  {
    id: 'system',
    bytes: 90,
    reclaimableBytes: 30,
    itemCount: 6,
    secondaryCount: 0,
    warning: false,
  },
];

const OVERVIEW = {
  stateRootPath: '/fixture/root',
  totalBytes: CATEGORIES.reduce((acc, c) => acc + c.bytes, 0),
  reclaimableSafeBytes: 100,
  categories: CATEGORIES,
  details: {
    artifactBytes: 0,
    importedSnapshotBytes: 0,
    sharedContentBytes: 0,
    searchIndexBytes: 0,
    memoryBytes: 0,
    memoryEntryCount: 0,
    databaseBytes: 90,
    databaseCoreBytes: 60,
    databaseWalBytes: 10,
    databaseFreelistBytes: 20,
    pendingContentReleases: 0,
    dbstatAvailable: true,
    dbstatPending: false,
    configBytes: 0,
    clientStateBytes: 0,
    updatesCacheBytes: 0,
    updatesCacheFiles: 0,
    hostLogsBytes: 0,
    hostLogsFiles: 0,
    checkpointOrphanBytes: 0,
    checkpointOrphanObjects: 0,
    checkpointOrphanSessions: 0,
    checkpointActiveOperations: 0,
    worktreeOrphanCount: 0,
    plugins: [],
  },
};

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const request = signal<AnchorRequest | null>(null);
  const highlight = (id: string | null) =>
    request.set(id ? { id, finish: () => request.set(null) } : null);
  shell.on('fixture-anchor', (value: unknown) => highlight(String(value)));

  const sessions: string[] = [];
  const host = createHost({
    rootId: 'local',
    async query(endpoint: string, method: string, input: { offset: number; limit: number }) {
      if (endpoint === 'settings' && method === 'storageOverview') return OVERVIEW;
      if (endpoint === 'settings' && method === 'assistantPreferences')
        return { revision: 1, storageLifecycle: {} };
      if (endpoint === 'settings' && method === 'storageSessions') {
        const end = input.offset + Math.min(input.limit, 100);
        return {
          items: sessions.slice(input.offset, end).map((sessionId) => ({
            sessionId,
            title: sessionId,
            updatedAtMs: 0,
            reclaimableBytes: 0,
            referencedBytes: 0,
          })),
          hasMore: end < sessions.length,
          archivedCount: 0,
          archivedReclaimableBytes: 0,
          totalCount: sessions.length,
          filteredCount: sessions.length,
        };
      }
      if (endpoint === 'settings' && method === 'storageWorktrees')
        return { items: [], hasMore: false };
      if (endpoint === 'settings' && method === 'storageCheckpoints')
        return { sessions: [], hasMore: false };
      throw new Error(`Unexpected query: ${endpoint}.${method}`);
    },
    async mutation() {
      throw new Error('Unexpected raw host.mutation');
    },
    async subscribe() {
      return {
        async next() {
          return null;
        },
        async close() {},
      };
    },
    async pendingSettings() {
      return [];
    },
  } as unknown as UiHost);

  const operations = createSettingsOperations(host);
  const owner = createStorageSettings(host, operations, () => true);
  owner.activate();
  shell.on('open-sessions', () => {
    sessions.push(...Array.from({ length: 51 }, (_, i) => `session-${i}`));
    owner.openCategory('conversations');
  });
  shell.on('move-last-and-append', () => {
    sessions.unshift(sessions.pop()!);
    owner.loadMoreSessions();
  });

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <Text>
        {'catalog:' +
          settingsItems('storage')
            .map((item) => item.id)
            .join(',')}
      </Text>
      <Text>{'pending:' + (request()?.id ?? 'none')}</Text>
      <If when={owner.sessionsPage()}>
        <Text>{`rows:${owner.sessionsPage()?.items.length}:${owner.sessionsPage()?.hasMore}`}</Text>
      </If>
      <SettingsAnchorProvider value={() => request()}>
        <SettingsAnchorHighlightProvider value={(id) => (id ? highlight(id) : request.set(null))}>
          <StorageSettings owner={owner} />
        </SettingsAnchorHighlightProvider>
      </SettingsAnchorProvider>
    </View>
  );
}

mount(() => (
  <Window id="main" title="Storage">
    <Fixture />
  </Window>
));
