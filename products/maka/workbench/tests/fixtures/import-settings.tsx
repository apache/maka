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

import { mount, signal, Text, View } from 'nsh';
import type { UiHost } from '../../../../../packages/plugin-sdk/src/workbench';
import { createHost, HostProvider } from '../../app/host';
import { ImportSettings } from '../../app/ImportSettings';
import { createImportSettings } from '../../app/importSettingsState';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { SettingsButton, SettingsWideProvider } from '../../app/SettingsPage';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const openedSession = signal('none');
  const closedCount = signal(0);
  const openShouldFail = signal(true);
  const wide = signal(false);

  let sourceRevision = 1;
  let activeSources = [
    {
      id: 'src_claude',
      name: 'Claude Code',
      location: { kind: 'claude_code' as const, path: '/Users/dev/.claude' },
      path: '/Users/dev/.claude',
    },
    {
      id: 'src_anti',
      name: 'Antigravity',
      location: { kind: 'antigravity' as const, path: '/Users/dev/.gemini/antigravity' },
      path: '/Users/dev/.gemini/antigravity',
    },
  ];
  let importedActiveSessionId: string | null = null;

  const host = createHost({
    rootId: 'r_local',
    async query(endpoint: string, method: string, input?: Record<string, unknown>) {
      if (endpoint === 'agent' && method === 'importDirectories') {
        return { kind: 'roots', roots: [] };
      }
      if (endpoint === 'agent' && method === 'projects') {
        return {
          kind: 'projects',
          revision: '1',
          projects: [
            {
              reference: { id: 'proj_maka', revision: '1' },
              name: 'Maka Repo',
              path: '/workspace/maka',
              archived: false,
            },
          ],
          next: null,
        };
      }
      if (endpoint === 'agent' && method === 'imports') {
        const kind = input?.kind;
        if (kind === 'sources') {
          return {
            kind: 'sources',
            revision: sourceRevision,
            sources: activeSources,
          };
        }
        if (kind === 'catalog') {
          const query = input?.query as
            | { includeArchived?: boolean; cwd?: string | null }
            | undefined;
          const source = input?.source as { id?: string } | undefined;
          const includeArchived = Boolean(query?.includeArchived);
          const cwd = typeof query?.cwd === 'string' ? query.cwd : null;
          const allEntries =
            source?.id === 'src_anti'
              ? [
                  {
                    id: 'sess_anti',
                    path: 'brain/abc/transcript.jsonl',
                    title: 'Antigravity design session',
                    cwd: '/workspace/other',
                    updatedAt: Date.now() - 120_000,
                    archived: false,
                    importedSessionId: null,
                  },
                ]
              : [
                  {
                    id: 'sess_active',
                    path: 'projects/maka/active.jsonl',
                    title: 'Refactor popover trigger',
                    cwd: '/workspace/maka',
                    updatedAt: Date.now() - 60_000,
                    archived: false,
                    importedSessionId: importedActiveSessionId,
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
            source: { id: source?.id ?? 'src_claude', revision: sourceRevision },
            entries,
            next: null,
          };
        }
        if (kind === 'preview') {
          const entry = input?.entry as { sessionId?: string; path?: string } | undefined;
          const source = input?.source as { id?: string; revision?: number } | undefined;
          const id = entry?.sessionId ?? 'sess_active';
          return {
            kind: 'preview',
            preview: {
              selection: {
                source: {
                  id: source?.id ?? 'src_claude',
                  revision: source?.revision ?? sourceRevision,
                },
                entry: { sessionId: id, path: entry?.path ?? 'projects/maka/active.jsonl' },
                digest: 'sha256:fixture',
              },
              title:
                id === 'sess_archived'
                  ? 'Old archived chat'
                  : id === 'sess_anti'
                    ? 'Antigravity design session'
                    : 'Refactor popover trigger',
              cwd: id === 'sess_active' ? '/workspace/maka' : '/workspace/other',
              records: 2,
              bytes: 512,
              incompleteTail: false,
              items: [
                { index: 0, kind: 'user', text: 'Check import settings', truncated: false },
                { index: 1, kind: 'assistant', text: 'Settings view ready.', truncated: false },
              ],
              next: null,
            },
          };
        }
      }
      throw new Error(`Unexpected query: ${endpoint}.${method}`);
    },
    async mutation(endpoint: string, method: string, input?: Record<string, unknown>) {
      if (endpoint === 'agent' && method === 'import' && input?.kind === 'copy') {
        importedActiveSessionId = 'sess_imported_1';
        return {
          operationId: 'op_import_1',
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: {
                kind: 'returned',
                result: {
                  kind: 'success',
                  value: {
                    kind: 'imported',
                    session: { id: 'sess_imported_1' },
                  },
                },
              },
            },
          },
        };
      }
      if (endpoint === 'agent' && method === 'import' && input?.kind === 'remove_source') {
        const removeId = typeof input.id === 'string' ? input.id : '';
        sourceRevision += 1;
        activeSources = activeSources.filter((src) => src.id !== removeId);
        return {
          operationId: 'op_remove_source_1',
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: {
                kind: 'returned',
                result: {
                  kind: 'success',
                  value: {
                    kind: 'sources',
                    revision: sourceRevision,
                    sources: activeSources,
                  },
                },
              },
            },
          },
        };
      }
      throw new Error(`Unexpected mutation: ${endpoint}.${method}`);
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

  const owner = createImportSettings(host, () => true, {
    openSession: () => async (id) => {
      if (openShouldFail()) return false;
      openedSession.set(id);
      return true;
    },
  });
  owner.activate();

  const handleBack = () => {
    if (owner.back()) {
      closedCount.set(closedCount() + 1);
    }
  };

  return (
    <HostProvider value={host}>
      <SettingsWideProvider value={wide.set}>
        <View style={{ flex: 1, minHeight: 0 }}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, padding: 8 }}>
            <If when={owner.nested()}>
              <SettingsButton label="Back" onPress={handleBack} />
            </If>
            <SettingsButton label="EscapeBack" onPress={handleBack} />
            <SettingsButton
              label="TargetMaka"
              onPress={() => owner.applyPageTarget({ cwd: '/workspace/maka' })}
            />
            <SettingsButton
              label="TargetSources"
              onPress={() => owner.applyPageTarget({ section: 'sources' })}
            />
            <SettingsButton label="AllowOpen" onPress={() => openShouldFail.set(false)} />
            <Text>{owner.title()}</Text>
            <Text>{'opened:' + openedSession()}</Text>
            <Text>{'closed:' + closedCount()}</Text>
            <If when={owner.headerAction()}>
              <SettingsButton
                label={owner.headerAction()!.label}
                disabled={owner.headerAction()!.disabled}
                onPress={() => owner.headerAction()?.run()}
              />
            </If>
          </View>
          <ImportSettings owner={owner} />
        </View>
      </SettingsWideProvider>
    </HostProvider>
  );
}

mount(Fixture);
