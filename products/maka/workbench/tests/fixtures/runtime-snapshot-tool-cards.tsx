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

const sessionId = 'session-runtime-snapshot-cards';
const pos = (sequence: number) => ({
  kind: 'live' as const,
  sequence,
  fact: `fact-${sequence}`,
  itemIndex: 0,
});

function makeSnapshotTool(
  id: string,
  presentation: string | null,
  callSeq: number,
  resSeq?: number,
  settlement: 'returned' | 'failed' | 'rejected' | 'unknown' = 'returned',
  isError = settlement !== 'returned',
): HistoryTool {
  return {
    toolUseId: id,
    call: {
      ancestorToolUseIds: [],
      origin: 'provider',
      presentation,
      position: pos(callSeq),
      name: 'GetRuntimeSnapshot',
      title: null,
      pending: resSeq === undefined,
      dispatched: true,
    },
    result:
      resSeq !== undefined
        ? {
            position: pos(resSeq),
            settlement,
            isError,
            image: false,
            images: 0,
          }
        : null,
  };
}

const activeCollapsedTool = makeSnapshotTool(
  'snap-active-collapsed',
  'maka.agent.Builtin@1/GetRuntimeSnapshot',
  1,
  2,
);
const emptyExpandedTool = makeSnapshotTool(
  'snap-empty-expanded',
  'maka.agent.Builtin@1/GetRuntimeSnapshot',
  3,
  4,
);
const legacyTruncatedTool = makeSnapshotTool('snap-legacy-truncated', null, 5, 6);
const errorTool = makeSnapshotTool(
  'snap-error',
  'maka.agent.Builtin@1/GetRuntimeSnapshot',
  7,
  8,
  'rejected',
  false,
);
const runningTool = makeSnapshotTool('snap-running', 'maka.agent.Builtin@1/GetRuntimeSnapshot', 9);
const externalSameNameTool: HistoryTool = {
  toolUseId: 'snap-external-acp',
  call: {
    ancestorToolUseIds: [],
    origin: 'executor',
    presentation: null,
    position: pos(11),
    name: 'GetRuntimeSnapshot',
    title: null,
    pending: false,
    dispatched: true,
  },
  result: {
    position: pos(12),
    settlement: 'returned',
    isError: false,
    image: false,
    images: 0,
  },
};

const activePayload = {
  schemaVersion: 1,
  capturedAtMs: 1798167138654,
  sessionId,
  isEmpty: false,
  truncated: false,
  budgetTruncated: false,
  counts: {
    workItems: {
      total: 3,
      needsYou: 2,
      blocked: 1,
      failed: 1,
      inProgress: 1,
      recentlyDone: 0,
      done: 2,
      returned: 3,
      omitted: 0,
    },
    openChoices: { total: 1, returned: 1, omitted: 0 },
    schedules: {
      total: 1,
      active: 1,
      failed: 1,
      recentlyDelivered: 0,
      paused: 0,
      returned: 1,
      omitted: 0,
    },
    discovery: {
      total: 1,
      active: 1,
      investigating: 1,
      failed: 0,
      recentlyDelivered: 0,
      paused: 0,
      returned: 1,
      omitted: 0,
    },
    hasActiveGoal: true,
    todos: { total: 3, completed: 1, inProgress: 1, pending: 1, returned: 2, omitted: 0 },
  },
  workItems: [
    {
      id: 'w-1',
      title: 'Confirm staging release rollout',
      mode: 'delegated',
      bucket: 'needs_you',
      statusOverride: 'blocked',
      memberCount: 2,
      members: [
        {
          sessionId: 's-1',
          title: 'Release bot',
          working: false,
          waiting: true,
          failed: false,
          progress: { kind: 'approval', detail: 'Waiting for production deploy approval' },
          updatedAt: 1798167100000,
        },
      ],
      openChoiceIds: ['choice-1'],
      updatedAt: 1798167100000,
    },
    {
      id: 'w-2',
      title: 'Nightly backup verification',
      mode: 'delegated',
      bucket: 'needs_you',
      memberCount: 1,
      members: [
        {
          sessionId: 's-2',
          title: 'Backup runner',
          working: false,
          waiting: false,
          failed: true,
          preview: 'Checksum mismatch on shard 3',
          updatedAt: 1798167050000,
        },
      ],
      openChoiceIds: [],
      updatedAt: 1798167050000,
    },
    {
      id: 'w-3',
      title: 'Audit PR test coverage',
      mode: 'delegated',
      bucket: 'in_progress',
      memberCount: 1,
      members: [
        {
          sessionId: 's-3',
          title: 'Reviewer',
          working: true,
          waiting: false,
          failed: false,
          progress: { kind: 'read', detail: 'Inspecting workbench fixtures' },
          updatedAt: 1798167120000,
        },
      ],
      openChoiceIds: [],
      updatedAt: 1798167120000,
    },
  ],
  openChoices: [
    {
      id: 'choice-1',
      sequence: 12,
      prompt: 'Promote build 482 to production?',
      mode: 'single',
      optionCount: 3,
      createdAt: 1798167000000,
      ageSeconds: 138,
    },
  ],
  schedules: [
    {
      id: 'sch-1',
      title: 'Hourly cluster health check',
      status: 'active',
      errored: true,
      pendingFire: false,
      recentlyDelivered: false,
      lastOutcome: 'failed',
      lastError: 'Health endpoint timed out after 10s',
    },
  ],
  discovery: [
    {
      id: 'disc-1',
      title: 'Release regression monitor',
      status: 'active',
      errored: false,
      pendingFire: false,
      recentlyDelivered: false,
      activePhase: 'investigating',
    },
  ],
  goal: {
    id: 'goal-1',
    status: 'active',
    objective: 'Ship runtime snapshot ToolCard with full test coverage',
    iterations: 2,
    tokenBudget: 80000,
    consumedTokens: 14200,
    usageIncomplete: true,
    remainingTokens: 65800,
    elapsedSeconds: 185,
    pending: false,
    note: 'Verifying headless render cases',
  },
  todos: [
    { status: 'in_progress', content: 'Inspect light and dark visual contrast' },
    { status: 'pending', content: 'Run full PR check suite' },
  ],
};

