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
import type {
  AgentHistorySourcePage,
  AgentHistorySourceRead,
  HistoryTool,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { UiRuntime } from '../../../../../packages/plugin-sdk/src/workbench';
import type { Row } from '../../app/history';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { viewRuntimeContext } from '../../app/plugins/viewContext';
import { ToolCard } from '../../app/ToolCard';
import { useResolvedTheme } from '@maka-agent/ui';

const sessionId = 'session-role-scheduled-cards';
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
    ...(resSeq !== undefined
      ? {
          result: {
            position: pos(resSeq),
            settlement: isError ? 'failed' : 'returned',
            isError,
            image: false,
            images: 0,
          },
        }
      : {}),
  };
}

const longRoleInstruction = [
  '# Neon Reviewer',
  '1. Audit correctness and security boundaries first.',
  '2. Verify data ownership and single source of truth.',
  '3. Reject speculative compatibility shims without evidence.',
  '4. Check real-scale performance and lock contention.',
  '5. Confirm error paths preserve root causes.',
  '6. Verify all 12 locale catalogs remain synchronized.',
  '7. Inspect visual hierarchy across light and dark themes.',
  '8. Confirm zero weakened assertions in test suites.',
  '9. Keep review findings actionable and concrete.',
].join('\n');

const longWatchScript = [
  'const prev = load("state") ?? { lastSha: null };',
  'const res = await tools.Shell({ command: "git rev-parse HEAD" });',
  'if (res.kind !== "completed") return false;',
  'const sha = res.value.output.stdout.trim();',
  'if (!sha || sha === prev.lastSha) return false;',
  'text("Detected new commit " + sha);',
  'return {',
  '  trigger: true,',
  '  dedupeKey: sha,',
  '  summary: "New commit " + sha.slice(0, 7),',
  '  state: { lastSha: sha },',
  '};',
].join('\n');

const roleListTool = makeTool(
  'role-list',
  'AgentRole',
  'maka.agent.Agent@1/agentRole',
  'List agent roles',
  1,
  2,
);
const roleReadTool = makeTool(
  'role-read',
  'AgentRole',
  'maka.agent.Agent@1/agentRole',
  'Read agent role · neon-reviewer',
  3,
  4,
);
const roleSaveTool = makeTool(
  'role-save',
  'AgentRole',
  'maka.agent.Agent@1/agentRole',
  'Save agent role · Neon Reviewer',
  5,
  6,
);
const roleConflictTool = makeTool(
  'role-conflict',
  'AgentRole',
  'maka.agent.Agent@1/agentRole',
  'Save agent role · astra-worker',
  7,
  8,
);
const roleDeleteTool = makeTool(
  'role-delete',
  'AgentRole',
  'maka.agent.Agent@1/agentRole',
  'Delete agent role · stale-helper',
  9,
  10,
);
const roleRunningTool = makeTool(
  'role-running',
  'AgentRole',
  'maka.agent.Agent@1/agentRole',
  'Save agent role · draft-auditor',
  11,
);

const schedCreateTool = makeTool(
  'sched-create',
  'ScheduledTask',
  'maka.agent.Builtin@1/ScheduledTask',
  'Create automation · Watch CI',
  12,
  13,
);
const schedGetTool = makeTool(
  'sched-get',
  'ScheduledTask',
  'maka.agent.Builtin@1/ScheduledTask',
  'Inspect automation',
  14,
  15,
);
const schedTestOkTool = makeTool(
  'sched-test-ok',
  'ScheduledTask',
  'maka.agent.Builtin@1/ScheduledTask',
  'Test automation script',
  16,
  17,
);
const schedTestErrTool = makeTool(
  'sched-test-err',
  'ScheduledTask',
  'maka.agent.Builtin@1/ScheduledTask',
  'Test automation script',
  18,
  19,
);
const schedListTool = makeTool(
  'sched-list',
  'ScheduledTask',
  'maka.agent.Builtin@1/ScheduledTask',
  'List automations',
  20,
  21,
);
const schedFailTool = makeTool(
  'sched-fail',
  'ScheduledTask',
  'maka.agent.Builtin@1/ScheduledTask',
  'Pause automation',
  22,
  23,
  true,
);
const schedUpdateTool = makeTool(
  'sched-update',
  'ScheduledTask',
  'maka.agent.Builtin@1/ScheduledTask',
  'Update automation · Watch CI',
  24,
  25,
);

