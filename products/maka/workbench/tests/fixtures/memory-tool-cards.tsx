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

import { mount, Scroll, signal, Text, View } from 'nsh';
import type {
  AgentHistorySourcePage,
  AgentHistorySourceRead,
  HistoryTool,
} from '../../../../../packages/plugin-sdk/src/index.js';

import { messageBytes, type Row } from '../../app/history';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { viewRuntimeContext } from '../../app/plugins/viewContext';
import { ToolCard } from '../../app/ToolCard';
import { useResolvedTheme } from '@maka-agent/ui';

const sessionId = 'session-memory-tool-cards';
const pos = (sequence: number) => ({
  kind: 'live' as const,
  sequence,
  fact: `fact-${sequence}`,
  itemIndex: 0,
});

function makeTool(
  id: string,
  name: string,
  presentation: string,
  title: string | null,
  callSeq: number,
  resSeq?: number,
  isError = false,
): HistoryTool {
  return {
    toolUseId: id,
    call: {
      ancestorToolUseIds: [],
      origin: 'provider',
      presentation,
      position: pos(callSeq),
      name,
      title: title ? { fallback: title } : null,
      pending: false,
      dispatched: true,
    },
    result:
      resSeq !== undefined
        ? {
            position: pos(resSeq),
            settlement: isError ? 'failed' : 'returned',
            isError,
            image: false,
            images: 0,
          }
        : null,
  };
}

const memAddTool = makeTool(
  'mem-add',
  'ManageMemory',
  'maka.agent.Agent@1/manageMemory',
  'Add memory · Prefer concise deployment reports with commit SHAs',
  1,
  2,
);
const memUpdateTool = makeTool(
  'mem-update',
  'ManageMemory',
  'maka.agent.Agent@1/manageMemory',
  'Update memory · m_11223344',
  3,
  4,
);
const memDeleteTool = makeTool(
  'mem-delete',
  'ManageMemory',
  'maka.agent.Agent@1/manageMemory',
  'Delete memory · m_deadbeef',
  5,
  6,
);
const memListTool = makeTool(
  'mem-list',
  'ManageMemory',
  'maka.agent.Agent@1/manageMemory',
  'List memories',
  7,
  8,
);
const memErrorTool = makeTool(
  'mem-error',
  'ManageMemory',
  'maka.agent.Agent@1/manageMemory',
  'Add memory · Pin one more standing rule',
  9,
  10,
  true,
);
const recallTool = makeTool(
  'recall-facts',
  'Recall',
  'maka.agent.Builtin@1/Recall',
  'Search conversation history · toolchain',
  11,
  12,
);

const futureExpiry = new Date(2027, 0, 15, 23, 59, 59, 999).getTime();

const sourcePayloads: Record<string, { tool: HistoryTool; format: 'json' | 'text'; text: string }> =
  {
    '1/arguments': {
      tool: memAddTool,
      format: 'json',
      text: JSON.stringify({
        action: 'add',
        content: 'Prefer concise deployment reports with commit SHAs',
        pinned: true,
        expiresDate: '2027-01-15',
      }),
    },
    '2/result': {
      tool: memAddTool,
      format: 'json',
      text: JSON.stringify({
        ok: true,
        id: 'm_9f3a2c10',
        pinned: true,
        expiresAt: futureExpiry,
        counts: { pinned: 3, maxPinned: 20, hot: 9, total: 12 },
      }),
    },
    '3/arguments': {
      tool: memUpdateTool,
      format: 'json',
      text: JSON.stringify({
        action: 'update',
        id: 'm_11223344',
        content: 'Use RUSTUP_TOOLCHAIN=1.101.0 for PR checks',
        pinned: false,
        clearExpiry: true,
      }),
    },
    '4/result': {
      tool: memUpdateTool,
      format: 'json',
      text: JSON.stringify({
        ok: true,
        id: 'm_11223344',
        pinned: false,
        counts: { pinned: 2, maxPinned: 20, hot: 8, total: 12 },
      }),
    },
    '5/arguments': {
      tool: memDeleteTool,
      format: 'json',
      text: JSON.stringify({ action: 'delete', id: 'm_deadbeef' }),
    },
    '6/result': {
      tool: memDeleteTool,
      format: 'json',
      text: JSON.stringify({
        ok: true,
        id: 'm_deadbeef',
        counts: { pinned: 2, maxPinned: 20, hot: 7, total: 11 },
      }),
    },
    '7/arguments': {
      tool: memListTool,
      format: 'json',
      text: JSON.stringify({ action: 'list' }),
    },
    '8/result': {
      tool: memListTool,
      format: 'json',
      text: JSON.stringify({
        ok: true,
        counts: { pinned: 2, maxPinned: 20, hot: 10, total: 10 },
        entries: Array.from({ length: 10 }, (_, idx) => ({
          id: `m_list000${idx}`,
          content: `Standing memory item #${idx + 1}`,
          pinned: idx < 2,
          source: idx === 0 ? 'user' : 'baka',
          createdAt: 1735680000000 + idx * 1000,
          ...(idx === 2 ? { expiresAt: futureExpiry } : {}),
        })),
      }),
    },
    '9/arguments': {
      tool: memErrorTool,
      format: 'json',
      text: JSON.stringify({
        action: 'add',
        content: 'Pin one more standing rule',
        pinned: true,
      }),
    },
    '10/result': {
      tool: memErrorTool,
      format: 'json',
      text: JSON.stringify({
        kind: 'failed',
        message: 'pinned memory limit reached (20/20)',
      }),
    },
    '11/arguments': {
      tool: recallTool,
      format: 'json',
      text: JSON.stringify({
        terms: ['toolchain'],
        facts_after: 5,
        tool_before: 120,
      }),
    },
    '12/result': {
      tool: recallTool,
      format: 'text',
      text: [
        'Search complete: false',
        'Memory fact: {"id":"m_11223344","content":"Use RUSTUP_TOOLCHAIN=1.101.0 for PR checks","pinned":true,"source":"baka","createdAt":1735680000000,"updatedAt":1735680000000}',
        'Continue facts with facts_after=9',
        'Continue older tool messages with tool_before=88',
      ].join('\n'),
    },
  };