const emptyPayload = {
  schemaVersion: 1,
  capturedAtMs: 1798167138654,
  sessionId,
  isEmpty: true,
  truncated: false,
  budgetTruncated: false,
  counts: {
    workItems: {
      total: 0,
      needsYou: 0,
      blocked: 0,
      failed: 0,
      inProgress: 0,
      recentlyDone: 0,
      done: 0,
      returned: 0,
      omitted: 0,
    },
    openChoices: { total: 0, returned: 0, omitted: 0 },
    schedules: {
      total: 0,
      active: 0,
      failed: 0,
      recentlyDelivered: 0,
      paused: 0,
      returned: 0,
      omitted: 0,
    },
    discovery: {
      total: 0,
      active: 0,
      failed: 0,
      recentlyDelivered: 0,
      paused: 0,
      returned: 0,
      omitted: 0,
    },
    hasActiveGoal: false,
    todos: { total: 2, completed: 2, inProgress: 0, pending: 0, returned: 0, omitted: 0 },
  },
  workItems: [],
  openChoices: [],
  schedules: [],
  discovery: [],
  todos: [],
};

const truncatedPayload = {
  schemaVersion: 1,
  capturedAtMs: 1798167138654,
  sessionId,
  isEmpty: false,
  truncated: true,
  budgetTruncated: true,
  counts: {
    workItems: {
      total: 6,
      needsYou: 2,
      blocked: 0,
      failed: 0,
      inProgress: 3,
      recentlyDone: 1,
      done: 1,
      returned: 1,
      omitted: 5,
    },
    openChoices: { total: 0, returned: 0, omitted: 0 },
    schedules: {
      total: 0,
      active: 0,
      failed: 0,
      recentlyDelivered: 0,
      paused: 0,
      returned: 0,
      omitted: 0,
    },
    discovery: {
      total: 0,
      active: 0,
      failed: 0,
      recentlyDelivered: 0,
      paused: 0,
      returned: 0,
      omitted: 0,
    },
    hasActiveGoal: true,
    goalOmitted: true,
    todos: { total: 0, completed: 0, inProgress: 0, pending: 0, returned: 0, omitted: 0 },
  },
  workItems: [
    {
      id: 'w-top',
      title: 'Triage incoming release blockers',
      mode: 'direct',
      bucket: 'needs_you',
      memberCount: 1,
      members: [],
      openChoiceIds: [],
      updatedAt: 1798167130000,
    },
  ],
  openChoices: [],
  schedules: [],
  discovery: [],
  todos: [],
};