const groupWork = makeTool(
  'group',
  'GroupWork',
  'maka.agent.Builtin@1/GroupWork',
  'Group tasks · Release (2)',
  26,
  27,
);

const sourcePayloads: Record<string, { tool: HistoryTool; format: 'json' | 'text'; text: string }> =
  {
    '26/arguments': {
      tool: groupWork,
      format: 'json',
      text: JSON.stringify({
        title: 'Release',
        memberSessionIds: ['build', 'reviewer'],
        choiceIds: ['publish'],
        blocked: true,
      }),
    },
    '27/result': { tool: groupWork, format: 'json', text: JSON.stringify({ id: 'work_release' }) },
    '1/arguments': {
      tool: roleListTool,
      format: 'json',
      text: JSON.stringify({ action: 'list' }),
    },
    '2/result': {
      tool: roleListTool,
      format: 'json',
      text: JSON.stringify({
        kind: 'listed',
        roles: [
          {
            slug: 'neon-reviewer',
            location: 'project:maka',
            scope: 'project',
            path: '.maka/agents/neon-reviewer.md',
            name: 'Neon Reviewer',
            description: 'Strict correctness reviewer',
            enabled: true,
            backendDisplay: {
              label: 'Gemini Neon',
              sourceName: 'Antigravity',
              thinkingLevel: 'high',
            },
            permissions: 'read_only',
            workspace: 'same',
            skills: ['deep-code-review'],
            availability: { kind: 'available' },
            overridden: false,
          },
          {
            slug: 'broken-role',
            location: 'user:maka',
            scope: 'user',
            path: '~/.maka/agents/broken-role.md',
            name: 'Broken Role',
            description: '',
            enabled: true,
            permissions: 'inherit',
            workspace: 'worktree',
            skills: [],
            availability: {
              kind: 'invalidFile',
              message: 'Invalid YAML frontmatter: unexpected colon on line 4',
            },
            overridden: false,
          },
        ],
        writableLocations: ['project:maka', 'user:maka'],
      }),
    },
    '3/arguments': {
      tool: roleReadTool,
      format: 'json',
      text: JSON.stringify({ action: 'read', slug: 'neon-reviewer', location: 'project:maka' }),
    },
    '4/result': {
      tool: roleReadTool,
      format: 'json',
      text: JSON.stringify({
        kind: 'read',
        role: {
          summary: {
            slug: 'neon-reviewer',
            location: 'project:maka',
            scope: 'project',
            path: '.maka/agents/neon-reviewer.md',
            name: 'Neon Reviewer',
            description: 'Strict correctness & design reviewer',
            enabled: true,
            backendDisplay: {
              label: 'Gemini Neon',
              sourceName: 'Antigravity',
              thinkingLevel: 'high',
            },
            permissions: 'read_only',
            workspace: 'worktree',
            skills: ['deep-code-review', 'simplify-audit'],
            availability: { kind: 'available' },
            overridden: false,
          },
          instruction: longRoleInstruction,
          digest: 'sha256:abc123',
        },
      }),
    },
    '5/arguments': {
      tool: roleSaveTool,
      format: 'json',
      text: JSON.stringify({
        action: 'save',
        slug: 'neon-reviewer',
        location: 'project:maka',
        name: 'Neon Reviewer',
        description: 'Strict reviewer',
        instruction: longRoleInstruction,
        permissions: 'read_only',
        workspaceMode: 'worktree',
        skills: ['deep-code-review'],
        enabled: true,
      }),
    },
    '6/result': {
      tool: roleSaveTool,
      format: 'json',
      text: JSON.stringify({
        kind: 'result',
        result: {
          kind: 'saved',
          role: {
            summary: {
              slug: 'neon-reviewer',
              location: 'project:maka',
              scope: 'project',
              path: '.maka/agents/neon-reviewer.md',
              name: 'Neon Reviewer',
              description: 'Strict reviewer',
              enabled: true,
              permissions: 'read_only',
              workspace: 'worktree',
              skills: ['deep-code-review'],
              availability: { kind: 'available' },
              overridden: false,
            },
            instruction: 'Verify every invariant.',
            digest: 'sha256:def456',
          },
        },
      }),
    },
    '7/arguments': {
      tool: roleConflictTool,
      format: 'json',
      text: JSON.stringify({
        action: 'save',
        slug: 'astra-worker',
        location: 'user:maka',
        name: 'Astra Worker',
      }),
    },
    '8/result': {
      tool: roleConflictTool,
      format: 'json',
      text: JSON.stringify({
        kind: 'result',
        result: { kind: 'conflict', actualDigest: 'sha256:999' },
      }),
    },
    '9/arguments': {
      tool: roleDeleteTool,
      format: 'json',
      text: JSON.stringify({ action: 'delete', slug: 'stale-helper', location: 'user:maka' }),
    },
    '10/result': {
      tool: roleDeleteTool,
      format: 'json',
      text: JSON.stringify({
        kind: 'result',
        result: { kind: 'deleted', slug: 'stale-helper', location: 'user:maka' },
      }),
    },
    '11/arguments': {
      tool: roleRunningTool,
      format: 'json',
      text: JSON.stringify({
        action: 'save',
        slug: 'draft-auditor',
        renameFrom: 'old-auditor',
        location: 'project:agents',
        name: 'Draft Auditor',
        description: 'Audits PR diffs in worktrees',
        backend: { kind: 'model', connection: 'openai', modelId: 'gpt-5', thinkingLevel: 'high' },
        permissions: 'workspace_write',
        workspaceMode: 'worktree',
        skills: ['simplify-audit'],
        instruction: 'Check for unnecessary complexity.',
        enabled: true,
      }),
    },
    '12/arguments': {
      tool: schedCreateTool,
      format: 'json',
      text: JSON.stringify({
        request: {
          mode: 'create',
          title: 'Watch CI',
          intentBody: 'Summarize any failing nightly jobs.',
          schedule: { kind: 'script', everySeconds: 300, source: longWatchScript },
          timezone: 'Asia/Shanghai',
          misfire: 'latest',
          effect: 'discovery',
          workerTools: 'read_only',
          maxFires: 10,
          expiresAt: null,
        },
      }),
    },
    '13/result': {
      tool: schedCreateTool,
      format: 'json',
      text: JSON.stringify({ taskId: 'task-ci-watch-01', revision: 1, approved: false }),
    },
    '14/arguments': {
      tool: schedGetTool,
      format: 'json',
      text: JSON.stringify({ request: { mode: 'get', taskId: 'task-ci-watch-01' } }),
    },
    '15/result': {
      tool: schedGetTool,
      format: 'json',
      text: JSON.stringify({
        revision: 4,
        timezone: 'UTC',
        misfire: 'latest',
        approved: true,
        scriptState: { lastSha: '5e7081543f', checked: 12 },
        lastDedupeKey: 'commit-5e7081543f',
        consecutiveErrors: 2,
        task: {
          id: 'task-ci-watch-01',
          title: 'Watch CI',
          intent: { kind: 'text', body: 'Report failed checks with minimal repro.' },
          schedule: {
            kind: 'script',
            everySeconds: 120,
            startAt: 1735689600000,
            source: longWatchScript,
          },
          effect: { kind: 'agent_run' },
          status: 'active',
          nextFireAt: 1735693200000,
          lastFireAt: 1735689600000,
          fireCount: 3,
          maxFires: 10,
          expiresAt: null,
          createdBy: { kind: 'agent', sessionId: 's-1' },
          createdAt: 1735680000000,
          updatedAt: 1735689600000,
          lastError: 'GitHub API rate limit exceeded (403 secondary throttle)',
          runs: [
            { id: 'r-2', at: 1735689600000, outcome: 'failed', message: 'HTTP 403 rate limit' },
            { id: 'r-1', at: 1735686000000, outcome: 'ok', message: 'All checks green' },
          ],
        },
      }),
    },
    '16/arguments': {
      tool: schedTestOkTool,
      format: 'json',
      text: JSON.stringify({
        request: {
          mode: 'test_script',
          source: 'return { trigger: true, summary: "PR #8313 merged", dedupeKey: "pr-8313" };',
          state: { lastPr: 8312 },
        },
      }),
    },
    '17/result': {
      tool: schedTestOkTool,
      format: 'json',
      text: JSON.stringify({
        ok: true,
        triggered: true,
        summary: 'PR #8313 merged on main',
        dedupeKey: 'pr-8313',
        data: { pr: 8313, sha: '5e7081543f' },
        state: { lastPr: 8313 },
        stdout: 'Fetched 1 merged pull request',
        stderr: 'Using cached token',
        durationMs: 42,
      }),
    },
    '18/arguments': {
      tool: schedTestErrTool,
      format: 'json',
      text: JSON.stringify({
        request: {
          mode: 'test_script',
          source: 'throw new Error("missing build record");',
        },
      }),
    },
    '19/result': {
      tool: schedTestErrTool,
      format: 'json',
      text: JSON.stringify({
        ok: false,
        error: 'Error: missing build record at check.js:1:7',
        stdout: '',
        stderr: 'lookup failed for build #99',
        durationMs: 17,
      }),
    },
    '20/arguments': {
      tool: schedListTool,
      format: 'json',
      text: JSON.stringify({ request: { mode: 'list' } }),
    },
    '21/result': {
      tool: schedListTool,
      format: 'json',
      text: JSON.stringify({
        tasks: [
          {
            id: 'task-1',
            revision: 2,
            title: 'Morning Digest',
            sessionId: 's-1',
            workspacePath: '/repo',
            schedule: { kind: 'cron', expression: '0 9 * * 1-5' },
            timezone: 'UTC',
            startsNewSession: false,
            script: false,
            approved: true,
            status: 'active',
            nextFireAt: 1735722000000,
            lastFireAt: null,
            fireCount: 4,
            createdAt: 1735680000000,
            updatedAt: 1735680000000,
            pendingFire: null,
            lastError: null,
          },
          {
            id: 'task-2',
            revision: 1,
            title: 'Nightly Discovery',
            sessionId: 's-1',
            workspacePath: '/repo',
            schedule: { kind: 'interval', everySeconds: 3600, cadence: 'after_completion' },
            timezone: 'UTC',
            startsNewSession: true,
            script: false,
            approved: false,
            status: 'paused',
            nextFireAt: null,
            lastFireAt: null,
            fireCount: 0,
            createdAt: 1735680000000,
            updatedAt: 1735680000000,
            pendingFire: null,
            lastError: null,
          },
        ],
        nextCursor: '3:task-2',
      }),
    },
    '22/arguments': {
      tool: schedFailTool,
      format: 'json',
      text: JSON.stringify({ request: { mode: 'pause', taskId: 'task-missing', revision: 2 } }),
    },
    '23/result': {
      tool: schedFailTool,
      format: 'json',
      text: JSON.stringify({ kind: 'failed', message: 'scheduler_task_missing' }),
    },
    '24/arguments': {
      tool: schedUpdateTool,
      format: 'json',
      text: JSON.stringify({
        request: {
          mode: 'update',
          taskId: 'task-ci-watch-01',
          revision: 1,
          misfire: 'skip',
          maxFires: null,
          expiresAt: null,
        },
      }),
    },
    '25/result': {
      tool: schedUpdateTool,
      format: 'json',
      text: JSON.stringify({ taskId: 'task-ci-watch-01', revision: 2 }),
    },
  };

