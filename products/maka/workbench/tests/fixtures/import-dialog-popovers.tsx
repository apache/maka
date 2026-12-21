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

import { mount, signal } from 'nsh';
import type { UiHost } from '../../../../../packages/plugin-sdk/src/workbench';
import type { WorkspaceBrowserFleet } from '../../app/ComputerFilterPopover';
import { createHost, HostProvider } from '../../app/host';
import { ImportConversationDialog } from '../../app/ImportConversationDialog';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import type { RootInfo } from '../../app/scopedRoots';

const ROOTS: readonly RootInfo[] = [
  {
    rootId: 'r_local',
    name: 'Local Desktop',
    kind: 'local',
    connected: true,
    connecting: false,
    mirrored: false,
    updateSupported: false,
    admission: null,
    state: 'local',
    endpoints: ['agent'],
    hostFs: true,
    wslDistro: null,
  },
  {
    rootId: 'r_remote',
    name: 'Remote Workstation',
    kind: 'remote',
    connected: true,
    connecting: false,
    mirrored: false,
    updateSupported: false,
    admission: null,
    state: 'direct',
    endpoints: ['agent'],
    hostFs: false,
    wslDistro: null,
  },
];

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const computerFilter = signal<string | null>(null);

  const host = createHost({
    rootId: 'r_local',
    async query(endpoint: string, method: string, input?: Record<string, unknown>) {
      if (endpoint === 'agent' && method === 'imports') {
        const kind = input?.kind;
        if (kind === 'sources') {
          return {
            kind: 'sources',
            revision: 1,
            sources: [
              {
                id: 'src_claude',
                name: 'Claude Code',
                location: { kind: 'claude_code', path: '/Users/dev/.claude' },
                path: '/Users/dev/.claude',
              },
            ],
          };
        }
        if (kind === 'catalog') {
          const query = input?.query as
            | { includeArchived?: boolean; cwd?: string | null }
            | undefined;
          const includeArchived = Boolean(query?.includeArchived);
          const cwd = typeof query?.cwd === 'string' ? query.cwd : null;
          const allEntries = [
            {
              id: 'sess_active',
              path: 'projects/maka/active.jsonl',
              title: 'Refactor popover trigger',
              cwd: '/workspace/maka',
              updatedAt: Date.now() - 60_000,
              archived: false,
              importedSessionId: null,
            },
            {
              id: 'sess_archived',
              path: 'projects/other/archived.jsonl',
              title: 'Old archived chat',
              cwd: '/workspace/other',
              updatedAt: Date.now() - 86_400_000,
              archived: true,
              importedSessionId: null,
            },
          ];
          const entries = allEntries.filter(
            (entry) => (includeArchived || !entry.archived) && (!cwd || entry.cwd === cwd),
          );
          return {
            kind: 'catalog',
            source: { id: 'src_claude', revision: 1 },
            entries,
            next: null,
          };
        }
        if (kind === 'preview') {
          const entry = input?.entry as { sessionId?: string; path?: string } | undefined;
          const id = entry?.sessionId ?? 'sess_active';
          return {
            kind: 'preview',
            preview: {
              selection: {
                source: { id: 'src_claude', revision: 1 },
                entry: { sessionId: id, path: entry?.path ?? 'projects/maka/active.jsonl' },
                digest: 'sha256:fixture',
              },
              title: id === 'sess_archived' ? 'Old archived chat' : 'Refactor popover trigger',
              cwd: id === 'sess_archived' ? '/workspace/other' : '/workspace/maka',
              records: 2,
              bytes: 512,
              incompleteTail: false,
              items: [
                { index: 0, kind: 'user', text: 'Check filters popover', truncated: false },
                { index: 1, kind: 'assistant', text: 'Working cleanly.', truncated: false },
              ],
              next: null,
            },
          };
        }
      }
      throw new Error(`Unexpected query: ${endpoint}.${method}`);
    },
    async mutation() {
      throw new Error('Unexpected mutation');
    },
    async subscribe() {
      return {
        async next() {
          return null;
        },
        async close() {},
      };
    },
  } as unknown as UiHost);

  const fleet = {
    localRootId: 'r_local',
    activeRootId: () => 'r_local',
    roots: () => ROOTS,
    wslEnvs: () => [],
    selectedRef: () => null,
    computerFilter,
    setComputerFilter: (rootId: string | null) => computerFilter.set(rootId),
  } as unknown as WorkspaceBrowserFleet;

  return (
    <HostProvider value={host}>
      <ImportConversationDialog
        projects={[{ id: 'proj_maka', name: 'Maka Repo', path: '/workspace/maka' }]}
        fleet={fleet}
        onOpenSession={() => {}}
        close={() => {}}
      />
    </HostProvider>
  );
}

mount(Fixture);