const sourcePayloads: Record<
  string,
  { tool: HistoryTool; format: 'json' | 'text'; value: unknown }
> = {
  '1/arguments': { tool: activeCollapsedTool, format: 'json', value: {} },
  '2/result': { tool: activeCollapsedTool, format: 'json', value: activePayload },
  '3/arguments': { tool: emptyExpandedTool, format: 'json', value: {} },
  '4/result': { tool: emptyExpandedTool, format: 'json', value: emptyPayload },
  '5/arguments': { tool: legacyTruncatedTool, format: 'json', value: {} },
  '6/result': { tool: legacyTruncatedTool, format: 'json', value: truncatedPayload },
  '7/arguments': { tool: errorTool, format: 'json', value: {} },
  '8/result': {
    tool: errorTool,
    format: 'json',
    value: { kind: 'failure', diagnostic: 'GetRuntimeSnapshot call cancelled' },
  },
  '9/arguments': { tool: runningTool, format: 'json', value: {} },
  '11/arguments': {
    tool: externalSameNameTool,
    format: 'json',
    value: { scope: 'external-acp-arg' },
  },
  '12/result': {
    tool: externalSameNameTool,
    format: 'text',
    value: 'external-acp-text-output',
  },
};

const cards: Array<{ key: string; tool: HistoryTool; expanded?: boolean; running?: boolean }> = [
  { key: 'snap-active', tool: activeCollapsedTool, expanded: false },
  { key: 'snap-empty', tool: emptyExpandedTool, expanded: true },
  { key: 'snap-legacy', tool: legacyTruncatedTool, expanded: true },
  { key: 'snap-error', tool: errorTool, expanded: true },
  { key: 'snap-running', tool: runningTool, expanded: true, running: true },
  { key: 'snap-external', tool: externalSameNameTool, expanded: true },
];

function extractPath(root: unknown, segments: AgentHistorySourceRead['path']): unknown {
  if (!segments || segments.length === 0) return root;
  let current: unknown = root;
  for (const segment of segments) {
    if (current !== null && typeof current === 'object') {
      current = (current as Record<string | number, unknown>)[segment];
    } else {
      return undefined;
    }
  }
  return current;
}

mount(() => {
  installWorkbenchLocaleCatalog();
  const through = signal(20);
  const initialExpanded: Record<string, boolean> = {};
  for (const card of cards) {
    if (card.expanded) initialExpanded[card.key] = true;
  }
  const expanded = signal<Record<string, boolean>>(initialExpanded);
  const original = signal<Record<string, boolean>>({});
  const fetchedArgsWithoutOriginal = signal(false);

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
      const entry = sourcePayloads[`${seq}/${input.field}`];
      if (!entry || !target) {
        throw new Error(`Missing payload for ${seq}/${input.field}`);
      }
      if (input.field === 'arguments' && entry.tool.call?.origin !== 'executor') {
        const ownerKey = cards.find((c) => c.tool.toolUseId === entry.tool.toolUseId)?.key;
        if (!ownerKey || !original()[ownerKey]) {
          fetchedArgsWithoutOriginal.set(true);
        }
      }
      const selected = extractPath(entry.value, input.path);
      if (selected === undefined) {
        throw new Error('agent_history_path_invalid');
      }
      const text = typeof selected === 'string' ? selected : JSON.stringify(selected);
      return {
        kind: 'ready',
        through: through(),
        source: {
          position: target,
          timestamp: null,
          role: input.field === 'arguments' ? 'tool_call' : 'tool_result',
          fields: [input.field],
          field: input.field,
          ...(input.path ? { path: input.path } : {}),
          format: entry.format,
          offset: 0,
          totalBytes: messageBytes(text),
          text,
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
            <If when={fetchedArgsWithoutOriginal()}>
              <Text>FETCHED_ARGS_WITHOUT_ORIGINAL</Text>
            </If>
            {cards.map((card) => (
              <ToolCard
                row={() => makeRow(card.tool, card.key)}
                progress={card.running ? () => 'running' : undefined}
                sessionId={sessionId}
                ownerKey={() => card.key}
                through={through}
                expanded={() => !!expanded()[card.key]}
                original={() => !!original()[card.key]}
                maxHeight={() => 640}
                expand={({ key, value }) => expanded.set({ ...expanded(), [key]: value })}
                openLink={async () => {}}
                showOriginal={({ key, value }) => original.set({ ...original(), [key]: value })}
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