const cards: Array<{ key: string; tool: HistoryTool; expanded?: boolean }> = [
  { key: 'mem-add', tool: memAddTool, expanded: false },
  { key: 'mem-update', tool: memUpdateTool, expanded: true },
  { key: 'mem-delete', tool: memDeleteTool, expanded: true },
  { key: 'mem-list', tool: memListTool, expanded: true },
  { key: 'mem-error', tool: memErrorTool, expanded: true },
  { key: 'recall-facts', tool: recallTool, expanded: true },
];

mount(() => {
  installWorkbenchLocaleCatalog();
  const through = signal(20);
  const initialExpanded: Record<string, boolean> = {};
  for (const card of cards) {
    if (card.expanded) initialExpanded[card.key] = true;
  }
  const expanded = signal<Record<string, boolean>>(initialExpanded);
  const original = signal<Record<string, boolean>>({});
  const fetchedCollapsedAdd = signal(false);

  const host = {
    query: async (
      endpoint: string,
      method: string,
      input: AgentHistorySourceRead,
    ): Promise<AgentHistorySourcePage> => {
      if (endpoint !== 'agent' || method !== 'source') {
        throw new Error(`Unexpected query ${endpoint}.${method}`);
      }
      const target = input.source.kind === 'row' ? input.source.position : null;
      const seq = target?.kind === 'live' ? target.sequence : 0;
      if ((seq === 1 || seq === 2) && !expanded()['mem-add']) {
        fetchedCollapsedAdd.set(true);
      }
      const entry = sourcePayloads[`${seq}/${input.field}`];
      if (!entry || !target) {
        throw new Error(`Missing payload for ${seq}/${input.field}`);
      }
      return {
        kind: 'ready',
        through: through(),
        source: {
          position: target,
          timestamp: null,
          role: input.field === 'arguments' ? 'tool_call' : 'tool_result',
          fields: [input.field],
          field: input.field,
          format: entry.format,
          offset: 0,
          totalBytes: messageBytes(entry.text),
          text: entry.text,
          tool: entry.tool,
        },
      };
    },
  } as unknown as Host;

  const plugins = {
    renderer: () => undefined,
    presentation: () => undefined,
  } as unknown as NonNullable<Parameters<typeof viewRuntimeContext.Provider>[0]['value']>;

  const makeRow = (tool: HistoryTool, key: string): Row =>
    ({
      key,
      tool,
      metadataThrough: through(),
    }) as unknown as Row;

  return (
    <HostProvider value={host}>
      <viewRuntimeContext.Provider value={plugins}>
        <Scroll
          style={{
            width: '100%',
            height: '100%',
            backgroundColor: useResolvedTheme().colors.background,
          }}
        >
          <View style={{ padding: 20, gap: 12, width: '100%' }}>
            <If when={fetchedCollapsedAdd()}>
              <Text>PREFETCHED_COLLAPSED_ADD</Text>
            </If>
            {cards.map((card) => (
              <ToolCard
                row={() => makeRow(card.tool, card.key)}
                sessionId={sessionId}
                ownerKey={() => card.key}
                through={through}
                expanded={() => !!expanded()[card.key]}
                original={() => !!original()[card.key]}
                maxHeight={() => 600}
                expand={({ key, value }) => expanded.set({ ...expanded(), [key]: value })}
                showOriginal={({ key, value }) => original.set({ ...original(), [key]: value })}
                openLink={async () => {}}
                previewImage={() => {}}
                userScroll={() => {}}
              />
            ))}
          </View>
        </Scroll>
      </viewRuntimeContext.Provider>
    </HostProvider>
  );
});
