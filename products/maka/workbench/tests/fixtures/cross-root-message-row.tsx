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

import { mount, Scroll, signal, View } from 'nsh';
import type { Row } from '../../app/history';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { MessageRow } from '../../app/MessageRow';
import type { MessageSenders } from '../../app/messageSenders';
import { useResolvedTheme } from '@maka-agent/ui';

const SESSION_ID = 'session-cross-root-ui';
const SHARED_PREFIX = 'ma_8b708bb06d73d5d83a9265c0464928803a7478a2a9083b6c3647cfc8c7c0f102';
const REMOTE_SESSION_A = `${SHARED_PREFIX}_eb1e1084a5ddfa9d4c6385d0d811817f`;
const REMOTE_SESSION_B = `${SHARED_PREFIX}_7a3c9102e4b108fa294511ccddf56d1f`;

const pos = (sequence: number) => ({
  kind: 'live' as const,
  sequence,
  fact: `fact-${sequence}`,
  itemIndex: 0,
});

const makeRow = (
  key: string,
  sequence: number,
  turnId: string,
  text: string,
  origin?: Row['origin'],
): Row => ({
  key,
  messageId: key,
  field: 'body',
  role: 'user',
  turnId,
  origin,
  text,
  fragments: [{ offset: 0, text }],
  totalBytes: new TextEncoder().encode(text).length,
  prefix: true,
  closedAt: sequence * 1000,
  position: pos(sequence),
  attachments: [],
});

const rows: Row[] = [
  makeRow('human-1', 1, 't1', 'Check build status across the cluster.'),
  makeRow(
    'cross-long-a-2',
    2,
    't2',
    '**Build green** on `mac-studio`: all workspace crates compiled cleanly with zero warnings, integration checks passed across agent state and workbench bundles, and the signed release archive has been verified against its SHA-256 manifest.\n\n- 42 unit tests passed\n- Release artifact ready for QA',
    {
      kind: 'cross_root',
      rootId: 'root_mac_studio_01',
      sessionId: REMOTE_SESSION_A,
      hopCount: 1,
    },
  ),
  makeRow('cross-long-b-3', 3, 't3', 'Benchmark sweep finished with **zero regressions**.', {
    kind: 'cross_root',
    rootId: 'root_mac_studio_01',
    sessionId: REMOTE_SESSION_B,
    hopCount: 1,
  }),
  makeRow('cross-short-session-4', 4, 't4', 'Artifact uploaded to staging.', {
    kind: 'cross_root',
    rootId: 'root_mac_studio_01',
    sessionId: 'build-runner',
    hopCount: 1,
  }),
  makeRow('cross-root-only-5', 5, 't5', 'Sync complete with **zero warnings**.', {
    kind: 'cross_root',
    rootId: 'root_linux_ci_02',
    sessionId: null,
    hopCount: 1,
  }),
  makeRow('cross-unknown-root-6', 6, 't6', 'Fallback label check.', {
    kind: 'cross_root',
    rootId: 'abcdef0123456789abcdef',
    sessionId: null,
    hopCount: 1,
  }),
];

mount(() => {
  installWorkbenchLocaleCatalog();

  const openedBeside = signal<string[]>([]);
  const host = {
    query: async () => ({}),
    command: async () => ({}),
    subscribe: () => () => {},
  } as unknown as Host;

  const senders: MessageSenders = {
    session: () => null,
    openBeside: (id: string) => {
      openedBeside.set([...openedBeside(), id]);
    },
    rootName: (rootId: string) => {
      if (rootId === 'root_mac_studio_01') return 'Mac Studio';
      if (rootId === 'root_linux_ci_02') return 'Linux CI';
      return rootId;
    },
  };

  return (
    <HostProvider host={host}>
      <Scroll style={{ flex: 1, backgroundColor: useResolvedTheme().colors.background }}>
        <View style={{ padding: 20, gap: 14, width: 720 }}>
          {rows.map((item) => (
            <MessageRow
              item={() => item}
              ownerKey={() => item.key}
              sessionId={SESSION_ID}
              through={() => 10}
              paneWidth={() => 680}
              senders={item.key === 'cross-unknown-root-6' ? undefined : senders}
              openLink={async () => {}}
              previewImage={() => {}}
              userScroll={() => {}}
              toolMaxHeight={() => 400}
            />
          ))}
        </View>
      </Scroll>
    </HostProvider>
  );
});
