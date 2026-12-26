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
import type {
  AgentImportChange,
  AgentImportResult,
} from '../../../../../packages/plugin-sdk/src/index.js';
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
  const copyOpSummary = signal('copyOps:0');
  const wide = signal(false);

  const seenCopyOperationIds: string[] = [];
  let copyAttempt = 0;
  let sourceRevision = 1;
  let activeSources = [
    {
      id: 'src_claude',
      name: 'Claude Code',
      location: { kind: 'claude_code' as const, path: '/Users/dev/.claude' },
      path: '/Users/dev/.claude',
    },
    {
      id: 'src_dsh',
      name: 'DeepSeek Harness',
      location: { kind: 'deepseek_harness' as const, path: '/Users/dev/.dsh/sessions' },
      path: '/Users/dev/.dsh/sessions',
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
          if (source?.id === 'src_dsh') {
            return { kind: 'catalog', source, archiveStatusUnknown: true, entries: [], next: null };
          }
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
          const archived = id === 'sess_archived';
          const messages = [
            { index: 0, kind: 'user', text: 'Check import settings', truncated: false },
            { index: 1, kind: 'assistant', text: 'Settings view ready.', truncated: false },
          ];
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
              attachmentsUnavailable: archived && input?.after === 0,
              items: archived ? [messages[Number(input?.after)]] : messages,
              next: archived && input?.after === 0 ? 1 : null,
            },
          };
        }
      }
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
  } as unknown as UiHost);

  const mutateImport = async (
    input: AgentImportChange,
    options?: { readonly operationId?: string },
  ): Promise<AgentImportResult> => {
    if (input.kind === 'copy') {
      const opId = options?.operationId ?? 'missing';
      seenCopyOperationIds.push(opId);
      copyAttempt += 1;
      if (copyAttempt === 1) {
        copyOpSummary.set('copyOps:1');
        throw new Error('RPC timeout');
      }
      if (copyAttempt === 2) {
        const reused = seenCopyOperationIds[1] === seenCopyOperationIds[0];
        copyOpSummary.set(`copyOps:2:${reused ? 'same' : 'distinct'}`);
        return { kind: 'unavailable' };
      }
      const rotated = seenCopyOperationIds[2] !== seenCopyOperationIds[1];
      copyOpSummary.set(`copyOps:3:${rotated ? 'reset' : 'reused'}`);
      importedActiveSessionId = 'sess_imported_1';
      return {
        kind: 'imported',
        session: { id: 'sess_imported_1' },
      };
    }
    if (input.kind === 'remove_source') {
      sourceRevision += 1;
      activeSources = activeSources.filter((src) => src.id !== input.id);
      return {
        kind: 'sources',
        revision: sourceRevision,
        sources: activeSources,
      };
    }
    throw new Error(`Unexpected import mutation: ${input.kind}`);
  };

  const owner = createImportSettings(host, () => true, {
    openSession: () => async (id) => {
      if (openShouldFail()) return false;
      openedSession.set(id);
      return true;
    },
    mutateImport,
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
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              gap: 6,
              padding: 8,
            }}
          >
            <If when={owner.nested()}>
              <SettingsButton label="Back" onPress={handleBack} />
            </If>
            <SettingsButton label="EscapeBack" onPress={handleBack} />
            <SettingsButton
              label="TargetMaka"
              onPress={() =>
                owner.applyPageTarget({
                  cwd: '/workspace/maka',
                  workspacePath: '/workspace/maka',
                })
              }
            />
            <SettingsButton label="TargetRoot" onPress={() => owner.applyPageTarget({})} />
            <SettingsButton
              label="TargetSources"
              onPress={() => owner.applyPageTarget({ section: 'sources' })}
            />
            <SettingsButton
              label="ReopenCycle"
              onPress={() => {
                owner.deactivate();
                owner.activate();
              }}
            />
            <SettingsButton label="AllowOpen" onPress={() => openShouldFail.set(false)} />
            <Text>{owner.title()}</Text>
            <Text>{'opened:' + openedSession()}</Text>
            <Text>{'closed:' + closedCount()}</Text>
            <Text>{copyOpSummary()}</Text>
            <Text>{owner.canImportCopy() ? 'copy:ready' : 'copy:blocked'}</Text>
            <Text>{'ws:' + (owner.targetWorkspacePath() ?? 'none')}</Text>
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