const cards: Array<{ key: string; tool: HistoryTool; expanded?: boolean }> = [
  { key: 'group', tool: groupWork },
  { key: 'role-list', tool: roleListTool, expanded: true },
  { key: 'role-read', tool: roleReadTool, expanded: true },
  { key: 'role-save', tool: roleSaveTool, expanded: false },
  { key: 'role-conflict', tool: roleConflictTool, expanded: true },
  { key: 'role-delete', tool: roleDeleteTool, expanded: true },
  { key: 'role-running', tool: roleRunningTool, expanded: true },
  { key: 'sched-create', tool: schedCreateTool, expanded: true },
  { key: 'sched-get', tool: schedGetTool, expanded: true },
  { key: 'sched-test-ok', tool: schedTestOkTool, expanded: true },
  { key: 'sched-test-err', tool: schedTestErrTool, expanded: true },
  { key: 'sched-list', tool: schedListTool, expanded: true },
  { key: 'sched-fail', tool: schedFailTool, expanded: true },
  { key: 'sched-update', tool: schedUpdateTool, expanded: false },
];

mount(() => {
  installWorkbenchLocaleCatalog();
  const through = signal(30);
  const initialExpanded: Record<string, boolean> = {};
  for (const card of cards) {
    if (card.expanded) initialExpanded[card.key] = true;
  }
  const expanded = signal<Record<string, boolean>>(initialExpanded);
  const original = signal<Record<string, boolean>>({});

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
          totalBytes: entry.text.length,
          text: entry.text,
          tool: entry.tool,
        },
      };
    },
  } as unknown as Host;

  const plugins = {
    renderer: () => undefined,
    presentation: () => undefined,
  } as unknown as UiRuntime;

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
            {cards.map((card) => (
              <ToolCard
                row={() => makeRow(card.tool, card.key)}
                senders={{ session: (id) => (id === 'build' ? { title: 'Build release' } : null) }}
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
