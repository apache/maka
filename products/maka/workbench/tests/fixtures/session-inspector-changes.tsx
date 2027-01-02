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

import { mount, Text, View } from 'nsh';
import type { UiHost } from '../../../../../packages/plugin-sdk/src/workbench';
import { ChangesStudio } from '../../app/ChangesStudio';
import { createHost, HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { currentLocale } from '../../app/locale';
import { SessionInspector } from '../../app/SessionInspector';
import { createResources } from '../../app/stage/resources';
import { Button } from '@maka-agent/ui';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  // gitStatus emits one entry per (path, area). f.txt is partially staged
  // (staged A→B, worktree reverted to A), so it occupies two entries while
  // g.bin is a single staged binary change; both merged-patch sides carry no
  // +/- line, which is where the inspector falls back to the file count.
  const host = createHost({
    rootId: 'local',
    pathLabel: (path: { bytesBase64: string }) =>
      path.bytesBase64 === 'Zi50eHQ=' ? 'f.txt' : 'g.bin',
    session: () => ({ pendingTerminals: async () => [] }),
    async query(endpoint: string, method: string, input: { worktreePath?: string }) {
      if (method === 'gitDiff' || (method === 'gitWorkspaceDiff' && input.worktreePath)) {
        const after = input.worktreePath ? 'linked' : 'main';
        const patch = `diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n-base\n+${after}\n`;
        if (method === 'gitWorkspaceDiff') return { patch, truncated: false, skippedFiles: 0 };
        return { kind: 'text', before: 'base', after, patch, digest: after };
      }
      if (endpoint === 'agent' && method === 'gitStatus') {
        return {
          head: 'sha-head',
          entries: [
            {
              area: 'staged',
              path: { bytesBase64: 'Zi50eHQ=' },
              kind: 'modified',
              digest: 'head..index',
            },
            {
              area: 'worktree',
              path: { bytesBase64: 'Zi50eHQ=' },
              kind: 'modified',
              digest: 'index..disk',
            },
            {
              area: 'staged',
              path: { bytesBase64: 'Zy5iaW4=' },
              kind: 'modified',
              digest: 'head..index-bin',
            },
          ],
        };
      }
      if (endpoint === 'agent' && method === 'gitWorkspaceDiff') {
        return { patch: '', truncated: false, skippedFiles: 0 };
      }
      if (endpoint === 'agent' && method === 'gitRevisions') {
        return {
          headBranch: 'main',
          headOid: null,
          defaultBase: null,
          branches: [],
          commits: [],
          remotes: [],
          worktrees: [],
        };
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

  const sessionId = 'fixture-session';
  const resources = createResources(host, {
    sessions: () => [sessionId],
    directory: () => '/repo',
    blocked: () => false,
    report: (reason) => {
      throw reason;
    },
  });
  const store = resources.reviewStore;
  const review = () => resources.activeWorktree(sessionId) !== null;
  const path = { bytesBase64: 'Zi50eHQ=' };
  const note = (excerpt: string, worktreePath?: string) =>
    store.upsertNote({
      sessionId,
      path,
      pathLabel: 'f.txt',
      area: 'worktree',
      side: 'new',
      startLine: 0,
      endLine: 0,
      excerpt,
      comment: excerpt + ' annotation',
      diffTarget: { sessionId, path, title: 'f.txt', area: 'worktree', worktreePath },
    });
  const main = note('main');
  const linked = note('linked', '/linked');
  const displayed = () => {
    const tab = resources.activeTab();
    if (tab?.kind !== 'diff') return '';
    const state = tab.model.state();
    if (state.kind !== 'text') return '';
    const source = resources.diffReview(tab.model.target).openFileAt ? 'yes' : 'no';
    return `${state.after}, tabs: ${resources.tabs().length}, source: ${source}`;
  };

  return (
    <HostProvider value={host}>
      <If when={review()}>
        <ChangesStudio
          sessionId={sessionId}
          reviewStore={store}
          canPrompt={() => false}
          deliverPrompt={() => false}
          openFile={() => {}}
        />
        <Button onPress={() => resources.jumpToNote(main)}>Review main</Button>
        <Button onPress={() => resources.jumpToNote(linked)}>Review linked</Button>
        <Button onPress={resources.goBack}>Back</Button>
        <Button onPress={resources.goForward}>Forward</Button>
        <Text>{displayed()}</Text>
      </If>
      <If when={!review()}>
        <View style={{ flex: 1, minHeight: 0 }}>
          <SessionInspector
            sessionId={sessionId}
            workspacePath="/repo"
            floating={false}
            answerSources={() => []}
            links={() => []}
            openLink={async () => {}}
            openSessionLink={async () => {}}
            openChanges={() => resources.openChanges({ sessionId, worktreePath: '/linked' })}
          />
        </View>
        <Text>{'fixture-mounted'}</Text>
      </If>
    </HostProvider>
  );
}

mount(Fixture);
