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
import { createHost, HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { currentLocale } from '../../app/locale';
import { SessionInspector } from '../../app/SessionInspector';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  // gitStatus emits one entry per (path, area). f.txt is partially staged
  // (staged A→B, worktree reverted to A), so it occupies two entries while
  // g.bin is a single staged binary change; both merged-patch sides carry no
  // +/- line, which is where the inspector falls back to the file count.
  const host = createHost({
    rootId: 'local',
    async query(endpoint: string, method: string) {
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

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, minHeight: 0 }}>
        <SessionInspector
          sessionId="fixture-session"
          workspacePath="/repo"
          floating={false}
          answerSources={() => []}
          links={() => []}
          openLink={async () => {}}
          openSessionLink={async () => {}}
          openChanges={() => {}}
        />
      </View>
      <Text>{'fixture-mounted'}</Text>
    </HostProvider>
  );
}

mount(Fixture);
